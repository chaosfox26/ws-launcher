//! Tests of the headless install: the argument parser, the exit-code logic, and real installs of a
//! synthetic mirror (from a folder, and over HTTP from the stand-in server of wslauncher-core's tests).
use super::*;
use crate::controller::space::{GIB, LOCAL_EXTRA_BYTES};
use std::sync::Mutex;
use std::time::Duration;
use wslauncher_core::install::Verification;
use wslauncher_core::mirror::local::testutil::{build_mirror, MirrorOptions, SyntheticMirror};
use wslauncher_core::progress::Phase;
use wslauncher_core::text::CDN_HOST;

// The controller tests load the same file; the stand-in server is one file shared by every crate.
#[allow(clippy::duplicate_mod)]
#[path = "../../../../wslauncher-core/tests/support/mod.rs"]
mod support;

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn parse(items: &[&str]) -> Result<InstallArgs, String> {
    parse_args(&v(items))
}

// ------------------------------------------------------------------------------------- the parser

#[test]
fn minimal_arguments_get_the_defaults() {
    let a = parse(&["--install", "/games/ws", "--source", "cdn"]).unwrap();
    assert_eq!(
        a,
        InstallArgs {
            dir: "/games/ws".into(),
            source: Source::Cdn,
            yes: false,
            host: "bezgelor.com".into(),
            host_given: false,
            language: "en".into(),
            language_given: false,
            keep_pack: false,
            cache_dir: None,
        }
    );
}

#[test]
fn every_option_is_read_in_any_order() {
    let a = parse(&[
        "--install",
        "d",
        "--yes",
        "--lang",
        "FR",
        "--source",
        "mirror:/m",
        "--keep-pack",
        "--host",
        "https://Play.Example.TEST:8080/x",
        "--cache-dir",
        "/c",
    ])
    .unwrap();
    assert_eq!(a.source, Source::Mirror("/m".into()));
    assert!(a.yes && a.keep_pack);
    assert_eq!(a.language, "fr");
    assert_eq!(a.host, "play.example.test:8080");
    assert!(a.host_given && a.language_given);
    assert_eq!(a.cache_dir, Some(PathBuf::from("/c")));
}

#[test]
fn sources() {
    assert_eq!(parse_source("cdn"), Ok(Source::Cdn));
    assert_eq!(
        parse_source("mirror:/a b/c"),
        Ok(Source::Mirror("/a b/c".into()))
    );
    assert_eq!(
        parse_source("url:https://x.example/y/"),
        Ok(Source::Url("https://x.example/y/".into()))
    );
    assert_eq!(
        parse_source("url:http://127.0.0.1:8080/"),
        Ok(Source::Url("http://127.0.0.1:8080/".into()))
    );
    for bad in [
        "",
        "CDN",
        "mirror:",
        "mirror:  ",
        "url:",
        "url:ftp://x/",
        "url:not a url",
        "cdn:x",
        "https://x/",
    ] {
        assert!(parse_source(bad).is_err(), "{bad:?} should be refused");
    }
}

#[test]
fn bad_arguments_are_refused_with_a_reason() {
    for (args, needle) in [
        (&["--install"][..], "folder"),
        (&["--install", "--source", "cdn"][..], "folder"),
        (&["--install", "d"][..], "--source"),
        (&["--install", "d", "--source"][..], "needs a value"),
        (
            &["--install", "d", "--source", "ftp"][..],
            "--source must be",
        ),
        (
            &["--install", "d", "--source", "cdn", "--bogus"][..],
            "unknown option",
        ),
        (
            &["--install", "d", "--source", "cdn", "--lang", "xx"][..],
            "--lang",
        ),
        (
            &["--install", "d", "--source", "cdn", "--lang"][..],
            "needs a value",
        ),
        (
            &["--install", "d", "--source", "cdn", "--host", "bad host"][..],
            "--host",
        ),
        (
            &["--install", "d", "--source", "cdn", "--host"][..],
            "needs a value",
        ),
        (
            &["--install", "d", "--source", "cdn", "--cache-dir"][..],
            "needs a value",
        ),
        (
            &["--install", "d", "--source", "cdn", "--cache-dir", " "][..],
            "folder",
        ),
    ] {
        let e = parse(args).unwrap_err();
        assert!(e.contains(needle), "{args:?}: {e}");
    }
}

#[test]
fn the_last_repeat_wins() {
    let a = parse(&[
        "--install",
        "d",
        "--source",
        "cdn",
        "--lang",
        "de",
        "--lang",
        "en",
        "--source",
        "mirror:/m",
    ])
    .unwrap();
    assert_eq!(a.language, "en");
    assert_eq!(a.source, Source::Mirror("/m".into()));
}

#[test]
fn plain_http_sources_are_refused_except_for_this_machine() {
    // audit #6, cli-build-10: the same rule as the window and the download code
    let e = parse_source("url:http://cdn.example.com/wildstar/").unwrap_err();
    assert!(
        e.starts_with(
            "--source url: This download address starts with http://, which is not protected"
        ),
        "{e}"
    );
    assert!(
        e.contains("Use an address that starts with https://"),
        "{e}"
    );
    for ok in [
        "url:https://cdn.example.com/wildstar/",
        "url:http://127.0.0.1:8080/",
        "url:http://localhost/x/",
        "url:http://[::1]:9/",
    ] {
        assert!(parse_source(ok).is_ok(), "{ok}");
    }
    // the whole command line is refused too (exit 2 in the caller), and the checks of the run refuse it
    // as well when an argument list is built by hand
    let e = parse(&["--install", "d", "--source", "url:http://203.0.113.5/x/"]).unwrap_err();
    assert!(e.contains("not protected"), "{e}");
    let tmp = tempfile::tempdir().unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Url("http://203.0.113.5/x/".into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.starts_with(
            "INSTALL FAILED: This download address starts with http://, which is not protected"
        ),
        "{out}"
    );
    assert!(!out.contains("Could not reach"), "{out}");
    assert!(!tmp.path().join("game").exists());
}

// ------------------------------------------------------------------------------- pure decisions

#[test]
fn progress_lines_follow_the_c_sharp_format() {
    let p = |phase, pct: f64, label: &str| progress_line(&Progress::new(phase, pct, label));
    assert_eq!(
        p(Phase::Prepare, 0.0, "Reading mirror manifest…"),
        "  [    0%] prepare  Reading mirror manifest…"
    );
    assert_eq!(
        p(Phase::Compile, 12.5, "Compiling client…"),
        "  [   13%] compile  Compiling client…"
    );
    assert_eq!(p(Phase::Compile, 37.5, "x"), "  [   38%] compile  x");
    assert_eq!(p(Phase::Download, 99.4, "x"), "  [   99%] download x");
    assert_eq!(
        p(Phase::Done, 100.0, "Install complete."),
        "  [  100%] done     Install complete."
    );
}

#[test]
fn space_rules() {
    let gib = GIB;
    // plenty of space
    assert_eq!(space_problem(15 * gib, 100 * gib, true, 0, None), None);
    // not enough on the install drive
    let m = space_problem(15 * gib, 10 * gib, true, 0, None).unwrap();
    assert_eq!(
        m,
        "Only 10.7 GB free on that drive; this needs about 16.1 GB."
    );
    // a web install on the same drive needs the download as well
    let m = space_problem(18 * gib, 30 * gib, true, 20 * gib, None).unwrap();
    assert!(
        m.contains("free on that drive") && m.contains("about 40.8 GB"),
        "{m}"
    );
    // other drive: only the install is counted there, the cache is checked on its own drive
    assert_eq!(
        space_problem(
            18 * gib,
            30 * gib,
            false,
            20 * gib,
            Some((Path::new("/c"), 25 * gib))
        ),
        None
    );
    // the text names the cache folder (it is not "beside the launcher" with --cache-dir, audit cli-build-15)
    let m = space_problem(
        18 * gib,
        30 * gib,
        false,
        20 * gib,
        Some((Path::new("/usb/cache/mirror-abc"), 5 * gib)),
    )
    .unwrap();
    assert_eq!(
        m,
        "Only 5.4 GB free on the drive that holds the download cache folder /usb/cache/mirror-abc; the download needs 21.5 GB there."
    );
    assert!(!m.contains("beside the launcher"), "{m}");
    // a hostile manifest cannot wrap the sum around into a small number that passes (audit cli-build-7)
    let m = space_problem(18 * gib, 100 * gib, true, u64::MAX, None).unwrap();
    assert!(
        m.starts_with("Only 107.4 GB free on that drive; this needs about "),
        "{m}"
    );
    // unknown free space (0) disables the checks
    assert_eq!(space_problem(18 * gib, 0, true, 20 * gib, None), None);
    assert_eq!(
        space_problem(
            18 * gib,
            30 * gib,
            false,
            20 * gib,
            Some((Path::new("/c"), 0))
        ),
        None
    );
}

fn result(ok: bool, message: &str, warnings: &[&str]) -> InstallResult {
    InstallResult {
        ok,
        message: message.into(),
        warnings: warnings.iter().map(|s| s.to_string()).collect(),
    }
}

fn verified(files: usize) -> Verification {
    Verification {
        problems: vec![],
        notes: vec![],
        files_checked: files,
    }
}

#[test]
fn exit_code_is_zero_only_for_ok_and_verified() {
    let ok = result(true, "Compiled.", &[]);
    let o = conclude(&ok, Some(&verified(103)), &[], "");
    assert_eq!(o.code, 0);
    assert_eq!(
        o.lines,
        vec![
            "Verified 103 files against their index entries.".to_string(),
            "INSTALL OK: Compiled.".to_string()
        ]
    );

    // the installer says ok but the second look found a problem
    let bad = Verification {
        problems: vec!["Patch/X.archive is missing".into()],
        notes: vec![],
        files_checked: 5,
    };
    let o = conclude(&ok, Some(&bad), &[], "");
    assert_eq!(o.code, 1);
    assert_eq!(o.lines[0], "PROBLEM: Patch/X.archive is missing");
    assert_eq!(
        o.lines.last().unwrap(),
        "INSTALL FAILED: The install finished but failed verification: Patch/X.archive is missing"
    );

    // the installer says not ok (verification never ran)
    let o = conclude(&result(false, "Install canceled.", &[]), None, &[], "");
    assert_eq!(
        o,
        Outcome {
            code: 1,
            lines: vec!["INSTALL FAILED: Install canceled.".to_string()]
        }
    );

    // ok without a verification result is not a success
    assert_eq!(conclude(&ok, None, &[], "").code, 1);
}

#[test]
fn failures_and_warnings_come_before_the_verdict() {
    let r = result(true, "Compiled. WARNING: w1", &["w1"]);
    let v = Verification {
        problems: vec![],
        notes: vec!["coarse".into()],
        files_checked: 2,
    };
    let o = conclude(&r, Some(&v), &["pack stays".to_string()], " Removed.");
    assert_eq!(o.code, 0);
    assert_eq!(
        o.lines,
        vec![
            "WARNING: w1".to_string(),
            "WARNING: pack stays".to_string(),
            "NOTE: coarse".to_string(),
            "Verified 2 files against their index entries.".to_string(),
            "INSTALL OK: Compiled. WARNING: w1 Removed.".to_string(),
        ]
    );
}

#[test]
fn confirmation_texts() {
    let local = Plan::Local {
        root: "/mirror".into(),
        install_bytes: 17_050_000_000,
        missing_layouts: Vec::new(),
    };
    assert_eq!(
        confirmation_text("/g", &local),
        "Install WildStar into:\n\n/g\n\nFrom mirror:\n/mirror\n\nThis writes about 17.1 GB and takes a few minutes."
    );
}

#[test]
fn the_web_confirmation_says_the_client_is_17_7_gb() {
    // audit player-docs-accuracy-6: 103 files, 17,697,776,612 bytes, not "16.7 GB"
    let tmp = tempfile::tempdir().unwrap();
    let web = |remaining| Plan::Web {
        http: Box::new(HttpMirrorSource::new("http://127.0.0.1:9/x/", tmp.path()).unwrap()),
        url: "http://127.0.0.1:9/x/".into(),
        total: 17_697_776_612,
        remaining,
        warnings: Vec::new(),
        missing_layouts: Vec::new(),
    };
    for plan in [web(1_000_000_000), web(0)] {
        let text = confirmation_text("/g", &plan);
        assert!(
            text.contains("(about 17.7 GB, with English, German and French)"),
            "{text}"
        );
        assert!(!text.contains("16.7"), "{text}");
    }
}

// ------------------------------------------------------------------------------- real installs

#[derive(Default)]
struct Collect {
    out: Mutex<Vec<String>>,
    err: Mutex<Vec<String>>,
    /// Every line of both streams in the order it was printed (`'o'` or `'e'`, then the line).
    order: Mutex<Vec<(char, String)>>,
}

impl Sink for Collect {
    fn out(&self, line: &str) {
        self.out.lock().unwrap().push(line.to_string());
        self.order.lock().unwrap().push(('o', line.to_string()));
    }
    fn err(&self, line: &str) {
        self.err.lock().unwrap().push(line.to_string());
        self.order.lock().unwrap().push(('e', line.to_string()));
    }
}

impl Collect {
    fn order(&self) -> Vec<(char, String)> {
        self.order.lock().unwrap().clone()
    }
    fn out_text(&self) -> String {
        self.out.lock().unwrap().join("\n")
    }
    fn err_text(&self) -> String {
        self.err.lock().unwrap().join("\n")
    }
}

fn args_for(dir: &Path, source: Source) -> InstallArgs {
    InstallArgs {
        dir: dir.to_str().unwrap().to_string(),
        source,
        yes: true,
        host: "example.test".into(),
        host_given: false,
        language: "en".into(),
        language_given: false,
        keep_pack: false,
        cache_dir: None,
    }
}

/// The settings folder of the test launcher: `<tmp>/launcher-home/data`, never the real one.
fn test_portable(tmp: &Path) -> Portable {
    let home = tmp.join("launcher-home");
    Portable::with_exe_dir(&home, home.join("fallback"))
}

fn test_env(tmp: &Path) -> Env {
    Env {
        portable: Some(test_portable(tmp)),
        user_config_dir: None,
        free_space,
        same_drive: same_filesystem,
        http: Some(HttpOptions {
            no_proxy: true,
            ..HttpOptions::default()
        }),
        // the synthetic client is a few KB: do not demand the half GiB the real figure adds
        install_bytes: Some(1),
        checks: FolderChecks::real(),
    }
}

fn run_to_end(args: &InstallArgs, env: &Env) -> (i32, Collect) {
    let sink = Collect::default();
    let code = execute(args, env, &sink, &CancelToken::new());
    (code, sink)
}

fn assert_installed(game: &Path, mirror: &SyntheticMirror) {
    for f in mirror.all_expected() {
        let p = game.join(&f.rel_path);
        let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", f.rel_path));
        assert_eq!(bytes, f.bytes, "{}", f.rel_path);
    }
    assert!(find_client_binary(game).is_some());
}

fn assert_progress_is_sane(text: &str) {
    let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("  [")).collect();
    assert!(lines.len() >= 3, "{text}");
    assert!(lines[0].contains("prepare"), "{}", lines[0]);
    assert!(
        lines
            .last()
            .unwrap()
            .ends_with("done     Install complete."),
        "{}",
        lines.last().unwrap()
    );
    // no two identical lines in a row
    for w in lines.windows(2) {
        assert_ne!(w[0], w[1]);
    }
    assert!(lines
        .iter()
        .any(|l| l.contains("compile  Compiling client…")));
    assert!(lines
        .iter()
        .any(|l| l.contains("compile  Compiling launcher data…")));
}

#[test]
fn local_mirror_install_is_complete_verified_and_exits_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    let mirror = build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let game = tmp.path().join("game");

    let args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}\n{}", sink.err_text());
    assert!(out.contains("Install WildStar into:"), "{out}");
    assert!(out.contains("Verified "), "{out}");
    assert!(
        out.lines()
            .last()
            .unwrap()
            .starts_with("INSTALL OK: Compiled a clean WildStar 16042 install."),
        "{out}"
    );
    assert_progress_is_sane(&out);
    assert_installed(&game, &mirror);
}

#[test]
fn without_yes_nothing_is_installed_and_the_exit_code_is_two() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let game = tmp.path().join("game");

    let mut args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    args.yes = false;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 2);
    assert!(sink.out_text().contains("Install WildStar into:"));
    // The text is built from the same figure the free-space check used (here the test's override).
    assert!(sink.out_text().contains("This writes about 0.0 GB"));
    assert!(sink.err_text().contains("add --yes"));
    assert!(!game.exists(), "the folder must not even be created");
    assert!(!sink.out_text().contains("INSTALL"));
}

#[test]
fn a_folder_that_already_holds_a_client_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let game = tmp.path().join("game");
    std::fs::create_dir_all(game.join("Client64")).unwrap();
    std::fs::write(game.join("Client64").join("WildStar64.exe"), b"old").unwrap();

    let args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 1);
    let out = sink.out_text();
    assert!(
        out.contains(
            "already contains a client. Choose an empty folder — this would overwrite it."
        ),
        "{out}"
    );
    assert!(out.starts_with("INSTALL FAILED: "), "{out}");
    assert_eq!(
        std::fs::read(game.join("Client64").join("WildStar64.exe")).unwrap(),
        b"old"
    );
}

#[test]
fn a_folder_that_holds_files_is_refused_and_a_new_folder_inside_it_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    let mirror = build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let game = tmp.path().join("game");
    std::fs::create_dir(&game).unwrap();
    std::fs::write(game.join("holiday.jpg"), b"mine").unwrap();

    let source = Source::Mirror(mirror_dir.to_str().unwrap().into());
    let (code, sink) = run_to_end(&args_for(&game, source.clone()), &test_env(tmp.path()));
    assert_eq!(code, 1);
    let out = sink.out_text();
    assert!(
        out.starts_with(&format!(
            "INSTALL FAILED: {} is not empty. Choose an empty folder, or make a new folder for WildStar inside it",
            game.display()
        )),
        "{out}"
    );
    assert_eq!(std::fs::read(game.join("holiday.jpg")).unwrap(), b"mine");
    assert!(!game.join("Client64").exists(), "nothing was written");

    // The drive's own housekeeping entries do not count as files.
    let drive = tmp.path().join("drive");
    std::fs::create_dir_all(drive.join("lost+found")).unwrap();
    let (code, sink) = run_to_end(&args_for(&drive, source.clone()), &test_env(tmp.path()));
    assert_eq!(code, 0, "{}\n{}", sink.out_text(), sink.err_text());
    assert_installed(&drive, &mirror);

    // A folder made inside the busy one works.
    let inside = game.join("WildStar");
    let (code, sink) = run_to_end(&args_for(&inside, source), &test_env(tmp.path()));
    assert_eq!(code, 0, "{}\n{}", sink.out_text(), sink.err_text());
    assert_installed(&inside, &mirror);
}

#[test]
fn the_launchers_own_data_folder_and_the_folder_around_it_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let env = test_env(tmp.path());
    let data = env.portable().root().to_path_buf();
    std::fs::create_dir_all(data.join("logs")).unwrap();
    let home = tmp.path().join("launcher-home");
    for dir in [data.clone(), data.join("logs"), home] {
        let args = args_for(&dir, Source::Mirror(mirror_dir.to_str().unwrap().into()));
        let (code, sink) = run_to_end(&args, &env);
        assert_eq!(code, 1, "{}", dir.display());
        let out = sink.out_text();
        assert!(out.contains("launcher's own data folder"), "{out}");
    }
}

#[test]
fn a_folder_with_the_unfinished_marker_is_installed_over() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    let mirror = build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    // What a stopped install leaves: a client file (cut short) and the marker.
    let game = tmp.path().join("game");
    std::fs::create_dir_all(game.join("Client64")).unwrap();
    std::fs::write(game.join("Client64").join("WildStar64.exe"), b"cut short").unwrap();
    std::fs::write(
        game.join(wslauncher_core::install::INSTALL_INCOMPLETE_MARKER),
        b"",
    )
    .unwrap();

    let args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}\n{}", sink.err_text());
    assert!(!out.contains("already contains a client"), "{out}");
    assert_installed(&game, &mirror);
    assert!(
        !game
            .join(wslauncher_core::install::INSTALL_INCOMPLETE_MARKER)
            .exists(),
        "the marker goes once the install is verified"
    );
}

#[test]
fn an_unusable_mirror_folder_is_reported_first() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(empty.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 1);
    let out = sink.out_text();
    assert!(out.starts_with("INSTALL FAILED: Mirror at "), "{out}");
    assert!(out.contains("cannot be used: No 16042/ folder"), "{out}");
    assert!(!tmp.path().join("game").exists());
}

#[test]
fn not_enough_free_space_is_refused() {
    // The free space is injected (audit cli-build-20): the refusal is exercised on every machine, also on a
    // file system that cannot report its free space, and the test does not depend on the real disk.
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let mut env = test_env(tmp.path());
    env.install_bytes = Some(20 * GIB);
    env.free_space = |_| 10 * GIB;
    let (code, sink) = run_to_end(&args, &env);
    assert_eq!(code, 1);
    let out = sink.out_text();
    assert!(
        out.contains("INSTALL FAILED: Only 10.7 GB free on that drive; this needs about 21.5 GB."),
        "{out}"
    );
    assert!(
        !out.contains("Install WildStar into:"),
        "refused before the confirmation: {out}"
    );
    assert!(!tmp.path().join("game").exists());

    // Just enough free space passes the check (so the refusal above is the rule, not an accident).
    env.free_space = |_| 20 * GIB;
    let (code, sink) = run_to_end(&args, &env);
    assert_eq!(code, 0, "{}", sink.out_text());
}

#[test]
fn the_real_free_space_reading_works_on_the_test_drive() {
    // The injected tests above never ask the system. This one does, and it is red, not skipped, when the
    // file system of the temp folder cannot report its free space (the headless install would then run
    // without any space check).
    let tmp = tempfile::tempdir().unwrap();
    assert!(
        free_space(tmp.path()) > 0,
        "NOT RUN: free space is unknown on the file system of the temp folder"
    );
}

#[test]
fn a_mirror_folder_without_all_five_layouts_is_refused_before_anything_is_built() {
    // audit cli-build-4. This test used to pin the old order (the install ran, and the headless check then
    // failed with "PROBLEM: Patch/ClientDataDE.archive is missing", leaving a folder a retry refuses). The
    // audit changes that behaviour: SPEC-A 12 still needs all five archives for exit 0, so a mirror folder
    // that lacks a layout is refused first, in the same words as a web source, and nothing is written.
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    let opts = MirrorOptions {
        de_fr_layouts: false,
        ..MirrorOptions::default()
    };
    build_mirror(&mirror_dir, &opts).unwrap();
    let game = tmp.path().join("game");
    let args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        out,
        "INSTALL FAILED: The mirror folder is missing parts of the game data (ClientDataDE, ClientDataFR), so the client could not be built completely. Nothing was built. Use another source."
    );
    // the web refusal says the same thing with the same shape
    assert!(
        out.replace("mirror folder", "download source")
            .replace("built.", "downloaded.")
            .contains("The download source is missing parts of the game data (ClientDataDE, ClientDataFR), so the client could not be built completely. Nothing was downloaded. Use another source."),
        "{out}"
    );
    // nothing was asked, written, saved or built: no confirmation, no folder, no settings, no marker
    assert!(!out.contains("Install WildStar into:"), "{out}");
    assert!(!game.exists(), "the install folder was not even created");
    assert_eq!(saved_settings(tmp.path()).game_directory(), None);
    // and the same without --yes: the refusal comes before the question
    let mut ask = args.clone();
    ask.yes = false;
    let (code, sink) = run_to_end(&ask, &test_env(tmp.path()));
    assert_eq!(code, 1, "{}", sink.out_text());
    assert!(!game.exists());
}

#[test]
fn a_mirror_folder_missing_any_one_of_the_five_layouts_is_refused_and_names_it() {
    // The mirror state check refuses a mirror without the main archive's layout ("cannot be used"); the
    // other four layouts get through it and are refused by the new check, which names the module. Either
    // way nothing is built.
    for (module, optional) in [
        ("ClientData", false),
        ("ClientDataEN", true),
        ("ClientDataDE", true),
        ("ClientDataFR", true),
        ("LauncherData", true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, _mirror) = synthetic_mirror_dir(tmp.path());
        std::fs::remove_file(dir.join("layouts").join(format!("{module}.layout"))).unwrap();
        let args = args_for(
            &tmp.path().join("game"),
            Source::Mirror(dir.to_str().unwrap().into()),
        );
        let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
        let out = sink.out_text();
        assert_eq!(code, 1, "{module}: {out}");
        if optional {
            assert!(
                out.contains(&format!("missing parts of the game data ({module}),")),
                "{module}: {out}"
            );
        } else {
            assert!(out.contains("cannot be used"), "{module}: {out}");
        }
        assert!(!tmp.path().join("game").exists(), "{module}");
    }
}

#[test]
fn a_missing_wildstar_exe_is_a_loud_warning_but_not_a_failed_check() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    let opts = MirrorOptions {
        wildstar_exe: false,
        ..MirrorOptions::default()
    };
    build_mirror(&mirror_dir, &opts).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("WARNING: Wildstar.exe is not in the mirror"),
        "{out}"
    );
}

#[test]
fn a_cancelled_install_is_a_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    let sink = Collect::default();
    let code = execute(&args, &test_env(tmp.path()), &sink, &cancel);
    assert_eq!(code, 1);
    assert!(
        sink.out_text()
            .ends_with("INSTALL FAILED: Install canceled."),
        "{}",
        sink.out_text()
    );
}

/// Where the install caches a web source's files when `--cache-dir` is `dir` (audit cli-build-9).
fn cache_of(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("mirror-{}", mirror_cache_id(url)))
}

/// Serve a synthetic mirror folder over HTTP (with a manifest) from the stand-in server.
fn serve(root: &Path) -> support::StandIn {
    support::write_manifest_for_dir(root).unwrap();
    support::StandIn::start_dir(root, 0).unwrap()
}

#[test]
fn web_install_from_the_stand_in_server_resumes_verifies_and_deletes_the_pack() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("web-root");
    std::fs::create_dir(&mirror_dir).unwrap();
    let mirror = build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let server = serve(&mirror_dir);
    // the connection to the biggest file drops once: the download must resume with a Range request
    server.set(|b| {
        b.drop_once_after = Some(200);
        b.fault_path = Some("blocks.pack".to_string());
    });
    let game = tmp.path().join("game");
    let cache_dir = tmp.path().join("my-cache");
    let cache = cache_of(&cache_dir, &server.url());

    let mut args = args_for(&game, Source::Url(server.url()));
    args.cache_dir = Some(cache_dir);
    let mut env = test_env(tmp.path());
    let mut http = env.http.take().unwrap();
    http.sleeper = std::sync::Arc::new(|_: Duration, _: &CancelToken| {}); // no real waiting between retries
    env.http = Some(http);
    let (code, sink) = run_to_end(&args, &env);
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}\n{}", sink.err_text());
    assert!(out.contains("Downloads "), "{out}");
    assert!(out.contains("download "), "{out}");
    assert!(
        out.lines()
            .last()
            .unwrap()
            .ends_with("The downloaded game data was removed to free space."),
        "{out}"
    );
    assert_progress_is_sane(&out);
    assert_installed(&game, &mirror);
    // the pack is gone, the small files stay in the cache (SPEC-A 6.9)
    assert!(!cache.join("blocks.pack").exists());
    assert!(cache.join("blocks.idx").exists());
    // the resume really happened: a Range request for the pack
    let packs = server.requests_for("blocks.pack");
    assert!(packs.len() >= 2, "{packs:?}");
    assert!(packs.iter().any(|r| r.range.is_some()), "{packs:?}");
    // the stand-in's address never reaches the output as the CDN host, and the CDN host never appears
    assert!(!out.contains(CDN_HOST));
}

#[test]
fn keep_pack_leaves_the_downloaded_pack_in_the_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("web-root");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let server = serve(&mirror_dir);
    let cache_dir = tmp.path().join("cache-kept");
    let cache = cache_of(&cache_dir, &server.url());
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(cache_dir.clone());
    args.keep_pack = true;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    assert!(cache.join("blocks.pack").exists());
    assert!(!sink.out_text().contains("removed to free space"));

    // a second install into another folder reuses the cache: no second download of the pack
    server.clear_log();
    let mut again = args_for(&tmp.path().join("game2"), Source::Url(server.url()));
    again.cache_dir = Some(cache_dir);
    again.keep_pack = true;
    let (code, sink) = run_to_end(&again, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    assert!(
        sink.out_text().contains("is already downloaded"),
        "{}",
        sink.out_text()
    );
    assert!(server.requests_for("blocks.pack").is_empty());
}

#[test]
fn an_unreachable_web_source_is_reported_without_touching_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    // a port nothing listens on: bind, note the port, drop the listener
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut args = args_for(
        &tmp.path().join("game"),
        Source::Url(format!("http://127.0.0.1:{port}/")),
    );
    args.cache_dir = Some(tmp.path().join("cache"));
    let mut env = test_env(tmp.path());
    let mut http = env.http.take().unwrap();
    http.max_retries = 0;
    http.sleeper = std::sync::Arc::new(|_: Duration, _: &CancelToken| {});
    env.http = Some(http);
    let (code, sink) = run_to_end(&args, &env);
    assert_eq!(code, 1);
    assert!(
        sink.out_text()
            .starts_with("INSTALL FAILED: Could not reach the download source 127.0.0.1: "),
        "{}",
        sink.out_text()
    );
    assert!(!tmp.path().join("game").exists());
}

#[test]
fn the_cdn_host_is_scrubbed_from_everything_printed() {
    struct Leaky;
    impl Sink for Leaky {
        fn out(&self, line: &str) {
            assert!(!line.to_lowercase().contains(CDN_HOST), "{line}");
        }
        fn err(&self, line: &str) {
            assert!(!line.to_lowercase().contains(CDN_HOST), "{line}");
        }
    }
    let say = Say(&Leaky);
    say.out(&format!(
        "Connection problem (https://{CDN_HOST}/wildstar-16042/x failed)"
    ));
    say.err(&CDN_HOST.to_uppercase());
}

// ------------------------------------------------------------------- folder, space and source rules

fn synthetic_mirror_dir(tmp: &Path) -> (PathBuf, SyntheticMirror) {
    let dir = tmp.join("mirror");
    std::fs::create_dir(&dir).unwrap();
    let m = build_mirror(&dir, &MirrorOptions::default()).unwrap();
    (dir, m)
}

#[test]
fn the_space_a_local_install_needs_is_worked_out_from_the_layouts_present() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, mirror) = synthetic_mirror_dir(tmp.path());
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(dir.to_str().unwrap().into()),
    );
    let archives: u64 = mirror.archives.iter().map(|a| a.bytes.len() as u64).sum();
    assert_eq!(mirror.archives.len(), 5, "all five layouts are present");
    let Plan::Local { install_bytes, .. } = open_plan(&args, &test_env(tmp.path())).unwrap() else {
        panic!("a local plan was expected")
    };
    assert_eq!(install_bytes, archives + LOCAL_EXTRA_BYTES);
    // With the German and French layouts gone, their archives are not counted.
    std::fs::remove_file(dir.join("layouts").join("ClientDataDE.layout")).unwrap();
    std::fs::remove_file(dir.join("layouts").join("ClientDataFR.layout")).unwrap();
    let Plan::Local {
        install_bytes: fewer,
        ..
    } = open_plan(&args, &test_env(tmp.path())).unwrap()
    else {
        panic!("a local plan was expected")
    };
    assert!(fewer < install_bytes, "{fewer} < {install_bytes}");
    // The text and the check read the same figure: the plan's.
    let plan = open_plan(&args, &test_env(tmp.path())).unwrap();
    assert!(
        confirmation_text("/g", &plan).contains(&format!("about {} GB", format_gb(fewer))),
        "{}",
        confirmation_text("/g", &plan)
    );
}

#[test]
fn a_full_mirror_needs_more_than_the_old_fixed_fifteen_gib() {
    // About the audit's figure for a full mirror (16.5 GiB of archives) must not pass as "15 GiB".
    let m = space_problem(
        16 * GIB + GIB / 2 + LOCAL_EXTRA_BYTES,
        16 * GIB,
        true,
        0,
        None,
    )
    .unwrap();
    assert!(
        m.starts_with("Only 17.2 GB free on that drive; this needs about 18.3 GB."),
        "{m}"
    );
}

#[test]
fn the_mirror_folder_itself_a_folder_holding_it_and_a_folder_inside_it_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, mirror) = synthetic_mirror_dir(tmp.path());
    let exe = mirror.wildstar_exe.clone().unwrap();
    assert!(!exe.is_empty());
    let inside = dir.join("sub").join("deeper");
    for target in [dir.clone(), tmp.path().to_path_buf(), inside.clone()] {
        let args = args_for(&target, Source::Mirror(dir.to_str().unwrap().into()));
        let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
        let out = sink.out_text();
        assert_eq!(code, 1, "{target:?}: {out}");
        assert!(
            out.starts_with("INSTALL FAILED: The install folder ")
                && out.contains("is, contains or is inside the local mirror folder"),
            "{target:?}: {out}"
        );
        assert!(
            !out.contains("Install WildStar into:"),
            "refused before the confirm: {out}"
        );
    }
    // Nothing was written, least of all over the mirror's own Wildstar.exe.
    assert_eq!(std::fs::read(dir.join("Wildstar.exe")).unwrap(), exe);
    assert!(!inside.exists());
    assert!(!dir.join("Client64").exists());
}

#[test]
fn the_download_cache_folder_is_refused_as_the_install_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let web = tmp.path().join("web-root");
    std::fs::create_dir(&web).unwrap();
    build_mirror(&web, &MirrorOptions::default()).unwrap();
    let server = serve(&web);
    let cache = tmp.path().join("my-cache");
    let mut args = args_for(&cache, Source::Url(server.url()));
    args.cache_dir = Some(cache.clone());
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("is, contains or is inside the download cache folder"),
        "{out}"
    );
    assert!(
        server.requests_for("blocks.pack").is_empty(),
        "nothing was downloaded"
    );
}

#[test]
fn a_fat_install_folder_is_refused_with_the_core_text_before_the_confirm() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, _m) = synthetic_mirror_dir(tmp.path());
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(dir.to_str().unwrap().into()),
    );
    let mut env = test_env(tmp.path());
    env.checks.refusal = |p| {
        Some(format!(
            "{} is on a FAT32 drive. Pick another drive.",
            p.display()
        ))
    };
    let (code, sink) = run_to_end(&args, &env);
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(out.starts_with("INSTALL FAILED: "), "{out}");
    assert!(out.contains("is on a FAT32 drive"), "{out}");
    assert!(!out.contains("Install WildStar into:"), "{out}");
    assert!(!tmp.path().join("game").exists());
}

#[test]
fn a_download_cache_on_a_fat_drive_is_refused_but_exfat_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let web = tmp.path().join("web-root");
    std::fs::create_dir(&web).unwrap();
    build_mirror(&web, &MirrorOptions::default()).unwrap();
    let server = serve(&web);
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(tmp.path().join("cache"));
    let mut env = test_env(tmp.path());
    // `fat_name` is the 4 GB question: exFAT is answered with None by the real function.
    env.checks.fat_name = |_| Some("FAT32");
    let (code, sink) = run_to_end(&args, &env);
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("is on a FAT32 drive. FAT32 cannot hold a file of 4 GB or more"),
        "{out}"
    );
    assert!(out.contains("--cache-dir"), "{out}");
    assert!(
        server.requests_for("blocks.pack").is_empty(),
        "nothing was downloaded"
    );
    // The real function answers None for the ordinary file system of the temp folder.
    assert_eq!((FolderChecks::real().fat_name)(tmp.path()), None);
}

#[test]
fn an_install_folder_that_cannot_be_written_is_found_before_the_confirm() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, _m) = synthetic_mirror_dir(tmp.path());
    // A plain file where a parent folder should be: no user, root included, can create anything below it.
    let blocker = tmp.path().join("a-file");
    std::fs::write(&blocker, b"x").unwrap();
    let args = args_for(
        &blocker.join("game"),
        Source::Mirror(dir.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.starts_with("INSTALL FAILED: Could not write to "),
        "{out}"
    );
    assert!(out.contains("Pick a folder you can write to."), "{out}");
    assert!(!out.contains("Install WildStar into:"), "{out}");
}

#[test]
fn the_write_test_leaves_nothing_behind_when_the_player_has_not_said_yes() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, _m) = synthetic_mirror_dir(tmp.path());
    let game = tmp.path().join("game");
    std::fs::create_dir(&game).unwrap();
    let mut args = args_for(&game, Source::Mirror(dir.to_str().unwrap().into()));
    args.yes = false;
    let (code, _sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 2);
    assert_eq!(
        std::fs::read_dir(&game).unwrap().count(),
        0,
        "the probe cleaned up"
    );
}

/// A manifest that lists the four required files with the given size for the pack.
fn manifest_with_pack_size(pack: u64) -> Vec<u8> {
    let zero = "0".repeat(64);
    format!(
        r#"{{"version":"16042","files":[
{{"path":"blocks.pack","size":{pack},"sha256":"{zero}"}},
{{"path":"blocks.idx","size":4096,"sha256":"{zero}"}},
{{"path":"16042/Patch.index.bin","size":20,"sha256":"{zero}"}},
{{"path":"16042/Bootstrap.index.bin","size":20,"sha256":"{zero}"}}]}}"#
    )
    .into_bytes()
}

#[test]
fn a_manifest_with_absurd_sizes_is_refused_before_anything_else() {
    let server = support::start_mirror(support::small_mirror(1000));
    server.put("manifest.json", manifest_with_pack_size(u64::MAX / 2));
    let tmp = tempfile::tempdir().unwrap();
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(tmp.path().join("cache"));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.starts_with("INSTALL FAILED: The download source says its game data is "),
        "{out}"
    );
    assert!(out.contains("The source is wrong or damaged"), "{out}");
    assert!(!tmp.path().join("game").exists());
    assert!(server.requests_for("blocks.pack").is_empty());
}

/// A web root holding a full synthetic mirror, built with `opts`, served by the stand-in.
fn served_mirror(tmp: &Path, opts: &MirrorOptions) -> (support::StandIn, SyntheticMirror) {
    let root = tmp.join("web-root");
    std::fs::create_dir(&root).unwrap();
    let mirror = build_mirror(&root, opts).unwrap();
    (serve(&root), mirror)
}

#[test]
fn the_manifest_warnings_are_printed_when_the_manifest_is_loaded() {
    // audit cli-build-4: all five layouts are listed, only Wildstar.exe is missing: a warning, not a refusal.
    let tmp = tempfile::tempdir().unwrap();
    let (server, _mirror) = served_mirror(
        tmp.path(),
        &MirrorOptions {
            wildstar_exe: false,
            ..MirrorOptions::default()
        },
    );
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(tmp.path().join("cache"));
    args.yes = false;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 2, "{out}");
    let warning =
        "WARNING: The mirror's manifest does not list Wildstar.exe: the install will lack it.";
    assert!(out.contains(warning), "{out}");
    assert_eq!(out.matches("WARNING: ").count(), 1, "said once: {out}");
    // before the confirmation, not inside it
    let (at_warning, at_confirm) = (
        out.find(warning).unwrap(),
        out.find("Install WildStar into:").unwrap(),
    );
    assert!(at_warning < at_confirm, "{out}");
}

#[test]
fn a_web_source_without_all_five_layouts_is_refused_before_anything_is_downloaded() {
    // audit cli-build-4: the headless check needs all five archives, so a mirror without the German and
    // French layouts used to download 17 GB and then fail the check.
    let tmp = tempfile::tempdir().unwrap();
    let (server, _mirror) = served_mirror(
        tmp.path(),
        &MirrorOptions {
            de_fr_layouts: false,
            ..MirrorOptions::default()
        },
    );
    let cache_dir = tmp.path().join("cache");
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(cache_dir.clone());
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    // the warnings come first, then the refusal that names the archives
    assert!(
        out.contains("WARNING: The mirror's manifest does not list layouts/ClientDataDE.layout"),
        "{out}"
    );
    assert!(
        out.lines().last().unwrap().starts_with(
            "INSTALL FAILED: The download source is missing parts of the game data (ClientDataDE, ClientDataFR), so the client could not be built completely. Nothing was downloaded."
        ),
        "{out}"
    );
    assert!(!out.contains("Install WildStar into:"), "{out}");
    assert!(
        server.requests_for("blocks.pack").is_empty(),
        "no download started"
    );
    assert!(!tmp.path().join("game").exists());
    assert!(!cache_of(&cache_dir, &server.url())
        .join("blocks.pack")
        .exists());
}

#[test]
fn the_cdn_is_refused_with_the_windows_text_when_it_is_not_serving() {
    // audit cli-build-22. The switch is a constant, so the rule is tested with the value passed in.
    assert_eq!(source_refusal(&Source::Cdn, true), None);
    assert_eq!(
        source_refusal(&Source::Cdn, false).as_deref(),
        Some("The WS Launcher CDN is not serving right now.")
    );
    // only the CDN is affected
    assert_eq!(
        source_refusal(&Source::Url("https://x.test/".into()), false),
        None
    );
    assert_eq!(source_refusal(&Source::Mirror("/m".into()), false), None);
}

#[test]
fn the_cache_is_always_a_mirror_folder_inside_the_cache_dir() {
    // audit cli-build-9: a manifest that lists `.bashrc` and `--cache-dir` pointing at a home folder must
    // not replace the player's `.bashrc`.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("web-root");
    std::fs::create_dir(&root).unwrap();
    build_mirror(&root, &MirrorOptions::default()).unwrap();
    std::fs::write(root.join(".bashrc"), b"from the mirror").unwrap();
    let server = serve(&root);
    let home = tmp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join(".bashrc"), b"mine").unwrap();
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(home.clone());
    args.keep_pack = true;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    assert_eq!(std::fs::read(home.join(".bashrc")).unwrap(), b"mine");
    let cache = cache_of(&home, &server.url());
    assert_eq!(
        std::fs::read(cache.join(".bashrc")).unwrap(),
        b"from the mirror",
        "the mirror's files go into the mirror-<id> folder"
    );
    assert!(cache.join("blocks.pack").exists());
    assert!(!home.join("blocks.pack").exists());
}

#[test]
fn the_free_space_text_names_the_cache_folder_of_cache_dir() {
    // audit cli-build-15: with --cache-dir the cache is not "beside the launcher"
    let tmp = tempfile::tempdir().unwrap();
    let (server, _mirror) = served_mirror(tmp.path(), &MirrorOptions::default());
    let cache_dir = tmp.path().join("big-drive").join("cache");
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(cache_dir.clone());
    let mut env = test_env(tmp.path());
    env.same_drive = |_, _| false;
    // the install drive has room, the cache drive has 1 byte less than the download needs
    env.free_space = |p| {
        if p.to_string_lossy().contains("big-drive") {
            1
        } else {
            1000 * GIB
        }
    };
    let (code, sink) = run_to_end(&args, &env);
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    let shown = cache_of(&cache_dir, &server.url());
    assert!(
        out.contains(&format!(
            "Only 0.0 GB free on the drive that holds the download cache folder {}; the download needs ",
            shown.display()
        )),
        "{out}"
    );
    assert!(!out.contains("beside the launcher"), "{out}");
    assert!(server.requests_for("blocks.pack").is_empty());
}

#[test]
fn another_launcher_downloading_into_the_cache_is_said_in_plain_words() {
    // audit net-7, CLI part: the core's cache lock is what refuses; the install says its text and exits 1.
    let tmp = tempfile::tempdir().unwrap();
    let (server, _mirror) = served_mirror(tmp.path(), &MirrorOptions::default());
    let cache_dir = tmp.path().join("cache");
    let cache = cache_of(&cache_dir, &server.url());
    std::fs::create_dir_all(&cache).unwrap();
    let held = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(cache.join(wslauncher_core::mirror::http::LOCK_NAME))
        .unwrap();
    held.try_lock().expect("this test holds the lock first");
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(cache_dir);
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains(&format!(
            "INSTALL FAILED: Another WS Launcher window or command is already downloading into {}. Wait for it to finish, or close it, and try again.",
            cache.display()
        )),
        "{out}"
    );
    assert!(
        server.requests_for("blocks.pack").is_empty(),
        "nothing was downloaded into the other launcher's files"
    );
    drop(held);
    // with the lock gone the same command works
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
}

fn saved_settings(tmp: &Path) -> LauncherConfig {
    LauncherConfig::load(&test_portable(tmp), None)
}

#[test]
fn a_verified_install_saves_the_folder_the_host_and_the_language() {
    // audit cli-build-8
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let game = tmp.path().join("game");
    let mut args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    args.host = "play.example.test:8080".into();
    args.host_given = true;
    args.language = "fr".into();
    args.language_given = true;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}");
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.game_directory(), game.to_str());
    assert_eq!(cfg.host(), "play.example.test:8080");
    assert_eq!(cfg.server_mode(), "custom");
    assert_eq!(cfg.play_host(), "play.example.test:8080");
    assert_eq!(cfg.language(), "fr");
    assert!(
        out.contains("Press Play to launch against play.example.test:8080."),
        "{out}"
    );
    assert!(
        out.lines().last().unwrap().starts_with("INSTALL OK: "),
        "{out}"
    );
    assert!(out.contains("in the launcher's settings."), "{out}");
}

#[test]
fn the_default_server_given_by_name_is_saved_as_the_built_in_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    // an earlier choice of a Custom server
    let portable = test_portable(tmp.path());
    let mut before = LauncherConfig::load(&portable, None);
    before.set_host("old.example.test").unwrap();
    before.set_server_mode("custom");
    before.save(&portable).unwrap();
    let mut args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    args.host = DEFAULT_HOST.into();
    args.host_given = true;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.server_mode(), "bezgelor");
    assert_eq!(cfg.play_host(), DEFAULT_HOST);
}

#[test]
fn options_that_were_not_given_leave_the_saved_server_and_language_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let portable = test_portable(tmp.path());
    let mut before = LauncherConfig::load(&portable, None);
    before.set_host("old.example.test").unwrap();
    before.set_server_mode("custom");
    before.set_language("de");
    before.save(&portable).unwrap();
    let game = tmp.path().join("game");
    let args = args_for(&game, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    let out = sink.out_text();
    assert_eq!(code, 0, "{out}");
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.game_directory(), game.to_str());
    assert_eq!(cfg.play_host(), "old.example.test");
    assert_eq!(cfg.language(), "de");
    // the closing message names the server Play will really use, not the default of the flag
    assert!(
        out.contains("Press Play to launch against old.example.test."),
        "{out}"
    );
}

#[test]
fn a_failed_or_unconfirmed_install_saves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let mut args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    args.host = "play.example.test".into();
    args.host_given = true;
    // no --yes
    args.yes = false;
    let (code, _sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 2);
    assert_eq!(saved_settings(tmp.path()).game_directory(), None);
    // cancelled
    args.yes = true;
    let cancel = CancelToken::new();
    cancel.cancel();
    let sink = Collect::default();
    let code = execute(&args, &test_env(tmp.path()), &sink, &cancel);
    assert_eq!(code, 1, "{}", sink.out_text());
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.game_directory(), None);
    assert_ne!(cfg.host(), "play.example.test");
}

#[test]
fn a_settings_file_that_cannot_be_written_is_a_warning_not_a_failed_install() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let mut env = test_env(tmp.path());
    // a data folder that has become a plain file: nothing can be saved below it
    let portable = Portable::with_exe_dir(tmp.path().join("exe-home"), tmp.path().join("fallback"));
    let root = portable.root().to_path_buf();
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::write(&root, b"a file where the data folder should be").unwrap();
    env.portable = Some(portable);
    let (code, sink) = run_to_end(&args, &env);
    let out = sink.out_text();
    assert_eq!(code, 0, "the game itself is installed and verified: {out}");
    assert!(
        out.contains(
            "WARNING: The install worked, but the launcher's settings could not be saved: "
        ),
        "{out}"
    );
    assert!(
        out.lines().last().unwrap().starts_with("INSTALL OK: "),
        "{out}"
    );
}

/// Writes a saved settings file whose Custom server address cannot be used.
fn save_unusable_host(tmp: &Path, host_json_text: &str) {
    let portable = test_portable(tmp);
    let path = LauncherConfig::config_path(&portable);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        format!(r#"{{"Host": "{host_json_text}", "ServerMode": "custom"}}"#),
    )
    .unwrap();
}

#[test]
fn a_replaced_server_address_is_said_on_stderr_once_whether_or_not_host_is_given() {
    // audit config-7
    for host_given in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mirror_dir = tmp.path().join("mirror");
        std::fs::create_dir(&mirror_dir).unwrap();
        build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
        save_unusable_host(tmp.path(), "my_server.lan");
        let mut args = args_for(
            &tmp.path().join("game"),
            Source::Mirror(mirror_dir.to_str().unwrap().into()),
        );
        args.host_given = host_given;
        let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
        assert_eq!(code, 0, "{}", sink.out_text());
        let err = sink.err_text();
        assert_eq!(
            err.matches("NOTE: The saved server address \"my_server.lan\" is not a usable address")
                .count(),
            1,
            "host_given {host_given}: {err}"
        );
        assert!(err.contains("bezgelor.com is used instead"), "{err}");
        // said before the install started, not after it
        let order = sink.order();
        let note_at = order
            .iter()
            .position(|(s, l)| *s == 'e' && l.starts_with("NOTE: The saved server"))
            .unwrap();
        let first_progress = order
            .iter()
            .position(|(s, l)| *s == 'o' && l.starts_with("  ["))
            .unwrap();
        assert!(
            note_at < first_progress,
            "host_given {host_given}: {order:?}"
        );
    }
}

/// Reviewer finding: when the settings file cannot be rewritten (a read-only data folder), the load at the
/// start could not set the replacement down, so the load inside `remember_install` said the same note a
/// second time. The note is said once per run.
#[cfg(unix)]
#[test]
fn a_replaced_server_address_is_said_once_even_when_the_settings_cannot_be_rewritten() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    save_unusable_host(tmp.path(), "my_server.lan");
    // The portable folder is chosen when the environment is built (a folder that cannot be written to is
    // passed over), so the environment is built first and the folder is made read-only after it.
    let env = test_env(tmp.path());
    let data = test_portable(tmp.path()).root().to_path_buf();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (code, sink) = run_to_end(&args, &env);
    // put the folder back first, so the temporary folder can be removed even if an assert fails
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(code, 0, "{}", sink.out_text());
    let err = sink.err_text();
    assert_eq!(
        err.matches("NOTE: The saved server address \"my_server.lan\" is not a usable address")
            .count(),
        1,
        "{err}"
    );
    // (run as root the folder stays writable and nothing fails; the run then only proves a single note)
}

#[test]
fn a_replaced_address_in_the_install_note_is_escaped_and_cut() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    save_unusable_host(tmp.path(), &format!("a b\\u001b[31m{}", "x".repeat(300)));
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    let err = sink.err_text();
    assert!(
        err.starts_with("NOTE: The saved server address \"a b?"),
        "{err:?}"
    );
    assert!(!err.contains('\u{1b}'), "{err:?}");
    assert!(
        err.chars().count() < 250,
        "{} characters",
        err.chars().count()
    );
}

#[test]
fn no_note_is_said_when_the_saved_server_is_usable_or_nothing_was_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0);
    assert_eq!(sink.err_text(), "");
    // a second install, now with a usable saved server
    let again = tmp.path().join("again");
    let mut args = args_for(&again, Source::Mirror(mirror_dir.to_str().unwrap().into()));
    args.host = "play.example.test".into();
    args.host_given = true;
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0);
    assert_eq!(sink.err_text(), "");
}

#[test]
fn a_verified_install_saves_the_source_it_came_from_like_the_window_keeps_it() {
    // audit cli-build-8, source part: the window keeps mode, address and mirror folder as the player
    // chose them; after the same install the command line leaves the same settings.
    // a mirror folder: mode "mirror" and the folder as an absolute path
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let portable = test_portable(tmp.path());
    let mut before = LauncherConfig::load(&portable, None);
    before.set_source_mode("custom");
    before.set_custom_source_url("https://old.example.test/files/");
    before.save(&portable).unwrap();
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.source_mode(), "mirror");
    assert_eq!(cfg.mirror_root(), mirror_dir.to_str());
    assert!(Path::new(cfg.mirror_root().unwrap()).is_absolute());
    // the earlier custom address is left in the file, as the window leaves it when the mode changes
    assert_eq!(cfg.custom_source_url(), "https://old.example.test/files/");
    assert_eq!(
        cfg.mirror_url(),
        None,
        "a local mirror has no download address"
    );
    assert!(
        sink.out_text()
            .contains("Saved the install folder and the source "),
        "{}",
        sink.out_text()
    );

    // a web address: mode "custom" and the address
    let tmp = tempfile::tempdir().unwrap();
    let (server, _mirror) = served_mirror(tmp.path(), &MirrorOptions::default());
    let mut args = args_for(&tmp.path().join("game"), Source::Url(server.url()));
    args.cache_dir = Some(tmp.path().join("cache"));
    let (code, sink) = run_to_end(&args, &test_env(tmp.path()));
    assert_eq!(code, 0, "{}", sink.out_text());
    let cfg = saved_settings(tmp.path());
    assert_eq!(cfg.source_mode(), "custom");
    assert_eq!(cfg.custom_source_url(), server.url());
    assert_eq!(cfg.mirror_url(), Some(server.url()));
    assert_eq!(cfg.source_problem(), None);
}

#[test]
fn a_failed_install_leaves_the_saved_source_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir(&mirror_dir).unwrap();
    build_mirror(&mirror_dir, &MirrorOptions::default()).unwrap();
    let before = saved_settings(tmp.path());
    let args = args_for(
        &tmp.path().join("game"),
        Source::Mirror(mirror_dir.to_str().unwrap().into()),
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    let sink = Collect::default();
    assert_eq!(execute(&args, &test_env(tmp.path()), &sink, &cancel), 1);
    let after = saved_settings(tmp.path());
    assert_eq!(after.source_mode(), before.source_mode());
    assert_eq!(after.mirror_root(), before.mirror_root());
    assert_eq!(after.custom_source_url(), before.custom_source_url());
}
