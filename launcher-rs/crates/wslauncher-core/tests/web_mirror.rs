//! Offline tests of the web mirror and the CDN probe against the in-process stand-in server.
//! The only real network use is the one `#[ignore]`d test at the end (a single GET of manifest.json).

mod support;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use wslauncher_core::manifest::Manifest;
use wslauncher_core::mirror::http::{http_cache_dir, HttpMirrorSource, HttpOptions};
use wslauncher_core::mirror::MirrorSource;
use wslauncher_core::probe::{probe_cdn, probe_cdn_with, CdnStatus, ProbeState, ProbeStatus};
use wslauncher_core::progress::{CancelToken, Progress};
use wslauncher_core::text::USER_AGENT;
use wslauncher_core::{Error, Result};

const MIB: usize = 1024 * 1024;

/// Fake "local mirror": records the folder it was opened on.
struct NullMirror;

impl MirrorSource for NullMirror {
    fn prepare(&self, _r: &(dyn Fn(Progress) + Sync), _c: &CancelToken) -> Result<()> {
        Ok(())
    }
    fn write_block_to_file(&self, _h: &str, _p: &Path) -> Result<()> {
        Ok(())
    }
    fn write_named_index(&self, _n: &str, _o: &Path) -> Result<()> {
        Ok(())
    }
    fn write_launcher_exe(&self, _o: &Path) -> Result<bool> {
        Ok(false)
    }
    fn has_layout(&self, module: &str) -> bool {
        module == "ClientData"
    }
    fn assemble_archive(&self, _m: &str, _o: &Path, _c: &CancelToken) -> Result<()> {
        Ok(())
    }
}

/// Like `NullMirror`, but it knows the length of one archive (what a real opened cache reports).
struct SizedMirror;

impl MirrorSource for SizedMirror {
    fn prepare(&self, _r: &(dyn Fn(Progress) + Sync), _c: &CancelToken) -> Result<()> {
        Ok(())
    }
    fn write_block_to_file(&self, _h: &str, _p: &Path) -> Result<()> {
        Ok(())
    }
    fn write_named_index(&self, _n: &str, _o: &Path) -> Result<()> {
        Ok(())
    }
    fn write_launcher_exe(&self, _o: &Path) -> Result<bool> {
        Ok(false)
    }
    fn has_layout(&self, module: &str) -> bool {
        module == "ClientData"
    }
    fn assemble_archive(&self, _m: &str, _o: &Path, _c: &CancelToken) -> Result<()> {
        Ok(())
    }
    fn layout_total_size(&self, module: &str) -> Option<u64> {
        (module == "ClientData").then_some(4242)
    }
}

type Sleeps = Arc<Mutex<Vec<Duration>>>;
type Opened = Arc<Mutex<Vec<PathBuf>>>;

struct Rig {
    cache: PathBuf,
    sleeps: Sleeps,
    opened: Opened,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        Rig {
            cache: dir.path().join("cache").join("mirror-test"),
            sleeps: Arc::default(),
            opened: Arc::default(),
            _dir: dir,
        }
    }

    fn options(&self) -> HttpOptions {
        let sleeps = self.sleeps.clone();
        let opened = self.opened.clone();
        HttpOptions {
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(10),
            manifest_timeout: Duration::from_secs(10),
            progress_interval: Duration::ZERO,
            no_proxy: true,
            sleeper: Arc::new(move |d, _c| sleeps.lock().unwrap().push(d)),
            opener: Arc::new(move |p| {
                opened.lock().unwrap().push(p.to_path_buf());
                Ok(Box::new(NullMirror) as Box<dyn MirrorSource>)
            }),
            ..HttpOptions::default()
        }
    }

    fn source(&self, srv: &StandIn) -> HttpMirrorSource {
        HttpMirrorSource::with_options(&srv.url(), &self.cache, self.options()).unwrap()
    }

    fn source_with(&self, srv: &StandIn, tweak: impl FnOnce(&mut HttpOptions)) -> HttpMirrorSource {
        let mut o = self.options();
        tweak(&mut o);
        HttpMirrorSource::with_options(&srv.url(), &self.cache, o).unwrap()
    }

    fn file(&self, rel: &str) -> PathBuf {
        let mut p = self.cache.clone();
        for c in rel.split('/') {
            p.push(c);
        }
        p
    }

    fn sleeps(&self) -> Vec<u64> {
        self.sleeps
            .lock()
            .unwrap()
            .iter()
            .map(|d| d.as_secs())
            .collect()
    }
}

fn collect(src: &HttpMirrorSource, cancel: &CancelToken) -> (Result<()>, Vec<Progress>) {
    let log = Mutex::new(Vec::new());
    let r = src.prepare(&|p| log.lock().unwrap().push(p), cancel);
    (r, log.into_inner().unwrap())
}

fn labels(log: &[Progress]) -> Vec<String> {
    log.iter().map(|p| p.label.clone()).collect()
}

fn assert_same(rig: &Rig, files: &[(String, Vec<u8>)]) {
    for (p, data) in files {
        let got = std::fs::read(rig.file(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert!(&got == data, "{p} differs");
        let marker = std::fs::read_to_string(format!("{}.sha256", rig.file(p).display())).unwrap();
        assert_eq!(marker, sha256_hex(data), "marker of {p}");
        assert!(
            !Path::new(&format!("{}.part", rig.file(p).display())).exists(),
            "{p} part left"
        );
    }
}

fn pack_requests(srv: &StandIn) -> Vec<RequestLog> {
    srv.requests_for("blocks.pack")
}

// ------------------------------------------------------------------------------------------ downloads

#[test]
fn downloads_all_files_in_size_order_and_verifies() {
    let files = small_mirror(3 * MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let src = rig.source(&srv);

    let total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
    assert_eq!(src.load_manifest().unwrap(), (total, total));
    assert_eq!(src.total_bytes(), Some(total));
    assert_eq!(src.remaining_bytes(), Some(total));

    let (r, log) = collect(&src, &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    assert_eq!(src.remaining_bytes(), Some(0));
    assert_eq!(src.load_manifest().unwrap(), (total, 0));
    assert_eq!(
        rig.opened.lock().unwrap().as_slice(),
        std::slice::from_ref(&rig.cache)
    );

    // order: manifest first, then files by size ascending (pack last)
    let order: Vec<String> = srv.requests().into_iter().map(|r| r.path).collect();
    let mut by_size: Vec<(usize, String)> =
        files.iter().map(|(p, d)| (d.len(), p.clone())).collect();
    by_size.sort_by_key(|x| x.0); // stable: equal sizes keep manifest order
    let mut expect = vec!["manifest.json".to_string()];
    expect.extend(by_size.into_iter().map(|(_, p)| p));
    assert_eq!(order, expect);

    // headers: our User-Agent, no Accept-Encoding, no Range on a fresh download
    for r in srv.requests() {
        assert_eq!(
            r.headers.get("user-agent").map(String::as_str),
            Some(USER_AGENT),
            "{}",
            r.path
        );
        assert!(
            !r.headers.contains_key("accept-encoding"),
            "{} sent Accept-Encoding",
            r.path
        );
        assert!(r.range.is_none(), "{} sent Range", r.path);
    }

    // progress texts
    let l = labels(&log);
    assert_eq!(l.first().unwrap(), "Reading the mirror's file list…");
    assert_eq!(l.last().unwrap(), "Download complete.");
    assert_eq!(log.last().unwrap().percent, 100.0);
    assert!(l.iter().any(|x| x == "Checking blocks.pack…"));
    let dl: Vec<&String> = l
        .iter()
        .filter(|x| x.starts_with("Downloading blocks.pack · "))
        .collect();
    assert!(!dl.is_empty());
    assert!(
        dl.last().unwrap().contains(" GB · "),
        "{}",
        dl.last().unwrap()
    );
    assert!(dl.last().unwrap().ends_with(" MB/s"));
    // percent never goes backwards
    let mut prev = -1.0;
    for p in &log {
        if p.label.starts_with("Downloading") || p.label.starts_with("Checking") {
            assert!(p.percent >= prev, "percent went back at {}", p.label);
            prev = p.percent;
        }
    }
    assert!(rig.sleeps().is_empty());
}

#[test]
fn second_prepare_uses_the_markers_and_downloads_nothing() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    srv.clear_log();
    let src = rig.source(&srv);
    assert_eq!(src.load_manifest().unwrap().1, 0);
    collect(&src, &CancelToken::new()).0.unwrap();
    let paths: Vec<String> = srv.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["manifest.json"]);
    assert_same(&rig, &files);
}

// Changed by audit items net-11 / concurrency-7: a right-sized file whose marker is missing used to be
// downloaded again; it is now hashed again and, when it is right, only its marker is written back.
#[test]
fn a_right_sized_file_without_marker_is_hashed_again_not_downloaded_again() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    std::fs::remove_file(format!("{}.sha256", rig.file("blocks.idx").display())).unwrap();
    srv.clear_log();
    let src = rig.source(&srv);
    assert_eq!(
        src.load_manifest().unwrap().1,
        0,
        "it only needs to be hashed, nothing to download"
    );
    let (r, log) = collect(&src, &CancelToken::new());
    r.unwrap();
    let paths: Vec<String> = srv.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["manifest.json"], "no download");
    assert!(labels(&log).iter().any(|l| l == "Checking blocks.idx…"));
    assert_same(&rig, &files); // the marker is back
}

#[test]
fn a_right_sized_file_without_marker_but_wrong_content_is_downloaded_again() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let idx = rig.file("blocks.idx");
    let mut bad = std::fs::read(&idx).unwrap();
    bad[0] ^= 0xff; // same size, other bytes
    std::fs::write(&idx, bad).unwrap();
    std::fs::remove_file(format!("{}.sha256", idx.display())).unwrap();
    srv.clear_log();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let paths: Vec<String> = srv.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["manifest.json", "blocks.idx"]);
    assert_same(&rig, &files);
}

fn checking_count(log: &[Progress], file: &str) -> usize {
    let want = format!("Checking {file}…");
    labels(log).iter().filter(|l| **l == want).count()
}

#[test]
fn a_right_sized_file_with_a_marker_of_an_older_hash_is_replaced_without_being_hashed() {
    // The mirror published a new version of blocks.idx with the same size: the old file is known to be
    // wrong from its marker, so it must not be read in full first (on the 17.6 GB pack that is minutes).
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let idx = rig.file("blocks.idx");
    let old = pseudo_bytes(99, std::fs::read(&idx).unwrap().len());
    std::fs::write(&idx, &old).unwrap();
    std::fs::write(format!("{}.sha256", idx.display()), sha256_hex(&old)).unwrap();
    srv.clear_log();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    assert_eq!(
        checking_count(&log, "blocks.idx"),
        1,
        "only the check of the new download, none for the old file: {:?}",
        labels(&log)
    );
    assert_eq!(srv.requests_for("blocks.idx").len(), 1);
}

#[test]
fn a_right_sized_file_with_an_unreadable_marker_is_still_hashed() {
    // A marker that is not a hash says nothing about the file, so the file is read and judged by content.
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let idx = rig.file("blocks.idx");
    std::fs::write(format!("{}.sha256", idx.display()), "garbage").unwrap();
    srv.clear_log();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    assert_eq!(checking_count(&log, "blocks.idx"), 1);
    assert!(
        srv.requests_for("blocks.idx").is_empty(),
        "the file was right, so it was not downloaded"
    );
}

#[test]
fn resume_after_a_dropped_connection_uses_a_range_request() {
    let files = small_mirror(3 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.drop_once_after = Some(1_000_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let src = rig.source(&srv);
    let (r, log) = collect(&src, &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files); // byte-identical

    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert!(reqs[0].range.is_none());
    let range = reqs[1]
        .range
        .clone()
        .expect("second request must carry a Range header");
    let from: u64 = range
        .strip_prefix("bytes=")
        .and_then(|s| s.strip_suffix('-'))
        .unwrap()
        .parse()
        .unwrap();
    assert!(from > 0 && from <= 1_000_000, "range start {from}");
    assert_eq!(rig.sleeps(), [1]);
    let l = labels(&log);
    assert!(
        l.iter()
            .any(|x| x.starts_with("Connection problem (") && x.ends_with("). Retrying in 1 s…")),
        "{l:?}"
    );
}

#[test]
fn a_server_that_ignores_range_makes_the_download_restart() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.drop_once_after = Some(500_000);
        b.fault_path = Some("blocks.pack".into());
        b.ignore_range = true;
    });
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].range.is_some(), "the retry still asks for a range");
}

#[test]
fn http_416_deletes_the_part_and_starts_over() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| b.always_416 = true);
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), b"garbage from an older run").unwrap();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0].range.is_some());
    assert!(reqs[1].range.is_none());
    assert!(rig.sleeps().is_empty(), "416 costs an attempt but no wait");
    assert!(!labels(&log)
        .iter()
        .any(|l| l.starts_with("Connection problem")));
}

/// A resume request answered with a 206 whose Content-Range is wrong or missing must be rejected at the
/// headers: the part is thrown away and the file is fetched again from byte 0.
fn bad_range_is_rejected(kind: BadContentRange) {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| b.bad_content_range = Some(kind));
    let rig = Rig::new();
    let pack = &files.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();

    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(
        reqs.len(),
        2,
        "{kind:?}: the bad answer is not used, the file is asked for again"
    );
    assert_eq!(reqs[0].range.as_deref(), Some("bytes=700000-"));
    assert!(
        reqs[1].range.is_none(),
        "{kind:?}: the second request starts from byte 0"
    );
    assert!(rig.sleeps().is_empty(), "{kind:?}: no wait, no retry label");
    assert!(!labels(&log)
        .iter()
        .any(|l| l.starts_with("Connection problem")));
}

#[test]
fn a_206_whose_content_range_starts_elsewhere_discards_the_part() {
    bad_range_is_rejected(BadContentRange::StartsAtZero);
}

#[test]
fn a_206_without_content_range_discards_the_part() {
    bad_range_is_rejected(BadContentRange::Missing);
}

#[test]
fn an_existing_part_is_continued_and_counted_in_remaining() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let pack = &files.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();

    let src = rig.source(&srv);
    let total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
    assert_eq!(src.load_manifest().unwrap(), (total, total - 700_000));
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].range.as_deref(), Some("bytes=700000-"));
}

#[test]
fn byte_totals_saturate_instead_of_overflowing_on_absurd_sizes() {
    let h = "5aa6e88d57b74206fc41b9e0aa49cdee65f22ba7f45029b05cb9da99e66cc260";
    let big = i64::MAX;
    let entries: Vec<String> = [
        "blocks.idx",
        "16042/Patch.index.bin",
        "16042/Bootstrap.index.bin",
        "blocks.pack",
    ]
    .iter()
    .map(|p| format!(r#"{{"path":"{p}","size":{big},"sha256":"{h}"}}"#))
    .collect();
    let manifest = format!(r#"{{"version":"16042","files":[{}]}}"#, entries.join(","));
    let srv = StandIn::start(vec![("manifest.json".into(), manifest.into_bytes())]);
    let rig = Rig::new();
    let src = rig.source(&srv);
    assert_eq!(src.load_manifest().unwrap(), (u64::MAX, u64::MAX));
    assert_eq!(src.total_bytes(), Some(u64::MAX));
    assert_eq!(src.remaining_bytes(), Some(u64::MAX));
}

#[test]
fn a_complete_part_without_marker_goes_straight_to_verification() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let pack = &files.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), pack).unwrap();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert!(pack_requests(&srv).is_empty());
}

#[test]
fn an_oversized_part_is_deleted() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), vec![7u8; MIB + 10]).unwrap();
    let src = rig.source(&srv);
    let total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
    assert_eq!(
        src.load_manifest().unwrap().1,
        total,
        "an oversized part counts as 0 bytes done"
    );
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert!(pack_requests(&srv)[0].range.is_none());
}

#[test]
fn a_stalled_connection_times_out_and_is_retried() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.stall_once_after = Some((100_000, Duration::from_secs(4)));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let src = rig.source_with(&srv, |o| o.read_timeout = Duration::from_millis(400));
    let clock = std::time::Instant::now();
    collect(&src, &CancelToken::new()).0.unwrap();
    assert!(
        clock.elapsed() < Duration::from_secs(3),
        "stall was waited out instead of timing out"
    );
    assert_same(&rig, &files);
    assert_eq!(rig.sleeps(), [1]);
    assert_eq!(pack_requests(&srv).len(), 2);
}

#[test]
fn redirects_are_followed_and_resume_keeps_its_range() {
    let files = small_mirror(2 * MIB);
    let pack = files
        .iter()
        .find(|(p, _)| p == "blocks.pack")
        .unwrap()
        .1
        .clone();
    let srv = start_mirror(files.clone());
    srv.put("moved/blocks.pack", pack);
    srv.set(|b| {
        b.redirects
            .insert("blocks.pack".into(), "/moved/blocks.pack".into());
        b.drop_once_after = Some(300_000);
        b.fault_path = Some("moved/blocks.pack".into());
    });
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let moved = srv.requests_for("moved/blocks.pack");
    assert_eq!(moved.len(), 2);
    assert!(moved[0].range.is_none());
    assert!(
        moved[1]
            .range
            .as_deref()
            .is_some_and(|r| r.starts_with("bytes=")),
        "{moved:?}"
    );
}

#[test]
fn zero_size_files_get_an_empty_file_and_a_marker_without_a_request() {
    let mut files = small_mirror(MIB);
    files.push(("empty.bin".to_string(), Vec::new()));
    files.push(("layouts/empty.layout".to_string(), Vec::new()));
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert_eq!(std::fs::metadata(rig.file("empty.bin")).unwrap().len(), 0);
    assert!(srv.requests_for("empty.bin").is_empty());
    let marker = std::fs::read_to_string(format!(
        "{}.sha256",
        rig.file("layouts/empty.layout").display()
    ))
    .unwrap();
    assert_eq!(
        marker,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

// ------------------------------------------------------------------------------------------ failures

#[test]
fn a_corrupted_download_is_rejected_with_the_exact_message_and_the_part_is_deleted() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    // same size, different bytes than the manifest promises
    srv.put("blocks.pack", pseudo_bytes(99, MIB));
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "blocks.pack downloaded but its checksum does not match the mirror's manifest, so it was discarded. Try Install again."
    );
    assert!(!rig.file("blocks.pack").exists());
    assert!(!rig.file("blocks.pack.part").exists());
    assert!(!rig.file("blocks.pack.sha256").exists());
    assert!(rig.sleeps().is_empty(), "a bad checksum is not retried");
    assert_eq!(pack_requests(&srv).len(), 1);
    assert!(
        rig.opened.lock().unwrap().is_empty(),
        "nothing is opened after a failure"
    );
}

#[test]
fn an_unsafe_manifest_path_is_rejected_before_any_file_request() {
    for (bad, shown) in [
        ("../evil.bin", "../evil.bin"),
        ("a/../b", "a/../b"),
        ("/etc/passwd", "/etc/passwd"),
    ] {
        let mut files = small_mirror(1000);
        files.push((bad.to_string(), vec![1, 2, 3]));
        let manifest = manifest_json("16042", &files);
        let srv = StandIn::start(vec![("manifest.json".to_string(), manifest.into_bytes())]);
        let rig = Rig::new();
        let src = rig.source(&srv);
        let e = src.load_manifest().unwrap_err().to_string();
        assert_eq!(
            e,
            format!("The mirror's manifest has an unsafe path: {shown:?}")
        );
        let (r, _) = collect(&src, &CancelToken::new());
        assert!(r.is_err());
        assert_eq!(
            srv.requests()
                .iter()
                .filter(|r| r.path != "manifest.json")
                .count(),
            0
        );
        assert!(!rig.cache.exists(), "nothing may be written");
    }
}

#[test]
fn manifest_errors_are_reported_with_their_texts() {
    let rig = Rig::new();

    let srv = StandIn::start(vec![]); // no manifest at all
    let e = rig.source(&srv).load_manifest().unwrap_err().to_string();
    assert_eq!(
        e,
        "Could not read the mirror's file list (manifest.json): Response status code does not indicate success: 404 (Not Found)."
    );

    let srv = StandIn::start(vec![(
        "manifest.json".into(),
        br#"{"version":"1","files":[]}"#.to_vec(),
    )]);
    let e = rig.source(&srv).load_manifest().unwrap_err().to_string();
    assert_eq!(e, "The mirror's manifest lists no files.");

    let files = vec![("blocks.pack".to_string(), vec![1u8; 10])];
    let srv = StandIn::start(vec![(
        "manifest.json".into(),
        manifest_json("1", &files).into_bytes(),
    )]);
    let e = rig.source(&srv).load_manifest().unwrap_err().to_string();
    assert_eq!(e, "The mirror's manifest is missing blocks.idx.");
}

#[test]
fn an_unreachable_server_is_an_error_from_load_manifest() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let rig = Rig::new();
    let src = HttpMirrorSource::with_options(
        &format!("http://127.0.0.1:{port}/"),
        &rig.cache,
        rig.options(),
    )
    .unwrap();
    let e = src.load_manifest().unwrap_err().to_string();
    assert!(
        e.starts_with("Could not read the mirror's file list (manifest.json): "),
        "{e}"
    );
    assert!(e.ends_with('.'), "{e}");
}

#[test]
fn a_missing_file_fails_at_once_without_retries() {
    let mut files = small_mirror(MIB);
    let manifest = manifest_json("16042", &files);
    files.retain(|(p, _)| p != "version.txt"); // listed but not served: 404
    let mut all = files.clone();
    all.push(("manifest.json".into(), manifest.into_bytes()));
    let srv = StandIn::start(all);
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "Could not download version.txt: Response status code does not indicate success: 404 (Not Found)."
    );
    assert_eq!(
        srv.requests_for("version.txt").len(),
        1,
        "no retries on 404"
    );
    assert!(rig.sleeps().is_empty());
    assert!(!labels(&log)
        .iter()
        .any(|l| l.starts_with("Connection problem")));
}

#[test]
fn a_server_error_is_retried_twelve_times_with_the_documented_backoff_then_fails() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.status_override.insert("version.txt".into(), 503);
    });
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "Could not download version.txt: Response status code does not indicate success: 503 (Service Unavailable). The server did not recover after 12 retries, so the install was stopped. Try Install again later."
    );
    assert_eq!(
        srv.requests_for("version.txt").len(),
        13,
        "first try plus 12 retries"
    );
    assert_eq!(rig.sleeps(), [1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30]);
    let retry_labels: Vec<String> = labels(&log)
        .into_iter()
        .filter(|l| l.starts_with("Connection problem"))
        .collect();
    assert_eq!(retry_labels.len(), 12);
    assert_eq!(
        retry_labels[0],
        "Connection problem (Response status code does not indicate success: 503 (Service Unavailable).). Retrying in 1 s…"
    );
}

#[test]
fn a_part_file_that_cannot_be_written_fails_at_once_without_retries() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files);
    let rig = Rig::new();
    // A folder sitting where the .part file must go: opening it for writing fails with a local error
    // that waiting cannot cure.
    std::fs::create_dir_all(rig.file("blocks.pack.part")).unwrap();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    // net-5: the text says what was being done and to which file, not only the system's words
    let text = r.expect_err("the download must fail").to_string();
    let part = rig.file("blocks.pack.part");
    assert!(
        text.starts_with(&format!("Could not write {}: ", part.display())),
        "{text}"
    );
    assert!(
        !labels(&log).iter().any(|l| l.contains("Retrying")),
        "a local file error is not retried: {:?}",
        labels(&log)
    );
    assert!(rig.sleeps().is_empty(), "no waiting: {:?}", rig.sleeps());
    assert_eq!(pack_requests(&srv).len(), 1, "one request, no retries");
}

#[test]
fn a_redirect_answer_without_a_location_fails_at_once_with_its_status() {
    let srv = start_mirror(small_mirror(MIB));
    srv.set(|b| {
        b.status_override.insert("version.txt".into(), 302);
    });
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "The server answered with a redirect that has no usable address (protocol: missing a location header)."
    );
    assert_eq!(
        srv.requests_for("version.txt").len(),
        1,
        "no retries on 3xx"
    );
    assert!(rig.sleeps().is_empty());
    assert!(!labels(&log).iter().any(|l| l.contains("Retrying")));
}

#[test]
fn a_redirect_loop_fails_at_once_without_retries() {
    let srv = start_mirror(small_mirror(MIB));
    srv.set(|b| {
        b.redirects
            .insert("version.txt".into(), "/version.txt".into());
    });
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "The server keeps redirecting and never gives the file."
    );
    assert!(
        srv.requests_for("version.txt").len() <= 12,
        "only ureq's own redirect hops, no 12 retried attempts: {}",
        srv.requests_for("version.txt").len()
    );
    assert!(rig.sleeps().is_empty(), "no waiting: {:?}", rig.sleeps());
    assert!(!labels(&log).iter().any(|l| l.contains("Retrying")));
}

#[test]
fn a_not_modified_answer_to_a_file_request_fails_at_once_with_its_status() {
    let srv = start_mirror(small_mirror(MIB));
    srv.set(|b| {
        b.status_override.insert("version.txt".into(), 304);
    });
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "Could not download version.txt: Response status code does not indicate success: 304 (Not Modified)."
    );
    assert_eq!(
        srv.requests_for("version.txt").len(),
        1,
        "no retries on 3xx"
    );
    assert!(rig.sleeps().is_empty());
    assert!(!labels(&log).iter().any(|l| l.contains("Retrying")));
}
#[test]
fn too_many_requests_is_retried() {
    let srv = start_mirror(small_mirror(MIB));
    srv.set(|b| {
        b.status_override.insert("version.txt".into(), 429);
    });
    let rig = Rig::new();
    let (r, _log) = collect(&rig.source(&srv), &CancelToken::new());
    assert!(r.is_err());
    assert_eq!(srv.requests_for("version.txt").len(), 13);
}

#[test]
fn the_retry_counter_restarts_when_an_attempt_made_progress() {
    let files = small_mirror(3 * MIB);
    let srv = Arc::new(start_mirror(files.clone()));
    let rig = Rig::new();
    let drops_left = Arc::new(Mutex::new(14u32));
    srv.set(|b| {
        b.drop_once_after = Some(100_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let sleeps = rig.sleeps.clone();
    let srv2 = srv.clone();
    let left = drops_left.clone();
    let src = rig.source_with(&srv, move |o| {
        o.sleeper = Arc::new(move |d, _| {
            sleeps.lock().unwrap().push(d);
            let mut n = left.lock().unwrap();
            if *n > 0 {
                *n -= 1;
                srv2.set(|b| b.drop_once_after = Some(100_000)); // break the next attempt too
            }
        });
    });
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    // 15 broken connections in a row: more than the 12 retries a file may use without progress
    let sleeps = rig.sleeps();
    assert_eq!(sleeps.len(), 15, "{sleeps:?}");
    assert!(
        sleeps.iter().all(|s| *s == 1),
        "every wait restarts at 1 s: {sleeps:?}"
    );
}

#[test]
fn a_file_larger_than_the_manifest_says_is_not_retried() {
    let mut files = small_mirror(1000);
    let manifest = manifest_json("16042", &files);
    for f in files.iter_mut() {
        if f.0 == "blocks.pack" {
            f.1 = pseudo_bytes(5, 3000); // server has more than the manifest promised
        }
    }
    let mut all = files;
    all.push(("manifest.json".into(), manifest.into_bytes()));
    let srv = StandIn::start(all);
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "blocks.pack is larger on the server than the manifest says."
    );
    assert!(rig.sleeps().is_empty());
    assert_eq!(pack_requests(&srv).len(), 1);
}

// ------------------------------------------------------------------------------------------ cancel

#[test]
fn cancel_in_the_middle_keeps_the_part_and_the_next_run_resumes() {
    let files = small_mirror(8 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| b.chunk_delay = Duration::from_millis(5));
    let rig = Rig::new();
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let src = rig.source(&srv);
    let r = src.prepare(
        &|p| {
            if p.label.starts_with("Downloading blocks.pack") {
                c2.cancel();
            }
        },
        &cancel,
    );
    match r {
        Err(Error::Cancelled) => {}
        other => panic!("expected Cancelled, got {other:?}"),
    }
    assert_eq!(Error::Cancelled.to_string(), "Install canceled.");
    let part = std::fs::metadata(rig.file("blocks.pack.part"))
        .unwrap()
        .len();
    assert!(part > 0 && part < 8 * MIB as u64, "part has {part} bytes");
    assert!(!rig.file("blocks.pack").exists());
    assert!(rig.opened.lock().unwrap().is_empty());
    drop(src);

    // second run: new source, Range from where it stopped, byte-identical result
    srv.set(|b| b.chunk_delay = Duration::ZERO);
    srv.clear_log();
    let src2 = rig.source(&srv);
    let (_, remaining) = src2.load_manifest().unwrap();
    assert_eq!(
        remaining,
        8 * MIB as u64 - part,
        "everything else is cached; the part counts as done"
    );
    collect(&src2, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].range, Some(format!("bytes={part}-")));
}

#[test]
fn cancel_before_the_start_does_nothing() {
    let srv = start_mirror(small_mirror(1000));
    let rig = Rig::new();
    let cancel = CancelToken::new();
    cancel.cancel();
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)));
    assert!(srv.requests().is_empty());
}

#[test]
fn cancel_during_the_retry_wait_stops_the_download() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.drop_once_after = Some(100_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let src = rig.source_with(&srv, move |o| {
        o.sleeper = Arc::new(move |_d, _| c2.cancel())
    });
    let (r, _) = collect(&src, &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(rig.file("blocks.pack.part").exists());
}

// ------------------------------------------------------------------------------------------ size mismatches (net-1)

/// The pack the stand-in serves is `served_len` bytes, while the manifest promises `listed_len`.
fn mirror_with_pack_of(listed_len: usize, served_len: usize) -> (Vec<(String, Vec<u8>)>, StandIn) {
    let listed = small_mirror(listed_len);
    let mut served = listed.clone();
    for f in served.iter_mut() {
        if f.0 == "blocks.pack" {
            f.1 = pseudo_bytes(5, served_len);
        }
    }
    let srv = start_mirror_serving(&listed, served);
    (listed, srv)
}

const SMALLER_3000_TO_1000: &str = "blocks.pack is smaller on the server than the manifest says (1000 bytes instead of 3000), so it cannot be completed. The mirror's file list and its files do not match.";

#[test]
fn a_whole_file_shorter_on_the_server_fails_at_once_with_a_size_message() {
    let (_, srv) = mirror_with_pack_of(3000, 1000);
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(r.unwrap_err().to_string(), SMALLER_3000_TO_1000);
    assert_eq!(pack_requests(&srv).len(), 1, "no second request");
    assert!(rig.sleeps().is_empty(), "no retry wait");
    assert!(
        !rig.file("blocks.pack.part").exists(),
        "nothing of the wrong file is kept"
    );
}

#[test]
fn a_resume_answered_with_a_shorter_total_fails_at_once_with_a_size_message() {
    let (listed, srv) = mirror_with_pack_of(2 * MIB, MIB + MIB / 2);
    let rig = Rig::new();
    let pack = &listed.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        format!(
            "blocks.pack is smaller on the server than the manifest says ({} bytes instead of {}), so it cannot be completed. The mirror's file list and its files do not match.",
            MIB + MIB / 2,
            2 * MIB
        )
    );
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].range.as_deref(), Some("bytes=700000-"));
    assert!(rig.sleeps().is_empty());
}

#[test]
fn a_resume_answered_with_a_longer_total_fails_at_once_with_the_larger_message() {
    let (listed, srv) = mirror_with_pack_of(MIB, 2 * MIB);
    let rig = Rig::new();
    let pack = &listed.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..500_000]).unwrap();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "blocks.pack is larger on the server than the manifest says."
    );
    assert_eq!(pack_requests(&srv).len(), 1);
}

#[test]
fn a_server_that_ignores_range_and_serves_a_shorter_file_fails_at_once() {
    let (listed, srv) = mirror_with_pack_of(3000, 1000);
    srv.set(|b| b.ignore_range = true);
    let rig = Rig::new();
    let pack = &listed.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..2000]).unwrap();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(r.unwrap_err().to_string(), SMALLER_3000_TO_1000);
    assert_eq!(pack_requests(&srv).len(), 1);
}

#[test]
fn a_chunked_answer_that_ends_cleanly_short_fails_at_once_with_a_size_message() {
    let (_, srv) = mirror_with_pack_of(3000, 1000);
    srv.set(|b| {
        b.chunked = true;
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(r.unwrap_err().to_string(), SMALLER_3000_TO_1000);
    assert_eq!(pack_requests(&srv).len(), 1);
    assert!(rig.sleeps().is_empty());
}

#[test]
fn a_chunked_answer_larger_than_the_manifest_is_not_retried() {
    let (_, srv) = mirror_with_pack_of(1000, 3000);
    srv.set(|b| {
        b.chunked = true;
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "blocks.pack is larger on the server than the manifest says."
    );
    assert_eq!(pack_requests(&srv).len(), 1);
}

#[test]
fn a_body_that_ends_early_without_saying_how_long_it_is_gives_up_after_the_retry_limit() {
    // No Content-Length and no chunking: the end of the connection is the end of the body, so a short file
    // looks exactly like a dropped connection and is retried, but only as often as the limit allows.
    let (_, srv) = mirror_with_pack_of(3000, 1000);
    srv.set(|b| {
        b.close_delimited = true;
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        "Could not download blocks.pack: The connection closed early. The server did not recover after 12 retries, so the install was stopped. Try Install again later."
    );
    let n = pack_requests(&srv).len();
    assert!(
        (13..=26).contains(&n),
        "{n} requests: bounded by the retry limit, not endless"
    );
}

// ------------------------------------------------------------------------------------------ body framing

#[test]
fn chunked_bodies_download_and_resume() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.chunked = true;
        b.drop_once_after = Some(600_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(reqs.len(), 2, "a cut chunked body is a broken connection");
    assert!(reqs[1].range.is_some());
    assert_eq!(rig.sleeps(), [1]);
}

#[test]
fn bodies_without_a_length_download_when_they_are_complete() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.close_delimited = true;
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert_eq!(pack_requests(&srv).len(), 1);
}

#[test]
fn a_server_that_hands_out_the_file_in_pieces_is_followed_without_waiting() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| b.max_range_len = Some(500_000));
    let rig = Rig::new();
    let pack = &files.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    r.unwrap();
    assert_same(&rig, &files);
    let remaining = 2 * MIB - 700_000;
    assert_eq!(pack_requests(&srv).len(), remaining.div_ceil(500_000));
    assert!(rig.sleeps().is_empty(), "a piece is not a failure");
    assert!(!labels(&log)
        .iter()
        .any(|l| l.starts_with("Connection problem")));
}

// ------------------------------------------------------------------------------------------ retry limit (net-2)

#[test]
fn a_link_that_breaks_at_the_same_place_every_time_gives_up_after_twelve_retries() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.drop_always_at_offset = Some(100_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, log) = collect(&rig.source(&srv), &CancelToken::new());
    let msg = r.unwrap_err().to_string();
    assert!(
        !msg.is_empty() && !msg.starts_with("blocks.pack is"),
        "{msg}"
    );
    // The first attempt gets 100 000 bytes (progress: the count starts at 0); every later one only gets
    // back to the same place, so they use up the 12 retries.
    assert_eq!(pack_requests(&srv).len(), 13);
    assert_eq!(rig.sleeps(), [1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30]);
    assert_eq!(
        labels(&log)
            .iter()
            .filter(|l| l.starts_with("Connection problem"))
            .count(),
        12
    );
}

#[test]
fn a_server_that_ignores_range_and_keeps_dropping_gives_up_instead_of_downloading_for_ever() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.ignore_range = true;
        b.drop_always_after = Some(500_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert!(r.is_err());
    // each retry starts the file again and gets as far as before: never past the high-water mark
    assert_eq!(pack_requests(&srv).len(), 13);
}

#[test]
fn repeated_breaks_and_refused_resumes_give_up_and_say_so() {
    // Every connection breaks after 100 000 bytes and every resume is refused (416): the part is deleted and
    // started again each time. Before the fix the counter was reset by the new bytes of every restart.
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.always_416 = true;
        b.drop_always_after = Some(100_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert!(r.is_err());
    let n = pack_requests(&srv).len();
    assert!(
        n <= 2 * 13,
        "{n} requests: the refused resumes count against the limit"
    );
    assert!(
        !rig.file("blocks.pack").exists(),
        "an unfinished file is never marked as cached"
    );
}

#[test]
fn a_server_that_refuses_every_resume_with_no_fresh_progress_says_so() {
    // A part from an older run that the server refuses to continue (416), over and over, while the fresh
    // download after each deletion keeps stopping short of the old high-water mark.
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.bad_content_range = Some(BadContentRange::Missing);
        b.drop_always_after = Some(50_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let pack = &files.iter().find(|(p, _)| p == "blocks.pack").unwrap().1;
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    let msg = r.unwrap_err().to_string();
    assert!(msg.contains("blocks.pack"), "{msg}");
    // The text blames the server's refusals, not "the connection" (a mislabelled answer is no break).
    assert_eq!(
        msg,
        "The server keeps refusing to continue the download of blocks.pack, so the install was stopped. Try Install again later."
    );
    assert!(pack_requests(&srv).len() <= 2 * 13 + 1);
}

// ------------------------------------------------------------------------------------------ time limits and Cancel (net-3)

/// Cancel `after` the given pause from another thread.
fn cancel_later(cancel: &CancelToken, after: Duration) -> std::thread::JoinHandle<()> {
    let c = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        c.cancel();
    })
}

/// Waits until the `blocks.pack` download has started (its `.part.hash` file exists), then cancels 300 ms later.
/// Cancelling after a fixed delay was flaky: on a slow disk the download might not have started yet.
fn cancel_once_pack_started(cancel: &CancelToken, rig: &Rig) -> std::thread::JoinHandle<()> {
    let (c, record) = (cancel.clone(), rig.file("blocks.pack.part.hash"));
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + Duration::from_secs(6);
        while !record.exists() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(300));
        c.cancel();
    })
}

#[test]
fn cancel_ends_a_stalled_read_at_once_instead_of_waiting_for_the_stall_limit() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.stall_once_after = Some((100_000, Duration::from_secs(8)));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new(); // read timeout 10 s: far longer than the test may take
    let cancel = CancelToken::new();
    let t = cancel_once_pack_started(&cancel, &rig);
    let clock = std::time::Instant::now();
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(
        clock.elapsed() < Duration::from_secs(3),
        "Cancel waited for the stalled read: {:?}",
        clock.elapsed()
    );
    t.join().unwrap();
    assert!(rig.file("blocks.pack.part").exists(), "the part is kept");
    assert!(rig.sleeps().is_empty());
}

#[test]
fn cancel_ends_a_wait_for_the_answer_at_once() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.header_delay = Some(Duration::from_secs(8));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new(); // response timeout 60 s
    let cancel = CancelToken::new();
    let t = cancel_later(&cancel, Duration::from_millis(600));
    let clock = std::time::Instant::now();
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(
        clock.elapsed() < Duration::from_secs(3),
        "Cancel waited for the answer: {:?}",
        clock.elapsed()
    );
    t.join().unwrap();
}

#[test]
fn an_answer_head_that_trickles_in_is_cut_off_by_the_response_timeout() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    // One byte every 60 ms: every single read is quicker than the 400 ms read limit, only the limit on the
    // whole head can stop it (the head is over 100 bytes, so it would take 6 s or more).
    srv.set(|b| {
        b.header_trickle = Some(Duration::from_millis(60));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let src = rig.source_with(&srv, |o| {
        o.response_timeout = Duration::from_millis(500);
        o.read_timeout = Duration::from_secs(5);
        o.max_retries = 2;
    });
    let clock = std::time::Instant::now();
    let (r, log) = collect(&src, &CancelToken::new());
    let msg = r.unwrap_err().to_string();
    assert!(
        clock.elapsed() < Duration::from_secs(5),
        "the trickle was waited out: {:?}",
        clock.elapsed()
    );
    assert!(
        msg.to_ascii_lowercase().contains("timeout") || msg.contains("timed out"),
        "{msg}"
    );
    assert_eq!(pack_requests(&srv).len(), 3, "first try plus 2 retries");
    assert_eq!(rig.sleeps(), [1, 2]);
    assert_eq!(
        labels(&log)
            .iter()
            .filter(|l| l.starts_with("Connection problem"))
            .count(),
        2
    );
}

#[test]
fn cancel_ends_a_trickling_answer_at_once() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    srv.set(|b| {
        b.header_trickle = Some(Duration::from_millis(60));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let cancel = CancelToken::new();
    let t = cancel_later(&cancel, Duration::from_millis(400));
    let clock = std::time::Instant::now();
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(clock.elapsed() < Duration::from_secs(3));
    t.join().unwrap();
}

// ------------------------------------------------------------------------------------------ delegation

#[test]
fn before_prepare_nothing_is_delegated_and_delete_pack_keeps_the_small_files() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let src = rig.source(&srv);
    assert_eq!(
        src.write_block_to_file("00", Path::new("x"))
            .unwrap_err()
            .to_string(),
        "The mirror has not been downloaded yet."
    );
    assert!(src
        .write_named_index("Patch.index", Path::new("x"))
        .is_err());
    assert!(src.write_launcher_exe(Path::new("x")).is_err());
    assert!(src
        .assemble_archive("ClientData", Path::new("x"), &CancelToken::new())
        .is_err());
    assert!(!src.has_layout("ClientData"));

    collect(&src, &CancelToken::new()).0.unwrap();
    assert!(src.has_layout("ClientData"));
    assert!(src.write_launcher_exe(Path::new("x")).is_ok());
    // a pack part and marker too
    std::fs::write(rig.file("blocks.pack.part"), b"x").unwrap();
    src.delete_pack().unwrap();
    for gone in ["blocks.pack", "blocks.pack.sha256", "blocks.pack.part"] {
        assert!(!rig.file(gone).exists(), "{gone}");
    }
    for kept in [
        "blocks.idx",
        "blocks.idx.sha256",
        "Wildstar.exe",
        "version.txt",
        "16042/Patch.index.bin",
    ] {
        assert!(rig.file(kept).exists(), "{kept}");
    }
    assert!(
        !src.has_layout("ClientData"),
        "the inner mirror is released"
    );
    src.delete_pack().unwrap(); // second call is fine
}

#[test]
fn a_web_source_forwards_the_archive_length_of_the_opened_cache() {
    let srv = start_mirror(small_mirror(100));
    let rig = Rig::new();
    let src = rig.source_with(&srv, |o| {
        o.opener = Arc::new(|_| Ok(Box::new(SizedMirror) as Box<dyn MirrorSource>));
    });
    assert_eq!(
        src.layout_total_size("ClientData"),
        None,
        "nothing is known before prepare"
    );
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_eq!(src.layout_total_size("ClientData"), Some(4242));
    assert_eq!(src.layout_total_size("ClientDataEN"), None);
}

#[test]
fn warnings_name_the_missing_layouts() {
    let srv = start_mirror(small_mirror(100));
    let rig = Rig::new();
    let src = rig.source(&srv);
    assert!(src.warnings().is_empty(), "no manifest loaded yet");
    src.load_manifest().unwrap();
    let w = src.warnings();
    assert_eq!(w.len(), 5, "{w:?}"); // everything but Wildstar.exe is missing
    assert!(w.iter().any(|x| x.contains("layouts/LauncherData.layout")));
}

#[test]
fn cache_dir_helper_and_defaults() {
    let p = http_cache_dir(
        Path::new("root"),
        "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/",
    );
    assert_eq!(
        p,
        Path::new("root").join("cache").join("mirror-a9679fd6167e")
    );
    let o = HttpOptions::default();
    assert_eq!(o.connect_timeout, Duration::from_secs(30));
    assert_eq!(o.read_timeout, Duration::from_secs(60));
    assert_eq!(o.manifest_timeout, Duration::from_secs(60));
    assert_eq!(o.response_timeout, Duration::from_secs(60));
    assert_eq!(o.resolve_timeout, Duration::from_secs(30));
    assert_eq!(o.max_retries, 12);
    assert_eq!(o.progress_interval, Duration::from_millis(250));
}

#[test]
fn the_stand_in_manifest_validates() {
    let m = Manifest::parse(&manifest_json("16042", &small_mirror(10))).unwrap();
    assert_eq!(m.files.len(), 6);
}

// ------------------------------------------------------------------------------------------ probe

#[test]
fn probe_live() {
    let files = small_mirror(2000);
    let total: usize = files.iter().map(|(_, d)| d.len()).sum();
    let srv = start_mirror(files);
    let r = probe_cdn_with(&srv.url(), Duration::from_secs(5));
    assert_eq!(r.status, ProbeStatus::Live, "{r:?}");
    assert_eq!(
        r.detail,
        format!("build 16042 · 6 files · {:.1} GB", total as f64 / 1e9)
    );
    assert_eq!(r.detail, "build 16042 · 6 files · 0.0 GB");
    let reqs = srv.requests_for("manifest.json");
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].headers.get("cache-control").map(String::as_str),
        Some("no-cache")
    );
    assert_eq!(
        reqs[0].headers.get("user-agent").map(String::as_str),
        Some(USER_AGENT)
    );
}

#[test]
fn probe_live_with_big_sizes_and_no_version() {
    let manifest = r#"{"files":[{"path":"a","size":17635406208,"sha256":"x"},{"path":"b","size":30026100,"sha256":"y"}]}"#
        .to_string();
    let srv = StandIn::start(vec![("manifest.json".into(), manifest.into_bytes())]);
    let r = probe_cdn_with(srv.url().trim_end_matches('/'), Duration::from_secs(5)); // no trailing slash is added
    assert_eq!(r.status, ProbeStatus::Live, "{r:?}");
    assert_eq!(r.detail, "build ? · 2 files · 17.7 GB");
}

#[test]
fn probe_offline_reasons() {
    // HTTP error
    let srv = start_mirror(small_mirror(100));
    srv.set(|b| {
        b.status_override.insert("manifest.json".into(), 503);
    });
    let r = probe_cdn_with(&srv.url(), Duration::from_secs(5));
    assert_eq!(
        (r.status, r.detail.as_str()),
        (ProbeStatus::Offline, "HTTP 503")
    );
    srv.set(|b| {
        b.status_override.clear();
    });
    srv.put("manifest.json", b"<html>not json</html>".to_vec());
    let r = probe_cdn_with(&srv.url(), Duration::from_secs(5));
    assert_eq!(
        (r.status, r.detail.as_str()),
        (ProbeStatus::Offline, "bad manifest")
    );
    srv.put("manifest.json", br#"{"version":"1"}"#.to_vec());
    assert_eq!(
        probe_cdn_with(&srv.url(), Duration::from_secs(5)).detail,
        "bad manifest"
    );
    srv.put(
        "manifest.json",
        br#"{"files":[{"path":"a","size":"big"}]}"#.to_vec(),
    );
    assert_eq!(
        probe_cdn_with(&srv.url(), Duration::from_secs(5)).detail,
        "bad manifest"
    );
    // 404
    let empty = StandIn::start(vec![]);
    assert_eq!(
        probe_cdn_with(&empty.url(), Duration::from_secs(5)).detail,
        "HTTP 404"
    );
}

#[test]
fn probe_cannot_connect_to_a_closed_port() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let r = probe_cdn_with(&format!("http://127.0.0.1:{port}/"), Duration::from_secs(5));
    assert_eq!(
        (r.status, r.detail.as_str()),
        (ProbeStatus::Offline, "cannot connect")
    );
}

#[test]
fn probe_no_reply_in_time() {
    let srv = start_mirror(small_mirror(100));
    srv.set(|b| {
        b.stall_once_after = Some((0, Duration::from_secs(4)));
        b.fault_path = Some("manifest.json".into());
    });
    let clock = std::time::Instant::now();
    let r = probe_cdn_with(&srv.url(), Duration::from_secs(1));
    assert!(clock.elapsed() < Duration::from_secs(3));
    assert_eq!(
        (r.status, r.detail.as_str()),
        (ProbeStatus::Offline, "no reply in 1 s")
    );
}

#[test]
fn probe_state_reuses_a_fresh_result_and_forces_a_new_one() {
    let srv = start_mirror(small_mirror(100));
    let st = ProbeState::with_timing(srv.url(), Duration::from_secs(20), Duration::from_secs(5));
    assert_eq!(st.snapshot().status, CdnStatus::Checking);
    assert!(st.probe(false));
    assert_eq!(st.snapshot().status, CdnStatus::Live);
    assert!(!st.probe(false), "fresh result is reused");
    assert_eq!(srv.requests_for("manifest.json").len(), 1);
    assert!(st.probe(true));
    assert_eq!(srv.requests_for("manifest.json").len(), 2);
    srv.set(|b| {
        b.status_override.insert("manifest.json".into(), 500);
    });
    assert!(st.probe(true));
    let s = st.snapshot();
    assert_eq!(
        (s.status, s.detail.as_str()),
        (CdnStatus::Offline, "HTTP 500")
    );
    assert_eq!(s.status.as_str(), "offline");
}

/// The one test that touches the real CDN: a single GET of manifest.json (no block data).
/// Run with `cargo test -p wslauncher-core --test web_mirror -- --ignored`.
#[test]
#[ignore = "uses the real network: one GET of the CDN's manifest.json"]
fn real_cdn_manifest_probe() {
    let r = probe_cdn(wslauncher_core::text::CDN_BASE_URL);
    println!("real probe: {:?} in {} ms: {}", r.status, r.ms, r.detail);
    assert_eq!(r.status, ProbeStatus::Live, "{r:?}");
    assert!(
        r.detail.starts_with("build 16042 · 16 files · "),
        "{}",
        r.detail
    );
}

// ------------------------------------------------------------------------------------------ #6: https only

#[test]
fn the_public_address_check_refuses_plain_http_but_not_the_machine_itself() {
    use wslauncher_core::mirror::http::check_download_source;
    let e = check_download_source("http://cdn.example.com/wildstar/")
        .unwrap_err()
        .to_string();
    assert!(e.contains("not protected"), "{e}");
    assert!(e.contains("https://"), "{e}");
    assert!(
        !e.contains("cdn.example.com"),
        "the address is not repeated: {e}"
    );
    for ok in [
        "https://cdn.example.com/wildstar/",
        "http://127.0.0.1:8080/",
        "http://localhost:8080/",
        "http://[::1]:8080/",
    ] {
        check_download_source(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    // and the source itself refuses it, before any request
    assert!(HttpMirrorSource::new("http://cdn.example.com/x/", "cache-never-made").is_err());
    assert!(!Path::new("cache-never-made").exists());
}

#[test]
fn a_redirect_between_loopback_addresses_is_still_followed() {
    // The https_only rule applies only to https sources; the stand-in is plain http on 127.0.0.1.
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    srv.put("moved/version.txt", b"16042\n".to_vec());
    srv.set(|b| {
        b.redirects
            .insert("version.txt".into(), "/moved/version.txt".into());
    });
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_eq!(std::fs::read(rig.file("version.txt")).unwrap(), b"16042\n");
}

// ------------------------------------------------------------------------------------------ net-5: texts

#[test]
fn a_cache_folder_that_cannot_be_made_is_named_in_the_error() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files);
    let rig = Rig::new();
    // a plain file sits where the cache folder must go
    std::fs::create_dir_all(rig.cache.parent().unwrap()).unwrap();
    std::fs::write(&rig.cache, b"in the way").unwrap();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    let text = r.unwrap_err().to_string();
    assert!(
        text.starts_with(&format!(
            "Could not create the folder {}: ",
            rig.cache.display()
        )),
        "{text}"
    );
    assert!(rig.sleeps().is_empty());
}

#[test]
fn a_link_that_keeps_breaking_ends_with_the_file_name_and_what_to_do() {
    let (_, srv) = mirror_with_pack_of(2 * MIB, 2 * MIB);
    srv.set(|b| {
        b.drop_always_at_offset = Some(100_000);
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    let text = r.unwrap_err().to_string();
    assert!(
        text.starts_with("Could not download blocks.pack: "),
        "{text}"
    );
    assert!(text.ends_with("Try Install again later."), "{text}");
}

// ------------------------------------------------------------------------------------------ net-6: part records

fn pack_of(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    files
        .iter()
        .find(|(p, _)| p == "blocks.pack")
        .unwrap()
        .1
        .clone()
}

#[test]
fn a_part_made_for_another_hash_is_deleted_before_it_is_resumed() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    // what an older version of blocks.pack left behind: the right size range, the wrong bytes
    let old = pseudo_bytes(77, 2 * MIB);
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &old[..700_000]).unwrap();
    std::fs::write(rig.file("blocks.pack.part.hash"), sha256_hex(&old)).unwrap();

    let src = rig.source(&srv);
    let total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
    assert_eq!(
        src.load_manifest().unwrap().1,
        total,
        "a part for another hash counts as 0 bytes done"
    );
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    let reqs = pack_requests(&srv);
    assert_eq!(
        reqs.len(),
        1,
        "one request: no wasted resume and re-download"
    );
    assert!(reqs[0].range.is_none(), "started from byte 0: {reqs:?}");
    assert!(!rig.file("blocks.pack.part.hash").exists());
}

#[test]
fn a_part_with_a_matching_record_is_resumed() {
    let files = small_mirror(2 * MIB);
    let pack = pack_of(&files);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..700_000]).unwrap();
    std::fs::write(rig.file("blocks.pack.part.hash"), sha256_hex(&pack)).unwrap();
    let src = rig.source(&srv);
    let (_, remaining) = src.load_manifest().unwrap();
    assert!(remaining < 2 * MIB as u64 + 14_000, "{remaining}");
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert_eq!(
        pack_requests(&srv)[0].range,
        Some("bytes=700000-".to_string())
    );
}

#[test]
fn a_part_without_a_record_from_an_older_launcher_is_resumed_and_gets_one() {
    let files = small_mirror(2 * MIB);
    let pack = pack_of(&files);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.stall_once_after = Some((1_000_000, Duration::from_secs(8)));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack[..300_000]).unwrap();
    let cancel = CancelToken::new();
    let t = cancel_once_pack_started(&cancel, &rig);
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    t.join().unwrap();
    assert_eq!(
        pack_requests(&srv)[0].range,
        Some("bytes=300000-".to_string()),
        "resumed"
    );
    assert_eq!(
        std::fs::read_to_string(rig.file("blocks.pack.part.hash")).unwrap(),
        sha256_hex(&pack),
        "the part now says which file it belongs to"
    );
}

#[test]
fn a_cancelled_download_leaves_a_record_and_a_finished_one_leaves_none() {
    let files = small_mirror(2 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| {
        b.stall_once_after = Some((500_000, Duration::from_secs(8)));
        b.fault_path = Some("blocks.pack".into());
    });
    let rig = Rig::new();
    let cancel = CancelToken::new();
    let t = cancel_once_pack_started(&cancel, &rig);
    let (r, _) = collect(&rig.source(&srv), &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    t.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(rig.file("blocks.pack.part.hash")).unwrap(),
        sha256_hex(&pack_of(&files))
    );
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert!(!rig.file("blocks.pack.part.hash").exists());
}

// ------------------------------------------------------------------------------------------ net-7: the cache lock

/// Holds the lock of a cache folder the way another launcher would.
fn hold_cache_lock(cache: &Path) -> std::fs::File {
    std::fs::create_dir_all(cache).unwrap();
    let f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(cache.join(wslauncher_core::mirror::http::LOCK_NAME))
        .unwrap();
    f.lock().unwrap();
    f
}

#[test]
fn a_cache_that_another_launcher_is_downloading_into_fails_at_once_with_a_plain_message() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let other = hold_cache_lock(&rig.cache);
    let clock = std::time::Instant::now();
    let (r, _) = collect(&rig.source(&srv), &CancelToken::new());
    assert_eq!(
        r.unwrap_err().to_string(),
        format!(
            "Another WS Launcher window or command is already downloading into {}. Wait for it to finish, or close it, and try again.",
            rig.cache.display()
        )
    );
    assert!(clock.elapsed() < Duration::from_secs(3), "it did not wait");
    assert!(rig.sleeps().is_empty());
    assert!(
        srv.requests().iter().all(|r| r.path == "manifest.json"),
        "no file was requested: {:?}",
        srv.requests()
    );
    assert!(
        !rig.file("blocks.pack.part").exists(),
        "nothing written into the shared cache"
    );

    drop(other); // the other launcher is done
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
}

#[test]
fn delete_pack_leaves_everything_alone_while_another_launcher_is_downloading() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    let src = rig.source(&srv);
    collect(&src, &CancelToken::new()).0.unwrap();
    let other = hold_cache_lock(&rig.cache);
    let e = src.delete_pack().unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
    assert!(
        e.to_string().contains("Another WS Launcher"),
        "plain text: {e}"
    );
    assert!(rig.file("blocks.pack").exists(), "nothing was deleted");
    drop(other);
    src.delete_pack().unwrap();
    assert!(!rig.file("blocks.pack").exists());
}

#[test]
fn a_cache_that_is_complete_needs_no_lock() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let _other = hold_cache_lock(&rig.cache);
    srv.clear_log();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_eq!(srv.requests().len(), 1, "only the manifest");
}

#[test]
fn two_launchers_on_one_cache_the_second_is_told_and_the_first_is_not_disturbed() {
    let files = small_mirror(4 * MIB);
    let srv = start_mirror(files.clone());
    srv.set(|b| b.chunk_delay = Duration::from_millis(20));
    let rig = Rig::new();
    let first = Arc::new(rig.source(&srv));
    let second = rig.source(&srv);
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (f2, s2) = (first.clone(), started.clone());
    let t = std::thread::spawn(move || {
        f2.prepare(
            &|p| {
                if p.label.starts_with("Downloading blocks.pack") {
                    s2.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            },
            &CancelToken::new(),
        )
    });
    let clock = std::time::Instant::now();
    while !started.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(
            clock.elapsed() < Duration::from_secs(20),
            "the first never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let (r, _) = collect(&second, &CancelToken::new());
    assert!(r
        .unwrap_err()
        .to_string()
        .starts_with("Another WS Launcher window or command is already downloading"),);
    t.join().unwrap().unwrap();
    assert_same(&rig, &files);
}

// ------------------------------------------------------------------------------------------ durable finish

#[test]
fn a_finished_cache_holds_no_temporary_or_part_files() {
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            if e.path().is_dir() {
                walk(&e.path(), out);
            } else {
                out.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    let mut names = Vec::new();
    walk(&rig.cache, &mut names);
    for n in &names {
        assert!(
            !n.ends_with(".tmp") && !n.ends_with(".part") && !n.ends_with(".part.hash"),
            "leftover {n}"
        );
    }
    assert!(names.contains(&"download.lock".to_string()));
}

#[test]
fn a_crash_between_the_marker_and_the_rename_costs_a_hash_not_a_download() {
    // The state after "marker written, part not yet renamed": the part is complete, its marker exists and
    // the finished file does not. The next run hashes the part and finishes it; no request for the pack.
    let files = small_mirror(MIB);
    let pack = pack_of(&files);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    std::fs::create_dir_all(&rig.cache).unwrap();
    std::fs::write(rig.file("blocks.pack.part"), &pack).unwrap();
    std::fs::write(rig.file("blocks.pack.part.hash"), sha256_hex(&pack)).unwrap();
    std::fs::write(rig.file("blocks.pack.sha256"), sha256_hex(&pack)).unwrap();
    let src = rig.source(&srv);
    assert!(!rig.file("blocks.pack").exists());
    collect(&src, &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert!(pack_requests(&srv).is_empty());
}

#[test]
fn a_right_sized_pack_with_a_lost_tail_and_no_marker_is_found_and_downloaded_again() {
    // The zeroed-tail state of net-11: right size, damaged end. Without a marker nothing vouches for it, so
    // it is hashed, found wrong and downloaded again.
    let files = small_mirror(MIB);
    let srv = start_mirror(files.clone());
    let rig = Rig::new();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    let pack_path = rig.file("blocks.pack");
    let mut bytes = std::fs::read(&pack_path).unwrap();
    let n = bytes.len();
    bytes[n - 1000..].fill(0); // a lost tail
    std::fs::write(&pack_path, bytes).unwrap();
    std::fs::remove_file(rig.file("blocks.pack.sha256")).unwrap();
    srv.clear_log();
    collect(&rig.source(&srv), &CancelToken::new()).0.unwrap();
    assert_same(&rig, &files);
    assert_eq!(pack_requests(&srv).len(), 1, "downloaded again");
}
