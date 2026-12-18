//! A tiny HTTP/1.1 stand-in for the CDN, written with `std::net` only.
//!
//! * serves files from memory or from a folder (`GET /<path>`), one request per connection;
//! * `Range: bytes=N-` answered with 206 and `Content-Range` (or ignored, refused with 416, or answered with a
//!   wrong or missing `Content-Range`, on request);
//! * fault injection: drop the connection once (or on every response) after N body bytes, stall once,
//!   redirects, forced statuses, a delay between body chunks, a delayed or one-byte-at-a-time response head,
//!   chunked and close-delimited bodies (no `Content-Length`), a cap on the size of a 206;
//! * a file is only served from the folder it was given: a path with `:`, `\\` or `..` in it, or a symlink
//!   that leads out of the folder, answers 404;
//! * a log of every request (path, Range header, all headers) for the tests to look at.
//!
//! Used by `tests/web_mirror.rs` and, through `#[path]`, by `examples/standin.rs`.
#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Bytes the server can serve.
#[derive(Clone)]
pub enum Content {
    Mem(Arc<Vec<u8>>),
    Disk(PathBuf),
}

impl Content {
    fn len(&self) -> std::io::Result<u64> {
        match self {
            Content::Mem(v) => Ok(v.len() as u64),
            Content::Disk(p) => Ok(std::fs::metadata(p)?.len()),
        }
    }

    /// A reader positioned at byte `start`.
    fn open(&self, start: u64) -> std::io::Result<Box<dyn Read>> {
        match self {
            Content::Mem(v) => Ok(Box::new(std::io::Cursor::new(v[start as usize..].to_vec()))),
            Content::Disk(p) => {
                let mut f = File::open(p)?;
                f.seek(SeekFrom::Start(start))?;
                Ok(Box::new(f))
            }
        }
    }
}

/// What the server does wrong (or differently) on purpose. Change it at any time with `StandIn::set`.
#[derive(Clone, Default)]
pub struct Behavior {
    /// Answer a Range request with 200 and the whole file.
    pub ignore_range: bool,
    /// Answer every Range request with 416.
    pub always_416: bool,
    /// For the next response with more than N body bytes: send N bytes, then close the connection. Used once.
    pub drop_once_after: Option<usize>,
    /// Same, but the connection stays open and silent for the given time (a stalled socket). Used once.
    pub stall_once_after: Option<(usize, Duration)>,
    /// Restrict the two faults above to this request path (no leading slash).
    pub fault_path: Option<String>,
    /// Request path (no leading slash) -> Location header value.
    pub redirects: HashMap<String, String>,
    /// Request path -> status code to answer with, empty body.
    pub status_override: HashMap<String, u16>,
    /// Sleep between body chunks of 64 KiB.
    pub chunk_delay: Duration,
    /// Answer a Range request with a 206 whose `Content-Range` is wrong (see `BadContentRange`).
    pub bad_content_range: Option<BadContentRange>,
    /// Like `drop_once_after`, but on every matching response, not only the first (a link that keeps
    /// breaking).
    pub drop_always_after: Option<usize>,
    /// Break every response whose bytes cover this absolute offset of the file, right before that byte (a
    /// link that always dies at the same place: a resume from there gets no byte at all).
    pub drop_always_at_offset: Option<u64>,
    /// Send bodies with `Transfer-Encoding: chunked` and no `Content-Length` (restricted by `fault_path`).
    pub chunked: bool,
    /// Send bodies with neither `Content-Length` nor chunking: the body ends when the server closes the
    /// connection (restricted by `fault_path`).
    pub close_delimited: bool,
    /// Sleep this long before sending the response head (restricted by `fault_path`).
    pub header_delay: Option<Duration>,
    /// Send the response head one byte at a time with this pause between bytes (restricted by `fault_path`).
    pub header_trickle: Option<Duration>,
    /// Cap the body of a 206 at this many bytes; `Content-Range` says so truthfully (a server that hands
    /// out ranges in pieces).
    pub max_range_len: Option<u64>,
}

/// A broken answer to a Range request (a faulty proxy or CDN edge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadContentRange {
    /// 206 with a `Content-Range` that starts at byte 0 and a body that really starts there, not at the
    /// requested byte.
    StartsAtZero,
    /// 206 with the right bytes but no `Content-Range` header at all.
    Missing,
}

/// One request as the server saw it.
#[derive(Clone, Debug)]
pub struct RequestLog {
    /// Path without the leading slash and without a query.
    pub path: String,
    /// Value of the Range header, if any.
    pub range: Option<String>,
    /// All headers, names lower-cased.
    pub headers: HashMap<String, String>,
}

struct Shared {
    files: Mutex<HashMap<String, Content>>,
    dir: Option<PathBuf>,
    behavior: Mutex<Behavior>,
    log: Mutex<Vec<RequestLog>>,
    stop: AtomicBool,
}

/// A running stand-in server. Stops when dropped.
pub struct StandIn {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl StandIn {
    /// Serve in-memory files on a free port of 127.0.0.1.
    pub fn start(files: Vec<(String, Vec<u8>)>) -> StandIn {
        let map = files
            .into_iter()
            .map(|(k, v)| (k, Content::Mem(Arc::new(v))))
            .collect();
        Self::launch(map, None, 0).expect("bind stand-in server")
    }

    /// Serve a folder (every file below it, by relative path) on `port` (0 = any free port).
    pub fn start_dir(dir: &Path, port: u16) -> std::io::Result<StandIn> {
        Self::launch(HashMap::new(), Some(dir.to_path_buf()), port)
    }

    fn launch(
        files: HashMap<String, Content>,
        dir: Option<PathBuf>,
        port: u16,
    ) -> std::io::Result<StandIn> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            files: Mutex::new(files),
            dir,
            behavior: Mutex::new(Behavior::default()),
            log: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let sh = shared.clone();
        let thread = std::thread::spawn(move || {
            for conn in listener.incoming() {
                if sh.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(s) = conn {
                    let sh2 = sh.clone();
                    std::thread::spawn(move || {
                        let _ = handle(s, &sh2);
                    });
                }
            }
        });
        Ok(StandIn {
            addr,
            shared,
            thread: Some(thread),
        })
    }

    /// `http://127.0.0.1:<port>/` (with trailing slash).
    pub fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    /// Add or replace an in-memory file.
    pub fn put(&self, path: &str, bytes: Vec<u8>) {
        self.shared
            .files
            .lock()
            .unwrap()
            .insert(path.to_string(), Content::Mem(Arc::new(bytes)));
    }

    pub fn set(&self, f: impl FnOnce(&mut Behavior)) {
        f(&mut self.shared.behavior.lock().unwrap());
    }

    pub fn requests(&self) -> Vec<RequestLog> {
        self.shared.log.lock().unwrap().clone()
    }

    pub fn requests_for(&self, path: &str) -> Vec<RequestLog> {
        self.requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }

    pub fn clear_log(&self) {
        self.shared.log.lock().unwrap().clear();
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr); // wake the accept loop
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        206 => "Partial Content",
        302 => "Found",
        404 => "Not Found",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn read_head(s: &mut TcpStream) -> std::io::Result<String> {
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    while data.len() < 32 * 1024 {
        if s.read(&mut byte)? == 0 {
            break;
        }
        data.push(byte[0]);
        if data.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// How the body of a response is framed.
#[derive(Clone, Copy)]
enum Framing {
    Length(u64),
    Chunked,
    /// No length at all: the end of the connection is the end of the body.
    CloseDelimited,
}

fn head_text(code: u16, headers: &[(&str, String)], framing: Framing) -> String {
    let mut h = format!("HTTP/1.1 {} {}\r\n", code, reason(code));
    for (k, v) in headers {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    match framing {
        Framing::Length(len) => h.push_str(&format!("Content-Length: {len}\r\n")),
        Framing::Chunked => h.push_str("Transfer-Encoding: chunked\r\n"),
        Framing::CloseDelimited => {}
    }
    h.push_str("Connection: close\r\n\r\n");
    h
}

fn send_head(
    s: &mut TcpStream,
    code: u16,
    headers: &[(&str, String)],
    len: u64,
) -> std::io::Result<()> {
    s.write_all(head_text(code, headers, Framing::Length(len)).as_bytes())
}

fn find_content(sh: &Shared, path: &str) -> Option<Content> {
    if let Some(c) = sh.files.lock().unwrap().get(path) {
        return Some(c.clone());
    }
    let dir = sh.dir.as_ref()?;
    // `:` is refused so a Windows `C:` component cannot replace the folder (`PathBuf::push` of a path
    // with a drive letter does), and a backslash or NUL cannot smuggle a separator in.
    if path.is_empty()
        || path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == ".." || c.contains(':'))
        || path.contains('\\')
        || path.contains('\0')
    {
        return None;
    }
    let mut p = dir.clone();
    for c in path.split('/') {
        p.push(c);
    }
    // Symlinks are followed only while they stay inside the served folder.
    let root = dir.canonicalize().ok()?;
    let real = p.canonicalize().ok()?;
    if real.starts_with(&root) && real.is_file() {
        Some(Content::Disk(real))
    } else {
        None
    }
}

fn handle(mut s: TcpStream, sh: &Shared) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_nodelay(true)?;
    let head = read_head(&mut s)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let path = target
        .trim_start_matches('/')
        .split('?')
        .next()
        .unwrap_or("")
        .to_string();
    let range = headers.get("range").cloned();
    sh.log.lock().unwrap().push(RequestLog {
        path: path.clone(),
        range: range.clone(),
        headers: headers.clone(),
    });

    if method != "GET" {
        send_head(&mut s, 500, &[], 0)?;
        return Ok(());
    }
    let beh = sh.behavior.lock().unwrap().clone();

    if let Some(to) = beh.redirects.get(&path) {
        send_head(&mut s, 302, &[("Location", to.clone())], 0)?;
        return Ok(());
    }
    if let Some(code) = beh.status_override.get(&path) {
        send_head(&mut s, *code, &[], 0)?;
        return Ok(());
    }
    let content = match find_content(sh, &path) {
        Some(c) => c,
        None => {
            send_head(&mut s, 404, &[], 0)?;
            return Ok(());
        }
    };
    let total = content.len()?;

    // Range handling: only "bytes=N-" is understood (that is all the launcher sends).
    let mut start = 0u64;
    let mut partial = false;
    if let Some(r) = range.as_deref() {
        if beh.always_416 {
            send_head(
                &mut s,
                416,
                &[("Content-Range", format!("bytes */{total}"))],
                0,
            )?;
            return Ok(());
        }
        if !beh.ignore_range {
            let spec = r.trim().strip_prefix("bytes=").unwrap_or("");
            if let Some((a, _)) = spec.split_once('-') {
                if let Ok(n) = a.trim().parse::<u64>() {
                    if n >= total {
                        send_head(
                            &mut s,
                            416,
                            &[("Content-Range", format!("bytes */{total}"))],
                            0,
                        )?;
                        return Ok(());
                    }
                    start = n;
                    partial = true;
                    if beh.bad_content_range == Some(BadContentRange::StartsAtZero) {
                        start = 0;
                    }
                }
            }
        }
    }
    let mut body_len = total - start;
    if partial {
        if let Some(cap) = beh.max_range_len {
            body_len = body_len.min(cap);
        }
    }
    let (code, mut hdrs) = if partial {
        let hdrs = if beh.bad_content_range == Some(BadContentRange::Missing) {
            vec![]
        } else {
            vec![(
                "Content-Range",
                format!(
                    "bytes {}-{}/{}",
                    start,
                    (start + body_len).saturating_sub(1),
                    total
                ),
            )]
        };
        (206, hdrs)
    } else {
        (200, vec![])
    };
    hdrs.push(("Content-Type", "application/octet-stream".to_string()));

    // Framing, delays and faults can be limited to one request path with `fault_path`.
    let on_path = beh.fault_path.as_ref().is_none_or(|fp| *fp == path);
    let framing = if on_path && beh.chunked {
        Framing::Chunked
    } else if on_path && beh.close_delimited {
        Framing::CloseDelimited
    } else {
        Framing::Length(body_len)
    };
    if on_path {
        if let Some(d) = beh.header_delay {
            std::thread::sleep(d);
        }
    }
    let head = head_text(code, &hdrs, framing);
    match beh.header_trickle {
        Some(pause) if on_path => {
            for b in head.as_bytes() {
                s.write_all(&[*b])?;
                s.flush()?;
                std::thread::sleep(pause);
            }
        }
        _ => s.write_all(head.as_bytes())?,
    }

    // Faults apply to the first matching response that is big enough (the "always" kind to every one).
    let fault_applies = |n: usize| body_len > n as u64 && on_path;
    let mut drop_at = None;
    let mut stall = None;
    {
        let mut live = sh.behavior.lock().unwrap();
        if let Some(n) = live.drop_once_after {
            if fault_applies(n) {
                live.drop_once_after = None;
                drop_at = Some(n);
            }
        }
        if drop_at.is_none() {
            if let Some(n) = live.drop_always_after {
                if fault_applies(n) {
                    drop_at = Some(n);
                }
            }
        }
        if drop_at.is_none() && on_path {
            if let Some(x) = live.drop_always_at_offset {
                if start <= x && x < start + body_len {
                    drop_at = Some((x - start) as usize);
                }
            }
        }
        if drop_at.is_none() {
            if let Some((n, d)) = live.stall_once_after {
                if fault_applies(n) {
                    live.stall_once_after = None;
                    stall = Some((n, d));
                }
            }
        }
    }

    let limit: u64 = drop_at
        .or(stall.map(|(n, _)| n))
        .map(|n| n as u64)
        .unwrap_or(body_len);
    let mut src = content.open(start)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut sent = 0u64;
    while sent < limit {
        let want = ((limit - sent) as usize).min(buf.len());
        src.read_exact(&mut buf[..want])?;
        if matches!(framing, Framing::Chunked) {
            s.write_all(format!("{want:x}\r\n").as_bytes())?;
            s.write_all(&buf[..want])?;
            s.write_all(b"\r\n")?;
        } else {
            s.write_all(&buf[..want])?;
        }
        sent += want as u64;
        if !beh.chunk_delay.is_zero() && sent < limit {
            std::thread::sleep(beh.chunk_delay);
        }
    }
    if drop_at.is_some() {
        s.flush()?;
        let _ = s.shutdown(Shutdown::Both);
        return Ok(());
    }
    if let Some((_, d)) = stall {
        s.flush()?;
        std::thread::sleep(d);
        let _ = s.shutdown(Shutdown::Both);
        return Ok(());
    }
    if matches!(framing, Framing::Chunked) {
        s.write_all(b"0\r\n\r\n")?;
    }
    s.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// helpers for building test mirrors

/// Deterministic pseudo-random bytes (xorshift), so tests need no files.
pub fn pseudo_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Manifest JSON (as the CDN's make-manifest tool writes it) for in-memory files. Built with `serde_json`,
/// so a path with a quote or a backslash in it is escaped properly.
pub fn manifest_json(version: &str, files: &[(String, Vec<u8>)]) -> String {
    let entries: Vec<serde_json::Value> = files
        .iter()
        .map(|(p, d)| serde_json::json!({ "path": p, "size": d.len(), "sha256": sha256_hex(d) }))
        .collect();
    let mut text =
        serde_json::to_string(&serde_json::json!({ "version": version, "files": entries }))
            .expect("a manifest is always valid JSON");
    text.push('\n');
    text
}

/// The four files every valid manifest needs, plus Wildstar.exe and a version file, with a `blocks.pack` of
/// `pack_len` bytes. Contents are fake: the stand-in tests use a fake opener instead of a real index.
pub fn small_mirror(pack_len: usize) -> Vec<(String, Vec<u8>)> {
    vec![
        ("blocks.idx".to_string(), pseudo_bytes(1, 4096)),
        ("16042/Patch.index.bin".to_string(), pseudo_bytes(2, 20)),
        ("16042/Bootstrap.index.bin".to_string(), pseudo_bytes(3, 20)),
        ("version.txt".to_string(), b"16042\n".to_vec()),
        ("Wildstar.exe".to_string(), pseudo_bytes(4, 10_000)),
        ("blocks.pack".to_string(), pseudo_bytes(5, pack_len)),
    ]
}

/// Serve `files` plus the manifest listing them.
pub fn start_mirror(files: Vec<(String, Vec<u8>)>) -> StandIn {
    let manifest = manifest_json("16042", &files);
    let mut all = files;
    all.push(("manifest.json".to_string(), manifest.into_bytes()));
    StandIn::start(all)
}

/// Serve `served` while the manifest lists `listed`: a mirror whose files differ from what its manifest
/// promises (a file that is shorter or longer on the server).
pub fn start_mirror_serving(
    listed: &[(String, Vec<u8>)],
    served: Vec<(String, Vec<u8>)>,
) -> StandIn {
    let manifest = manifest_json("16042", listed);
    let mut all = served;
    all.push(("manifest.json".to_string(), manifest.into_bytes()));
    StandIn::start(all)
}

/// Walk a folder and write `manifest.json` into it (hashing every file, streamed). Returns the file count.
/// The manifest itself and `*.part` / `*.sha256` leftovers are skipped. Order: path, ascending.
pub fn write_manifest_for_dir(dir: &Path) -> std::io::Result<usize> {
    fn walk(base: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(base)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel_path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let kind = e.file_type()?;
            if kind.is_symlink() {
                // never listed: the server only follows links that stay inside the folder, and a
                // manifest must not name a file it cannot get
                continue;
            }
            if kind.is_dir() {
                walk(&e.path(), &rel_path, out)?;
            } else if rel_path != "manifest.json"
                && !name.ends_with(".part")
                && !name.ends_with(".sha256")
            {
                out.push((rel_path, e.path()));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    let mut entries = Vec::new();
    for (rel, p) in &files {
        let mut f = File::open(p)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut size = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            size += n as u64;
        }
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        entries.push(serde_json::json!({ "path": rel, "size": size, "sha256": hex }));
    }
    let mut json =
        serde_json::to_string(&serde_json::json!({ "version": "16042", "files": entries }))
            .expect("a manifest is always valid JSON");
    json.push('\n');
    std::fs::write(dir.join("manifest.json"), json)?;
    Ok(files.len())
}
