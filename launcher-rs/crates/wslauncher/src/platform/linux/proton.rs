//! Proton discovery, release listing and download (SPEC-B 7). Owner: worker "linux".
//!
//! Port of `FindProtons` / `ResolveProton` (LinuxLauncher.cs) and `ProtonDownloads` (ProtonDownloads.cs).
//! Everything that touches the network or the real home folder has an injectable twin
//! (`ProtonSource`, `ProtonDirs`) so tests use temp folders and a local stand-in server.
use super::storage::{self, Storage};
use crate::model::{ProtonOption, ProtonRelease};
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wslauncher_core::CancelToken;

/// The text of the `Err` that `download_and_install` returns when the user cancelled
/// (the controller shows it as is instead of "Proton download failed: ...").
pub const CANCELLED: &str = "Proton download cancelled.";

/// GitHub's API refuses requests without a User-Agent. A generic name: nothing about the player (PD:30-31).
pub const USER_AGENT: &str = "WSLauncher/1.0";

/// The GE-Proton release list (SPEC-B 7.4).
pub const RELEASES_API: &str =
    "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=20";

/// Suffix the label of a Proton under `<data>/protons/` carries (SPEC-B 7.1).
const DOWNLOADED_SUFFIX: &str = " \u{2014} downloaded";
const SYSTEM_SUFFIX: &str = " \u{2014} system";
/// Added last to the label of a build that sits on a drive mounted `noexec`: it can never start there.
const NOEXEC_SUFFIX: &str = " \u{2014} cannot run, drive is noexec";

fn is_downloaded_label(label: &str) -> bool {
    label.contains(DOWNLOADED_SUFFIX)
}

// ---- where things are ---------------------------------------------------------------------------------

/// The four folders Protons are searched in, in scan order (SPEC-B 7.1).
#[derive(Clone, Debug)]
pub struct ProtonDirs {
    /// `<data>/protons`: the ones this launcher downloaded (under the per-user data folder instead when the
    /// data folder cannot hold a Proton prefix, see [`super::storage`]).
    pub downloaded: PathBuf,
    /// More folders whose builds count as "downloaded" too: `<data>/protons` when `downloaded` moved away from it.
    pub also_downloaded: Vec<PathBuf>,
    /// `~/.local/share/Steam/compatibilitytools.d`
    pub steam_compat: PathBuf,
    /// `/usr/share/steam/compatibilitytools.d`
    pub system_compat: PathBuf,
    /// `~/.local/share/Steam/steamapps/common` (Valve's own Proton versions)
    pub steam_common: PathBuf,
}

impl ProtonDirs {
    /// The real folders: `<data_root>/protons` (or the per-user data folder's, see [`super::storage`]) and the
    /// ones under `$HOME` (`UserProfile` in the C#).
    pub fn real(data_root: &Path) -> Self {
        let mut dirs = Self::for_home(
            data_root,
            &home_dir(),
            Path::new("/usr/share/steam/compatibilitytools.d"),
        );
        let storage = super::storage::for_data_root(data_root);
        if storage.root != data_root {
            dirs.also_downloaded = vec![dirs.downloaded.clone()];
            dirs.downloaded = protons_root(&storage.root);
        }
        dirs
    }

    /// Same layout under a chosen home and system folder (tests).
    pub fn for_home(data_root: &Path, home: &Path, system_compat: &Path) -> Self {
        let steam = home.join(".local").join("share").join("Steam");
        ProtonDirs {
            downloaded: protons_root(data_root),
            also_downloaded: Vec::new(),
            steam_compat: steam.join("compatibilitytools.d"),
            system_compat: system_compat.to_path_buf(),
            steam_common: steam.join("steamapps").join("common"),
        }
    }
}

/// `<data>/protons` (`ProtonDownloads.Root`). Not created here.
pub fn protons_root(data_root: &Path) -> PathBuf {
    data_root.join("protons")
}

/// The user's home folder (`$HOME`, else the passwd entry), the C# `UserProfile`.
pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    // SAFETY: getpwuid returns a pointer into static storage (or null); we copy the string out at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            let dir = std::ffi::CStr::from_ptr((*pw).pw_dir)
                .to_string_lossy()
                .into_owned();
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
    }
    PathBuf::from("/")
}

// ---- discovery ----------------------------------------------------------------------------------------

fn is_proton(dir: &Path) -> bool {
    dir.join("proton").is_file()
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

/// The label of a build (SPEC-B 7.1): `name (version)` when the version file names something else, then the
/// ` — system` / ` — downloaded` suffix. `downloaded_root` is `<data>/protons` as a string.
pub fn proton_label(dir: &str, version: Option<&str>, downloaded_root: &str) -> String {
    let name = folder_name(dir);
    let mut label = match version {
        Some(v) if !eq_ignore_case(v, name) => format!("{name} ({v})"),
        _ => name.to_string(),
    };
    if dir.starts_with("/usr/") {
        label.push_str(SYSTEM_SUFFIX);
    } else if dir.starts_with(&format!("{downloaded_root}/")) {
        label.push_str(DOWNLOADED_SUFFIX);
    }
    label
}

/// The `version` file is `<unix timestamp> <name>`; returns (stamp, name). Unparsable or missing: stamp 0.
fn read_version_file(dir: &Path) -> (i64, Option<String>) {
    let Ok(text) = fs::read_to_string(dir.join("version")) else {
        return (0, None);
    };
    let text = text.trim();
    let mut parts = text.splitn(2, ' ');
    let stamp = parts
        .next()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let version = parts.next().map(str::to_string);
    (stamp, version)
}

/// Installed Protons (SPEC-B 7.1) from the real folders: label + folder path, in the C# sort order.
pub fn find_protons(data_root: &Path) -> Vec<ProtonOption> {
    find_protons_in(&ProtonDirs::real(data_root))
}

/// `find_protons` over chosen folders. Immediate subdirectories only; a subdirectory counts when it holds a
/// file named `proton`; unreadable roots are skipped; duplicates removed; newest first, then label.
pub fn find_protons_in(dirs: &ProtonDirs) -> Vec<ProtonOption> {
    find_protons_checked(dirs, super::storage::is_noexec)
}

/// `find_protons_in` with the `noexec` test injected (tests). A build on a `noexec` drive can never start
/// (fs-kinds-6), so its label says so and Play never picks it on its own.
pub fn find_protons_checked(
    dirs: &ProtonDirs,
    noexec: impl Fn(&Path) -> bool,
) -> Vec<ProtonOption> {
    let downloaded_roots: Vec<String> = std::iter::once(&dirs.downloaded)
        .chain(&dirs.also_downloaded)
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut found: Vec<PathBuf> = Vec::new();
    for root in std::iter::once(&dirs.downloaded)
        .chain(&dirs.also_downloaded)
        .chain([&dirs.steam_compat, &dirs.system_compat, &dirs.steam_common])
    {
        let Ok(rd) = fs::read_dir(root) else { continue };
        let mut subs: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir() && is_proton(p))
            .collect();
        subs.sort(); // read_dir order is arbitrary; the final sort is stable, so ties stay deterministic
        for p in subs {
            if !found.contains(&p) {
                found.push(p);
            }
        }
    }

    let mut builds: Vec<(i64, ProtonOption)> = found
        .iter()
        .map(|dir| {
            let (stamp, version) = read_version_file(dir);
            let path = dir.to_string_lossy().into_owned();
            // the downloaded root this build sits under (the first one when it sits under none)
            let root = downloaded_roots
                .iter()
                .find(|r| path.starts_with(&format!("{r}/")))
                .unwrap_or(&downloaded_roots[0]);
            let mut label = proton_label(&path, version.as_deref(), root);
            if noexec(dir) {
                label.push_str(NOEXEC_SUFFIX);
            }
            (stamp, ProtonOption { path, label })
        })
        .collect();
    builds.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.label.to_uppercase().cmp(&b.1.label.to_uppercase()))
    });
    builds.into_iter().map(|(_, o)| o).collect()
}

/// Which Proton Play uses (SPEC-B 7.3): the saved choice if it still exists, else the best automatic one.
/// A Proton "this launcher downloaded" is recognised by its ` — downloaded` label; the exact variant is
/// [`resolve_proton_in`].
pub fn resolve_proton(saved: &str, options: &[ProtonOption]) -> Option<ProtonOption> {
    resolve_with(saved, options, |o| is_downloaded_label(&o.label))
}

/// `resolve_proton` with the downloaded-folder test done by path (`<data_root>/protons/...`), as the C# does.
#[cfg(test)]
pub fn resolve_proton_in(
    saved: &str,
    options: &[ProtonOption],
    data_root: &Path,
) -> Option<ProtonOption> {
    let prefix = format!("{}/", protons_root(data_root).to_string_lossy());
    resolve_with(saved, options, |o| o.path.starts_with(&prefix))
}

fn resolve_with(
    saved: &str,
    options: &[ProtonOption],
    is_downloaded: impl Fn(&ProtonOption) -> bool,
) -> Option<ProtonOption> {
    if !saved.trim().is_empty() {
        // Valid only if <choice>/proton exists; never falls back to automatic (Play then reports it gone).
        if !is_proton(Path::new(saved)) {
            return None;
        }
        return Some(
            options
                .iter()
                .find(|o| o.path == saved)
                .cloned()
                .unwrap_or_else(|| ProtonOption {
                    path: saved.to_string(),
                    label: folder_name(saved).to_string(),
                }),
        );
    }
    // Never pick a build on a noexec drive on our own: it could not start (the saved choice above is the
    // player's own word and stays as it is).
    let usable = || options.iter().filter(|o| !o.label.ends_with(NOEXEC_SUFFIX));
    usable()
        .find(|o| is_downloaded(o))
        .or_else(|| usable().find(|o| folder_name(&o.path) == "Proton-CachyOS Latest"))
        .or_else(|| usable().next())
        .cloned()
}

// ---- releases -----------------------------------------------------------------------------------------

/// Where releases come from. The default is the real GitHub; tests point it at a local server.
#[derive(Clone, Debug)]
pub struct ProtonSource {
    pub releases_url: String,
    pub user_agent: String,
    /// Real use: asset URLs must be `https` on `github.com` (PD:57-69). Tests switch it off for 127.0.0.1.
    pub github_only: bool,
    /// Whole-call limit of the release listing (20 s, PD:41-45).
    pub list_timeout: Duration,
    pub connect_timeout: Duration,
    /// Longest silence while downloading (the C# waited forever; a stalled download should end).
    pub read_timeout: Duration,
    /// What the drive underneath allows; the real checks by default, tests swap them.
    pub drive: DriveChecks,
}

/// Free bytes at a path; `None` when unknown.
pub type FreeBytesFn = dyn Fn(&Path) -> Option<u64> + Send + Sync;

/// The three questions a download asks the drive before it starts (audit #9, fs-kinds-6, linux-1).
#[derive(Clone)]
pub struct DriveChecks {
    /// Where `protons/` goes for a data folder (the data folder itself, or the per-user fallback).
    pub storage: Arc<dyn Fn(&Path) -> Storage + Send + Sync>,
    /// Is this path on a `noexec` mount?
    pub noexec: Arc<dyn Fn(&Path) -> bool + Send + Sync>,
    /// Free bytes at this path; `None` when unknown.
    pub free_bytes: Arc<FreeBytesFn>,
}

impl Default for DriveChecks {
    fn default() -> Self {
        DriveChecks {
            storage: Arc::new(storage::for_data_root),
            noexec: Arc::new(storage::is_noexec),
            free_bytes: Arc::new(storage::free_bytes),
        }
    }
}

impl std::fmt::Debug for DriveChecks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DriveChecks")
    }
}

impl Default for ProtonSource {
    fn default() -> Self {
        ProtonSource {
            releases_url: RELEASES_API.to_string(),
            user_agent: USER_AGENT.to_string(),
            github_only: true,
            list_timeout: Duration::from_secs(20),
            connect_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(60),
            drive: DriveChecks::default(),
        }
    }
}

/// One downloadable GE-Proton release (`ProtonDownloads.Release`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    /// The tarball's name without `.tar.gz`, which is also the folder it unpacks to
    /// (`GE-Proton11-19-x86_64` since 11-4, plain `GE-Proton10-34` before).
    pub folder: String,
    pub tar_url: String,
    pub sha_url: String,
    pub size: u64,
}

impl Release {
    /// `<data>/protons/<folder>/proton` exists.
    #[cfg(test)]
    pub fn is_installed(&self, data_root: &Path) -> bool {
        protons_root(data_root)
            .join(&self.folder)
            .join("proton")
            .is_file()
    }
    /// `Size / 1048576`, integer division (SPEC-B 7.2).
    pub fn mb(&self) -> u32 {
        u32::try_from(self.size / 1_048_576).unwrap_or(u32::MAX)
    }
    pub fn to_model(&self) -> ProtonRelease {
        ProtonRelease {
            tag: self.tag.clone(),
            mb: self.mb(),
        }
    }
}

fn is_safe_name(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

fn is_github(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some("github.com"))
}

fn is_http(url: &str) -> bool {
    url::Url::parse(url)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

/// Parse the GitHub releases JSON (PD:39-72): not draft, not prerelease, tag `GE-Proton...` of safe characters,
/// the `<tag>-x86_64` build first else the plain name, both a `.tar.gz` and a `.sha512sum` asset, github.com
/// https URLs only. API order (newest first) is kept. Malformed single entries are skipped.
pub fn parse_releases(json: &str, github_only: bool) -> Result<Vec<Release>, String> {
    let root: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("The release list could not be read ({e})."))?;
    let Some(items) = root.as_array() else {
        return Err("The release list could not be read (not a list).".to_string());
    };
    let url_ok = |u: &str| {
        if github_only {
            is_github(u)
        } else {
            is_http(u)
        }
    };
    let mut list = Vec::new();
    for r in items {
        if r.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        if r.get("prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let Some(tag) = r.get("tag_name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !tag.starts_with("GE-Proton") || !is_safe_name(tag) {
            continue;
        }
        let mut assets: HashMap<&str, (&str, u64)> = HashMap::new();
        for a in r
            .get("assets")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            let (Some(name), Some(url)) = (
                a.get("name").and_then(|v| v.as_str()),
                a.get("browser_download_url").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            assets.entry(name).or_insert((url, size));
        }
        for folder in [format!("{tag}-x86_64"), tag.to_string()] {
            let (Some(tar), Some(sha)) = (
                assets.get(format!("{folder}.tar.gz").as_str()),
                assets.get(format!("{folder}.sha512sum").as_str()),
            ) else {
                continue;
            };
            if url_ok(tar.0) && url_ok(sha.0) {
                list.push(Release {
                    tag: tag.to_string(),
                    folder,
                    tar_url: tar.0.to_string(),
                    sha_url: sha.0.to_string(),
                    size: tar.1,
                });
            }
            break; // the first candidate that has both assets decides, kept or not (PD:57-69)
        }
    }
    Ok(list)
}

fn describe_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "no reply in time".to_string(),
        ureq::Error::HostNotFound => "no internet / DNS".to_string(),
        ureq::Error::ConnectionFailed => "cannot connect".to_string(),
        other => other.to_string(),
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

fn agent(source: &ProtonSource, global_timeout: Option<Duration>) -> ureq::Agent {
    let mut b = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .user_agent(source.user_agent.as_str())
        .tls_config(wslauncher_core::net::platform_tls())
        .timeout_connect(Some(source.connect_timeout));
    b = match global_timeout {
        Some(t) => b.timeout_global(Some(t)),
        None => b.timeout_per_read(Some(source.read_timeout)),
    };
    b.build().into()
}

/// All GE-Proton releases the API lists (installed ones included), newest first.
pub fn list_releases_in(
    source: &ProtonSource,
    cancel: &CancelToken,
) -> Result<Vec<Release>, String> {
    if cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    let agent = agent(source, Some(source.list_timeout));
    let mut resp = agent
        .get(&source.releases_url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| describe_error(&e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(status_text(status));
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| describe_error(&e))?;
    if cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    let all = parse_releases(&body, source.github_only)?;
    remember_releases(&source.releases_url, &all);
    Ok(all)
}

/// The release lists this process fetched, by the address each came from (one in real use; tests use several
/// stand-in servers). The menu offers releases from it; a download of one of them installs from this very
/// entry instead of listing GitHub again (its first page of 20 may no longer have the release the menu still
/// shows: linux-6).
type ReleaseCache = Vec<(String, Vec<Release>)>;
static RELEASE_CACHE: std::sync::Mutex<ReleaseCache> = std::sync::Mutex::new(Vec::new());

fn remember_releases(url: &str, all: &[Release]) {
    let mut cache = RELEASE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.retain(|(from, _)| from != url);
    cache.push((url.to_string(), all.to_vec()));
    if cache.len() > 16 {
        cache.remove(0);
    }
}

/// The cached entry for `tag` from the list fetched from `url`.
fn cached_release(url: &str, tag: &str) -> Option<Release> {
    let cache = RELEASE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let (_, all) = cache.iter().find(|(from, _)| from == url)?;
    all.iter().find(|r| r.tag == tag).cloned()
}

/// GE-Proton releases not installed yet (SPEC-B 7.4), from the real GitHub. `installed` is what
/// `find_protons` returned: a release counts as installed when a build labelled ` — downloaded` (the ones
/// under `<data>/protons/`, which is where the C# looks) has its folder name. Err(text) is shown as the
/// releases note.
pub fn list_releases(
    installed: &[ProtonOption],
    cancel: &CancelToken,
) -> Result<Vec<ProtonRelease>, String> {
    let all = list_releases_in(&ProtonSource::default(), cancel)?;
    Ok(not_installed(&all, installed)
        .iter()
        .map(Release::to_model)
        .collect())
}

/// Releases whose folder is not among the ` — downloaded` builds of `installed`.
pub fn not_installed(all: &[Release], installed: &[ProtonOption]) -> Vec<Release> {
    let have: Vec<&str> = installed
        .iter()
        .filter(|o| is_downloaded_label(&o.label))
        .map(|o| folder_name(&o.path))
        .collect();
    all.iter()
        .filter(|r| !have.contains(&r.folder.as_str()))
        .cloned()
        .collect()
}

// ---- download and install -----------------------------------------------------------------------------

/// Download, verify and unpack a release into `<data_root>/protons/` (SPEC-B 7.5), from the real GitHub.
/// `tag` empty means the newest release. `progress(percent, label)` is called at most every 250 ms (plus the
/// 92 % and 100 % steps). Returns the new Proton folder. Cancelled: `Err(CANCELLED)`.
pub fn download_and_install(
    tag: &str,
    data_root: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<PathBuf, String> {
    download_and_install_with(&ProtonSource::default(), tag, data_root, progress, cancel)
}

/// `download_and_install` against a chosen source (tests).
pub fn download_and_install_with(
    source: &ProtonSource,
    tag: &str,
    data_root: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<PathBuf, String> {
    // A tag the menu showed is installed from the entry that was listed then; only "the newest" (empty tag) or
    // a tag nobody listed asks GitHub now.
    let release = match (!tag.is_empty())
        .then(|| cached_release(&source.releases_url, tag))
        .flatten()
    {
        Some(r) => r,
        None => {
            let releases = list_releases_in(source, cancel)?;
            if tag.is_empty() {
                releases
                    .into_iter()
                    .next()
                    .ok_or_else(|| "No GE-Proton release was found.".to_string())?
            } else {
                releases
                    .into_iter()
                    .find(|r| r.tag == tag)
                    .ok_or_else(|| format!("{tag} is not in the release list."))?
            }
        }
    };
    install_release(source, &release, data_root, progress, cancel)
}

/// A work folder name starts with this; `<tag>` follows.
const WORK_PREFIX: &str = ".download-";
/// A work folder without a lock file (made by an older launcher, or on a drive that cannot lock) is cleaned only
/// when it has not changed for this long, so a slow download that cannot hold a lock is not pulled away.
const LOCKLESS_STALE_AFTER: Duration = Duration::from_secs(60 * 60);
const LOCK_NAME: &str = ".lock";

/// Try to take the exclusive lock on `file` without waiting. `flock` locks belong to an open file and vanish
/// when the process ends however it ends (crash, kill, power loss, `process::exit`), so a held lock means a
/// download is running right now and a free one means its owner is gone. `Ok(false)`: held by someone else.
fn try_lock(file: &fs::File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: flock on a file descriptor that `file` keeps open for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let e = std::io::Error::last_os_error();
    if e.kind() == std::io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(e)
    }
}

/// What a `.download-*` folder that already exists is.
enum Leftover {
    /// Another launcher window holds its lock: a download is running right now.
    Running,
    /// Nobody owns it any more. Holds the lock (when there was a lock file), so nobody can start using the folder
    /// while it is removed.
    Stale(Option<fs::File>),
    /// No lock file and changed recently, or unreadable: it might be a download on a drive that cannot lock.
    Unsure,
    /// The folder was removed and made again between the moment its lock file was opened and the moment the lock
    /// was taken (another window finished a download and started the same one again): the lock we took belongs to
    /// the old folder, so nothing may be removed by this name. The caller looks again or leaves it.
    Changed,
}

/// Is the lock file in `path` still the very file `lock` was opened from? A folder that is removed and made
/// again has a new lock file; the old one stays alive (so its number is not reused) while `lock` is open.
fn still_the_lock_of(path: &Path, lock: &fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (lock.metadata(), fs::metadata(path.join(LOCK_NAME))) {
        (Ok(ours), Ok(now)) => ours.dev() == now.dev() && ours.ino() == now.ino(),
        _ => false,
    }
}

fn judge_leftover(
    path: &Path,
    modified: Option<std::time::SystemTime>,
    lockless_after: Duration,
) -> Leftover {
    match fs::File::open(path.join(LOCK_NAME)) {
        Ok(lock) => match try_lock(&lock) {
            Ok(true) if still_the_lock_of(path, &lock) => Leftover::Stale(Some(lock)),
            Ok(true) => Leftover::Changed,
            Ok(false) => Leftover::Running,
            Err(_) => Leftover::Unsure,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if modified
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age >= lockless_after)
            {
                Leftover::Stale(None)
            } else {
                Leftover::Unsure
            }
        }
        Err(_) => Leftover::Unsure,
    }
}

/// Make every folder under `path` (not following links) writable by its owner, so a tree that was unpacked
/// with read-only folders can be removed.
fn make_tree_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let _ = fs::set_permissions(
        path,
        fs::Permissions::from_mode(meta.permissions().mode() | 0o700),
    );
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            make_tree_writable(&e.path());
        }
    }
}

/// `remove_dir_all`, and when that fails (a read-only folder inside, as an interrupted unpack can leave) once
/// more after making the folders writable.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(_) => {
            make_tree_writable(path);
            fs::remove_dir_all(path)
        }
    }
}

/// Remove `.download-*` folders that no running download owns (what a crash, a kill, a power loss or an Exit
/// that did not wait leaves behind: up to about 2 GB each). A folder whose lock another launcher window holds
/// is left alone. Best effort, never fails. Returns how many were removed.
fn clean_stale_downloads_in(root: &Path, lockless_after: Duration) -> usize {
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for e in rd.flatten() {
        if !e.file_name().to_string_lossy().starts_with(WORK_PREFIX) {
            continue;
        }
        let path = e.path();
        // symlink_metadata: a link named like a work folder is never followed or removed through
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        // (the lock, if we took it, is still held here: nobody can start using the folder while it goes)
        if let Leftover::Stale(_lock) = judge_leftover(&path, meta.modified().ok(), lockless_after)
        {
            if remove_tree(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// For the controller: remove the leftovers of Proton downloads that ended abruptly, in the Proton folders of
/// this data folder (the folder in use and the data folder's own `protons/`). Safe while another WS Launcher
/// window downloads (see [`clean_stale_downloads_in`]). Every download also does this just before it starts,
/// so calling it at start-up only frees the space sooner.
#[allow(dead_code)] // the controller may call it at start (wave 2); tests cover it here
pub fn clean_stale_downloads(data_root: &Path) -> usize {
    let in_use = protons_root(&storage::for_data_root(data_root).root);
    let own = protons_root(data_root);
    let mut n = clean_stale_downloads_in(&in_use, LOCKLESS_STALE_AFTER);
    if own != in_use {
        n += clean_stale_downloads_in(&own, LOCKLESS_STALE_AFTER);
    }
    n
}

/// The work folder of one download. It holds an exclusive `flock` on `<folder>/.lock` for as long as the
/// download runs, so another launcher window can tell it from a leftover, and it removes the folder however the
/// install ends (success, failure, cancel).
struct WorkDir {
    path: PathBuf,
    /// Open for the whole download; closing it (also by the process ending) releases the lock.
    _lock: Option<fs::File>,
}

impl WorkDir {
    fn create(path: PathBuf, tag: &str) -> Result<WorkDir, String> {
        // Several rounds: a cleaner in another window can remove the folder in the instant between making it and
        // locking it (see `lock_new_folder`); then it is simply made again. A cleaner that never stops (the test
        // of this) can win a round now and then, and more often when the machine is busy, so the bound is
        // generous: it is only reached when something else keeps taking the folder for about a second.
        for round in 0..100 {
            if round > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            match fs::create_dir(&path) {
                Ok(()) => match Self::lock_new_folder(&path) {
                    Some(lock) => return Ok(WorkDir { path, _lock: lock }),
                    None => continue,
                },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    Self::clear_leftover(&path, tag, round > 0)?;
                }
                Err(e) => return Err(format!("Could not create {}: {e}", path.display())),
            }
        }
        Err(format!(
            "Another WS Launcher window is already working in the download folder for {tag}. Wait for it to finish, \
             then try again."
        ))
    }

    /// The folder was there already. Remove it when no download owns it (the cleaner may not have managed, for
    /// example a read-only folder inside); fail with the true reason when a download does, or when it will not go.
    /// `Ok`: the caller may try to make the folder again.
    fn clear_leftover(path: &Path, tag: &str, retrying: bool) -> Result<(), String> {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(()); // gone in the meantime: try again
        };
        if !meta.is_dir() {
            return Err(format!(
                "{} is in the way of the download and is not a folder. Remove it and try again.",
                path.display()
            ));
        }
        match judge_leftover(path, meta.modified().ok(), LOCKLESS_STALE_AFTER) {
            Leftover::Changed => Ok(()), // removed and made again around us: look again
            Leftover::Running if retrying => Ok(()), // a cleaner finishing its removal: give it a moment
            Leftover::Running => Err(format!(
                "Another WS Launcher window is already downloading {tag}. Wait for it to finish, then try again."
            )),
            Leftover::Stale(_lock) => remove_tree(path).map_err(|e| {
                format!(
                    "Could not clear the leftover download folder {} from an earlier download: {e}. \
                     Delete it by hand and try again.",
                    path.display()
                )
            }),
            Leftover::Unsure => Err(format!(
                "The download folder {} from an earlier download of {tag} is still there. It may belong to another \
                 WS Launcher window; if no other window is open, delete the folder (it is removed on its own once \
                 it is an hour old) and try again.",
                path.display()
            )),
        }
    }

    /// Put the lock file in the new folder and take the lock. `Some(None)`: the drive cannot lock (the folder is
    /// then cleaned by age). `None`: a cleaner in another window got to the folder between its creation and our
    /// lock, so it is gone or going: the caller makes it again. The lock file is checked to be the one still in
    /// the folder, because a cleaner may have removed the folder around our open file.
    fn lock_new_folder(path: &Path) -> Option<Option<fs::File>> {
        use std::os::unix::fs::MetadataExt;
        let lock_path = path.join(LOCK_NAME);
        let file = match fs::File::create(&lock_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => return Some(None),
        };
        match try_lock(&file) {
            Ok(true) => {
                let ours = file.metadata().ok()?;
                match fs::metadata(&lock_path) {
                    Ok(m) if m.dev() == ours.dev() && m.ino() == ours.ino() => Some(Some(file)),
                    _ => None,
                }
            }
            Ok(false) => None, // a cleaner holds it right now
            Err(_) => Some(None),
        }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = remove_tree(&self.path);
    }
}

/// The plain-English refusal for a download into a folder on a `noexec` drive.
fn noexec_refusal(root: &Path) -> String {
    format!(
        "The Proton folder ({}) is on a drive that does not allow running programs (mounted noexec), so a \
         downloaded Proton could never start there. Mount that drive with exec, or choose another data folder.",
        root.display()
    )
}

fn check_cancel(cancel: &CancelToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err(CANCELLED.to_string())
    } else {
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Download, verify and unpack one release (`ProtonDownloads.InstallAsync`). Anything half-done is removed on
/// failure or cancel; the folder appears under `<data_root>/protons/` only when complete (one rename).
pub fn install_release(
    source: &ProtonSource,
    release: &Release,
    data_root: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<PathBuf, String> {
    if !is_safe_name(&release.tag) || !is_safe_name(&release.folder) || release.folder.is_empty() {
        return Err(format!("{} has an unsafe name.", release.tag));
    }
    // On a drive that refuses Proton's prefix symlinks, the Protons live in the per-user data folder too.
    let root = protons_root(&(source.drive.storage)(data_root).root);
    let target = root.join(&release.folder);
    if target.join("proton").is_file() {
        return Ok(target);
    }
    check_cancel(cancel)?;
    // A download there could never run (fs-kinds-6), so refuse before fetching 500 MB.
    if (source.drive.noexec)(&root) {
        return Err(noexec_refusal(&root));
    }
    // What a crash or an Exit left from an earlier download would eat the room the next one needs: clear it
    // first. A download another window is running right now is left alone.
    clean_stale_downloads_in(&root, LOCKLESS_STALE_AFTER);
    let own_root = protons_root(data_root);
    if own_root != root {
        clean_stale_downloads_in(&own_root, LOCKLESS_STALE_AFTER);
    }
    // About twice the tarball for the unpacked files, plus the tarball itself and some room (linux-1).
    let needed = release.size.saturating_mul(4);
    if let Some(free) = (source.drive.free_bytes)(&root) {
        if needed > 0 && free < needed {
            return Err(format!(
                "Not enough free space for {}: about {} MB are needed in {} and only {} MB are free.",
                release.tag,
                needed.div_ceil(1_048_576),
                root.display(),
                free / 1_048_576
            ));
        }
    }

    let work = root.join(format!("{WORK_PREFIX}{}", release.tag));
    fs::create_dir_all(&root).map_err(|e| format!("Could not create {}: {e}", root.display()))?;
    let guard = WorkDir::create(work, &release.tag)?;
    let work = guard.path.clone();

    // 1. The published checksum: "<sha512>  GE-ProtonX-Y.tar.gz".
    let text = fetch_text(source, &release.sha_url)?;
    let expected = text.split_whitespace().next().unwrap_or("").to_lowercase();
    if expected.len() != 128 {
        return Err("The release's checksum file could not be read.".to_string());
    }
    check_cancel(cancel)?;

    // 2. The tarball, hashed while it streams in.
    let tar_path = work.join(format!("{}.tar.gz", release.folder));
    let actual = download_file(source, release, &tar_path, progress, cancel)?;
    if actual != expected {
        return Err(format!(
            "{} failed its checksum check, so it was not used. Try again.",
            release.tag
        ));
    }

    // 3. Unpack in pure Rust, refusing members that would land outside the folder.
    progress(92.0, &format!("Unpacking {}\u{2026}", release.tag));
    let unpack = work.join("x");
    fs::create_dir_all(&unpack).map_err(|e| format!("Unpacking failed: {e}"))?;
    unpack_tar_gz(&tar_path, &unpack, cancel)?;

    let unpacked = unpack.join(&release.folder);
    if !unpacked.join("proton").is_file() {
        return Err(format!("{} did not contain a Proton.", release.tag));
    }
    check_cancel(cancel)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    fs::rename(&unpacked, &target)
        .map_err(|e| format!("Could not move {} into place: {e}", release.folder))?;
    progress(100.0, &format!("{} is ready.", release.tag));
    Ok(target)
}

fn fetch_text(source: &ProtonSource, url: &str) -> Result<String, String> {
    let agent = agent(source, None);
    let mut resp = agent.get(url).call().map_err(|e| describe_error(&e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(status_text(status));
    }
    resp.body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .map_err(|e| describe_error(&e))
}

/// Streams the tarball to `dest`, returns its lowercase SHA-512 hex.
fn download_file(
    source: &ProtonSource,
    release: &Release,
    dest: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<String, String> {
    let agent = agent(source, None);
    let mut resp = agent
        .get(&release.tar_url)
        .call()
        .map_err(|e| describe_error(&e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(status_text(status));
    }
    let total = resp.body().content_length().unwrap_or(release.size);
    let mut reader = resp.body_mut().as_reader();
    let mut out =
        fs::File::create(dest).map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
    let mut hasher = Sha512::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done: u64 = 0;
    let mut tick = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if tick.elapsed() > Duration::from_millis(250) {
            tick = Instant::now();
            let pct = if total > 0 {
                done as f64 * 90.0 / total as f64
            } else {
                0.0
            };
            progress(
                pct,
                &format!(
                    "Downloading {}: {} of {} MB",
                    release.tag,
                    done / 1_048_576,
                    total.max(done) / 1_048_576
                ),
            );
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(hex(&hasher.finalize()))
}

fn path_is_safe(p: &Path) -> bool {
    p.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// What an unpack tolerated on the way (nothing here is an error).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UnpackReport {
    /// Members whose mode change the drive refused (FAT/exFAT the player does not own): kept as the drive
    /// shows them, because such a drive decides the modes with its mount options anyway (fs-kinds-5).
    pub modes_refused: u32,
}

/// The process umask, from `/proc/self/status` (reading it does not touch it, unlike `umask(2)`, which can
/// only be read by setting it, briefly for every thread). 022 when it cannot be read.
fn current_umask() -> u32 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("Umask:"))
                .and_then(|v| u32::from_str_radix(v.trim(), 8).ok())
        })
        .map_or(0o022, |m| m & 0o777)
}

/// The text of an error with its innermost cause added: `tar` says only "failed to unpack `<path>`" and keeps
/// the real reason (disk full, permission denied) one level down (linux-1).
fn with_root_cause(e: &(dyn std::error::Error + 'static)) -> String {
    let outer = e.to_string();
    let mut inner = e;
    while let Some(next) = inner.source() {
        inner = next;
    }
    let cause = inner.to_string();
    if cause == outer || outer.contains(&cause) {
        outer
    } else {
        format!("{outer}: {cause}")
    }
}

/// One plain sentence for the two causes players meet most (a full drive, a folder that refuses writing),
/// found from the innermost system error of the chain; empty for anything else. It starts with ". " because it
/// follows the cause.
fn plain_hint(e: &(dyn std::error::Error + 'static)) -> &'static str {
    let mut inner = e;
    while let Some(next) = inner.source() {
        inner = next;
    }
    match inner
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error)
    {
        Some(code) if code == libc::ENOSPC || code == libc::EDQUOT => {
            ". The drive is full: free some space and try again."
        }
        Some(code) if code == libc::EACCES || code == libc::EPERM || code == libc::EROFS => {
            ". The folder does not allow writing: check its permissions or choose another data folder."
        }
        _ => "",
    }
}

/// True for the error `tar` returns when `chmod` on a member was refused with "not permitted" / "not
/// supported": the member itself is written by then. `tar` wraps it (`failed to unpack` around `failed to
/// set permissions` around the system error), so the whole chain is looked at.
fn is_refused_chmod(e: &std::io::Error) -> bool {
    let mut said_chmod = false;
    let mut last: &(dyn std::error::Error + 'static) = e;
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        said_chmod |= c.to_string().starts_with("failed to set permissions");
        last = c;
        cur = c.source();
    }
    said_chmod
        && last
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
            .is_some_and(|code| code == libc::EPERM || code == libc::ENOTSUP)
}

/// Unpack a `.tar.gz` into `dest` (an existing folder) in pure Rust. Keeps symlinks, the executable bit and
/// modification times; never restores owners. Modes follow `tar`'s own unpack: the umask is applied and
/// setuid/setgid/sticky bits are dropped (linux-2); folders are created first and their modes and times set
/// last, deepest first, so a read-only folder listed before its contents does not block them. A mode change
/// the drive refuses is skipped, not fatal (fs-kinds-5). Any member whose path (or hard-link target) is
/// absolute or contains `..` makes the whole unpack fail, and `tar` itself refuses to write through a symlink
/// that leaves `dest`. A failure names its innermost cause.
pub fn unpack_tar_gz(tarball: &Path, dest: &Path, cancel: &CancelToken) -> Result<(), String> {
    unpack_tar_gz_with(tarball, dest, cancel, current_umask()).map(|_| ())
}

/// `unpack_tar_gz` with the umask chosen and a report of what was tolerated.
pub fn unpack_tar_gz_with(
    tarball: &Path,
    dest: &Path,
    cancel: &CancelToken,
    umask: u32,
) -> Result<UnpackReport, String> {
    let fail = |e: &(dyn std::error::Error + 'static)| {
        format!("Unpacking failed: {}{}", with_root_cause(e), plain_hint(e))
    };
    let file = fs::File::open(tarball).map_err(|e| fail(&e))?;
    let gz = flate2::read::GzDecoder::new(std::io::BufReader::new(file));
    let mut archive = tar::Archive::new(gz);
    // Not "preserve": that would keep setuid/setgid bits and ignore the umask.
    archive.set_preserve_permissions(false);
    archive.set_mask(umask & 0o777);
    archive.set_preserve_mtime(true);
    archive.set_unpack_xattrs(false);
    archive.set_overwrite(true);
    let mut report = UnpackReport::default();
    let mut folders = Vec::new();
    for entry in archive.entries().map_err(|e| fail(&e))? {
        check_cancel(cancel)?;
        let mut entry = entry.map_err(|e| fail(&e))?;
        let path = entry.path().map_err(|e| fail(&e))?.into_owned();
        if !path_is_safe(&path) {
            return Err(format!(
                "Unpacking failed: unsafe path in the archive ({})",
                path.display()
            ));
        }
        if entry.header().entry_type().is_hard_link() {
            if let Some(target) = entry.link_name().map_err(|e| fail(&e))? {
                if !path_is_safe(&target) {
                    return Err(format!(
                        "Unpacking failed: unsafe link in the archive ({})",
                        target.display()
                    ));
                }
            }
        }
        if entry.header().entry_type().is_dir() {
            folders.push((path, entry)); // modes and times come after everything inside
        } else {
            unpack_member(&mut entry, &path, dest, &mut report, &fail)?;
        }
    }
    // Deepest first: a folder's contents are done before the folder itself can become read-only.
    folders.sort_by(|a, b| {
        b.0.as_os_str()
            .as_encoded_bytes()
            .cmp(a.0.as_os_str().as_encoded_bytes())
    });
    for (path, mut entry) in folders {
        check_cancel(cancel)?;
        unpack_member(&mut entry, &path, dest, &mut report, &fail)?;
    }
    Ok(report)
}

fn unpack_member<R: Read>(
    entry: &mut tar::Entry<'_, R>,
    path: &Path,
    dest: &Path,
    report: &mut UnpackReport,
    fail: &dyn Fn(&(dyn std::error::Error + 'static)) -> String,
) -> Result<(), String> {
    match entry.unpack_in(dest) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "Unpacking failed: unsafe path in the archive ({})",
            path.display()
        )),
        Err(e) if is_refused_chmod(&e) => {
            report.modes_refused += 1;
            Ok(())
        }
        Err(e) => Err(fail(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_github_agent_uses_the_shared_certificate_roots() {
        let shared = wslauncher_core::net::platform_tls();
        for timeout in [Some(Duration::from_secs(5)), None] {
            let a = agent(&ProtonSource::default(), timeout);
            assert_eq!(
                std::mem::discriminant(a.config().tls_config().root_certs()),
                std::mem::discriminant(shared.root_certs())
            );
        }
    }

    fn make_proton(dir: &Path, version: Option<&str>) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("proton"), "#!/bin/sh\n").unwrap();
        if let Some(v) = version {
            fs::write(dir.join("version"), v).unwrap();
        }
    }

    struct Tree {
        _tmp: tempfile::TempDir,
        data: PathBuf,
        dirs: ProtonDirs,
    }

    fn tree() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let home = tmp.path().join("home");
        let system = tmp.path().join("usr-share-steam");
        fs::create_dir_all(&data).unwrap();
        let dirs = ProtonDirs::for_home(&data, &home, &system);
        Tree {
            _tmp: tmp,
            data,
            dirs,
        }
    }

    #[test]
    fn discovery_roots_labels_and_sort_order() {
        let t = tree();
        make_proton(
            &t.dirs.downloaded.join("GE-Proton11-19-x86_64"),
            Some("1800000000 GE-Proton11-19"),
        );
        make_proton(
            &t.dirs.steam_compat.join("GE-Proton10-34"),
            Some("1700000000 GE-Proton10-34"),
        );
        make_proton(
            &t.dirs.steam_compat.join("Proton-CachyOS Latest"),
            Some("1900000000 proton-cachyos-10"),
        );
        make_proton(&t.dirs.system_compat.join("proton-sys"), None);
        make_proton(
            &t.dirs.steam_common.join("Proton 9.0"),
            Some("1600000000 proton-9.0-4"),
        );
        // not Protons: no `proton` file, a plain file in the root
        fs::create_dir_all(t.dirs.steam_compat.join("Empty")).unwrap();
        fs::write(t.dirs.steam_compat.join("stray.txt"), "x").unwrap();

        let found = find_protons_checked(&t.dirs, |_| false);
        let labels: Vec<&str> = found.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Proton-CachyOS Latest (proton-cachyos-10)",
                "GE-Proton11-19-x86_64 (GE-Proton11-19) \u{2014} downloaded",
                "GE-Proton10-34",
                "Proton 9.0 (proton-9.0-4)",
                "proton-sys", // stamp 0 goes last; temp tree is not under /usr/, so no system suffix
            ]
        );
        assert!(found[0].path.ends_with("Proton-CachyOS Latest"));
    }

    #[test]
    fn same_stamp_sorts_by_label_ignoring_case_and_duplicates_collapse() {
        let t = tree();
        make_proton(&t.dirs.steam_compat.join("beta"), Some("100 beta"));
        make_proton(&t.dirs.steam_compat.join("Alpha"), Some("100 Alpha"));
        make_proton(&t.dirs.steam_compat.join("charlie"), Some("100 charlie"));
        // the same folder reachable twice (two roots that are the same place)
        let mut dirs = t.dirs.clone();
        dirs.steam_common = dirs.steam_compat.clone();
        let found = find_protons_checked(&dirs, |_| false);
        let labels: Vec<&str> = found.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["Alpha", "beta", "charlie"]);
    }

    #[test]
    fn unreadable_or_missing_roots_are_skipped() {
        let t = tree();
        assert!(find_protons_checked(&t.dirs, |_| false).is_empty());
    }

    #[test]
    fn labels_follow_the_c_sharp_rules() {
        // version equal to the folder name (case-insensitive): name only
        assert_eq!(
            proton_label("/h/x/GE-Proton10-1", Some("ge-proton10-1"), "/data/protons"),
            "GE-Proton10-1"
        );
        assert_eq!(
            proton_label("/h/x/GE-Proton10-1", Some("other"), "/data/protons"),
            "GE-Proton10-1 (other)"
        );
        assert_eq!(
            proton_label(
                "/usr/share/steam/compatibilitytools.d/p",
                None,
                "/data/protons"
            ),
            "p \u{2014} system"
        );
        assert_eq!(
            proton_label("/data/protons/p", None, "/data/protons"),
            "p \u{2014} downloaded"
        );
        assert_eq!(proton_label("/data/protonsX/p", None, "/data/protons"), "p");
    }

    #[test]
    fn version_file_parsing() {
        let t = tree();
        let d = t.data.join("v");
        make_proton(&d, Some("1795427215 GE-Proton11-14\n"));
        assert_eq!(
            read_version_file(&d),
            (1795427215, Some("GE-Proton11-14".to_string()))
        );
        make_proton(&d, Some("garbage here"));
        assert_eq!(read_version_file(&d), (0, Some("here".to_string())));
        make_proton(&d, Some("42"));
        assert_eq!(read_version_file(&d), (42, None));
        fs::remove_file(d.join("version")).unwrap();
        assert_eq!(read_version_file(&d), (0, None));
    }

    fn opt(path: &Path, label: &str) -> ProtonOption {
        ProtonOption {
            path: path.to_string_lossy().into_owned(),
            label: label.to_string(),
        }
    }

    #[test]
    fn resolve_saved_choice_must_still_exist_and_never_falls_back() {
        let t = tree();
        let a = t.dirs.steam_compat.join("A");
        make_proton(&a, None);
        let opts = vec![opt(&a, "A")];
        let saved = a.to_string_lossy().into_owned();
        assert_eq!(resolve_proton(&saved, &opts).unwrap().path, saved);
        // a saved folder that is gone: None, even though an automatic choice exists
        let gone = t.data.join("gone").to_string_lossy().into_owned();
        assert!(resolve_proton(&gone, &opts).is_none());
        // a saved folder that exists but is not in the list (custom path) is still valid
        let custom = t.data.join("custom");
        make_proton(&custom, None);
        let r = resolve_proton(&custom.to_string_lossy(), &opts).unwrap();
        assert_eq!(r.label, "custom");
        // blank (whitespace) means automatic
        assert_eq!(resolve_proton("  ", &opts).unwrap().path, saved);
    }

    #[test]
    fn resolve_automatic_prefers_downloaded_then_cachyos_then_first() {
        let t = tree();
        make_proton(
            &t.dirs.steam_compat.join("GE-Proton9-1"),
            Some("900 GE-Proton9-1"),
        );
        make_proton(
            &t.dirs.steam_compat.join("Proton-CachyOS Latest"),
            Some("100 x"),
        );
        let opts = find_protons_checked(&t.dirs, |_| false);
        // newest first overall: GE-Proton9-1; cachyos is preferred over "first"
        assert_eq!(
            resolve_proton_in("", &opts, &t.data).unwrap().label,
            "Proton-CachyOS Latest (x)"
        );
        // a downloaded one beats both, even when older
        make_proton(
            &t.dirs.downloaded.join("GE-Proton1-1"),
            Some("1 GE-Proton1-1"),
        );
        let opts = find_protons_checked(&t.dirs, |_| false);
        let r = resolve_proton_in("", &opts, &t.data).unwrap();
        assert!(r.path.ends_with("protons/GE-Proton1-1"), "{r:?}");
        // the label-based variant agrees
        assert_eq!(resolve_proton("", &opts).unwrap().path, r.path);
        // no cachyos, nothing downloaded: first (newest)
        let t2 = tree();
        make_proton(&t2.dirs.steam_compat.join("Old"), Some("1 Old"));
        make_proton(&t2.dirs.steam_compat.join("New"), Some("2 New"));
        let r =
            resolve_proton_in("", &find_protons_checked(&t2.dirs, |_| false), &t2.data).unwrap();
        assert_eq!(r.label, "New");
        assert!(resolve_proton_in("", &[], &t2.data).is_none());
    }

    // ---- release JSON ---------------------------------------------------------------------------------

    fn asset(name: &str, url: &str, size: u64) -> serde_json::Value {
        serde_json::json!({"name": name, "browser_download_url": url, "size": size})
    }

    fn gh(tag: &str, file: &str) -> String {
        format!(
            "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/{tag}/{file}"
        )
    }

    fn canned() -> String {
        let new = "GE-Proton11-19";
        let old = "GE-Proton10-34";
        serde_json::json!([
            { "tag_name": new, "draft": false, "prerelease": false, "assets": [
                asset("GE-Proton11-19-aarch64.tar.gz", &gh(new, "GE-Proton11-19-aarch64.tar.gz"), 5),
                asset("GE-Proton11-19-x86_64.tar.gz", &gh(new, "GE-Proton11-19-x86_64.tar.gz"), 524_288_000),
                asset("GE-Proton11-19-x86_64.sha512sum", &gh(new, "GE-Proton11-19-x86_64.sha512sum"), 200),
            ]},
            { "tag_name": "GE-Proton11-20", "draft": true, "assets": [] },
            { "tag_name": "GE-Proton11-21", "prerelease": true, "assets": [] },
            { "tag_name": "Other-1", "assets": [] },
            { "tag_name": "GE-Proton bad name", "assets": [] },
            { "tag_name": "GE-Proton11-18", "assets": [
                asset("GE-Proton11-18-x86_64.tar.gz", &gh("GE-Proton11-18", "GE-Proton11-18-x86_64.tar.gz"), 1)
            ]}, // no sha512sum
            { "tag_name": "GE-Proton11-17", "assets": [
                asset("GE-Proton11-17-x86_64.tar.gz", "https://evil.example.com/a.tar.gz", 1),
                asset("GE-Proton11-17-x86_64.sha512sum", &gh("GE-Proton11-17", "GE-Proton11-17-x86_64.sha512sum"), 1),
            ]}, // not github.com: dropped
            { "tag_name": "GE-Proton11-16", "assets": [
                asset("GE-Proton11-16-x86_64.tar.gz", "http://github.com/a.tar.gz", 1),
                asset("GE-Proton11-16-x86_64.sha512sum", "http://github.com/a.sha512sum", 1),
            ]}, // http, not https: dropped
            { "tag_name": old, "assets": [
                asset("GE-Proton10-34.tar.gz", &gh(old, "GE-Proton10-34.tar.gz"), 1_572_864_000),
                asset("GE-Proton10-34.sha512sum", &gh(old, "GE-Proton10-34.sha512sum"), 150),
            ]}, // the old plain name
            "not an object",
        ])
        .to_string()
    }

    #[test]
    fn release_json_is_filtered_like_the_c_sharp() {
        let list = parse_releases(&canned(), true).unwrap();
        let summary: Vec<(&str, &str, u32)> = list
            .iter()
            .map(|r| (r.tag.as_str(), r.folder.as_str(), r.mb()))
            .collect();
        assert_eq!(
            summary,
            [
                ("GE-Proton11-19", "GE-Proton11-19-x86_64", 500),
                ("GE-Proton10-34", "GE-Proton10-34", 1500)
            ]
        );
        assert!(list[0].tar_url.ends_with("GE-Proton11-19-x86_64.tar.gz"));
        assert!(list[0].sha_url.ends_with("GE-Proton11-19-x86_64.sha512sum"));
        assert_eq!(
            list[1].to_model(),
            ProtonRelease {
                tag: "GE-Proton10-34".into(),
                mb: 1500
            }
        );
    }

    #[test]
    fn release_json_errors_are_reported() {
        assert!(parse_releases("{ nope", true).is_err());
        assert!(parse_releases("{\"message\": \"rate limit\"}", true).is_err());
        assert_eq!(parse_releases("[]", true).unwrap(), vec![]);
    }

    #[test]
    fn plain_name_is_used_when_the_x86_64_assets_are_missing_and_x86_64_wins_when_both_exist() {
        let both = serde_json::json!([{ "tag_name": "GE-Proton9-9", "assets": [
            asset("GE-Proton9-9.tar.gz", &gh("GE-Proton9-9", "GE-Proton9-9.tar.gz"), 1),
            asset("GE-Proton9-9.sha512sum", &gh("GE-Proton9-9", "GE-Proton9-9.sha512sum"), 1),
            asset("GE-Proton9-9-x86_64.tar.gz", &gh("GE-Proton9-9", "GE-Proton9-9-x86_64.tar.gz"), 1),
            asset("GE-Proton9-9-x86_64.sha512sum", &gh("GE-Proton9-9", "GE-Proton9-9-x86_64.sha512sum"), 1),
        ]}])
        .to_string();
        assert_eq!(
            parse_releases(&both, true).unwrap()[0].folder,
            "GE-Proton9-9-x86_64"
        );
    }

    #[test]
    fn installed_releases_are_filtered_out_of_the_menu() {
        let all = parse_releases(&canned(), true).unwrap();
        let t = tree();
        make_proton(&t.dirs.downloaded.join("GE-Proton11-19-x86_64"), None);
        // the same folder name under Steam does NOT count (the C# only looks in data/protons)
        make_proton(&t.dirs.steam_compat.join("GE-Proton10-34"), None);
        let installed = find_protons_checked(&t.dirs, |_| false);
        let left = not_installed(&all, &installed);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].tag, "GE-Proton10-34");
        assert!(all[0].is_installed(&t.data));
        assert!(!all[1].is_installed(&t.data));
    }

    // ---- stand-in server ------------------------------------------------------------------------------

    type Hits = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;
    type Routes = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

    struct Server {
        port: u16,
        routes: Routes,
        stop: Arc<AtomicBool>,
        hits: Hits,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Server {
        fn start() -> Server {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let routes: Routes = Arc::new(Mutex::new(HashMap::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let hits = Arc::new(Mutex::new(Vec::new()));
            let (r, s, h) = (routes.clone(), stop.clone(), hits.clone());
            let handle = std::thread::spawn(move || {
                for conn in listener.incoming() {
                    if s.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    let (r, h) = (r.clone(), h.clone());
                    std::thread::spawn(move || serve(conn, r, h));
                }
            });
            Server {
                port,
                routes,
                stop,
                hits,
                handle: Some(handle),
            }
        }
        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }
        fn route(&self, path: &str, status: u16, body: Vec<u8>) {
            self.routes
                .lock()
                .unwrap()
                .insert(path.to_string(), (status, body));
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn serve(conn: TcpStream, routes: Routes, hits: Hits) {
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut headers = Vec::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                break;
            }
            if let Some((k, v)) = h.trim_end().split_once(':') {
                headers.push((k.to_lowercase(), v.trim().to_string()));
            }
        }
        hits.lock().unwrap().push((path.clone(), headers));
        let (status, body) = routes
            .lock()
            .unwrap()
            .get(&path)
            .cloned()
            .unwrap_or((404, b"nope".to_vec()));
        let mut conn = conn;
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = conn.write_all(head.as_bytes());
        let _ = conn.write_all(&body);
        let _ = conn.flush();
    }

    /// A drive that allows everything and is roomy: the data folder is used in place, nothing is noexec.
    fn open_drive() -> DriveChecks {
        DriveChecks {
            storage: Arc::new(Storage::in_place),
            noexec: Arc::new(|_| false),
            free_bytes: Arc::new(|_| None),
        }
    }

    fn local_source(server: &Server) -> ProtonSource {
        ProtonSource {
            releases_url: server.url("/releases"),
            github_only: false,
            list_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(5),
            drive: open_drive(),
            ..ProtonSource::default()
        }
    }

    // ---- tarballs -------------------------------------------------------------------------------------

    fn sample_tarball(folder: &str, with_proton: bool) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_mode(0o755);
        dir.set_size(0);
        dir.set_mtime(1_700_000_000);
        b.append_data(&mut dir, format!("{folder}/"), std::io::empty())
            .unwrap();
        if with_proton {
            let body = b"#!/bin/sh\necho proton\n";
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o755);
            h.set_mtime(1_700_000_000);
            b.append_data(&mut h, format!("{folder}/proton"), &body[..])
                .unwrap();
        }
        let data = b"hello";
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(1_700_000_000);
        b.append_data(&mut h, format!("{folder}/files/data.txt"), &data[..])
            .unwrap();
        let mut l = tar::Header::new_gnu();
        l.set_entry_type(tar::EntryType::Symlink);
        l.set_size(0);
        l.set_mode(0o777);
        b.append_link(&mut l, format!("{folder}/link"), "files/data.txt")
            .unwrap();
        b.into_inner().unwrap().finish().unwrap()
    }

    fn raw_entry(name: &[u8], kind: u8, link: &[u8], body: &[u8]) -> Vec<u8> {
        let mut h = tar::Header::new_gnu();
        {
            let g = h.as_gnu_mut().unwrap();
            g.name[..name.len()].copy_from_slice(name);
            g.linkname[..link.len()].copy_from_slice(link);
        }
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.as_old_mut().linkflag[0] = kind;
        h.set_cksum();
        let mut out = h.as_bytes().to_vec();
        out.extend_from_slice(body);
        out.resize(out.len().div_ceil(512) * 512, 0);
        out
    }

    fn gz(mut raw: Vec<u8>) -> Vec<u8> {
        raw.extend_from_slice(&[0u8; 1024]);
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(&raw).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn extraction_keeps_exec_bit_symlinks_and_mtime() {
        let t = tree();
        let tarball = t.data.join("a.tar.gz");
        fs::write(&tarball, sample_tarball("GE-Proton9-9", true)).unwrap();
        let out = t.data.join("out");
        fs::create_dir_all(&out).unwrap();
        unpack_tar_gz(&tarball, &out, &CancelToken::new()).unwrap();
        let proton = out.join("GE-Proton9-9/proton");
        assert_eq!(
            fs::metadata(&proton).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::read_to_string(out.join("GE-Proton9-9/files/data.txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            fs::read_link(out.join("GE-Proton9-9/link")).unwrap(),
            Path::new("files/data.txt")
        );
        let mtime = fs::metadata(&proton).unwrap().modified().unwrap();
        assert_eq!(
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            1_700_000_000
        );
    }

    #[test]
    fn extraction_rejects_path_traversal_and_absolute_paths() {
        let t = tree();
        let out = t.data.join("out");
        fs::create_dir_all(&out).unwrap();
        for (name, kind, link) in [
            (&b"../evil.txt"[..], b'0', &b""[..]),
            (b"ok/../../evil.txt", b'0', b""),
            (b"/abs/evil.txt", b'0', b""),
            (b"ok/hard", b'1', b"../../etc/passwd"),
        ] {
            let tarball = t.data.join("bad.tar.gz");
            fs::write(&tarball, gz(raw_entry(name, kind, link, b"pwned"))).unwrap();
            let err = unpack_tar_gz(&tarball, &out, &CancelToken::new()).unwrap_err();
            assert!(
                err.starts_with("Unpacking failed: unsafe"),
                "{name:?}: {err}"
            );
        }
        assert!(!t.data.join("evil.txt").exists());
        assert!(!Path::new("/abs/evil.txt").exists());
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            0,
            "nothing may be written"
        );
    }

    #[test]
    fn extraction_refuses_to_write_through_an_escaping_symlink() {
        let t = tree();
        let out = t.data.join("out");
        fs::create_dir_all(&out).unwrap();
        let outside = t.data.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let mut raw = raw_entry(b"x", b'2', outside.to_string_lossy().as_bytes(), b"");
        raw.extend(raw_entry(b"x/evil.txt", b'0', b"", b"pwned"));
        let tarball = t.data.join("sym.tar.gz");
        fs::write(&tarball, gz(raw)).unwrap();
        let err = unpack_tar_gz(&tarball, &out, &CancelToken::new()).unwrap_err();
        assert!(err.starts_with("Unpacking failed"), "{err}");
        assert!(!outside.join("evil.txt").exists());
    }

    #[test]
    fn extraction_stops_on_cancel_and_on_a_corrupt_archive() {
        let t = tree();
        let out = t.data.join("out");
        fs::create_dir_all(&out).unwrap();
        let tarball = t.data.join("a.tar.gz");
        fs::write(&tarball, sample_tarball("P", true)).unwrap();
        let c = CancelToken::new();
        c.cancel();
        assert_eq!(unpack_tar_gz(&tarball, &out, &c).unwrap_err(), CANCELLED);
        fs::write(&tarball, b"this is not gzip").unwrap();
        assert!(unpack_tar_gz(&tarball, &out, &CancelToken::new())
            .unwrap_err()
            .starts_with("Unpacking failed"));
    }

    // ---- the whole download, against the stand-in server ----------------------------------------------

    fn sha512_hex(data: &[u8]) -> String {
        hex(&Sha512::digest(data))
    }

    fn release_for(server: &Server, folder: &str, tag: &str, tar: &[u8]) -> Release {
        server.route(&format!("/{folder}.tar.gz"), 200, tar.to_vec());
        server.route(
            &format!("/{folder}.sha512sum"),
            200,
            format!("{}  {folder}.tar.gz\n", sha512_hex(tar)).into_bytes(),
        );
        Release {
            tag: tag.to_string(),
            folder: folder.to_string(),
            tar_url: server.url(&format!("/{folder}.tar.gz")),
            sha_url: server.url(&format!("/{folder}.sha512sum")),
            size: tar.len() as u64,
        }
    }

    fn leftovers(data: &Path) -> Vec<String> {
        fs::read_dir(protons_root(data))
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn install_downloads_verifies_unpacks_and_moves_into_place() {
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let seen = Mutex::new(Vec::<(f64, String)>::new());
        let dir = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|p, l| seen.lock().unwrap().push((p, l.to_string())),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(dir, protons_root(&t.data).join("GE-Proton9-9"));
        assert!(dir.join("proton").is_file());
        assert_eq!(
            leftovers(&t.data),
            ["GE-Proton9-9"],
            "no .download-* folder may remain"
        );
        let seen = seen.into_inner().unwrap();
        assert_eq!(
            seen[seen.len() - 2],
            (92.0, "Unpacking GE-Proton9-9\u{2026}".to_string())
        );
        assert_eq!(
            seen[seen.len() - 1],
            (100.0, "GE-Proton9-9 is ready.".to_string())
        );
        // the user agent went out
        let hits = server.hits.lock().unwrap();
        assert!(
            hits.iter()
                .all(|(_, h)| h.iter().any(|(k, v)| k == "user-agent" && v == USER_AGENT)),
            "{hits:?}"
        );
        drop(hits);
        // already installed: returned at once, no new download
        let before = server.hits.lock().unwrap().len();
        install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(server.hits.lock().unwrap().len(), before);
    }

    #[test]
    fn checksum_mismatch_leaves_no_folder_and_no_work_dir() {
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        server.route(
            "/GE-Proton9-9.sha512sum",
            200,
            format!("{}  x\n", "0".repeat(128)).into_bytes(),
        );
        let err = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap_err();
        assert_eq!(
            err,
            "GE-Proton9-9 failed its checksum check, so it was not used. Try again."
        );
        assert!(leftovers(&t.data).is_empty(), "{:?}", leftovers(&t.data));
    }

    #[test]
    fn bad_checksum_file_and_http_errors_and_missing_proton() {
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        server.route("/GE-Proton9-9.sha512sum", 200, b"short".to_vec());
        let src = local_source(&server);
        assert_eq!(
            install_release(&src, &release, &t.data, &|_, _| {}, &CancelToken::new()).unwrap_err(),
            "The release's checksum file could not be read."
        );
        server.route("/GE-Proton9-9.sha512sum", 404, b"".to_vec());
        let err =
            install_release(&src, &release, &t.data, &|_, _| {}, &CancelToken::new()).unwrap_err();
        assert!(err.contains("404"), "{err}");
        // an archive without `proton` in it
        let bare = sample_tarball("GE-Proton8-8", false);
        let r2 = release_for(&server, "GE-Proton8-8", "GE-Proton8-8", &bare);
        assert_eq!(
            install_release(&src, &r2, &t.data, &|_, _| {}, &CancelToken::new()).unwrap_err(),
            "GE-Proton8-8 did not contain a Proton."
        );
        assert!(leftovers(&t.data).is_empty(), "{:?}", leftovers(&t.data));
    }

    #[test]
    fn cancel_before_and_during_the_download_cleans_up() {
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let c = CancelToken::new();
        c.cancel();
        assert_eq!(
            install_release(&local_source(&server), &release, &t.data, &|_, _| {}, &c).unwrap_err(),
            CANCELLED
        );
        assert!(leftovers(&t.data).is_empty());
        // cancelled while the tarball is being unpacked: progress(92) is called right before, so cancel there
        let c = CancelToken::new();
        let c2 = c.clone();
        let err = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &move |p, _| {
                if p >= 92.0 {
                    c2.cancel()
                }
            },
            &c,
        )
        .unwrap_err();
        assert_eq!(err, CANCELLED);
        assert!(leftovers(&t.data).is_empty(), "{:?}", leftovers(&t.data));
    }

    #[test]
    fn a_hostile_archive_is_rejected_end_to_end() {
        let t = tree();
        let server = Server::start();
        let evil = gz(raw_entry(b"../escape.txt", b'0', b"", b"pwned"));
        let release = release_for(&server, "GE-Proton7-7", "GE-Proton7-7", &evil);
        let err = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap_err();
        assert!(err.starts_with("Unpacking failed: unsafe"), "{err}");
        assert!(!protons_root(&t.data).join("escape.txt").exists());
        assert!(!t.data.join("escape.txt").exists());
        assert!(leftovers(&t.data).is_empty());
    }

    #[test]
    fn unsafe_names_are_refused() {
        let t = tree();
        let r = Release {
            tag: "GE-Proton1".into(),
            folder: "../x".into(),
            tar_url: "http://127.0.0.1:1/a".into(),
            sha_url: "http://127.0.0.1:1/b".into(),
            size: 1,
        };
        assert!(install_release(
            &ProtonSource::default(),
            &r,
            &t.data,
            &|_, _| {},
            &CancelToken::new()
        )
        .is_err());
    }

    #[test]
    fn listing_and_tag_lookup_through_the_stand_in_server() {
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let json = serde_json::json!([
            { "tag_name": "GE-Proton9-9", "assets": [
                asset("GE-Proton9-9.tar.gz", &release.tar_url, tar.len() as u64),
                asset("GE-Proton9-9.sha512sum", &release.sha_url, 10),
            ]},
        ]);
        server.route("/releases", 200, json.to_string().into_bytes());
        let src = local_source(&server);
        let list = list_releases_in(&src, &CancelToken::new()).unwrap();
        assert_eq!(list.len(), 1);
        assert!(server
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|(p, h)| p == "/releases"
                && h.iter()
                    .any(|(k, v)| k == "accept" && v == "application/vnd.github+json")));
        // by tag, and "" = newest
        let dir = download_and_install_with(
            &src,
            "GE-Proton9-9",
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap();
        assert!(dir.join("proton").is_file());
        assert!(
            download_and_install_with(&src, "", &t.data, &|_, _| {}, &CancelToken::new()).is_ok()
        );
        assert_eq!(
            download_and_install_with(
                &src,
                "GE-Proton1-1",
                &t.data,
                &|_, _| {},
                &CancelToken::new()
            )
            .unwrap_err(),
            "GE-Proton1-1 is not in the release list."
        );
        // error statuses carry the C# wording; an empty list says so
        server.route("/releases", 403, b"{}".to_vec());
        assert_eq!(
            list_releases_in(&src, &CancelToken::new()).unwrap_err(),
            "Response status code does not indicate success: 403 (Forbidden)."
        );
        server.route("/releases", 200, b"[]".to_vec());
        assert_eq!(
            download_and_install_with(&src, "", &t.data, &|_, _| {}, &CancelToken::new())
                .unwrap_err(),
            "No GE-Proton release was found."
        );
    }

    #[test]
    fn github_host_rule() {
        assert!(is_github("https://github.com/a/b"));
        assert!(!is_github("http://github.com/a/b"));
        assert!(!is_github("https://github.com.evil.com/a"));
        assert!(!is_github("https://api.github.com/a"));
        assert!(!is_github("not a url"));
        assert!(is_safe_name("GE-Proton11-19_x.y") && !is_safe_name("a b") && !is_safe_name("a/b"));
    }

    // ---- audit batch 1: drive checks, unpack modes and error causes ---------------------------------------

    fn is_root() -> bool {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() == 0 }
    }

    /// A tarball of hand-made members: (path, kind, mode, body).
    fn tarball_of(members: &[(&str, tar::EntryType, u32, &[u8])]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (path, kind, mode, body) in members {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*kind);
            h.set_mode(*mode);
            h.set_size(body.len() as u64);
            h.set_mtime(1_700_000_000);
            b.append_data(&mut h, path, *body).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn unpack_bytes(t: &Tree, bytes: &[u8], umask: u32) -> (PathBuf, Result<UnpackReport, String>) {
        let tarball = t.data.join("m.tar.gz");
        fs::write(&tarball, bytes).unwrap();
        let out = t.data.join("out");
        fs::create_dir_all(&out).unwrap();
        let r = unpack_tar_gz_with(&tarball, &out, &CancelToken::new(), umask);
        (out, r)
    }

    fn mode_of(p: &Path) -> u32 {
        fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn a_read_only_folder_listed_before_its_contents_does_not_break_the_unpack() {
        // linux-2: the folder entry comes first and is 0555; its file must still be written, and the
        // folder ends up 0555 afterwards.
        let t = tree();
        let bytes = tarball_of(&[
            ("P/", tar::EntryType::Directory, 0o555, b""),
            ("P/sub/", tar::EntryType::Directory, 0o555, b""),
            ("P/sub/file", tar::EntryType::Regular, 0o644, b"x"),
        ]);
        let (out, r) = unpack_bytes(&t, &bytes, 0o022);
        let restore = || {
            for d in ["P/sub", "P"] {
                let _ = fs::set_permissions(out.join(d), fs::Permissions::from_mode(0o755));
            }
        };
        let result = std::panic::catch_unwind(|| {
            assert_eq!(r.unwrap(), UnpackReport::default());
            assert_eq!(fs::read_to_string(out.join("P/sub/file")).unwrap(), "x");
            assert_eq!(mode_of(&out.join("P")), 0o555);
            assert_eq!(mode_of(&out.join("P/sub")), 0o555);
        });
        restore();
        result.unwrap();
    }

    #[test]
    fn setuid_setgid_and_sticky_bits_are_dropped_and_the_umask_is_applied() {
        let t = tree();
        let bytes = tarball_of(&[
            ("P/", tar::EntryType::Directory, 0o755, b""),
            ("P/suid", tar::EntryType::Regular, 0o4755, b"x"),
            ("P/sgid", tar::EntryType::Regular, 0o2755, b"x"),
            ("P/open", tar::EntryType::Regular, 0o666, b"x"),
        ]);
        let (out, r) = unpack_bytes(&t, &bytes, 0o022);
        r.unwrap();
        assert_eq!(mode_of(&out.join("P/suid")), 0o755, "setuid is gone");
        assert_eq!(mode_of(&out.join("P/sgid")), 0o755, "setgid is gone");
        assert_eq!(mode_of(&out.join("P/open")), 0o644, "umask 022 applied");

        let t2 = tree();
        let (out2, r) = unpack_bytes(&t2, &bytes, 0o077);
        r.unwrap();
        assert_eq!(mode_of(&out2.join("P/suid")), 0o700);
        assert_eq!(mode_of(&out2.join("P/open")), 0o600);
        assert_eq!(mode_of(&out2.join("P")), 0o700);
    }

    #[test]
    fn the_process_umask_is_read_without_changing_it() {
        // A child process inherits our umask and prints it, so nothing here calls umask(2): changing it, even
        // for an instant, would give files that other test threads create a different mode.
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg("umask")
            .output()
            .expect("sh runs");
        let text = String::from_utf8(out.stdout).unwrap();
        let expect = u32::from_str_radix(text.trim(), 8).unwrap();
        assert_eq!(current_umask(), expect & 0o777);
    }

    #[test]
    fn a_refused_mode_change_is_tolerated_not_fatal() {
        // fs-kinds-5: chmod on /proc/self/task is refused with EPERM, which is what a FAT/exFAT drive the player
        // does not own answers to every chmod. The member is a folder that already exists there.
        let tmp = tempfile::tempdir().unwrap();
        let tarball = tmp.path().join("m.tar.gz");
        fs::write(
            &tarball,
            tarball_of(&[("task/", tar::EntryType::Directory, 0o755, b"")]),
        )
        .unwrap();
        let report = unpack_tar_gz_with(
            &tarball,
            Path::new("/proc/self"),
            &CancelToken::new(),
            0o022,
        )
        .unwrap();
        assert_eq!(report.modes_refused, 1);
    }

    #[test]
    fn an_unpack_failure_names_its_innermost_cause() {
        // linux-1: the tar crate's own text is only "failed to unpack `<path>`".
        if is_root() {
            return; // root ignores folder modes
        }
        let t = tree();
        let tarball = t.data.join("m.tar.gz");
        fs::write(
            &tarball,
            tarball_of(&[("file", tar::EntryType::Regular, 0o644, b"x")]),
        )
        .unwrap();
        let out = t.data.join("locked");
        fs::create_dir_all(&out).unwrap();
        fs::set_permissions(&out, fs::Permissions::from_mode(0o555)).unwrap();
        let err = unpack_tar_gz(&tarball, &out, &CancelToken::new()).unwrap_err();
        fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            err.starts_with("Unpacking failed: failed to unpack"),
            "{err}"
        );
        // the real cause stays in the text, followed by one plain sentence
        assert!(err.contains("Permission denied (os error 13)"), "{err}");
        assert!(
            err.ends_with("The folder does not allow writing: check its permissions or choose another data folder."),
            "{err}"
        );
    }

    #[test]
    fn a_full_drive_gets_its_plain_sentence_and_other_causes_none() {
        let full = std::io::Error::from_raw_os_error(libc::ENOSPC);
        assert!(plain_hint(&full).contains("drive is full"));
        let other = std::io::Error::from_raw_os_error(libc::ENOENT);
        assert_eq!(plain_hint(&other), "");
        let plain = std::io::Error::other("no system code");
        assert_eq!(plain_hint(&plain), "");
    }

    #[test]
    fn root_cause_is_added_once_and_never_repeated() {
        let io = std::io::Error::from_raw_os_error(libc::ENOSPC);
        assert_eq!(
            with_root_cause(&io),
            "No space left on device (os error 28)",
            "a single error is not doubled"
        );
        #[derive(Debug)]
        struct Outer(std::io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("failed to unpack `x`")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        assert_eq!(
            with_root_cause(&Outer(std::io::Error::from_raw_os_error(libc::ENOSPC))),
            "failed to unpack `x`: No space left on device (os error 28)"
        );
    }

    #[test]
    fn builds_on_a_noexec_drive_are_labelled_and_never_picked_on_their_own() {
        // fs-kinds-6
        let t = tree();
        make_proton(
            &t.dirs.downloaded.join("GE-Proton11-19-x86_64"),
            Some("1800000000 GE-Proton11-19"),
        );
        make_proton(
            &t.dirs.steam_compat.join("Proton-Works"),
            Some("1700000000 Proton-Works"),
        );
        let blocked = t.dirs.downloaded.clone();
        let opts = find_protons_checked(&t.dirs, |p| p.starts_with(&blocked));
        let labels: Vec<&str> = opts.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "GE-Proton11-19-x86_64 (GE-Proton11-19) \u{2014} downloaded \u{2014} cannot run, drive is noexec",
                "Proton-Works"
            ]
        );
        // the newest build, and the "downloaded wins" rule, would pick the blocked one: it is skipped
        let r = resolve_proton_in("", &opts, &t.data).unwrap();
        assert_eq!(r.label, "Proton-Works");
        // the player's own saved choice is respected as it is
        let saved = opts[0].path.clone();
        assert_eq!(
            resolve_proton_in(&saved, &opts, &t.data).unwrap().path,
            saved
        );
        // nothing else to pick: no Proton, so the controller falls back to its "download" path
        assert!(resolve_proton_in("", &opts[..1], &t.data).is_none());
        // a blocked download still counts as installed for the release menu
        let all = vec![Release {
            tag: "GE-Proton11-19".into(),
            folder: "GE-Proton11-19-x86_64".into(),
            tar_url: String::new(),
            sha_url: String::new(),
            size: 1,
        }];
        assert!(not_installed(&all, &opts).is_empty());
    }

    #[test]
    fn protons_left_in_the_data_folder_still_show_when_downloads_moved_to_the_fallback() {
        let t = tree();
        let fallback = t.data.join("fallback").join("protons");
        let mut dirs = t.dirs.clone();
        dirs.also_downloaded = vec![dirs.downloaded.clone()];
        dirs.downloaded = fallback.clone();
        make_proton(&fallback.join("New-1"), Some("200 New-1"));
        make_proton(&t.dirs.downloaded.join("Old-1"), Some("100 Old-1"));
        let opts = find_protons_checked(&dirs, |_| false);
        let labels: Vec<&str> = opts.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            ["New-1 \u{2014} downloaded", "Old-1 \u{2014} downloaded"]
        );
    }

    #[test]
    fn a_download_goes_to_the_fallback_folder_when_the_data_folder_refuses_symlinks() {
        // fs-kinds-1/4
        let t = tree();
        let fallback = t.data.join("per-user");
        let fb = fallback.clone();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let mut source = local_source(&server);
        source.drive.storage = Arc::new(move |_| Storage {
            root: fb.clone(),
            notice: Some("refused".into()),
        });
        let dir =
            install_release(&source, &release, &t.data, &|_, _| {}, &CancelToken::new()).unwrap();
        assert_eq!(dir, fallback.join("protons").join("GE-Proton9-9"));
        assert!(dir.join("proton").is_file());
        assert!(
            !protons_root(&t.data).exists(),
            "nothing is put on the refusing drive"
        );
    }

    #[test]
    fn a_download_into_a_noexec_drive_is_refused_before_anything_is_fetched() {
        // fs-kinds-6
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let mut source = local_source(&server);
        source.drive.noexec = Arc::new(|_| true);
        let err = install_release(&source, &release, &t.data, &|_, _| {}, &CancelToken::new())
            .unwrap_err();
        assert!(
            err.contains("noexec") && err.contains("could never start"),
            "{err}"
        );
        assert!(
            server.hits.lock().unwrap().is_empty(),
            "nothing was downloaded"
        );
        assert!(!protons_root(&t.data).exists());
    }

    #[test]
    fn too_little_free_space_is_reported_before_the_download() {
        // linux-1 (optional part)
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let mut release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        release.size = 500 * 1_048_576;
        let mut source = local_source(&server);
        source.drive.free_bytes = Arc::new(|_| Some(300 * 1_048_576));
        let err = install_release(&source, &release, &t.data, &|_, _| {}, &CancelToken::new())
            .unwrap_err();
        assert!(
            err.starts_with("Not enough free space for GE-Proton9-9: about 2000 MB are needed"),
            "{err}"
        );
        assert!(err.contains("only 300 MB are free"), "{err}");
        assert!(server.hits.lock().unwrap().is_empty());
        // enough room: goes through
        source.drive.free_bytes = Arc::new(|_| Some(4000 * 1_048_576));
        assert!(
            install_release(&source, &release, &t.data, &|_, _| {}, &CancelToken::new()).is_ok()
        );
    }

    // ---- stale work folders, cached releases, slow download (batch 2) --------------------------------

    /// A `.download-<tag>` folder as an interrupted download leaves it: a part file and, from this version
    /// on, a lock file nobody holds any more.
    fn leave_work_dir(root: &Path, tag: &str, with_lock: bool) -> PathBuf {
        let dir = root.join(format!(".download-{tag}"));
        fs::create_dir_all(dir.join("x")).unwrap();
        fs::write(dir.join(format!("{tag}.tar.gz")), vec![0u8; 4096]).unwrap();
        if with_lock {
            fs::write(dir.join(LOCK_NAME), b"").unwrap();
        }
        dir
    }

    fn age(dir: &Path, secs: u64) {
        let f = fs::File::open(dir).unwrap();
        f.set_modified(std::time::SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn leftover_work_folders_are_removed_but_a_running_download_and_other_files_are_kept() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let dead = leave_work_dir(&root, "GE-Proton1-1", true); // owner gone: its lock is free
        let running = leave_work_dir(&root, "GE-Proton2-2", true);
        let held = fs::File::open(running.join(LOCK_NAME)).unwrap(); // another window's open lock
        assert!(try_lock(&held).unwrap());
        let fresh_lockless = leave_work_dir(&root, "GE-Proton3-3", false);
        let old_lockless = leave_work_dir(&root, "GE-Proton4-4", false);
        age(&old_lockless, 2 * 3600);
        let installed = root.join("GE-Proton9-9");
        fs::create_dir_all(&installed).unwrap();
        let stray_file = root.join(".download-file");
        fs::write(&stray_file, b"x").unwrap();
        let link_target = t.data.join("elsewhere");
        fs::create_dir_all(&link_target).unwrap();
        fs::write(link_target.join("keep.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(&link_target, root.join(".download-link")).unwrap();

        let n = clean_stale_downloads_in(&root, LOCKLESS_STALE_AFTER);
        assert_eq!(n, 2, "the dead one and the old lock-less one");
        assert!(!dead.exists() && !old_lockless.exists());
        assert!(
            running.exists(),
            "a download that is running is not touched"
        );
        assert!(
            fresh_lockless.exists(),
            "a recent lock-less folder might be running"
        );
        assert!(installed.exists() && stray_file.exists());
        assert!(
            link_target.join("keep.txt").exists(),
            "a link named like a work folder is not followed"
        );
        drop(held);
        assert_eq!(clean_stale_downloads_in(&root, LOCKLESS_STALE_AFTER), 1);
        assert!(!running.exists(), "once its lock is gone it is a leftover");
        assert_eq!(
            clean_stale_downloads_in(&t.data.join("missing"), Duration::ZERO),
            0
        );
    }

    #[test]
    fn a_download_clears_leftovers_of_earlier_ones_first() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        // an Exit that did not wait for a stalled read (process::exit skips the clean-up guard)
        let dead = leave_work_dir(&root, "GE-Proton1-1", true);
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap();
        assert!(!dead.exists());
        assert_eq!(leftovers(&t.data), ["GE-Proton9-9"]);
    }

    #[test]
    fn a_second_download_of_the_same_release_waits_instead_of_deleting_the_first() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let running = leave_work_dir(&root, "GE-Proton9-9", true);
        let other_window = fs::File::open(running.join(LOCK_NAME)).unwrap();
        assert!(try_lock(&other_window).unwrap());
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let before = server.hits.lock().unwrap().len();
        let err = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap_err();
        assert!(
            err.starts_with("Another WS Launcher window is already downloading GE-Proton9-9"),
            "{err}"
        );
        assert!(
            running.join("GE-Proton9-9.tar.gz").exists(),
            "the other download's files stay"
        );
        assert_eq!(
            server.hits.lock().unwrap().len(),
            before,
            "nothing was fetched"
        );
        // and once that window is gone, the same download goes through
        drop(other_window);
        install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(leftovers(&t.data), ["GE-Proton9-9"]);
    }

    #[test]
    fn a_running_download_holds_its_lock_and_a_finished_one_leaves_nothing() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let work = root.join(".download-GE-Proton5-5");
        {
            let w = WorkDir::create(work.clone(), "GE-Proton5-5").unwrap();
            assert!(w._lock.is_some(), "the lock is taken");
            let probe = fs::File::open(work.join(LOCK_NAME)).unwrap();
            assert!(
                !try_lock(&probe).unwrap(),
                "so a cleaner sees it as running"
            );
            assert_eq!(clean_stale_downloads_in(&root, Duration::ZERO), 0);
        }
        assert!(!work.exists());
    }

    /// A leftover work folder with a read-only folder inside (what an unpack stopped by a cancel or an error leaves).
    fn leave_read_only_tree(root: &Path, tag: &str) -> PathBuf {
        let dir = leave_work_dir(root, tag, true);
        let inner = dir.join("x/P/bin");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("tool"), b"x").unwrap();
        for p in [&inner, &dir.join("x/P")] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o500)).unwrap();
        }
        dir
    }

    #[test]
    fn a_tree_with_read_only_folders_is_still_removed() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let dir = leave_read_only_tree(&root, "GE-Proton1-1");
        remove_tree(&dir).unwrap();
        assert!(!dir.exists());
        // and the cleaner does it too, so the space comes back
        let dir = leave_read_only_tree(&root, "GE-Proton2-2");
        assert_eq!(clean_stale_downloads_in(&root, LOCKLESS_STALE_AFTER), 1);
        assert!(!dir.exists());
    }

    #[test]
    fn a_leftover_the_cleaner_could_not_remove_is_cleared_by_the_download_itself() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let dir = leave_read_only_tree(&root, "GE-Proton1-1");
        let w = WorkDir::create(dir.clone(), "GE-Proton1-1").unwrap();
        assert!(w._lock.is_some());
        assert!(!dir.join("x").exists(), "the old contents are gone");
    }

    #[test]
    fn a_recent_leftover_without_a_lock_is_not_called_another_window() {
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let dir = leave_work_dir(&root, "GE-Proton1-1", false); // an older launcher's folder, changed just now
        let err = WorkDir::create(dir.clone(), "GE-Proton1-1")
            .map(|_| ())
            .unwrap_err();
        assert!(!err.contains("Another WS Launcher window"), "{err}");
        assert!(
            err.contains(&dir.display().to_string()),
            "names the folder: {err}"
        );
        assert!(err.contains("earlier download"), "{err}");
        assert!(dir.exists(), "it might be running: it is left alone");
        // a file in the way gets its own message
        let file = root.join(".download-GE-Proton2-2");
        fs::write(&file, b"x").unwrap();
        let err = WorkDir::create(file, "GE-Proton2-2")
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("not a folder"), "{err}");
    }

    #[test]
    fn a_lock_taken_on_an_old_folder_is_not_taken_for_the_new_folder_of_the_same_name() {
        // The cleaner opened the lock file of a finished download, the same download started again, and only then
        // did the cleaner take the (now free) old lock: removing the folder by its name would remove the new one.
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let work = root.join(".download-GE-Proton8-8");
        let first = WorkDir::create(work.clone(), "GE-Proton8-8").unwrap();
        let old_lock = fs::File::open(work.join(LOCK_NAME)).unwrap();
        assert!(still_the_lock_of(&work, &old_lock));
        drop(first); // the folder is gone, its lock is free
        let second = WorkDir::create(work.clone(), "GE-Proton8-8").unwrap();
        assert!(try_lock(&old_lock).unwrap(), "the old lock is free");
        assert!(
            !still_the_lock_of(&work, &old_lock),
            "the folder now holds another lock file"
        );
        assert!(
            matches!(
                judge_leftover(&work, None, LOCKLESS_STALE_AFTER),
                Leftover::Running
            ),
            "the new download is running"
        );
        drop(second);
    }

    #[test]
    fn a_new_download_folder_survives_a_cleaner_running_at_the_same_time() {
        // The folder is made, then its lock is taken in a second step; a cleaner in another window must not be able
        // to remove it in between. The cleaner here is a thread that never stops; lock-less folders are kept for
        // an hour as in the real program, so only the lock decides.
        let t = tree();
        let root = protons_root(&t.data);
        fs::create_dir_all(&root).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let cleaner = {
            let (root, stop) = (root.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    clean_stale_downloads_in(&root, LOCKLESS_STALE_AFTER);
                }
            })
        };
        let work = root.join(".download-GE-Proton7-7");
        for _ in 0..1500 {
            let w = WorkDir::create(work.clone(), "GE-Proton7-7")
                .expect("a cleaner never makes the download fail");
            assert!(w._lock.is_some());
            assert!(
                work.join(LOCK_NAME).exists() && work.is_dir(),
                "the folder is still there while the download runs"
            );
        }
        stop.store(true, Ordering::Relaxed);
        cleaner.join().unwrap();
    }

    #[test]
    fn the_cached_release_entry_is_installed_even_when_the_list_no_longer_has_it() {
        // linux-6: the menu shows a release from an earlier listing; GitHub's first page has moved on
        let t = tree();
        let server = Server::start();
        let tar = sample_tarball("GE-Proton9-9", true);
        let release = release_for(&server, "GE-Proton9-9", "GE-Proton9-9", &tar);
        let listing = |tags: &[&str]| {
            let items: Vec<_> = tags
                .iter()
                .map(|tag| {
                    serde_json::json!({ "tag_name": tag, "assets": [
                        asset(&format!("{tag}.tar.gz"), &server.url(&format!("/{tag}.tar.gz")), tar.len() as u64),
                        asset(&format!("{tag}.sha512sum"), &server.url(&format!("/{tag}.sha512sum")), 10),
                    ]})
                })
                .collect();
            serde_json::Value::Array(items).to_string().into_bytes()
        };
        let src = local_source(&server);
        server.route("/releases", 200, listing(&["GE-Proton9-9"]));
        let menu = list_releases_in(&src, &CancelToken::new()).unwrap();
        assert_eq!(menu[0].tag, "GE-Proton9-9");
        // the list moves on: the release is gone from GitHub's first page
        server.route("/releases", 200, listing(&["GE-Proton9-10"]));
        let dir = download_and_install_with(
            &src,
            "GE-Proton9-9",
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap();
        assert!(dir.join("proton").is_file());
        assert_eq!(release.folder, "GE-Proton9-9");
        // a tag nobody listed still asks GitHub, and says so when it is not there
        let err = download_and_install_with(
            &src,
            "GE-Proton1-1",
            &t.data,
            &|_, _| {},
            &CancelToken::new(),
        )
        .unwrap_err();
        assert_eq!(err, "GE-Proton1-1 is not in the release list.");
        // "the newest" is never taken from the cache: it follows the fresh list
        server.route("/releases", 200, listing(&["GE-Proton9-10"]));
        server.route(
            "/GE-Proton9-10.sha512sum",
            200,
            format!("{}  x\n", sha512_hex(&tar)).into_bytes(),
        );
        server.route("/GE-Proton9-10.tar.gz", 200, tar.clone());
        let err = download_and_install_with(&src, "", &t.data, &|_, _| {}, &CancelToken::new())
            .unwrap_err();
        assert!(err.contains("did not contain a Proton"), "{err}"); // it got as far as GE-Proton9-10's archive
    }

    /// A tarball server that hands out its body slowly (`chunk` bytes every `pause`), like a bad connection.
    /// `sent` counts the bytes written; it stops when the client hangs up.
    fn slow_server(
        total: usize,
        chunk: usize,
        pause: Duration,
    ) -> (
        u16,
        Arc<std::sync::atomic::AtomicUsize>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = sent.clone();
        let handle = std::thread::spawn(move || {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
            }
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
            if conn.write_all(head.as_bytes()).is_err() {
                return;
            }
            let body = vec![b'z'; chunk];
            while counter.load(Ordering::SeqCst) < total {
                if conn.write_all(&body).and_then(|()| conn.flush()).is_err() {
                    return; // the client hung up
                }
                counter.fetch_add(chunk, Ordering::SeqCst);
                std::thread::sleep(pause);
            }
        });
        (port, sent, handle)
    }

    #[test]
    fn cancelling_in_the_middle_of_a_slow_download_stops_it_and_cleans_up() {
        // failure-paths-14: the older cancel test only cancelled before the download and at the unpack
        let t = tree();
        let server = Server::start();
        let total = 4 * 1024 * 1024;
        let (port, sent, handle) = slow_server(total, 16 * 1024, Duration::from_millis(40));
        server.route(
            "/slow.sha512sum",
            200,
            format!("{}  slow.tar.gz\n", "0".repeat(128)).into_bytes(),
        );
        let release = Release {
            tag: "GE-Proton6-6".to_string(),
            folder: "GE-Proton6-6".to_string(),
            tar_url: format!("http://127.0.0.1:{port}/slow.tar.gz"),
            sha_url: server.url("/slow.sha512sum"),
            size: total as u64,
        };
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let saw_download = std::sync::atomic::AtomicBool::new(false);
        let began = Instant::now();
        let err = install_release(
            &local_source(&server),
            &release,
            &t.data,
            &|_, label| {
                if label.starts_with("Downloading") {
                    saw_download.store(true, Ordering::SeqCst);
                    c2.cancel(); // the player presses Cancel while the bytes are still coming in
                }
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err, CANCELLED);
        assert!(
            saw_download.load(Ordering::SeqCst),
            "it was cancelled during the download"
        );
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "it stopped at once, not after the whole body ({:?})",
            began.elapsed()
        );
        handle.join().unwrap();
        assert!(
            sent.load(Ordering::SeqCst) < total,
            "the server was cut off part-way"
        );
        assert!(leftovers(&t.data).is_empty(), "{:?}", leftovers(&t.data));
    }
}
