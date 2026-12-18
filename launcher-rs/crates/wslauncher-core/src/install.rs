//! The installer: rebuilds a clean WildStar 16042 client from a mirror (SPEC-A 6.2 to 6.8).
//!
//! `install` walks `Patch.index` and `Bootstrap.index`, writes every child `.index` file with its index
//! time, rebuilds the five `.archive` files from their layouts, and writes the files of the three loose
//! modules (`Client64`, `Client`, `Launcher`) with the exact index FILETIME as modification time (the
//! client rejects anything else). Afterwards `verify_install` re-reads what is on disk.
//!
//! Deviations from the C# (SPEC-A F1, F2, F5): a failing `SetMTime` fails the install; a missing DE/FR
//! layout or `Wildstar.exe` does not stop the install but is reported loudly in `InstallResult::warnings`
//! and in the result message (a missing ClientData, ClientDataEN or LauncherData layout is a failure: the
//! game cannot start without those archives); a verification pass runs at the end.
//!
//! A half-finished install must never look finished: before the first write into the game folder the
//! installer drops the marker file [`INSTALL_INCOMPLETE_MARKER`], and removes it only after
//! `verify_install` passes. A cancel, a full disk or a crash leaves the marker behind;
//! [`install_incomplete`] tells whether a folder carries it.

use crate::archive::{self, FileEntry, IndexFile};
use crate::client::{find_client_binary, four_gb_limited_file_system};
use crate::mirror::MirrorSource;
use crate::progress::{CancelToken, Phase, Progress, Report};
use crate::{Error, Result};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Module -> folder of its `.archive` under the game directory (SPEC-A 6.2). All five are always built,
/// whatever the language.
pub const ARCHIVE_MODULES: [(&str, &str); 5] = [
    ("ClientData", "Patch"),
    ("ClientDataEN", "Patch"),
    ("ClientDataDE", "Patch"),
    ("ClientDataFR", "Patch"),
    ("LauncherData", "Bootstrap"),
];
/// Modules whose files are written loose to `<gameDir>/<module>/<path>`.
pub const LOOSE_MODULES: [&str; 3] = ["Client64", "Client", "Launcher"];
/// The two roots: (folder, index file name, progress label).
const ROOTS: [(&str, &str, &str); 2] = [
    ("Patch", "Patch.index", "Compiling client…"),
    ("Bootstrap", "Bootstrap.index", "Compiling launcher data…"),
];
/// Archives without which the game cannot start (the DE and FR ones are optional language packs). A mirror
/// with no layout for one of these is a failed install, not a warning.
pub const REQUIRED_ARCHIVE_MODULES: [&str; 3] = ["ClientData", "ClientDataEN", "LauncherData"];
/// File written into the game folder before the first game file and removed only after the install passed
/// verification. While it exists the folder is a half-finished install.
pub const INSTALL_INCOMPLETE_MARKER: &str = ".wslauncher-install-incomplete";
/// Constant divisor of the compile progress (6 Patch children + 2 Bootstrap children).
const MODULE_COUNT: u32 = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallResult {
    pub ok: bool,
    pub message: String,
    /// Loud, human readable problems that did not stop the install (missing layouts, missing
    /// Wildstar.exe, coarse timestamps). Also appended to `message`.
    pub warnings: Vec<String>,
}

impl InstallResult {
    fn new(ok: bool, message: impl Into<String>, warnings: &[String]) -> Self {
        let mut message: String = message.into();
        for w in warnings {
            message.push_str(" WARNING: ");
            message.push_str(w);
        }
        InstallResult {
            ok,
            message,
            warnings: warnings.to_vec(),
        }
    }
}

/// Does the folder carry the [`INSTALL_INCOMPLETE_MARKER`], i.e. was an install started there and not
/// finished (cancelled, out of disk space, failed verification, crashed)? A folder like that must not be
/// shown as "installed", must not be played, and may be installed over again.
pub fn install_incomplete(game_dir: &Path) -> bool {
    // symlink_metadata: a dangling or odd link of that name still counts as the marker being there.
    std::fs::symlink_metadata(game_dir.join(INSTALL_INCOMPLETE_MARKER)).is_ok()
}

/// The folder as a plain comparable path: made absolute, `.` and `..` folded away, and every part that
/// exists resolved through symlinks (the part that does not exist yet is kept as written). On Windows the
/// case is folded, because those paths are case-insensitive.
fn resolved_for_compare(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut parts: Vec<Component> = Vec::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    let lexical: PathBuf = parts.iter().collect();
    // Resolve the longest existing ancestor, then put the not-yet-existing tail back.
    let mut existing = lexical.as_path();
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    let resolved = loop {
        if let Ok(c) = existing.canonicalize() {
            break c;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name);
                existing = parent;
            }
            _ => break existing.to_path_buf(),
        }
    };
    let mut out = resolved;
    for name in tail.into_iter().rev() {
        out.push(name);
    }
    if cfg!(windows) {
        PathBuf::from(out.to_string_lossy().to_lowercase())
    } else {
        out
    }
}

/// Are the two folders the same folder, or is one inside the other? Symlinks and `..` are looked through;
/// folders that do not exist yet are compared by the path they would have. A blank path overlaps nothing.
pub fn folders_overlap(a: &Path, b: &Path) -> bool {
    if a.as_os_str().is_empty() || b.as_os_str().is_empty() {
        return false;
    }
    let (a, b) = (resolved_for_compare(a), resolved_for_compare(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Refuse an install folder that is, contains or lies inside the local mirror folder or the web cache
/// folder: installing there writes game files over the mirror's own files (its `Wildstar.exe` would be
/// emptied). Returns the plain-English reason, or `None` when the folder is fine. A blank mirror or cache
/// path (not set) is skipped.
pub fn install_target_clash(
    install_dir: &Path,
    mirror_dir: &Path,
    cache_dir: &Path,
) -> Option<String> {
    for (what, other) in [
        ("the local mirror folder", mirror_dir),
        ("the download cache folder", cache_dir),
    ] {
        if folders_overlap(install_dir, other) {
            return Some(format!(
                "The install folder {} is, contains or is inside {what} ({}). Pick a different folder so the files the install is built from are not overwritten.",
                install_dir.display(),
                other.display()
            ));
        }
    }
    None
}

/// The names directly inside the game folder that the installer writes through. If one of them is already
/// a symlink (or a Windows junction), the files go to wherever it points, outside the folder the player
/// chose, and their times are changed there too.
const NAMES_THAT_MUST_NOT_BE_LINKS: [&str; 7] = [
    "Patch",
    "Bootstrap",
    "Client64",
    "Client",
    "Launcher",
    "Wildstar.exe",
    INSTALL_INCOMPLETE_MARKER,
];

/// Most entries (files and folders) the link walk of [`install_target_refusal`] looks at (a walk checks it
/// after each folder, so it may go past it by the size of one folder). A client has about
/// a hundred files; a folder with far more than this under the game's own names is not a fresh install.
const LINK_WALK_LIMIT: usize = 100_000;

/// Is this entry a link that leads somewhere else? `metadata` must come from `symlink_metadata` or from a
/// directory entry (neither follows links).
///
/// On Windows this relies on `std::fs::FileType::is_symlink`, which std documents only as "a symbolic link".
/// What it covers for junctions (mount points) could not be confirmed from the std documentation or source
/// on the machine this was written on, so a folder that carries the reparse-point attribute is counted as a
/// link as well. Files with that attribute (for example cloud placeholders) are not. A folder that is only
/// a cloud-sync placeholder may carry the attribute too and would then be refused as "a link": the refusal
/// fails safe (nothing is written) and names the folder. Not run on Windows.
fn is_link(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || is_reparse_folder(metadata)
}

/// Windows: a folder that carries the reparse-point attribute (a junction, or any other folder that leads
/// somewhere else).
#[cfg(windows)]
fn is_reparse_folder(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let attributes = metadata.file_attributes();
    attributes & FILE_ATTRIBUTE_DIRECTORY != 0 && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_folder(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// A path made safe to put in a message: shown in quotes with control characters and terminal escapes
/// written out (`\u{1b}`) instead of reaching the screen, and cut at 120 characters (`...` after the closing
/// quote when it was cut). Like `{:?}`, except that a backslash is not doubled on Windows, where it is the
/// folder separator and `C:\Games\WildStar` should read as the player knows it.
fn shown_path(path: &Path) -> String {
    const MAX: usize = 120;
    let mut text = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '\\' if cfg!(windows) => text.push(c),
            '\'' => text.push(c),
            c => text.extend(c.escape_debug()),
        }
    }
    text.push('"');
    if text.chars().count() <= MAX {
        return text;
    }
    let mut cut: String = text.chars().take(MAX).collect();
    cut.push_str("\"...");
    cut
}

/// What a walk below one of the game's folders found.
#[derive(Debug, PartialEq, Eq)]
enum LinkWalk {
    /// No link, and every entry could be looked at.
    Clean { entries: usize },
    /// The first link found (names are looked at in sorted order, so the answer does not change between runs).
    Link(PathBuf),
    /// A folder or entry that could not be looked at: a link could be hiding in it.
    Unreadable(PathBuf, String),
    /// More than [`LINK_WALK_LIMIT`] entries.
    TooMany,
}

/// Looks at everything below `top` without following links: a link is reported where it is found and never
/// entered. Each entry is looked at once (one read of its folder and no extra call per entry on most
/// systems), so the work is the number of entries. No recursion, so a deep tree cannot overflow the stack.
fn walk_for_links(top: &Path, limit: usize) -> LinkWalk {
    let mut folders = vec![top.to_path_buf()];
    let mut entries = 0usize;
    while let Some(folder) = folders.pop() {
        let unreadable = |path: &Path, e: std::io::Error| {
            LinkWalk::Unreadable(path.to_path_buf(), e.to_string())
        };
        let listing = match std::fs::read_dir(&folder) {
            Ok(l) => l,
            Err(e) => return unreadable(&folder, e),
        };
        let mut found = Vec::new();
        for entry in listing {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => return unreadable(&folder, e),
            };
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(e) => return unreadable(&entry.path(), e),
            };
            found.push((entry.file_name(), entry.path(), metadata));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        entries += found.len();
        if entries > limit {
            return LinkWalk::TooMany;
        }
        if let Some((_, path, _)) = found.iter().find(|(_, _, m)| is_link(m)) {
            return LinkWalk::Link(path.clone());
        }
        // The folders of this level, the first name last, so the first name is looked into first.
        folders.extend(
            found
                .iter()
                .rev()
                .filter(|(_, _, m)| m.is_dir())
                .map(|(_, path, _)| path.clone()),
        );
    }
    LinkWalk::Clean { entries }
}

/// Name of the file [`probe_install_folder`] writes and deletes again.
const WRITE_PROBE_NAME: &str = ".wslauncher-write-test";

/// Reasons the folder cannot be installed into, found without writing anything: `Some(plain-English
/// reason)`, or `None` when the folder is fine.
///
/// * One of `Patch`, `Bootstrap`, `Client64`, `Client`, `Launcher`, `Wildstar.exe` (or the unfinished-install
///   marker) already exists as a symlink, or a link (a symlink; on Windows also a junction) exists anywhere
///   below one of those folders: writing would follow it out of the folder. The names are checked with
///   `symlink_metadata`, so a link is seen even when it points nowhere, and everything below them is walked
///   without following links (a client has about a hundred files, so the walk is cheap).
/// * The folder is on a FAT or FAT32 drive: no file of 4 GB or more fits there, and `ClientData.archive`
///   is about 13 GB. (exFAT has no such limit and is not refused here.)
///
/// [`install`] runs this before it touches anything, as the last guard; the controller and the CLI can run it
/// when the player picks the folder and again before the confirm.
pub fn install_target_refusal(game_dir: &Path) -> Option<String> {
    refusal_with_walk_limit(game_dir, LINK_WALK_LIMIT)
}

/// [`install_target_refusal`] with the size limit of the link walk given, so a test can reach the "too many
/// entries" refusal with a handful of files.
fn refusal_with_walk_limit(game_dir: &Path, link_walk_limit: usize) -> Option<String> {
    for name in NAMES_THAT_MUST_NOT_BE_LINKS {
        let p = game_dir.join(name);
        let Ok(metadata) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if is_link(&metadata) {
            return Some(link_refusal(&p));
        }
        if metadata.is_dir() {
            if let Some(refusal) =
                refusal_for_walk(&p, walk_for_links(&p, link_walk_limit), link_walk_limit)
            {
                return Some(refusal);
            }
        }
    }
    if let Some(fs_name) = four_gb_limited_file_system(game_dir) {
        return Some(format!(
            "The install folder {} is on a {fs_name} drive. {fs_name} cannot hold a file of 4 GB or more, and the game's data file (ClientData.archive) is about 13 GB. Pick a folder on a drive with a different format, such as NTFS.",
            game_dir.display()
        ));
    }
    None
}

/// The refusal for what a walk below the game folder `top` found, or `None` for a clean walk.
fn refusal_for_walk(top: &Path, walk: LinkWalk, limit: usize) -> Option<String> {
    match walk {
        LinkWalk::Clean { .. } => None,
        LinkWalk::Link(link) => Some(link_refusal(&link)),
        LinkWalk::Unreadable(what, e) => Some(format!(
            "Could not look inside {} to check it for links ({e}). Pick a different install folder.",
            shown_path(&what)
        )),
        LinkWalk::TooMany => Some(format!(
            "{} holds more than {limit} files and folders, which is too many to check for links, and a new install does not need any of them. Pick an empty install folder.",
            shown_path(top)
        )),
    }
}

/// The refusal for a link found at `link`.
fn link_refusal(link: &Path) -> String {
    format!(
        "{} is a link (a shortcut) to somewhere else. Installing through it would write game files outside the folder you chose. Remove the link, or pick a different install folder.",
        shown_path(link)
    )
}

/// Find out before the download whether the folder can be installed into: the checks of
/// [`install_target_refusal`], then create the game folder and its sub-folders (`Patch`, `Bootstrap`,
/// `Client64`, `Client`, `Launcher`), write a small probe file there, set its modification time (the
/// installer must do that for every game file; some drives refuse it for a user who does not own them)
/// and delete it. Whatever the probe created itself (folders, the file) is removed again, so a player who
/// then cancels is left with nothing new. The error is plain English and says what to do.
///
/// The probe does not change permission bits: the installer no longer needs to (it creates files with
/// `File::create`, and a refused mode change on a drive that cannot store modes is ignored).
pub fn probe_install_folder(game_dir: &Path) -> Result<()> {
    if let Some(reason) = install_target_refusal(game_dir) {
        return Err(Error::msg(reason));
    }
    let unwritable = |what: &Path, e: &dyn std::fmt::Display| {
        Error::msg(format!(
            "Could not write to {}: {e}. Pick a folder you can write to.",
            what.display()
        ))
    };

    // The part of the path that does not exist yet, deepest first: removed again at the end.
    let mut created: Vec<PathBuf> = Vec::new();
    let mut up = game_dir.to_path_buf();
    while std::fs::symlink_metadata(&up).is_err() {
        created.push(up.clone());
        match up.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => up = parent.to_path_buf(),
            _ => break,
        }
    }

    let outcome = (|| -> Result<()> {
        std::fs::create_dir_all(game_dir).map_err(|e| unwritable(game_dir, &e))?;
        for d in ["Patch", "Bootstrap", "Client64", "Client", "Launcher"] {
            let p = game_dir.join(d);
            if std::fs::symlink_metadata(&p).is_ok() {
                if !p.is_dir() {
                    return Err(Error::msg(format!(
                        "{} is a file, but the install needs a folder with that name. Move it away or pick a different install folder.",
                        p.display()
                    )));
                }
                continue;
            }
            std::fs::create_dir(&p).map_err(|e| unwritable(&p, &e))?;
            created.insert(0, p);
        }
        let probe = game_dir.join(WRITE_PROBE_NAME);
        let written = std::fs::write(&probe, b"WS Launcher write test\n");
        let timed = written
            .map_err(|e| unwritable(game_dir, &e))
            .and_then(|()| {
                // 2000-01-01 00:00:00 UTC: any fixed time will do.
                set_unix_mtime(&probe, 946_684_800, 0).map_err(|e| {
                    Error::msg(format!(
                        "The files in {} cannot be given their original modification times ({e}), and the game does not start without them. Pick a folder on a drive you own, such as an NTFS or ext4 drive.",
                        game_dir.display()
                    ))
                })
            });
        let removed = std::fs::remove_file(&probe);
        timed?;
        removed.map_err(|e| unwritable(game_dir, &e))
    })();

    // Take away what the probe made, newest first; a folder that is not empty stays.
    for p in &created {
        let _ = std::fs::remove_dir(p);
    }
    outcome
}

/// Run the install (SPEC-A 6.3). `Err` is an unexpected failure (disk, corrupt mirror, timestamp that
/// could not be set); a cancel is `Ok` with `ok == false` and the message `"Install canceled."`.
pub fn install(
    mirror: &dyn MirrorSource,
    game_dir: &str,
    host: &str,
    _language: &str, // unused, as in the C#: all five archives are always built
    report: Report,
    cancel: &CancelToken,
) -> Result<InstallResult> {
    if game_dir.trim().is_empty() {
        return Ok(InstallResult::new(
            false,
            "No install directory was chosen.",
            &[],
        ));
    }
    let mut warnings: Vec<String> = Vec::new();
    match run(
        mirror,
        Path::new(game_dir),
        host,
        report,
        cancel,
        &mut warnings,
    ) {
        Err(Error::Cancelled) => Ok(InstallResult::new(false, "Install canceled.", &warnings)),
        other => other,
    }
}

fn run(
    mirror: &dyn MirrorSource,
    game: &Path,
    host: &str,
    report: Report,
    cancel: &CancelToken,
    warnings: &mut Vec<String>,
) -> Result<InstallResult> {
    // Before anything is downloaded: refuse a folder the install would write out of or could not hold
    // the archives, and find out now (not after a 17 GB download) that the folder is writable.
    if let Some(reason) = install_target_refusal(game) {
        return Ok(InstallResult::new(false, reason, warnings));
    }
    probe_install_folder(game)?;
    std::fs::create_dir_all(game)
        .map_err(|e| Error::msg(format!("Could not create {}: {e}", game.display())))?;
    report(Progress::new(
        Phase::Prepare,
        0.0,
        "Reading mirror manifest…",
    ));
    mirror.prepare(report, cancel)?;
    cancel.check()?;

    // From here on the folder is a half-finished install until verification passes. Written before any
    // game file (and after the download, so a cancel while downloading leaves an old install unmarked).
    let marker = game.join(INSTALL_INCOMPLETE_MARKER);
    std::fs::write(
        &marker,
        "This install was started but did not finish. Run Install again to finish it.\n",
    )
    .map_err(|e| {
        Error::msg(format!(
            "Could not write to {}: {e}. Pick a folder you can write to.",
            game.display()
        ))
    })?;

    for d in ["Patch", "Bootstrap", "Client64", "Client", "Launcher"] {
        let p = game.join(d);
        std::fs::create_dir_all(&p)
            .map_err(|e| Error::msg(format!("Could not create {}: {e}", p.display())))?;
    }

    // Roots. No mtime is set on these: they carry the install-time mtime.
    for (folder, name, _) in ROOTS {
        mirror.write_named_index(name, &game.join(folder).join(name))?;
    }
    if !mirror.write_launcher_exe(&game.join("Wildstar.exe"))? {
        warnings.push(
            "Wildstar.exe is not in the mirror, so Wildstar.exe was NOT installed (the game folder has no launcher exe)."
                .to_string(),
        );
    }

    let mut done: u32 = 0;
    let mut skipped_archives: Vec<String> = Vec::new();
    let mut archive_sizes: HashMap<String, u64> = HashMap::new();
    for (folder, name, label) in ROOTS {
        process_manifest(
            mirror,
            &game.join(folder).join(name),
            game,
            folder,
            cancel,
            warnings,
            &mut skipped_archives,
            &mut archive_sizes,
            &mut || {
                done += 1;
                report(Progress::new(
                    Phase::Compile,
                    100.0 * done as f64 / MODULE_COUNT as f64,
                    label,
                ));
            },
        )?;
    }

    // A mirror with no layout for a required archive cannot give a game that starts.
    let missing_required: Vec<&str> = REQUIRED_ARCHIVE_MODULES
        .iter()
        .copied()
        .filter(|m| skipped_archives.iter().any(|s| s == m))
        .collect();
    if !missing_required.is_empty() {
        let list: Vec<String> = missing_required
            .iter()
            .map(|m| format!("layouts/{m}.layout"))
            .collect();
        let msg = format!(
            "The mirror is missing {}, so the game archive(s) could not be built and the game cannot start. Use a complete mirror.",
            list.join(" and ")
        );
        return Ok(InstallResult::new(false, msg, warnings));
    }
    report(Progress::new(Phase::Done, 100.0, "Install complete."));

    if find_client_binary(game).is_none() {
        return Ok(InstallResult::new(
            false,
            "Compile finished but WildStar64.exe was not found.",
            warnings,
        ));
    }

    let v = verify_install_with_sizes(game, &skipped_archives, &archive_sizes);
    warnings.extend(v.notes);
    if !v.problems.is_empty() {
        let msg = format!(
            "The install finished but failed verification: {}",
            v.problems.join("; ")
        );
        return Ok(InstallResult::new(false, msg, warnings));
    }
    // Verified: only now is the folder a finished install.
    if let Err(e) = std::fs::remove_file(&marker) {
        if e.kind() != std::io::ErrorKind::NotFound {
            let msg = format!(
                "The install finished, but {} could not be removed ({e}), so the folder still counts as unfinished.",
                marker.display()
            );
            return Ok(InstallResult::new(false, msg, warnings));
        }
    }
    Ok(InstallResult::new(
        true,
        format!("Compiled a clean WildStar 16042 install. Press Play to launch against {host}."),
        warnings,
    ))
}

#[allow(clippy::too_many_arguments)]
fn process_manifest(
    mirror: &dyn MirrorSource,
    manifest_path: &Path,
    game: &Path,
    folder: &str,
    cancel: &CancelToken,
    warnings: &mut Vec<String>,
    skipped_archives: &mut Vec<String>,
    archive_sizes: &mut HashMap<String, u64>,
    on_module: &mut dyn FnMut(),
) -> Result<()> {
    let manifest = IndexFile::read(manifest_path)?;
    for child in manifest.files() {
        cancel.check()?;
        let name = child.path.as_str();
        let idx_out = game.join(folder).join(name);
        mirror.write_block_to_file(&child.hash_hex(), &idx_out)?;
        set_mtime(&idx_out, child)?;

        let module = name.strip_suffix(".index").unwrap_or(name);
        if let Some(&(_, archive_folder)) = ARCHIVE_MODULES.iter().find(|(m, _)| *m == module) {
            if mirror.has_layout(module) {
                // No mtime: archives carry the install-time mtime.
                let out = game.join(archive_folder).join(format!("{module}.archive"));
                mirror.assemble_archive(module, &out, cancel)?;
                if let Some(total) = expected_archive_size(mirror, module, &out) {
                    archive_sizes.insert(module.to_string(), total);
                }
            } else {
                skipped_archives.push(module.to_string());
                // A required archive's absence fails the install with its own message; only the
                // optional ones are a warning.
                if !REQUIRED_ARCHIVE_MODULES.contains(&module) {
                    warnings.push(format!(
                        "layouts/{module}.layout is not in the mirror, so {archive_folder}/{module}.archive was NOT built."
                    ));
                }
            }
        } else if LOOSE_MODULES.contains(&module) {
            write_loose_module(mirror, &idx_out, &game.join(module), cancel)?;
        }
        on_module();
    }
    Ok(())
}

/// How long the finished archive of `module` must be at the end of the install. The layout's own
/// `total_size` when the source can tell. A source that cannot (one that wraps another source and does
/// not forward `layout_total_size`) falls back to the length of the archive right after it was built: a
/// build that returned `Ok` wrote exactly `total_size` bytes, so the final check still catches an archive
/// that shrinks or is cut off afterwards instead of silently skipping the length check.
fn expected_archive_size(mirror: &dyn MirrorSource, module: &str, built: &Path) -> Option<u64> {
    mirror
        .layout_total_size(module)
        .or_else(|| std::fs::metadata(built).ok().map(|m| m.len()))
}

/// Write every file listed by the module's index below `dest`, in parallel, each with its exact index time.
fn write_loose_module(
    mirror: &dyn MirrorSource,
    index_path: &Path,
    dest: &Path,
    cancel: &CancelToken,
) -> Result<()> {
    let idx = IndexFile::read(index_path)?;
    idx.files().par_iter().try_for_each(|f| -> Result<()> {
        cancel.check()?;
        let p = dest.join(&f.path);
        mirror.write_block_to_file(&f.hash_hex(), &p)?;
        set_mtime(&p, f)
    })
}

/// Set the file's modification time to the exact FILETIME of its index entry (100 ns precision). Unlike the
/// C#, a failure is an error (SPEC-A F2).
fn set_mtime(path: &Path, entry: &FileEntry) -> Result<()> {
    let (secs, nanos) = archive::filetime_to_unix(entry.filetime)?;
    set_unix_mtime(path, secs, nanos).map_err(|e| {
        Error::msg(format!(
            "Could not set the modification time of {}: {e}",
            path.display()
        ))
    })
}

/// Set a file's modification time to `secs` + `nanos` since the Unix epoch (access time untouched).
fn set_unix_mtime(path: &Path, secs: i64, nanos: u32) -> std::io::Result<()> {
    let t = if secs >= 0 {
        UNIX_EPOCH + Duration::new(secs as u64, nanos)
    } else {
        // negative seconds with a positive nanosecond part: (secs + nanos/1e9) = -(|secs| - nanos/1e9)
        UNIX_EPOCH - Duration::new(secs.unsigned_abs(), 0) + Duration::new(0, nanos)
    };
    std::fs::set_times(path, std::fs::FileTimes::new().set_modified(t))
}

/// `(secs, nanos)` since the Unix epoch, nanos always in `0..1e9` (floor semantics, like `filetime_to_unix`).
fn unix_parts(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            if d.subsec_nanos() == 0 {
                (-(d.as_secs() as i64), 0)
            } else {
                (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos())
            }
        }
    }
}

fn mtime_of(meta: &std::fs::Metadata) -> (i64, u32) {
    meta.modified().map(unix_parts).unwrap_or((i64::MIN, 0))
}

/// Outcome of [`verify_install`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verification {
    /// Reasons the install is not usable. Empty means verified.
    pub problems: Vec<String>,
    /// Things that are not failures but must be seen (e.g. a file system with coarse timestamps).
    pub notes: Vec<String>,
    /// How many files were compared with their index entry.
    pub files_checked: usize,
}

impl Verification {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Re-read an installed game folder and check it against its own `Patch.index` / `Bootstrap.index`
/// (SPEC-A 12): the client binary exists; every child `.index` and every loose file exists with the size of
/// its index entry and the modification time of its index entry; all five archives exist and are not empty
/// (except modules named in `skipped_archives`, whose layout was missing and already warned about).
///
/// Time comparison: exact to the nanosecond. If only the sub-second part differs (a file system with
/// coarse timestamps) it is reported once as a note; a difference of one second or more is a problem.
pub fn verify_install(game_dir: &Path, skipped_archives: &[String]) -> Verification {
    verify_install_with_sizes(game_dir, skipped_archives, &HashMap::new())
}

/// [`verify_install`], and in addition every archive whose module is in `archive_sizes` must be exactly that
/// many bytes (the `total_size` of its layout, see `MirrorSource::layout_total_size`). A half-written
/// archive is never empty, so the plain "not empty" check alone lets it pass.
pub fn verify_install_with_sizes(
    game_dir: &Path,
    skipped_archives: &[String],
    archive_sizes: &HashMap<String, u64>,
) -> Verification {
    let mut v = Verification::default();
    let mut coarse: usize = 0;
    if find_client_binary(game_dir).is_none() {
        v.problems.push("WildStar64.exe was not found".to_string());
    }
    for (folder, name, _) in ROOTS {
        let root_path = game_dir.join(folder).join(name);
        let root = match IndexFile::read(&root_path) {
            Ok(r) => r,
            Err(e) => {
                v.problems
                    .push(format!("{folder}/{name} cannot be read: {e}"));
                continue;
            }
        };
        for child in root.files() {
            let child_path = game_dir.join(folder).join(&child.path);
            check_file(
                &child_path,
                &format!("{folder}/{}", child.path),
                child,
                &mut v,
                &mut coarse,
            );
            let module = child.path.strip_suffix(".index").unwrap_or(&child.path);
            if LOOSE_MODULES.contains(&module) {
                match IndexFile::read(&child_path) {
                    Ok(idx) => {
                        for f in idx.files() {
                            check_file(
                                &game_dir.join(module).join(&f.path),
                                &format!("{module}/{}", f.path),
                                f,
                                &mut v,
                                &mut coarse,
                            );
                        }
                    }
                    Err(e) => v
                        .problems
                        .push(format!("{folder}/{} cannot be read: {e}", child.path)),
                }
            }
        }
    }
    for (module, folder) in ARCHIVE_MODULES {
        if skipped_archives.iter().any(|s| s == module) {
            continue;
        }
        let p: PathBuf = game_dir.join(folder).join(format!("{module}.archive"));
        match std::fs::metadata(&p) {
            Ok(m) if m.is_file() && m.len() > 0 => {
                if let Some(&want) = archive_sizes.get(module) {
                    if m.len() != want {
                        v.problems.push(format!(
                            "{folder}/{module}.archive is {} bytes but its layout says {want}",
                            m.len()
                        ));
                    }
                }
            }
            Ok(_) => v
                .problems
                .push(format!("{folder}/{module}.archive is empty or not a file")),
            Err(_) => v
                .problems
                .push(format!("{folder}/{module}.archive is missing")),
        }
    }
    if coarse > 0 {
        v.notes.push(format!(
            "{coarse} file(s) have a modification time that matches their index entry only to the second; \
             this file system stores coarser timestamps than the index."
        ));
    }
    v
}

fn check_file(
    path: &Path,
    label: &str,
    entry: &FileEntry,
    v: &mut Verification,
    coarse: &mut usize,
) {
    v.files_checked += 1;
    let meta = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            v.problems.push(format!("{label} is not a file"));
            return;
        }
        Err(_) => {
            v.problems.push(format!("{label} is missing"));
            return;
        }
    };
    if meta.len() != entry.stored_size() {
        v.problems.push(format!(
            "{label} is {} bytes but the index says {}",
            meta.len(),
            entry.stored_size()
        ));
    }
    let want = entry.unix_time();
    let have = mtime_of(&meta);
    if have == want {
        return;
    }
    if have.0 == want.0 {
        *coarse += 1;
    } else {
        v.problems.push(format!(
            "{label} has modification time {}.{:09} but the index says {}.{:09}",
            have.0, have.1, want.0, want.1
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::testutil::IndexBuilder;
    use crate::mirror::local::testutil::*;
    use crate::mirror::local::LocalMirrorSource;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct Run {
        result: Result<InstallResult>,
        events: Vec<Progress>,
    }

    fn run_install(mirror: &dyn MirrorSource, game: &Path, cancel: &CancelToken) -> Run {
        let events = Mutex::new(Vec::new());
        let report = |p: Progress| events.lock().unwrap().push(p);
        let result = install(
            mirror,
            game.to_str().unwrap(),
            "play.example.test",
            "en",
            &report,
            cancel,
        );
        Run {
            result,
            events: events.into_inner().unwrap(),
        }
    }

    fn setup(
        opts: &MirrorOptions,
    ) -> (
        tempfile::TempDir,
        SyntheticMirror,
        LocalMirrorSource,
        PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mroot = dir.path().join("mirror");
        std::fs::create_dir_all(&mroot).unwrap();
        let m = build_mirror(&mroot, opts).unwrap();
        let src = LocalMirrorSource::open(&mroot).unwrap();
        let game = dir.path().join("game");
        (dir, m, src, game)
    }

    fn mtime(p: &Path) -> (i64, u32) {
        mtime_of(&std::fs::metadata(p).unwrap())
    }

    fn now_secs() -> i64 {
        unix_parts(SystemTime::now()).0
    }

    #[test]
    fn mtime_helpers_roundtrip_including_before_1970() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"x").unwrap();
        for (s, n) in [
            (1_537_226_686i64, 151_999_900u32),
            (0, 100),
            (1, 0),
            (-1, 999_999_900),
            (-86_400, 0),
            (-5, 500_000_000),
        ] {
            set_unix_mtime(&p, s, n).unwrap();
            assert_eq!(mtime(&p), (s, n), "{s}.{n}");
        }
    }

    #[test]
    fn full_install_is_exact() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let run = run_install(&src, &game, &CancelToken::new());
        let r = run.result.unwrap();
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "Compiled a clean WildStar 16042 install. Press Play to launch against play.example.test.");
        assert!(r.warnings.is_empty());
        for f in m.all_expected() {
            let p = game.join(&f.rel_path);
            assert_eq!(std::fs::read(&p).unwrap(), f.bytes, "{}", f.rel_path);
            if let Some((s, n)) = f.unix_time() {
                assert_eq!(mtime(&p), (s, n), "mtime of {}", f.rel_path);
            }
        }
        assert_eq!(
            std::fs::read(game.join("Patch/Patch.index")).unwrap(),
            m.patch_index
        );
        assert_eq!(
            std::fs::read(game.join("Bootstrap/Bootstrap.index")).unwrap(),
            m.bootstrap_index
        );
        assert_eq!(
            std::fs::read(game.join("Wildstar.exe")).unwrap(),
            m.wildstar_exe.unwrap()
        );
        // all five folders exist; 8 + 8 + 5 + 2 + exe... count regular files
        let mut count = 0;
        fn walk(p: &Path, c: &mut usize) {
            for e in std::fs::read_dir(p).unwrap() {
                let e = e.unwrap();
                if e.path().is_dir() {
                    walk(&e.path(), c)
                } else {
                    *c += 1
                }
            }
        }
        walk(&game, &mut count);
        // 8 child indexes + 8 loose + 5 archives + Patch.index + Bootstrap.index + Wildstar.exe
        assert_eq!(count, 8 + 8 + 5 + 3);
    }

    #[test]
    fn install_time_files_do_not_get_index_times() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let before = (now_secs() - 5, 0);
        run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        for a in &m.archives {
            assert!(mtime(&game.join(&a.rel_path)) >= before, "{}", a.rel_path);
        }
        assert!(mtime(&game.join("Patch/Patch.index")) >= before);
        assert!(mtime(&game.join("Bootstrap/Bootstrap.index")) >= before);
    }

    #[test]
    fn progress_sequence_is_exact() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        let run = run_install(&src, &game, &CancelToken::new());
        assert!(run.result.unwrap().ok);
        let got: Vec<(Phase, f64, &str)> = run
            .events
            .iter()
            .map(|p| (p.phase, p.percent, p.label.as_str()))
            .collect();
        let mut want = vec![(Phase::Prepare, 0.0, "Reading mirror manifest…")];
        for k in 1..=6 {
            want.push((Phase::Compile, 100.0 * k as f64 / 8.0, "Compiling client…"));
        }
        for k in 7..=8 {
            want.push((
                Phase::Compile,
                100.0 * k as f64 / 8.0,
                "Compiling launcher data…",
            ));
        }
        want.push((Phase::Done, 100.0, "Install complete."));
        assert_eq!(got, want);
        assert_eq!(run.events[6].percent, 75.0);
    }

    #[test]
    fn missing_de_fr_layouts_warn_loudly_but_install() {
        let (_d, m, src, game) = setup(&MirrorOptions {
            de_fr_layouts: false,
            ..Default::default()
        });
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.warnings.len(), 2, "{:?}", r.warnings);
        assert!(r.warnings[0].contains("ClientDataDE") && r.warnings[1].contains("ClientDataFR"));
        assert!(
            r.message.contains("WARNING:")
                && r.message.contains("ClientDataDE.archive was NOT built")
        );
        assert!(!game.join("Patch/ClientDataDE.archive").exists());
        assert!(
            game.join("Patch/ClientDataDE.index").exists(),
            "the child index is still written"
        );
        assert_eq!(m.archives.len(), 3);
        for a in &m.archives {
            assert!(game.join(&a.rel_path).is_file());
        }
    }

    #[test]
    fn missing_wildstar_exe_warns() {
        let (_d, _m, src, game) = setup(&MirrorOptions {
            wildstar_exe: false,
            ..Default::default()
        });
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok);
        assert_eq!(r.warnings.len(), 1);
        assert!(r.warnings[0].contains("Wildstar.exe") && r.message.contains("WARNING:"));
        assert!(!game.join("Wildstar.exe").exists());
    }

    #[test]
    fn missing_client_binary_message() {
        let (_d, _m, src, game) = setup(&MirrorOptions {
            client_binaries: false,
            ..Default::default()
        });
        let run = run_install(&src, &game, &CancelToken::new());
        let r = run.result.unwrap();
        assert!(!r.ok);
        assert_eq!(
            r.message,
            "Compile finished but WildStar64.exe was not found."
        );
        // the done event was still sent first, as in the C#
        assert_eq!(run.events.last().unwrap().phase, Phase::Done);
    }

    #[test]
    fn blank_game_dir() {
        let (_d, _m, src, _game) = setup(&MirrorOptions::default());
        let report = |_p: Progress| {};
        for g in ["", "   "] {
            let r = install(&src, g, "h", "en", &report, &CancelToken::new()).unwrap();
            assert!(!r.ok);
            assert_eq!(r.message, "No install directory was chosen.");
        }
    }

    #[test]
    fn cancel_before_start_and_midway() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        let tok = CancelToken::new();
        tok.cancel();
        let r = run_install(&src, &game, &tok).result.unwrap();
        assert!(!r.ok);
        assert_eq!(r.message, "Install canceled.");

        // cancel from inside the progress callback after the 3rd compile step
        let game2 = game.parent().unwrap().join("game2");
        let tok = CancelToken::new();
        let seen = Mutex::new(0u32);
        let report = |p: Progress| {
            if p.phase == Phase::Compile {
                let mut s = seen.lock().unwrap();
                *s += 1;
                if *s == 3 {
                    tok.cancel();
                }
            }
        };
        let r = install(&src, game2.to_str().unwrap(), "h", "en", &report, &tok).unwrap();
        assert!(!r.ok);
        assert_eq!(r.message, "Install canceled.");
        assert_eq!(
            *seen.lock().unwrap(),
            3,
            "no module was processed after the cancel"
        );
    }

    // ---- failure injection ----

    /// Delegates to a real source but can drop or damage individual blocks.
    struct Faulty<'a> {
        inner: &'a LocalMirrorSource,
        /// do not write the block with this hash (leaves the file missing)
        skip: Option<String>,
        /// write only the first byte of the block with this hash
        truncate: Option<String>,
        /// cut the rebuilt archive of this module to half its length (a disk that filled up, a bad copy)
        truncate_archive: Option<&'static str>,
    }
    impl MirrorSource for Faulty<'_> {
        fn prepare(&self, r: Report, c: &CancelToken) -> Result<()> {
            self.inner.prepare(r, c)
        }
        fn write_block_to_file(&self, h: &str, p: &Path) -> Result<()> {
            if self.skip.as_deref() == Some(h) {
                return Ok(());
            }
            self.inner.write_block_to_file(h, p)?;
            if self.truncate.as_deref() == Some(h) {
                let b = std::fs::read(p)?;
                std::fs::write(p, &b[..1])?;
            }
            Ok(())
        }
        fn write_named_index(&self, n: &str, o: &Path) -> Result<()> {
            self.inner.write_named_index(n, o)
        }
        fn write_launcher_exe(&self, o: &Path) -> Result<bool> {
            self.inner.write_launcher_exe(o)
        }
        fn has_layout(&self, m: &str) -> bool {
            self.inner.has_layout(m)
        }
        fn assemble_archive(&self, m: &str, o: &Path, c: &CancelToken) -> Result<()> {
            self.inner.assemble_archive(m, o, c)?;
            if self.truncate_archive == Some(m) {
                let len = std::fs::metadata(o)?.len();
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(o)?
                    .set_len(len / 2)?;
            }
            Ok(())
        }
        fn layout_total_size(&self, m: &str) -> Option<u64> {
            self.inner.layout_total_size(m)
        }
    }

    fn hash_of(m: &SyntheticMirror, rel: &str) -> String {
        let f = m.loose.iter().find(|f| f.rel_path == rel).unwrap();
        archive::hex(&sha1_of(&f.bytes))
    }

    #[test]
    fn failing_set_mtime_fails_the_install() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        // the block is never written, so the timestamp cannot be set
        let f = Faulty {
            inner: &src,
            skip: Some(hash_of(&m, "Client64/Support/engine64.dll")),
            truncate: None,
            truncate_archive: None,
        };
        let e = run_install(&f, &game, &CancelToken::new())
            .result
            .unwrap_err();
        assert!(e.to_string().contains("modification time"), "{e}");
    }

    #[test]
    fn verification_catches_a_wrong_size() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let f = Faulty {
            inner: &src,
            skip: None,
            truncate: Some(hash_of(&m, "Launcher/locales/en-US.pak")),
            truncate_archive: None,
        };
        let r = run_install(&f, &game, &CancelToken::new()).result.unwrap();
        assert!(!r.ok);
        assert!(r.message.contains("failed verification"), "{}", r.message);
        assert!(
            r.message
                .contains("Launcher/locales/en-US.pak is 1 bytes but the index says 333"),
            "{}",
            r.message
        );
        assert!(
            install_incomplete(&game),
            "a failed verification leaves the folder marked unfinished"
        );
    }

    // ---- the unfinished-install marker (audit install-1, failure-paths-1, failure-paths-13) ----

    #[test]
    fn finished_install_has_no_marker() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        assert!(!install_incomplete(&game));
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        assert!(!install_incomplete(&game));
        assert!(!game.join(INSTALL_INCOMPLETE_MARKER).exists());
    }

    #[test]
    fn cancel_mid_compile_leaves_the_marker_next_to_a_client_exe() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        // Patch.index lists Client, Client64, ClientData ...: cancel right after the second module
        // (Client64), when WildStar64.exe is already on disk but the archives are not.
        let tok = CancelToken::new();
        let seen = Mutex::new(0u32);
        let report = |p: Progress| {
            if p.phase == Phase::Compile {
                let mut s = seen.lock().unwrap();
                *s += 1;
                if *s == 2 {
                    tok.cancel();
                }
            }
        };
        let r = install(&src, game.to_str().unwrap(), "h", "en", &report, &tok).unwrap();
        assert!(!r.ok);
        assert_eq!(r.message, "Install canceled.");
        assert!(
            find_client_binary(&game).is_some(),
            "the half-built folder holds a client exe: that alone must not count as installed"
        );
        assert!(!game.join("Patch/ClientData.archive").exists());
        assert!(install_incomplete(&game));
    }

    #[test]
    fn install_over_a_marked_folder_finishes_and_removes_the_marker() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let tok = CancelToken::new();
        tok.cancel();
        run_install(&src, &game, &tok).result.unwrap();
        // a cancel before the first write must not mark anything
        assert!(!install_incomplete(&game));
        std::fs::write(game.join(INSTALL_INCOMPLETE_MARKER), b"x").unwrap();
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        assert!(!install_incomplete(&game));
        for f in m.all_expected() {
            assert_eq!(std::fs::read(game.join(&f.rel_path)).unwrap(), f.bytes);
        }
    }

    #[test]
    fn marker_is_written_before_any_game_file() {
        // A folder where the marker cannot be written (a folder sits in its place) fails at once,
        // before anything else is written.
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        std::fs::create_dir_all(game.join(INSTALL_INCOMPLETE_MARKER)).unwrap();
        let e = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap_err();
        assert!(
            e.to_string().contains("Pick a folder you can write to"),
            "{e}"
        );
        assert!(!game.join("Patch").exists());
        assert!(!game.join("Wildstar.exe").exists());
    }

    #[test]
    fn truncated_archive_fails_verification_and_keeps_the_marker() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let f = Faulty {
            inner: &src,
            skip: None,
            truncate: None,
            truncate_archive: Some("ClientDataEN"),
        };
        let r = run_install(&f, &game, &CancelToken::new()).result.unwrap();
        assert!(!r.ok, "{}", r.message);
        assert!(r.message.contains("failed verification"), "{}", r.message);
        let full = m
            .archives
            .iter()
            .find(|a| a.rel_path == "Patch/ClientDataEN.archive")
            .unwrap()
            .bytes
            .len();
        assert!(
            r.message.contains(&format!(
                "Patch/ClientDataEN.archive is {} bytes but its layout says {full}",
                full / 2
            )),
            "{}",
            r.message
        );
        assert!(install_incomplete(&game));
    }

    #[test]
    fn verify_with_sizes_catches_a_short_archive_that_is_not_empty() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        let p = game.join("Patch/ClientData.archive");
        let full = std::fs::metadata(&p).unwrap().len();
        let sizes: HashMap<String, u64> = [("ClientData".to_string(), full)].into();
        assert!(verify_install_with_sizes(&game, &[], &sizes).ok());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(full - 1)
            .unwrap();
        // the old, size-blind check lets it through ...
        assert!(verify_install(&game, &[]).ok());
        // ... the sized one does not
        let v = verify_install_with_sizes(&game, &[], &sizes);
        assert_eq!(v.problems.len(), 1, "{:?}", v.problems);
        assert!(
            v.problems[0].contains("Patch/ClientData.archive is"),
            "{:?}",
            v.problems
        );
    }

    /// A wrapper that forgets to forward `layout_total_size`, like `HttpMirrorSource` does today.
    struct NoSizes<'a>(&'a LocalMirrorSource);
    impl MirrorSource for NoSizes<'_> {
        fn prepare(&self, r: Report, c: &CancelToken) -> Result<()> {
            self.0.prepare(r, c)
        }
        fn write_block_to_file(&self, h: &str, p: &Path) -> Result<()> {
            self.0.write_block_to_file(h, p)
        }
        fn write_named_index(&self, n: &str, o: &Path) -> Result<()> {
            self.0.write_named_index(n, o)
        }
        fn write_launcher_exe(&self, o: &Path) -> Result<bool> {
            self.0.write_launcher_exe(o)
        }
        fn has_layout(&self, m: &str) -> bool {
            self.0.has_layout(m)
        }
        fn assemble_archive(&self, m: &str, o: &Path, c: &CancelToken) -> Result<()> {
            self.0.assemble_archive(m, o, c)
        }
    }

    #[test]
    fn archive_size_falls_back_to_the_built_length_when_the_source_cannot_tell() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        let built = game.join("Patch/ClientData.archive");
        let len = std::fs::metadata(&built).unwrap().len();
        // a source that knows its layouts gives the layout's number ...
        assert_eq!(
            expected_archive_size(&src, "ClientData", &built),
            src.layout_total_size("ClientData")
        );
        assert_eq!(src.layout_total_size("ClientData"), Some(len));
        // ... a wrapper that does not forward the call still gets a size check, from the built file
        let wrapped = NoSizes(&src);
        assert_eq!(wrapped.layout_total_size("ClientData"), None);
        assert_eq!(
            expected_archive_size(&wrapped, "ClientData", &built),
            Some(len)
        );
        // nothing built and nothing known: no size to hold the archive to
        assert_eq!(
            expected_archive_size(&wrapped, "ClientData", &game.join("nope.archive")),
            None
        );
    }

    #[test]
    fn an_install_through_a_wrapper_without_sizes_still_finishes() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        let wrapped = NoSizes(&src);
        let r = run_install(&wrapped, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        assert!(!install_incomplete(&game));
    }

    // ---- required layouts (audit install-3) ----

    #[test]
    fn a_mirror_without_a_required_layout_is_a_failed_install() {
        for missing in [
            vec!["ClientData"],
            vec!["ClientDataEN"],
            vec!["LauncherData"],
            vec!["ClientData", "ClientDataEN", "LauncherData"],
        ] {
            let (d, _m, src, game) = setup(&MirrorOptions::default());
            for m in &missing {
                std::fs::remove_file(d.path().join(format!("mirror/layouts/{m}.layout"))).unwrap();
            }
            let r = run_install(&src, &game, &CancelToken::new())
                .result
                .unwrap();
            assert!(!r.ok, "{missing:?}: {}", r.message);
            for m in &missing {
                assert!(
                    r.message.contains(&format!("layouts/{m}.layout")),
                    "{missing:?}: {}",
                    r.message
                );
            }
            assert!(!r.message.contains("Compiled a clean"), "{}", r.message);
            assert!(r.message.contains("cannot start"), "{}", r.message);
            assert!(install_incomplete(&game), "{missing:?}");
        }
    }

    #[test]
    fn a_mirror_with_no_layouts_at_all_does_not_report_a_clean_install() {
        let (d, _m, src, game) = setup(&MirrorOptions::default());
        std::fs::remove_dir_all(d.path().join("mirror/layouts")).unwrap();
        std::fs::create_dir(d.path().join("mirror/layouts")).unwrap();
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(!r.ok, "{}", r.message);
        assert!(
            r.message.contains("layouts/ClientData.layout"),
            "{}",
            r.message
        );
        assert!(!r.message.contains("Compiled a clean"));
    }

    // ---- install folder against mirror and cache folder (audit install-2) ----

    #[test]
    fn folders_overlap_same_inside_around_and_apart() {
        let d = tempfile::tempdir().unwrap();
        let mirror = d.path().join("mirror");
        std::fs::create_dir_all(mirror.join("16042")).unwrap();
        assert!(folders_overlap(&mirror, &mirror));
        assert!(folders_overlap(&mirror, &mirror.join("16042")));
        assert!(folders_overlap(&mirror.join("16042"), &mirror));
        assert!(folders_overlap(&mirror.join("not/yet/there"), &mirror));
        assert!(
            folders_overlap(d.path(), &mirror),
            "a folder around the mirror"
        );
        // `..` and `.` are looked through
        assert!(folders_overlap(&mirror.join("16042/.."), &mirror));
        assert!(folders_overlap(&mirror.join("./"), &mirror));
        // a sibling with a similar name is not inside it
        assert!(!folders_overlap(&d.path().join("mirror2"), &mirror));
        assert!(!folders_overlap(&d.path().join("game"), &mirror));
        // blank means "not set"
        assert!(!folders_overlap(Path::new(""), &mirror));
        assert!(!folders_overlap(&mirror, Path::new("")));
    }

    #[cfg(unix)]
    #[test]
    fn folders_overlap_looks_through_symlinks() {
        let d = tempfile::tempdir().unwrap();
        let mirror = d.path().join("mirror");
        std::fs::create_dir_all(&mirror).unwrap();
        let link = d.path().join("shortcut");
        std::os::unix::fs::symlink(&mirror, &link).unwrap();
        assert!(folders_overlap(&link, &mirror));
        assert!(folders_overlap(&link.join("sub"), &mirror));
    }

    #[test]
    fn install_target_clash_names_the_mirror_and_the_cache() {
        let d = tempfile::tempdir().unwrap();
        let mirror = d.path().join("mirror");
        let cache = d.path().join("cache");
        std::fs::create_dir_all(&mirror).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let game = d.path().join("game");
        assert!(install_target_clash(&game, &mirror, &cache).is_none());
        assert!(install_target_clash(&game, Path::new(""), Path::new("")).is_none());
        let m = install_target_clash(&mirror, &mirror, &cache).unwrap();
        assert!(m.contains("local mirror folder"), "{m}");
        let c = install_target_clash(&cache.join("deeper"), &mirror, &cache).unwrap();
        assert!(c.contains("download cache folder"), "{c}");
        assert!(install_target_clash(d.path(), &mirror, &cache).is_some());
    }

    #[test]
    fn installing_into_the_mirror_folder_does_not_empty_its_wildstar_exe() {
        let (d, m, src, _game) = setup(&MirrorOptions::default());
        let mroot = d.path().join("mirror");
        let r = run_install(&src, &mroot, &CancelToken::new())
            .result
            .unwrap();
        // the wave-2 refusal normally stops this; the core must still not damage the mirror
        // and must still give a sensible answer: the files are the mirror's own, so either the
        // install reports itself finished or it says plainly what is wrong, and it never panics.
        assert!(
            r.ok || !r.message.is_empty(),
            "an install into the mirror folder gave no answer"
        );
        assert_eq!(
            std::fs::read(mroot.join("Wildstar.exe")).unwrap(),
            m.wildstar_exe.unwrap()
        );
    }

    #[test]
    fn verify_install_standalone() {
        let (_d, _m, src, game) = setup(&MirrorOptions::default());
        run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        let v = verify_install(&game, &[]);
        assert!(v.ok(), "{:?}", v.problems);
        assert!(v.notes.is_empty());
        assert_eq!(v.files_checked, 8 + 8);

        // wrong time (a minute off)
        let p = game.join("Client64/WildStar64.exe");
        let t = mtime(&p);
        set_unix_mtime(&p, t.0 + 60, 0).unwrap();
        let v = verify_install(&game, &[]);
        assert_eq!(v.problems.len(), 1, "{:?}", v.problems);
        assert!(v.problems[0].contains("Client64/WildStar64.exe has modification time"));
        // only the nanoseconds differ: a note, not a failure
        set_unix_mtime(&p, t.0, t.1 + 100).unwrap();
        let v = verify_install(&game, &[]);
        assert!(v.ok(), "{:?}", v.problems);
        assert_eq!(v.notes.len(), 1);
        set_unix_mtime(&p, t.0, t.1).unwrap();

        // missing loose file, missing archive, deleted client
        std::fs::remove_file(game.join("Client/Support/engine32.dll")).unwrap();
        std::fs::remove_file(game.join("Patch/ClientDataFR.archive")).unwrap();
        let v = verify_install(&game, &[]);
        assert_eq!(v.problems.len(), 2, "{:?}", v.problems);
        assert!(v
            .problems
            .iter()
            .any(|p| p == "Client/Support/engine32.dll is missing"));
        assert!(v
            .problems
            .iter()
            .any(|p| p == "Patch/ClientDataFR.archive is missing"));
        // an archive named as skipped is not required
        let v = verify_install(&game, &["ClientDataFR".to_string()]);
        assert_eq!(v.problems.len(), 1);
        // empty archive
        std::fs::write(game.join("Patch/ClientDataFR.archive"), b"").unwrap();
        assert!(verify_install(&game, &[])
            .problems
            .iter()
            .any(|p| p.contains("empty")));
        // no client
        std::fs::remove_file(&p).unwrap();
        std::fs::remove_file(game.join("Client/WildStar32.exe")).unwrap();
        assert!(verify_install(&game, &[])
            .problems
            .iter()
            .any(|p| p.contains("WildStar64.exe was not found")));
        // nothing installed at all must not panic
        let empty = tempfile::tempdir().unwrap();
        let v = verify_install(empty.path(), &[]);
        assert!(!v.ok());
    }

    // ---- install target checks (links, FAT, writable probe) ----

    /// A local mirror that counts how often `prepare` (the download step) is called.
    struct PrepareCounter<'a> {
        inner: &'a LocalMirrorSource,
        prepared: std::sync::atomic::AtomicUsize,
    }
    impl<'a> PrepareCounter<'a> {
        fn new(inner: &'a LocalMirrorSource) -> Self {
            PrepareCounter {
                inner,
                prepared: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn prepared(&self) -> usize {
            self.prepared.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    impl MirrorSource for PrepareCounter<'_> {
        fn prepare(&self, r: Report, c: &CancelToken) -> Result<()> {
            self.prepared
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.prepare(r, c)
        }
        fn write_block_to_file(&self, h: &str, p: &Path) -> Result<()> {
            self.inner.write_block_to_file(h, p)
        }
        fn write_named_index(&self, n: &str, o: &Path) -> Result<()> {
            self.inner.write_named_index(n, o)
        }
        fn write_launcher_exe(&self, o: &Path) -> Result<bool> {
            self.inner.write_launcher_exe(o)
        }
        fn has_layout(&self, m: &str) -> bool {
            self.inner.has_layout(m)
        }
        fn assemble_archive(&self, m: &str, o: &Path, c: &CancelToken) -> Result<()> {
            self.inner.assemble_archive(m, o, c)
        }
        fn layout_total_size(&self, m: &str) -> Option<u64> {
            self.inner.layout_total_size(m)
        }
    }

    #[cfg(unix)]
    fn running_as_root() -> bool {
        // SAFETY: geteuid has no arguments and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_install_folder_is_refused_before_anything_is_downloaded() {
        for name in NAMES_THAT_MUST_NOT_BE_LINKS {
            let (d, _m, src, game) = setup(&MirrorOptions::default());
            let outside = d.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::create_dir_all(&game).unwrap();
            // A folder link for the folder names, a link to a file that does not exist (dangling) for
            // the file names: both must be seen.
            let target = if name.contains('.') {
                outside.join("target-file")
            } else {
                outside.clone()
            };
            std::os::unix::fs::symlink(&target, game.join(name)).unwrap();
            let counter = PrepareCounter::new(&src);
            let r = run_install(&counter, &game, &CancelToken::new())
                .result
                .unwrap();
            assert!(!r.ok, "{name}: {}", r.message);
            assert!(r.message.contains(name), "{name}: {}", r.message);
            assert!(r.message.contains("link"), "{name}: {}", r.message);
            assert_eq!(counter.prepared(), 0, "{name}: nothing may be downloaded");
            // Nothing was written through the link, and no marker was left behind.
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{name}");
            assert!(!target.exists() || target == outside, "{name}");
            let names: Vec<_> = std::fs::read_dir(&game)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, vec![name.to_string()], "{name}");
        }
    }

    /// A link below one of the game's folders is as bad as one at the top (audit install-8): the install
    /// would write through it. The nested link is found without being followed, and nothing is written.
    #[cfg(unix)]
    #[test]
    fn a_link_nested_below_the_game_folders_is_refused_before_anything_is_downloaded() {
        for (top, nested) in [
            ("Patch", "Patch/inner/deeper"),
            ("Bootstrap", "Bootstrap/data"),
            ("Client64", "Client64/a/b/c/d"),
            ("Client", "Client/plain"),
            ("Launcher", "Launcher/x/y"),
        ] {
            let (d, _m, src, game) = setup(&MirrorOptions::default());
            let outside = d.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::create_dir_all(game.join(nested).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, game.join(nested)).unwrap();
            let counter = PrepareCounter::new(&src);
            let r = run_install(&counter, &game, &CancelToken::new())
                .result
                .unwrap();
            assert!(!r.ok, "{nested}: {}", r.message);
            assert!(r.message.contains(nested), "{nested}: {}", r.message);
            assert!(r.message.contains("is a link"), "{nested}: {}", r.message);
            assert_eq!(counter.prepared(), 0, "{top}: nothing may be downloaded");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{top}");
            // the folder holds what the test put there and no marker or probe
            assert!(!game.join(INSTALL_INCOMPLETE_MARKER).exists(), "{top}");
            // the same through the pick-time and the probe checks
            let refusal = install_target_refusal(&game).unwrap();
            assert!(refusal.contains(nested), "{refusal}");
            assert!(probe_install_folder(&game).is_err(), "{top}");
        }
    }

    /// A dangling link, a link to a file, a link that points back up (a loop) and a link whose name has
    /// control characters and is very long: each is refused, the loop does not hang the walk, and the
    /// message escapes and cuts the name.
    #[cfg(unix)]
    #[test]
    fn nested_dangling_looping_and_oddly_named_links_are_all_refused_in_plain_words() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        std::fs::create_dir_all(game.join("Client64/sub")).unwrap();
        std::os::unix::fs::symlink(
            d.path().join("not-there"),
            game.join("Client64/sub/dangling"),
        )
        .unwrap();
        let refusal = install_target_refusal(&game).unwrap();
        assert!(refusal.contains("sub/dangling"), "{refusal}");
        std::fs::remove_file(game.join("Client64/sub/dangling")).unwrap();

        std::fs::write(d.path().join("a-file"), b"x").unwrap();
        std::os::unix::fs::symlink(d.path().join("a-file"), game.join("Client64/sub/to-file"))
            .unwrap();
        assert!(install_target_refusal(&game)
            .unwrap()
            .contains("sub/to-file"));
        std::fs::remove_file(game.join("Client64/sub/to-file")).unwrap();

        // a loop back to the game folder: found as a link, never entered
        std::os::unix::fs::symlink(&game, game.join("Client64/sub/loop")).unwrap();
        assert!(install_target_refusal(&game).unwrap().contains("sub/loop"));
        std::fs::remove_file(game.join("Client64/sub/loop")).unwrap();
        assert_eq!(install_target_refusal(&game), None, "clean again");

        let odd = format!("bell\u{7}esc\u{1b}[31m{}", "n".repeat(200));
        std::fs::create_dir_all(game.join("Patch")).unwrap();
        std::os::unix::fs::symlink(d.path(), game.join("Patch").join(&odd)).unwrap();
        let refusal = install_target_refusal(&game).unwrap();
        assert!(
            !refusal.contains('\u{7}') && !refusal.contains('\u{1b}'),
            "{refusal:?}"
        );
        assert!(refusal.contains("\\u{1b}"), "{refusal:?}");
        assert!(
            refusal.contains("\"...") && !refusal.contains(&"n".repeat(150)),
            "{refusal:?}"
        );
        assert!(
            refusal.chars().count() < 120 + 200,
            "{} characters",
            refusal.chars().count()
        );
        assert!(
            refusal.ends_with("pick a different install folder."),
            "{refusal}"
        );
    }

    /// The first link in sorted order is the one named, whatever order the system lists a folder in: forty
    /// links are made in a scrambled order, and the answer is the smallest name every time.
    #[cfg(unix)]
    #[test]
    fn the_first_link_found_is_named_and_the_answer_does_not_change() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        std::fs::create_dir_all(game.join("Client/b")).unwrap();
        std::fs::create_dir_all(game.join("Client/a")).unwrap();
        for i in 0..40 {
            let n = (i * 17) % 40; // 17 and 40 share no factor: every number once, in a scrambled order
            std::os::unix::fs::symlink(d.path(), game.join(format!("Client/a/link{n:02}")))
                .unwrap();
            std::os::unix::fs::symlink(d.path(), game.join(format!("Client/b/link{n:02}")))
                .unwrap();
        }
        for _ in 0..5 {
            let refusal = install_target_refusal(&game).unwrap();
            assert!(refusal.contains("Client/a/link00\""), "{refusal}");
        }
    }

    /// A full install is clean for the walk, and the walk visits each entry once: its count equals the
    /// number of files and folders below the game's own folders, whatever it costs is that number of reads.
    #[test]
    fn a_walk_of_a_full_install_visits_every_entry_once_and_finds_no_link() {
        fn count(dir: &Path) -> usize {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    1 + if e.file_type().unwrap().is_dir() {
                        count(&e.path())
                    } else {
                        0
                    }
                })
                .sum()
        }
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        let mut expected = 0;
        let mut visited = 0;
        for name in NAMES_THAT_MUST_NOT_BE_LINKS {
            let p = game.join(name);
            if p.is_dir() {
                expected += count(&p);
                match walk_for_links(&p, LINK_WALK_LIMIT) {
                    LinkWalk::Clean { entries } => visited += entries,
                    other => panic!("{name}: {other:?}"),
                }
            }
        }
        assert!(expected > 0);
        assert_eq!(visited, expected);
        // every file of the mirror is one of the entries the walk looked at
        assert!(visited >= m.all_expected().count(), "{visited}");
        assert_eq!(install_target_refusal(&game), None);
    }

    #[test]
    fn a_walk_over_a_hundred_files_in_a_few_folders_is_quick_and_the_limit_is_enforced() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        for dir in ["Patch", "Bootstrap", "Client64", "Client", "Launcher"] {
            std::fs::create_dir_all(game.join(dir).join("sub")).unwrap();
        }
        for i in 0..103 {
            let dir = ["Patch", "Bootstrap", "Client64", "Client", "Launcher"][i % 5];
            std::fs::write(game.join(dir).join("sub").join(format!("f{i}")), b"x").unwrap();
        }
        let started = std::time::Instant::now();
        assert_eq!(install_target_refusal(&game), None);
        // 103 files + 5 "sub" folders: a few hundred microseconds on any disk, far below a second
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        // the limit: more entries than allowed is a refusal in plain words, not a hang or a pass
        assert_eq!(
            walk_for_links(&game.join("Patch"), LINK_WALK_LIMIT),
            LinkWalk::Clean { entries: 1 + 21 }
        );
        assert_eq!(
            walk_for_links(&game.join("Patch"), 22),
            LinkWalk::Clean { entries: 22 }
        );
        assert_eq!(walk_for_links(&game.join("Patch"), 21), LinkWalk::TooMany);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_looked_into_is_refused_not_passed() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        let hidden = game.join("Client64/locked");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = std::fs::read_dir(&hidden).is_err();
        let refusal = install_target_refusal(&game);
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !unreadable {
            // An account that ignores folder permissions (root) can look into the folder, so it is
            // looked at and passes: that is the right answer there. The refusal itself is covered for every
            // account by `a_walk_that_cannot_read_a_folder_is_refused_for_every_account`.
            assert_eq!(refusal, None, "a folder this account can read is looked at");
            return;
        }
        let refusal = refusal.expect("a folder that cannot be listed must not pass");
        assert!(refusal.contains("Could not look inside"), "{refusal}");
        assert!(refusal.contains("locked"), "{refusal}");
    }

    /// The same refusal without file permissions (so it also runs as root): a "folder" that is really a
    /// file cannot be listed.
    #[test]
    fn a_walk_that_cannot_read_a_folder_is_refused_for_every_account() {
        let d = tempfile::tempdir().unwrap();
        let not_a_folder = d.path().join("locked");
        std::fs::write(&not_a_folder, b"x").unwrap();
        let walk = walk_for_links(&not_a_folder, LINK_WALK_LIMIT);
        assert!(
            matches!(&walk, LinkWalk::Unreadable(p, _) if *p == not_a_folder),
            "{walk:?}"
        );
        let refusal = refusal_for_walk(d.path(), walk, LINK_WALK_LIMIT).unwrap();
        assert!(refusal.starts_with("Could not look inside \""), "{refusal}");
        assert!(refusal.contains("locked"), "{refusal}");
        assert!(
            refusal.ends_with("Pick a different install folder."),
            "{refusal}"
        );
    }

    #[test]
    fn a_game_folder_with_too_many_entries_is_refused_in_plain_words() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        let patch = game.join("Patch");
        std::fs::create_dir_all(&patch).unwrap();
        for i in 0..4 {
            std::fs::write(patch.join(format!("f{i}")), b"x").unwrap();
        }
        assert_eq!(refusal_with_walk_limit(&game, 4), None);
        let refusal = refusal_with_walk_limit(&game, 3).expect("more entries than the limit");
        assert!(
            refusal.contains("Patch") && refusal.contains("holds more than 3 files and folders"),
            "{refusal}"
        );
        assert!(refusal.contains("too many to check for links"), "{refusal}");
        assert!(
            refusal.ends_with("Pick an empty install folder."),
            "{refusal}"
        );
        // the real limit is the one the player is told about
        let real = refusal_for_walk(&patch, LinkWalk::TooMany, LINK_WALK_LIMIT).unwrap();
        assert!(real.contains("more than 100000 files"), "{real}");
    }

    #[test]
    fn a_shown_path_keeps_a_windows_backslash_single_and_escapes_control_characters() {
        let shown = shown_path(Path::new(r"C:\Games\Wild Star"));
        if cfg!(windows) {
            assert_eq!(shown, r#""C:\Games\Wild Star""#);
        } else {
            // on Linux a backslash is an ordinary character of a name and is written like `{:?}` does
            assert_eq!(shown, r#""C:\\Games\\Wild Star""#);
        }
        assert_eq!(shown_path(Path::new("a\u{1b}[31mb")), r#""a\u{1b}[31mb""#);
        assert_eq!(shown_path(Path::new("say \"hi\"")), r#""say \"hi\"""#);
        assert_eq!(shown_path(Path::new("it's")), r#""it's""#);
    }

    #[cfg(unix)]
    #[test]
    fn install_target_refusal_is_none_for_clean_missing_and_ordinary_folders() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(install_target_refusal(&d.path().join("not/yet")), None);
        assert_eq!(install_target_refusal(d.path()), None);
        // Real folders and files of those names are fine; only links are not.
        std::fs::create_dir(d.path().join("Patch")).unwrap();
        std::fs::write(d.path().join("Wildstar.exe"), b"x").unwrap();
        assert_eq!(install_target_refusal(d.path()), None);
        // The install folder itself may be a link: that is the player's own choice.
        let via = tempfile::tempdir().unwrap();
        let link = via.path().join("Games");
        std::os::unix::fs::symlink(d.path(), &link).unwrap();
        assert_eq!(install_target_refusal(&link), None);
    }

    #[test]
    fn probe_leaves_a_fresh_folder_exactly_as_it_found_it() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("a").join("b").join("game");
        probe_install_folder(&game).unwrap();
        assert!(!game.exists());
        assert!(
            !d.path().join("a").exists(),
            "folders it made are removed again"
        );
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn probe_keeps_what_was_already_there_and_leaves_no_probe_file() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("game");
        std::fs::create_dir_all(game.join("Patch")).unwrap();
        std::fs::write(game.join("Patch").join("Patch.index"), b"old").unwrap();
        std::fs::write(game.join("notes.txt"), b"mine").unwrap();
        probe_install_folder(&game).unwrap();
        assert_eq!(
            std::fs::read(game.join("Patch/Patch.index")).unwrap(),
            b"old"
        );
        assert_eq!(std::fs::read(game.join("notes.txt")).unwrap(), b"mine");
        let mut names: Vec<String> = std::fs::read_dir(&game)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["Patch", "notes.txt"]);
    }

    #[test]
    fn probe_names_a_file_where_a_folder_is_needed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Client"), b"x").unwrap();
        let e = probe_install_folder(d.path()).unwrap_err().to_string();
        assert!(
            e.contains("is a file, but the install needs a folder"),
            "{e}"
        );
        // Whatever it made before running into that is taken away again.
        assert!(!d.path().join("Patch").exists());
        assert!(!d.path().join("Bootstrap").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unwritable_folder_is_found_before_the_download() {
        use std::os::unix::fs::PermissionsExt;
        if running_as_root() {
            return; // root writes anywhere, so there is nothing to find
        }
        let (d, _m, src, _game) = setup(&MirrorOptions::default());
        let locked = d.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let game = locked.join("game");
        let e = probe_install_folder(&game).unwrap_err().to_string();
        assert!(e.contains("Pick a folder you can write to"), "{e}");
        assert!(e.contains(game.to_str().unwrap()), "{e}");
        // Same through install(): an error, and the download step was never reached.
        let counter = PrepareCounter::new(&src);
        let err = run_install(&counter, &game, &CancelToken::new())
            .result
            .unwrap_err()
            .to_string();
        assert!(err.contains("Pick a folder you can write to"), "{err}");
        assert_eq!(counter.prepared(), 0, "the download must not start");
        // An existing folder that cannot be written to.
        let _ = probe_install_folder(&locked).unwrap_err();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Needs a folder on a FAT drive: `WSL_TEST_FAT_DIR=/boot cargo test ... -- --ignored`. The install must
    /// refuse before it creates or downloads anything, so this never writes to that drive.
    #[test]
    #[ignore = "needs WSL_TEST_FAT_DIR=<a folder on a FAT or FAT32 drive>"]
    fn a_fat_drive_is_refused_before_anything_happens() {
        let dir = std::env::var("WSL_TEST_FAT_DIR").expect("WSL_TEST_FAT_DIR");
        let game = Path::new(&dir).join("wslauncher-fat-test-does-not-exist");
        let reason = install_target_refusal(&game).expect("a FAT folder is refused");
        assert!(reason.contains("4 GB"), "{reason}");
        assert!(probe_install_folder(&game).is_err());
        let (_d, _m, src, _g) = setup(&MirrorOptions::default());
        let counter = PrepareCounter::new(&src);
        let r = run_install(&counter, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(!r.ok);
        assert!(r.message.contains("4 GB"), "{}", r.message);
        assert_eq!(counter.prepared(), 0);
        assert!(!game.exists());
    }

    // ---- hostile mirror contents ----

    /// In-memory mirror for hostile-data tests.
    struct Stub {
        named: HashMap<String, Vec<u8>>,
        blocks: HashMap<String, Vec<u8>>,
    }
    impl MirrorSource for Stub {
        fn prepare(&self, _: Report, _: &CancelToken) -> Result<()> {
            Ok(())
        }
        fn write_block_to_file(&self, h: &str, p: &Path) -> Result<()> {
            let b = self
                .blocks
                .get(h)
                .ok_or_else(|| Error::msg("no such block"))?;
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(p, b)?;
            Ok(())
        }
        fn write_named_index(&self, n: &str, p: &Path) -> Result<()> {
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(p, &self.named[n])?;
            Ok(())
        }
        fn write_launcher_exe(&self, _: &Path) -> Result<bool> {
            Ok(false)
        }
        fn has_layout(&self, _: &str) -> bool {
            false
        }
        fn assemble_archive(&self, _: &str, _: &Path, _: &CancelToken) -> Result<()> {
            unreachable!()
        }
    }

    fn stub_with_loose_index(bad_path: &str) -> Stub {
        let t = archive::unix_to_filetime(1_600_000_000, 0);
        let h1 = [1u8; 20];
        let evil = IndexBuilder::new().loose(bad_path, t, 3, h1).build();
        let evil_h = sha1_of(&evil);
        let patch = IndexBuilder::new()
            .loose("Client64.index", t, evil.len() as i64, evil_h)
            .build();
        let boot = IndexBuilder::new().build();
        let mut blocks = HashMap::new();
        blocks.insert(archive::hex(&evil_h), evil);
        blocks.insert(archive::hex(&h1), b"abc".to_vec());
        let mut named = HashMap::new();
        named.insert("Patch.index".to_string(), patch);
        named.insert("Bootstrap.index".to_string(), boot);
        Stub { named, blocks }
    }

    #[test]
    fn unsafe_paths_in_an_index_fail_the_install_and_write_nothing_outside() {
        for bad in [
            "../evil.bin",
            "a/../../evil.bin",
            "/tmp/evil.bin",
            "a\\..\\evil.bin",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let game = dir.path().join("game");
            let stub = stub_with_loose_index(bad);
            let e = run_install(&stub, &game, &CancelToken::new())
                .result
                .unwrap_err();
            assert!(e.to_string().contains("unsafe path"), "{bad}: {e}");
            assert!(!dir.path().join("evil.bin").exists());
            assert!(!Path::new("/tmp/evil.bin").exists());
        }
        // sanity: a safe path installs fine through the same stub
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let stub = stub_with_loose_index("sub/ok.bin");
        let r = run_install(&stub, &game, &CancelToken::new())
            .result
            .unwrap();
        // no WildStar64.exe in the stub, so the install reports that, but the file was written
        assert!(!r.ok);
        assert_eq!(
            std::fs::read(game.join("Client64/sub/ok.bin")).unwrap(),
            b"abc"
        );
    }

    #[test]
    fn corrupt_root_index_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let mut stub = stub_with_loose_index("x.bin");
        stub.named.insert("Patch.index".to_string(), vec![0u8; 100]);
        let e = run_install(&stub, &game, &CancelToken::new())
            .result
            .unwrap_err();
        assert!(e.to_string().contains("Patch.index"), "{e}");
    }

    #[test]
    fn install_over_an_existing_game_folder_overwrites() {
        let (_d, m, src, game) = setup(&MirrorOptions::default());
        run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        // damage some files, then install again over the top
        std::fs::write(game.join("Client64/WildStar64.exe"), b"junk").unwrap();
        std::fs::write(game.join("Patch/ClientData.archive"), b"junk").unwrap();
        let r = run_install(&src, &game, &CancelToken::new())
            .result
            .unwrap();
        assert!(r.ok, "{}", r.message);
        for f in m.all_expected() {
            assert_eq!(
                std::fs::read(game.join(&f.rel_path)).unwrap(),
                f.bytes,
                "{}",
                f.rel_path
            );
        }
    }

    // ---- real data (ignored; needs REAL_MIRROR=<path of realm-portable/CDN/Mirror>, read only) ----

    /// Real mirror wrapper that only allows the small LauncherData archive to be rebuilt (the 13 GB ones
    /// are the supervisor's job) and never writes into the mirror.
    struct SmallOnly<'a>(&'a LocalMirrorSource);
    impl MirrorSource for SmallOnly<'_> {
        fn prepare(&self, r: Report, c: &CancelToken) -> Result<()> {
            self.0.prepare(r, c)
        }
        fn write_block_to_file(&self, h: &str, p: &Path) -> Result<()> {
            self.0.write_block_to_file(h, p)
        }
        fn write_named_index(&self, n: &str, o: &Path) -> Result<()> {
            self.0.write_named_index(n, o)
        }
        fn write_launcher_exe(&self, o: &Path) -> Result<bool> {
            self.0.write_launcher_exe(o)
        }
        fn has_layout(&self, m: &str) -> bool {
            m == "LauncherData" && self.0.has_layout(m)
        }
        fn assemble_archive(&self, m: &str, o: &Path, c: &CancelToken) -> Result<()> {
            self.0.assemble_archive(m, o, c)
        }
    }

    #[test]
    #[ignore = "needs REAL_MIRROR=<.../realm-portable/CDN/Mirror>"]
    fn real_mirror_partial_install_matches_fingerprint() {
        use sha2::{Digest, Sha256};
        let Ok(root) = std::env::var("REAL_MIRROR") else {
            panic!("REAL_MIRROR is not set");
        };
        let src = LocalMirrorSource::open(&root).unwrap();
        assert!(src.has_pack());
        assert_eq!(src.block_count(), 197_326);
        let out_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-out");
        std::fs::create_dir_all(&out_root).unwrap();
        let tmp = tempfile::Builder::new()
            .prefix("real-install-")
            .tempdir_in(&out_root)
            .unwrap();
        let game = tmp.path().join("game");
        let mirror = SmallOnly(&src);
        let run = run_install(&mirror, &game, &CancelToken::new());
        let r = run.result.unwrap();
        eprintln!("result ok={} message={}", r.ok, r.message);
        // 4 archives skipped on purpose (+ Wildstar.exe absent from this mirror folder). Since a missing
        // ClientData / ClientDataEN layout is a failure, the install reports not-ok and names them; only
        // the two optional ones (DE, FR) are warnings. The loose files were still all written.
        assert!(!r.ok, "{}", r.message);
        assert!(
            r.message.contains("layouts/ClientData.layout")
                && r.message.contains("layouts/ClientDataEN.layout"),
            "{}",
            r.message
        );
        assert_eq!(
            r.warnings
                .iter()
                .filter(|w| w.contains(".archive was NOT built"))
                .count(),
            2,
            "{:?}",
            r.warnings
        );
        assert_eq!(
            run.events.len(),
            9,
            "no Done event: the install did not finish"
        );
        assert!(install_incomplete(&game));

        let tsv = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fingerprint-16042.tsv"),
        )
        .unwrap();
        let (mut present, mut absent, mut mtime_checked) = (0, Vec::new(), 0);
        for line in tsv
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        {
            let c: Vec<&str> = line.split('\t').collect();
            let (rel, size, mt, sha) = (
                c[0],
                c[1].parse::<u64>().unwrap(),
                c[2].parse::<i64>().unwrap(),
                c[3],
            );
            let p = game.join(rel);
            if !p.is_file() {
                absent.push(rel.to_string());
                continue;
            }
            present += 1;
            let bytes = std::fs::read(&p).unwrap();
            assert_eq!(bytes.len() as u64, size, "size of {rel}");
            assert_eq!(
                archive::hex(Sha256::digest(&bytes).as_slice()),
                sha,
                "sha256 of {rel}"
            );
            let install_time = rel.ends_with(".archive")
                || rel == "Patch/Patch.index"
                || rel == "Bootstrap/Bootstrap.index"
                || rel == "Wildstar.exe";
            if !install_time {
                assert_eq!(mtime(&p).0, mt, "mtime (seconds) of {rel}");
                mtime_checked += 1;
            }
        }
        absent.sort();
        eprintln!("fingerprint rows present+identical: {present}; mtime checked: {mtime_checked}; absent: {absent:?}");
        assert_eq!(
            absent,
            [
                "Patch/ClientData.archive",
                "Patch/ClientDataDE.archive",
                "Patch/ClientDataEN.archive",
                "Patch/ClientDataFR.archive",
                "Wildstar.exe"
            ]
        );
        assert_eq!(present + absent.len(), 103);
        // the post-install check agrees
        let v = verify_install(
            &game,
            &[
                "ClientData".into(),
                "ClientDataEN".into(),
                "ClientDataDE".into(),
                "ClientDataFR".into(),
            ],
        );
        assert!(v.ok(), "{:?}", v.problems);
        assert_eq!(v.files_checked, 8 + 87);
        // exact index time of the client binary (SPEC-A 10.2: 1537226683 s + 745,748,100 ns)
        assert_eq!(
            mtime(&game.join("Client64/WildStar64.exe")),
            (1_537_226_683, 745_748_100)
        );
    }
}
