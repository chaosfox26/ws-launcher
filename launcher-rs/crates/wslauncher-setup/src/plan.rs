//! What the installer does, as plain data: no Win32 calls here, so all of it is tested on any platform.

/// Shown in dialogs, the Start menu and Windows "Installed apps".
pub const APP_NAME: &str = "WS Launcher";
pub const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);
pub const PUBLISHER: &str = "WS Launcher project";
/// The launcher's file name inside the install folder.
pub const LAUNCHER_EXE: &str = "WSLauncher.exe";
/// The installer copies itself here; "Installed apps" runs it to uninstall.
pub const UNINSTALL_EXE: &str = "uninstall.exe";
/// The launcher keeps settings, logs and download cache in `<install>\data` (its portable folder).
pub const DATA_DIR: &str = "data";
/// Under HKEY_CURRENT_USER.
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\WSLauncher";
/// Shortcut file name (Start menu and desktop).
pub const SHORTCUT: &str = "WS Launcher.lnk";
/// The licence text and the third-party notices, installed beside the launcher (embedded by build.rs).
pub const LICENSE_FILE: &str = "LICENSE";
pub const NOTICES_FILE: &str = "THIRD-PARTY-NOTICES.txt";
/// The licence in one sentence for the setup's own text: which licence, no warranty, where to read it.
pub const LICENCE_NOTE: &str = "WS Launcher is free software under the GNU Affero General Public License, version 3 only \
    (AGPL-3.0-only), and comes with no warranty. The licence text (the LICENSE file) and the notices for the \
    libraries inside the launcher (THIRD-PARTY-NOTICES.txt) are installed next to it, and the licence can \
    also be read at https://www.gnu.org/licenses/agpl-3.0.html";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Install (or update), asking questions unless `silent`.
    Install { silent: bool },
    /// Started by "Installed apps": copy myself to a temp file and run that copy (an exe cannot delete itself).
    Uninstall { silent: bool },
    /// The temp copy: remove the install in `dir`.
    UninstallRun { dir: String, silent: bool },
    /// Anything else: show the usage text (not in silent mode: the exit code says it).
    Usage { silent: bool },
}

fn is_silent_flag(a: &str) -> bool {
    a.eq_ignore_ascii_case("/S") || a == "--silent"
}

/// `/S` (or `--silent`) anywhere = no questions. `--uninstall`, `--uninstall-run <dir>`.
#[cfg_attr(windows, allow(dead_code))] // the Windows main knows the program name: `parse_args_for`
pub fn parse_args(args: &[String]) -> Mode {
    parse_args_for("", args)
}

/// Whether `program` (the path or name of the running exe) is the installed uninstaller.
fn is_uninstaller_name(program: &str) -> bool {
    let name = program.rsplit(['\\', '/']).next().unwrap_or("");
    name.eq_ignore_ascii_case(UNINSTALL_EXE)
}

/// Like `parse_args`, knowing which program was started: the installed `uninstall.exe` with no mode
/// uninstalls (double-clicking it, or `uninstall.exe /S`, must never act as an installer).
pub fn parse_args_for(program: &str, args: &[String]) -> Mode {
    let silent = args.iter().any(|a| is_silent_flag(a));
    let rest: Vec<&String> = args.iter().filter(|a| !is_silent_flag(a)).collect();
    match rest.as_slice() {
        [] if is_uninstaller_name(program) => Mode::Uninstall { silent },
        [] => Mode::Install { silent },
        [a] if *a == "--uninstall" => Mode::Uninstall { silent },
        [a, dir] if *a == "--uninstall-run" && !dir.is_empty() => Mode::UninstallRun {
            dir: (*dir).clone(),
            silent,
        },
        _ => Mode::Usage { silent },
    }
}

/// The command line as the OS gave it: every argument must be valid text. Returns the arguments, or the
/// message to show when one is not (position counted from 1, not counting the program name) and whether a
/// valid `/S` was given (a silent run must never wait on a box). The caller exits with code 2.
#[cfg_attr(not(windows), allow(dead_code))] // the Windows main uses it; on other platforms only its tests do
pub fn text_arguments(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Vec<String>, (String, bool)> {
    let raw: Vec<std::ffi::OsString> = args.into_iter().collect();
    let silent = raw.iter().any(|a| a.to_str().is_some_and(is_silent_flag));
    raw.into_iter()
        .enumerate()
        .map(|(i, a)| {
            a.into_string().map_err(|bad| {
                (
                    format!(
                        "Argument {} is not valid text ({}). WS Launcher setup only accepts plain Unicode arguments.\n\n{USAGE}",
                        i + 1,
                        bad.to_string_lossy()
                    ),
                    silent,
                )
            })
        })
        .collect()
}

/// `%LOCALAPPDATA%\Programs\WS Launcher`: the per-user program folder Windows itself uses, writable
/// without admin rights, so the launcher keeps its data next to itself.
pub fn install_dir(local_app_data: &str) -> String {
    format!(
        r"{}\Programs\{APP_NAME}",
        local_app_data.trim_end_matches(['\\', '/'])
    )
}

/// `a\b` without doubling a separator.
pub fn join(dir: &str, name: &str) -> String {
    format!(r"{}\{name}", dir.trim_end_matches(['\\', '/']))
}

/// A registry value of the uninstall entry.
#[derive(Debug, PartialEq, Eq)]
pub enum RegValue {
    Str(&'static str, String),
    Dword(&'static str, u32),
}

/// The "Installed apps" entry. `size_bytes` is the installed size (shown in KB, rounded up).
pub fn uninstall_values(dir: &str, size_bytes: u64) -> Vec<RegValue> {
    let uninstaller = join(dir, UNINSTALL_EXE);
    vec![
        RegValue::Str("DisplayName", APP_NAME.to_string()),
        RegValue::Str("DisplayVersion", VERSION.to_string()),
        RegValue::Str("Publisher", PUBLISHER.to_string()),
        RegValue::Str("DisplayIcon", join(dir, LAUNCHER_EXE)),
        RegValue::Str("InstallLocation", dir.to_string()),
        RegValue::Str("UninstallString", format!("\"{uninstaller}\" --uninstall")),
        RegValue::Str(
            "QuietUninstallString",
            format!("\"{uninstaller}\" --uninstall /S"),
        ),
        RegValue::Dword("NoModify", 1),
        RegValue::Dword("NoRepair", 1),
        RegValue::Dword(
            "EstimatedSize",
            u32::try_from(size_bytes.div_ceil(1024)).unwrap_or(u32::MAX),
        ),
    ]
}

/// Uninstall deletes files only in a folder that is plainly ours: its last component is the app name and
/// it holds the launcher or the uninstaller. A wrong `--uninstall-run` argument can then never delete
/// anything else. `has_file` tells whether `<dir>\<name>` exists.
pub fn safe_to_remove(dir: &str, has_file: impl Fn(&str) -> bool) -> bool {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let last = trimmed.rsplit(['\\', '/']).next().unwrap_or("");
    last.eq_ignore_ascii_case(APP_NAME)
        && trimmed.len() > APP_NAME.len() + 3
        && (has_file(LAUNCHER_EXE) || has_file(UNINSTALL_EXE))
}

/// Whether two Windows paths name the same file as far as text can tell: case, the kind of slash, a
/// trailing slash and the `\\?\` prefix do not matter. (The real disk may know more, for example 8.3 names.)
pub fn same_path(a: &str, b: &str) -> bool {
    fn norm(p: &str) -> String {
        let p = p.replace('/', "\\");
        let p = p.strip_prefix(r"\\?\").unwrap_or(&p);
        p.trim_end_matches('\\').to_lowercase()
    }
    !a.is_empty() && norm(a) == norm(b)
}

/// Whether a message box may be shown. Silent mode (`/S`, `--silent`) never shows one: a failure is
/// reported by the exit code instead, so an unattended run can never hang on a dialog.
pub fn show_box(silent: bool) -> bool {
    !silent
}

/// What a silent install does about the desktop shortcut: it adds it.
pub const SILENT_DESKTOP_SHORTCUT: bool = true;
/// What a silent uninstall does about the `data` folder: it keeps it.
pub const SILENT_REMOVE_DATA: bool = false;

/// Whether the desktop shortcut is added: a silent run adds it, an interactive one asks (`answer`).
pub fn wants_desktop_shortcut(silent: bool, answer: impl FnOnce() -> bool) -> bool {
    if silent {
        SILENT_DESKTOP_SHORTCUT
    } else {
        answer()
    }
}

/// Whether the `data` folder is deleted by an uninstall: a silent run keeps it; an interactive one asks
/// (`answer`) only when there is a data folder.
pub fn wants_data_removed(silent: bool, data_exists: bool, answer: impl FnOnce() -> bool) -> bool {
    if silent {
        SILENT_REMOVE_DATA
    } else {
        data_exists && answer()
    }
}

pub const USAGE: &str = "WS Launcher setup\n\n\
    WS Setup.exe                    install or update (asks first)\n\
    WS Setup.exe /S | --silent      install without questions\n\
    uninstall.exe [--uninstall] [/S | --silent]    remove (from the install folder)\n\n\
    WS Launcher is free software under the AGPL-3.0-only, with no warranty. The licence is the LICENSE file \
    next to the installed launcher, or https://www.gnu.org/licenses/agpl-3.0.html";

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r"D:\Local";
    const OURS: &str = r"D:\Local\Programs\WS Launcher";

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn an_argument_that_is_not_text_is_refused_not_a_panic() {
        use std::ffi::OsString;
        let ok = text_arguments([OsString::from("/S"), OsString::from("--uninstall")]).unwrap();
        assert_eq!(ok, s(&["/S", "--uninstall"]));
        assert_eq!(text_arguments(Vec::<OsString>::new()).unwrap(), s(&[]));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![b'a', 0xff, b'b']);
            let (message, silent) =
                text_arguments([OsString::from("/S"), bad.clone()]).unwrap_err();
            assert!(
                message.starts_with("Argument 2 is not valid text"),
                "{message}"
            );
            assert!(message.contains("WS Launcher setup"));
            assert!(silent, "a valid /S still makes the run silent");
            let (_, silent) = text_arguments([bad]).unwrap_err();
            assert!(!silent);
        }
    }

    #[test]
    fn arguments() {
        assert_eq!(parse_args(&[]), Mode::Install { silent: false });
        assert_eq!(parse_args(&s(&["/S"])), Mode::Install { silent: true });
        assert_eq!(parse_args(&s(&["/s"])), Mode::Install { silent: true });
        assert_eq!(
            parse_args(&s(&["--uninstall"])),
            Mode::Uninstall { silent: false }
        );
        assert_eq!(
            parse_args(&s(&["--uninstall", "/S"])),
            Mode::Uninstall { silent: true }
        );
        assert_eq!(
            parse_args(&s(&["--uninstall-run", OURS, "/S"])),
            Mode::UninstallRun {
                dir: OURS.into(),
                silent: true
            }
        );
        assert_eq!(
            parse_args(&s(&["--uninstall-run"])),
            Mode::Usage { silent: false }
        );
        assert_eq!(parse_args(&s(&["--what"])), Mode::Usage { silent: false });
    }

    #[test]
    fn the_installed_uninstaller_with_no_mode_uninstalls() {
        // windows-setup-3: it used to act as an installer.
        let u = r"D:\Profiles\x\AppData\Local\Programs\WS Launcher\uninstall.exe";
        assert_eq!(parse_args_for(u, &[]), Mode::Uninstall { silent: false });
        assert_eq!(
            parse_args_for(u, &s(&["/S"])),
            Mode::Uninstall { silent: true }
        );
        assert_eq!(
            parse_args_for("UNINSTALL.EXE", &s(&["--silent"])),
            Mode::Uninstall { silent: true }
        );
        assert_eq!(
            parse_args_for(u, &s(&["--uninstall"])),
            Mode::Uninstall { silent: false }
        );
        assert_eq!(
            parse_args_for(u, &s(&["--uninstall-run", OURS])),
            Mode::UninstallRun {
                dir: OURS.into(),
                silent: false
            }
        );
        // a wrong argument is still just the usage text, never an install
        assert_eq!(
            parse_args_for(u, &s(&["--what"])),
            Mode::Usage { silent: false }
        );
        // the setup itself, and a name that only ends like the uninstaller, still install
        assert_eq!(
            parse_args_for(r"C:\Downloads\WS Setup.exe", &[]),
            Mode::Install { silent: false }
        );
        assert_eq!(
            parse_args_for(r"C:\x\not-uninstall.exe", &s(&["/S"])),
            Mode::Install { silent: true }
        );
        assert_eq!(parse_args_for("", &[]), Mode::Install { silent: false });
    }

    #[test]
    fn same_path_ignores_case_slashes_and_the_long_prefix() {
        let exe = r"D:\Profiles\x\AppData\Local\Programs\WS Launcher\WSLauncher.exe";
        assert!(same_path(exe, exe));
        assert!(same_path(exe, &exe.to_uppercase()));
        assert!(same_path(exe, &exe.replace('\\', "/")));
        assert!(same_path(exe, &format!(r"\\?\{exe}")));
        assert!(!same_path(exe, r"D:\portable\WSLauncher.exe"));
        assert!(!same_path(exe, ""));
        assert!(!same_path("", ""));
    }

    #[test]
    fn the_licence_is_mentioned_in_the_setup_text() {
        for text in [LICENCE_NOTE, USAGE] {
            assert!(text.contains("AGPL-3.0-only"));
            assert!(text.contains("no warranty"));
            assert!(text.contains("LICENSE"));
            assert!(text.contains("https://www.gnu.org/licenses/agpl-3.0.html"));
        }
        assert!(LICENCE_NOTE.contains(NOTICES_FILE));
    }

    #[test]
    fn usage_names_the_shipped_file_and_both_silent_spellings() {
        assert!(USAGE.contains("WS Setup.exe"));
        assert!(!USAGE.contains("WSSetup.exe"));
        assert!(USAGE.contains("/S | --silent"));
    }

    #[test]
    fn silent_mode_never_shows_a_box() {
        assert!(!show_box(true));
        assert!(show_box(false));
    }

    #[test]
    fn silent_runs_use_the_defaults_and_never_ask() {
        let never = || -> bool { panic!("a silent run must not ask") };
        assert!(wants_desktop_shortcut(true, never));
        assert!(!wants_data_removed(true, true, never));
        assert!(!wants_data_removed(true, false, never));
    }

    #[test]
    fn interactive_runs_follow_the_answers() {
        assert!(wants_desktop_shortcut(false, || true));
        assert!(!wants_desktop_shortcut(false, || false));
        assert!(wants_data_removed(false, true, || true));
        assert!(!wants_data_removed(false, true, || false));
        // no data folder: nothing to ask about
        assert!(!wants_data_removed(false, false, || -> bool {
            panic!("there is no data folder to ask about")
        }));
    }

    #[test]
    fn the_only_message_box_call_sits_in_the_silent_aware_helper() {
        // `win.rs` only builds on Windows, so its source is read as text: one `MessageBoxW(` call, inside
        // `fn message`, which returns before showing anything in silent mode.
        let src = include_str!("win.rs");
        let calls: Vec<usize> = src.match_indices("MessageBoxW(").map(|(i, _)| i).collect();
        assert_eq!(calls.len(), 1, "a second message box call was added");
        let start = src.find("fn message(").expect("fn message exists");
        let end = start + src[start..].find("\n}\n").expect("fn message ends");
        assert!(
            (start..end).contains(&calls[0]),
            "MessageBoxW is called outside `message`"
        );
        let body = &src[start..end];
        assert!(
            body.find("show_box(silent)").unwrap() < body.find("MessageBoxW(").unwrap(),
            "`message` must check silent mode before showing a box"
        );
    }

    /// The body of `fn name` in win.rs (read as text: that file only builds on Windows).
    fn win_fn(name: &str) -> &'static str {
        let src = include_str!("win.rs");
        let start = src.find(&format!("fn {name}(")).expect("function exists");
        let end = start + src[start..].find("\n}\n").expect("function ends");
        &src[start..end]
    }

    #[test]
    fn uninstall_removes_the_launcher_before_the_uninstaller() {
        // windows-setup-1: with the launcher open, its removal fails; that must return while uninstall.exe
        // is still there, so the player can close the launcher and uninstall again.
        let body = win_fn("uninstall_run_inner");
        let launcher = body.find("remove_file(&exe)").expect("launcher removal");
        let uninstaller = body
            .find("remove_file(&uninstaller)")
            .expect("uninstaller removal");
        assert!(launcher < uninstaller, "uninstall.exe is removed first");
    }

    #[test]
    fn the_self_delete_uses_full_system_paths() {
        // windows-setup-2: a bare `cmd.exe` or `ping` is looked up in %TEMP% first.
        let body = win_fn("schedule_self_delete");
        assert!(!body.contains("Command::new(\"cmd.exe\")"));
        assert!(
            !body.contains("C ping"),
            "ping must be started by full path"
        );
        assert!(body.contains("system_dir()"));
        assert!(body.contains("sys.join(\"cmd.exe\")"));
        assert!(body.contains("sys.join(\"PING.EXE\")"));
        assert!(body.contains(".current_dir(&sys)"));
    }

    #[test]
    fn an_update_renames_over_the_old_launcher_and_cleans_up_on_failure() {
        // windows-setup-5: deleting the old file first left no launcher when the rename failed.
        let body = win_fn("write_replacing");
        assert!(
            !body.contains("remove_file(path)"),
            "the old file is deleted first"
        );
        assert!(body.contains("fs::rename(&tmp, path)"));
        assert_eq!(
            body.matches("remove_file(&tmp)").count(),
            2,
            "the temp file must go when the write or the rename fails"
        );
    }

    #[test]
    fn shortcuts_are_only_deleted_when_they_point_at_the_installed_launcher() {
        // windows-setup-4: no delete of the shortcut name without looking at its target first.
        let src = include_str!("win.rs");
        assert_eq!(
            src.matches("remove_file(link)").count() + src.matches("remove_file(&link)").count(),
            2,
            "expected the install and uninstall deletes only"
        );
        let install = win_fn("install");
        assert!(
            install.contains("update && shortcut_points_at(link, &exe)"),
            "the desktop shortcut is deleted only on an update, and only if it is ours"
        );
        let uninstall = win_fn("uninstall_run_inner");
        assert!(uninstall.contains("our_shortcuts(&exe)"));
        assert!(win_fn("our_shortcuts").contains("shortcut_points_at(link, exe)"));
        assert!(!uninstall.contains("remove_file(p.join(plan::SHORTCUT))"));
    }

    #[test]
    fn our_shortcuts_are_found_before_the_launcher_file_is_deleted() {
        // With the launcher already gone, only a text comparison of the target is left: an 8.3 or
        // otherwise differently spelled target would then leave the shortcut of a removed app behind.
        let body = win_fn("uninstall_run_inner");
        let found = body
            .find("our_shortcuts(&exe)")
            .expect("shortcuts are listed");
        let removed = body.find("remove_file(&exe)").expect("launcher removal");
        assert!(
            found < removed,
            "the shortcuts are looked at after the launcher is gone"
        );
        // a shortcut that cannot be deleted is reported, not ignored
        assert!(body.contains("remove_file(link)"));
    }

    #[test]
    fn the_licence_files_are_installed_and_removed() {
        let install = win_fn("install");
        assert!(install.contains("LICENSE_TEXT") && install.contains("NOTICES_TEXT"));
        let uninstall = win_fn("uninstall_run_inner");
        assert!(
            uninstall.contains("plan::LICENSE_FILE") && uninstall.contains("plan::NOTICES_FILE")
        );
        // the licence texts are removed before the folder is, which only goes when empty
        assert!(
            uninstall.find("plan::NOTICES_FILE").unwrap()
                < uninstall.find("remove_dir(dir)").unwrap()
        );
    }

    #[test]
    fn only_one_temp_uninstaller_runs_and_its_boxes_come_to_the_front() {
        // windows-setup-10
        assert!(win_fn("uninstall_start").contains("SingleInstance::is_running()"));
        assert!(win_fn("uninstall_run").contains("SingleInstance::acquire()"));
        let message = win_fn("message");
        assert!(message.contains("MB_SETFOREGROUND") && message.contains("MB_TOPMOST"));
    }

    #[test]
    fn a_bad_command_line_with_silent_stays_silent() {
        assert_eq!(
            parse_args(&s(&["/S", "--what"])),
            Mode::Usage { silent: true }
        );
        assert_eq!(parse_args(&s(&["--what"])), Mode::Usage { silent: false });
    }

    #[test]
    fn install_folder_and_joins() {
        assert_eq!(install_dir(&format!("{ROOT}\\")), OURS);
        assert_eq!(join(r"D:\d\", "x.exe"), r"D:\d\x.exe");
    }

    #[test]
    fn uninstall_entry() {
        let v = uninstall_values(OURS, 2049);
        assert!(v.contains(&RegValue::Str(
            "UninstallString",
            format!("\"{OURS}\\uninstall.exe\" --uninstall")
        )));
        assert!(v.contains(&RegValue::Dword("EstimatedSize", 3)));
        assert!(v.contains(&RegValue::Str("DisplayName", "WS Launcher".into())));
    }

    #[test]
    fn removal_only_in_our_own_folder() {
        let ours = |n: &str| n == LAUNCHER_EXE;
        assert!(safe_to_remove(OURS, ours));
        assert!(safe_to_remove(r"D:\Local\Programs\ws launcher\", ours));
        assert!(!safe_to_remove(OURS, |_| false));
        assert!(!safe_to_remove(r"D:\Windows", ours));
        assert!(!safe_to_remove(r"D:\", ours));
        assert!(!safe_to_remove("WS Launcher", ours));
        assert!(!safe_to_remove("", ours));
    }
}
