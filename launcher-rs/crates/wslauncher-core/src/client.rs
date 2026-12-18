//! Finding the game client, reading the ClientConnector seed file, and disk-space helpers
//! (SPEC-A 4, 2.5 and 8.2).

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Client executable names, in order of preference (SPEC-A 1: `WildStar64.exe` before `WildStar32.exe`).
pub const CLIENT_NAMES: [&str; 2] = ["WildStar64.exe", "WildStar32.exe"];
/// Sub-folders of the game folder searched for the client, in order (SPEC-A 1).
pub const CLIENT_SUBFOLDERS: [&str; 2] = ["Client64", "Client"];

/// How many folder levels below the game folder the client search looks (the game folder itself is level 0).
/// A real install keeps the client in `Client64` or `Client`, so this only has to reach a client left in a
/// folder the player picked one or two levels too high; it keeps a huge tree (a Steam library, `D:\Games`)
/// from being walked to the bottom.
pub const CLIENT_SEARCH_MAX_DEPTH: usize = 6;

/// `ClientLocator.FindClientBinary` (SPEC-A 4): the client executable inside `game_dir`, or `None`.
///
/// 1. A blank path or a folder that does not exist gives `None`.
/// 2. For each name (`WildStar64.exe` first, then `WildStar32.exe`): `<dir>/<name>`, then
///    `<dir>/Client64/<name>`, then `<dir>/Client/<name>`. So the 64-bit client wins at every depth.
/// 3. Otherwise a breadth-first, case-insensitive search for either name, at most
///    [`CLIENT_SEARCH_MAX_DEPTH`] levels down. The search stops at the shallowest level that holds a
///    client; there `WildStar64.exe` is preferred over `WildStar32.exe`, and among equals the
///    alphabetically first path wins (the C# takes the first match in directory order, which is not
///    reproducible).
///
/// Symlinks (and Windows junctions) are never followed: a Wine or Lutris prefix has `dosdevices/z:`
/// pointing at `/`, and following it walks the whole disk and can find some other program's client. The
/// result is always a real file below the canonical game folder.
///
/// The installed launcher stub `Wildstar.exe` is not in the name list and never counts. Because of
/// step 3 a client in a sub-folder counts, which is what the "already contains a client" refusal
/// (SPEC-A 8.1) relies on.
///
/// The walk can still take a moment on a big tree: callers on a hot path (every state update) should keep
/// the answer per game folder and re-check it with [`client_binary_is_valid`].
pub fn find_client_binary(game_dir: impl AsRef<Path>) -> Option<PathBuf> {
    let dir = game_dir.as_ref();
    if dir.as_os_str().to_string_lossy().trim().is_empty() || !dir.is_dir() {
        return None;
    }
    let real_root = dir.canonicalize().ok()?;

    for name in CLIENT_NAMES {
        let direct = dir.join(name);
        if direct.is_file() && stays_under(&direct, &real_root) {
            return Some(direct);
        }
        for sub in CLIENT_SUBFOLDERS {
            let candidate = dir.join(sub).join(name);
            if candidate.is_file() && stays_under(&candidate, &real_root) {
                return Some(candidate);
            }
        }
    }

    search_breadth_first(dir, &real_root)
}

/// Is `client` (a path found earlier by [`find_client_binary`]) still a usable answer for `game_dir`? True
/// when it is a file with a client name, and its real path lies below the real game folder. One `stat` and
/// two `canonicalize` calls: cheap enough to run on every state update, unlike a new search.
pub fn client_binary_is_valid(game_dir: &Path, client: &Path) -> bool {
    let named = client
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| CLIENT_NAMES.iter().any(|c| c.eq_ignore_ascii_case(n)));
    if !named || !client.is_file() {
        return false;
    }
    match game_dir.canonicalize() {
        Ok(root) => stays_under(client, &root),
        Err(_) => false,
    }
}

/// Does `path` resolve (through any symlinks) to somewhere below `real_root` (already canonical)?
fn stays_under(path: &Path, real_root: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|real| real.starts_with(real_root))
}

/// Step 3 of [`find_client_binary`]. Any I/O error in a folder just skips that folder.
fn search_breadth_first(root: &Path, real_root: &Path) -> Option<PathBuf> {
    let mut level: Vec<PathBuf> = vec![root.to_path_buf()];
    for depth in 0..=CLIENT_SEARCH_MAX_DEPTH {
        // Best candidate of this level: (rank of the name, path). All paths of a level have the same
        // number of components, so the path order is the alphabetical one.
        let mut best: Option<(usize, PathBuf)> = None;
        let mut next: Vec<PathBuf> = Vec::new();
        for folder in &level {
            let Ok(entries) = std::fs::read_dir(folder) else {
                continue;
            };
            for entry in entries.flatten() {
                // DirEntry::file_type does not follow symlinks: a link is neither a folder nor a file here.
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if depth < CLIENT_SEARCH_MAX_DEPTH {
                        next.push(entry.path());
                    }
                    continue;
                }
                if !kind.is_file() {
                    continue;
                }
                let file_name = entry.file_name();
                let Some(file_name) = file_name.to_str() else {
                    continue;
                };
                let Some(rank) = CLIENT_NAMES
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(file_name))
                else {
                    continue;
                };
                let key = (rank, entry.path());
                if best.as_ref().is_none_or(|b| key < *b) {
                    best = Some(key);
                }
            }
        }
        if let Some((_, path)) = best {
            if stays_under(&path, real_root) {
                return Some(path);
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    None
}

// ---- ClientConnector seed file (SPEC-A 2.5, read only, never written) -------------------------

/// `Environment.SpecialFolder.ApplicationData`: `%APPDATA%` on Windows, `$XDG_CONFIG_HOME` (when
/// absolute) or `~/.config` elsewhere. `None` when it cannot be determined.
pub fn user_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
            let x = PathBuf::from(x);
            if x.is_absolute() {
                return Some(x);
            }
        }
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config"))
    }
}

/// The first existing of `<exe_dir>/ClientConnector/config.json` and
/// `<user_config_dir>/NexusUnleashed/ClientConnector/config.json` (SPEC-A 2.5).
pub fn connector_config_path(exe_dir: &Path, user_config_dir: Option<&Path>) -> Option<PathBuf> {
    let beside = exe_dir.join("ClientConnector").join("config.json");
    if beside.is_file() {
        return Some(beside);
    }
    let per_user = user_config_dir?
        .join("NexusUnleashed")
        .join("ClientConnector")
        .join("config.json");
    per_user.is_file().then_some(per_user)
}

/// Read and parse the connector file; any failure (missing, unreadable, bad JSON) is `None`.
fn read_connector(exe_dir: &Path, user_config_dir: Option<&Path>) -> Option<Value> {
    let path = connector_config_path(exe_dir, user_config_dir)?;
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// `GetString()` semantics on a top-level property: absent or `null` is `Ok(None)`, a string is
/// `Ok(Some)`, any other JSON type (or a non-object document) is the .NET exception, `Err(())`.
fn string_property(doc: &Value, name: &str) -> Result<Option<String>, ()> {
    let obj = doc.as_object().ok_or(())?;
    match obj.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

/// `ClientLocator.ClientFolderDefault` (SPEC-A 2.5): the `ClientPath` recorded by ClientConnector,
/// used to seed `GameDirectory`. Any problem gives `None`.
pub fn client_folder_default(exe_dir: &Path, user_config_dir: Option<&Path>) -> Option<String> {
    let doc = read_connector(exe_dir, user_config_dir)?;
    string_property(&doc, "ClientPath").ok().flatten()
}

/// `ClientLocator.LauncherDefaults` (SPEC-A 2.5): `(HostName, Language)` recorded by
/// ClientConnector. If either property has a non-string type the whole result is `(None, None)`,
/// exactly like the C# exception path.
pub fn launcher_defaults(
    exe_dir: &Path,
    user_config_dir: Option<&Path>,
) -> (Option<String>, Option<String>) {
    let Some(doc) = read_connector(exe_dir, user_config_dir) else {
        return (None, None);
    };
    match (
        string_property(&doc, "HostName"),
        string_property(&doc, "Language"),
    ) {
        (Ok(host), Ok(lang)) => (host, lang),
        _ => (None, None),
    }
}

// ---- disk space (SPEC-A 8.2) ---------------------------------------------------------------------

/// The nearest folder at or above `path` that exists (the install folder may not be created yet).
fn nearest_existing_dir(path: &Path) -> io::Result<PathBuf> {
    let mut probe = std::path::absolute(path)?;
    while !probe.is_dir() {
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    Ok(probe)
}

/// Bytes available to the current user on the drive holding `dir` (or its nearest existing
/// ancestor), or the I/O error. Linux: `statvfs` (`f_bavail * f_frsize`); Windows:
/// `GetDiskFreeSpaceExW` (free bytes available to the caller).
pub fn try_free_space(dir: &Path) -> io::Result<u64> {
    let probe = nearest_existing_dir(dir)?;
    free_space_of(&probe)
}

/// `FreeSpace` (SPEC-A 8.2): like [`try_free_space`] but any failure gives `0`. A value of `0` means
/// "unknown" and DISABLES the free-space check in the install flow, exactly like the C#; callers
/// that care about the reason should use [`try_free_space`].
pub fn free_space(dir: &Path) -> u64 {
    try_free_space(dir).unwrap_or(0)
}

#[cfg(unix)]
fn statvfs_of(probe: &Path) -> io::Result<libc::statvfs> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(probe.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    // SAFETY: `c` is a valid NUL-terminated string and `st` is a properly sized, writable struct.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

#[cfg(unix)]
fn free_space_of(probe: &Path) -> io::Result<u64> {
    let st = statvfs_of(probe)?;
    #[allow(clippy::unnecessary_cast)] // field widths differ between targets
    Ok((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn free_space_of(probe: &Path) -> io::Result<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let name = wide(probe);
    let mut available: u64 = 0;
    // SAFETY: `name` is NUL-terminated and `available` is a valid out pointer; the other two are optional.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

/// `SameDrive` (SPEC-A 8.2): do `a` and `b` (their nearest existing ancestors) share one pool of free
/// space? Linux compares `st_dev`; Windows compares the volume root. Any failure gives `true`, like the C#.
///
/// On Unix two folders with different `st_dev` can still draw on one pool: every btrfs subvolume has its
/// own `st_dev`, and so does every ZFS dataset. With a "same drive" answer of `false` the free-space check
/// counts the pool twice and the disk fills mid-install. So different `st_dev` values are not the last
/// word: the two are also one pool when their `statvfs` totals match (same total and same free space,
/// which is what subvolumes of one btrfs report), or, on Linux, when their mount source is the same block
/// device (btrfs subvolumes mounted from one device) or the same ZFS pool (datasets of one pool). A wrong
/// "same pool" only makes the space check ask for a little more room; a wrong "different" lets the
/// disk fill.
pub fn same_filesystem(a: &Path, b: &Path) -> bool {
    match (volume_id(a), volume_id(b)) {
        (Ok(x), Ok(y)) => x == y || same_pool(a, b),
        _ => true,
    }
}

/// Windows has no subvolumes or datasets: two volumes are two pools.
#[cfg(not(unix))]
fn same_pool(_a: &Path, _b: &Path) -> bool {
    false
}

/// What `statvfs` says about a file system: total bytes and bytes free to this user.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PoolTotals {
    total: u64,
    avail: u64,
}

#[cfg(unix)]
impl PoolTotals {
    fn of(path: &Path) -> io::Result<PoolTotals> {
        let st = statvfs_of(path)?;
        #[allow(clippy::unnecessary_cast)] // field widths differ between targets
        let (blocks, avail, unit) = (st.f_blocks as u64, st.f_bavail as u64, st.f_frsize as u64);
        Ok(PoolTotals {
            total: blocks.saturating_mul(unit),
            avail: avail.saturating_mul(unit),
        })
    }

    /// Same total and same free space. A file system that reports no size (proc, sys) never matches.
    fn matches(&self, other: &PoolTotals) -> bool {
        self.total > 0 && self == other
    }
}

#[cfg(unix)]
fn same_pool(a: &Path, b: &Path) -> bool {
    let (Ok(pa), Ok(pb)) = (nearest_existing_dir(a), nearest_existing_dir(b)) else {
        return false;
    };
    if let (Ok(x), Ok(y)) = (PoolTotals::of(&pa), PoolTotals::of(&pb)) {
        if x.matches(&y) {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    {
        let (Ok(ra), Ok(rb)) = (pa.canonicalize(), pb.canonicalize()) else {
            return false;
        };
        if let Ok(table) = std::fs::read_to_string("/proc/self/mountinfo") {
            if let (Some(ka), Some(kb)) = (pool_key(&table, &ra), pool_key(&table, &rb)) {
                return ka == kb;
            }
        }
    }
    false
}

/// `\040`-style octal escapes of a `/proc/self/mountinfo` field (spaces, tabs and newlines in paths).
#[cfg(target_os = "linux")]
fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3]
                .iter()
                .all(|d| (b'0'..=b'7').contains(d))
        {
            let v = (bytes[i + 1] - b'0') as u32 * 64
                + (bytes[i + 2] - b'0') as u32 * 8
                + (bytes[i + 3] - b'0') as u32;
            out.push(v as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A name for the pool the mount holding `path` draws from, taken from the text of
/// `/proc/self/mountinfo`: the block device it is mounted from (`/dev/...`; every btrfs subvolume of one
/// device shares it), or `zfs:<pool>` for a ZFS dataset (its source is `pool/dataset`). `None` when the
/// mount has no such source (tmpfs, network and FUSE mounts name something that does not identify a
/// pool) or no mount holds the path.
#[cfg(target_os = "linux")]
fn pool_key(mountinfo: &str, path: &Path) -> Option<String> {
    // (mount point, fs type, source) of the deepest mount that holds `path`; a later line wins a tie
    // (a mount hidden by another one on the same place).
    let mut best: Option<(PathBuf, String, String)> = None;
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(dash) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        if dash < 5 || fields.len() < dash + 3 {
            continue;
        }
        let point = PathBuf::from(unescape_mountinfo(fields[4]));
        if !path.starts_with(&point) {
            continue;
        }
        let deeper = best
            .as_ref()
            .is_none_or(|(p, _, _)| point.components().count() >= p.components().count());
        if deeper {
            best = Some((
                point,
                fields[dash + 1].to_string(),
                unescape_mountinfo(fields[dash + 2]),
            ));
        }
    }
    let (_, fstype, source) = best?;
    if fstype == "zfs" {
        let pool = source.split('/').next().unwrap_or(&source);
        return (!pool.is_empty()).then(|| format!("zfs:{pool}"));
    }
    source.starts_with("/dev/").then(|| format!("dev:{source}"))
}

#[cfg(unix)]
fn volume_id(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(nearest_existing_dir(path)?)?.dev())
}

#[cfg(windows)]
fn volume_id(path: &Path) -> io::Result<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let probe = nearest_existing_dir(path)?;
    let name = wide(&probe);
    let mut buf = vec![0u16; 1024];
    // SAFETY: `name` is NUL-terminated; `buf` is writable for `buf.len()` UTF-16 units.
    let ok = unsafe { GetVolumePathNameW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]).to_lowercase())
}

// ---- FAT / exFAT detection (fs-kinds-2) ----------------------------------------------------------

/// The `statfs` `f_type` of FAT, VFAT and MSDOS file systems (`MSDOS_SUPER_MAGIC`).
#[cfg(target_os = "linux")]
const FAT_SUPER_MAGIC: u64 = 0x4d44;
/// The `statfs` `f_type` of exFAT (`EXFAT_SUPER_MAGIC`).
#[cfg(target_os = "linux")]
const EXFAT_SUPER_MAGIC: u64 = 0x2011_BAB0;

/// Is the drive holding `path` (its nearest existing ancestor) a FAT or exFAT drive? Returns the name:
/// `"FAT"` (Linux cannot tell FAT12/16/32 apart, Windows says `"FAT"` or `"FAT32"`) or `"exFAT"`; `None`
/// for any other file system and whenever it cannot be told (the caller then goes ahead, as before).
///
/// Linux: `statfs` `f_type` `0x4d44` (MSDOS) or `0x2011BAB0` (exFAT). Windows: the file system name from
/// `GetVolumeInformationW` for the volume root. Why it matters: FAT cannot hold a file of 4 GB or more
/// (the game's `ClientData.archive` is about 13 GB), and neither FAT nor exFAT can hold the symlinks
/// Proton needs for its prefix.
pub fn fat_file_system_name(path: &Path) -> Option<&'static str> {
    let probe = nearest_existing_dir(path).ok()?;
    fat_name_of(&probe)
}

/// The FAT / FAT32 drives only, the ones with the 4 GB file-size limit: [`fat_file_system_name`] without
/// exFAT, whose files may be far bigger than the game's archives.
pub fn four_gb_limited_file_system(path: &Path) -> Option<&'static str> {
    fat_file_system_name(path).filter(|n| *n != "exFAT")
}

#[cfg(target_os = "linux")]
fn fat_name_of(probe: &Path) -> Option<&'static str> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(probe.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid NUL-terminated string and `st` is a properly sized, writable struct.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // field type differs between targets
    fat_name_for_magic((st.f_type as i64 as u64) & 0xffff_ffff)
}

/// The name for a `statfs` `f_type`, or `None` when it is not FAT or exFAT.
#[cfg(target_os = "linux")]
fn fat_name_for_magic(f_type: u64) -> Option<&'static str> {
    match f_type {
        FAT_SUPER_MAGIC => Some("FAT"),
        EXFAT_SUPER_MAGIC => Some("exFAT"),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn fat_name_of(_probe: &Path) -> Option<&'static str> {
    None // not detected on this platform: the install goes ahead as before
}

#[cfg(windows)]
fn fat_name_of(probe: &Path) -> Option<&'static str> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let root: Vec<u16> = volume_id(probe)
        .ok()?
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut name = [0u16; 64];
    // SAFETY: `root` is NUL-terminated and `name` is writable for `name.len()` UTF-16 units; every other
    // out parameter is optional and passed as null.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    match String::from_utf16_lossy(&name[..len])
        .to_ascii_uppercase()
        .as_str()
    {
        "FAT" => Some("FAT"),
        "FAT32" => Some("FAT32"),
        "EXFAT" => Some("exFAT"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    #[test]
    fn blank_or_missing_folder_has_no_client() {
        assert_eq!(find_client_binary(""), None);
        assert_eq!(find_client_binary("   "), None);
        let t = tempfile::tempdir().unwrap();
        assert_eq!(find_client_binary(t.path().join("nope")), None);
        // A file, not a folder.
        touch(&t.path().join("f"));
        assert_eq!(find_client_binary(t.path().join("f")), None);
        // An empty folder.
        assert_eq!(find_client_binary(t.path()), None);
    }

    #[test]
    fn finds_client_in_root_client64_and_client() {
        for (sub, expect) in [
            ("", "WildStar64.exe"),
            ("Client64", "WildStar64.exe"),
            ("Client", "WildStar64.exe"),
        ] {
            let t = tempfile::tempdir().unwrap();
            let p = if sub.is_empty() {
                t.path().join(expect)
            } else {
                t.path().join(sub).join(expect)
            };
            touch(&p);
            assert_eq!(find_client_binary(t.path()), Some(p));
        }
    }

    #[test]
    fn prefers_64_bit_at_every_depth() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("WildStar32.exe"));
        touch(&t.path().join("Client").join("WildStar64.exe"));
        assert_eq!(
            find_client_binary(t.path()),
            Some(t.path().join("Client").join("WildStar64.exe"))
        );
        // Within one name: root, then Client64, then Client.
        touch(&t.path().join("Client64").join("WildStar64.exe"));
        assert_eq!(
            find_client_binary(t.path()),
            Some(t.path().join("Client64").join("WildStar64.exe"))
        );
        touch(&t.path().join("WildStar64.exe"));
        assert_eq!(
            find_client_binary(t.path()),
            Some(t.path().join("WildStar64.exe"))
        );
    }

    #[test]
    fn falls_back_to_32_bit() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("Client").join("WildStar32.exe"));
        assert_eq!(
            find_client_binary(t.path()),
            Some(t.path().join("Client").join("WildStar32.exe"))
        );
    }

    #[test]
    fn installed_launcher_stub_does_not_count() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("Wildstar.exe"));
        touch(&t.path().join("Patch").join("Patch.index"));
        touch(&t.path().join("Bootstrap").join("Wildstar.exe"));
        assert_eq!(find_client_binary(t.path()), None);
    }

    #[test]
    fn recursive_search_is_case_insensitive_and_prefers_64_on_one_level() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("a").join("b").join("wildstar32.exe"));
        let both64 = t.path().join("a").join("c").join("WILDSTAR64.EXE");
        touch(&both64);
        assert_eq!(find_client_binary(t.path()), Some(both64));
    }

    #[test]
    fn recursive_search_stops_at_the_shallowest_hit() {
        // Used to prefer a 64-bit client found anywhere below a 32-bit one found higher up; the search now
        // stops at the first level that has a client, so it never has to walk the rest of the tree.
        let t = tempfile::tempdir().unwrap();
        let shallow = t.path().join("a").join("b").join("wildstar32.exe");
        touch(&shallow);
        touch(
            &t.path()
                .join("x")
                .join("y")
                .join("z")
                .join("WILDSTAR64.EXE"),
        );
        assert_eq!(find_client_binary(t.path()), Some(shallow));
    }

    #[test]
    fn recursive_search_has_a_depth_cap() {
        let t = tempfile::tempdir().unwrap();
        let mut deep = t.path().to_path_buf();
        for k in 0..CLIENT_SEARCH_MAX_DEPTH {
            deep.push(format!("d{k}"));
        }
        // The client sits in a folder CLIENT_SEARCH_MAX_DEPTH levels down: found.
        touch(&deep.join("WildStar64.exe"));
        assert_eq!(
            find_client_binary(t.path()),
            Some(deep.join("WildStar64.exe"))
        );
        // One level further down: not looked for.
        let t2 = tempfile::tempdir().unwrap();
        let mut too_deep = t2.path().to_path_buf();
        for k in 0..=CLIENT_SEARCH_MAX_DEPTH {
            too_deep.push(format!("d{k}"));
        }
        touch(&too_deep.join("WildStar64.exe"));
        assert_eq!(find_client_binary(t2.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_never_entered() {
        // A prefix-shaped folder: dosdevices/z: points at a root that holds a client elsewhere.
        let outside = tempfile::tempdir().unwrap();
        touch(&outside.path().join("usr").join("WildStar64.exe"));
        let game = tempfile::tempdir().unwrap();
        fs::create_dir_all(game.path().join("pfx").join("dosdevices")).unwrap();
        std::os::unix::fs::symlink(
            outside.path(),
            game.path().join("pfx").join("dosdevices").join("z:"),
        )
        .unwrap();
        assert_eq!(find_client_binary(game.path()), None);
        // The same client reached through a link whose name is one of the direct places.
        std::os::unix::fs::symlink(outside.path().join("usr"), game.path().join("Client64"))
            .unwrap();
        assert_eq!(find_client_binary(game.path()), None);
        std::os::unix::fs::symlink(outside.path().join("usr"), game.path().join("Client")).unwrap();
        assert_eq!(find_client_binary(game.path()), None);
        // A client file that is a link to one elsewhere is not "in" the folder either.
        std::os::unix::fs::symlink(
            outside.path().join("usr").join("WildStar64.exe"),
            game.path().join("WildStar64.exe"),
        )
        .unwrap();
        assert_eq!(find_client_binary(game.path()), None);
        std::os::unix::fs::symlink(
            outside.path().join("usr").join("WildStar64.exe"),
            game.path().join("pfx").join("wildstar64.exe"),
        )
        .unwrap();
        assert_eq!(find_client_binary(game.path()), None);
        // A real client in the folder is still found, links or not.
        touch(&game.path().join("real").join("WildStar32.exe"));
        assert_eq!(
            find_client_binary(game.path()),
            Some(game.path().join("real").join("WildStar32.exe"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_game_folder_reached_through_a_link_still_works() {
        // The chosen folder itself may be a link (for example ~/Games -> /mnt/games): that is the
        // player's own choice, and the result stays below the (resolved) folder.
        let real = tempfile::tempdir().unwrap();
        touch(&real.path().join("Client64").join("WildStar64.exe"));
        touch(&real.path().join("deep").join("er").join("WildStar32.exe"));
        let links = tempfile::tempdir().unwrap();
        let via = links.path().join("Games");
        std::os::unix::fs::symlink(real.path(), &via).unwrap();
        assert_eq!(
            find_client_binary(&via),
            Some(via.join("Client64").join("WildStar64.exe"))
        );
        fs::remove_file(real.path().join("Client64").join("WildStar64.exe")).unwrap();
        assert_eq!(
            find_client_binary(&via),
            Some(via.join("deep").join("er").join("WildStar32.exe"))
        );
    }

    #[test]
    fn a_cached_client_is_checked_cheaply() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("Client64").join("WildStar64.exe");
        touch(&exe);
        assert!(client_binary_is_valid(t.path(), &exe));
        // Another name, a folder, a missing file, and a different game folder are all "no".
        touch(&t.path().join("Client64").join("other.exe"));
        assert!(!client_binary_is_valid(
            t.path(),
            &t.path().join("Client64").join("other.exe")
        ));
        assert!(!client_binary_is_valid(
            t.path(),
            &t.path().join("Client64")
        ));
        let other = tempfile::tempdir().unwrap();
        assert!(!client_binary_is_valid(other.path(), &exe));
        fs::remove_file(&exe).unwrap();
        assert!(!client_binary_is_valid(t.path(), &exe));
    }

    #[cfg(unix)]
    #[test]
    fn a_cached_client_that_became_a_link_out_of_the_folder_is_no_longer_valid() {
        let outside = tempfile::tempdir().unwrap();
        touch(&outside.path().join("WildStar64.exe"));
        let game = tempfile::tempdir().unwrap();
        let exe = game.path().join("WildStar64.exe");
        std::os::unix::fs::symlink(outside.path().join("WildStar64.exe"), &exe).unwrap();
        assert!(!client_binary_is_valid(game.path(), &exe));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loops_do_not_hang() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a")).unwrap();
        std::os::unix::fs::symlink(t.path(), t.path().join("a").join("loop")).unwrap();
        assert_eq!(find_client_binary(t.path()), None);
        touch(&t.path().join("a").join("deeper").join("WildStar64.exe"));
        assert!(find_client_binary(t.path()).is_some());
    }

    fn connector(dir: &Path, json: &str) {
        let p = dir.join("ClientConnector").join("config.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, json).unwrap();
    }

    #[test]
    fn connector_seed_reads_strings() {
        let exe = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        assert_eq!(client_folder_default(exe.path(), Some(cfg.path())), None);
        assert_eq!(
            launcher_defaults(exe.path(), Some(cfg.path())),
            (None, None)
        );
        connector(
            exe.path(),
            r#"{"ClientPath":"/games/ws","HostName":"seed.example","Language":"DE","Extra":1}"#,
        );
        assert_eq!(
            client_folder_default(exe.path(), Some(cfg.path())).as_deref(),
            Some("/games/ws")
        );
        assert_eq!(
            launcher_defaults(exe.path(), Some(cfg.path())),
            (Some("seed.example".to_string()), Some("DE".to_string()))
        );
    }

    #[test]
    fn connector_beside_exe_wins_over_per_user() {
        let exe = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        connector(
            &cfg.path().join("NexusUnleashed"),
            r#"{"ClientPath":"per-user"}"#,
        );
        assert_eq!(
            client_folder_default(exe.path(), Some(cfg.path())).as_deref(),
            Some("per-user")
        );
        connector(exe.path(), r#"{"ClientPath":"beside"}"#);
        assert_eq!(
            client_folder_default(exe.path(), Some(cfg.path())).as_deref(),
            Some("beside")
        );
        // No per-user folder known: only the one beside the exe is looked at.
        assert_eq!(
            client_folder_default(exe.path(), None).as_deref(),
            Some("beside")
        );
    }

    #[test]
    fn connector_errors_give_nothing() {
        let exe = tempfile::tempdir().unwrap();
        connector(exe.path(), "{ not json");
        assert_eq!(client_folder_default(exe.path(), None), None);
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
        // Wrong types, null, non-object documents.
        connector(
            exe.path(),
            r#"{"ClientPath":5,"HostName":"h","Language":7}"#,
        );
        assert_eq!(client_folder_default(exe.path(), None), None);
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
        connector(exe.path(), r#"{"ClientPath":null,"HostName":null}"#);
        assert_eq!(client_folder_default(exe.path(), None), None);
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
        connector(exe.path(), "[1,2]");
        assert_eq!(client_folder_default(exe.path(), None), None);
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
        // Names are case-sensitive.
        connector(exe.path(), r#"{"clientpath":"x","hostname":"y"}"#);
        assert_eq!(client_folder_default(exe.path(), None), None);
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
    }

    #[test]
    fn connector_bad_host_type_does_not_break_client_path() {
        // Two separate reads in the C#: a bad HostName only spoils LauncherDefaults.
        let exe = tempfile::tempdir().unwrap();
        connector(
            exe.path(),
            "\u{feff}{\"ClientPath\":\"p\",\"HostName\":[1]}",
        );
        assert_eq!(
            client_folder_default(exe.path(), None).as_deref(),
            Some("p")
        );
        assert_eq!(launcher_defaults(exe.path(), None), (None, None));
    }

    #[test]
    fn free_space_is_positive_and_uses_nearest_ancestor() {
        let t = tempfile::tempdir().unwrap();
        let existing = free_space(t.path());
        assert!(existing > 0);
        let missing = t.path().join("not").join("created").join("yet");
        assert!(free_space(&missing) > 0);
        assert!(!missing.exists(), "must not create anything");
        assert!(try_free_space(&missing).is_ok());
    }

    #[test]
    fn same_filesystem_basics() {
        let t = tempfile::tempdir().unwrap();
        assert!(same_filesystem(
            t.path(),
            &t.path().join("sub").join("deeper")
        ));
        // Failure (an unusable path) counts as "same", like the C#.
        assert!(same_filesystem(t.path(), Path::new("")));
    }

    #[cfg(unix)]
    #[test]
    fn pool_totals_match_only_with_a_real_size_and_equal_figures() {
        let a = PoolTotals {
            total: 1000,
            avail: 400,
        };
        assert!(a.matches(&a));
        assert!(!a.matches(&PoolTotals {
            total: 1000,
            avail: 399
        }));
        assert!(!a.matches(&PoolTotals {
            total: 2000,
            avail: 400
        }));
        // proc, sys and friends report no size at all: never one pool.
        let none = PoolTotals { total: 0, avail: 0 };
        assert!(!none.matches(&none));
    }

    #[cfg(target_os = "linux")]
    const MOUNTINFO: &str = "\
22 1 0:21 / / rw,relatime shared:1 - btrfs /dev/nvme1n1p2 rw,subvolid=256,subvol=/@
23 22 0:21 /@data /data rw,relatime shared:2 - btrfs /dev/nvme1n1p2 rw,subvolid=257,subvol=/@data
24 22 0:30 / /mnt/with\\040space rw - ext4 /dev/sdb1 rw
25 22 0:31 / /tmp rw - tmpfs tmpfs rw
26 22 0:32 / /srv/pool rw - zfs tank/srv rw
27 22 0:33 / /srv/pool/data rw - zfs tank/data rw
28 22 0:34 / /srv/other rw - zfs backup/x rw
29 22 0:35 / /net rw - nfs4 server:/export rw
30 22 0:36 / /boot rw - vfat /dev/nvme0n1p1 rw
";

    #[cfg(target_os = "linux")]
    #[test]
    fn mount_source_names_the_pool() {
        let key = |p: &str| pool_key(MOUNTINFO, Path::new(p));
        // Two btrfs subvolumes of one device are one pool; the deepest mount holding the path decides.
        assert_eq!(
            key("/data/me/games"),
            Some("dev:/dev/nvme1n1p2".to_string())
        );
        assert_eq!(key("/var/lib"), key("/data/me"));
        // A different device is a different pool.
        assert_eq!(key("/boot/efi"), Some("dev:/dev/nvme0n1p1".to_string()));
        assert_ne!(key("/boot"), key("/data"));
        // Octal escapes in the mount point are decoded.
        assert_eq!(key("/mnt/with space/x"), Some("dev:/dev/sdb1".to_string()));
        // ZFS datasets of one pool match, another pool does not.
        assert_eq!(key("/srv/pool/a"), Some("zfs:tank".to_string()));
        assert_eq!(key("/srv/pool/data/b"), Some("zfs:tank".to_string()));
        assert_eq!(key("/srv/other"), Some("zfs:backup".to_string()));
        // tmpfs and network mounts name nothing that identifies a pool.
        assert_eq!(key("/tmp/x"), None);
        assert_eq!(key("/net/share"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mountinfo_lines_without_the_separator_are_skipped() {
        assert_eq!(pool_key("garbage line\n\n- - -\n", Path::new("/x")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fat_names_come_from_the_statfs_magic() {
        assert_eq!(fat_name_for_magic(0x4d44), Some("FAT"));
        assert_eq!(fat_name_for_magic(0x2011_BAB0), Some("exFAT"));
        // ext4, btrfs, tmpfs, NTFS (ntfs3), zero.
        for other in [0xEF53, 0x9123_683E, 0x0102_1994, 0x7366_746e, 0] {
            assert_eq!(fat_name_for_magic(other), None);
        }
    }

    #[test]
    fn an_ordinary_folder_is_not_fat() {
        let t = tempfile::tempdir().unwrap();
        // Also a folder that does not exist yet (its nearest existing ancestor decides).
        assert_eq!(fat_file_system_name(t.path()), None);
        assert_eq!(
            fat_file_system_name(&t.path().join("not").join("yet")),
            None
        );
        assert_eq!(four_gb_limited_file_system(t.path()), None);
    }

    /// Real FAT check on a folder of a FAT or exFAT drive: `WSL_TEST_FAT_DIR=/boot cargo test ... -- --ignored`.
    #[test]
    #[ignore = "needs WSL_TEST_FAT_DIR=<a folder on a FAT drive> (read only)"]
    fn a_real_fat_folder_is_named() {
        let dir = std::env::var("WSL_TEST_FAT_DIR").expect("WSL_TEST_FAT_DIR");
        let name = fat_file_system_name(Path::new(&dir));
        assert!(matches!(name, Some("FAT" | "FAT32" | "exFAT")), "{name:?}");
        assert_eq!(
            four_gb_limited_file_system(Path::new(&dir)).is_some(),
            name != Some("exFAT")
        );
    }

    /// Real btrfs check: `WSL_TEST_BTRFS_DIR=<folder on btrfs> cargo test ... -- --ignored`. It makes two
    /// subvolumes with `btrfs subvolume create` and removes them again.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs WSL_TEST_BTRFS_DIR=<an empty folder on btrfs> and the btrfs tool"]
    fn btrfs_subvolumes_are_one_pool() {
        use std::process::Command;
        let base = PathBuf::from(std::env::var("WSL_TEST_BTRFS_DIR").expect("WSL_TEST_BTRFS_DIR"));
        let (a, b) = (base.join("subvol-a"), base.join("subvol-b"));
        for s in [&a, &b] {
            assert!(Command::new("btrfs")
                .args(["subvolume", "create"])
                .arg(s)
                .status()
                .unwrap()
                .success());
        }
        use std::os::unix::fs::MetadataExt;
        let (da, db) = (
            fs::metadata(&a).unwrap().dev(),
            fs::metadata(&b).unwrap().dev(),
        );
        let same = same_filesystem(&a, &b);
        // An empty subvolume can be removed like a folder (the delete command needs more rights).
        for s in [&a, &b] {
            if fs::remove_dir(s).is_err() {
                let _ = Command::new("btrfs")
                    .args(["subvolume", "delete"])
                    .arg(s)
                    .status();
            }
        }
        assert_ne!(
            da, db,
            "the two subvolumes must have different st_dev for this test to mean anything"
        );
        assert!(same, "two btrfs subvolumes are one pool");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn same_filesystem_detects_another_mount() {
        // /proc is a different file system from the temp folder on every Linux system.
        let t = tempfile::tempdir().unwrap();
        assert!(!same_filesystem(t.path(), Path::new("/proc")));
        // Not-yet-existing folders resolve through their ancestor.
        assert!(!same_filesystem(
            t.path(),
            Path::new("/proc/does/not/exist")
        ));
    }
}
