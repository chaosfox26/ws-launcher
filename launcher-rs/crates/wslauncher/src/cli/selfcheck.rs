//! `--self-check`: a non-GUI test of the pieces the launcher stands on. One line per check, the failures
//! first, then `SELF-CHECK OK` (exit 0) or `SELF-CHECK FAILED: n problem(s)` (exit 1). Owner: worker "win+cli".
use super::install::Sink;
use std::path::{Path, PathBuf};
use wslauncher_core::config::LauncherConfig;
use wslauncher_core::manifest::{Manifest, REQUIRED_PATHS};
use wslauncher_core::mirror::http::sha256_file;
use wslauncher_core::portable::Portable;
use wslauncher_core::progress::CancelToken;
use wslauncher_core::text::{
    hide_cdn_host_str, mirror_cache_id, normalize_host, normalize_language, CDN_BASE_URL, CDN_HOST,
};

/// One finished check: its name and either what it saw (`Ok`) or why it failed (`Err`).
pub struct Check {
    pub name: &'static str,
    pub result: Result<String, String>,
}

/// The lines to print and the exit code. Failures first, then the passes, then the verdict.
/// `notes` are extra `note: ...` lines (for example the Wine note) printed after the passes.
pub fn render(checks: &[Check], notes: &[String]) -> (i32, Vec<String>) {
    let mut lines = Vec::new();
    let failed = checks.iter().filter(|c| c.result.is_err()).count();
    for c in checks {
        if let Err(e) = &c.result {
            lines.push(format!("FAIL {}: {e}", c.name));
        }
    }
    for c in checks {
        if let Ok(d) = &c.result {
            lines.push(format!("ok   {}: {d}", c.name));
        }
    }
    lines.extend(notes.iter().map(|n| format!("note: {n}")));
    if failed == 0 {
        lines.push("SELF-CHECK OK".to_string());
        (0, lines)
    } else {
        lines.push(format!("SELF-CHECK FAILED: {failed} problem(s)"));
        (1, lines)
    }
}

pub fn run(sink: &dyn Sink) -> i32 {
    let checks = run_checks();
    let (code, lines) = render(&checks, &platform_notes());
    for l in lines {
        sink.out(&hide_cdn_host_str(&l));
    }
    code
}

#[cfg(target_os = "linux")]
use crate::platform::linux::runtime as starter_runtime;
#[cfg(target_os = "macos")]
use crate::platform::macos::runtime as starter_runtime;

/// Windows only: running under Wine/Proton is noted and changes nothing else (the build still behaves as
/// Windows: direct start, no Proton).
#[cfg(windows)]
fn platform_notes() -> Vec<String> {
    crate::platform::windows::wine_version()
        .map(|v| format!("running under Wine {v}"))
        .into_iter()
        .collect()
}

#[cfg(not(windows))]
fn platform_notes() -> Vec<String> {
    Vec::new()
}

pub fn run_checks() -> Vec<Check> {
    run_checks_with(Portable::global())
}

/// The checks against a given data folder (tests pass a temporary one, so they never touch the real one).
fn run_checks_with(portable: &Portable) -> Vec<Check> {
    #[allow(unused_mut)] // only the Linux and macOS builds add the game starter check
    let mut checks = vec![
        check("platform", platform_name),
        check("exe", current_exe),
        check("data root", || data_root_writable(portable)),
        check("config", config_load),
        check("host and language", text_vectors),
        check("sha256", sha256_vectors),
        check("manifest", manifest_parse),
        check("hide cdn host", hide_host),
        check("play command line", play_command_line),
    ];
    // Without a game starter every Play on Linux and macOS fails, so a build without one must not pass.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    checks.push(check("game starter", game_starter));
    checks
}

fn check(name: &'static str, f: impl FnOnce() -> Result<String, String>) -> Check {
    // A panic inside a check is a failed check, not a crashed self-check.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err("the check panicked".to_string()));
    Check { name, result }
}

fn platform_name() -> Result<String, String> {
    let os = std::env::consts::OS;
    let expected = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    if os == expected {
        Ok(format!("{os} ({})", std::env::consts::ARCH))
    } else {
        Err(format!("built for {expected} but the OS name is {os}"))
    }
}

fn current_exe() -> Result<String, String> {
    let p = std::env::current_exe().map_err(|e| format!("cannot find the running program: {e}"))?;
    Ok(p.display().to_string())
}

/// A scratch folder that is removed when it goes out of scope, also when a check panics.
struct Scratch(PathBuf);

impl Scratch {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// How many names are tried before giving up (a name is only taken again if something else made it first).
const SCRATCH_ATTEMPTS: u32 = 16;

/// A fresh scratch folder under the system temp folder; removed when the returned guard is dropped.
fn scratch_dir(tag: &str) -> Result<Scratch, String> {
    scratch_dir_in(&std::env::temp_dir(), tag)
}

fn scratch_dir_in(base: &Path, tag: &str) -> Result<Scratch, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    scratch_dir_named(base, |attempt| {
        format!(
            "wslauncher-selfcheck-{tag}-{}-{nanos}-{attempt}",
            std::process::id()
        )
    })
}

/// Make a new folder named `name(attempt)` under `base`. `create_dir` (not `create_dir_all`) fails when the
/// path already exists, so a folder that belongs to someone else is never reused; the next name is tried.
fn scratch_dir_named(base: &Path, name: impl Fn(u32) -> String) -> Result<Scratch, String> {
    for attempt in 0..SCRATCH_ATTEMPTS {
        let dir = base.join(name(attempt));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(Scratch(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
        }
    }
    Err(format!(
        "cannot find an unused scratch folder name under {} after {SCRATCH_ATTEMPTS} tries",
        base.display()
    ))
}

fn data_root_writable(portable: &Portable) -> Result<String, String> {
    let root = portable.root();
    std::fs::create_dir_all(root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let probe = root.join(format!(".selfcheck-{}", std::process::id()));
    std::fs::write(&probe, b"x").map_err(|e| format!("{} is not writable: {e}", root.display()))?;
    let _ = std::fs::remove_file(&probe);
    let kind = if portable.is_portable() {
        "beside the program"
    } else {
        "per-user folder"
    };
    Ok(format!("{} ({kind})", root.display()))
}

const SYNTHETIC_CONFIG: &str = r#"{
  "GameDirectory": "/synthetic/game",
  "Host": "example.test",
  "Language": "DE",
  "Look": "bezgelor",
  "AppMenu": true,
  "SourceMode": "custom",
  "CustomSourceUrl": "https://mirror.example.test/files/"
}"#;

fn config_load() -> Result<String, String> {
    let scratch = scratch_dir("config")?;
    let tmp = scratch.path();
    {
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
        std::fs::write(data.join("config.json"), SYNTHETIC_CONFIG).map_err(|e| e.to_string())?;
        let portable = Portable::with_exe_dir(tmp, tmp.join("fallback"));
        if !portable.is_portable() {
            return Err("the scratch folder was not treated as writable".to_string());
        }
        let cfg = LauncherConfig::load(&portable, None);
        expect("host", cfg.host(), "example.test")?;
        expect("language", cfg.language(), "de")?; // "DE" is normalised
        expect("look", cfg.look(), "bezgelor")?;
        expect("source mode", cfg.source_mode(), "custom")?;
        expect(
            "game directory",
            cfg.game_directory().unwrap_or(""),
            "/synthetic/game",
        )?;
        expect(
            "mirror url",
            cfg.mirror_url().as_deref().unwrap_or(""),
            "https://mirror.example.test/files/",
        )?;
        // A missing file gives the defaults.
        let empty = tmp.join("empty");
        std::fs::create_dir_all(&empty).map_err(|e| e.to_string())?;
        let defaults = LauncherConfig::load(
            &Portable::with_exe_dir(&empty, empty.join("fallback")),
            None,
        );
        expect("default host", defaults.host(), "bezgelor.com")?;
        expect("default language", defaults.language(), "en")?;
        Ok("synthetic config.json loaded, missing file gives the defaults".to_string())
    }
}

fn expect(what: &str, got: &str, want: &str) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: expected \"{want}\", got \"{got}\""))
    }
}

fn text_vectors() -> Result<String, String> {
    for (input, want) in [
        ("Bezgelor.com", "Bezgelor.com"),
        ("  example.test  ", "example.test"),
        ("https://Example.TEST:8080/path", "example.test:8080"),
        ("https://example.test/", "example.test"),
        (
            "{\"Name\":\"x\",\"Hostname\":\"play.example.test\"}",
            "play.example.test",
        ),
    ] {
        match normalize_host(input) {
            Ok(h) if h == want => {}
            other => {
                return Err(format!(
                    "normalize_host({input:?}) gave {other:?}, expected {want:?}"
                ))
            }
        }
    }
    for bad in ["", "bad host", "a/b"] {
        if let Ok(h) = normalize_host(bad) {
            return Err(format!("normalize_host({bad:?}) accepted it as {h:?}"));
        }
    }
    for (input, want) in [
        ("DE", "de"),
        (" \"fr\" ", "fr"),
        ("en", "en"),
        ("xx", "en"),
        ("", "en"),
    ] {
        let got = normalize_language(input);
        if got != want {
            return Err(format!(
                "normalize_language({input:?}) gave {got:?}, expected {want:?}"
            ));
        }
    }
    Ok("5 host and 5 language vectors".to_string())
}

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn sha256_vectors() -> Result<String, String> {
    let scratch = scratch_dir("sha")?;
    let tmp = scratch.path();
    {
        let f = tmp.join("abc.txt");
        std::fs::write(&f, b"abc").map_err(|e| e.to_string())?;
        let got = sha256_file(&f, &CancelToken::new()).map_err(|e| e.to_string())?;
        expect("sha256 of \"abc\"", &got, ABC_SHA256)?;
        // The cache folder id is the first 12 hex digits of the SHA-256 of the CDN address (SPEC-A 8.4).
        expect("cache id", &mirror_cache_id(CDN_BASE_URL), "a9679fd6167e")?;
        Ok("sha256(\"abc\") and the CDN cache id match".to_string())
    }
}

fn manifest_parse() -> Result<String, String> {
    let entries: Vec<String> = REQUIRED_PATHS
        .iter()
        .map(|p| format!(r#"{{"path":"{p}","size":3,"sha256":"{ABC_SHA256}"}}"#))
        .collect();
    let good = format!(r#"{{"version":"16042","files":[{}]}}"#, entries.join(","));
    let m = Manifest::parse(&good).map_err(|e| e.to_string())?;
    if m.files.len() != REQUIRED_PATHS.len() || m.total_size() != 3 * REQUIRED_PATHS.len() as u64 {
        return Err(format!(
            "parsed {} file(s), {} bytes",
            m.files.len(),
            m.total_size()
        ));
    }
    let unsafe_path = good.replace(REQUIRED_PATHS[0], "../escape");
    if Manifest::parse(&unsafe_path).is_ok() {
        return Err("a manifest path with ../ was accepted".to_string());
    }
    let incomplete = format!(
        r#"{{"version":"16042","files":[{{"path":"x.txt","size":1,"sha256":"{ABC_SHA256}"}}]}}"#
    );
    if Manifest::parse(&incomplete).is_ok() {
        return Err("a manifest without the required files was accepted".to_string());
    }
    Ok(
        "a synthetic manifest parses; an unsafe path and a missing required file are refused"
            .to_string(),
    )
}

fn hide_host() -> Result<String, String> {
    let shown = hide_cdn_host_str(&format!("see https://{}/x", CDN_HOST.to_uppercase()));
    if shown.to_lowercase().contains(CDN_HOST) {
        return Err(format!("the CDN host is still visible in {shown:?}"));
    }
    Ok("the CDN host is replaced".to_string())
}

fn play_command_line() -> Result<String, String> {
    let tokens = crate::platform::play_args("example.test", "en");
    let line = crate::cmdline::build_command_line(&tokens);
    let want = "/auth example.test /authNc example.test /lang en /patcher example.test /SettingsKey WildStar /realmDataCenterId 9";
    if tokens.len() != 12 {
        return Err(format!("{} tokens, expected 12", tokens.len()));
    }
    if line != want {
        return Err(format!("command line is {line:?}, expected {want:?}"));
    }
    Ok("12 tokens, the line starts with /auth".to_string())
}

/// Linux and macOS: the Windows game starter that Proton or Wine runs (`--launch`) must be inside this build. It is written to
/// a scratch folder the same way Play writes it, then looked at; a build without one fails here instead
/// of passing and then failing every Play.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn game_starter() -> Result<String, String> {
    game_starter_with(starter_runtime::ensure_helper)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn game_starter_with(
    ensure: impl FnOnce(&Path) -> Result<PathBuf, String>,
) -> Result<String, String> {
    use std::io::Read;
    let scratch = scratch_dir("starter")?;
    let path = ensure(scratch.path())?;
    let mut magic = [0u8; 2];
    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("cannot read the game starter {}: {e}", path.display()))?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file.read_exact(&mut magic).is_err() || &magic != b"MZ" {
        return Err("the game starter inside this build is not a Windows program".to_string());
    }
    Ok(format!(
        "the Windows game starter is included ({size} bytes)"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data folder inside a temporary folder, so the checks never touch the real one (cli-build-20).
    fn temp_portable(tmp: &tempfile::TempDir) -> Portable {
        let p = Portable::with_exe_dir(tmp.path(), tmp.path().join("fallback"));
        assert!(p.is_portable(), "the temporary folder must be writable");
        p
    }

    #[test]
    fn every_check_passes_here() {
        let tmp = tempfile::tempdir().unwrap();
        let checks = run_checks_with(&temp_portable(&tmp));
        #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(unused_mut))]
        let mut failures: Vec<_> = checks
            .iter()
            .filter_map(|c| c.result.as_ref().err().map(|e| format!("{}: {e}", c.name)))
            .collect();
        // A dev build (no WSLAUNCHER_HELPER_EXE) has no game starter, and the self-check must say so. That is
        // the one failure allowed here, and it is announced loudly so it is never mistaken for a pass.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !super::starter_runtime::has_embedded_helper()
            && std::env::var_os("WSLAUNCHER_HELPER_PATH").is_none()
        {
            let before = failures.len();
            failures.retain(|f| !f.starts_with("game starter: "));
            assert_eq!(
                before - failures.len(),
                1,
                "a build without a game starter must fail the game starter check"
            );
            eprintln!(
                "NOTE: this dev build has no embedded game starter, so the \"game starter\" check was \
                 expected to fail and was left out of this assertion (set WSLAUNCHER_HELPER_EXE to cover it)"
            );
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn the_data_root_check_uses_the_given_folder_and_leaves_it_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let portable = temp_portable(&tmp);
        let said = data_root_writable(&portable).unwrap();
        assert!(said.contains("beside the program"), "{said}");
        let left: Vec<_> = std::fs::read_dir(portable.root())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "the probe file was left behind: {left:?}");
    }

    #[test]
    fn a_scratch_folder_is_new_and_is_removed_when_dropped() {
        let base = tempfile::tempdir().unwrap();
        let s = scratch_dir_in(base.path(), "t").unwrap();
        let path = s.path().to_path_buf();
        assert!(path.is_dir());
        assert_eq!(path.parent(), Some(base.path()));
        drop(s);
        assert!(!path.exists());
    }

    #[test]
    fn a_scratch_folder_is_removed_when_the_check_panics() {
        let base = tempfile::tempdir().unwrap();
        let seen = std::cell::RefCell::new(None);
        let c = check("x", || {
            let s = scratch_dir_in(base.path(), "p")?;
            *seen.borrow_mut() = Some(s.path().to_path_buf());
            std::fs::write(s.path().join("f"), b"x").unwrap();
            panic!("boom");
        });
        assert_eq!(c.result, Err("the check panicked".to_string()));
        let path = seen.borrow().clone().expect("the folder was made");
        assert!(!path.exists(), "the folder of a panicking check was left");
    }

    #[test]
    fn a_scratch_folder_never_reuses_an_existing_path() {
        let base = tempfile::tempdir().unwrap();
        let taken = base.path().join("a");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("mine"), b"keep").unwrap();
        // The first name is taken (a folder), the second is a plain file: both are skipped.
        std::fs::write(base.path().join("b"), b"file").unwrap();
        let s =
            scratch_dir_named(base.path(), |n| ["a", "b", "c"][n as usize].to_string()).unwrap();
        assert_eq!(s.path(), base.path().join("c"));
        drop(s);
        assert_eq!(std::fs::read(taken.join("mine")).unwrap(), b"keep");
        assert!(base.path().join("b").is_file());
    }

    #[test]
    fn a_scratch_folder_gives_up_after_the_retries() {
        let base = tempfile::tempdir().unwrap();
        std::fs::create_dir(base.path().join("same")).unwrap();
        let e = scratch_dir_named(base.path(), |_| "same".to_string())
            .err()
            .expect("every name is taken");
        assert!(e.contains("unused scratch folder"), "{e}");
        assert!(
            base.path().join("same").is_dir(),
            "the other folder survives"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_game_starter_check_fails_without_a_starter_and_passes_with_one() {
        use super::starter_runtime::{ensure_helper_with, NO_HELPER};
        // No helper compiled in (empty bytes): a failure that names the cause.
        let e = game_starter_with(|d| ensure_helper_with(d, b"")).unwrap_err();
        assert_eq!(e, NO_HELPER);
        // A Windows-looking file passes, and the scratch folder it was written to is gone afterwards.
        let kept = std::cell::RefCell::new(PathBuf::new());
        let ok = game_starter_with(|d| {
            *kept.borrow_mut() = d.to_path_buf();
            ensure_helper_with(d, b"MZ-synthetic-helper")
        })
        .unwrap();
        assert!(ok.contains("19 bytes"), "{ok}");
        assert!(
            !kept.borrow().exists(),
            "the scratch folder was left behind"
        );
        // Bytes that are not a Windows program fail.
        let e = game_starter_with(|d| ensure_helper_with(d, b"not an exe")).unwrap_err();
        assert!(e.contains("not a Windows program"), "{e}");
    }

    #[test]
    fn render_puts_failures_first_and_sets_the_exit_code() {
        let checks = vec![
            Check {
                name: "a",
                result: Ok("fine".into()),
            },
            Check {
                name: "b",
                result: Err("broken".into()),
            },
        ];
        let (code, lines) = render(&checks, &["running under Wine 9.0".to_string()]);
        assert_eq!(code, 1);
        assert_eq!(
            lines,
            vec![
                "FAIL b: broken".to_string(),
                "ok   a: fine".to_string(),
                "note: running under Wine 9.0".to_string(),
                "SELF-CHECK FAILED: 1 problem(s)".to_string(),
            ]
        );
    }

    #[test]
    fn render_all_ok() {
        let checks = vec![Check {
            name: "a",
            result: Ok("fine".into()),
        }];
        let (code, lines) = render(&checks, &[]);
        assert_eq!(code, 0);
        assert_eq!(
            lines,
            vec!["ok   a: fine".to_string(), "SELF-CHECK OK".to_string()]
        );
    }

    #[test]
    fn a_panicking_check_is_a_failure() {
        fn boom() -> Result<String, String> {
            panic!("boom")
        }
        let c = check("x", boom);
        assert_eq!(c.result, Err("the check panicked".to_string()));
    }
}
