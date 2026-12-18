//! Linux-only code: Proton play, Proton manager, desktop entry, embedded Windows helper. Owner: worker "linux".
pub mod desktop_entry;
pub mod play;
pub mod proton;
pub mod runtime;
pub mod storage;

use std::io::Write;
use std::path::Path;
use wslauncher_core::config::LauncherConfig;
use wslauncher_core::portable::Portable;

/// `--install-desktop-entry` and `--remove-desktop-entry` (SPEC-B 1.1). Returns `Some(exit code)` for those two
/// arguments, `None` for anything else (cli.rs then handles it). Texts and exit codes as the C#.
pub fn run_cli_mode(arg: &str) -> Option<i32> {
    run_cli_mode_in(
        arg,
        Portable::global(),
        wslauncher_core::client::user_config_dir().as_deref(),
        &desktop_entry::Targets::from_env(),
        std::env::current_exe().ok().as_deref(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

/// `run_cli_mode` with everything injectable (tests use temp folders and buffers).
pub fn run_cli_mode_in(
    arg: &str,
    portable: &Portable,
    user_config_dir: Option<&Path>,
    targets: &desktop_entry::Targets,
    exe: Option<&Path>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Option<i32> {
    let install = match arg {
        "--install-desktop-entry" => true,
        "--remove-desktop-entry" => false,
        _ => return None,
    };
    // A settings file that could not be read is never overwritten (config-2): `save_guarded` refuses
    // while it is still in the way, and says why.
    let outcome = LauncherConfig::load_detailed(portable, user_config_dir);
    // What the load changed on its own (a replaced server address) is said here, once (audit config-7).
    for note in &outcome.notes {
        let _ = writeln!(err, "NOTE: {note}");
    }
    let mut blocked = outcome.blocked.clone();
    let mut cfg = outcome.config;
    cfg.app_menu = install;
    let result = cfg
        .save_guarded(portable, &mut blocked)
        .map(|_| ())
        .map_err(|e| format!("Settings not saved: {e}"))
        .and_then(|()| {
            if install {
                let exe = exe.ok_or_else(|| "The launcher's own path is unknown.".to_string())?;
                desktop_entry::ensure_at(targets, exe, cfg.look(), true)
            } else {
                desktop_entry::remove_at(targets)
            }
        });
    match result {
        Ok(()) => {
            let _ = if install {
                writeln!(out, "Added WS Launcher to the app menu.")
            } else {
                writeln!(
                    out,
                    "Removed the WS Launcher desktop entry and icons (the next start puts the hidden entry back)."
                )
            };
            Some(0)
        }
        Err(e) => {
            let _ = writeln!(err, "{e}");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_entry::Targets;
    use std::path::PathBuf;

    fn setup() -> (tempfile::TempDir, Portable, Targets) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        let portable = Portable::with_exe_dir(tmp.path().join("app"), tmp.path().join("fallback"));
        let targets = Targets::at(tmp.path().join("share"), false);
        (tmp, portable, targets)
    }

    #[test]
    fn unknown_arguments_are_not_ours() {
        let (tmp, portable, targets) = setup();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        for a in [
            "",
            "--bridge",
            "--install",
            "--version",
            "--install-desktop-entry2",
        ] {
            assert_eq!(
                run_cli_mode_in(
                    a,
                    &portable,
                    Some(tmp.path()),
                    &targets,
                    None,
                    &mut o,
                    &mut e
                ),
                None,
                "{a}"
            );
        }
        assert!(o.is_empty() && e.is_empty());
    }

    #[test]
    fn install_then_remove_flip_the_setting_write_the_files_and_print_the_c_sharp_texts() {
        let (tmp, portable, targets) = setup();
        let exe = PathBuf::from("/opt/game/WSLauncher");
        let cfg_dir = tmp.path().join("cfg");
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let code = run_cli_mode_in(
            "--install-desktop-entry",
            &portable,
            Some(&cfg_dir),
            &targets,
            Some(&exe),
            &mut o,
            &mut e,
        );
        assert_eq!(code, Some(0));
        assert_eq!(
            String::from_utf8(o).unwrap(),
            "Added WS Launcher to the app menu.\n"
        );
        assert!(e.is_empty());
        assert!(targets.entry_path().is_file());
        assert!(!std::fs::read_to_string(targets.entry_path())
            .unwrap()
            .contains("NoDisplay"));
        assert!(LauncherConfig::load(&portable, Some(&cfg_dir)).app_menu);

        let (mut o, mut e) = (Vec::new(), Vec::new());
        let code = run_cli_mode_in(
            "--remove-desktop-entry",
            &portable,
            Some(&cfg_dir),
            &targets,
            Some(&exe),
            &mut o,
            &mut e,
        );
        assert_eq!(code, Some(0));
        assert_eq!(
            String::from_utf8(o).unwrap(),
            "Removed the WS Launcher desktop entry and icons (the next start puts the hidden entry back).\n"
        );
        assert!(!targets.entry_path().exists());
        assert!(!LauncherConfig::load(&portable, Some(&cfg_dir)).app_menu);
    }

    /// config-7: a saved server address that cannot be used is replaced by the default server when the
    /// settings load; the desktop-entry commands say so on stderr, once, with the address escaped and cut.
    #[test]
    fn a_replaced_server_address_is_said_on_stderr_once() {
        let (tmp, portable, targets) = setup();
        let cfg_dir = tmp.path().join("cfg");
        let path = LauncherConfig::config_path(&portable);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let long = "x".repeat(300);
        std::fs::write(
            &path,
            format!("{{\"Host\": \"my_server.lan\\u001b[31m{long}\", \"ServerMode\": \"custom\"}}"),
        )
        .unwrap();
        let run = |arg: &str| {
            let (mut o, mut e) = (Vec::new(), Vec::new());
            let code = run_cli_mode_in(
                arg,
                &portable,
                Some(&cfg_dir),
                &targets,
                Some(&PathBuf::from("/opt/game/WSLauncher")),
                &mut o,
                &mut e,
            );
            (
                code,
                String::from_utf8(o).unwrap(),
                String::from_utf8(e).unwrap(),
            )
        };
        let (code, out, err) = run("--install-desktop-entry");
        assert_eq!(code, Some(0), "{err}");
        assert_eq!(out, "Added WS Launcher to the app menu.\n");
        assert!(
            err.starts_with("NOTE: The saved server address \"my_server.lan?"),
            "{err:?}"
        );
        assert!(err.contains("bezgelor.com is used instead"), "{err:?}");
        assert!(!err.contains('\u{1b}') && !err.contains(&long), "{err:?}");
        assert_eq!(err.lines().count(), 1, "{err:?}");
        assert!(
            err.chars().count() < 250,
            "{} characters",
            err.chars().count()
        );
        // The file was rewritten with the default server, so the next run has nothing to say.
        let (code, _out, err) = run("--remove-desktop-entry");
        assert_eq!(code, Some(0));
        assert_eq!(err, "");
    }

    /// config-2: a settings file that could not be read and could not be set aside holds the player's old
    /// settings; the desktop-entry commands must not overwrite it with defaults.
    #[test]
    fn a_settings_file_that_is_stuck_is_not_overwritten_by_the_desktop_entry_command() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, portable, targets) = setup();
        let precious = "{ \"GameDirectory\": \"/games/precious\", \"Host\": }";
        let path = LauncherConfig::config_path(&portable);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, precious).unwrap();
        let folder = path.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let can_write = std::fs::write(folder.join("probe"), b"").is_ok();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let code = if can_write {
            let _ = std::fs::remove_file(folder.join("probe"));
            None // running as a user who ignores folder permissions: the case cannot be forced here
        } else {
            run_cli_mode_in(
                "--install-desktop-entry",
                &portable,
                Some(&tmp.path().join("cfg")),
                &targets,
                Some(&PathBuf::from("/opt/game/WSLauncher")),
                &mut o,
                &mut e,
            )
        };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !can_write,
            "this test needs a folder that refuses writes (not run as a user that ignores permissions)"
        );
        assert_eq!(code, Some(1), "{}", String::from_utf8_lossy(&e));
        assert!(String::from_utf8(e).unwrap().contains("Settings not saved"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), precious);
        assert!(!targets.entry_path().exists(), "nothing was installed");
    }

    #[test]
    fn install_without_a_known_exe_path_fails_with_exit_1() {
        let (tmp, portable, targets) = setup();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let code = run_cli_mode_in(
            "--install-desktop-entry",
            &portable,
            Some(tmp.path()),
            &targets,
            None,
            &mut o,
            &mut e,
        );
        assert_eq!(code, Some(1));
        assert_eq!(
            String::from_utf8(e).unwrap(),
            "The launcher's own path is unknown.\n"
        );
    }
}
