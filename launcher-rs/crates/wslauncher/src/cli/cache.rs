//! `--clear-download-cache`: list, or with `--yes` remove, the download folders that web installs leave
//! behind (audit failure-paths-10, the command-line half; the window has "Clear download cache...").
//! It only ever touches `mirror-*` folders directly inside the cache root: the launcher's own
//! `<data folder>/cache`, or the folder given with `--cache-dir` (the same rule as `--install`).

use super::install::{Sink, StdSink};
use crate::controller::{cache, texts};
use std::path::{Path, PathBuf};
use wslauncher_core::portable::Portable;

/// What `--clear-download-cache` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ClearArgs {
    /// Remove the folders. Without it the command only lists them.
    pub(super) yes: bool,
    /// The folder that holds the `mirror-*` folders, as given to `--install --cache-dir`.
    pub(super) cache_dir: Option<PathBuf>,
}

/// Parse `args` (the whole command line, `args[0]` is `--clear-download-cache`). `Err` is the problem text;
/// the caller prints it with the usage and exits 2.
pub(super) fn parse_args(args: &[String]) -> Result<ClearArgs, String> {
    let mut it = args.iter().skip(1);
    let mut yes = false;
    let mut cache_dir = None;
    while let Some(opt) = it.next() {
        match opt.as_str() {
            "--yes" => yes = true,
            "--cache-dir" => match it.next() {
                Some(d) if !d.trim().is_empty() => cache_dir = Some(PathBuf::from(d)),
                _ => return Err("--cache-dir needs a folder".into()),
            },
            other => {
                return Err(format!(
                    "unknown option for --clear-download-cache: {other}"
                ))
            }
        }
    }
    Ok(ClearArgs { yes, cache_dir })
}

/// `--clear-download-cache` for the real process.
pub(super) fn run(args: &ClearArgs) -> i32 {
    let root = match &args.cache_dir {
        Some(dir) => dir.clone(),
        None => Portable::global().root().join("cache"),
    };
    execute(args, &root, &StdSink)
}

/// One count and its noun: "1 download folder", "3 download folders".
fn folders(n: usize) -> String {
    if n == 1 {
        "1 download folder".to_string()
    } else {
        format!("{n} download folders")
    }
}

/// List the cache folders under `cache_root`, and remove them when `--yes` was given. Exit codes: 0 done
/// (also when there was nothing to do, or a folder was left alone because a download is running in it),
/// 1 a folder could not be removed (the others are still tried).
fn execute(args: &ClearArgs, cache_root: &Path, say: &dyn Sink) -> i32 {
    let found = cache::list_in(cache_root);
    if found.is_empty() {
        say.out(&format!(
            "There are no download folders to remove in {}.",
            cache_root.display()
        ));
        return 0;
    }
    if !args.yes {
        for c in &found {
            say.out(&format!(
                "{}  {}",
                c.dir.display(),
                texts::cache_size(c.bytes)
            ));
        }
        say.out(&format!(
            "{}, {} in all. Nothing was removed. Run the same command with --yes to remove {}.",
            folders(found.len()),
            texts::cache_size(cache::total_bytes(&found)),
            if found.len() == 1 { "it" } else { "them" }
        ));
        return 0;
    }
    let (mut removed, mut freed, mut failed) = (0usize, 0u64, false);
    for c in &found {
        match cache::clear(&c.dir) {
            Ok(Some(bytes)) => {
                removed += 1;
                freed = freed.saturating_add(bytes);
                say.out(&format!(
                    "Removed {} ({})",
                    c.dir.display(),
                    texts::cache_size(bytes)
                ));
            }
            Ok(None) => say.out(&format!(
                "Left {} alone: another WS Launcher is downloading into it right now.",
                c.dir.display()
            )),
            Err(e) => {
                failed = true;
                say.err(&texts::cache_not_removed(&e));
            }
        }
    }
    say.out(&format!(
        "Removed {} and freed {}.",
        folders(removed),
        texts::cache_size(freed)
    ));
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wslauncher_core::mirror::http::LOCK_NAME;

    #[derive(Default)]
    struct Lines {
        out: Mutex<Vec<String>>,
        err: Mutex<Vec<String>>,
    }

    impl Sink for Lines {
        fn out(&self, line: &str) {
            self.out.lock().unwrap().push(line.to_string());
        }
        fn err(&self, line: &str) {
            self.err.lock().unwrap().push(line.to_string());
        }
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn yes() -> ClearArgs {
        ClearArgs {
            yes: true,
            cache_dir: None,
        }
    }

    /// A cache folder `root/name` holding `bytes` of downloaded data.
    fn make(root: &Path, name: &str, bytes: usize) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("Patch")).unwrap();
        std::fs::write(dir.join("Patch").join("blocks.pack"), vec![7u8; bytes]).unwrap();
        dir
    }

    #[test]
    fn the_options_are_read_and_a_bad_one_is_said() {
        assert_eq!(
            parse_args(&args(&["--clear-download-cache"])),
            Ok(ClearArgs {
                yes: false,
                cache_dir: None
            })
        );
        assert_eq!(
            parse_args(&args(&[
                "--clear-download-cache",
                "--yes",
                "--cache-dir",
                "x"
            ])),
            Ok(ClearArgs {
                yes: true,
                cache_dir: Some(PathBuf::from("x"))
            })
        );
        let bad = parse_args(&args(&["--clear-download-cache", "--bogus"])).unwrap_err();
        assert!(bad.contains("--bogus"), "{bad}");
        for missing in [
            &["--clear-download-cache", "--cache-dir"][..],
            &["--clear-download-cache", "--cache-dir", "  "][..],
        ] {
            let e = parse_args(&args(missing)).unwrap_err();
            assert_eq!(e, "--cache-dir needs a folder");
        }
    }

    #[test]
    fn without_yes_it_lists_the_folders_and_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let a = make(root.path(), "mirror-aaa", 3000);
        let b = make(root.path(), "mirror-bbb", 5000);
        let say = Lines::default();
        let code = execute(
            &ClearArgs {
                yes: false,
                cache_dir: None,
            },
            root.path(),
            &say,
        );
        assert_eq!(code, 0);
        let out = say.out.lock().unwrap().clone();
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(
            out[0].contains("mirror-aaa") && out[0].ends_with("under 0.1 GB"),
            "{out:?}"
        );
        assert!(out[1].contains("mirror-bbb"), "{out:?}");
        assert!(
            out[2].starts_with("2 download folders, under 0.1 GB in all."),
            "{out:?}"
        );
        assert!(
            out[2].contains("Nothing was removed") && out[2].contains("--yes"),
            "{out:?}"
        );
        assert!(a.is_dir() && b.is_dir());
        assert!(say.err.lock().unwrap().is_empty());
    }

    #[test]
    fn with_yes_it_removes_only_the_mirror_folders() {
        let root = tempfile::tempdir().unwrap();
        let a = make(root.path(), "mirror-aaa", 3000);
        let b = make(root.path(), "mirror-bbb", 5000);
        let other = make(root.path(), "other", 100);
        std::fs::write(root.path().join("mirror-file"), b"a file, not a folder").unwrap();
        #[cfg(unix)]
        let outside = {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("keep.txt"), b"mine").unwrap();
            std::os::unix::fs::symlink(outside.path(), root.path().join("mirror-link")).unwrap();
            outside
        };
        let say = Lines::default();
        assert_eq!(execute(&yes(), root.path(), &say), 0);
        let out = say.out.lock().unwrap().clone();
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(
            out[0].starts_with("Removed ") && out[0].contains("mirror-aaa"),
            "{out:?}"
        );
        assert_eq!(out[2], "Removed 2 download folders and freed under 0.1 GB.");
        assert!(!a.exists() && !b.exists());
        assert!(other.is_dir(), "a folder that is not mirror-* stays");
        assert!(
            root.path().join("mirror-file").is_file(),
            "a file named like one stays"
        );
        #[cfg(unix)]
        {
            assert!(
                outside.path().join("keep.txt").is_file(),
                "a link is never followed"
            );
            assert!(root.path().join("mirror-link").is_symlink());
        }
    }

    #[test]
    fn a_folder_another_launcher_is_downloading_into_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let busy = make(root.path(), "mirror-busy", 3000);
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(busy.join(LOCK_NAME))
            .unwrap();
        lock.try_lock().unwrap();
        let free = make(root.path(), "mirror-free", 3000);
        let say = Lines::default();
        assert_eq!(execute(&yes(), root.path(), &say), 0);
        let out = say.out.lock().unwrap().clone();
        assert!(
            out.iter().any(|l| l.starts_with("Left ")
                && l.contains("mirror-busy")
                && l.contains("downloading into it")),
            "{out:?}"
        );
        assert_eq!(
            out.last().unwrap(),
            "Removed 1 download folder and freed under 0.1 GB."
        );
        assert!(busy.is_dir(), "the busy folder is untouched");
        assert!(!free.exists());
        drop(lock);
    }

    #[test]
    fn no_folders_or_no_cache_root_says_there_is_nothing_to_do() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("not-there");
        for args in [
            yes(),
            ClearArgs {
                yes: false,
                cache_dir: None,
            },
        ] {
            let say = Lines::default();
            assert_eq!(execute(&args, &missing, &say), 0);
            let out = say.out.lock().unwrap().clone();
            assert_eq!(out.len(), 1, "{out:?}");
            assert!(
                out[0].starts_with("There are no download folders to remove in "),
                "{out:?}"
            );
        }
        assert!(!missing.exists(), "nothing is created");
    }

    /// A folder that cannot be emptied gives exit code 1 and a plain sentence on stderr, and the other
    /// folders are still removed. Needs an account that obeys folder permissions (not root).
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_removed_gives_exit_1_and_the_rest_are_still_removed() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let bad = make(root.path(), "mirror-aaa-bad", 3000);
        let locked = bad.join("Patch");
        let good = make(root.path(), "mirror-zzz-good", 3000);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&locked).is_ok() {
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            eprintln!("NOT RUN: this account ignores folder permissions (root), so a folder cannot be made unremovable");
            return;
        }
        let say = Lines::default();
        let code = execute(&yes(), root.path(), &say);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(code, 1);
        let err = say.err.lock().unwrap().clone();
        assert_eq!(err.len(), 1, "{err:?}");
        assert!(
            err[0].starts_with("The downloaded game data could not be fully removed."),
            "{err:?}"
        );
        assert!(
            !good.exists(),
            "the folder after the failing one was still removed"
        );
    }
}
