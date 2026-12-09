//! `HttpTarget` + `UploadQueue` against a tiny tus-like server on 127.0.0.1.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dint_store::{Store, UploadStatus};
use dint_sync::{
    CommitMeta, HttpTarget, SyncError, SyncItem, SyncPolicy, SyncTarget, UploadOutcome, UploadQueue,
    hash_bytes,
};

#[derive(Default)]
struct Upload {
    length: u64,
    data: Vec<u8>,
    complete: bool,
}

#[derive(Default)]
struct State {
    uploads: HashMap<String, Upload>,
    commits: Vec<serde_json::Value>,
    patch_offsets: Vec<u64>,
    /// On the n-th PATCH (1-based): keep this many body bytes, then drop the connection.
    cut_patch: Option<(usize, usize)>,
    patches: usize,
    token: String,
}

struct Server {
    base: String,
    state: Arc<Mutex<State>>,
}

impl Server {
    fn start(token: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/files/", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State { token: token.into(), ..State::default() }));
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { continue };
                let st = st.clone();
                std::thread::spawn(move || handle(conn, &st));
            }
        });
        Self { base, state }
    }
}

fn respond(mut s: &TcpStream, status: &str, headers: &[(&str, String)]) {
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = s.write_all(out.as_bytes());
}

fn handle(conn: TcpStream, st: &Mutex<State>) {
    conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(&conn);
    let mut line = String::new();
    if r.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_owned(), parts.next().unwrap_or("").to_owned());
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let hdr = |k: &str| headers.get(k).cloned().unwrap_or_default();

    let mut st = st.lock().unwrap();
    if hdr("authorization") != format!("Bearer {}", st.token) {
        return respond(&conn, "401 Unauthorized", &[]);
    }
    if hdr("tus-resumable") != "1.0.0" {
        return respond(&conn, "412 Precondition Failed", &[]);
    }
    let rest = path.strip_prefix("/files/").unwrap_or("");
    match (method.as_str(), rest) {
        ("HEAD", hash) => match st.uploads.get(hash) {
            None => respond(&conn, "404 Not Found", &[]),
            Some(u) => respond(
                &conn,
                "200 OK",
                &[
                    ("Upload-Offset", u.data.len().to_string()),
                    ("Upload-Length", u.length.to_string()),
                    ("Upload-Complete", u.complete.to_string()),
                ],
            ),
        },
        ("POST", "") => {
            let hash = hdr("dint-hash");
            let length = hdr("upload-length").parse().unwrap();
            st.uploads.entry(hash).or_insert(Upload { length, ..Upload::default() });
            respond(&conn, "201 Created", &[("Upload-Offset", "0".into())]);
        }
        ("PATCH", hash) => {
            st.patches += 1;
            let offset: u64 = hdr("upload-offset").parse().unwrap();
            let n = st.patches;
            let cut = st.cut_patch.filter(|(at, _)| *at == n).map(|(_, keep)| keep);
            let Some(u) = st.uploads.get_mut(hash) else { return respond(&conn, "404 Not Found", &[]) };
            if offset != u.data.len() as u64 {
                let have = u.data.len().to_string();
                return respond(&conn, "409 Conflict", &[("Upload-Offset", have)]);
            }
            let take = cut.unwrap_or(len).min(len);
            let mut body = vec![0u8; take];
            r.read_exact(&mut body).unwrap();
            u.data.extend_from_slice(&body);
            st.patch_offsets.push(offset);
            if cut.is_some() {
                // Like a real tus server: keep what arrived, then the connection dies.
                let _ = conn.shutdown(std::net::Shutdown::Both);
                return;
            }
            let new = st.uploads[hash].data.len().to_string();
            respond(&conn, "204 No Content", &[("Upload-Offset", new)]);
        }
        ("POST", p) if p.ends_with("/commit") => {
            let hash = p.trim_end_matches("/commit");
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).unwrap();
            let meta: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let Some(u) = st.uploads.get_mut(hash) else { return respond(&conn, "404 Not Found", &[]) };
            if hash_bytes(&u.data).to_hex() != hash || u.data.len() as u64 != u.length {
                return respond(&conn, "422 Unprocessable Entity", &[]);
            }
            u.complete = true;
            st.commits.push(meta);
            respond(&conn, "204 No Content", &[]);
        }
        _ => respond(&conn, "400 Bad Request", &[]),
    }
}

const CHUNK: usize = 4096;

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn upload_is_interrupted_mid_chunk_and_resumes_at_server_offset() {
    let server = Server::start("tok");
    let target = HttpTarget::with_timeout(&server.base, Some("tok".into()), Duration::from_secs(10)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bytes = data(4 * CHUNK + 123);
    let path = dir.path().join("meeting.ogg");
    std::fs::write(&path, &bytes).unwrap();
    let hash = hash_bytes(&bytes);

    let store = Store::open_in_memory().unwrap();
    let policy = SyncPolicy { meeting_audio: true, ..SyncPolicy::default() };
    let q = UploadQueue::new(&store).with_chunk_size(CHUNK).with_policy(policy);
    let e = q
        .enqueue(
            &path,
            SyncItem::MeetingAudio,
            &target,
            Some("m/x.ogg".into()),
            serde_json::json!({"track": "mic"}),
        )
        .unwrap();
    assert_eq!(e.target, server.base);

    // 3rd PATCH: server receives 1000 of 4096 bytes, then the connection drops.
    server.state.lock().unwrap().cut_patch = Some((3, 1000));
    let out = q.upload_one(&target, &e).unwrap();
    assert!(matches!(out, UploadOutcome::Retrying { offset, .. } if offset == 2 * CHUNK as u64), "{out:?}");
    let stored = q.entry(e.id).unwrap().unwrap();
    assert_eq!(stored.offset, 2 * CHUNK as u64);

    // Retry: HEAD says the server has 2*4096+1000; continue exactly there.
    let out = q.upload_one(&target, &q.entry(e.id).unwrap().unwrap()).unwrap();
    let resumed = 2 * CHUNK as u64 + 1000;
    assert_eq!(
        out,
        UploadOutcome::Uploaded { resumed_from: resumed, bytes_sent: bytes.len() as u64 - resumed }
    );
    let st = server.state.lock().unwrap();
    assert_eq!(st.patch_offsets, [0, 4096, 8192, 9192, 13288]);
    let up = &st.uploads[&hash.to_hex()];
    assert!(up.complete);
    assert_eq!(up.data, bytes);
    assert_eq!(st.commits[0]["relative_path"], "m/x.ogg");
    assert_eq!(st.commits[0]["extra"]["track"], "mic");
    drop(st);
    assert_eq!(q.entry(e.id).unwrap().unwrap().status, UploadStatus::Done);
    assert!(target.has(&hash).unwrap());
}

#[test]
fn protocol_details_dedupe_conflict_and_auth() {
    let server = Server::start("tok");
    let target = HttpTarget::new(server.base.trim_end_matches('/'), Some("tok".into())).unwrap();
    let bytes = data(10_000);
    let hash = hash_bytes(&bytes);

    assert!(!target.has(&hash).unwrap());
    assert_eq!(target.offset(&hash, bytes.len() as u64).unwrap(), 0);
    assert_eq!(target.put_chunk(&hash, 0, &bytes[..5000]).unwrap(), 5000);
    assert!(matches!(
        target.put_chunk(&hash, 0, &bytes[..10]),
        Err(SyncError::OffsetMismatch { expected: 5000 })
    ));
    assert_eq!(target.offset(&hash, bytes.len() as u64).unwrap(), 5000);
    assert!(!target.has(&hash).unwrap(), "incomplete upload is not 'has'");
    target.put_chunk(&hash, 5000, &bytes[5000..]).unwrap();
    let meta = CommitMeta {
        hash,
        size: 10_000,
        item: SyncItem::Dictations,
        relative_path: None,
        extra: serde_json::json!({}),
    };
    target.commit(&meta).unwrap();
    assert!(target.has(&hash).unwrap());

    // Queue dedupes against the server.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, &bytes).unwrap();
    let store = Store::open_in_memory().unwrap();
    let q = UploadQueue::new(&store);
    let e = q.enqueue(&path, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
    assert_eq!(q.upload_one(&target, &e).unwrap(), UploadOutcome::Deduplicated);
    assert_eq!(server.state.lock().unwrap().commits.len(), 2);

    // Wrong token → permanent failure, no retry loop.
    let bad = HttpTarget::new(&server.base, Some("nope".into())).unwrap();
    let err = bad.has(&hash).unwrap_err();
    assert!(!err.is_transient(), "{err}");
    let other = dir.path().join("b.txt");
    std::fs::write(&other, b"other content").unwrap();
    let e = q.enqueue(&other, SyncItem::Dictations, &bad, None, serde_json::json!({})).unwrap();
    assert!(matches!(q.upload_one(&bad, &e).unwrap(), UploadOutcome::Failed { .. }));
    assert_eq!(q.entry(e.id).unwrap().unwrap().status, UploadStatus::Failed);

    // Server down → transient.
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/files/", l.local_addr().unwrap())
    };
    let down = HttpTarget::with_timeout(&dead, None, Duration::from_secs(2)).unwrap();
    assert!(down.has(&hash).unwrap_err().is_transient());
}
