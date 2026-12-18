//! The embedded Windows helper (the "game starter", SPEC-B 3.5.4). Owner: worker "linux".
//!
//! The Linux build carries the Windows build of this same program (`build.rs` embeds the file named by
//! `WSLAUNCHER_HELPER_EXE`) and writes it to `<data>/runtime/` the first time Play needs it, again only when the
//! embedded copy differs. Play then runs its `--launch` mode under Proton.
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// File name of the starter inside `<data>/runtime/` (the same as the C# launcher's).
pub const HELPER_NAME: &str = "WSLauncher Starter.exe";

/// Shown when this build has no helper inside it (a dev build without `WSLAUNCHER_HELPER_EXE`).
pub const NO_HELPER: &str =
    "This launcher was built without its game starter (this build has no embedded Windows \
helper). Rebuild it with build.sh.";

static EMBEDDED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/helper.exe"));

/// True when a helper is compiled in.
#[cfg(test)]
pub fn has_embedded_helper() -> bool {
    !EMBEDDED.is_empty()
}

/// Write the helper to `<data_root>/runtime/WSLauncher Starter.exe` unless the same bytes are already
/// there (length, then SHA-256); returns its path. Development override: when `WSLAUNCHER_HELPER_PATH` names a file,
/// that file is used instead of the embedded copy.
pub fn ensure_helper(data_root: &Path) -> Result<PathBuf, String> {
    match std::env::var_os("WSLAUNCHER_HELPER_PATH").filter(|v| !v.is_empty()) {
        Some(p) => {
            let bytes = fs::read(&p)
                .map_err(|e| format!("WSLAUNCHER_HELPER_PATH could not be read: {e}"))?;
            ensure_helper_with(data_root, &bytes)
        }
        None => ensure_helper_with(data_root, EMBEDDED),
    }
}

/// `ensure_helper` for given helper bytes (tests). Empty bytes mean "no helper".
pub fn ensure_helper_with(data_root: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.is_empty() {
        return Err(NO_HELPER.to_string());
    }
    let dir = data_root.join("runtime");
    let path = dir.join(HELPER_NAME);
    if same_content(&path, bytes) {
        return Ok(path);
    }
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let temp = dir.join(format!("{HELPER_NAME}.new"));
    fs::write(&temp, bytes).map_err(|e| format!("{}: {e}", temp.display()))?;
    fs::rename(&temp, &path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("{}: {e}", path.display())
    })?;
    Ok(path)
}

fn same_content(path: &Path, bytes: &[u8]) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() != bytes.len() as u64 {
        return false;
    }
    fs::read(path).is_ok_and(|have| Sha256::digest(&have) == Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_when_missing_skips_when_same_and_replaces_when_different() {
        let tmp = tempfile::tempdir().unwrap();
        let a = b"MZ-helper-version-a".to_vec();
        let p = ensure_helper_with(tmp.path(), &a).unwrap();
        assert_eq!(p, tmp.path().join("runtime").join(HELPER_NAME));
        assert_eq!(fs::read(&p).unwrap(), a);

        // same bytes: untouched (modification time stays)
        let t1 = fs::metadata(&p).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(ensure_helper_with(tmp.path(), &a).unwrap(), p);
        assert_eq!(fs::metadata(&p).unwrap().modified().unwrap(), t1);

        // same length, different bytes: replaced (the length-only shortcut must not be trusted)
        let mut same_len = a.clone();
        same_len[3] ^= 0xff;
        ensure_helper_with(tmp.path(), &same_len).unwrap();
        assert_eq!(fs::read(&p).unwrap(), same_len);

        // different length: replaced; no .new file is left behind
        let b = b"MZ-a-longer-helper-version-b".to_vec();
        ensure_helper_with(tmp.path(), &b).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b);
        let names: Vec<String> = fs::read_dir(tmp.path().join("runtime"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [HELPER_NAME]);
    }

    #[test]
    fn an_empty_helper_says_the_build_has_none() {
        let tmp = tempfile::tempdir().unwrap();
        let err = ensure_helper_with(tmp.path(), b"").unwrap_err();
        assert!(err.contains("no embedded Windows helper"), "{err}");
        assert!(
            !tmp.path().join("runtime").exists(),
            "nothing is written for a missing helper"
        );
    }

    #[test]
    fn a_dev_build_without_helper_exe_embeds_nothing() {
        // build.rs writes an empty file when WSLAUNCHER_HELPER_EXE is unset; with it set this test is moot.
        if std::env::var_os("WSLAUNCHER_HELPER_EXE").is_none() {
            assert!(!has_embedded_helper());
        }
    }
}
