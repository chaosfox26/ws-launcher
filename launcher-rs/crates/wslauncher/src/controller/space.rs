//! Space and folder rules shared by the window's Install and the headless `--install` (audit install-2,
//! install-5, cli-build-7, security-4, failure-paths-4, fs-kinds-2). One place, so the two front ends
//! cannot drift apart and the text of a confirm is always built from the figure the check used.

use super::texts;
use std::path::Path;
use wslauncher_core::client::four_gb_limited_file_system;
use wslauncher_core::install::{
    folders_overlap, install_target_clash, install_target_refusal, ARCHIVE_MODULES,
};
use wslauncher_core::mirror::MirrorSource;
use wslauncher_core::text::format_gb;

pub const GIB: u64 = 1024 * 1024 * 1024;

/// Space the finished client needs when it is built from the web: 18 GiB (SPEC-A 8.2). A web install has
/// no archive sizes before the download, so this stays a fixed figure.
pub const WEB_INSTALL_BYTES: u64 = 18 * GIB;

/// What a local install writes besides the archives: the loose client files, the two index files and
/// `Wildstar.exe`. The audit measured 16.48 GiB written for a full mirror; the archives are the bulk of it.
pub const LOCAL_EXTRA_BYTES: u64 = GIB / 2;

/// The most game data a mirror may claim to hold. The real one is 17.7 GB. A manifest that claims more is
/// wrong or hostile; refusing it keeps the sums below from ever being near a wrap-around.
pub const MAX_PLAUSIBLE_MIRROR_BYTES: u64 = 256 * GIB;

/// Space a local install needs, from the layouts the mirror really has: the size each present archive
/// will have, plus [`LOCAL_EXTRA_BYTES`]. The confirm text and the free-space check both use this figure.
pub fn local_install_bytes(source: &dyn MirrorSource) -> u64 {
    ARCHIVE_MODULES
        .iter()
        .filter_map(|(module, _)| source.layout_total_size(module))
        .fold(LOCAL_EXTRA_BYTES, |sum, size| sum.saturating_add(size))
}

/// The refusal for a manifest whose sizes add up to something no WildStar mirror could hold, or `None`.
pub fn absurd_total_problem(total: u64) -> Option<String> {
    (total > MAX_PLAUSIBLE_MIRROR_BYTES)
        .then(|| texts::absurd_manifest(&format_gb(total), &format_gb(WEB_INSTALL_BYTES)))
}

/// Room the install folder needs: the client itself, plus the download when the cache is on the same
/// drive. Saturating: a hostile manifest cannot wrap the sum around and slip past the check.
pub fn need_here(install_bytes: u64, remaining: u64, same_drive: bool) -> u64 {
    if same_drive {
        install_bytes.saturating_add(remaining)
    } else {
        install_bytes
    }
}

/// The two questions about a folder that depend on the drive it is on. Real code asks the system; tests
/// swap in an answer, because no test can mount a FAT32 drive.
#[derive(Clone, Copy)]
pub struct FolderChecks {
    /// Reasons the install folder cannot be installed into without writing anything (a link in it, a FAT
    /// drive): `install_target_refusal` of the core.
    pub refusal: fn(&Path) -> Option<String>,
    /// `Some("FAT32")` when the drive holding the path cannot store a file of 4 GB or more.
    pub fat_name: fn(&Path) -> Option<&'static str>,
}

impl FolderChecks {
    pub fn real() -> Self {
        FolderChecks {
            refusal: install_target_refusal,
            fat_name: four_gb_limited_file_system,
        }
    }
}

/// Text for a download cache on a drive with the 4 GB file limit. `hint` is what the player can do about
/// it in this front end.
pub fn cache_on_fat_text(cache: &Path, fs_name: &str, hint: &str) -> String {
    texts::cache_on_fat(&cache.display().to_string(), fs_name, hint)
}

/// Everything that can be said about the install folder before anything is asked or written, in the order
/// the player can fix it: the folder is, contains or lies inside the local mirror or the download cache
/// (installing there would overwrite the files the install is built from); a link in the folder or a
/// FAT drive; the download cache on a FAT drive. `mirror_root` and `cache_dir` are `None` when unset.
pub fn install_folder_problem(
    checks: &FolderChecks,
    dir: &Path,
    mirror_root: Option<&Path>,
    cache_dir: Option<&Path>,
    cache_hint: &str,
) -> Option<String> {
    let blank = Path::new("");
    if let Some(text) = install_target_clash(
        dir,
        mirror_root.unwrap_or(blank),
        cache_dir.unwrap_or(blank),
    ) {
        return Some(text);
    }
    if let Some(text) = (checks.refusal)(dir) {
        return Some(text);
    }
    let cache = cache_dir?;
    (checks.fat_name)(cache).map(|fs_name| cache_on_fat_text(cache, fs_name, cache_hint))
}

/// Entries a drive or a file manager puts into a folder by itself. A folder that holds only these still
/// counts as empty, so the root of a freshly formatted drive can be installed into.
fn is_housekeeping(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    matches!(
        name.as_ref(),
        "lost+found"
            | "$RECYCLE.BIN"
            | "System Volume Information"
            | "desktop.ini"
            | "Thumbs.db"
            | ".DS_Store"
            | ".directory"
    ) || name.starts_with(".Trash-")
}

/// Does the folder hold anything besides what the drive itself puts there? A folder that does not exist
/// (it is made by the install) or cannot be read holds nothing as far as this rule goes: the write test
/// reports an unreadable folder in its own words.
pub fn holds_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|e| !is_housekeeping(&e.file_name()))
    })
}

/// What the install folder may not hold or be (audit player-docs-accuracy-4): the launcher's own data
/// folder (or a folder that holds it or lies inside it), and any folder that already holds files, because
/// the game's folders would be written among them and files with the same names overwritten. A folder
/// whose earlier install was never finished (`unfinished`) is installed over on purpose, so it may hold
/// files. `Some(plain-English reason)` or `None`.
pub fn install_folder_content_problem(
    dir: &Path,
    data_root: &Path,
    unfinished: bool,
) -> Option<String> {
    if folders_overlap(dir, data_root) {
        return Some(texts::folder_is_data_folder(
            &dir.display().to_string(),
            &data_root.display().to_string(),
        ));
    }
    (!unfinished && holds_files(dir)).then(|| texts::folder_not_empty(&dir.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_folder_a_new_one_and_a_drive_with_only_its_own_files_hold_nothing() {
        let d = tempfile::tempdir().unwrap();
        assert!(!holds_files(d.path()));
        assert!(!holds_files(&d.path().join("not/yet")));
        std::fs::create_dir(d.path().join("lost+found")).unwrap();
        std::fs::write(d.path().join("desktop.ini"), b"x").unwrap();
        std::fs::create_dir(d.path().join(".Trash-1000")).unwrap();
        assert!(!holds_files(d.path()), "only the drive's own entries");
        std::fs::write(d.path().join("notes.txt"), b"x").unwrap();
        assert!(holds_files(d.path()));
    }

    #[test]
    fn a_folder_with_files_is_refused_unless_its_install_was_never_finished() {
        let d = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("photo.jpg"), b"x").unwrap();
        let text = install_folder_content_problem(d.path(), data.path(), false).unwrap();
        assert!(text.contains("is not empty"), "{text}");
        assert!(text.contains("new folder for WildStar"), "{text}");
        assert_eq!(
            install_folder_content_problem(d.path(), data.path(), true),
            None
        );
    }

    #[test]
    fn the_data_folder_and_anything_around_or_inside_it_is_refused_even_when_unfinished() {
        let outer = tempfile::tempdir().unwrap();
        let data = outer.path().join("data");
        std::fs::create_dir_all(data.join("logs")).unwrap();
        for dir in [data.clone(), data.join("logs"), outer.path().to_path_buf()] {
            let text = install_folder_content_problem(&dir, &data, true).unwrap();
            assert!(text.contains("launcher's own data folder"), "{text}");
        }
        let sibling = outer.path().join("game");
        assert_eq!(install_folder_content_problem(&sibling, &data, false), None);
    }

    #[test]
    fn the_sum_cannot_wrap_around() {
        assert_eq!(need_here(18 * GIB, 5, true), 18 * GIB + 5);
        assert_eq!(need_here(18 * GIB, 5, false), 18 * GIB);
        assert_eq!(need_here(18 * GIB, u64::MAX, true), u64::MAX);
        assert_eq!(need_here(u64::MAX, u64::MAX, true), u64::MAX);
    }

    #[test]
    fn a_manifest_total_nobody_could_hold_is_refused_and_a_real_one_is_not() {
        assert_eq!(absurd_total_problem(17_700_000_000), None);
        assert_eq!(absurd_total_problem(MAX_PLAUSIBLE_MIRROR_BYTES), None);
        let text = absurd_total_problem(MAX_PLAUSIBLE_MIRROR_BYTES + 1).unwrap();
        assert!(
            text.starts_with("The download source says its game data is 274.9 GB"),
            "{text}"
        );
        assert!(absurd_total_problem(u64::MAX).is_some());
    }

    #[test]
    fn the_cache_on_fat_text_names_the_limit_and_the_way_out() {
        let t = cache_on_fat_text(Path::new("/c"), "FAT32", "Use another drive.");
        assert!(t.contains("/c is on a FAT32 drive"), "{t}");
        assert!(t.contains("4 GB"), "{t}");
        assert!(t.ends_with("Use another drive."), "{t}");
    }
}
