//! The HTTP API (see `faiawooru_api` for the endpoints). Loopback only for now: the socket is bound to
//! 127.0.0.1 and requests from anywhere else are refused anyway, so opening it up later is a deliberate change.

use crate::engine::Engine;
use faiawooru_api::*;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tiny_http::{Header, Method, Request as HttpRequest, Response, Server};

pub fn run(engine: Arc<Engine>, address: SocketAddr, token: String, stop: Arc<AtomicBool>) -> Result<(), String> {
    if !address.ip().is_loopback() {
        return Err(format!("refusing to listen on {address}: only loopback is allowed for now"));
    }
    let server = Server::http(address).map_err(|e| format!("could not listen on {address}: {e}"))?;
    log!("API listening on http://{address}/api/v1");
    while !stop.load(Ordering::SeqCst) {
        let request = match server.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(request)) => request,
            Ok(None) => continue,
            Err(e) => {
                log!("API error: {e}");
                continue;
            }
        };
        handle(&engine, &token, &stop, request);
    }
    Ok(())
}

fn json_header() -> Header {
    Header::from_bytes("Content-Type", "application/json").unwrap()
}

fn reply(request: HttpRequest, code: u16, body: impl serde::Serialize) {
    let body = serde_json::to_vec(&body).unwrap_or_default();
    let _ = request.respond(Response::from_data(body).with_status_code(code).with_header(json_header()));
}

fn error(request: HttpRequest, code: u16, message: impl Into<String>) {
    reply(request, code, ApiError { error: message.into() });
}

/// Compares without an early exit, so the token can't be guessed byte by byte from timings.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn handle(engine: &Engine, token: &str, stop: &AtomicBool, mut request: HttpRequest) {
    if !request.remote_addr().is_some_and(|a| a.ip().is_loopback()) {
        return error(request, 403, "only local clients are allowed for now");
    }
    let authorized = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
        .is_some_and(|t| same(t.trim(), token));
    if !authorized {
        return error(request, 401, "missing or wrong token");
    }

    let url = request.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let Some(path) = path.strip_prefix("/api/v1") else {
        return error(request, 404, "not found");
    };
    let param = |name: &str| -> Option<String> {
        query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| decode(v))
    };
    let mut body = String::new();
    if matches!(request.method(), Method::Post | Method::Put) {
        if request.as_reader().take(1 << 20).read_to_string(&mut body).is_err() {
            return error(request, 400, "unreadable body");
        }
    }
    fn parse<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, String> {
        serde_json::from_str(body).map_err(|e| format!("bad body: {e}"))
    }

    let method = request.method().clone();
    match (method, path) {
        (Method::Get, "/status") => reply(request, 200, engine.status()),
        (Method::Put, "/mode") => match parse::<SetMode>(&body).and_then(|m| engine.set_mode(m.mode)) {
            Ok(status) => reply(request, 200, status),
            Err(e) => error(request, 400, e),
        },
        (Method::Get, "/traffic") => {
            let interface = param("interface").filter(|i| !i.is_empty());
            let points = param("points").and_then(|p| p.parse().ok()).unwrap_or(120);
            reply(request, 200, engine.traffic(interface.as_deref(), points))
        }
        (Method::Get, "/requests") => {
            let after = param("after").and_then(|p| p.parse().ok()).unwrap_or(0);
            let limit = param("limit").and_then(|p| p.parse().ok()).unwrap_or(500).min(5000);
            reply(request, 200, engine.requests(after, limit))
        }
        (Method::Get, "/prompts") => reply(request, 200, engine.prompts()),
        (Method::Post, p) if p.starts_with("/prompts/") => {
            let Ok(id) = p["/prompts/".len()..].parse::<u64>() else {
                return error(request, 400, "bad prompt id");
            };
            match parse::<Answer>(&body).and_then(|a| engine.answer(id, a.decision)) {
                Ok(()) => reply(request, 200, ()),
                Err(e) => error(request, 404, e),
            }
        }
        (Method::Get, "/rules") => reply(request, 200, engine.rules()),
        (Method::Put, "/rules") => match parse::<SetRule>(&body) {
            Ok(r) => reply(request, 200, engine.set_rule(r.app, r.decision)),
            Err(e) => error(request, 400, e),
        },
        (Method::Post, "/shutdown") => {
            log!("shutdown requested over the API");
            reply(request, 200, ());
            stop.store(true, Ordering::SeqCst);
        }
        _ => error(request, 404, "not found"),
    }
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                        continue;
                    }
                    _ => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
