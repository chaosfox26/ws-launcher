//! `config.json`, the launcher's saved settings (SPEC-A 2).
//!
//! The file is `<data root>/config.json` (see [`crate::portable`]). Property names are exactly the
//! PascalCase names of the C# launcher and are matched case-sensitively, so a file written by the
//! C# launcher loads unchanged and the other way round.
//!
//! Loading never fails: a missing, corrupt or `null` file gives the defaults (seeded from the
//! ClientConnector file) and the file is written back. Deviation from the C# (allowed and wanted
//! by SPEC-A 2.3 step 5): a corrupt file is first set aside as `config.json.bad`, never overwritten
//! silently; [`LoadOutcome::set_aside`] says where it went.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::client;
use crate::portable::Portable;
use crate::text::{
    self, is_http_url, normalize_host, normalize_language, normalize_look, normalize_source_mode,
    CDN_AVAILABLE, CDN_BASE_URL, DEFAULT_HOST,
};

/// Name of the settings file inside the data root.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// The launcher's persisted settings (SPEC-A 2.2). Field order is the JSON order.
///
/// String settings are `Option<String>` because the file may hold an explicit `null` (the C#
/// `string` is nullable); use the accessor methods ([`host`](Self::host), [`language`](Self::language),
/// ...) to read them with the null rules of SPEC-A 2.3 step 1 applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct LauncherConfig {
    /// Install/play folder; `null` while unknown.
    pub game_directory: Option<String>,
    /// The Custom game server, `host` or `host:port` (Play uses it only in `custom` server mode).
    pub host: Option<String>,
    /// `bezgelor` (the built-in server) or `custom` (use `Host`). A file without it is read as
    /// `bezgelor` when `Host` is the default server, else `custom`, so an existing choice is kept.
    pub server_mode: Option<String>,
    /// `en`, `de` or `fr` after a load.
    pub language: Option<String>,
    /// `nexus` or `bezgelor`; not normalised on load.
    pub look: Option<String>,
    /// Linux only: show the launcher in the desktop's app menu.
    pub app_menu: bool,
    /// Linux only: the Proton folder; empty means automatic.
    pub proton_path: Option<String>,
    /// Linux only: Proton prefix; empty means `<data root>/proton`.
    pub proton_prefix: Option<String>,
    /// Local mirror folder; default `<exe dir>/mirror`.
    pub mirror_root: Option<String>,
    /// `cdn`, `custom` or `mirror`; not normalised on load.
    pub source_mode: Option<String>,
    /// Address of a custom mirror (trimmed when set, not validated until install).
    pub custom_source_url: Option<String>,
}

/// The server mode of a file that has none: `bezgelor` when its `Host` is the default server
/// (or missing), else `custom`. The host is judged after [`normalize_host`], the same way Play and
/// the load do, so `https://BezGelor.com/` is the default server and not a Custom one (audit
/// config-9). A host that cannot be normalised is replaced by the default server when the file is
/// loaded, so it counts as the default server here too: the mode written next to the replacement
/// must not say `custom` for a Custom host that no longer exists (reviewer finding on config-7).
fn derived_server_mode(host: Option<&str>) -> &'static str {
    let Some(raw) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return "bezgelor";
    };
    let Ok(host) = normalize_host(raw) else {
        return "bezgelor";
    };
    if host.eq_ignore_ascii_case(DEFAULT_HOST) {
        "bezgelor"
    } else {
        "custom"
    }
}

/// Decode the bytes of a `config.json` by their byte-order mark: UTF-16 little or big endian (what
/// Windows PowerShell 5.1 and Notepad's "Unicode" option write) and UTF-8 with or without a mark.
/// Bytes that are not valid UTF-8 are read leniently, as before. UTF-16 that is damaged, and
/// UTF-16 without a mark, give a message that names the encoding (audit config-10).
fn decode_config_bytes(bytes: &[u8]) -> Result<String, String> {
    fn utf16(rest: &[u8], big_endian: bool) -> Result<String, String> {
        let (units, tail) = rest.as_chunks::<2>();
        if !tail.is_empty() {
            return Err(
                "the file is UTF-16 text but ends in the middle of a character; save it as UTF-8"
                    .to_string(),
            );
        }
        let units = units.iter().map(|&b| {
            if big_endian {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| {
                "the file is UTF-16 text with a broken character; save it as UTF-8".to_string()
            })
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, false)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, true)
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Ok(String::from_utf8_lossy(rest).into_owned())
    } else if bytes.iter().take(4).any(|&b| b == 0) {
        // A JSON text starts with an ordinary character, so a zero byte this early means
        // two-byte text that lost its byte-order mark.
        Err(
            "the file looks like UTF-16 text without a byte-order mark; save it as UTF-8"
                .to_string(),
        )
    } else {
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// A saved address made safe to show in a message: control characters become `?` and a long one
/// is cut.
fn shown_address(raw: &str) -> String {
    const MAX: usize = 60;
    let mut shown: String = raw
        .trim()
        .chars()
        .take(MAX)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if raw.trim().chars().count() > MAX {
        shown.push_str("...");
    }
    shown
}

/// What [`LauncherConfig::load_detailed`] did besides returning the settings. Everything the C# did
/// silently is reported here so the caller can show or log it (FAIL LOUDLY).
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    /// The settings to use.
    pub config: LauncherConfig,
    /// Why an existing `config.json` was not usable (parse error, wrong type, `null` document,
    /// unreadable); `None` when it loaded or did not exist.
    pub problem: Option<String>,
    /// Where the unusable file was moved to (`config.json.bad`, or `.bad.1` ... when that name is
    /// taken); `None` when there was nothing to set aside.
    pub set_aside: Option<PathBuf>,
    /// The error of a write-back that failed (the C# swallowed these; the settings still work in memory).
    /// Also set (to the same text as `blocked`) when the file could not be set aside.
    pub save_error: Option<String>,
    /// `Some(reason)` when an unusable `config.json` could not be set aside, so it is still on disk
    /// holding the player's old settings and the in-memory settings are only defaults. Saving now
    /// would overwrite that file, so the caller keeps this and saves through
    /// [`LauncherConfig::save_guarded`], which retries setting the file aside and refuses to save
    /// while it is still stuck (audit config-2).
    pub blocked: Option<String>,
    /// Plain-English notes about settings that were changed while loading, to be said once at
    /// startup like [`problem`](Self::problem): at present, a saved Custom server address that is
    /// not usable and was replaced by the default server (audit config-7). Empty when nothing was
    /// changed.
    pub notes: Vec<String>,
}

impl LauncherConfig {
    /// The defaults of a new copy (SPEC-A 2.2): nothing but the property initialisers of the C#.
    /// `MirrorRoot` defaults to `<exe_dir>/mirror` (SPEC-A 2.6).
    pub fn defaults(exe_dir: &Path) -> Self {
        LauncherConfig {
            game_directory: None,
            host: Some(DEFAULT_HOST.to_string()),
            server_mode: Some("bezgelor".to_string()),
            language: Some("en".to_string()),
            look: Some("nexus".to_string()),
            app_menu: false,
            proton_path: Some(String::new()),
            proton_prefix: Some(String::new()),
            mirror_root: Some(default_mirror_root(exe_dir)),
            source_mode: Some("cdn".to_string()),
            custom_source_url: Some(String::new()),
        }
    }

    /// Parse the text of a `config.json` (SPEC-A 2.3 step 1), filling absent properties with the
    /// defaults for `exe_dir`.
    ///
    /// `Ok(None)` is the literal `null` document; `Err` is anything the C# deserializer rejects:
    /// bad JSON (comments, trailing commas, an empty file), a document that is not an object,
    /// a non-string where a string or `null` is expected, `null` or a non-bool for `AppMenu`.
    /// Names are case-sensitive; unknown properties are ignored; a repeated name keeps its last value.
    pub fn from_json(text: &str, exe_dir: &Path) -> Result<Option<Self>, String> {
        let doc: Value =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        let map = match doc {
            Value::Null => return Ok(None),
            Value::Object(m) => m,
            _ => return Err("the document is not a JSON object".to_string()),
        };
        let d = Self::defaults(exe_dir);
        let host = string_or_null(&map, "Host", d.host)?;
        let server_mode = if map.contains_key("ServerMode") {
            string_or_null(&map, "ServerMode", None)?
        } else {
            Some(derived_server_mode(host.as_deref()).to_string())
        };
        Ok(Some(LauncherConfig {
            game_directory: string_or_null(&map, "GameDirectory", d.game_directory)?,
            host,
            server_mode,
            language: string_or_null(&map, "Language", d.language)?,
            look: string_or_null(&map, "Look", d.look)?,
            app_menu: match map.get("AppMenu") {
                None => d.app_menu,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("AppMenu is not true or false".to_string()),
            },
            proton_path: string_or_null(&map, "ProtonPath", d.proton_path)?,
            proton_prefix: string_or_null(&map, "ProtonPrefix", d.proton_prefix)?,
            mirror_root: string_or_null(&map, "MirrorRoot", d.mirror_root)?,
            source_mode: string_or_null(&map, "SourceMode", d.source_mode)?,
            custom_source_url: string_or_null(&map, "CustomSourceUrl", d.custom_source_url)?,
        }))
    }

    /// [`from_json`](Self::from_json) for the raw bytes of a file: UTF-16 (little or big endian,
    /// with its byte-order mark) and UTF-8 are both read (audit config-10). The file is still saved
    /// back as UTF-8 whenever it is rewritten.
    pub fn from_json_bytes(bytes: &[u8], exe_dir: &Path) -> Result<Option<Self>, String> {
        Self::from_json(&decode_config_bytes(bytes)?, exe_dir)
    }

    /// The JSON `save` writes: 2-space indent, UTF-8, `\n` line ends, no trailing newline (SPEC-A 2.2).
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .expect("a struct of strings and a bool always serialises")
    }

    /// Path of the settings file for this data root (not created).
    pub fn config_path(portable: &Portable) -> PathBuf {
        portable.root().join(CONFIG_FILE_NAME)
    }

    /// `LauncherConfig.Load` (SPEC-A 2.3) for the real process: process-wide [`Portable`] and the
    /// per-user ClientConnector location.
    pub fn load_default() -> LauncherConfig {
        Self::load(Portable::global(), client::user_config_dir().as_deref())
    }

    /// `LauncherConfig.Load` (SPEC-A 2.3); see [`load_detailed`](Self::load_detailed) for the report.
    pub fn load(portable: &Portable, user_config_dir: Option<&Path>) -> LauncherConfig {
        Self::load_detailed(portable, user_config_dir).config
    }

    /// `LauncherConfig.Load` (SPEC-A 2.3), with a report of what happened.
    ///
    /// 1. Read `config.json`; a document that parses gives the settings (absent properties get
    ///    defaults, explicit `null`s stay).
    /// 2. A blank `GameDirectory` is seeded from the ClientConnector file (`user_config_dir` is its
    ///    per-user location).
    /// 3. `Host` and `Language` are normalised; if that changed anything (or `Host` is `null`) the
    ///    file is rewritten.
    /// 4. A missing, corrupt or `null` file gives the defaults seeded from ClientConnector
    ///    (`HostName` and `Language` normalised; a `HostName` that cannot be normalised is dropped), which are then saved. A `HostName`
    ///    that is not Bezgelor's sets `ServerMode` to `custom` (judged on the normalised host, so
    ///    `https://BezGelor.com/` stays `bezgelor`); a blank or missing one keeps `bezgelor`. A corrupt file
    ///    is set aside first (deviation, see the module docs); if that is impossible the file is
    ///    left alone and not overwritten.
    pub fn load_detailed(portable: &Portable, user_config_dir: Option<&Path>) -> LoadOutcome {
        let path = Self::config_path(portable);
        let exe_dir = portable.exe_dir();
        let mut problem: Option<String> = None;

        // Temporary files of a launcher that crashed mid-save have unique names, so nothing else
        // would ever reuse or remove them.
        sweep_stale_temps(&path, STALE_TEMP_AGE);

        if path.is_file() {
            let parsed = std::fs::read(&path)
                .map_err(|e| format!("could not be read: {e}"))
                .and_then(|bytes| Self::from_json_bytes(&bytes, exe_dir));
            match parsed {
                Ok(Some(mut cfg)) => {
                    let mut save_error = None;
                    if cfg
                        .game_directory
                        .as_deref()
                        .is_none_or(|g| g.trim().is_empty())
                    {
                        cfg.game_directory =
                            client::client_folder_default(exe_dir, user_config_dir);
                    }
                    let mut notes = Vec::new();
                    let saved_host = normalize_host(cfg.host.as_deref().unwrap_or("")).ok();
                    if saved_host.is_none() {
                        // A blank or `null` host is just "not set"; anything else the player
                        // typed (or a script wrote) is about to be replaced, so say which.
                        if let Some(raw) = cfg.host.as_deref().filter(|h| !h.trim().is_empty()) {
                            notes.push(format!(
                                "The saved server address \"{}\" is not a usable address, so {DEFAULT_HOST} is used instead. Set the server again if you meant another one.",
                                shown_address(raw)
                            ));
                        }
                    }
                    let saved_lang = normalize_language(cfg.language.as_deref().unwrap_or(""));
                    if cfg.host.is_none()
                        || saved_host.as_deref() != cfg.host.as_deref()
                        || cfg.language.as_deref() != Some(saved_lang)
                    {
                        cfg.host = Some(saved_host.unwrap_or_else(|| DEFAULT_HOST.to_string()));
                        cfg.language = Some(saved_lang.to_string());
                        save_error = cfg.save(portable).err().map(|e| e.to_string());
                    }
                    return LoadOutcome {
                        config: cfg,
                        problem: None,
                        set_aside: None,
                        save_error,
                        blocked: None,
                        notes,
                    };
                }
                Ok(None) => problem = Some("the document is null".to_string()),
                Err(e) => problem = Some(e),
            }
        }

        // Missing or unusable: defaults, seeded from ClientConnector.
        let mut set_aside = None;
        let mut blocked: Option<String> = None;
        if problem.is_some() {
            match set_aside_bad_file(&path) {
                Ok(p) => set_aside = Some(p),
                Err(e) => {
                    blocked = Some(format!(
                        "{} is unusable and could not be set aside ({e}); it was not overwritten",
                        path.display()
                    ))
                }
            }
        }
        let mut seeded = Self::defaults(exe_dir);
        seeded.game_directory = client::client_folder_default(exe_dir, user_config_dir);
        let (host, lang) = client::launcher_defaults(exe_dir, user_config_dir);
        if let Some(h) = host.filter(|h| !h.trim().is_empty()) {
            // The normalised HostName is stored, so the first session plays on the same host the
            // next load would. One that cannot be normalised is dropped (the default server stays,
            // as the next load would have it), so the mode and the host agree.
            if let Ok(n) = normalize_host(&h) {
                seeded.server_mode = Some(derived_server_mode(Some(&n)).to_string());
                seeded.host = Some(n);
            }
        }
        if let Some(l) = lang.filter(|l| !l.trim().is_empty()) {
            seeded.language = Some(normalize_language(&l).to_string());
        }
        let save_error = match &blocked {
            Some(b) => Some(b.clone()),
            None => seeded.save(portable).err().map(|e| e.to_string()),
        };
        LoadOutcome {
            config: seeded,
            problem,
            set_aside,
            save_error,
            blocked,
            notes: Vec::new(),
        }
    }

    /// Try again to move an unusable `config.json` out of the way (after
    /// [`LoadOutcome::blocked`] was set, for example once the program locking it has closed).
    ///
    /// * `Ok(Some(path))`: the file was set aside as `path`; saving is safe now.
    /// * `Ok(None)`: there is no `config.json` any more; saving is safe now.
    /// * `Err(text)`: still stuck, or the file turned usable (fixed by hand), in which case it must
    ///   be loaded by a restart rather than overwritten by the defaults held in memory. `text` is a
    ///   plain-English reason for the player.
    pub fn retry_set_aside(portable: &Portable) -> Result<Option<PathBuf>, String> {
        let path = Self::config_path(portable);
        if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Ok(None);
        }
        let usable = std::fs::read(&path)
            .ok()
            .and_then(|bytes| Self::from_json_bytes(&bytes, portable.exe_dir()).ok())
            .is_some_and(|parsed| parsed.is_some());
        if usable {
            return Err(format!(
                "{} can be read again, so it was left as it is. Restart the launcher to use it.",
                path.display()
            ));
        }
        set_aside_bad_file(&path).map(Some).map_err(|e| {
            format!(
                "{} could not be moved out of the way ({e}). Close any program that is using it and try again.",
                path.display()
            )
        })
    }

    /// [`save`](Self::save) for a caller that got [`LoadOutcome::blocked`]. While `blocked` is
    /// `Some` the old file is retried first ([`retry_set_aside`](Self::retry_set_aside)); if it is
    /// still stuck nothing is written (the old file is never overwritten) and the reason is
    /// returned as the error, to show as a toast. On success `blocked` is cleared and the settings
    /// are saved; the result is the path the old file was set aside to, if it was moved by this call.
    /// With `blocked` as `None` this is a plain save.
    pub fn save_guarded(
        &self,
        portable: &Portable,
        blocked: &mut Option<String>,
    ) -> Result<Option<PathBuf>, String> {
        let mut moved = None;
        if blocked.is_some() {
            match Self::retry_set_aside(portable) {
                Ok(p) => {
                    moved = p;
                    *blocked = None;
                }
                Err(e) => {
                    *blocked = Some(e.clone());
                    return Err(e);
                }
            }
        }
        self.save(portable).map_err(|e| e.to_string())?;
        Ok(moved)
    }

    /// `LauncherConfig.Save` (SPEC-A 2.3): create the data folder and write the file, atomically
    /// (a temporary file in the same folder, then a rename).
    pub fn save(&self, portable: &Portable) -> io::Result<()> {
        std::fs::create_dir_all(portable.root())?;
        self.save_to(&Self::config_path(portable))
    }

    /// Write the settings to `path` atomically and durably: a temporary file in the same folder
    /// (its name is unique per process and attempt, so two launchers never share it, audit
    /// config-6), written and synced to disk, then renamed over `path`, then the folder is synced
    /// on Unix so the rename itself survives a power cut (audit failure-paths-7). A failed attempt
    /// removes its temporary file.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let (tmp, mut file) = create_unique_temp(path)?;
        let result = file
            .write_all(self.to_json().as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                // Windows cannot rename an open file.
                drop(file);
                std::fs::rename(&tmp, path)
            });
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return result;
        }
        sync_parent_dir(path);
        Ok(())
    }

    // ---- accessors with the null rules of SPEC-A 2.3 step 1 -------------------------------------

    /// The Custom server as saved (`null` acts as the default).
    pub fn host(&self) -> &str {
        self.host.as_deref().unwrap_or(DEFAULT_HOST)
    }

    /// `bezgelor` or `custom` (anything else, and `null`, is worked out from `Host`).
    pub fn server_mode(&self) -> &'static str {
        match self.server_mode.as_deref().map(str::trim) {
            Some("bezgelor") => "bezgelor",
            Some("custom") => "custom",
            _ => derived_server_mode(self.host.as_deref()),
        }
    }

    /// The server Play connects to: Bezgelor's in `bezgelor` mode, else the Custom server.
    pub fn play_host(&self) -> &str {
        match self.server_mode() {
            "bezgelor" => DEFAULT_HOST,
            _ => self.host(),
        }
    }

    /// `en`, `de` or `fr` (anything else, and `null`, acts as `en`).
    pub fn language(&self) -> &'static str {
        normalize_language(self.language.as_deref().unwrap_or(""))
    }

    /// `nexus` or `bezgelor` (`NormalizeLook` applied on use).
    pub fn look(&self) -> &'static str {
        normalize_look(self.look.as_deref().unwrap_or(""))
    }

    /// `cdn`, `custom` or `mirror` (`NormalizeSourceMode` applied on use).
    pub fn source_mode(&self) -> &'static str {
        normalize_source_mode(self.source_mode.as_deref().unwrap_or(""))
    }

    /// The custom mirror address as saved (`null` acts as empty).
    pub fn custom_source_url(&self) -> &str {
        self.custom_source_url.as_deref().unwrap_or("")
    }

    /// The Proton folder; empty means automatic.
    pub fn proton_path(&self) -> &str {
        self.proton_path.as_deref().unwrap_or("")
    }

    /// Proton's prefix; empty means `<data root>/proton`.
    pub fn proton_prefix(&self) -> &str {
        self.proton_prefix.as_deref().unwrap_or("")
    }

    /// The local mirror folder; `None` (a saved `null`) shows as "Not set" in the mirror check.
    pub fn mirror_root(&self) -> Option<&str> {
        self.mirror_root.as_deref()
    }

    /// The install/play folder, if known and not blank.
    pub fn game_directory(&self) -> Option<&str> {
        self.game_directory
            .as_deref()
            .filter(|g| !g.trim().is_empty())
    }

    // ---- setters, as the UI commands of SPEC-A 2.7 -------------------------------------------------

    /// `setLanguage`: store `NormalizeLanguage(value)`.
    pub fn set_language(&mut self, value: &str) {
        self.language = Some(normalize_language(value).to_string());
    }

    /// `setSourceMode`: store `NormalizeSourceMode(value.Trim().Trim('"'))`.
    pub fn set_source_mode(&mut self, value: &str) {
        self.source_mode = Some(normalize_source_mode(value.trim().trim_matches('"')).to_string());
    }

    /// `setSourceUrl`: store the trimmed text, no validation.
    pub fn set_custom_source_url(&mut self, value: &str) {
        self.custom_source_url = Some(value.trim().to_string());
    }

    /// `setLook`: store `NormalizeLook(value.Trim())`.
    pub fn set_look(&mut self, value: &str) {
        self.look = Some(normalize_look(value.trim()).to_string());
    }

    /// `setServerMode`: `bezgelor` or `custom`; anything else changes nothing.
    pub fn set_server_mode(&mut self, value: &str) {
        let v = value.trim().trim_matches('"');
        if v == "bezgelor" || v == "custom" {
            self.server_mode = Some(v.to_string());
        }
    }

    /// `setHost`: on success store and return the normalised host (the UI toasts
    /// `"Server set to <host>."` when it differs from `value.trim()`); on failure change nothing and
    /// return the problem text.
    pub fn set_host(&mut self, value: &str) -> Result<String, String> {
        let host = normalize_host(value)?;
        self.host = Some(host.clone());
        Ok(host)
    }

    // ---- download source (SPEC-A 2.7) --------------------------------------------------------------

    /// `MirrorUrl`: the http(s) address Install downloads from, or `None` for the local mirror
    /// (mode `mirror`) or an unusable custom address. `cdn` gives [`CDN_BASE_URL`]; `custom` gives
    /// the address as typed (trimmed, no `/` added).
    pub fn mirror_url(&self) -> Option<String> {
        match self.source_mode() {
            "cdn" => Some(CDN_BASE_URL.to_string()),
            "custom" if is_http_url(self.custom_source_url()) => {
                Some(self.custom_source_url().trim().to_string())
            }
            _ => None,
        }
    }

    /// `SourceProblem`: why the current source cannot be used for a download, or `None`.
    /// A local mirror folder is checked separately by [`crate::mirror::state::mirror_state`].
    pub fn source_problem(&self) -> Option<String> {
        match self.source_mode() {
            "cdn" => {
                if CDN_AVAILABLE {
                    None
                } else {
                    Some(
                        "The WS Launcher CDN is not serving right now. Pick another source."
                            .to_string(),
                    )
                }
            }
            "mirror" => None,
            _ => {
                let url = self.custom_source_url().trim();
                if url.is_empty() {
                    return Some("Enter a mirror address under Source first.".to_string());
                }
                let lower = url.to_ascii_lowercase();
                if lower.starts_with("magnet:") || lower.ends_with(".torrent") {
                    return Some(
                        "Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json."
                            .to_string(),
                    );
                }
                if text::is_http_url(url) {
                    None
                } else {
                    Some("The custom source must be an http:// or https:// address.".to_string())
                }
            }
        }
    }
}

/// `<exe dir>/mirror` as text (SPEC-A 2.6).
fn default_mirror_root(exe_dir: &Path) -> String {
    exe_dir.join("mirror").to_string_lossy().into_owned()
}

/// A string-or-null property: absent gives `default`, `null` gives `None`, a string gives `Some`,
/// any other type is an error (the C# deserializer throws).
fn string_or_null(
    map: &Map<String, Value>,
    key: &str,
    default: Option<String>,
) -> Result<Option<String>, String> {
    match map.get(key) {
        None => Ok(default),
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{key} is not a string")),
    }
}

/// Create a new, empty temporary file beside `path`, named `<file>.<pid>-<n>.tmp`. `create_new`
/// makes a name that is already taken (a leftover of a crashed launcher with the same process id)
/// fail, and another name is tried; it also never writes through a pre-planted link.
fn create_unique_temp(path: &Path) -> io::Result<(PathBuf, std::fs::File)> {
    let mut last = None;
    for _ in 0..16 {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{}.tmp", crate::portable::unique_suffix()));
        let tmp = PathBuf::from(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temporary file name")))
}

/// How old a `<file>.<pid>-<n>.tmp` leftover must be before it is removed. A save takes
/// milliseconds, so a file this old belongs to a launcher that died mid-save, never to one that is
/// writing right now (even on a slow disk).
const STALE_TEMP_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Delete the temporary files that [`create_unique_temp`] made beside `path` and that were never
/// renamed or removed (the launcher crashed or lost power between creating and renaming), once
/// they are older than `min_age` (audit config-6 follow-up). Only plain files named exactly
/// `<file>.<digits>-<digits>.tmp` are touched; links, folders and every other name are left alone.
/// Best effort: a file that cannot be removed is skipped, and a failure never stops the load.
fn sweep_stale_temps(path: &Path, min_age: std::time::Duration) {
    let (Some(dir), Some(base)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let is_leftover_name = |name: &str| {
        name.strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('.'))
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .and_then(|mid| mid.split_once('-'))
            .is_some_and(|(pid, n)| {
                let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
                digits(pid) && digits(n)
            })
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_leftover_name) {
            continue;
        }
        let old_enough = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= min_age);
        if old_enough {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Flush the folder holding `path` so a just-made rename is on disk. Best effort: the file is
/// already in place, and some file systems refuse to sync a folder.
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Move an unusable `config.json` to `config.json.bad` (or `.bad.1` ... `.bad.99` when taken; the
/// oldest `.bad` is reused only when all are taken). Falls back to copying when a rename fails.
fn set_aside_bad_file(path: &Path) -> io::Result<PathBuf> {
    let name = |suffix: &str| {
        let mut s = path.as_os_str().to_os_string();
        s.push(suffix);
        PathBuf::from(s)
    };
    let mut target = name(".bad");
    if target.exists() {
        target = (1..100)
            .map(|i| name(&format!(".bad.{i}")))
            .find(|p| !p.exists())
            .unwrap_or_else(|| name(".bad"));
    }
    match std::fs::rename(path, &target) {
        Ok(()) => Ok(target),
        Err(_) => {
            std::fs::copy(path, &target)?;
            Ok(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A synthetic copy of the real 10-key config shape.
    const REAL_SHAPE: &str = r#"{
  "GameDirectory": "/games/wildstar",
  "Host": "bezgelor.com",
  "ServerMode": "bezgelor",
  "Language": "en",
  "Look": "nexus",
  "AppMenu": false,
  "ProtonPath": "",
  "ProtonPrefix": "",
  "MirrorRoot": "/opt/nu/mirror",
  "SourceMode": "cdn",
  "CustomSourceUrl": ""
}"#;

    struct Env {
        exe: tempfile::TempDir,
        user_cfg: tempfile::TempDir,
        fallback: tempfile::TempDir,
        portable: Portable,
    }

    fn env() -> Env {
        let exe = tempfile::tempdir().unwrap();
        let user_cfg = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let portable = Portable::with_exe_dir(exe.path(), fallback.path());
        assert!(portable.is_portable());
        Env {
            exe,
            user_cfg,
            fallback,
            portable,
        }
    }

    impl Env {
        fn cfg_path(&self) -> PathBuf {
            LauncherConfig::config_path(&self.portable)
        }
        fn write(&self, text: &str) {
            fs::create_dir_all(self.portable.root()).unwrap();
            fs::write(self.cfg_path(), text).unwrap();
        }
        fn read(&self) -> String {
            fs::read_to_string(self.cfg_path()).unwrap()
        }
        fn load(&self) -> LoadOutcome {
            LauncherConfig::load_detailed(&self.portable, Some(self.user_cfg.path()))
        }
        fn bad(&self) -> PathBuf {
            self.portable.root().join("config.json.bad")
        }
    }

    /// Names in the data folder other than `config.json` and its `.bad` copies.
    fn leftovers(env: &Env) -> Vec<String> {
        fs::read_dir(env.portable.root())
            .unwrap()
            .map(|d| d.unwrap().file_name().into_string().unwrap())
            .filter(|n| n != "config.json" && !n.starts_with("config.json.bad"))
            .collect()
    }

    fn defaults_for(env: &Env) -> LauncherConfig {
        LauncherConfig::defaults(env.exe.path())
    }

    #[test]
    fn real_shape_loads_unchanged_and_is_not_rewritten() {
        let e = env();
        e.write(REAL_SHAPE);
        let out = e.load();
        assert!(out.problem.is_none() && out.set_aside.is_none() && out.save_error.is_none());
        let c = out.config;
        assert_eq!(c.game_directory(), Some("/games/wildstar"));
        assert_eq!(c.host(), "bezgelor.com");
        assert_eq!(c.language(), "en");
        assert_eq!(c.look(), "nexus");
        assert!(!c.app_menu);
        assert_eq!(c.mirror_root(), Some("/opt/nu/mirror"));
        assert_eq!(c.source_mode(), "cdn");
        assert_eq!(
            e.read(),
            REAL_SHAPE,
            "an unchanged config must not be rewritten"
        );
        assert!(!e.bad().exists());
    }

    #[test]
    fn save_output_matches_the_spec_example_exactly() {
        let c = LauncherConfig::from_json(REAL_SHAPE, Path::new("/unused"))
            .unwrap()
            .unwrap();
        assert_eq!(c.to_json(), REAL_SHAPE);
        assert!(!c.to_json().ends_with('\n'));
        let keys: Vec<String> = serde_json::from_str::<Map<String, Value>>(&c.to_json())
            .unwrap()
            .keys()
            .cloned()
            .collect();
        // serde_json sorts keys when it parses into a Map, so check the order on the text instead.
        let text = c.to_json();
        let mut last = 0;
        for k in [
            "GameDirectory",
            "Host",
            "ServerMode",
            "Language",
            "Look",
            "AppMenu",
            "ProtonPath",
            "ProtonPrefix",
            "MirrorRoot",
            "SourceMode",
            "CustomSourceUrl",
        ] {
            let at = text.find(&format!("\"{k}\"")).unwrap();
            assert!(at > last, "{k} is out of order");
            last = at;
            assert!(keys.iter().any(|x| x == k));
        }
        assert_eq!(keys.len(), 11);
    }

    #[test]
    fn missing_file_gives_defaults_and_writes_the_file() {
        let e = env();
        assert!(!e.cfg_path().exists());
        let out = e.load();
        assert!(out.problem.is_none() && out.set_aside.is_none() && out.save_error.is_none());
        assert_eq!(out.config, defaults_for(&e));
        assert_eq!(
            out.config.mirror_root(),
            Some(e.exe.path().join("mirror").to_str().unwrap())
        );
        assert_eq!(out.config.game_directory, None);
        // The file now exists and reads back identically.
        let again = e.load();
        assert_eq!(again.config, out.config);
        assert!(!e.bad().exists());
        assert!(e.read().contains("\"GameDirectory\": null"));
    }

    #[test]
    fn missing_file_is_seeded_from_client_connector() {
        let e = env();
        let dir = e.exe.path().join("ClientConnector");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.json"),
            r#"{"ClientPath":"/seed/client","HostName":"Seed.Example","Language":"FR"}"#,
        )
        .unwrap();
        let c = e.load().config;
        assert_eq!(c.game_directory(), Some("/seed/client"));
        // HostName is normalised at seeding time ("Seed.Example" is already in that form) ...
        assert_eq!(c.host.as_deref(), Some("Seed.Example"));
        // ... Language is.
        assert_eq!(c.language(), "fr");
        let saved = e.read();
        assert!(saved.contains("\"Host\": \"Seed.Example\""));
        // A blank seed leaves the defaults.
        fs::write(
            dir.join("config.json"),
            r#"{"HostName":"  ","Language":""}"#,
        )
        .unwrap();
        fs::remove_file(e.cfg_path()).unwrap();
        let c = e.load().config;
        assert_eq!(c.host(), DEFAULT_HOST);
        assert_eq!(c.language(), "en");
    }

    #[test]
    fn seeded_host_decides_the_server_mode() {
        // (HostName in ClientConnector, expected mode, expected play host)
        for (seed, mode, play) in [
            ("Seed.Example", "custom", "Seed.Example"),
            ("bezgelor.com", "bezgelor", DEFAULT_HOST),
            ("https://BezGelor.com/", "bezgelor", DEFAULT_HOST),
            ("  ", "bezgelor", DEFAULT_HOST),
            // The first session must use the normalised host, not the raw text.
            (
                "https://Private.Example:8080/",
                "custom",
                "private.example:8080",
            ),
            (" private.example ", "custom", "private.example"),
            // A host that cannot be normalised leaves the default server (mode and host agree).
            ("bad host!", "bezgelor", DEFAULT_HOST),
        ] {
            let e = env();
            let dir = e.exe.path().join("ClientConnector");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("config.json"),
                format!(r#"{{"HostName":"{seed}"}}"#),
            )
            .unwrap();
            let c = e.load().config;
            assert_eq!(c.server_mode(), mode, "seed {seed:?}");
            assert_eq!(c.play_host(), play, "seed {seed:?}");
            // Loading again must not change what the first session saw.
            let again = e.load().config;
            assert_eq!(again.server_mode(), mode, "reload of seed {seed:?}");
            assert_eq!(again.play_host(), play, "reload of seed {seed:?}");
            assert!(
                e.read().contains(&format!("\"ServerMode\": \"{mode}\"")),
                "saved file for seed {seed:?}: {}",
                e.read()
            );
        }
    }

    #[test]
    fn corrupt_file_is_set_aside_not_lost() {
        for garbage in [
            "{ not json",
            "",
            "[1,2,3]",
            "42",
            "{\"Host\": 5}",
            "{\"AppMenu\": null}",
            "{\"Host\": \"x\",}",
        ] {
            let e = env();
            e.write(garbage);
            let out = e.load();
            assert!(out.problem.is_some(), "{garbage:?} must be reported");
            assert_eq!(out.set_aside.as_deref(), Some(e.bad().as_path()));
            assert_eq!(
                fs::read_to_string(e.bad()).unwrap(),
                garbage,
                "the bad file keeps its bytes"
            );
            assert_eq!(out.config, defaults_for(&e));
            assert!(out.save_error.is_none());
            assert_eq!(e.read(), out.config.to_json());
        }
    }

    #[test]
    fn null_document_is_treated_as_corrupt() {
        let e = env();
        e.write("null");
        let out = e.load();
        assert_eq!(out.problem.as_deref(), Some("the document is null"));
        assert_eq!(fs::read_to_string(e.bad()).unwrap(), "null");
        assert_eq!(out.config, defaults_for(&e));
        assert!(e.read().contains("\"Host\": \"bezgelor.com\""));
    }

    #[test]
    fn wrong_types_each_cause_recovery() {
        for bad in [
            r#"{"Host": 5}"#,
            r#"{"Language": true}"#,
            r#"{"GameDirectory": ["x"]}"#,
            r#"{"AppMenu": "yes"}"#,
            r#"{"AppMenu": null}"#,
            r#"{"MirrorRoot": {}}"#,
            r#"{"CustomSourceUrl": 1.5}"#,
        ] {
            let e = env();
            e.write(bad);
            let out = e.load();
            assert!(out.problem.is_some(), "{bad}");
            assert!(e.bad().exists(), "{bad}");
        }
    }

    #[test]
    fn earlier_bad_files_are_kept() {
        let e = env();
        e.write("first garbage");
        e.load();
        e.write("second garbage");
        let out = e.load();
        assert_eq!(fs::read_to_string(e.bad()).unwrap(), "first garbage");
        let second = e.portable.root().join("config.json.bad.1");
        assert_eq!(out.set_aside.as_deref(), Some(second.as_path()));
        assert_eq!(fs::read_to_string(second).unwrap(), "second garbage");
    }

    #[test]
    fn uppercase_language_is_corrected_and_rewritten() {
        let e = env();
        e.write(&REAL_SHAPE.replace("\"en\"", "\"EN\""));
        let out = e.load();
        assert!(out.problem.is_none());
        assert_eq!(out.config.language.as_deref(), Some("en"));
        assert!(e.read().contains("\"Language\": \"en\""));
        assert!(!e.bad().exists());
        // Quotes and unknown languages too.
        e.write(&REAL_SHAPE.replace("\"en\"", "\" \\\"De\\\" \""));
        assert_eq!(e.load().config.language.as_deref(), Some("de"));
        e.write(&REAL_SHAPE.replace("\"en\"", "\"es\""));
        assert_eq!(e.load().config.language.as_deref(), Some("en"));
    }

    #[test]
    fn bad_host_becomes_default_and_url_host_is_reduced() {
        let e = env();
        e.write(&REAL_SHAPE.replace("\"bezgelor.com\"", "\"a b c\""));
        let out = e.load();
        assert_eq!(out.config.host.as_deref(), Some("bezgelor.com"));
        assert!(e.read().contains("\"Host\": \"bezgelor.com\""));

        e.write(&REAL_SHAPE.replace("\"bezgelor.com\"", "\"https://Other.Example:8443/path\""));
        assert_eq!(e.load().config.host.as_deref(), Some("other.example:8443"));
        assert!(e.read().contains("\"Host\": \"other.example:8443\""));

        e.write(&REAL_SHAPE.replace("\"bezgelor.com\"", "\"\""));
        assert_eq!(e.load().config.host.as_deref(), Some("bezgelor.com"));

        e.write(&REAL_SHAPE.replace(
            "\"bezgelor.com\"",
            "\"{\\\"Hostname\\\":\\\"json.example\\\"}\"",
        ));
        assert_eq!(e.load().config.host.as_deref(), Some("json.example"));
    }

    #[test]
    fn null_properties_act_as_their_defaults() {
        let e = env();
        e.write(
            r#"{"GameDirectory":null,"Host":null,"Language":null,"Look":null,"ProtonPath":null,
                "ProtonPrefix":null,"MirrorRoot":null,"SourceMode":null,"CustomSourceUrl":null}"#,
        );
        let c = e.load().config;
        // Host and Language are fixed up and saved.
        assert_eq!(c.host.as_deref(), Some("bezgelor.com"));
        assert_eq!(c.language.as_deref(), Some("en"));
        // The rest stay null but read as their defaults.
        assert_eq!(c.look, None);
        assert_eq!(c.look(), "nexus");
        assert_eq!(c.source_mode(), "cdn");
        assert_eq!(c.custom_source_url(), "");
        assert_eq!(c.proton_path(), "");
        assert_eq!(c.proton_prefix(), "");
        assert_eq!(c.mirror_root(), None);
        assert_eq!(c.game_directory(), None);
        assert!(e.read().contains("\"MirrorRoot\": null"));
    }

    #[test]
    fn missing_properties_get_defaults_and_names_are_case_sensitive() {
        let e = env();
        // Lower-case names are NOT the settings: they are unknown properties.
        e.write(r#"{"host":"lower.example","Language":"de"}"#);
        let c = e.load().config;
        assert_eq!(c.host(), "bezgelor.com");
        assert_eq!(c.language(), "de");
        assert_eq!(
            c.mirror_root(),
            Some(e.exe.path().join("mirror").to_str().unwrap())
        );
        assert_eq!(c.source_mode(), "cdn");
        assert!(!c.app_menu);
        // Unknown properties are dropped on the next write (this load did not need to write).
        assert!(e.read().contains("lower.example"));
        c.save(&e.portable).unwrap();
        assert!(!e.read().contains("lower.example"));
    }

    #[test]
    fn look_and_source_mode_are_not_normalised_on_load() {
        let e = env();
        e.write(
            &REAL_SHAPE
                .replace("\"nexus\"", "\"Bezgelor\"")
                .replace("\"cdn\"", "\"Custom\""),
        );
        let c = e.load().config;
        assert_eq!(c.look.as_deref(), Some("Bezgelor"));
        assert_eq!(c.look(), "nexus");
        assert_eq!(c.source_mode.as_deref(), Some("Custom"));
        assert_eq!(c.source_mode(), "cdn");
    }

    #[test]
    fn blank_game_directory_is_seeded_without_a_write() {
        let e = env();
        let dir = e.exe.path().join("ClientConnector");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.json"), r#"{"ClientPath":"/seed/client"}"#).unwrap();
        let text = REAL_SHAPE.replace("\"/games/wildstar\"", "\"  \"");
        e.write(&text);
        let c = e.load().config;
        assert_eq!(c.game_directory(), Some("/seed/client"));
        assert_eq!(
            e.read(),
            text,
            "seeding GameDirectory alone does not rewrite the file"
        );
    }

    #[test]
    fn bom_is_stripped() {
        let e = env();
        e.write(&format!("\u{feff}{REAL_SHAPE}"));
        let out = e.load();
        assert!(out.problem.is_none());
        assert_eq!(out.config.host(), "bezgelor.com");
    }

    #[test]
    fn duplicate_names_keep_the_last_value() {
        let e = env();
        e.write(r#"{"Language":"de","Language":"fr"}"#);
        assert_eq!(e.load().config.language(), "fr");
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_file() {
        let e = env();
        let mut c = defaults_for(&e);
        c.set_look("bezgelor");
        c.save(&e.portable).unwrap();
        c.set_look("nexus");
        c.save(&e.portable).unwrap();
        let names: Vec<_> = fs::read_dir(e.portable.root())
            .unwrap()
            .map(|d| d.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec!["config.json".to_string()]);
        assert_eq!(
            LauncherConfig::from_json(&e.read(), e.exe.path())
                .unwrap()
                .unwrap(),
            c
        );
    }

    #[test]
    fn save_creates_the_data_folder_and_reports_errors() {
        let e = env();
        fs::remove_dir_all(e.portable.root()).unwrap();
        defaults_for(&e).save(&e.portable).unwrap();
        assert!(e.cfg_path().is_file());
        // A folder where the file should go makes the rename fail; the temp file is cleaned up.
        fs::remove_file(e.cfg_path()).unwrap();
        fs::create_dir(e.cfg_path()).unwrap();
        assert!(defaults_for(&e).save(&e.portable).is_err());
        assert!(
            leftovers(&e).is_empty(),
            "a failed save removes its temp file: {:?}",
            leftovers(&e)
        );
        // Loading in that state still yields working defaults and reports the failed save.
        let out = e.load();
        assert_eq!(out.config, defaults_for(&e));
        assert!(out.save_error.is_some());
    }

    #[test]
    fn concurrent_saves_never_share_a_temp_file() {
        // Two launchers saving at once used the same `config.json.tmp`: one rename then found the
        // file gone ("No such file or directory") or published the other's half-written text
        // (audit config-6). Every save must now succeed and leave one complete file, no litter.
        let e = env();
        let path = e.cfg_path();
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let path = path.clone();
                let mut c = defaults_for(&e);
                c.set_look(if t % 2 == 0 { "nexus" } else { "bezgelor" });
                std::thread::spawn(move || (0..100).try_for_each(|_| c.save_to(&path)))
            })
            .collect();
        for h in handles {
            h.join()
                .unwrap()
                .expect("a save failed because of another save");
        }
        assert!(leftovers(&e).is_empty(), "{:?}", leftovers(&e));
        assert!(LauncherConfig::from_json(&e.read(), e.exe.path())
            .unwrap()
            .is_some());
    }

    #[test]
    fn save_writes_through_a_synced_unique_temp_and_replaces_the_old_file() {
        let e = env();
        e.write("{\"Look\": \"old\"}");
        let mut c = defaults_for(&e);
        c.set_look("bezgelor");
        c.save(&e.portable).unwrap();
        assert_eq!(e.read(), c.to_json());
        assert!(leftovers(&e).is_empty());
        // The temp name sits beside the target and is unique per attempt.
        let (tmp, f) = create_unique_temp(&e.portable.root().join("x.json")).unwrap();
        drop(f);
        let name = tmp.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("x.json.") && name.ends_with(".tmp"),
            "{name}"
        );
        fs::remove_file(tmp).unwrap();
    }

    /// Make the data folder unwritable so setting a bad file aside fails (the Windows "locked
    /// file" case, forced the Linux way). `None` when the mode is not honoured (running as root).
    #[cfg(unix)]
    fn lock_folder(e: &Env) -> Option<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = e.portable.root();
        fs::set_permissions(root, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::write(root.join("probe"), b"").is_ok() {
            let _ = fs::remove_file(root.join("probe"));
            unlock_folder(e);
            return None;
        }
        Some(())
    }

    #[cfg(unix)]
    fn unlock_folder(e: &Env) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(e.portable.root(), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_could_not_be_set_aside_is_never_overwritten() {
        let e = env();
        let precious = "{ \"GameDirectory\": \"/games/precious\", \"Host\": }";
        e.write(precious);
        if lock_folder(&e).is_none() {
            return;
        }
        let out = e.load();
        let reason = out.blocked.clone().expect("the load reports it is blocked");
        assert!(reason.contains("could not be set aside"), "{reason}");
        assert_eq!(out.save_error.as_deref(), Some(reason.as_str()));
        assert!(out.set_aside.is_none() && out.problem.is_some());
        assert_eq!(e.read(), precious, "the load left the file alone");

        // While stuck, a guarded save refuses and writes nothing.
        let mut blocked = out.blocked.clone();
        let mut changed = out.config.clone();
        changed.set_look("bezgelor");
        let err = changed.save_guarded(&e.portable, &mut blocked).unwrap_err();
        assert!(err.contains("could not be moved out of the way"), "{err}");
        assert!(blocked.is_some(), "still blocked");
        assert_eq!(e.read(), precious);
        assert!(leftovers(&e).is_empty());

        // Once the folder is writable again the retry sets the old file aside, then saves.
        unlock_folder(&e);
        let moved = changed
            .save_guarded(&e.portable, &mut blocked)
            .unwrap()
            .expect("the old file was set aside by the retry");
        assert_eq!(moved, e.bad());
        assert_eq!(fs::read_to_string(e.bad()).unwrap(), precious);
        assert!(blocked.is_none());
        assert_eq!(e.read(), changed.to_json());
    }

    #[test]
    fn retry_set_aside_cases() {
        let e = env();
        // Nothing there: free to save.
        assert_eq!(LauncherConfig::retry_set_aside(&e.portable), Ok(None));
        // A file that turned valid is not overwritten by the defaults in memory.
        e.write(REAL_SHAPE);
        let err = LauncherConfig::retry_set_aside(&e.portable).unwrap_err();
        assert!(err.contains("Restart the launcher"), "{err}");
        assert_eq!(e.read(), REAL_SHAPE);
        let mut blocked = Some("stuck".to_string());
        assert!(defaults_for(&e)
            .save_guarded(&e.portable, &mut blocked)
            .is_err());
        assert!(blocked.is_some());
        assert_eq!(e.read(), REAL_SHAPE);
        // An unusable file is set aside.
        e.write("{ nope");
        let moved = LauncherConfig::retry_set_aside(&e.portable).unwrap();
        assert_eq!(moved.as_deref(), Some(e.bad().as_path()));
        assert!(!e.cfg_path().exists());
        // Not blocked: a guarded save is a plain save.
        let mut none = None;
        assert_eq!(
            defaults_for(&e).save_guarded(&e.portable, &mut none),
            Ok(None)
        );
        assert!(e.cfg_path().is_file());
    }

    #[test]
    fn a_normal_load_is_not_blocked() {
        let e = env();
        assert!(e.load().blocked.is_none());
        e.write("{ not json");
        let out = e.load();
        assert!(out.blocked.is_none() && out.set_aside.is_some());
    }

    #[test]
    fn unwritable_data_dir_still_loads() {
        let exe = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        fs::write(exe.path().join("data"), b"in the way").unwrap();
        let fb = fallback.path().join("WSLauncher");
        let p = Portable::with_exe_dir(exe.path(), &fb);
        assert!(!p.is_portable());
        let out = LauncherConfig::load_detailed(&p, None);
        assert!(out.save_error.is_none());
        assert!(fb.join("config.json").is_file());
        assert_eq!(out.config.host(), "bezgelor.com");
    }

    #[test]
    fn setters_follow_the_ui_rules() {
        let e = env();
        let mut c = defaults_for(&e);
        c.set_language("\"FR\"");
        assert_eq!(c.language(), "fr");
        c.set_source_mode(" \"custom\" ");
        assert_eq!(c.source_mode(), "custom");
        c.set_source_mode("nonsense");
        assert_eq!(c.source_mode(), "cdn");
        c.set_look("  bezgelor ");
        assert_eq!(c.look(), "bezgelor");
        c.set_custom_source_url("  https://m.example/x  ");
        assert_eq!(c.custom_source_url(), "https://m.example/x");

        assert_eq!(
            c.set_host(" \"Example.COM\" "),
            Ok("Example.COM".to_string())
        );
        assert_eq!(c.host(), "Example.COM");
        let err = c.set_host("a b").unwrap_err();
        assert!(err.contains("is not a server address"));
        assert_eq!(c.host(), "Example.COM", "a refused host changes nothing");
    }

    #[test]
    fn mirror_url_by_mode() {
        let e = env();
        let mut c = defaults_for(&e);
        assert_eq!(c.mirror_url().as_deref(), Some(CDN_BASE_URL));
        c.source_mode = Some("mirror".into());
        assert_eq!(c.mirror_url(), None);
        c.source_mode = Some("custom".into());
        c.custom_source_url = Some("  https://m.example/mirror  ".into());
        assert_eq!(
            c.mirror_url().as_deref(),
            Some("https://m.example/mirror"),
            "no slash is added"
        );
        c.custom_source_url = Some("ftp://m.example".into());
        assert_eq!(c.mirror_url(), None);
        c.custom_source_url = None;
        assert_eq!(c.mirror_url(), None);
        c.source_mode = None;
        assert_eq!(c.mirror_url().as_deref(), Some(CDN_BASE_URL));
    }

    #[test]
    fn source_problem_texts() {
        let e = env();
        let mut c = defaults_for(&e);
        assert_eq!(c.source_problem(), None);
        c.source_mode = Some("mirror".into());
        assert_eq!(c.source_problem(), None);
        c.source_mode = Some("custom".into());
        c.custom_source_url = Some("   ".into());
        assert_eq!(
            c.source_problem().as_deref(),
            Some("Enter a mirror address under Source first.")
        );
        for t in [
            "magnet:?xt=urn:btih:x",
            "MAGNET:abc",
            "https://x.example/a.TORRENT",
            "http://x.example/a.torrent",
        ] {
            c.custom_source_url = Some(t.into());
            assert_eq!(
                c.source_problem().as_deref(),
                Some("Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json."),
                "{t}"
            );
        }
        c.custom_source_url = Some("mirror.example".into());
        assert_eq!(
            c.source_problem().as_deref(),
            Some("The custom source must be an http:// or https:// address.")
        );
        c.custom_source_url = Some(" https://mirror.example/m/ ".into());
        assert_eq!(c.source_problem(), None);
    }

    #[test]
    fn from_json_rejects_what_the_csharp_rejects() {
        let d = Path::new("/x");
        assert!(LauncherConfig::from_json("", d).is_err());
        assert!(LauncherConfig::from_json("// c\n{}", d).is_err());
        assert!(LauncherConfig::from_json("{} trailing", d).is_err());
        assert_eq!(LauncherConfig::from_json("null", d), Ok(None));
        assert_eq!(
            LauncherConfig::from_json("{}", d).unwrap().unwrap(),
            LauncherConfig::defaults(d)
        );
        assert_eq!(
            LauncherConfig::defaults(d).mirror_root(),
            Some(d.join("mirror").to_str().unwrap())
        );
    }

    #[test]
    fn data_root_fallback_dir_is_separate_from_exe_dir() {
        // Guard against mixing the roots up: the fallback is only used when `data` cannot be made.
        let e = env();
        assert!(e.portable.root().starts_with(e.exe.path()));
        assert!(!e.portable.root().starts_with(e.fallback.path()));
    }

    #[test]
    fn server_mode_defaults_keeps_old_choices_and_picks_the_play_host() {
        let d = Path::new("/x");
        let c = LauncherConfig::defaults(d);
        assert_eq!(
            (c.server_mode(), c.play_host()),
            ("bezgelor", "bezgelor.com")
        );
        // a file from before ServerMode existed: the default host reads as Bezgelor ...
        let old = LauncherConfig::from_json(r#"{"Host":"bezgelor.com"}"#, d)
            .unwrap()
            .unwrap();
        assert_eq!(old.server_mode.as_deref(), Some("bezgelor"));
        // ... and any other host as Custom, so Play still connects where it did
        let old = LauncherConfig::from_json(r#"{"Host":"localhost:6600"}"#, d)
            .unwrap()
            .unwrap();
        assert_eq!(
            (old.server_mode(), old.play_host()),
            ("custom", "localhost:6600")
        );
        // Bezgelor mode ignores the saved Custom server
        let mut c = LauncherConfig::from_json(r#"{"Host":"localhost","ServerMode":"bezgelor"}"#, d)
            .unwrap()
            .unwrap();
        assert_eq!((c.host(), c.play_host()), ("localhost", "bezgelor.com"));
        c.set_server_mode("custom");
        assert_eq!(c.play_host(), "localhost");
        c.set_server_mode("nonsense");
        assert_eq!(c.server_mode(), "custom");
        assert!(c.to_json().contains("\"ServerMode\": \"custom\""));
        // a bad saved value is worked out from Host again
        let c = LauncherConfig::from_json(r#"{"Host":"h.example","ServerMode":5}"#, d);
        assert!(c.is_err());
        let c = LauncherConfig::from_json(r#"{"Host":"h.example","ServerMode":"x"}"#, d)
            .unwrap()
            .unwrap();
        assert_eq!(c.server_mode(), "custom");
    }

    // ---- config-7, config-9, config-10 ------------------------------------------------------------

    /// Encode `text` as UTF-16 with a byte-order mark, as Windows PowerShell 5.1 and Notepad's
    /// "Unicode" option write it.
    fn utf16_bytes(text: &str, big_endian: bool) -> Vec<u8> {
        let mut out: Vec<u8> = if big_endian {
            vec![0xFE, 0xFF]
        } else {
            vec![0xFF, 0xFE]
        };
        for u in text.encode_utf16() {
            let b = if big_endian {
                u.to_be_bytes()
            } else {
                u.to_le_bytes()
            };
            out.extend_from_slice(&b);
        }
        out
    }

    #[test]
    fn an_unusable_saved_host_gets_a_startup_note_naming_it() {
        for bad in ["my_server.lan", "example.com/", "my server", "a b.example"] {
            let e = env();
            e.write(&REAL_SHAPE.replace(
                "\"Host\": \"bezgelor.com\"",
                &format!("\"Host\": \"{bad}\""),
            ));
            let out = e.load();
            assert_eq!(out.config.host(), "bezgelor.com", "{bad}");
            assert_eq!(out.notes.len(), 1, "{bad}: {:?}", out.notes);
            assert!(out.notes[0].contains(bad), "{bad}: {}", out.notes[0]);
            assert!(out.notes[0].contains("bezgelor.com"), "{}", out.notes[0]);
        }
    }

    #[test]
    fn usable_blank_and_missing_hosts_give_no_note() {
        for text in [
            REAL_SHAPE.to_string(),
            REAL_SHAPE.replace("\"Host\": \"bezgelor.com\"", "\"Host\": \"Example.COM\""),
            REAL_SHAPE.replace("\"Host\": \"bezgelor.com\"", "\"Host\": \"\""),
            REAL_SHAPE.replace("\"Host\": \"bezgelor.com\"", "\"Host\": null"),
            r#"{"Language":"en"}"#.to_string(),
        ] {
            let e = env();
            e.write(&text);
            let out = e.load();
            assert!(out.notes.is_empty(), "{text}: {:?}", out.notes);
        }
        // a missing file (first start) has nothing to report either
        assert!(env().load().notes.is_empty());
    }

    #[test]
    fn a_replaced_unusable_host_does_not_leave_the_custom_mode_behind() {
        // No ServerMode key: the mode is worked out from the host, and the host that is
        // replaced by the default server must not leave `custom` next to it.
        for bad in ["my_server.lan", "example.com/", "my server"] {
            let e = env();
            e.write(&format!(r#"{{"Host":"{bad}"}}"#));
            let out = e.load();
            assert_eq!(out.config.host(), "bezgelor.com", "{bad}");
            assert_eq!(out.config.server_mode(), "bezgelor", "{bad}");
            let saved = e.read();
            assert!(
                saved.contains("\"ServerMode\": \"bezgelor\""),
                "{bad}: {saved}"
            );
            // a second start is quiet and unchanged
            let again = e.load();
            assert!(again.notes.is_empty());
            assert_eq!(again.config.server_mode(), "bezgelor");
        }
        // A good custom host in a file with no mode is still Custom.
        let e = env();
        e.write(r#"{"Host":"play.example.org"}"#);
        assert_eq!(e.load().config.server_mode(), "custom");
        // A mode the player chose is kept as written.
        let e = env();
        e.write(r#"{"Host":"my_server.lan","ServerMode":"custom"}"#);
        assert_eq!(e.load().config.server_mode(), "custom");
    }

    fn make_old(path: &Path, age: std::time::Duration) {
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(std::time::SystemTime::now() - age).unwrap();
    }

    #[test]
    fn a_load_removes_old_leftover_temp_files_and_nothing_else() {
        let e = env();
        e.write(REAL_SHAPE);
        let dir = e.portable.root().to_path_buf();
        let hour3 = std::time::Duration::from_secs(3 * 3600);
        // leftovers of crashed saves (old), a fresh one (a save may be running), and look-alikes
        let old_a = dir.join("config.json.4242-0.tmp");
        let old_b = dir.join("config.json.7-12.tmp");
        let fresh = dir.join("config.json.4243-1.tmp");
        let others = [
            "config.json.tmp",
            "config.json.x-1.tmp",
            "config.json.1-.tmp",
            "config.json.1-2-3.tmp",
            "config.json.bad",
            "other.json.1-2.tmp",
            "notes.txt",
        ];
        for p in [&old_a, &old_b, &fresh] {
            fs::write(p, b"partial").unwrap();
        }
        make_old(&old_a, hour3);
        make_old(&old_b, hour3);
        for n in others {
            fs::write(dir.join(n), b"keep").unwrap();
            make_old(&dir.join(n), hour3);
        }
        // an old FOLDER with a leftover name is not a file and stays
        let folder = dir.join("config.json.9-9.tmp");
        fs::create_dir(&folder).unwrap();

        let out = e.load();
        assert!(out.problem.is_none() && out.save_error.is_none());
        assert!(!old_a.exists() && !old_b.exists());
        assert!(
            fresh.exists(),
            "a recent temp file may belong to a running save"
        );
        assert!(folder.is_dir());
        for n in others {
            assert!(dir.join(n).exists(), "{n} must stay");
        }
        assert_eq!(e.read(), REAL_SHAPE);
    }

    #[test]
    fn sweeping_with_no_age_limit_removes_every_leftover() {
        let e = env();
        e.write(REAL_SHAPE);
        let leftover = e.portable.root().join("config.json.1-1.tmp");
        fs::write(&leftover, b"x").unwrap();
        sweep_stale_temps(&e.cfg_path(), std::time::Duration::ZERO);
        assert!(!leftover.exists());
        // a missing folder is not an error
        sweep_stale_temps(
            &e.exe.path().join("nope").join("config.json"),
            std::time::Duration::ZERO,
        );
    }

    #[test]
    fn a_long_or_odd_unusable_host_is_shortened_in_the_note() {
        let e = env();
        let long = "x_".repeat(200);
        e.write(&format!(r#"{{"Host":"{long}\u0007"}}"#));
        let note = e.load().notes.remove(0);
        assert!(note.len() < 300, "{} bytes", note.len());
        assert!(!note.contains('\u{7}'));
    }

    #[test]
    fn a_default_server_written_as_a_url_is_bezgelor_not_custom() {
        let d = Path::new("/x");
        for host in [
            "https://BezGelor.com/",
            "http://bezgelor.com",
            "BEZGELOR.COM",
            "  bezgelor.com  ",
            "\\\"bezgelor.com\\\"",
        ] {
            let json = format!(r#"{{"Host":"{host}"}}"#);
            let c = LauncherConfig::from_json(&json, d).unwrap().unwrap();
            assert_eq!(c.server_mode.as_deref(), Some("bezgelor"), "{host}");
        }
        // another server, also as a URL, still counts as Custom
        let c = LauncherConfig::from_json(r#"{"Host":"https://other.example:6600/"}"#, d)
            .unwrap()
            .unwrap();
        assert_eq!(c.server_mode.as_deref(), Some("custom"));
        // the accessor for an unknown saved mode judges the same way
        let c =
            LauncherConfig::from_json(r#"{"Host":"https://BezGelor.com/","ServerMode":"x"}"#, d)
                .unwrap()
                .unwrap();
        assert_eq!(c.server_mode(), "bezgelor");
    }

    #[test]
    fn a_url_default_server_stays_bezgelor_after_a_full_load() {
        let e = env();
        e.write(r#"{"Host":"https://BezGelor.com/"}"#);
        let out = e.load();
        assert_eq!(out.config.server_mode(), "bezgelor");
        assert!(out.notes.is_empty());
        assert!(e.read().contains("\"ServerMode\": \"bezgelor\""));
    }

    #[test]
    fn utf16_and_utf8_bom_files_load() {
        for bytes in [
            utf16_bytes(REAL_SHAPE, false),
            utf16_bytes(REAL_SHAPE, true),
            [&[0xEF, 0xBB, 0xBF][..], REAL_SHAPE.as_bytes()].concat(),
            REAL_SHAPE.as_bytes().to_vec(),
        ] {
            let e = env();
            fs::create_dir_all(e.portable.root()).unwrap();
            fs::write(e.cfg_path(), &bytes).unwrap();
            let out = e.load();
            assert!(out.problem.is_none(), "{:?}", out.problem);
            assert!(!e.bad().exists());
            assert_eq!(out.config.game_directory(), Some("/games/wildstar"));
            assert_eq!(out.config.mirror_root(), Some("/opt/nu/mirror"));
            assert_eq!(fs::read(e.cfg_path()).unwrap(), bytes, "not rewritten");
        }
    }

    #[test]
    fn utf16_with_non_ascii_text_decodes() {
        let text = REAL_SHAPE.replace("/games/wildstar", "/spiele/Übung \u{1F3AE}");
        let e = env();
        fs::create_dir_all(e.portable.root()).unwrap();
        fs::write(e.cfg_path(), utf16_bytes(&text, false)).unwrap();
        let out = e.load();
        assert!(out.problem.is_none(), "{:?}", out.problem);
        assert_eq!(out.config.game_directory(), Some("/spiele/Übung \u{1F3AE}"));
    }

    #[test]
    fn a_broken_utf16_file_is_reported_with_its_encoding() {
        let e = env();
        fs::create_dir_all(e.portable.root()).unwrap();
        // BOM, then an odd number of bytes
        let mut odd = utf16_bytes("{}", false);
        odd.push(b'x');
        // BOM, then a lone high surrogate
        let mut lone = vec![0xFF, 0xFE, 0x00, 0xD8];
        lone.extend_from_slice(&utf16_bytes("{}", false)[2..]);
        for bytes in [odd, lone] {
            fs::write(e.cfg_path(), &bytes).unwrap();
            let out = e.load();
            let problem = out.problem.expect("unusable");
            assert!(problem.contains("UTF-16"), "{problem}");
            assert!(out.set_aside.is_some());
            fs::remove_file(e.cfg_path()).ok();
            for entry in fs::read_dir(e.portable.root()).unwrap() {
                let n = entry.unwrap().path();
                if n.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("config.json.bad")
                {
                    fs::remove_file(n).unwrap();
                }
            }
        }
    }

    #[test]
    fn utf16_without_a_bom_is_named_as_such() {
        let e = env();
        fs::create_dir_all(e.portable.root()).unwrap();
        let bytes: Vec<u8> = utf16_bytes("{}", false)[2..].to_vec();
        fs::write(e.cfg_path(), bytes).unwrap();
        let problem = e.load().problem.expect("unusable");
        assert!(
            problem.contains("UTF-16") && problem.contains("UTF-8"),
            "{problem}"
        );
    }

    #[test]
    fn retry_set_aside_reads_a_utf16_file_as_usable() {
        let e = env();
        fs::create_dir_all(e.portable.root()).unwrap();
        fs::write(e.cfg_path(), utf16_bytes(REAL_SHAPE, false)).unwrap();
        let err = LauncherConfig::retry_set_aside(&e.portable).unwrap_err();
        assert!(err.contains("can be read again"), "{err}");
        assert!(e.cfg_path().exists() && !e.bad().exists());
    }
}
