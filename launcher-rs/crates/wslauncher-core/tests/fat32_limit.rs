//! A drive that cannot hold a big file (FAT32 stops at 4 GB per file) while `blocks.pack` is downloaded
//! (audit item fs-kinds-3). The limit is emulated with `RLIMIT_FSIZE`, which makes the kernel answer a
//! write past it with the same "File too large" error (EFBIG) a FAT32 drive gives. The limit is
//! process-wide, so this is the only test of this file (own process); the SIGXFSZ signal that comes with
//! it is ignored. Not run on Windows (the text of the error there is unverified).
#![cfg(unix)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use support::*;
use wslauncher_core::mirror::http::{HttpMirrorSource, HttpOptions};
use wslauncher_core::mirror::MirrorSource;
use wslauncher_core::progress::CancelToken;
use wslauncher_core::Result;

const MIB: usize = 1024 * 1024;

struct Null;
impl MirrorSource for Null {
    fn prepare(
        &self,
        _r: &(dyn Fn(wslauncher_core::progress::Progress) + Sync),
        _c: &CancelToken,
    ) -> Result<()> {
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
    fn has_layout(&self, _m: &str) -> bool {
        true
    }
    fn assemble_archive(&self, _m: &str, _o: &Path, _c: &CancelToken) -> Result<()> {
        Ok(())
    }
}

fn set_file_size_limit(soft: libc::rlim_t) {
    // SAFETY: plain libc calls with valid arguments; only this process is affected.
    unsafe {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut lim), 0);
        lim.rlim_cur = soft.min(lim.rlim_max);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &lim), 0);
    }
}

#[test]
fn a_file_the_drive_cannot_hold_deletes_the_stuck_part_and_names_the_fat32_limit() {
    // SAFETY: ignoring a signal is always allowed.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
    }
    let files = small_mirror(3 * MIB);
    let srv = start_mirror(files.clone());
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let sleeps = Arc::new(Mutex::new(0usize));
    let s2 = sleeps.clone();
    let opts = HttpOptions {
        no_proxy: true,
        progress_interval: std::time::Duration::ZERO,
        sleeper: Arc::new(move |_, _| *s2.lock().unwrap() += 1),
        opener: Arc::new(|_| Ok(Box::new(Null) as Box<dyn MirrorSource>)),
        ..HttpOptions::default()
    };
    let src = HttpMirrorSource::with_options(&srv.url(), &cache, opts).unwrap();

    set_file_size_limit(MIB as u64 + MIB as u64 / 2); // the pack (3 MiB) cannot be stored, the rest can
    let r = src.prepare(&|_| {}, &CancelToken::new());
    let text = r.expect_err("the pack cannot be written").to_string();
    assert!(text.starts_with("blocks.pack is "), "{text}");
    assert!(text.contains("FAT32") && text.contains("4 GB"), "{text}");
    assert_eq!(
        *sleeps.lock().unwrap(),
        0,
        "waiting cannot help: not retried"
    );
    assert_eq!(srv.requests_for("blocks.pack").len(), 1);
    assert!(
        !cache.join("blocks.pack.part").exists(),
        "the stuck part must not stay: it would count as downloaded for ever"
    );
    assert!(!cache.join("blocks.pack.part.hash").exists());
    assert!(!cache.join("blocks.pack").exists());

    // On a drive that can hold it (limit lifted) the next Install just works: nothing is stuck.
    set_file_size_limit(libc::RLIM_INFINITY);
    src.prepare(&|_| {}, &CancelToken::new()).unwrap();
    assert!(cache.join("blocks.pack.sha256").exists());
    assert_eq!(
        std::fs::metadata(cache.join("blocks.pack")).unwrap().len(),
        3 * MIB as u64
    );
}
