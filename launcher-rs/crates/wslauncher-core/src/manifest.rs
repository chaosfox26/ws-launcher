//! The web mirror's `manifest.json`: parsing and validation (SPEC-A 8.5, findings F5 and F6).
//!
//! The manifest comes from the network, so every path is checked before it is used: plain relative names
//! only, no `..`. A path that fails is refused, never cleaned up.
//!
//! ```json
//! { "version": "16042",
//!   "files": [ { "path": "blocks.idx", "size": 6314436, "sha256": "<64 lowercase hex>" } ] }
//! ```
//!
//! Property names are matched case-insensitively (like the C# `PropertyNameCaseInsensitive`).

use crate::error::{Error, Result};
use serde_json::Value;
use std::collections::HashSet;

/// The manifest file name, relative to the mirror's base URL.
pub const MANIFEST_NAME: &str = "manifest.json";
/// The big data file of a mirror.
pub const PACK_NAME: &str = "blocks.pack";
/// The block index of a mirror.
pub const IDX_NAME: &str = "blocks.idx";

/// Most entries a manifest may list. The real 16042 manifest has 16; the cap only stops a hostile file
/// (up to the 32 MiB download limit) from making the checks below run for minutes (audit net-8).
pub const MAX_ENTRIES: usize = 1024;

/// Longest manifest version that is kept (audit formats-11).
pub const MAX_VERSION_LEN: usize = 32;

/// Most characters of a refused path that an error message shows (audit formats-10).
const SHOWN_PATH_CHARS: usize = 120;

/// Paths every usable manifest lists (SPEC-A 8.5 "required paths"), in the order they are checked.
pub const REQUIRED_PATHS: [&str; 4] = [
    PACK_NAME,
    IDX_NAME,
    "16042/Patch.index.bin",
    "16042/Bootstrap.index.bin",
];

/// Files a complete 16042 mirror also has. A manifest without them still validates (F5) but the install
/// would be incomplete, so `Manifest::warnings` names them.
pub const EXPECTED_EXTRAS: [&str; 6] = [
    "Wildstar.exe",
    "layouts/ClientData.layout",
    "layouts/ClientDataEN.layout",
    "layouts/ClientDataDE.layout",
    "layouts/ClientDataFR.layout",
    "layouts/LauncherData.layout",
];

/// One validated manifest entry. `path` uses `/` separators and has been checked by [`is_safe_path`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub size: u64,
    /// 64 lowercase hex characters.
    pub sha256: String,
}

/// A validated manifest. Only [`Manifest::parse`] and [`RawManifest::validate`] create one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// `"16042"` on the real CDN. Kept only when it is at most [`MAX_VERSION_LEN`] characters of
    /// `[0-9A-Za-z._-]`; anything else (or no version) is `None`, because the text is shown in the menu.
    pub version: Option<String>,
    pub files: Vec<ManifestFile>,
}

/// One entry as written in the file, before any check. Missing `size` is 0 (as in the C# deserializer);
/// a missing or null `path` / `sha256` is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawFile {
    pub path: Option<String>,
    pub size: i64,
    pub sha256: Option<String>,
}

/// A manifest as written in the file, before any check. The live probe only needs this much.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawManifest {
    /// Same rule as [`Manifest::version`]: `None` unless short and plain (audit formats-11).
    pub version: Option<String>,
    /// `None` when `files` is missing or null.
    pub files: Option<Vec<RawFile>>,
}

/// A path from the manifest, made safe to put in a message: shown with `{:?}`, so control characters and
/// terminal escapes appear as `\u{1b}` instead of being sent to the screen, and cut so that the shown
/// text (after escaping) is at most [`SHOWN_PATH_CHARS`] characters between the quotes. `...` follows the
/// closing quote when it was cut.
fn shown_path(p: &str) -> String {
    let mut out = String::from("\"");
    let mut shown = 0;
    let mut cut = false;
    for c in p.chars() {
        // `{:?}` of a one-character string is `"` + the escaped character + `"`.
        let one = format!("{:?}", c.to_string());
        let esc = &one[1..one.len() - 1];
        let n = esc.chars().count();
        if shown + n > SHOWN_PATH_CHARS {
            cut = true;
            break;
        }
        out.push_str(esc);
        shown += n;
    }
    out.push('"');
    if cut {
        out.push_str("...");
    }
    out
}

/// A version the menu may show: short and plain (audit formats-11).
fn is_plain_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= MAX_VERSION_LEN
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// True for a name the cache uses for its own resume files (`x.part`, `x.sha256`), any letter case.
fn is_bookkeeping_name(path: &str) -> bool {
    let b = path.as_bytes();
    [".part".as_bytes(), ".sha256".as_bytes()]
        .iter()
        .any(|ext| b.len() >= ext.len() && b[b.len() - ext.len()..].eq_ignore_ascii_case(ext))
}

fn bad_json(why: impl std::fmt::Display) -> Error {
    Error::msg(format!("The mirror's manifest could not be read: {why}"))
}

/// Look up a property ignoring ASCII case. serde_json's map is sorted by key and keeps one value per exact
/// spelling, so of several spellings of one name (`Version` and `version`) the one that sorts last wins;
/// this is not the order of the file, and not what .NET does (audit formats-12).
fn prop<'a>(obj: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a Value> {
    obj.iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

fn opt_string(v: Option<&Value>, what: &str) -> Result<Option<String>> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad_json(format!("`{what}` must be text"))),
    }
}

impl RawManifest {
    /// Read the JSON text. Wrong JSON, or a wrong type for a property (for example a text `size`), is an
    /// error with the text `The mirror's manifest could not be read: ...` (C#: a `JsonException`).
    pub fn parse(text: &str) -> Result<RawManifest> {
        // A UTF-8 byte order mark is skipped (some editors add one).
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let root: Value = serde_json::from_str(text).map_err(bad_json)?;
        let obj = match &root {
            Value::Object(o) => o,
            _ => return Err(bad_json("the top level must be an object")),
        };
        // The version text ends up in the menu (the live probe prints it), so it is dropped unless it is
        // short and plain; a 5 MB or escape-sequence version never leaves this function (audit formats-11).
        let version = opt_string(prop(obj, "version"), "version")?.filter(|v| is_plain_version(v));
        let files = match prop(obj, "files") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        // C#: a null entry becomes a null record; its path is reported as unsafe.
                        Value::Null => out.push(RawFile {
                            path: None,
                            size: 0,
                            sha256: None,
                        }),
                        Value::Object(o) => {
                            let size = match prop(o, "size") {
                                None | Some(Value::Null) => 0,
                                Some(Value::Number(n)) => n
                                    .as_i64()
                                    .ok_or_else(|| bad_json("`size` is not a whole number"))?,
                                Some(_) => return Err(bad_json("`size` must be a number")),
                            };
                            out.push(RawFile {
                                path: opt_string(prop(o, "path"), "path")?,
                                size,
                                sha256: opt_string(prop(o, "sha256"), "sha256")?,
                            });
                        }
                        _ => return Err(bad_json("`files` must list objects")),
                    }
                }
                Some(out)
            }
            Some(_) => return Err(bad_json("`files` must be a list")),
        };
        Ok(RawManifest { version, files })
    }

    /// Sum of all sizes and number of entries (what the live probe prints). A missing list counts as empty.
    pub fn summary(&self) -> (usize, i64) {
        match &self.files {
            None => (0, 0),
            Some(f) => (
                f.len(),
                f.iter().fold(0i64, |a, e| a.saturating_add(e.size)),
            ),
        }
    }

    /// Apply the checks of SPEC-A 8.5 in order, with the exact error texts.
    pub fn validate(&self) -> Result<Manifest> {
        let raw = match &self.files {
            Some(f) if !f.is_empty() => f,
            _ => return Err(Error::msg("The mirror's manifest lists no files.")),
        };
        // Checked first and before any per-entry work, so a huge list costs nothing.
        if raw.len() > MAX_ENTRIES {
            return Err(Error::msg(format!(
                "The mirror's manifest lists too many files ({}; the limit is {MAX_ENTRIES}).",
                raw.len()
            )));
        }
        // A set, not a list: a `Vec::contains` here made the check grow with the square of the count.
        let mut seen: HashSet<String> = HashSet::with_capacity(raw.len());
        let mut files = Vec::with_capacity(raw.len());
        for f in raw {
            let path = match f.path.as_deref() {
                Some(p) if is_safe_path(p) => p,
                other => {
                    return Err(Error::msg(format!(
                        "The mirror's manifest has an unsafe path: {}",
                        shown_path(other.unwrap_or(""))
                    )));
                }
            };
            // The cache keeps `x.part` and `x.sha256` next to a download; an entry with such a name
            // would collide with them and break the resume (audit formats-4).
            if is_bookkeeping_name(path) {
                return Err(Error::msg(format!(
                    "The mirror's manifest lists {}, a name the launcher keeps for its own resume files (.part and .sha256).",
                    shown_path(path)
                )));
            }
            let sha = match f.sha256.as_deref() {
                Some(s) if f.size >= 0 && is_hex64(s) => s,
                _ => {
                    return Err(Error::msg(format!(
                        "The mirror's manifest has a bad entry for {}.",
                        shown_path(path)
                    )));
                }
            };
            let key = path.to_ascii_lowercase();
            if !seen.insert(key) {
                return Err(Error::msg(format!(
                    "The mirror's manifest lists {} twice.",
                    shown_path(path)
                )));
            }
            files.push(ManifestFile {
                path: path.to_string(),
                size: f.size as u64,
                sha256: sha.to_string(),
            });
        }
        // The required names are compared exactly: the Linux cache is case-sensitive, so `BLOCKS.PACK`
        // would be downloaded and then never found as `blocks.pack` (audit formats-7).
        for need in REQUIRED_PATHS {
            if files.iter().any(|f| f.path == need) {
                continue;
            }
            return Err(match files.iter().find(|f| f.path.eq_ignore_ascii_case(need)) {
                Some(other) => Error::msg(format!(
                    "The mirror's manifest spells {need} as {}: the letter case must match exactly.",
                    shown_path(&other.path)
                )),
                None => Error::msg(format!("The mirror's manifest is missing {need}.")),
            });
        }
        Ok(Manifest {
            // Already filtered in `RawManifest::parse`; filtered again so a hand-built `RawManifest` is safe too.
            version: self.version.clone().filter(|v| is_plain_version(v)),
            files,
        })
    }
}

impl Manifest {
    /// Parse and validate in one step.
    pub fn parse(text: &str) -> Result<Manifest> {
        RawManifest::parse(text)?.validate()
    }

    /// Sum of all file sizes (stops at `u64::MAX` instead of overflowing on absurd sizes).
    pub fn total_size(&self) -> u64 {
        self.files
            .iter()
            .fold(0u64, |a, f| a.saturating_add(f.size))
    }

    /// Find an entry by path, ignoring ASCII case.
    pub fn find(&self, path: &str) -> Option<&ManifestFile> {
        self.files
            .iter()
            .find(|f| f.path.eq_ignore_ascii_case(path))
    }

    /// Things that make the install incomplete although the manifest is valid (finding F5). They are
    /// warnings, never errors: a missing layout means that archive is not rebuilt, a missing `Wildstar.exe`
    /// means no launcher exe. The caller must show them loudly.
    pub fn warnings(&self) -> Vec<String> {
        EXPECTED_EXTRAS
            .iter()
            .filter(|name| self.find(name).is_none())
            .map(|name| {
                if name.starts_with("layouts/") {
                    format!(
                        "The mirror's manifest does not list {name}: that part of the client will not be rebuilt."
                    )
                } else {
                    format!("The mirror's manifest does not list {name}: the install will lack it.")
                }
            })
            .collect()
    }
}

/// Equivalent of `^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*$` with no `.` or `..` component and no leniency
/// for a trailing newline (the .NET `$` accepts one; that was a bug, F6). Also refuses Windows device
/// names (`NUL`, `aux.bin`, `COM1`...) and a name ending in `.`, which the web cache would write wrongly
/// on Windows.
pub fn is_safe_path(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    p.split('/').all(|c| {
        !c.is_empty()
            && c != "."
            && c != ".."
            // Windows device names, and a name ending in `.` (Windows drops it): same rule as the
            // index names. A component of only dots such as `...` stays accepted, as before.
            && !crate::archive::is_reserved_device_name(c)
            && !(c.ends_with('.') && c.bytes().any(|b| b != b'.'))
            && c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
    })
}

/// `^[0-9a-f]{64}$`, strict.
pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "5aa6e88d57b74206fc41b9e0aa49cdee65f22ba7f45029b05cb9da99e66cc260";

    fn entry(path: &str, size: i64) -> String {
        format!(r#"{{"path":"{path}","size":{size},"sha256":"{H}"}}"#)
    }

    fn good_files() -> Vec<String> {
        vec![
            entry("blocks.idx", 10),
            entry("16042/Patch.index.bin", 20),
            entry("16042/Bootstrap.index.bin", 20),
            entry("blocks.pack", 1000),
        ]
    }

    fn manifest(entries: &[String]) -> String {
        format!(r#"{{"version":"16042","files":[{}]}}"#, entries.join(","))
    }

    fn err(text: &str) -> String {
        Manifest::parse(text).unwrap_err().to_string()
    }

    #[test]
    fn parses_a_good_manifest_and_sums() {
        let m = Manifest::parse(&manifest(&good_files())).unwrap();
        assert_eq!(m.version.as_deref(), Some("16042"));
        assert_eq!(m.files.len(), 4);
        assert_eq!(m.total_size(), 1050);
        assert_eq!(m.find("BLOCKS.PACK").unwrap().size, 1000);
    }

    #[test]
    fn total_size_saturates_instead_of_overflowing() {
        // Each entry may be up to i64::MAX; three of them are more than u64::MAX.
        let big = i64::MAX;
        let m = Manifest::parse(&manifest(&[
            entry("blocks.idx", big),
            entry("16042/Patch.index.bin", big),
            entry("16042/Bootstrap.index.bin", big),
            entry("blocks.pack", 1000),
        ]))
        .unwrap();
        assert_eq!(m.total_size(), u64::MAX);
    }

    #[test]
    fn property_names_are_case_insensitive() {
        let t = format!(
            r#"{{"Version":"7","FILES":[{{"Path":"blocks.pack","SIZE":5,"Sha256":"{H}"}}]}}"#
        );
        let raw = RawManifest::parse(&t).unwrap();
        assert_eq!(raw.version.as_deref(), Some("7"));
        assert_eq!(raw.files.unwrap()[0].size, 5);
    }

    #[test]
    fn no_files_is_refused() {
        assert_eq!(
            err(r#"{"version":"1"}"#),
            "The mirror's manifest lists no files."
        );
        assert_eq!(
            err(r#"{"files":null}"#),
            "The mirror's manifest lists no files."
        );
        assert_eq!(
            err(r#"{"files":[]}"#),
            "The mirror's manifest lists no files."
        );
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for bad in [
            "../evil", "a/../b", "a/./b", ".", "..", "/abs", "a//b", "a/", "", "a b", "a\\b",
            "a\nb", "a\n", "ä", "C:/x", "a:b", "a?b",
        ] {
            let json_path = bad.replace('\\', "\\\\").replace('\n', "\\n");
            let t = manifest(&[entry(&json_path, 1)]);
            assert_eq!(
                err(&t),
                format!("The mirror's manifest has an unsafe path: {bad:?}"),
                "path {bad:?}"
            );
        }
    }

    #[test]
    fn null_path_is_unsafe() {
        let t = r#"{"files":[{"size":1,"sha256":null}]}"#;
        assert_eq!(err(t), "The mirror's manifest has an unsafe path: \"\"");
        assert_eq!(
            err(r#"{"files":[null]}"#),
            "The mirror's manifest has an unsafe path: \"\""
        );
    }

    #[test]
    fn safe_paths_pass() {
        for ok in [
            "a",
            "blocks.pack",
            "16042/Patch.index.bin",
            "a-b_c.d/e",
            "...",
            "a/.../b",
            ".hidden",
        ] {
            assert!(is_safe_path(ok), "{ok}");
        }
        assert!(!is_safe_path("a/b/"));
    }

    #[test]
    fn windows_device_names_and_trailing_dots_are_refused() {
        for bad in [
            "NUL",
            "aux.bin",
            "dir/Con.txt",
            "com1",
            "a/LPT9.dat",
            "file.",
            "a./b",
        ] {
            assert!(!is_safe_path(bad), "{bad:?}");
        }
        for ok in ["nulls", "COM10", "console.txt", "a.b"] {
            assert!(is_safe_path(ok), "{ok}");
        }
    }

    #[test]
    fn bad_entries_are_refused() {
        let neg = manifest(&[entry("blocks.pack", -1)]);
        assert_eq!(
            err(&neg),
            "The mirror's manifest has a bad entry for \"blocks.pack\"."
        );
        let short = r#"{"files":[{"path":"x","size":1,"sha256":"abc"}]}"#;
        assert_eq!(
            err(short),
            "The mirror's manifest has a bad entry for \"x\"."
        );
        let upper = format!(
            r#"{{"files":[{{"path":"x","size":1,"sha256":"{}"}}]}}"#,
            H.to_uppercase()
        );
        assert_eq!(
            err(&upper),
            "The mirror's manifest has a bad entry for \"x\"."
        );
        let nohash = r#"{"files":[{"path":"x","size":1}]}"#;
        assert_eq!(
            err(nohash),
            "The mirror's manifest has a bad entry for \"x\"."
        );
        // trailing newline after the hash is not accepted either
        let nl = format!(r#"{{"files":[{{"path":"x","size":1,"sha256":"{H}\n"}}]}}"#);
        assert_eq!(err(&nl), "The mirror's manifest has a bad entry for \"x\".");
    }

    #[test]
    fn missing_size_means_zero() {
        let t = format!(r#"{{"files":[{{"path":"zero","sha256":"{H}"}}]}}"#);
        let raw = RawManifest::parse(&t).unwrap();
        assert_eq!(raw.files.unwrap()[0].size, 0);
    }

    #[test]
    fn zero_size_entries_are_valid() {
        let mut f = good_files();
        f.push(entry("empty.txt", 0));
        let m = Manifest::parse(&manifest(&f)).unwrap();
        assert_eq!(m.find("empty.txt").unwrap().size, 0);
    }

    #[test]
    fn duplicates_are_case_insensitive() {
        let mut f = good_files();
        f.push(entry("BLOCKS.IDX", 1));
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest lists \"BLOCKS.IDX\" twice."
        );
    }

    #[test]
    fn too_many_entries_are_refused_before_any_entry_is_checked() {
        // MAX_ENTRIES + 1 entries, all with an unsafe path: the count error must win, which also proves
        // the cap is applied before the per-entry work.
        let many: Vec<String> = (0..=MAX_ENTRIES).map(|_| entry("../x", 1)).collect();
        assert_eq!(
            err(&manifest(&many)),
            format!(
                "The mirror's manifest lists too many files ({}; the limit is {MAX_ENTRIES}).",
                MAX_ENTRIES + 1
            )
        );
    }

    #[test]
    fn a_manifest_at_the_cap_is_still_accepted_and_checked_quickly() {
        let mut f = good_files();
        for i in 0..(MAX_ENTRIES - f.len()) {
            f.push(entry(&format!("extra/file{i}.bin"), 1));
        }
        assert_eq!(f.len(), MAX_ENTRIES);
        let started = std::time::Instant::now();
        let m = Manifest::parse(&manifest(&f)).unwrap();
        assert_eq!(m.files.len(), MAX_ENTRIES);
        assert!(started.elapsed().as_secs() < 5);
        // and a duplicate at the very end is still found
        f.pop();
        f.push(entry("EXTRA/file0.bin", 1));
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest lists \"EXTRA/file0.bin\" twice."
        );
    }

    #[test]
    fn required_paths_in_order() {
        let none = manifest(&[entry("version.txt", 6)]);
        assert_eq!(err(&none), "The mirror's manifest is missing blocks.pack.");
        let f: Vec<String> = good_files()
            .into_iter()
            .filter(|e| !e.contains("Bootstrap"))
            .collect();
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest is missing 16042/Bootstrap.index.bin."
        );
        let f: Vec<String> = good_files()
            .into_iter()
            .filter(|e| !e.contains("blocks.idx"))
            .collect();
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest is missing blocks.idx."
        );
    }

    #[test]
    fn required_paths_must_match_letter_case_exactly() {
        // The Linux cache is case-sensitive: a mirror that spells `blocks.pack` as `BLOCKS.PACK` would
        // download everything and then fail with a misleading "Block ... is not in the mirror" (audit
        // formats-7). It is refused up front, with a message that says what to fix.
        let f = vec![
            entry("BLOCKS.PACK", 1),
            entry("blocks.idx", 1),
            entry("16042/Patch.index.bin", 20),
            entry("16042/Bootstrap.index.bin", 20),
        ];
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest spells blocks.pack as \"BLOCKS.PACK\": the letter case must match exactly."
        );
        let f = vec![
            entry("blocks.pack", 1),
            entry("Blocks.Idx", 1),
            entry("16042/patch.index.bin", 20),
            entry("16042/Bootstrap.index.bin", 20),
        ];
        assert_eq!(
            err(&manifest(&f)),
            "The mirror's manifest spells blocks.idx as \"Blocks.Idx\": the letter case must match exactly."
        );
        // Exact names still pass, and `find` stays case-insensitive for the extras.
        let m = Manifest::parse(&manifest(&good_files())).unwrap();
        assert!(m.find("BLOCKS.PACK").is_some());
    }

    #[test]
    fn bookkeeping_names_are_refused() {
        // `x.part` and `x.sha256` are the cache's own resume files (audit formats-4).
        for bad in [
            "blocks.pack.part",
            "blocks.pack.sha256",
            "a/b.sha256",
            "x.PART",
            "dir/File.Sha256",
            ".part",
        ] {
            let mut f = good_files();
            f.push(entry(bad, 1));
            assert_eq!(
                err(&manifest(&f)),
                format!(
                    "The mirror's manifest lists {bad:?}, a name the launcher keeps for its own resume files (.part and .sha256)."
                ),
                "{bad}"
            );
        }
        // A name that merely contains the text is fine.
        let mut f = good_files();
        f.push(entry("a.part.bin", 1));
        f.push(entry("sha256.txt", 1));
        f.push(entry("a.partial", 1));
        assert!(Manifest::parse(&manifest(&f)).is_ok());
    }

    #[test]
    fn unsafe_path_error_is_escaped_and_cut_short() {
        // Escape sequences and newlines must not reach the terminal or a toast raw (audit formats-10).
        let t = manifest(&[entry("a\\u001b[31mred\\nline", 1)]);
        let e = err(&t);
        assert_eq!(
            e,
            "The mirror's manifest has an unsafe path: \"a\\u{1b}[31mred\\nline\""
        );
        assert!(!e.contains('\u{1b}') && !e.contains('\n'));
        // A very long path is cut to 120 characters, then marked.
        let long = "a/".repeat(300);
        let e = err(&manifest(&[entry(&format!("{long}.."), 1)]));
        let shown = e
            .strip_prefix("The mirror's manifest has an unsafe path: ")
            .unwrap();
        assert!(shown.ends_with("\"..."), "{shown}");
        assert!(shown.chars().count() <= 120 + 2 + 3, "{}", shown.len());
        assert!(shown.starts_with("\"a/a/a/"));
        assert_eq!(shown.matches('a').count(), 60);
        // Escapes count towards the limit: 120 control characters must not give a 600-character message.
        let t = manifest(&[entry(&"\\u0007".repeat(120), 1)]);
        let e = err(&t);
        assert!(
            e.chars().count() < 120 + 2 + 3 + 60,
            "{}",
            e.chars().count()
        );
        assert!(e.ends_with("\"..."), "{e}");
        // A path exactly at the limit is not marked.
        let at_limit = "b".repeat(118) + "//";
        let e = err(&manifest(&[entry(&at_limit, 1)]));
        assert!(e.ends_with('"'), "{e}");
    }

    #[test]
    fn the_version_is_kept_only_when_short_and_plain() {
        let with = |v: &str| {
            let t = format!(
                r#"{{"version":"{v}","files":[{}]}}"#,
                good_files().join(",")
            );
            Manifest::parse(&t).unwrap().version
        };
        assert_eq!(with("16042").as_deref(), Some("16042"));
        assert_eq!(with("1.2.3-rc_4").as_deref(), Some("1.2.3-rc_4"));
        let ok32 = "v".repeat(32);
        assert_eq!(with(&ok32).as_deref(), Some(ok32.as_str()));
        assert_eq!(with(&"v".repeat(33)), None);
        assert_eq!(with(""), None);
        assert_eq!(with("1 2"), None);
        assert_eq!(with("\\u001b[2J"), None);
        assert_eq!(with("\\u202eabc"), None);
        assert_eq!(with("\u{e4}"), None);
        let huge = "9".repeat(5_000_000);
        assert_eq!(with(&huge), None);
        // The raw manifest (what the live probe prints in the menu) follows the same rule (formats-11).
        for (text, want) in [
            (r#"{"version":"a b"}"#, None),
            (r#"{"version":"16042"}"#, Some("16042")),
            (r#"{"version":"\u001b[2J"}"#, None),
            (r#"{"files":[]}"#, None),
        ] {
            let raw = RawManifest::parse(text).unwrap();
            assert_eq!(raw.version.as_deref(), want, "{text}");
        }
        let huge = format!(r#"{{"version":"{}\u001b[2J"}}"#, "9".repeat(5_000_000));
        assert_eq!(RawManifest::parse(&huge).unwrap().version, None);
    }

    #[test]
    fn bad_entry_and_twice_messages_cut_a_huge_path() {
        // A 2 MB path must not become a 2 MB error message (audit formats-10).
        let long = "a".repeat(2_000_000);
        let e = err(&manifest(&[format!(
            r#"{{"path":"{long}","size":1,"sha256":"zz"}}"#
        )]));
        assert!(
            e.starts_with("The mirror's manifest has a bad entry for \"aaa"),
            "{}",
            &e[..80]
        );
        assert!(e.len() < 300, "{}", e.len());
        let one = entry(&long, 1);
        let two = entry(&long.to_uppercase(), 1);
        let e = err(&manifest(&[one, two]));
        assert!(e.ends_with("\"... twice."), "{}", &e[e.len() - 20..]);
        assert!(e.len() < 300, "{}", e.len());
    }

    #[test]
    fn two_spellings_of_a_property_take_the_one_that_sorts_last() {
        // serde_json's map is sorted, so of "Version" and "version" the lower-case one sorts last
        // (audit formats-12). This pins what the code does, not what .NET would do.
        let t = r#"{"Version":"A","version":"B","files":[]}"#;
        assert_eq!(RawManifest::parse(t).unwrap().version.as_deref(), Some("B"));
        let t = r#"{"version":"B","Version":"A","files":[]}"#;
        assert_eq!(RawManifest::parse(t).unwrap().version.as_deref(), Some("B"));
    }

    #[test]
    fn warnings_name_missing_layouts_and_exe() {
        let m = Manifest::parse(&manifest(&good_files())).unwrap();
        let w = m.warnings();
        assert_eq!(w.len(), 6);
        assert!(w.iter().any(|x| x.contains("Wildstar.exe")));
        assert!(w.iter().any(|x| x.contains("layouts/ClientDataDE.layout")));
        let mut full = good_files();
        for n in EXPECTED_EXTRAS {
            full.push(entry(n, 3));
        }
        assert!(Manifest::parse(&manifest(&full))
            .unwrap()
            .warnings()
            .is_empty());
    }

    #[test]
    fn broken_json_and_wrong_types_are_errors() {
        assert!(err("not json").starts_with("The mirror's manifest could not be read:"));
        assert!(err("[1]").starts_with("The mirror's manifest could not be read:"));
        assert!(err(r#"{"files":{}}"#).starts_with("The mirror's manifest could not be read:"));
        assert!(err(r#"{"files":[{"path":"x","size":"7"}]}"#)
            .starts_with("The mirror's manifest could not be read:"));
        assert!(err(r#"{"files":[{"path":"x","size":1.5}]}"#)
            .starts_with("The mirror's manifest could not be read:"));
        assert!(err(r#"{"version":5,"files":[]}"#)
            .starts_with("The mirror's manifest could not be read:"));
    }

    #[test]
    fn byte_order_mark_is_skipped() {
        let t = format!("\u{feff}{}", manifest(&good_files()));
        assert!(Manifest::parse(&t).is_ok());
    }

    #[test]
    fn summary_counts_for_the_probe() {
        let raw = RawManifest::parse(&manifest(&good_files())).unwrap();
        assert_eq!(raw.summary(), (4, 1050));
        let none = RawManifest::parse("{}").unwrap();
        assert_eq!(none.summary(), (0, 0));
    }
}
