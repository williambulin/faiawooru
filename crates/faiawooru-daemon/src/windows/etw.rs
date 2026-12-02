//! A real-time ETW session with two providers:
//! - Microsoft-Windows-Kernel-Network: every TCP / UDP send and receive with its pid, size and addresses (per-app
//!   traffic), and TCP connects (the request log). UDP has no connect, so the first datagram of a flow counts.
//! - Microsoft-Windows-DNS-Client: query results, so addresses can be shown as host names.

use super::Procs;
use crate::engine::Engine;
use faiawooru_api::{Action, Protocol};
use ferrisetw::parser::Parser;
use ferrisetw::provider::Provider;
use ferrisetw::schema_locator::SchemaLocator;
use ferrisetw::trace::{UserTrace, stop_trace_by_name};
use ferrisetw::EventRecord;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SESSION: &str = "faiawooru-net";
const KERNEL_NETWORK: &str = "7dd42a49-5329-4832-8dfd-43d979153a88";
const DNS_CLIENT: &str = "1c95126e-7eea-49a9-a3fe-a378b03ddb4d";
/// KERNEL_NETWORK_KEYWORD_IPV4 | KERNEL_NETWORK_KEYWORD_IPV6
const IP_KEYWORDS: u64 = 0x10 | 0x20;

pub struct Trace(UserTrace);

impl Trace {
    pub fn stop(self) {
        let _ = self.0.stop();
    }
}

pub fn start(engine: Arc<Engine>, procs: Arc<Procs>) -> Result<Trace, String> {
    // A session left over by a crashed daemon would make the new one fail.
    let _ = stop_trace_by_name(SESSION);

    let udp_flows: Arc<Mutex<HashMap<(u32, IpAddr, u16), Instant>>> = Arc::default();
    let network = {
        let engine = engine.clone();
        Provider::by_guid(KERNEL_NETWORK)
            .any(IP_KEYWORDS)
            .add_callback(move |record: &EventRecord, schemas: &SchemaLocator| {
                on_network(record, schemas, &engine, &procs, &udp_flows);
            })
            .build()
    };
    let dns = Provider::by_guid(DNS_CLIENT)
        .add_callback(move |record: &EventRecord, schemas: &SchemaLocator| on_dns(record, schemas, &engine))
        .build();
    let trace = UserTrace::new()
        .named(SESSION.to_string())
        .enable(network)
        .enable(dns)
        .start_and_process()
        .map_err(|e| format!("could not start the ETW session: {e:?}"))?;
    Ok(Trace(trace))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Send,
    Recv,
    Connect,
}

fn on_network(
    record: &EventRecord,
    schemas: &SchemaLocator,
    engine: &Engine,
    procs: &Procs,
    udp_flows: &Mutex<HashMap<(u32, IpAddr, u16), Instant>>,
) {
    let (kind, protocol) = match record.event_id() {
        10 | 26 => (Kind::Send, Protocol::Tcp),
        11 | 27 => (Kind::Recv, Protocol::Tcp),
        12 | 28 => (Kind::Connect, Protocol::Tcp),
        42 | 58 => (Kind::Send, Protocol::Udp),
        43 | 59 => (Kind::Recv, Protocol::Udp),
        _ => return,
    };
    let Ok(schema) = schemas.event_schema(record) else { return };
    let parser = Parser::create(record, &schema);
    let Ok(pid) = parser.try_parse::<u32>("PID") else { return };
    // saddr / sport are the local end, daddr / dport the remote one, for sends and receives alike.
    let (Ok(local), Ok(remote)) = (parser.try_parse::<IpAddr>("saddr"), parser.try_parse::<IpAddr>("daddr")) else {
        return;
    };
    if remote.is_loopback() || local.is_loopback() {
        return;
    }
    let port = parser.try_parse::<u16>("dport").map(u16::from_be).unwrap_or(0);
    let app = procs.app(pid);
    // A UDP send is traced as it's handed down, before WFP gets a say: one our filters drop (WFP reports it as
    // blocked) never left, so it's neither traffic nor an allowed connection. The trace only runs while
    // enforcing, so the engine's verdict is what the filters do. (TCP connects are traced once established.)
    if matches!(kind, Kind::Send) && protocol == Protocol::Udp && !engine.verdict(&app, remote) {
        return;
    }
    let size = parser.try_parse::<u32>("size").unwrap_or(0) as u64;
    match kind {
        Kind::Send => engine.record_traffic(&app, Some(local), 0, size),
        Kind::Recv => engine.record_traffic(&app, Some(local), size, 0),
        Kind::Connect => {}
    }
    let new_flow = match (kind, protocol) {
        (Kind::Connect, _) => true,
        (Kind::Send, Protocol::Udp) => {
            let mut flows = udp_flows.lock().unwrap();
            let now = Instant::now();
            let fresh = flows.get(&(pid, remote, port)).is_none_or(|at| now - *at > Duration::from_secs(60));
            flows.insert((pid, remote, port), now);
            if flows.len() > 8192 {
                flows.retain(|_, at| now - *at < Duration::from_secs(60));
            }
            fresh
        }
        _ => false,
    };
    if new_flow {
        engine.connection(&app, Some(pid), protocol, Some(local), remote, port, Action::Allowed);
    }
}

/// Event 3008: a query finished. `QueryResults` looks like "::ffff:142.250.74.46;2a00:1450:4007::200e;" with
/// CNAMEs written as "type:  5 example.net;".
fn on_dns(record: &EventRecord, schemas: &SchemaLocator, engine: &Engine) {
    if record.event_id() != 3008 {
        return;
    }
    let Ok(schema) = schemas.event_schema(record) else { return };
    let parser = Parser::create(record, &schema);
    let (Ok(name), Ok(results)) = (parser.try_parse::<String>("QueryName"), parser.try_parse::<String>("QueryResults"))
    else {
        return;
    };
    let addresses = results.split(';').filter_map(|part| {
        let part = part.trim();
        let part = part.strip_prefix("::ffff:").unwrap_or(part);
        part.parse::<IpAddr>().ok()
    });
    engine.dns(&name, addresses);
}
