//! Command-line modes (SPEC-B 1, SPEC-A 5 and 12). Owner: worker "win+cli".
//!
//! The first argument decides, like the C# `Main`:
//!
//! | arguments | mode |
//! |---|---|
//! | none | the window (`ui::run(controller::start)`) |
//! | `--ui-demo` | the window with a fake controller |
//! | `--version` | one line, `WS Launcher <version> (<os>)` |
//! | `--self-check` | non-GUI self test, `SELF-CHECK OK` or the failures (exit 1) |
//! | `--launch <exe> <args...>` | Windows: the game starter (`--launch` helper); Linux: usage, exit 2 |
//! | `--install-desktop-entry`, `--remove-desktop-entry` | Linux: desktop entry; Windows: usage, exit 2 |
//! | `--install <dir> --source ... --yes` | headless install (`cli/install.rs`) |
//! | `--clear-download-cache [--yes]` | list, or remove, the downloads left by web installs (`cli/cache.rs`) |
//! | anything else | usage text on stderr, exit 2 |
//! | an argument that is not valid text | message on stderr, exit 2 (`main_dispatch_os`) |
mod cache;
mod install;
mod selfcheck;

use std::io::Write;

/// What the command line asks for. Pure, so the mapping is unit-tested.
#[derive(Debug, PartialEq)]
enum Mode {
    Window,
    UiDemo,
    Version,
    SelfCheck,
    /// The arguments AFTER `--launch` (the client exe first).
    Launch(Vec<String>),
    /// `--install-desktop-entry` or `--remove-desktop-entry`, as typed.
    DesktopEntry(String),
    Install(Box<install::InstallArgs>),
    /// `--clear-download-cache`: list, or with `--yes` remove, the download folders of web installs.
    ClearCache(cache::ClearArgs),
    /// `--install` or `--clear-download-cache` with arguments that cannot be used: the problem text, then
    /// usage, exit 2.
    BadInstall(String),
    Usage,
}

fn parse_mode(args: &[String]) -> Mode {
    let Some(first) = args.first() else {
        return Mode::Window;
    };
    match first.as_str() {
        "--ui-demo" => Mode::UiDemo,
        "--version" => Mode::Version,
        "--self-check" => Mode::SelfCheck,
        // `--launch` needs the exe path as well (C#: `args.Length >= 2`).
        "--launch" if args.len() >= 2 => Mode::Launch(args[1..].to_vec()),
        "--install-desktop-entry" | "--remove-desktop-entry" => Mode::DesktopEntry(first.clone()),
        "--install" => match install::parse_args(args) {
            Ok(a) => Mode::Install(Box::new(a)),
            Err(e) => Mode::BadInstall(e),
        },
        "--clear-download-cache" => match cache::parse_args(args) {
            Ok(a) => Mode::ClearCache(a),
            Err(e) => Mode::BadInstall(e),
        },
        _ => Mode::Usage,
    }
}

/// The usage text. Line 1 is the C# first line with the product renamed. On Linux the two desktop-entry
/// lines are the C# text word for word (LL:82-86); the rest lists the modes of the Rust launcher.
/// `--ui-demo` (a developer mode) and `--launch` (an internal helper for the game starter on Windows)
/// are left out of the usage on purpose; the table at the top of this file lists them.
fn usage_text() -> String {
    let mut s = String::from("WS Launcher. Run it with no arguments.\n");
    #[cfg(target_os = "linux")]
    s.push_str(
        "  --install-desktop-entry   show it in the app menu\n  --remove-desktop-entry    remove its desktop entry and icons\n",
    );
    s.push_str("  --version                 print the version\n");
    s.push_str("  --self-check              run the built-in checks (no window)\n");
    s.push_str(
        "  --install <dir> --source cdn|mirror:<folder>|url:<http(s) url> --yes\n                            \
         [--host H] [--lang en|de|fr] [--keep-pack] [--cache-dir DIR]\n                            \
         install a client without the window\n",
    );
    s.push_str(
        "  --clear-download-cache [--yes] [--cache-dir DIR]\n                            \
         list the downloads left by web installs; with --yes remove them\n",
    );
    s.push_str(LICENCE_NOTICE);
    s
}

/// Copyright, warranty and licence statement printed with the usage text (`--version` stays one line).
const LICENCE_NOTICE: &str = "\n\
Copyright (C) 2026 ChaosFox.\n\
WS Launcher is free software under the GNU Affero General Public License v3.0 only (AGPL-3.0-only).\n\
It comes with ABSOLUTELY NO WARRANTY. Read the licence at https://www.gnu.org/licenses/agpl-3.0.html\n\
(it is also the LICENSE file that comes with the source code); you may ask whoever gave you this\n\
program for the matching source code. The bundled fonts are under the SIL Open Font License 1.1\n\
(assets/fonts/LICENSE-OFL.txt in the source code).\n";

fn print_usage() {
    let _ = std::io::stderr().write_all(usage_text().as_bytes());
}

/// Windows has no console in a GUI-subsystem program: attach to the parent's for the text modes.
/// Returns whether text written to stderr will reach anyone (false only on Windows, when the program was
/// started from Explorer or the Start menu and nothing was redirected).
fn attach_console() -> bool {
    #[cfg(windows)]
    {
        crate::platform::windows::attach_parent_console()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// `WS Launcher <crate version> (<os>)`.
fn version_line() -> String {
    format!(
        "WS Launcher {} ({})",
        concat!(
            env!("CARGO_PKG_VERSION_MAJOR"),
            ".",
            env!("CARGO_PKG_VERSION_MINOR")
        ),
        std::env::consts::OS
    )
}

/// The command line as the OS gave it: every argument must be valid text. Returns the arguments, or the
/// message to show when one is not (position counted from 1, not counting the program name).
fn text_arguments(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Vec<String>, String> {
    args.into_iter()
        .enumerate()
        .map(|(i, a)| {
            a.into_string().map_err(|raw| {
                format!(
                    "Argument {} is not valid text ({}). WS Launcher only accepts plain Unicode arguments.",
                    i + 1,
                    raw.to_string_lossy()
                )
            })
        })
        .collect()
}

/// `main_dispatch` for the raw command line: an argument that is not valid UTF-8 is refused with a message
/// and exit code 2 (it used to panic with exit code 101 before any mode was chosen).
pub fn main_dispatch_os(args: impl IntoIterator<Item = std::ffi::OsString>) -> i32 {
    match text_arguments(args) {
        Ok(args) => main_dispatch(args),
        Err(problem) => {
            attach_console();
            eprintln!("{problem}");
            print_usage();
            2
        }
    }
}

/// Returns the process exit code. With no arguments it starts the UI (see `crate::ui::run`).
pub fn main_dispatch(args: Vec<String>) -> i32 {
    match parse_mode(&args) {
        Mode::Window => run_window(&crate::controller::start),
        Mode::UiDemo => run_window(&crate::ui::demo::start),
        Mode::Version => {
            attach_console();
            println!("{}", version_line());
            0
        }
        Mode::SelfCheck => {
            attach_console();
            selfcheck::run(&install::StdSink)
        }
        Mode::Launch(rest) => run_launch(&rest),
        Mode::DesktopEntry(arg) => run_desktop_entry(&arg),
        Mode::Install(a) => {
            attach_console();
            install::run(&a)
        }
        Mode::ClearCache(a) => {
            attach_console();
            cache::run(&a)
        }
        Mode::BadInstall(problem) => {
            attach_console();
            eprintln!("{problem}");
            print_usage();
            2
        }
        Mode::Usage => {
            attach_console();
            print_usage();
            2
        }
    }
}

type LinkFactory = dyn Fn(std::sync::Arc<dyn Fn() + Send + Sync>) -> crate::model::UiLink;

fn run_window(link: &LinkFactory) -> i32 {
    match crate::ui::run(link) {
        Ok(()) => 0,
        Err(e) => {
            let seen = attach_console();
            report_window_error(&e, seen, &mut std::io::stderr(), &mut show_error_box);
            1
        }
    }
}

/// The window could not be opened. The error goes to stderr; when nothing would show it (Windows, started
/// from Explorer or the Start menu: no console, no redirection) it is also shown in a message box, so the
/// player is not left with a program that silently does nothing.
fn report_window_error(
    error: &str,
    stderr_is_seen: bool,
    stderr: &mut dyn Write,
    show_box: &mut dyn FnMut(&str),
) {
    let _ = writeln!(stderr, "{error}");
    if !stderr_is_seen {
        show_box(&format!(
            "WS Launcher could not open its window.\n\n{error}"
        ));
    }
}

#[cfg(windows)]
fn show_error_box(text: &str) {
    crate::platform::windows::show_error_box("WS Launcher", text);
}

/// Only Windows can lack a console to write to; elsewhere stderr is always the place to report.
#[cfg(not(windows))]
fn show_error_box(_text: &str) {}

#[cfg(windows)]
fn run_launch(rest: &[String]) -> i32 {
    crate::platform::windows::launch_helper::run(rest)
}

/// The game starter exists only in the Windows build (the Linux build embeds that build).
#[cfg(not(windows))]
fn run_launch(_rest: &[String]) -> i32 {
    print_usage();
    2
}

#[cfg(target_os = "linux")]
fn run_desktop_entry(arg: &str) -> i32 {
    crate::platform::linux::run_cli_mode(arg).unwrap_or_else(|| {
        print_usage();
        2
    })
}

#[cfg(not(target_os = "linux"))]
fn run_desktop_entry(_arg: &str) -> i32 {
    attach_console();
    print_usage();
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn first_argument_decides_the_mode() {
        assert_eq!(parse_mode(&[]), Mode::Window);
        assert_eq!(parse_mode(&a(&["--ui-demo"])), Mode::UiDemo);
        assert_eq!(parse_mode(&a(&["--version"])), Mode::Version);
        assert_eq!(parse_mode(&a(&["--self-check"])), Mode::SelfCheck);
        assert_eq!(
            parse_mode(&a(&["--install-desktop-entry"])),
            Mode::DesktopEntry("--install-desktop-entry".into())
        );
        assert_eq!(
            parse_mode(&a(&["--remove-desktop-entry"])),
            Mode::DesktopEntry("--remove-desktop-entry".into())
        );
        assert_eq!(parse_mode(&a(&["--bogus"])), Mode::Usage);
        assert_eq!(parse_mode(&a(&["x"])), Mode::Usage);
        assert_eq!(parse_mode(&a(&["--bridge", "file"])), Mode::Usage); // the C# web bridge is gone
    }

    #[test]
    fn clear_download_cache_is_a_mode_with_its_own_options() {
        assert_eq!(
            parse_mode(&a(&["--clear-download-cache"])),
            Mode::ClearCache(cache::ClearArgs {
                yes: false,
                cache_dir: None
            })
        );
        assert_eq!(
            parse_mode(&a(&["--clear-download-cache", "--yes", "--cache-dir", "x"])),
            Mode::ClearCache(cache::ClearArgs {
                yes: true,
                cache_dir: Some("x".into())
            })
        );
        assert!(matches!(
            parse_mode(&a(&["--clear-download-cache", "--bogus"])),
            Mode::BadInstall(_)
        ));
    }

    #[test]
    fn launch_needs_an_exe_argument() {
        assert_eq!(parse_mode(&a(&["--launch"])), Mode::Usage);
        assert_eq!(
            parse_mode(&a(&["--launch", "Z:\\x\\WildStar64.exe", "/auth", "h"])),
            Mode::Launch(a(&["Z:\\x\\WildStar64.exe", "/auth", "h"]))
        );
        assert_eq!(
            parse_mode(&a(&["--launch", "x.exe"])),
            Mode::Launch(a(&["x.exe"]))
        );
    }

    #[test]
    fn install_arguments_are_parsed_or_reported() {
        assert!(matches!(
            parse_mode(&a(&["--install", "/tmp/g", "--source", "cdn", "--yes"])),
            Mode::Install(_)
        ));
        assert!(matches!(
            parse_mode(&a(&["--install"])),
            Mode::BadInstall(_)
        ));
        assert!(matches!(
            parse_mode(&a(&["--install", "/tmp/g"])),
            Mode::BadInstall(_)
        ));
    }

    #[test]
    fn url_sources_are_described_as_http_or_https_everywhere() {
        // Both schemes are accepted (the tests' stand-in server is plain http), so no text may say "https url".
        assert!(
            usage_text().contains("url:<http(s) url>"),
            "{}",
            usage_text()
        );
        for bad in [
            &["--install", "/tmp/g", "--yes"][..],
            &["--install", "/tmp/g", "--source", "nope", "--yes"][..],
        ] {
            let e = install::parse_args(&a(bad)).unwrap_err();
            assert!(e.contains("url:<http(s) url>"), "{e}");
            assert!(!e.contains("https url"), "{e}");
        }
        assert!(install::parse_args(&a(&[
            "--install",
            "/tmp/g",
            "--source",
            "url:http://127.0.0.1:8080/",
            "--yes"
        ]))
        .is_ok());
        assert!(install::parse_args(&a(&[
            "--install",
            "/tmp/g",
            "--source",
            "url:ftp://x",
            "--yes"
        ]))
        .is_err());
    }

    #[test]
    fn version_line_shape() {
        let v = version_line();
        assert!(v.starts_with("WS Launcher "), "{v}");
        assert!(v.ends_with(&format!(" ({})", std::env::consts::OS)), "{v}");
        assert!(v.contains(concat!(
            env!("CARGO_PKG_VERSION_MAJOR"),
            ".",
            env!("CARGO_PKG_VERSION_MINOR")
        )));
        assert!(!v.contains('\n'));
    }

    #[test]
    fn usage_carries_the_copyright_warranty_and_licence_notice() {
        let u = usage_text();
        for needle in [
            "Copyright (C)",
            "ABSOLUTELY NO WARRANTY",
            "AGPL-3.0-only",
            "LICENSE",
            "LICENSE-OFL.txt",
            "https://www.gnu.org/licenses/agpl-3.0.html",
            "matching source code",
        ] {
            assert!(u.contains(needle), "usage lacks {needle}: {u}");
        }
        // `--version` stays one line.
        assert!(!version_line().contains("AGPL"));
        assert!(!version_line().contains('\n'));
    }

    #[test]
    fn a_window_error_is_boxed_only_when_nobody_would_see_stderr() {
        let mut boxed = Vec::new();
        let mut err = Vec::new();
        report_window_error("no GPU driver", true, &mut err, &mut |t| {
            boxed.push(t.to_string())
        });
        assert_eq!(String::from_utf8(err).unwrap(), "no GPU driver\n");
        assert!(boxed.is_empty(), "{boxed:?}");

        let mut err = Vec::new();
        report_window_error("no GPU driver", false, &mut err, &mut |t| {
            boxed.push(t.to_string())
        });
        assert_eq!(String::from_utf8(err).unwrap(), "no GPU driver\n");
        assert_eq!(boxed.len(), 1);
        assert!(boxed[0].starts_with("WS Launcher could not open its window."));
        assert!(boxed[0].contains("no GPU driver"));
    }

    #[test]
    fn plain_text_arguments_pass_through() {
        use std::ffi::OsString;
        let ok = text_arguments(["--install", "/tmp/g", "ä ö"].map(OsString::from)).unwrap();
        assert_eq!(ok, a(&["--install", "/tmp/g", "ä ö"]));
        assert!(text_arguments(Vec::<OsString>::new()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_utf8_is_refused_not_a_panic() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![b'x', 0xFF, 0xFE]);
        let e = text_arguments([OsString::from("--version"), bad.clone()]).unwrap_err();
        assert!(e.starts_with("Argument 2 is not valid text"), "{e}");
        // The whole entry point answers with exit code 2 (nothing else runs).
        assert_eq!(main_dispatch_os([bad]), 2);
    }

    #[test]
    fn usage_names_every_mode_and_the_first_line() {
        let u = usage_text();
        assert!(u.starts_with("WS Launcher. Run it with no arguments.\n"));
        for needle in [
            "--version",
            "--self-check",
            "--install <dir>",
            "--source",
            "--yes",
            "--keep-pack",
            "--cache-dir",
        ] {
            assert!(u.contains(needle), "usage lacks {needle}: {u}");
        }
        #[cfg(target_os = "linux")]
        {
            assert!(u.contains("  --install-desktop-entry   show it in the app menu\n"));
            assert!(u.contains("  --remove-desktop-entry    remove its desktop entry and icons\n"));
        }
        #[cfg(windows)]
        assert!(!u.contains("desktop-entry"));
    }
}
