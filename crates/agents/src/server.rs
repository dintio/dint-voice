//! The remote API the phone talks to: small HTTP/1.1 + JSON, one bearer token per paired device,
//! long-polling for updates. Serves the mobile web client at `/` (no secrets in it; the token
//! comes from the pairing link's `#t=` fragment, which browsers never send to the server).
//!
//! ```text
//! GET    /v1/health                         (no auth)
//! GET    /v1/agents                         agents and whether they are installed
//! GET    /v1/sessions                       {sessions, current, seq}
//! POST   /v1/sessions                       {agent, cwd, resume?, model?}
//! GET    /v1/sessions/{id}                  {info, transcript}
//! POST   /v1/sessions/{id}/prompt           {text}
//! POST   /v1/sessions/{id}/decide           {request, decision: allow|allow_always|deny}
//! POST   /v1/sessions/{id}/interrupt
//! DELETE /v1/sessions/{id}
//! POST   /v1/utterance                      {text, session?}  spoken words → command or prompt
//! GET    /v1/updates?since=N&wait=S         {updates, seq, gap}  waits up to S (≤ 30) seconds
//! ```
//!
//! No CORS headers: a page on another origin cannot send the `Authorization` header here.
//! Bind to loopback or a private VPN address (NetBird/Tailscale); the phone app's iroh transport
//! will replace exposed ports later.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::bridge::{Bridge, BridgeError};
use crate::devices::Devices;
use crate::model::{AgentKind, Decision, SessionOptions};

/// Largest request body.
pub const MAX_BODY: usize = 128 * 1024;
/// Largest request head (request line + headers).
pub const MAX_HEAD: usize = 16 * 1024;
/// Connections served at once.
pub const MAX_CONNECTIONS: usize = 32;
/// Longest long-poll wait.
pub const MAX_WAIT_SECS: u64 = 30;

/// The mobile web client.
pub const WEB_APP: &str = include_str!("web/index.html");

/// A parsed request.
#[derive(Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub bearer: Option<String>,
    pub body: Vec<u8>,
}

/// A response.
#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    fn json(status: u16, v: Value) -> Self {
        Self { status, content_type: "application/json", body: v.to_string().into_bytes() }
    }
    fn error(status: u16, message: &str) -> Self {
        Self::json(status, json!({ "error": message }))
    }
}

/// Serves the API.
pub struct Server {
    bridge: Arc<Bridge>,
    devices: Arc<Mutex<Devices>>,
    active: Arc<AtomicUsize>,
}

impl Server {
    /// A server for this bridge and device list.
    pub fn new(bridge: Arc<Bridge>, devices: Arc<Mutex<Devices>>) -> Arc<Self> {
        Arc::new(Self { bridge, devices, active: Arc::new(AtomicUsize::new(0)) })
    }

    /// Accepts connections until the listener fails (blocking).
    pub fn serve(self: &Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    continue;
                }
            };
            if self.active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                let _ = write_response(&stream, &Response::error(503, "too many connections"));
                continue;
            }
            self.active.fetch_add(1, Ordering::SeqCst);
            let me = self.clone();
            std::thread::spawn(move || {
                me.connection(stream);
                me.active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        Ok(())
    }

    fn connection(&self, stream: TcpStream) {
        // short timeouts: a client that sends nothing (or trickles bytes) loses its slot fast.
        // Long-polls wait on the server side, after the request was read.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        });
        // keep-alive: serve requests until the client closes or errs
        for _ in 0..1000 {
            let started = std::time::Instant::now();
            let req = match read_request(&mut DeadlineReader { inner: &mut reader, started }) {
                Ok(Some(r)) => r,
                Ok(None) => return,
                Err(resp) => {
                    let _ = write_response(&stream, &resp);
                    return;
                }
            };
            let resp = self.handle(&req);
            if write_response(&stream, &resp).is_err() {
                return;
            }
        }
    }

    /// Routes one request (also used by tests, without sockets).
    pub fn handle(&self, req: &Request) -> Response {
        let segs: Vec<&str> = req.path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
        match (req.method.as_str(), segs.as_slice()) {
            ("GET", [] | ["index.html"]) => Response {
                status: 200,
                content_type: "text/html; charset=utf-8",
                body: WEB_APP.as_bytes().to_vec(),
            },
            ("GET", ["v1", "health"]) => Response::json(200, json!({ "ok": true })),
            (_, ["v1", ..]) => match self.authorized(req) {
                Some(device) => {
                    tracing::debug!(device, method = %req.method, path = %req.path, "api");
                    self.api(req, &segs[1..])
                }
                None => {
                    // slow down token guessing
                    std::thread::sleep(Duration::from_millis(300));
                    Response::error(401, "pair this device first (dint-agents pair <name>)")
                }
            },
            _ => Response::error(404, "not found"),
        }
    }

    fn authorized(&self, req: &Request) -> Option<String> {
        let token = req.bearer.as_deref()?;
        let mut devices = self.devices.lock().unwrap_or_else(|p| p.into_inner());
        devices.refresh();
        devices.check(token).map(|d| d.name.clone())
    }

    fn api(&self, req: &Request, segs: &[&str]) -> Response {
        let b = &self.bridge;
        let result: Result<Value, BridgeError> = match (req.method.as_str(), segs) {
            ("GET", ["agents"]) => Ok(json!(crate::doctor::agents())),
            ("GET", ["sessions"]) => {
                let (sessions, current) = b.sessions();
                Ok(json!({ "sessions": sessions, "current": current, "seq": b.seq(), "epoch": b.epoch() }))
            }
            ("POST", ["sessions"]) => body::<StartBody>(req).and_then(|s| {
                for v in [&s.resume, &s.model].into_iter().flatten() {
                    if !is_safe_arg(v) {
                        return Err(BridgeError::Invalid(
                            "resume / model may only hold letters, digits and . _ : / -".into(),
                        ));
                    }
                }
                let opts = SessionOptions { cwd: s.cwd.into(), resume: s.resume, model: s.model };
                b.start(s.agent, opts).map(|info| json!(info))
            }),
            ("GET", ["sessions", id]) => uuid(id)
                .and_then(|id| b.get(id))
                .map(|(info, transcript)| json!({ "info": info, "transcript": transcript })),
            ("POST", ["sessions", id, "prompt"]) => uuid(id).and_then(|id| {
                let p = body::<PromptBody>(req)?;
                b.prompt(id, &p.text).map(|_| json!({ "ok": true }))
            }),
            ("POST", ["sessions", id, "decide"]) => uuid(id).and_then(|id| {
                let d = body::<DecideBody>(req)?;
                b.decide(id, &d.request, d.decision).map(|_| json!({ "ok": true }))
            }),
            ("POST", ["sessions", id, "interrupt"]) => {
                uuid(id).and_then(|id| b.interrupt(id)).map(|_| json!({ "ok": true }))
            }
            ("POST", ["sessions", id, "focus"]) => {
                uuid(id).and_then(|id| b.focus(id)).map(|_| json!({ "ok": true }))
            }
            ("DELETE", ["sessions", id]) => uuid(id).and_then(|id| b.stop(id)).map(|_| json!({ "ok": true })),
            ("POST", ["utterance"]) => body::<UtteranceBody>(req)
                .and_then(|u| b.utterance(u.session, &u.text, u.request.as_deref()))
                .map(|outcome| json!(outcome)),
            ("GET", ["updates"]) => {
                let q = parse_query(&req.query);
                let since =
                    q.iter().find(|(k, _)| k == "since").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
                let wait = q
                    .iter()
                    .find(|(k, _)| k == "wait")
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(25u64)
                    .min(MAX_WAIT_SECS);
                let (updates, gap) = b.updates_since(since, Duration::from_secs(wait));
                Ok(json!({ "updates": updates, "seq": b.seq(), "gap": gap }))
            }
            _ => return Response::error(404, "not found"),
        };
        match result {
            Ok(v) => Response::json(200, v),
            Err(BridgeError::NoSession) => Response::error(404, "no such session"),
            Err(e @ (BridgeError::Invalid(_) | BridgeError::NoCurrent | BridgeError::NothingPending)) => {
                Response::error(400, &e.to_string())
            }
            Err(e @ BridgeError::Agent(_)) => Response::error(409, &e.to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    agent: AgentKind,
    cwd: String,
    #[serde(default)]
    resume: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptBody {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideBody {
    request: String,
    decision: Decision,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UtteranceBody {
    text: String,
    #[serde(default)]
    session: Option<Uuid>,
    /// The approval the client last spoke out loud; a spoken yes/no only answers that one.
    #[serde(default)]
    request: Option<String>,
}

/// Values that end up as agent arguments (`--model`, `--resume`) must not look like options.
pub fn is_safe_arg(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 200
        && v.as_bytes()[0].is_ascii_alphanumeric()
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
}

/// Seconds a client gets to send one whole request.
pub const HEAD_DEADLINE_SECS: u64 = 15;

/// Fails reads once a request takes longer than [`HEAD_DEADLINE_SECS`] (slow-loris guard).
struct DeadlineReader<'a, R> {
    inner: &'a mut R,
    started: std::time::Instant,
}

impl<R> DeadlineReader<'_, R> {
    fn check(&self) -> std::io::Result<()> {
        if self.started.elapsed() > Duration::from_secs(HEAD_DEADLINE_SECS) {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request too slow"));
        }
        Ok(())
    }
}

impl<R: BufRead> Read for DeadlineReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.check()?;
        self.inner.read(buf)
    }
}

impl<R: BufRead> BufRead for DeadlineReader<'_, R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.check()?;
        self.inner.fill_buf()
    }
    fn consume(&mut self, n: usize) {
        self.inner.consume(n)
    }
}

fn body<T: for<'de> Deserialize<'de>>(req: &Request) -> Result<T, BridgeError> {
    serde_json::from_slice(&req.body).map_err(|e| BridgeError::Invalid(format!("bad request body: {e}")))
}

fn uuid(s: &str) -> Result<Uuid, BridgeError> {
    Uuid::parse_str(s).map_err(|_| BridgeError::NoSession)
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter_map(|kv| kv.split_once('=').or(Some((kv, ""))))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Reads one request. `Ok(None)` = the client closed the connection cleanly.
pub fn read_request(r: &mut impl BufRead) -> Result<Option<Request>, Response> {
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        let n =
            r.by_ref().take((MAX_HEAD + 1 - head.len().min(MAX_HEAD)) as u64).read_until(b'\n', &mut line);
        match n {
            Ok(0) if head.is_empty() => return Ok(None),
            Ok(0) => return Err(Response::error(400, "incomplete request")),
            Ok(_) => {}
            Err(_) if head.is_empty() => return Ok(None),
            Err(_) => return Err(Response::error(408, "timeout")),
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEAD {
            return Err(Response::error(431, "request head too large"));
        }
        if line == b"\r\n" || line == b"\n" {
            if head.len() == line.len() {
                head.clear(); // tolerate stray blank lines between requests
                continue;
            }
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(&head) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(Response::error(400, "bad request")),
    }
    let method = parsed.method.unwrap_or_default().to_owned();
    let target = parsed.path.unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut length = 0usize;
    let mut bearer = None;
    for h in parsed.headers.iter() {
        if h.name.eq_ignore_ascii_case("content-length") {
            length = std::str::from_utf8(h.value)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| Response::error(400, "bad content-length"))?;
        } else if h.name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Response::error(411, "send a content-length"));
        } else if h.name.eq_ignore_ascii_case("authorization") {
            bearer = std::str::from_utf8(h.value)
                .ok()
                .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
                .map(|t| t.trim().to_owned());
        }
    }
    if length > MAX_BODY {
        return Err(Response::error(413, "body too large"));
    }
    let mut body = vec![0u8; length];
    r.read_exact(&mut body).map_err(|_| Response::error(400, "incomplete body"))?;
    Ok(Some(Request { method, path: path.to_owned(), query: query.to_owned(), bearer, body }))
}

fn write_response(mut stream: &TcpStream, resp: &Response) -> std::io::Result<()> {
    let reason = match resp.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'\r\n\r\n",
        resp.status,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

/// Where a listen address is reachable from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// This computer only.
    Loopback,
    /// An encrypted overlay network: CGNAT 100.64/10 (Tailscale, NetBird) or IPv6 ULA fd00::/8.
    Vpn,
    /// The local network (RFC 1918, link-local): plain HTTP there can be sniffed on shared Wi-Fi.
    Lan,
    /// Anything else, including 0.0.0.0 and ::.
    Public,
}

/// Classifies a listen address.
pub fn exposure(addr: &SocketAddr) -> Exposure {
    match addr.ip() {
        std::net::IpAddr::V4(ip) => {
            let o = ip.octets();
            if ip.is_loopback() {
                Exposure::Loopback
            } else if o[0] == 100 && (64..128).contains(&o[1]) {
                Exposure::Vpn
            } else if ip.is_private() || ip.is_link_local() {
                Exposure::Lan
            } else {
                Exposure::Public
            }
        }
        std::net::IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            if ip.is_loopback() {
                Exposure::Loopback
            } else if (first & 0xff00) == 0xfd00 {
                Exposure::Vpn
            } else if (first & 0xffc0) == 0xfe80 || (first & 0xfe00) == 0xfc00 {
                Exposure::Lan
            } else {
                Exposure::Public
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::BridgeConfig;
    use crate::bridge::tests::bridge;
    use crate::model::{AgentEvent, PermissionRequest};

    fn setup() -> (Arc<Server>, String, Arc<crate::bridge::tests::FakeStarterHandle>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut devices = Devices::load(&dir.path().join("devices.json")).unwrap();
        let token = devices.pair("phone", 0).unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        (Server::new(b, Arc::new(Mutex::new(devices))), token, fake, dir)
    }

    fn req(method: &str, path: &str, token: Option<&str>, body: Value) -> Request {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            bearer: token.map(Into::into),
            body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
        }
    }

    fn json_of(r: &Response) -> Value {
        serde_json::from_slice(&r.body).unwrap()
    }

    #[test]
    fn needs_a_paired_token() {
        let (s, token, _, _d) = setup();
        assert_eq!(s.handle(&req("GET", "/v1/health", None, Value::Null)).status, 200);
        assert_eq!(s.handle(&req("GET", "/v1/sessions", None, Value::Null)).status, 401);
        assert_eq!(s.handle(&req("GET", "/v1/sessions", Some("nope"), Value::Null)).status, 401);
        assert_eq!(s.handle(&req("GET", "/v1/sessions", Some(&token), Value::Null)).status, 200);
        let page = s.handle(&req("GET", "/", None, Value::Null));
        assert_eq!(page.content_type, "text/html; charset=utf-8");
        assert!(!String::from_utf8(page.body).unwrap().contains(&token));
    }

    #[test]
    fn full_flow_over_the_api() {
        let (s, token, fake, dir) = setup();
        let t = Some(token.as_str());
        let r = s.handle(&req("POST", "/v1/sessions", t, json!({"agent":"codex","cwd":dir.path()})));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let id = json_of(&r)["id"].as_str().unwrap().to_owned();
        fake.emit(0, AgentEvent::Ready { agent_session_id: Some("th".into()) });

        let seq = json_of(&s.handle(&req("GET", "/v1/sessions", t, Value::Null)))["seq"].as_u64().unwrap();
        let r = s.handle(&req("POST", "/v1/utterance", t, json!({"text":"run the tests"})));
        assert_eq!(json_of(&r)["action"], "prompted");
        fake.emit(
            0,
            AgentEvent::Permission(PermissionRequest {
                id: "p1".into(),
                tool: "commandExecution".into(),
                title: "pnpm test".into(),
                detail: None,
            }),
        );
        let ups = json_of(&s.handle(&req("GET", &format!("/v1/updates?since={seq}&wait=0"), t, Value::Null)));
        let speak: Vec<&str> =
            ups["updates"].as_array().unwrap().iter().filter_map(|u| u["speak"].as_str()).collect();
        assert_eq!(speak, ["Codex wants to run pnpm test. Approve?"]);

        let r = s.handle(&req(
            "POST",
            &format!("/v1/sessions/{id}/decide"),
            t,
            json!({"request":"p1","decision":"deny"}),
        ));
        assert_eq!(r.status, 200);
        assert_eq!(fake.calls(), ["prompt:run the tests", "decide:p1:Deny"]);

        let r = s.handle(&req("GET", &format!("/v1/sessions/{id}"), t, Value::Null));
        assert_eq!(json_of(&r)["transcript"][0], json!({"role":"user","text":"run the tests"}));
        assert_eq!(s.handle(&req("DELETE", &format!("/v1/sessions/{id}"), t, Value::Null)).status, 200);
        assert_eq!(
            s.handle(&req("POST", &format!("/v1/sessions/{id}/prompt"), t, json!({"text":"x"}))).status,
            409
        );
    }

    #[test]
    fn bad_input_is_rejected() {
        let (s, token, _, dir) = setup();
        let t = Some(token.as_str());
        let r = s.handle(&req("POST", "/v1/sessions", t, json!({"agent":"vim","cwd":dir.path()})));
        assert_eq!(r.status, 400);
        let r = s.handle(&req("POST", "/v1/sessions", t, json!({"agent":"codex","cwd":"/nope/nope","x":1})));
        assert_eq!(r.status, 400);
        assert_eq!(s.handle(&req("GET", "/v1/sessions/not-a-uuid", t, Value::Null)).status, 404);
        assert_eq!(s.handle(&req("POST", "/v1/utterance", t, json!({"text":"yes"}))).status, 400);
        assert_eq!(s.handle(&req("GET", "/etc/passwd", None, Value::Null)).status, 404);
    }

    #[test]
    fn parses_http() {
        let raw = b"POST /v1/utterance?x=1 HTTP/1.1\r\nHost: a\r\nAuthorization: Bearer abc\r\nContent-Length: 2\r\n\r\n{}";
        let r = read_request(&mut &raw[..]).unwrap().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.query.as_str()), ("POST", "/v1/utterance", "x=1"));
        assert_eq!(r.bearer.as_deref(), Some("abc"));
        assert_eq!(r.body, b"{}");
        let big = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert_eq!(read_request(&mut big.as_bytes()).unwrap_err().status, 413);
        let chunked = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(read_request(&mut &chunked[..]).unwrap_err().status, 411);
        assert!(read_request(&mut &b""[..]).unwrap().is_none());
        let huge = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
        assert_eq!(read_request(&mut huge.as_bytes()).unwrap_err().status, 431);
    }

    #[test]
    fn listen_address_exposure() {
        let e = |s: &str| exposure(&s.parse().unwrap());
        assert_eq!(e("127.0.0.1:1"), Exposure::Loopback);
        assert_eq!(e("[::1]:1"), Exposure::Loopback);
        assert_eq!(e("100.92.1.2:1"), Exposure::Vpn);
        assert_eq!(e("[fd7a:115c::1]:1"), Exposure::Vpn);
        assert_eq!(e("192.168.1.5:1"), Exposure::Lan);
        assert_eq!(e("10.0.0.2:1"), Exposure::Lan);
        assert_eq!(e("0.0.0.0:1"), Exposure::Public);
        assert_eq!(e("[::]:1"), Exposure::Public);
        assert_eq!(e("100.200.0.1:1"), Exposure::Public);
        assert_eq!(e("8.8.8.8:1"), Exposure::Public);
    }

    #[test]
    fn agent_arguments_cannot_be_options() {
        assert!(is_safe_arg("claude-haiku-4-5") && is_safe_arg("gpt-5.1") && is_safe_arg("01a2-ff"));
        assert!(!is_safe_arg("--yolo") && !is_safe_arg("-m") && !is_safe_arg("a b") && !is_safe_arg(""));
        let (s, token, fake, dir) = setup();
        let r = s.handle(&req(
            "POST",
            "/v1/sessions",
            Some(&token),
            json!({"agent":"gemini","cwd":dir.path(),"model":"--yolo"}),
        ));
        assert_eq!(r.status, 400);
        assert!(fake.sinks.lock().unwrap().is_empty(), "no agent was started");
    }

    #[test]
    fn revoked_devices_lose_access_without_a_restart() {
        let (s, token, _, dir) = setup();
        let t = Some(token.as_str());
        assert_eq!(s.handle(&req("GET", "/v1/sessions", t, Value::Null)).status, 200);
        std::thread::sleep(Duration::from_millis(20));
        let mut other = Devices::load(&dir.path().join("devices.json")).unwrap();
        other.revoke("phone").unwrap();
        assert_eq!(s.handle(&req("GET", "/v1/sessions", t, Value::Null)).status, 401);
    }

    #[test]
    fn slow_clients_lose_their_slot() {
        let (s, _, _, _d) = setup();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || s.serve(listener));
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        // half a request, then silence: the server closes the connection after its read timeout
        write!(c, "GET /v1/health HTTP/1.1\r\n").unwrap();
        let t = std::time::Instant::now();
        let mut buf = Vec::new();
        let _ = c.read_to_end(&mut buf);
        assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());
    }

    /// Real sockets: a request over TCP gets a proper HTTP response.
    #[test]
    fn serves_over_tcp() {
        let (s, token, _, _d) = setup();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || s.serve(listener));
        let mut c = TcpStream::connect(addr).unwrap();
        write!(c, "GET /v1/sessions HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n\r\n").unwrap();
        let mut r = BufReader::new(c);
        let mut status = String::new();
        r.read_line(&mut status).unwrap();
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    }
}
