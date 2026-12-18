//! The download caches of the web sources (audit failure-paths-10): finding them, sizing them and removing
//! them. Each source has its own folder, `<data folder>/cache/mirror-<id>` (SPEC-A 8.4); a cancelled or
//! failed download stays there for good unless something takes it away.
//!
//! Bookkeeping files of the downloader (`download.lock`, `<file>.part.hash`) are not game data: they are
//! left out of every size, and a folder holding nothing else counts as empty.

use super::{texts, Ctl};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wslauncher_core::mirror::http::LOCK_NAME;

/// Leftover downloads smaller than this are not worth a question after an install.
const OFFER_MIN_BYTES: u64 = 100_000_000;

/// One cache folder and the bytes of downloaded data in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cache {
    pub dir: PathBuf,
    pub bytes: u64,
}

/// Is this file the downloader's own bookkeeping rather than game data?
fn is_bookkeeping(name: &OsStr) -> bool {
    name == LOCK_NAME || name.to_str().is_some_and(|n| n.ends_with(".part.hash"))
}

/// Every cache folder under `data_root` (`cache/mirror-*`), smallest path first. A link named like one is
/// not listed and never followed.
pub fn list(data_root: &Path) -> Vec<Cache> {
    list_in(&data_root.join("cache"))
}

/// The same for a cache root given directly (`--cache-dir`): every `mirror-*` folder directly inside it.
pub fn list_in(cache_root: &Path) -> Vec<Cache> {
    let Ok(entries) = fs::read_dir(cache_root) else {
        return Vec::new();
    };
    let mut found: Vec<Cache> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("mirror-"))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| Cache {
            bytes: data_bytes(&e.path()),
            dir: e.path(),
        })
        .collect();
    found.sort_by(|a, b| a.dir.cmp(&b.dir));
    found
}

/// Bytes of downloaded data under `dir`: every file but the bookkeeping ones, links not followed, a sum
/// that cannot wrap.
pub fn data_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries.filter_map(Result::ok).fold(0u64, |sum, e| {
        let Ok(kind) = e.file_type() else {
            return sum;
        };
        let bytes = if kind.is_dir() {
            data_bytes(&e.path())
        } else if kind.is_file() && !is_bookkeeping(&e.file_name()) {
            e.metadata().map_or(0, |m| m.len())
        } else {
            0
        };
        sum.saturating_add(bytes)
    })
}

/// The total of several caches.
pub fn total_bytes(caches: &[Cache]) -> u64 {
    caches.iter().fold(0u64, |a, c| a.saturating_add(c.bytes))
}

/// Remove one cache folder with everything in it. `Ok(Some(bytes))` is the size of the data that went;
/// `Ok(None)` means another WS Launcher window or command is downloading into it right now (it holds
/// `download.lock`), so nothing was touched. `Err` is plain English and names the path.
pub fn clear(dir: &Path) -> Result<Option<u64>, String> {
    let lock_path = dir.join(LOCK_NAME);
    // Same rule as `HttpMirrorSource::delete_pack`: a lock file that is missing, or on a drive without
    // locks, means nobody is downloading.
    let lock = match OpenOptions::new().write(true).open(&lock_path) {
        Ok(file) => match file.try_lock() {
            Ok(()) => Some(file),
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(_)) => None,
        },
        Err(_) => None,
    };
    let bytes = data_bytes(dir);
    let entries = fs::read_dir(dir).map_err(|e| could_not_remove(dir, &e))?;
    for entry in entries {
        let entry = entry.map_err(|e| could_not_remove(dir, &e))?;
        if entry.file_name() == LOCK_NAME {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        // `remove_dir_all` removes a link inside as the link, never what it points to.
        let gone = if is_dir {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        gone.map_err(|e| could_not_remove(&path, &e))?;
    }
    // The lock file goes last, and only once the handle is closed (Windows cannot delete an open file).
    drop(lock);
    match fs::remove_file(&lock_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(could_not_remove(&lock_path, &e)),
    }
    fs::remove_dir(dir).map_err(|e| could_not_remove(dir, &e))?;
    Ok(Some(bytes))
}

fn could_not_remove(path: &Path, e: &std::io::Error) -> String {
    texts::could_not_remove(&path.display().to_string(), &e.to_string())
}

impl Ctl {
    /// `ClearDownloadCache` (Source menu): remove the downloaded game data of every web source, after a
    /// confirm. Not while an install or a Proton download runs.
    pub(super) fn clear_download_cache(self: &Arc<Self>) -> Result<(), String> {
        if self.is_busy() {
            self.toast(texts::CACHE_BUSY);
            return Ok(());
        }
        let caches = list(self.opts.portable.root());
        let bytes = total_bytes(&caches);
        if bytes == 0 {
            // Nothing but empty folders and the downloader's own files: tidy them up without a question.
            if !caches.is_empty() {
                let _ = self.remove_caches(&caches, false);
            }
            self.toast(texts::NO_CACHE);
            return Ok(());
        }
        if !self.confirm(
            texts::CLEAR_CACHE_TITLE,
            &texts::confirm_clear_cache(&texts::cache_size(bytes)),
        ) {
            return Ok(());
        }
        let text = self.remove_caches(&caches, false);
        self.toast(text);
        Ok(())
    }

    /// After a good install: offer to remove the downloads of every source but the one just used (`keep`;
    /// `None` after an install from a local mirror, which has no cache of its own).
    pub(super) fn offer_to_clear_other_caches(&self, keep: Option<&Path>) {
        let others: Vec<Cache> = list(self.opts.portable.root())
            .into_iter()
            .filter(|c| Some(c.dir.as_path()) != keep && c.bytes >= OFFER_MIN_BYTES)
            .collect();
        if others.is_empty() {
            return;
        }
        let size = texts::cache_size(total_bytes(&others));
        if self.confirm(
            texts::FREE_SPACE_TITLE,
            &texts::offer_remove_old_downloads(&size),
        ) {
            // The caller (the install job) still holds the busy flag.
            let text = self.remove_caches(&others, true);
            self.toast(text);
        }
    }

    /// Remove the given caches while the busy flag is held, so no install can start on one of them
    /// meanwhile, and say what happened. `busy_already`: the caller holds the flag (the install job);
    /// otherwise it is taken here and given back.
    fn remove_caches(&self, caches: &[Cache], busy_already: bool) -> String {
        let claimed = if busy_already {
            None
        } else {
            match self.begin_job() {
                Some(token) => Some(token),
                None => return texts::CACHE_BUSY.to_string(),
            }
        };
        let (mut freed, mut in_use, mut problems) = (0u64, 0usize, Vec::new());
        for cache in caches {
            match clear(&cache.dir) {
                Ok(Some(bytes)) => freed = freed.saturating_add(bytes),
                Ok(None) => in_use += 1,
                Err(e) => problems.push(e),
            }
        }
        if claimed.is_some() {
            self.end_job();
            self.push_state();
        }
        if !problems.is_empty() {
            return texts::cache_not_removed(&problems.join(" "));
        }
        if in_use > 0 {
            return if freed == 0 {
                texts::CACHE_ALL_IN_USE.to_string()
            } else {
                format!(
                    "{}{}",
                    texts::cache_cleared(&texts::cache_size(freed)),
                    texts::CACHE_IN_USE_SUFFIX
                )
            };
        }
        texts::cache_cleared(&texts::cache_size(freed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_cache(root: &Path, id: &str, pack: usize) -> PathBuf {
        let dir = root.join("cache").join(format!("mirror-{id}"));
        fs::create_dir_all(dir.join("16042")).unwrap();
        fs::write(dir.join("blocks.pack"), vec![1u8; pack]).unwrap();
        fs::write(dir.join("16042").join("Patch.index.bin"), [2u8; 20]).unwrap();
        // The downloader's bookkeeping: never counted.
        fs::write(dir.join(LOCK_NAME), b"").unwrap();
        fs::write(dir.join("blocks.pack.part.hash"), vec![3u8; 500]).unwrap();
        dir
    }

    #[test]
    fn caches_are_listed_with_their_data_size_and_without_the_bookkeeping_files() {
        let root = tempfile::tempdir().unwrap();
        assert!(list(root.path()).is_empty(), "no cache folder yet");
        let a = make_cache(root.path(), "aaa", 1000);
        let b = make_cache(root.path(), "bbb", 5);
        fs::create_dir_all(root.path().join("cache").join("not-a-mirror")).unwrap();
        fs::write(root.path().join("cache").join("mirror-file"), b"x").unwrap();
        let found = list(root.path());
        assert_eq!(
            found,
            vec![
                Cache {
                    dir: a,
                    bytes: 1020
                },
                Cache { dir: b, bytes: 25 }
            ]
        );
        assert_eq!(total_bytes(&found), 1045);
    }

    #[test]
    fn a_folder_with_only_a_lock_and_hash_files_is_empty() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("cache").join("mirror-ccc");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LOCK_NAME), b"").unwrap();
        fs::write(dir.join("x.part.hash"), b"abcdef").unwrap();
        assert_eq!(list(root.path())[0].bytes, 0);
    }

    #[test]
    fn clearing_removes_the_folder_and_reports_the_data_that_went() {
        let root = tempfile::tempdir().unwrap();
        let a = make_cache(root.path(), "aaa", 1000);
        let keep = make_cache(root.path(), "bbb", 7);
        assert_eq!(clear(&a), Ok(Some(1020)));
        assert!(!a.exists());
        assert!(keep.join("blocks.pack").is_file(), "another cache stays");
    }

    #[test]
    fn a_cache_another_launcher_is_downloading_into_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let dir = make_cache(root.path(), "aaa", 1000);
        let holder = OpenOptions::new()
            .write(true)
            .open(dir.join(LOCK_NAME))
            .unwrap();
        holder.try_lock().unwrap();
        assert_eq!(clear(&dir), Ok(None));
        assert!(dir.join("blocks.pack").is_file(), "nothing was deleted");
        drop(holder);
        assert_eq!(clear(&dir), Ok(Some(1020)));
        assert!(!dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_a_cache_is_removed_as_a_link_and_its_target_survives() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("precious"), b"keep me").unwrap();
        let dir = make_cache(root.path(), "aaa", 10);
        std::os::unix::fs::symlink(outside.path(), dir.join("link")).unwrap();
        assert!(clear(&dir).unwrap().is_some());
        assert!(!dir.exists());
        assert_eq!(
            fs::read(outside.path().join("precious")).unwrap(),
            b"keep me"
        );
    }
}
