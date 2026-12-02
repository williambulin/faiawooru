//! Just enough of a DNS parser to read the A / AAAA answers of a response, so the request log can show host
//! names (used on Linux, where the daemon sees DNS responses through NFQUEUE).

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The question's name and the addresses in the answers, or `None` if `msg` isn't a usable response.
pub fn parse_response(msg: &[u8]) -> Option<(String, Vec<IpAddr>)> {
    if msg.len() < 12 || msg[2] & 0x80 == 0 {
        return None; // too short, or a query
    }
    let questions = u16::from_be_bytes([msg[4], msg[5]]);
    let answers = u16::from_be_bytes([msg[6], msg[7]]);
    let mut pos = 12;
    let mut name = None;
    for _ in 0..questions {
        let (n, next) = read_name(msg, pos)?;
        name.get_or_insert(n);
        pos = next + 4;
    }
    let mut addresses = Vec::new();
    for _ in 0..answers {
        let (_, next) = read_name(msg, pos)?;
        pos = next;
        let header = msg.get(pos..pos + 10)?;
        let kind = u16::from_be_bytes([header[0], header[1]]);
        let len = u16::from_be_bytes([header[8], header[9]]) as usize;
        let data = msg.get(pos + 10..pos + 10 + len)?;
        match (kind, len) {
            (1, 4) => addresses.push(IpAddr::V4(Ipv4Addr::new(data[0], data[1], data[2], data[3]))),
            (28, 16) => addresses.push(IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?))),
            _ => {}
        }
        pos += 10 + len;
    }
    Some((name?, addresses))
}

/// Reads a possibly compressed name at `pos`; returns it and the position after it.
fn read_name(msg: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut end = None;
    for _ in 0..64 {
        let len = *msg.get(pos)? as usize;
        if len == 0 {
            return Some((labels.join("."), end.unwrap_or(pos + 1)));
        }
        if len & 0xC0 == 0xC0 {
            let pointer = ((len & 0x3F) << 8) | *msg.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = pointer;
            continue;
        }
        labels.push(String::from_utf8_lossy(msg.get(pos + 1..pos + 1 + len)?).into_owned());
        pos += 1 + len;
    }
    None
}
