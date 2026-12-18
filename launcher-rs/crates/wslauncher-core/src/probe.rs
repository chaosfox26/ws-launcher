//! Live status of the CDN (SPEC-A 8.8): fetch `<base>manifest.json` with an 8 second limit and report
//! LIVE with the reply time, or OFFLINE with a short reason.
//!
//! `probe_cdn` is a pure blocking function. `ProbeState` adds the rules of the launcher: one probe at a
//! time, and a result less than 20 seconds old is reused unless the caller forces a new one.

use crate::manifest::{RawManifest, MANIFEST_NAME};
use crate::text::{format_gb, USER_AGENT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a probe may take before it counts as "no reply".
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a finished result is reused when the caller does not force a new probe.
pub const PROBE_REUSE: Duration = Duration::from_secs(20);

/// Largest manifest the probe will read (the real one is about 3 KB).
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeStatus {
    Live,
    Offline,
}

/// Outcome of one probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeResult {
    pub status: ProbeStatus,
    /// Time from sending the request to having the whole reply, in milliseconds. Shown only when Live.
    pub ms: u64,
    /// Live: `build <ver> · <n> files · <x.x> GB`. Offline: `HTTP <code>`, `no reply in 8 s`,
    /// `no internet / DNS`, `cannot connect` or `bad manifest`. Never contains the CDN address.
    pub detail: String,
}

impl ProbeResult {
    pub fn is_live(&self) -> bool {
        self.status == ProbeStatus::Live
    }
    fn offline(ms: u64, detail: impl Into<String>) -> Self {
        ProbeResult {
            status: ProbeStatus::Offline,
            ms,
            detail: detail.into(),
        }
    }
}

/// Probe with the standard 8 second limit.
pub fn probe_cdn(base_url: &str) -> ProbeResult {
    probe_cdn_with(base_url, PROBE_TIMEOUT)
}

/// Probe with a chosen limit (tests use a short one). The offline text for a timeout names the limit.
pub fn probe_cdn_with(base_url: &str, timeout: Duration) -> ProbeResult {
    let mut url = base_url.trim().to_string();
    if !url.ends_with('/') {
        url.push('/');
    }
    url.push_str(MANIFEST_NAME);

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .tls_config(crate::net::platform_tls())
        .build()
        .into();

    let clock = Instant::now();
    let fetched = (|| -> Result<(u16, Vec<u8>), ureq::Error> {
        let mut resp = agent.get(&url).header("Cache-Control", "no-cache").call()?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_MANIFEST_BYTES)
            .read_to_vec()?;
        Ok((status, body))
    })();
    let ms = clock.elapsed().as_millis() as u64;

    let (status, body) = match fetched {
        Ok(v) => v,
        Err(e) => return ProbeResult::offline(ms, classify_error(&e, timeout)),
    };
    if !(200..300).contains(&status) {
        return ProbeResult::offline(ms, format!("HTTP {status}"));
    }
    let text = match String::from_utf8(body) {
        Ok(t) => t,
        Err(_) => return ProbeResult::offline(ms, "bad manifest"),
    };
    // C# only requires `files` to be a list of objects with a number `size`; it does not validate paths.
    let raw = match RawManifest::parse(&text) {
        Ok(r) if r.files.is_some() => r,
        _ => return ProbeResult::offline(ms, "bad manifest"),
    };
    let (n, total) = raw.summary();
    let ver = raw.version.as_deref().unwrap_or("?");
    ProbeResult {
        status: ProbeStatus::Live,
        ms,
        detail: format!(
            "build {ver} · {n} files · {} GB",
            format_gb(total.max(0) as u64)
        ),
    }
}

/// Map a transport error to the short offline reason (SPEC-A 8.8).
fn classify_error(e: &ureq::Error, timeout: Duration) -> String {
    match e {
        ureq::Error::Timeout(_) => format!("no reply in {} s", timeout.as_secs().max(1)),
        ureq::Error::HostNotFound => "no internet / DNS".to_string(),
        ureq::Error::BodyExceedsLimit(_) => "bad manifest".to_string(),
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            format!("no reply in {} s", timeout.as_secs().max(1))
        }
        ureq::Error::Io(io) if looks_like_dns_failure(&io.to_string()) => {
            "no internet / DNS".to_string()
        }
        _ => "cannot connect".to_string(),
    }
}

fn looks_like_dns_failure(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    [
        "lookup address",
        "name resolution",
        "name or service not known",
        "no such host",
        "nodename nor servname",
        "no address associated",
        "dns",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Status the launcher shows: `checking`, `live` or `offline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CdnStatus {
    Checking,
    Live,
    Offline,
}

impl CdnStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CdnStatus::Checking => "checking",
            CdnStatus::Live => "live",
            CdnStatus::Offline => "offline",
        }
    }
}

/// What the UI reads.
#[derive(Clone, Debug)]
pub struct ProbeSnapshot {
    pub status: CdnStatus,
    /// Reply time of the last Live result.
    pub ms: u64,
    pub detail: String,
    /// When the last probe finished; `None` before the first one.
    pub checked: Option<Instant>,
}

struct Inner {
    snap: ProbeSnapshot,
}

/// Probe bookkeeping for one CDN: the status, one probe at a time, reuse for 20 s.
/// Share it between threads (`Arc<ProbeState>`); `probe` blocks the calling thread while it runs.
pub struct ProbeState {
    base_url: String,
    reuse: Duration,
    timeout: Duration,
    probing: AtomicBool,
    inner: Mutex<Inner>,
}

struct ProbingGuard<'a>(&'a AtomicBool);
impl Drop for ProbingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ProbeState {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_timing(base_url, PROBE_REUSE, PROBE_TIMEOUT)
    }

    /// Same with other reuse and timeout values (tests).
    pub fn with_timing(base_url: impl Into<String>, reuse: Duration, timeout: Duration) -> Self {
        ProbeState {
            base_url: base_url.into(),
            reuse,
            timeout,
            probing: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                snap: ProbeSnapshot {
                    status: CdnStatus::Checking,
                    ms: 0,
                    detail: String::new(),
                    checked: None,
                },
            }),
        }
    }

    pub fn snapshot(&self) -> ProbeSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snap
            .clone()
    }

    /// Run a probe unless the rules say not to. Returns true when a probe ran.
    pub fn probe(&self, force: bool) -> bool {
        self.probe_notify(force, &|| {})
    }

    /// Like `probe`; `notify` is called when the status turns `checking` and again when the result is
    /// stored, so the UI can redraw (C#: `PushState`).
    pub fn probe_notify(&self, force: bool, notify: &dyn Fn()) -> bool {
        self.probe_with(force, notify, || {
            probe_cdn_with(&self.base_url, self.timeout)
        })
    }

    /// Same with the fetch supplied by the caller (tests).
    pub fn probe_with(
        &self,
        force: bool,
        notify: &dyn Fn(),
        fetch: impl FnOnce() -> ProbeResult,
    ) -> bool {
        if !force {
            let s = self.snapshot();
            // Quirk kept from the C#: while the status is `checking` the age is not looked at.
            if s.status != CdnStatus::Checking {
                if let Some(at) = s.checked {
                    if at.elapsed() < self.reuse {
                        return false;
                    }
                }
            }
        }
        if self.probing.swap(true, Ordering::SeqCst) {
            return false;
        }
        let _guard = ProbingGuard(&self.probing);

        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snap
            .status = CdnStatus::Checking;
        notify();

        let r = fetch();
        {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.snap.status = if r.is_live() {
                CdnStatus::Live
            } else {
                CdnStatus::Offline
            };
            if r.is_live() {
                g.snap.ms = r.ms;
            }
            g.snap.detail = r.detail;
            g.snap.checked = Some(Instant::now());
        }
        notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> ProbeResult {
        ProbeResult {
            status: ProbeStatus::Live,
            ms: 42,
            detail: "build 1 · 2 files · 0.0 GB".into(),
        }
    }

    #[test]
    fn dns_and_timeout_classification() {
        let t = Duration::from_secs(8);
        assert_eq!(
            classify_error(&ureq::Error::HostNotFound, t),
            "no internet / DNS"
        );
        let dns = ureq::Error::Io(std::io::Error::other(
            "failed to lookup address information: Name or service not known",
        ));
        assert_eq!(classify_error(&dns, t), "no internet / DNS");
        let timed = ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::TimedOut));
        assert_eq!(classify_error(&timed, t), "no reply in 8 s");
        let refused = ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        assert_eq!(classify_error(&refused, t), "cannot connect");
        assert_eq!(
            classify_error(&ureq::Error::ConnectionFailed, t),
            "cannot connect"
        );
        assert_eq!(
            classify_error(&ureq::Error::BodyExceedsLimit(1), t),
            "bad manifest"
        );
    }

    #[test]
    fn first_probe_runs_then_result_is_reused() {
        let s =
            ProbeState::with_timing("http://x/", Duration::from_secs(20), Duration::from_secs(8));
        assert_eq!(s.snapshot().status, CdnStatus::Checking);
        assert!(s.probe_with(false, &|| {}, live));
        let snap = s.snapshot();
        assert_eq!(snap.status, CdnStatus::Live);
        assert_eq!(snap.ms, 42);
        // fresh: not forced => skipped, the fetch closure must not run
        assert!(!s.probe_with(false, &|| {}, || panic!("must not probe")));
        // forced => runs
        assert!(s.probe_with(true, &|| {}, || ProbeResult::offline(5, "HTTP 503")));
        let snap = s.snapshot();
        assert_eq!(snap.status, CdnStatus::Offline);
        assert_eq!(snap.detail, "HTTP 503");
        assert_eq!(snap.ms, 42, "ms is kept from the last live result");
    }

    #[test]
    fn stale_result_is_probed_again() {
        let s = ProbeState::with_timing(
            "http://x/",
            Duration::from_millis(0),
            Duration::from_secs(8),
        );
        assert!(s.probe_with(false, &|| {}, live));
        assert!(s.probe_with(false, &|| {}, live));
    }

    #[test]
    fn only_one_probe_at_a_time() {
        use std::sync::{mpsc, Arc};
        let s = Arc::new(ProbeState::with_timing(
            "http://x/",
            Duration::from_secs(20),
            Duration::from_secs(8),
        ));
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let s2 = s.clone();
        let h = std::thread::spawn(move || {
            s2.probe_with(true, &|| {}, || {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                live()
            })
        });
        started_rx.recv().unwrap();
        assert_eq!(s.snapshot().status, CdnStatus::Checking);
        // a second probe, even forced, is refused while one runs
        assert!(!s.probe_with(true, &|| {}, || panic!("second probe must not run")));
        go_tx.send(()).unwrap();
        assert!(h.join().unwrap());
        assert_eq!(s.snapshot().status, CdnStatus::Live);
        // flag released: a forced probe works again
        assert!(s.probe_with(true, &|| {}, live));
    }

    #[test]
    fn notify_fires_at_start_and_end() {
        use std::cell::Cell;
        let s = ProbeState::new("http://x/");
        let n = Cell::new(0);
        s.probe_with(true, &|| n.set(n.get() + 1), live);
        assert_eq!(n.get(), 2);
    }
}
