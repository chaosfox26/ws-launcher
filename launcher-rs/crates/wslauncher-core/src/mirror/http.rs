//! `HttpMirrorSource`: a mirror published over HTTP(S), such as the WS Launcher CDN (SPEC-A 8.4-8.7).
//!
//! It downloads the files listed in the mirror's `manifest.json` into a cache folder, checks each one
//! against the manifest's size and SHA-256, and then reads the cache exactly like a `LocalMirrorSource`
//! (every `MirrorSource` method is delegated to one opened over the cache).
//!
//! Downloads resume. A broken connection is retried from the byte it stopped at, and a cancelled or failed
//! install leaves the partial file (`*.part`) in the cache, so the next Install continues it instead of
//! starting the 17.6 GB over. A finished file gets a `.sha256` marker, so it is not hashed again.
//!
//! Differences from the C# (all recorded in the report of the worker that wrote this):
//! * the retry counter restarts only when the part grows past the furthest it has ever been during this
//!   file (a per-file high-water mark, SPEC-A F9 as tightened by audit item net-2), so a link that keeps
//!   breaking at the same place, or a server that keeps refusing the resume and starting over, still gives
//!   up after the retry limit;
//! * the size the server announces (`Content-Length` of a 200, `Content-Range` end and total of a 206) is
//!   compared with the manifest before a byte is stored: a mismatch fails at once with a size message
//!   instead of downloading the file again and again (audit item net-1);
//! * every request runs on its own short-lived thread and the attempt loop waits for it in slices of
//!   100 ms, so Cancel is answered within a fraction of a second even while the server is silent or
//!   trickling its answer; the receive-response and resolve timeouts bound the head of the answer
//!   (audit item net-3);
//! * a 416 answer only means "range refused" when a Range was sent (a 416 for a plain request is an
//!   ordinary failed attempt, so it cannot loop forever);
//! * a manifest entry of size 0 gets an empty file and its marker without any request (F6);
//! * a read-stall timeout (60 s without a byte) is retriable, so a dead socket cannot hang forever;
//! * a 4xx answer other than 408/429 (a wrong address, a missing file) fails at once instead of being
//!   retried 12 times (about 4 minutes of waiting, 1+2+4+8+16+7x30 = 241 s, plus the time of each
//!   attempt); 5xx, 408 and 429 are still retried;
//! * what is retried: dropped connections and other transport errors, 5xx, 408 and 429. Everything else
//!   fails at once: other 4xx, a leftover 1xx/3xx answer (also a redirect without a usable address, a
//!   redirect loop or a redirect ureq cannot follow; certificate errors stay retried), and
//!   every local error on the `.part` file (disk full, read-only folder, no permission...) except
//!   `Interrupted`, because waiting cannot cure those;
//! * a resume request (`Range` sent) is only trusted when the answer is 206 with a `Content-Range` that
//!   starts at the byte asked for; anything else throws the part away and starts the file again;
//! * a download source must start with `https://` (the SHA-256 values in the manifest travel over the same
//!   connection, so on plain http whoever sits on the network can swap both); only the machine itself
//!   (`127.0.0.1`, `::1`, `localhost`) may use plain http, for the test stand-in. When the address is https
//!   both agents are `https_only`, which ureq also applies to every redirect hop, so an https mirror cannot
//!   send the launcher on to plain http (audit item #6, formats-1 and net-9);
//! * every failure that reaches the player says what was being done and to which file ("Could not write
//!   <cache>/blocks.pack.part: ..."), not only the bare system text (audit item net-5);
//! * next to every `.part` file sits `<file>.part.hash`, the SHA-256 the manifest promised for it. A part
//!   whose record names another hash (the mirror published a new version of the file) is deleted before it
//!   is resumed. A part without a record (left by an older launcher) is trusted as before (net-6);
//! * the whole download holds an exclusive lock on `<cache>/download.lock`; a second launcher downloading into
//!   the same cache stops at once with a plain message instead of writing into the same `.part` (net-7);
//! * a finished file is made durable in this order: the part is synced, the marker is written through a
//!   synced temporary file (unique name), the part is renamed, the folder is synced (Unix). A right-sized
//!   file without a valid marker (a crash between the steps, or a marker lost) is hashed again instead of
//!   downloaded again (failure-paths-7, net-11, concurrency-7);
//! * "File too large" while writing (FAT32 stops at 4 GB per file) deletes the stuck part and says so
//!   (fs-kinds-3).

use crate::error::{Error, Result};
use crate::manifest::{Manifest, ManifestFile, MANIFEST_NAME, PACK_NAME};
use crate::mirror::MirrorSource;
use crate::progress::{CancelToken, Phase, Progress, Report};
use crate::text::{format_gb, hide_cdn_host_str, mirror_cache_id, USER_AGENT};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Largest manifest accepted (the real one is a few KB).
const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024;
/// Read size of the body loop and of the hash loop.
const CHUNK: usize = 1 << 20;
/// The lock file inside a cache folder (see the module docs). Never deleted.
pub const LOCK_NAME: &str = "download.lock";

/// `<root>/cache/mirror-<id>` where `id` = first 12 hex of SHA-256 of the URL without trailing slashes
/// (SPEC-A 8.4). `portable_root` is the launcher's data folder.
pub fn http_cache_dir(portable_root: &Path, url: &str) -> PathBuf {
    portable_root
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(url)))
}

/// How long to sleep between retries. Receives the cancel token so a real sleeper can wake early;
/// the fetch loop checks the token itself after the call.
pub type Sleeper = Arc<dyn Fn(Duration, &CancelToken) + Send + Sync>;
/// Opens the finished cache as a mirror. The default is `LocalMirrorSource::open`; tests substitute one.
pub type Opener = Arc<dyn Fn(&Path) -> Result<Box<dyn MirrorSource>> + Send + Sync>;

/// Tunables. `Default` is the production behaviour.
#[derive(Clone)]
pub struct HttpOptions {
    /// Connect timeout (C#: 30 s).
    pub connect_timeout: Duration,
    /// A read that gets no byte for this long fails and is retried (recommended addition, 60 s).
    pub read_timeout: Duration,
    /// The manifest request as a whole (C#: 60 s).
    pub manifest_timeout: Duration,
    /// The answer's head (status line and headers) of a file request must be complete this long after the
    /// request was sent, however slowly it trickles in (60 s). A body read has its own `read_timeout`.
    pub response_timeout: Duration,
    /// Looking up the server's name (30 s).
    pub resolve_timeout: Duration,
    /// Retries per file (C#: 12).
    pub max_retries: u32,
    /// Minimum time between two "Downloading ..." reports (C#: 250 ms).
    pub progress_interval: Duration,
    /// Ignore `HTTP_PROXY` and friends (tests talk to 127.0.0.1).
    pub no_proxy: bool,
    pub sleeper: Sleeper,
    pub opener: Opener,
}

impl Default for HttpOptions {
    fn default() -> Self {
        HttpOptions {
            connect_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(60),
            manifest_timeout: Duration::from_secs(60),
            response_timeout: Duration::from_secs(60),
            resolve_timeout: Duration::from_secs(30),
            max_retries: 12,
            progress_interval: Duration::from_millis(250),
            no_proxy: false,
            sleeper: Arc::new(real_sleep),
            opener: Arc::new(default_open),
        }
    }
}

fn real_sleep(d: Duration, cancel: &CancelToken) {
    let end = Instant::now() + d;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

fn default_open(cache: &Path) -> Result<Box<dyn MirrorSource>> {
    Ok(Box::new(crate::mirror::local::LocalMirrorSource::open(
        cache,
    )?))
}

/// The wait before retry number `attempt` (0-based): 1, 2, 4, 8, 16, then 30 seconds (SPEC-A 8.5).
pub fn retry_wait(attempt: u32) -> Duration {
    Duration::from_secs(30.min(1u64 << attempt.min(5)))
}

/// What one request attempt ended with.
enum AttemptEnd {
    /// The part now has the full size.
    Complete,
    /// The server refused our Range request (416) or answered it with something that does not continue
    /// the part (not a 206, or a `Content-Range` that starts elsewhere): delete the part and ask again.
    RangeRefused,
    /// The server sent a legitimate piece of the file (a 206 that ends before the file does) and the
    /// connection ended cleanly: ask for the rest at once, no wait.
    Partial,
}

/// Why an attempt failed.
enum Fail {
    /// Not retried.
    Fatal(Error),
    /// Retried (up to the limit) after a wait. The text is shown as "Connection problem (...)".
    Retry(String),
}

/// A local error on the `.part` file (create, open, write). Waiting does not cure a full disk, a read-only
/// folder or a missing permission, so these fail at once; only `Interrupted` (a signal) is tried again.
/// The text names the action and the file (net-5).
fn io_fail(action: &str, path: &Path, e: std::io::Error) -> Fail {
    if e.kind() == std::io::ErrorKind::Interrupted {
        Fail::Retry(e.to_string())
    } else {
        Fail::Fatal(Error::io_at(action, path, &e))
    }
}

/// The largest file a FAT32 drive holds: 4 GiB minus one byte.
const FAT32_MAX_FILE: u64 = 0xFFFF_FFFF;

/// A failed write to the `.part` file. "File too large" (EFBIG on Linux, ERROR_FILE_TOO_LARGE on Windows)
/// is a FAT32 drive refusing a file over 4 GB: the part is stuck at the limit and would count as
/// downloaded for ever, so it is deleted and the text names the limit (fs-kinds-3). The caller has closed
/// the part already (Windows cannot delete an open file).
fn write_failure(e: std::io::Error, part: &Path, f: &ManifestFile) -> Fail {
    // Windows may report the FAT32 limit as "disk full" (ERROR_DISK_FULL) instead of "file too large"
    // (not verified on a real FAT32 drive, so both are accepted). A genuinely full disk is told apart
    // by the part not sitting exactly at the limit: FAT32 stops at 4 GiB minus one byte.
    let at_fat32_limit = e.kind() == std::io::ErrorKind::StorageFull
        && f.size > FAT32_MAX_FILE
        && file_len(part) == FAT32_MAX_FILE;
    if e.kind() == std::io::ErrorKind::FileTooLarge || at_fat32_limit {
        let _ = fs::remove_file(part);
        let _ = fs::remove_file(record_of(part));
        return Fail::Fatal(Error::msg(format!(
            "{} is {} GB, but the drive it is being saved to does not accept a file that large (drives formatted as FAT32 stop at 4 GB per file). The unfinished download was deleted. Pick a data folder on a drive formatted as NTFS, exFAT or ext4 and try Install again.",
            f.path,
            format_gb(f.size)
        )));
    }
    io_fail("write", part, e)
}

/// An answer that retrying the same request cannot improve: a leftover 1xx or 3xx (no usable redirect),
/// or a 4xx other than 408 (timeout) and 429 (slow down). 5xx, 408 and 429 are temporary.
fn is_permanent_status(code: u16) -> bool {
    (100..200).contains(&code) || ((300..500).contains(&code) && code != 408 && code != 429)
}

/// ureq turns a redirect (3xx other than 304) that has no `Location`, or a broken one, into a protocol
/// error instead of an answer. The server will say the same thing again, so it is not retried. The error
/// type of the protocol layer is not public API, so its two fixed texts are matched.
fn is_bad_redirect(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Protocol(p) => {
            let t = p.to_string();
            t.starts_with("missing a location header")
                || t.starts_with("location header is malformed")
        }
        _ => false,
    }
}

/// A parsed `Content-Range` of a 206: `bytes <first>-<last>/<total>`; the total is `None` for `*`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct ContentRange {
    first: u64,
    last: u64,
    total: Option<u64>,
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let rest = value.trim();
    let (unit, rest) = rest.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = rest.trim_start().split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let first: u64 = first.trim().parse().ok()?;
    let last: u64 = last.trim().parse().ok()?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    (last >= first).then_some(ContentRange { first, last, total })
}

/// The plain-English text for a file whose size on the server is not the size the manifest promises.
/// `got` is what the server announced (`None` when it only ended early without saying).
fn size_mismatch(path: &str, want: u64, got: Option<u64>) -> Error {
    match got {
        Some(g) if g > want => Error::msg(format!(
            "{path} is larger on the server than the manifest says."
        )),
        Some(g) => Error::msg(format!(
            "{path} is smaller on the server than the manifest says ({g} bytes instead of {want}), so it cannot be completed. The mirror's file list and its files do not match."
        )),
        None => Error::msg(format!(
            "{path} ends early on the server: the manifest says {want} bytes. The mirror's file list and its files do not match."
        )),
    }
}

fn status_text(code: u16) -> String {
    let reason = ureq::http::StatusCode::from_u16(code)
        .ok()
        .and_then(|s| s.canonical_reason());
    match reason {
        Some(r) => format!("Response status code does not indicate success: {code} ({r})."),
        None => format!("Response status code does not indicate success: {code}."),
    }
}

/// Shown when ureq refuses a hop that is not https (`https_only`), i.e. an https mirror redirecting to http.
const UNPROTECTED_REDIRECT: &str = "The server tried to send the download to an address that starts with http://, which is not protected, so the download was stopped. Try another download source.";

/// A request failure in the player's words: `https_only` and a refused certificate get their own text.
fn request_text(e: &ureq::Error) -> String {
    match e {
        ureq::Error::RequireHttpsOnly(_) => UNPROTECTED_REDIRECT.to_string(),
        other => crate::net::plain_request_text(other.to_string()),
    }
}

/// `s` with a full stop at its end unless it already ends like a sentence.
fn sentence(s: &str) -> String {
    let t = s.trim_end();
    if t.ends_with(['.', '!', '?']) {
        t.to_string()
    } else {
        format!("{t}.")
    }
}

/// Is the host the machine itself? Only these may use plain http (the test stand-in).
fn is_loopback_host(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    }
}

/// Checks a download source address and returns it with a trailing `/` and whether it is https.
/// It must be http(s) with a host; plain http is accepted only for the machine itself (`127.0.0.1`, `::1`,
/// `localhost`), because the checksums in the manifest travel over the same connection as the files, so
/// anyone on the network could swap both (audit item #6).
fn parse_base(base_url: &str) -> Result<(String, bool)> {
    let mut base = base_url.trim().to_string();
    if !base.ends_with('/') {
        base.push('/');
    }
    let parsed = url::Url::parse(&base).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    });
    let Some(u) = parsed else {
        return Err(Error::msg(format!("Not an http(s) address: {base_url}")));
    };
    let https = u.scheme() == "https";
    if !https && !is_loopback_host(&u) {
        return Err(Error::msg(
            "This download address starts with http://, which is not protected: anyone on the same network could swap the downloaded files for different ones. Use an address that starts with https://.",
        ));
    }
    // The address that was checked is the address that is used (the parser's normal form), so the
    // check and the requests cannot read different hosts out of one odd spelling.
    Ok((u.as_str().to_string(), https))
}

/// Says whether `base_url` may be used as a download source (see `parse_base`), so a settings page or the
/// command line can refuse a bad address before anything is downloaded.
pub fn check_download_source(base_url: &str) -> Result<()> {
    parse_base(base_url).map(|_| ())
}

/// The agents for file requests and for the manifest. With `https_only` (an https source) ureq refuses
/// every request that is not https, redirect hops included.
fn build_agents(opts: &HttpOptions, https_only: bool) -> (ureq::Agent, ureq::Agent) {
    // No Accept-Encoding is sent and nothing is decoded (the `gzip` feature of ureq is off): the
    // bytes of the file are received raw. Redirects are followed by ureq (up to 10).
    let mut b = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(https_only)
        .user_agent(USER_AGENT)
        .tls_config(crate::net::platform_tls())
        .timeout_resolve(Some(opts.resolve_timeout))
        .timeout_connect(Some(opts.connect_timeout))
        .timeout_recv_response(Some(opts.response_timeout))
        .timeout_per_read(Some(opts.read_timeout));
    if opts.no_proxy {
        b = b.proxy(None);
    }
    let mut mb = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(https_only)
        .user_agent(USER_AGENT)
        .tls_config(crate::net::platform_tls())
        .timeout_resolve(Some(opts.resolve_timeout))
        .timeout_connect(Some(opts.connect_timeout))
        .timeout_global(Some(opts.manifest_timeout));
    if opts.no_proxy {
        mb = mb.proxy(None);
    }
    (b.build().into(), mb.build().into())
}

/// A mirror downloaded over HTTP(S). See the module docs.
pub struct HttpMirrorSource {
    base: String,
    cache: PathBuf,
    agent: ureq::Agent,
    manifest_agent: ureq::Agent,
    opts: HttpOptions,
    manifest: Mutex<Option<Arc<Manifest>>>,
    inner: RwLock<Option<Box<dyn MirrorSource>>>,
}

impl HttpMirrorSource {
    /// `base_url` is the folder URL holding `manifest.json`, e.g. the CDN base address. A missing trailing
    /// `/` is added. `cache_dir` is where the files are kept (created when the first file is written).
    pub fn new(base_url: &str, cache_dir: impl AsRef<Path>) -> Result<Self> {
        Self::with_options(base_url, cache_dir, HttpOptions::default())
    }

    pub fn with_options(
        base_url: &str,
        cache_dir: impl AsRef<Path>,
        opts: HttpOptions,
    ) -> Result<Self> {
        let (base, https) = parse_base(base_url)?;
        let cache = std::path::absolute(cache_dir.as_ref())
            .unwrap_or_else(|_| cache_dir.as_ref().to_path_buf());
        let (agent, manifest_agent) = build_agents(&opts, https);

        Ok(HttpMirrorSource {
            base,
            cache,
            agent,
            manifest_agent,
            opts,
            manifest: Mutex::new(None),
            inner: RwLock::new(None),
        })
    }

    /// The cache folder (absolute).
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    /// The base URL as used (trailing slash included). Contains the CDN host: never show it.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    // ---------------------------------------------------------------- manifest

    /// Fetch and validate the manifest (once per instance) and return `(total, remaining)` bytes:
    /// the size of the whole mirror and how much of it is not in the cache yet (`.part` files count as
    /// already downloaded).
    pub fn load_manifest(&self) -> Result<(u64, u64)> {
        self.load_manifest_with(&CancelToken::new())
    }

    /// `load_manifest` that checks the token first (the request itself cannot be interrupted; it has a 60 s limit).
    pub fn load_manifest_with(&self, cancel: &CancelToken) -> Result<(u64, u64)> {
        cancel.check()?;
        let m = self.manifest_arc()?;
        let total = m.total_size();
        let remaining = self.remaining_of(&m);
        Ok((total, remaining))
    }

    fn manifest_arc(&self) -> Result<Arc<Manifest>> {
        let mut slot = self.manifest.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(m) = slot.as_ref() {
            return Ok(m.clone());
        }
        let url = format!("{}{}", self.base, MANIFEST_NAME);
        let list_failed = |why: String| {
            Error::msg(format!(
                "Could not read the mirror's file list ({MANIFEST_NAME}): {}",
                sentence(&why)
            ))
        };
        let mut resp = self
            .manifest_agent
            .get(&url)
            .call()
            .map_err(|e| list_failed(request_text(&e)))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(list_failed(status_text(status)));
        }
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(MAX_MANIFEST_BYTES)
            .read_to_vec()
            .map_err(|e| list_failed(e.to_string()))?;
        let text = String::from_utf8_lossy(&bytes);
        let m = Arc::new(Manifest::parse(&text)?);
        *slot = Some(m.clone());
        Ok(m)
    }

    /// The validated manifest, once `load_manifest` (or `prepare`) has succeeded.
    pub fn manifest(&self) -> Option<Arc<Manifest>> {
        self.manifest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Total size of the mirror in bytes (after `load_manifest`).
    pub fn total_bytes(&self) -> Option<u64> {
        self.manifest().map(|m| m.total_size())
    }

    /// Bytes still to download (after `load_manifest`), counting what is already in `.part` files as done.
    pub fn remaining_bytes(&self) -> Option<u64> {
        let m = self.manifest()?;
        Some(self.remaining_of(&m))
    }

    /// Bytes of the files that are not in the cache yet, minus what their `.part` files already hold.
    /// Saturating: a hostile manifest cannot overflow the sum.
    fn remaining_of(&self, m: &Manifest) -> u64 {
        m.files
            .iter()
            .filter(|f| !self.is_cached(f))
            .fold(0u64, |a, f| {
                let have = if self.is_unmarked_full(f) {
                    f.size
                } else {
                    self.part_length(f)
                };
                a.saturating_add(f.size.saturating_sub(have))
            })
    }

    /// Loud notes about an incomplete manifest (missing layouts or `Wildstar.exe`, finding F5).
    pub fn warnings(&self) -> Vec<String> {
        self.manifest().map(|m| m.warnings()).unwrap_or_default()
    }

    // ---------------------------------------------------------------- cache state

    fn cache_file(&self, rel: &str) -> PathBuf {
        let mut p = self.cache.clone();
        for c in rel.split('/') {
            p.push(c);
        }
        p
    }

    fn is_cached(&self, f: &ManifestFile) -> bool {
        let p = self.cache_file(&f.path);
        let check = || -> std::io::Result<bool> {
            let meta = match fs::metadata(&p) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if !meta.is_file() || meta.len() != f.size {
                return Ok(false);
            }
            match fs::read_to_string(suffixed(&p, ".sha256")) {
                Ok(t) => Ok(t.trim() == f.sha256),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            }
        };
        check().unwrap_or(false)
    }

    /// A right-sized file that has no marker: it only needs to be hashed again, not downloaded (it is
    /// checked when the install runs).
    fn is_unmarked_full(&self, f: &ManifestFile) -> bool {
        let p = self.cache_file(&f.path);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() == f.size)
            && matches!(
                fs::metadata(suffixed(&p, ".sha256")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
    }

    fn part_length(&self, f: &ManifestFile) -> u64 {
        let part = suffixed(&self.cache_file(&f.path), ".part");
        if matches!(part_record(&part, &f.sha256), Record::Other) {
            return 0; // made for another version of the file: it is deleted when the file is fetched
        }
        let n = file_len(&part);
        if n <= f.size {
            n
        } else {
            0
        }
    }

    // ---------------------------------------------------------------- download

    fn download_all(&self, report: Report, cancel: &CancelToken) -> Result<()> {
        report(Progress::new(
            Phase::Download,
            0.0,
            "Reading the mirror's file list…",
        ));
        self.load_manifest_with(cancel)?;
        let m = self.manifest_arc()?;
        let total = m.total_size();

        // Small files first, the pack last; stable for equal sizes.
        let mut order: Vec<&ManifestFile> = m.files.iter().collect();
        order.sort_by_key(|f| f.size);

        let mut done = 0u64;
        // Taken when the first file has to be downloaded (a cache that is complete, and maybe on a
        // read-only drive, needs no lock) and held to the end.
        let mut lock: Option<File> = None;
        for f in order {
            cancel.check()?;
            if !self.is_cached(f) {
                if lock.is_none() {
                    lock = Some(self.lock_cache()?);
                }
                // Another launcher may have finished this file while this one waited for the lock.
                if !self.is_cached(f) {
                    self.fetch(f, done, total, report, cancel)?;
                }
            }
            done = done.saturating_add(f.size);
        }
        drop(lock);
        report(Progress::new(Phase::Download, 100.0, "Download complete."));
        Ok(())
    }

    /// Takes the exclusive lock on the cache folder (`LOCK_NAME`) for the whole download. A second
    /// launcher gets a plain message at once instead of writing into the same `.part` files (net-7). The
    /// lock goes when the returned file is dropped, or when the program ends, however it ends.
    fn lock_cache(&self) -> Result<File> {
        fs::create_dir_all(&self.cache)
            .map_err(|e| Error::io_at("create the folder", &self.cache, &e))?;
        let path = self.cache.join(LOCK_NAME);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| Error::io_at("create", &path, &e))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(fs::TryLockError::WouldBlock) => Err(Error::msg(format!(
                "Another WS Launcher window or command is already downloading into {}. Wait for it to finish, or close it, and try again.",
                self.cache.display()
            ))),
            // A file system that has no locks at all: go on without, as before.
            Err(fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => {
                Ok(file)
            }
            Err(fs::TryLockError::Error(e)) => Err(Error::io_at("lock", &path, &e)),
        }
    }

    fn fetch(
        &self,
        f: &ManifestFile,
        done_before: u64,
        total: u64,
        report: Report,
        cancel: &CancelToken,
    ) -> Result<()> {
        let dest = self.cache_file(&f.path);
        let part = suffixed(&dest, ".part");
        let marker = suffixed(&dest, ".sha256");
        let record = record_of(&part);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir).map_err(|e| Error::io_at("create the folder", dir, &e))?;
        }
        // A marker that names another hash was written for an older version of the file (the mirror
        // published a new one): that file is known to be wrong, so it is replaced without being hashed
        // (on the 17.6 GB pack that read would be wasted). A missing, unreadable or odd marker says
        // nothing, so the file is hashed below.
        let stale_marker = fs::read_to_string(&marker).is_ok_and(|t| {
            let t = t.trim();
            t.len() == 64
                && t.bytes().all(|b| b.is_ascii_hexdigit())
                && !t.eq_ignore_ascii_case(&f.sha256)
        });
        remove_if_exists(&marker).map_err(|e| Error::io_at("remove", &marker, &e))?;

        let pct = |bytes: u64| 100.0 * (done_before + bytes) as f64 / total.max(1) as f64;

        // A right-sized file with no valid marker (a crash between the steps of finishing a file, or a
        // marker that was lost): hash it instead of downloading it again (net-11, concurrency-7).
        if stale_marker {
            remove_if_exists(&dest).map_err(|e| Error::io_at("remove", &dest, &e))?;
        } else if fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() == f.size) {
            report(Progress::new(
                Phase::Download,
                pct(f.size),
                format!("Checking {}…", f.path),
            ));
            let sum = sha256_file(&dest, cancel).map_err(|e| e.at("read", &dest))?;
            if sum == f.sha256 {
                // The bytes may come from an older launcher that never synced them: make them durable
                // before a marker vouches for them. A file that cannot be opened for writing (read-only)
                // cannot be synced this way; the marker write below fails the same way if the folder is
                // read-only too.
                if let Ok(file) = OpenOptions::new().write(true).open(&dest) {
                    file.sync_all()
                        .map_err(|e| Error::io_at("write", &dest, &e))?;
                }
                write_synced(&marker, f.sha256.as_bytes())
                    .map_err(|e| Error::io_at("write", &marker, &e))?;
                if let Some(dir) = dest.parent() {
                    sync_dir(dir);
                }
                let _ = remove_if_exists(&part);
                let _ = remove_if_exists(&record);
                return Ok(());
            }
            // Same size, other content: it is replaced by the download.
            remove_if_exists(&dest).map_err(|e| Error::io_at("remove", &dest, &e))?;
        }

        // A part made for another hash than the manifest names now (the mirror published a new version
        // of the file) must not be resumed: its tail would only be found wrong after the download (net-6).
        let part_is_ours = match part_record(&part, &f.sha256) {
            Record::Same => true,
            Record::Missing => false,
            Record::Other => {
                remove_if_exists(&part).map_err(|e| Error::io_at("remove", &part, &e))?;
                remove_if_exists(&record).map_err(|e| Error::io_at("remove", &record, &e))?;
                false
            }
        };
        if file_len(&part) > f.size {
            remove_if_exists(&part).map_err(|e| Error::io_at("remove", &part, &e))?;
        }
        if !part_is_ours {
            // A new part, or one an older launcher left without a record (it is trusted as before).
            write_synced(&record, f.sha256.as_bytes())
                .map_err(|e| Error::io_at("write", &record, &e))?;
        }
        let clock = Instant::now();
        let start_len = file_len(&part);
        let mut last_report: Option<Instant> = None;
        let mut progress = |have: u64| {
            if let Some(t) = last_report {
                if t.elapsed() < self.opts.progress_interval && have < f.size {
                    return;
                }
            }
            last_report = Some(Instant::now());
            let secs = clock.elapsed().as_secs_f64().max(0.001);
            let mbps = (have.saturating_sub(start_len)) as f64 / 1_048_576.0 / secs;
            report(Progress::new(
                Phase::Download,
                pct(have),
                format!(
                    "Downloading {} · {} / {} GB · {:.0} MB/s",
                    f.path,
                    format_gb(done_before + have),
                    format_gb(total),
                    mbps
                ),
            ));
        };

        // `attempt` counts the failures since the part last grew past `high`, the furthest it has ever
        // been during this file (audit item net-2): a link that keeps breaking at the same place, a
        // server that keeps refusing the resume and a server that ignores ranges all make no progress
        // past `high`, so they run out of retries instead of looping for ever.
        let mut attempt: u32 = 0;
        let mut high = file_len(&part);
        loop {
            cancel.check()?;
            let have = file_len(&part);
            if have == f.size {
                break;
            }
            match self.attempt(f, have, &part, cancel, &mut progress) {
                Ok(AttemptEnd::Complete) => break,
                Ok(AttemptEnd::RangeRefused) => {
                    // C#: delete the part and ask again; this uses up an attempt number, no wait, no
                    // message. It counts against the limit too, so a server that refuses every resume
                    // cannot make the launcher start the file over without end.
                    remove_if_exists(&part).map_err(|e| Error::io_at("remove", &part, &e))?;
                    if attempt >= self.opts.max_retries {
                        return Err(Error::msg(format!(
                            "The server keeps refusing to continue the download of {}, so the install was stopped. Try Install again later.",
                            f.path
                        )));
                    }
                    attempt += 1;
                }
                Ok(AttemptEnd::Partial) => {
                    let kept = file_len(&part);
                    if kept > high {
                        high = kept;
                        attempt = 0;
                    } else if attempt >= self.opts.max_retries {
                        return Err(Error::msg(format!(
                            "The server keeps stopping the download of {} early without getting any further, so the install was stopped. Try Install again later.",
                            f.path
                        )));
                    } else {
                        attempt += 1;
                    }
                }
                Err(Fail::Fatal(e)) => return Err(e),
                Err(Fail::Retry(msg)) => {
                    cancel.check()?;
                    let kept = file_len(&part);
                    // Deviation (F9, tightened by net-2): only an attempt that took the part past its
                    // furthest point so far starts the count again.
                    if kept > high {
                        high = kept;
                        attempt = 0;
                    }
                    if attempt >= self.opts.max_retries {
                        return Err(Error::msg(format!(
                            "Could not download {}: {} The server did not recover after {} retries, so the install was stopped. Try Install again later.",
                            f.path,
                            sentence(&msg),
                            self.opts.max_retries
                        )));
                    }
                    let wait = retry_wait(attempt);
                    report(Progress::new(
                        Phase::Download,
                        pct(kept),
                        format!(
                            "Connection problem ({}). Retrying in {} s…",
                            hide_cdn_host_str(&msg),
                            wait.as_secs()
                        ),
                    ));
                    (self.opts.sleeper)(wait, cancel);
                    cancel.check()?;
                    attempt += 1;
                }
            }
        }

        // Verify. A size-0 entry never made a part file: create it (and the marker) here (F6).
        cancel.check()?;
        if !part.exists() {
            File::create(&part).map_err(|e| Error::io_at("write", &part, &e))?;
        }
        report(Progress::new(
            Phase::Download,
            pct(f.size),
            format!("Checking {}…", f.path),
        ));
        let sum = sha256_file(&part, cancel).map_err(|e| e.at("read", &part))?;
        if sum != f.sha256 {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(&record);
            return Err(Error::msg(format!(
                "{} downloaded but its checksum does not match the mirror's manifest, so it was discarded. Try Install again.",
                f.path
            )));
        }
        // Durable order (failure-paths-7, net-11, concurrency-7): the data first, then the marker
        // (through a synced temporary file), then the rename, then the folder. A crash anywhere leaves a
        // right-sized part or file that is hashed again, never a marker that vouches for lost bytes.
        OpenOptions::new()
            .write(true)
            .open(&part)
            .and_then(|p| p.sync_all())
            .map_err(|e| Error::io_at("write", &part, &e))?;
        remove_if_exists(&dest).map_err(|e| Error::io_at("replace", &dest, &e))?;
        write_synced(&marker, f.sha256.as_bytes())
            .map_err(|e| Error::io_at("write", &marker, &e))?;
        fs::rename(&part, &dest).map_err(|e| Error::io_at("move into place", &dest, &e))?;
        if let Some(dir) = dest.parent() {
            sync_dir(dir);
        }
        let _ = remove_if_exists(&record);
        Ok(())
    }

    /// One request. `have` = bytes already in the part file.
    ///
    /// The request and the body reads run on a helper thread (`run_request`); this function waits for its
    /// messages in short slices and checks the cancel token between them, so Cancel is prompt even when the
    /// server is silent or trickles its headers. A cancelled attempt leaves the helper to end by itself
    /// when its next read times out (at most `read_timeout` or `response_timeout`); it never writes to
    /// the part, only this function does.
    fn attempt(
        &self,
        f: &ManifestFile,
        have: u64,
        part: &Path,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64),
    ) -> std::result::Result<AttemptEnd, Fail> {
        let url = format!("{}{}", self.base, f.path);
        let range = (have > 0).then(|| format!("bytes={have}-"));
        let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(4);
        let agent = self.agent.clone();
        std::thread::Builder::new()
            .name("wslauncher-download".into())
            .spawn(move || run_request(agent, url, range, tx))
            .map_err(|e| Fail::Fatal(Error::msg(format!("Could not start the download: {e}"))))?;

        let head = match next_msg(&rx, cancel)? {
            Msg::Head(h) => h,
            Msg::Failed(fail) => return Err(fail),
            Msg::Chunk(_) | Msg::End => return Err(lost_helper()),
        };
        let status = head.status;
        let mut have = have;
        if have > 0 && status == 200 {
            have = 0; // the server ignored the range: start over, the part is truncated below
        } else if have > 0 && status == 416 {
            return Ok(AttemptEnd::RangeRefused);
        }
        if !(200..300).contains(&status) {
            // A 4xx is the server saying the request itself is wrong (a bad address, a missing file):
            // asking again cannot help, so it fails at once, and so does a leftover 1xx or 3xx. 408
            // (timeout) and 429 (slow down) are temporary and stay retried, as do all 5xx (owner's
            // ruling, 16 Dec 2026).
            if is_permanent_status(status) {
                return Err(Fail::Fatal(Error::msg(format!(
                    "Could not download {}: {}",
                    f.path,
                    status_text(status)
                ))));
            }
            return Err(Fail::Retry(status_text(status)));
        }

        // What the server says about the size of what it sends, compared with the manifest before a
        // byte is stored (net-1). `expected_end` is the offset the body should stop at when the server
        // said so (a 206 states its last byte).
        let mut expected_end = None;
        if status == 206 {
            // Only a 206 whose Content-Range starts at the byte we asked for can be appended to the part;
            // anything else would corrupt it, so the part is thrown away and the file asked for again
            // from byte 0.
            let cr = head.content_range.as_deref().and_then(parse_content_range);
            match cr {
                Some(cr) if cr.first == have => {
                    if let Some(total) = cr.total {
                        if total != f.size {
                            return Err(Fail::Fatal(size_mismatch(&f.path, f.size, Some(total))));
                        }
                    }
                    if cr.last >= f.size {
                        return Err(Fail::Fatal(size_mismatch(
                            &f.path,
                            f.size,
                            Some(cr.last.saturating_add(1)),
                        )));
                    }
                    expected_end = Some(cr.last + 1);
                }
                _ => return Ok(AttemptEnd::RangeRefused),
            }
        } else if have > 0 {
            // A resume request got a 2xx that is neither 200 nor 206: not something to append.
            return Ok(AttemptEnd::RangeRefused);
        } else if let Some(len) = head.content_length {
            // A whole-file answer must be exactly the size the manifest promises.
            if len != f.size {
                return Err(Fail::Fatal(size_mismatch(&f.path, f.size, Some(len))));
            }
            expected_end = Some(len);
        }
        if let Some(len) = head.content_length {
            if have.saturating_add(len) > f.size {
                return Err(Fail::Fatal(size_mismatch(
                    &f.path,
                    f.size,
                    Some(have.saturating_add(len)),
                )));
            }
        }

        let mut out = if have == 0 {
            File::create(part)
        } else {
            OpenOptions::new().append(true).open(part)
        }
        .map_err(|e| io_fail("write", part, e))?;

        loop {
            match next_msg(&rx, cancel)? {
                Msg::Chunk(data) => {
                    let n = data.len() as u64;
                    if have + n > f.size {
                        return Err(Fail::Fatal(size_mismatch(&f.path, f.size, Some(have + n))));
                    }
                    if let Err(e) = out.write_all(&data) {
                        drop(out); // closed before the part may be deleted (Windows)
                        return Err(write_failure(e, part, f));
                    }
                    have += n;
                    progress(have);
                }
                Msg::End => break,
                Msg::Failed(fail) => return Err(fail),
                Msg::Head(_) => return Err(lost_helper()),
            }
        }
        if have == f.size {
            return Ok(AttemptEnd::Complete);
        }
        // The body ended without an error but the file is not complete.
        if head.chunked && status != 206 && have > 0 {
            // A chunked answer that ended cleanly (a cut connection is an error, not an end) says the
            // file really is this short.
            return Err(Fail::Fatal(size_mismatch(&f.path, f.size, Some(have))));
        }
        if expected_end == Some(have) {
            // A 206 that ended where it said it would, short of the end of the file: a legitimate piece.
            return Ok(AttemptEnd::Partial);
        }
        Err(Fail::Retry("The connection closed early.".to_string()))
    }

    // ---------------------------------------------------------------- after the download

    /// Delete the big `blocks.pack` from the cache (after a finished install), keeping the small files.
    /// The inner mirror is dropped first so its memory map is released. Every file is tried; the first error
    /// that is not "not found" is returned (the C# swallowed them; callers may log or ignore it).
    ///
    /// While another launcher is downloading into this cache (it holds `LOCK_NAME`) nothing is deleted
    /// and a `WouldBlock` error with a plain text is returned: removing its `.part` would break its download.
    pub fn delete_pack(&self) -> std::io::Result<()> {
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = None;
        // No lock file means nobody is downloading (the downloader creates it before its first byte).
        // A file system without locks, or a lock file that cannot be opened, goes on without the lock.
        let _lock = match OpenOptions::new()
            .write(true)
            .open(self.cache.join(LOCK_NAME))
        {
            Ok(file) => match file.try_lock() {
                Ok(()) => Some(file),
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        format!(
                            "Another WS Launcher window or command is downloading into {} right now",
                            self.cache.display()
                        ),
                    ));
                }
                Err(fs::TryLockError::Error(_)) => None,
            },
            Err(_) => None,
        };
        let pack = self.cache.join(PACK_NAME);
        let mut first_err = None;
        for p in [
            pack.clone(),
            suffixed(&pack, ".sha256"),
            suffixed(&pack, ".part"),
            record_of(&suffixed(&pack, ".part")),
        ] {
            if let Err(e) = remove_if_exists(&p) {
                first_err.get_or_insert(e);
            }
        }
        match first_err {
            None => Ok(()),
            Some(e) => Err(e),
        }
    }

    fn with_inner<T>(&self, f: impl FnOnce(&dyn MirrorSource) -> Result<T>) -> Result<T> {
        let guard = self.inner.read().unwrap_or_else(|p| p.into_inner());
        match guard.as_deref() {
            Some(src) => f(src),
            None => Err(Error::msg("The mirror has not been downloaded yet.")),
        }
    }
}

impl MirrorSource for HttpMirrorSource {
    /// Download and verify everything into the cache, then open it as a mirror folder.
    fn prepare(&self, report: Report, cancel: &CancelToken) -> Result<()> {
        self.download_all(report, cancel)?;
        // Release a previous mapping before opening the cache again.
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = None;
        let opened = (self.opts.opener)(&self.cache)?;
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = Some(opened);
        Ok(())
    }

    fn write_block_to_file(&self, hash_hex: &str, path: &Path) -> Result<()> {
        self.with_inner(|s| s.write_block_to_file(hash_hex, path))
    }

    fn write_named_index(&self, name: &str, out: &Path) -> Result<()> {
        self.with_inner(|s| s.write_named_index(name, out))
    }

    fn write_launcher_exe(&self, out: &Path) -> Result<bool> {
        self.with_inner(|s| s.write_launcher_exe(out))
    }

    /// `false` before `prepare` has finished (the C# threw; a `bool` cannot).
    fn has_layout(&self, module: &str) -> bool {
        let guard = self.inner.read().unwrap_or_else(|p| p.into_inner());
        guard.as_deref().is_some_and(|s| s.has_layout(module))
    }

    fn assemble_archive(&self, module: &str, out: &Path, cancel: &CancelToken) -> Result<()> {
        self.with_inner(|s| s.assemble_archive(module, out, cancel))
    }

    /// Forwarded to the opened cache (`None` before `prepare` has finished), so a web install gets the same
    /// archive-length check as a local one.
    fn layout_total_size(&self, module: &str) -> Option<u64> {
        let guard = self.inner.read().unwrap_or_else(|p| p.into_inner());
        guard.as_deref().and_then(|s| s.layout_total_size(module))
    }
}

// -------------------------------------------------------------------- the request thread

/// What the request thread tells the attempt loop.
enum Msg {
    /// The answer's head arrived.
    Head(Head),
    /// The next piece of the body.
    Chunk(Vec<u8>),
    /// The body ended without an error.
    End,
    /// The request or a body read failed.
    Failed(Fail),
}

/// The parts of an answer's head the attempt loop needs.
struct Head {
    status: u16,
    content_range: Option<String>,
    content_length: Option<u64>,
    chunked: bool,
}

/// How long the attempt loop sleeps between looks at the cancel token while it waits for the thread.
const SLICE: Duration = Duration::from_millis(100);

/// The next message of the request thread, or `Fatal(Cancelled)` as soon as the token is cancelled.
fn next_msg(
    rx: &std::sync::mpsc::Receiver<Msg>,
    cancel: &CancelToken,
) -> std::result::Result<Msg, Fail> {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        if cancel.is_cancelled() {
            return Err(Fail::Fatal(Error::Cancelled));
        }
        match rx.recv_timeout(SLICE) {
            Ok(m) => return Ok(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(lost_helper()),
        }
    }
}

/// The request thread ended without a final message (it panicked): treated as a broken connection.
fn lost_helper() -> Fail {
    Fail::Retry("The download stopped unexpectedly.".to_string())
}

/// Turns what `ureq` returns for a failed request into retry or give up.
fn call_failure(e: ureq::Error) -> Fail {
    match e {
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => Fail::Fatal(Error::msg(e.to_string())),
        ureq::Error::RequireHttpsOnly(_) => Fail::Fatal(Error::msg(UNPROTECTED_REDIRECT)),
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => Fail::Fatal(Error::msg(
            "The server keeps redirecting and never gives the file.",
        )),
        other if is_bad_redirect(&other) => Fail::Fatal(Error::msg(format!(
            "The server answered with a redirect that has no usable address ({other})."
        ))),
        other => Fail::Retry(other.to_string()),
    }
}

/// Body of the request thread: send the request, report the head, then pass the body on in pieces.
/// Ends (and drops its end of the channel) when the attempt loop has gone away.
fn run_request(
    agent: ureq::Agent,
    url: String,
    range: Option<String>,
    tx: std::sync::mpsc::SyncSender<Msg>,
) {
    let mut req = agent.get(&url);
    if let Some(r) = range {
        req = req.header("Range", r);
    }
    let mut resp = match req.call() {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(Msg::Failed(call_failure(e)));
            return;
        }
    };
    let status = resp.status().as_u16();
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let head = Head {
        status,
        content_range: header("content-range"),
        content_length: header("content-length").and_then(|v| v.trim().parse().ok()),
        chunked: header("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked")),
    };
    if tx.send(Msg::Head(head)).is_err() || !(200..300).contains(&status) {
        return;
    }
    let mut body = resp.body_mut().as_reader();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let msg = match body.read(&mut buf) {
            Ok(0) => Msg::End,
            Ok(n) => Msg::Chunk(buf[..n].to_vec()),
            Err(e) => Msg::Failed(Fail::Retry(e.to_string())),
        };
        let last = !matches!(msg, Msg::Chunk(_));
        if tx.send(msg).is_err() || last {
            return;
        }
    }
}

// -------------------------------------------------------------------- small helpers

fn suffixed(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// The record beside a `.part` file: `<dest>.part` -> `<dest>.part.hash`.
fn record_of(part: &Path) -> PathBuf {
    suffixed(part, ".hash")
}

/// What the record beside a part says about the hash the manifest names now.
enum Record {
    /// No record: the part comes from an older launcher (or is new) and is trusted as before.
    Missing,
    /// The part was made for this hash.
    Same,
    /// The part was made for another hash (or the record cannot be read): do not resume it.
    Other,
}

fn part_record(part: &Path, want: &str) -> Record {
    match fs::read_to_string(record_of(part)) {
        Ok(t) if t.trim() == want => Record::Same,
        Ok(_) => Record::Other,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Record::Missing,
        Err(_) => Record::Other,
    }
}

/// Writes `bytes` to `path` so that a crash leaves either the old file or the whole new one, on disk: a
/// temporary file with a unique name in the same folder, synced, then renamed over `path`.
fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = suffixed(
        path,
        &format!(
            ".{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ),
    );
    let written = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Makes a rename inside `dir` durable (Unix; Windows has no way to sync a folder). Best effort: a file
/// system that refuses is not a reason to fail a download that is complete and verified.
#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

fn file_len(p: &Path) -> u64 {
    fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn remove_if_exists(p: &Path) -> std::io::Result<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Streamed SHA-256 of a file as 64 lowercase hex characters, checking the cancel token between reads.
pub fn sha256_file(path: &Path, cancel: &CancelToken) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 * CHUNK];
    loop {
        cancel.check()?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let digest = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest.iter() {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_sequence() {
        let w: Vec<u64> = (0..12).map(|a| retry_wait(a).as_secs()).collect();
        assert_eq!(w, vec![1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30]);
    }

    #[test]
    fn cache_dir_matches_the_real_cdn_folder() {
        let p = http_cache_dir(
            Path::new("data"),
            "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/",
        );
        assert_eq!(
            p,
            Path::new("data").join("cache").join("mirror-a9679fd6167e")
        );
        let q = http_cache_dir(
            Path::new("data"),
            "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042",
        );
        assert_eq!(p, q);
    }

    #[test]
    fn bad_addresses_are_refused() {
        for bad in [
            "",
            "ftp://x/y",
            "not a url",
            "gopher://x/y",
            "http://",
            "plain/relative",
        ] {
            let e = HttpMirrorSource::new(bad, "cache-x")
                .err()
                .expect(bad)
                .to_string();
            assert_eq!(e, format!("Not an http(s) address: {bad}"));
        }
        assert!(HttpMirrorSource::new(" http://127.0.0.1:1/a ", "cache-x").is_ok());
    }

    #[test]
    fn plain_http_is_refused_except_for_the_machine_itself() {
        let refused = [
            "http://example.com/wildstar/",
            "http://cdn.example.com:8080/x",
            "HTTP://203.0.113.5/x/",
            "http://192.168.1.20/x/",
            "http://[2001:db8::1]/x/",
            // looks like the machine itself, is not
            "http://127.0.0.1.example.com/x/",
            "http://localhost.example.com/x/",
            "http://user@example.com/x/",
        ];
        for bad in refused {
            let e = HttpMirrorSource::new(bad, "cache-x")
                .err()
                .unwrap_or_else(|| panic!("{bad} must be refused"))
                .to_string();
            assert_eq!(
                e,
                "This download address starts with http://, which is not protected: anyone on the same network could swap the downloaded files for different ones. Use an address that starts with https://.",
                "{bad}"
            );
            assert!(check_download_source(bad).is_err(), "{bad}");
        }
        for ok in [
            "http://127.0.0.1:8080/x",
            "http://localhost/x",
            "http://LOCALHOST:9/x/",
            "http://[::1]:7/x/",
            "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/",
            "https://example.com",
            "https://127.0.0.1:1/",
        ] {
            assert!(HttpMirrorSource::new(ok, "cache-x").is_ok(), "{ok}");
            assert!(check_download_source(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn both_agents_use_the_shared_certificate_roots() {
        let s = HttpMirrorSource::new("https://example.com/x/", "cache-x").unwrap();
        let shared = crate::net::platform_tls();
        for a in [&s.agent, &s.manifest_agent] {
            assert_eq!(
                std::mem::discriminant(a.config().tls_config().root_certs()),
                std::mem::discriminant(shared.root_certs())
            );
        }
    }

    #[test]
    fn an_https_source_builds_https_only_agents_and_a_loopback_one_does_not() {
        let s = HttpMirrorSource::new("https://example.com/x/", "cache-x").unwrap();
        assert!(s.agent.config().https_only());
        assert!(s.manifest_agent.config().https_only());
        let l = HttpMirrorSource::new("http://127.0.0.1:1/x/", "cache-x").unwrap();
        assert!(!l.agent.config().https_only());
        assert!(!l.manifest_agent.config().https_only());
    }

    /// ureq checks `https_only` for every hop of a request (`call_run` runs once per redirect hop with the
    /// same config), so the refusal of a first plain-http request proves the refusal of a redirect to http.
    /// No TLS server is available offline, so the flag is forced on a loopback address here.
    #[test]
    fn an_https_only_agent_refuses_plain_http_with_a_plain_text() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        let opts = HttpOptions {
            no_proxy: true,
            ..HttpOptions::default()
        };
        let (agent, manifest_agent) = build_agents(&opts, true);
        for a in [agent, manifest_agent] {
            let e = a.get(&url).call().expect_err("must be refused");
            assert!(matches!(e, ureq::Error::RequireHttpsOnly(_)), "{e}");
            assert_eq!(request_text(&e), UNPROTECTED_REDIRECT);
            match call_failure(e) {
                Fail::Fatal(m) => assert_eq!(m.to_string(), UNPROTECTED_REDIRECT),
                Fail::Retry(m) => panic!("must not be retried: {m}"),
            }
        }
        // nothing was ever sent
        l.set_nonblocking(true).unwrap();
        assert!(l.accept().is_err(), "no connection may be opened");
    }

    #[test]
    fn the_address_that_is_used_is_the_one_that_was_checked() {
        // Odd spellings are used in the parser's normal form, so what was checked is what is requested.
        assert_eq!(
            parse_base("http:127.0.0.1").unwrap(),
            ("http://127.0.0.1/".to_string(), false)
        );
        assert_eq!(
            parse_base("HTTP://LocalHost:80/x").unwrap(),
            ("http://localhost/x/".to_string(), false)
        );
        assert!(parse_base("http:///example.com/").is_err());
    }

    #[test]
    fn base_url_gets_a_trailing_slash() {
        let s = HttpMirrorSource::new("http://127.0.0.1:1/mirror", "cache-x").unwrap();
        assert_eq!(s.base_url(), "http://127.0.0.1:1/mirror/");
    }

    #[test]
    fn local_file_errors_are_fatal_except_interrupted() {
        use std::io::ErrorKind;
        for kind in [
            ErrorKind::StorageFull,
            ErrorKind::PermissionDenied,
            ErrorKind::NotFound,
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::IsADirectory,
            ErrorKind::QuotaExceeded,
            ErrorKind::Other,
        ] {
            assert!(
                matches!(
                    io_fail("write", Path::new("x.part"), std::io::Error::from(kind)),
                    Fail::Fatal(_)
                ),
                "{kind:?} must fail at once"
            );
        }
        assert!(matches!(
            io_fail(
                "write",
                Path::new("x.part"),
                std::io::Error::from(ErrorKind::Interrupted)
            ),
            Fail::Retry(_)
        ));
    }

    #[test]
    fn leftover_1xx_and_3xx_and_most_4xx_are_permanent_but_5xx_408_429_are_not() {
        for code in [100, 101, 301, 302, 304, 400, 401, 403, 404, 410, 416] {
            assert!(is_permanent_status(code), "{code} must fail at once");
        }
        for code in [408, 429, 500, 502, 503, 504, 599] {
            assert!(!is_permanent_status(code), "{code} must be retried");
        }
    }

    #[test]
    fn content_range_is_parsed_in_full_or_not_at_all() {
        let cr = |v| parse_content_range(v);
        assert_eq!(
            cr("bytes 700000-2097151/2097152"),
            Some(ContentRange {
                first: 700000,
                last: 2097151,
                total: Some(2097152)
            })
        );
        assert_eq!(cr("bytes 0-9/10").map(|c| (c.first, c.last)), Some((0, 9)));
        assert_eq!(
            cr("  Bytes 5-9/*  "),
            Some(ContentRange {
                first: 5,
                last: 9,
                total: None
            })
        );
        assert_eq!(cr("bytes */10"), None);
        assert_eq!(cr("bytes -5/10"), None);
        assert_eq!(cr("items 5-9/10"), None);
        assert_eq!(cr(""), None);
        assert_eq!(cr("bytes x-9/10"), None);
        assert_eq!(cr("bytes 5-/10"), None, "no last byte");
        assert_eq!(cr("bytes 9-5/10"), None, "last before first");
        assert_eq!(cr("bytes 5-9/x"), None, "total is neither a number nor *");
        assert_eq!(cr("bytes 5-9"), None, "no total at all");
    }

    #[test]
    fn size_mismatch_texts_are_plain_and_name_the_file() {
        assert_eq!(
            size_mismatch("blocks.pack", 1000, Some(3000)).to_string(),
            "blocks.pack is larger on the server than the manifest says."
        );
        assert_eq!(
            size_mismatch("blocks.pack", 1000, Some(400)).to_string(),
            "blocks.pack is smaller on the server than the manifest says (400 bytes instead of 1000), so it cannot be completed. The mirror's file list and its files do not match."
        );
        assert_eq!(
            size_mismatch("blocks.pack", 1000, None).to_string(),
            "blocks.pack ends early on the server: the manifest says 1000 bytes. The mirror's file list and its files do not match."
        );
    }

    #[test]
    fn a_write_that_hits_the_file_size_limit_deletes_the_stuck_part_and_names_fat32() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("blocks.pack.part");
        std::fs::write(&part, vec![0u8; 100]).unwrap();
        std::fs::write(record_of(&part), "abc").unwrap();
        let f = ManifestFile {
            path: "blocks.pack".into(),
            size: 17_635_406_208,
            sha256: "ab".repeat(32),
        };
        let e = std::io::Error::from(std::io::ErrorKind::FileTooLarge);
        match write_failure(e, &part, &f) {
            Fail::Fatal(m) => {
                let m = m.to_string();
                assert!(
                    m.starts_with("blocks.pack is 17.6 GB, but the drive"),
                    "{m}"
                );
                assert!(m.contains("FAT32"), "{m}");
                assert!(m.contains("4 GB"), "{m}");
                assert!(m.contains("deleted"), "{m}");
            }
            Fail::Retry(m) => panic!("must not be retried: {m}"),
        }
        assert!(!part.exists(), "a part stuck at the limit must not stay");
        assert!(!record_of(&part).exists());
    }

    #[test]
    fn a_disk_full_error_exactly_at_the_fat32_limit_is_the_fat32_limit() {
        // Windows may say "disk full" where Linux says "file too large"; a part that sits at 4 GiB minus
        // one byte of a bigger file is the FAT32 limit either way. (A sparse file: no real 4 GiB.)
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("blocks.pack.part");
        std::fs::File::create(&part)
            .unwrap()
            .set_len(FAT32_MAX_FILE)
            .unwrap();
        std::fs::write(record_of(&part), "abc").unwrap();
        let f = ManifestFile {
            path: "blocks.pack".into(),
            size: 17_635_406_208,
            sha256: "ab".repeat(32),
        };
        match write_failure(
            std::io::Error::from(std::io::ErrorKind::StorageFull),
            &part,
            &f,
        ) {
            Fail::Fatal(m) => {
                let m = m.to_string();
                assert!(m.contains("FAT32"), "{m}");
                assert!(m.contains("deleted"), "{m}");
            }
            Fail::Retry(m) => panic!("must not be retried: {m}"),
        }
        assert!(!part.exists());
        assert!(!record_of(&part).exists());

        // The same length for a file that is not bigger than the limit is an ordinary full disk.
        std::fs::File::create(&part)
            .unwrap()
            .set_len(FAT32_MAX_FILE)
            .unwrap();
        let small = ManifestFile {
            size: FAT32_MAX_FILE,
            ..f
        };
        match write_failure(
            std::io::Error::from(std::io::ErrorKind::StorageFull),
            &part,
            &small,
        ) {
            Fail::Fatal(m) => assert!(!m.to_string().contains("FAT32"), "{m}"),
            Fail::Retry(m) => panic!("must not be retried: {m}"),
        }
        assert!(part.exists());
    }

    #[test]
    fn other_write_errors_keep_the_part_and_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("blocks.pack.part");
        std::fs::write(&part, vec![0u8; 100]).unwrap();
        let f = ManifestFile {
            path: "blocks.pack".into(),
            size: 1000,
            sha256: "ab".repeat(32),
        };
        match write_failure(
            std::io::Error::from(std::io::ErrorKind::StorageFull),
            &part,
            &f,
        ) {
            Fail::Fatal(m) => {
                let m = m.to_string();
                assert!(
                    m.starts_with(&format!("Could not write {}: ", part.display())),
                    "{m}"
                );
                assert!(
                    m.ends_with("Free some space on that drive and try again."),
                    "{m}"
                );
            }
            Fail::Retry(m) => panic!("must not be retried: {m}"),
        }
        assert!(part.exists(), "a full disk keeps the part for the next try");
    }

    #[test]
    fn write_synced_replaces_the_file_whole_and_leaves_no_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.sha256");
        write_synced(&p, b"one").unwrap();
        write_synced(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        // a folder that does not exist: an error, and still no temporary file
        assert!(write_synced(&dir.path().join("no/such/x"), b"x").is_err());
    }

    #[test]
    fn twelve_retries_wait_241_seconds() {
        let total: u64 = (0..12).map(|a| retry_wait(a).as_secs()).sum();
        assert_eq!(total, 241);
    }

    #[test]
    fn status_text_matches_dotnet_wording() {
        assert_eq!(
            status_text(404),
            "Response status code does not indicate success: 404 (Not Found)."
        );
        assert_eq!(
            status_text(599),
            "Response status code does not indicate success: 599."
        );
    }
}
