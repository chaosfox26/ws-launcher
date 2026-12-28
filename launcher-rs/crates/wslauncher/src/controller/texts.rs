//! The user-visible texts the controller produces, in one place (SPEC-B 11, SPEC-A 8). The characters
//! `…` `—` `→` `·` are part of the texts and must stay as they are. Everything in here reaches the screen
//! through `Ctl::emit`, which scrubs the CDN address once, centrally.
//!
//! Every text this controller makes up lives here (audit controller-12). Texts that belong to other
//! parts are not here: install results and progress labels (wslauncher-core), `Could not launch the
//! client: ...` and the "built without its game starter" text (platform play), Proton download progress
//! labels and the reason a drive cannot hold Proton's files (platform proton, platform storage), and the
//! wire names in `<cmd> failed:` (`command_name` in mod.rs). Console lines for the developer
//! (`eprintln!`) are not player texts.

// ---- dialog titles and texts (SPEC-B 4.4, 4.5) ------------------------------------------------------

pub const PICK_GAME_DIR_TITLE: &str =
    "Pick your WildStar folder (an existing install to Play, or an empty folder to Install into)";
pub const PICK_MIRROR_TITLE: &str =
    "Choose the mirror folder Install compiles from (holds 16042, layouts, blocks.pack and blocks.idx)";
pub const PICK_INSTALL_TITLE: &str =
    "Choose the folder to install into. An empty folder is expected.";
pub const CONFIRM_TITLE: &str = "Install";

/// What replaces the CDN address on screen (`HideCdnHost`, SPEC-A 1).
pub const CDN_REPLACEMENT: &str = "WS Launcher CDN";
/// How a confirm or a message names the CDN as a download source.
pub const CDN_AS_SOURCE: &str = "the WS Launcher CDN";

/// The body of the Install confirmation (SPEC-B 4.4 step 8): `Install WildStar into:\n\n<dir>\n\n<from>`.
pub fn confirm_text(dir: &str, from: &str) -> String {
    format!("Install WildStar into:\n\n{dir}\n\n{from}")
}

/// `need_gb` is the figure the free-space check used (`space::local_install_bytes`), in decimal GB.
pub fn confirm_from_local(mirror_root: &str, need_gb: &str) -> String {
    format!(
        "From mirror:\n{mirror_root}\n\nThis writes about {need_gb} GB and takes a few minutes."
    )
}

/// The manifest's warnings, as paragraphs to put after the confirm text (audit install-3). Empty when
/// there are none.
pub fn confirm_warnings(warnings: &[String]) -> String {
    warnings
        .iter()
        .map(|w| format!("\n\nWarning: {w}"))
        .collect()
}

pub fn confirm_from_web(remaining_gb: &str, total_gb: &str, source: &str) -> String {
    format!(
        "Downloads {remaining_gb} GB of the {total_gb} GB game data from {source}, checks it, then builds the client \
         (about 17.7 GB, with English, German and French). The download resumes if it is interrupted."
    )
}

pub fn confirm_from_web_cached(source: &str) -> String {
    format!(
        "The game data from {source} is already downloaded. This builds the client \
         (about 17.7 GB, with English, German and French)."
    )
}

// ---- toasts -----------------------------------------------------------------------------------------

pub fn not_writable(root: &str) -> String {
    format!("This folder is not writable, so settings are stored at {root}.")
}

pub fn command_failed(cmd: &str, message: &str) -> String {
    format!("{cmd} failed: {message}")
}

/// A command this build does not have (the Windows build has no Proton or app menu).
pub fn not_part_of_launcher(cmd: &str) -> String {
    if crate::platform::HAS_PROTON {
        format!("\"{cmd}\" is not part of the Linux launcher.")
    } else {
        format!("\"{cmd}\" is not part of this launcher.")
    }
}

pub const CDN_NOT_SERVING: &str = "The WS Launcher CDN is not serving right now.";

/// The Bezgelor sign-up page the Register button opens.
pub const REGISTER_URL: &str = "https://bezgelor.com/register";

pub fn register_failed(problem: &str) -> String {
    format!("Could not open the browser ({problem}). Sign up at {REGISTER_URL}")
}

pub fn server_set(host: &str) -> String {
    format!("Server set to {host}.")
}

pub const NO_CLIENT_HERE: &str =
    "No client here yet — hit Install to put WildStar into this folder.";
/// A folder with the "install not finished" marker: it is not an install yet (audit #2).
pub const INSTALL_NOT_FINISHED_HERE: &str =
    "The install in this folder was not finished. Hit Install to finish it.";
/// Play refuses a folder with the "install not finished" marker.
pub const INSTALL_NOT_FINISHED_PLAY: &str =
    "The install in this folder was not finished, so the game cannot be played yet. Hit Install to finish it.";
/// A usable mirror folder was chosen: Source follows it (audit player-docs-accuracy-3), so the next
/// Install really does compile from it.
pub const MIRROR_SET: &str =
    "Mirror set, and Source is now Local mirror. Install will compile from it.";

pub fn mirror_not_usable(note: &str) -> String {
    format!("That folder is not usable as a mirror: {note}.")
}

pub fn source_problem(problem: &str) -> String {
    format!("{problem} (Cog → Source)")
}

pub const NO_MIRROR_SET: &str = "No mirror folder set. Cog → Source → Choose mirror folder.";

pub fn mirror_cannot_be_used(root: &str, note: &str) -> String {
    format!("Mirror at {root} cannot be used: {note}. Cog → Source to change it.")
}

pub fn could_not_reach(source: &str, message: &str) -> String {
    format!("Could not reach the download source {source}: {message}")
}

pub fn already_contains_client(dir: &str) -> String {
    format!("{dir} already contains a client. Choose an empty folder — this would overwrite it.")
}

/// The install folder holds files (and no unfinished install): the game's folders would be written among
/// them and files with the same names overwritten (audit player-docs-accuracy-4).
pub fn folder_not_empty(dir: &str) -> String {
    format!(
        "{dir} is not empty. Choose an empty folder, or make a new folder for WildStar inside it, so none of its files are overwritten."
    )
}

/// The install folder is, holds or lies inside the launcher's own data folder.
pub fn folder_is_data_folder(dir: &str, data: &str) -> String {
    format!(
        "{dir} is, holds or lies inside the launcher's own data folder ({data}). Choose a different folder, so the launcher's settings and downloads are not mixed with the game."
    )
}

/// The window's hint for a download cache on a drive with the 4 GB file limit (the cache lives beside the
/// launcher).
pub const CACHE_ON_FAT_HINT: &str =
    "Move WS Launcher to a drive with a different format, such as NTFS, and try again.";

pub fn only_free_here(free_gb: &str, need_gb: &str) -> String {
    format!("Only {free_gb} GB free on that drive; this needs about {need_gb} GB.")
}

pub fn only_free_cache(free_gb: &str, need_gb: &str) -> String {
    format!("Only {free_gb} GB free beside the launcher; the download needs {need_gb} GB there.")
}

/// Shown at once when Install starts on a web source: the server's file list can take a while to arrive.
pub const CHECKING_SOURCE: &str = "Checking the download source…";

/// The install thread panicked: said plainly instead of leaving the launcher stuck on Cancel.
pub const INSTALL_INTERNAL_ERROR: &str = "The install stopped because of an internal error.";

/// An install that did not finish (not a cancel): the toast says what it was, then why.
pub fn install_failed(message: &str) -> String {
    format!("Install failed: {message}")
}

/// The install thread could not be started (the system refused a thread).
pub fn install_not_started(message: &str) -> String {
    format!("the install could not be started: {message}")
}

/// A command panicked (a bug): said plainly, as the reason in `<cmd> failed: ...`.
pub const COMMAND_INTERNAL_ERROR: &str = "an internal error stopped this command";

pub const CDN_CHECK_NOT_STARTED: &str = "The CDN check could not be started.";

/// The reason in `register_failed` when the thread for the browser could not be started.
pub const BROWSER_NOT_STARTED: &str = "the browser could not be started";

/// The window asked a question (confirm or folder picker) and nobody answered before the time was up
/// (audit ui-state-11, concurrency-4): the dialog is withdrawn and this says why.
pub const QUESTION_TIMED_OUT: &str =
    "The question was not answered in time, so it was closed. Start the action again if you still want it.";

/// A manifest whose sizes no mirror could have (`space::absurd_total_problem`).
pub fn absurd_manifest(total_gb: &str, usual_gb: &str) -> String {
    format!(
        "The download source says its game data is {total_gb} GB, far more than WildStar needs (about {usual_gb} GB). The source is wrong or damaged, so nothing was downloaded."
    )
}

/// The download cache is on a drive with the 4 GB file limit. `hint` is what the player can do about it
/// in this front end.
pub fn cache_on_fat(cache: &str, fs_name: &str, hint: &str) -> String {
    format!(
        "The download cache folder {cache} is on a {fs_name} drive. {fs_name} cannot hold a file of 4 GB or more, and the game data (blocks.pack) is about 17 GB. {hint}"
    )
}

pub fn mirror_could_not_open(root: &str, message: &str) -> String {
    format!("Mirror at {root} could not be opened: {message}")
}

/// Appended to the install result after a good web install (SPEC-B 4.4 step 12).
pub const PACK_REMOVED_SUFFIX: &str = " The downloaded game data was removed to free space.";

pub const NO_CLIENT_FOUND: &str =
    "No client found. Open the cog → Game Directory to pick an install, or Install one.";

pub fn launching_windows(host: &str) -> String {
    format!("Launching WildStar → {host}…")
}

// ---- notes about the saved settings (not in the C#, which stayed silent: FAIL LOUDLY) ------------------

pub fn settings_unreadable(problem: &str, kept_as: Option<&std::path::Path>) -> String {
    match kept_as.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()) {
        Some(name) => format!(
            "The saved settings could not be read ({problem}), so the defaults are used. The old file was kept as {name}."
        ),
        None => format!("The saved settings could not be read ({problem}), so the defaults are used."),
    }
}

pub fn settings_not_saved(message: &str) -> String {
    format!("The settings could not be saved: {message}")
}

/// A change was refused because the unusable `config.json` is still in the way (audit config-2). `reason`
/// is the plain-English text of `LauncherConfig::retry_set_aside`.
pub fn settings_not_saved_blocked(reason: &str) -> String {
    format!(
        "The settings could not be saved, and the old settings file was left untouched. {reason}"
    )
}

/// The blocked `config.json` could finally be moved aside, so saving works again.
pub fn old_settings_set_aside(kept_as: &std::path::Path) -> String {
    let name = kept_as
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| kept_as.display().to_string());
    format!("The old settings file was moved aside as {name}. Settings are saved again.")
}

pub fn pack_not_removed(message: &str) -> String {
    format!(" The downloaded game data could not be removed: {message}")
}

// ---- the download cache (audit failure-paths-10) ---------------------------------------------------------

pub const CLEAR_CACHE_TITLE: &str = "Clear download cache";
pub const FREE_SPACE_TITLE: &str = "Free up space";
pub const CACHE_BUSY: &str =
    "Wait for the install or download to finish before clearing the download cache.";
pub const NO_CACHE: &str = "There is no downloaded game data to remove.";

/// `size` comes from `cache_size`.
pub fn confirm_clear_cache(size: &str) -> String {
    format!(
        "Remove the downloaded game data? It uses {size} beside the launcher and has to be downloaded again for the next web install.\n\nA game that is already installed is not touched."
    )
}

/// Asked after a good install: downloads of other sources are still on the drive.
pub fn offer_remove_old_downloads(size: &str) -> String {
    format!(
        "The install is done. Downloads left over from other sources still use {size} beside the launcher. Remove them to free the space?\n\nThe game you just installed is not touched."
    )
}

pub fn cache_cleared(size: &str) -> String {
    format!("Removed the downloaded game data ({size}).")
}

pub const CACHE_IN_USE_SUFFIX: &str =
    " Some of it is in use by another WS Launcher window and was left in place.";

pub const CACHE_ALL_IN_USE: &str =
    "The downloaded game data is in use by another WS Launcher window, so it was left in place.";

pub fn could_not_remove(path: &str, message: &str) -> String {
    format!("Could not remove {path}: {message}.")
}

pub fn cache_not_removed(message: &str) -> String {
    format!("The downloaded game data could not be fully removed. {message}")
}

/// A size for the cache dialogs: decimal GB, and "under 0.1 GB" for the small files a finished install keeps.
pub fn cache_size(bytes: u64) -> String {
    if bytes < 50_000_000 {
        "under 0.1 GB".to_string()
    } else {
        format!("{} GB", wslauncher_core::text::format_gb(bytes))
    }
}

// ---- Wine (macOS only) --------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub use macos_texts::*;

#[cfg(target_os = "macos")]
mod macos_texts {
    pub const GETTING_WINE: &str = "Getting Wine, which runs the game on a Mac\u{2026}";
    pub const WINE_STILL_MISSING: &str = "Wine is still not ready. Press Play to try again.";
    pub const WINE_CANCELLED: &str = "Wine setup cancelled.";
    pub const WINE_INTERNAL_ERROR: &str = "internal error";

    pub fn wine_failed(reason: &str) -> String {
        format!("Wine setup failed: {reason}")
    }
}

// ---- Proton and the app menu (Linux only, SPEC-B 6.5, 7) ----------------------------------------------

#[cfg(target_os = "linux")]
pub use linux_texts::*;

#[cfg(target_os = "linux")]
mod linux_texts {
    pub const PROTON_PICK_ANOTHER: &str = "That Proton is no longer there. Pick another one.";

    pub fn proton_automatic(active: &str) -> String {
        format!("Proton: automatic ({active}).")
    }

    pub fn proton_chosen(name: &str) -> String {
        format!("Proton: {name}. Play will use it.")
    }

    pub fn proton_chosen_gone(name: &str) -> String {
        format!("The chosen Proton ({name}) is gone. Cog → Proton to pick another.")
    }

    pub fn launching_proton(proton: &str, host: &str) -> String {
        format!("Launching WildStar through {proton} → {host}…")
    }

    /// The reason in `app_menu_failed` when the launcher's own path cannot be found.
    pub const OWN_PATH_UNKNOWN: &str = "The launcher's own path is unknown.";

    /// What the "Proton: automatic (...)" toast says when no Proton exists at all.
    pub const NONE_FOUND: &str = "none found";

    pub const LISTING_NOT_STARTED: &str = "the listing could not be started";
    pub const DOWNLOAD_NOT_STARTED: &str = "the download could not be started";

    /// The release listing panicked (a bug): said as the reason in `could_not_list_releases`.
    pub const LISTING_INTERNAL_ERROR: &str = "an internal error stopped the listing";

    /// The listing was stopped because the player cancelled or the window closed.
    pub const LISTING_STOPPED: &str = "the listing was stopped";

    /// An automatic download (Play with no Proton) failed earlier in this run, so Play does not start it
    /// again and again (audit #9). `reason` is the failure text of that download.
    pub fn proton_auto_failed_before(reason: &str) -> String {
        format!(
            "No Proton is installed, and getting GE-Proton failed earlier ({reason}). Cog → Proton to try the download again or to pick a Proton."
        )
    }

    pub const APP_MENU_IN: &str = "WS Launcher is in your app menu.";
    pub const APP_MENU_OUT: &str = "WS Launcher is out of your app menu.";

    pub fn app_menu_failed(message: &str) -> String {
        format!("App menu: {message}")
    }

    pub const LOOKING_FOR_RELEASES: &str = "Looking for GE-Proton releases…";

    pub fn could_not_list_releases(message: &str) -> String {
        format!("Could not list GE-Proton releases: {message}")
    }

    pub const GETTING_PROTON: &str = "Getting GE-Proton…";
    pub const GETTING_PROTON_FOR_PLAY: &str = "No Proton found: getting GE-Proton…";
    pub const NO_RELEASE_FOUND: &str = "No GE-Proton release was found.";

    pub fn not_in_release_list(tag: &str) -> String {
        format!("{tag} is not in the release list.")
    }

    pub fn proton_downloaded(tag: &str) -> String {
        format!("{tag} downloaded.")
    }

    pub fn proton_downloaded_play_uses_it(tag: &str) -> String {
        format!("{tag} downloaded. Play will use it.")
    }

    /// Note the spelling: "cancelled" here, "canceled" for installs (SPEC-B 7.5).
    pub const PROTON_CANCELLED: &str = "Proton download cancelled.";

    pub fn proton_failed(message: &str) -> String {
        format!("Proton download failed: {message}")
    }

    /// The download thread panicked: said plainly instead of leaving the launcher stuck on Cancel.
    pub const PROTON_INTERNAL_ERROR: &str = "an internal error stopped the download";

    /// Not in the C# (it would loop): the download finished but no Proton can be resolved afterwards.
    pub const PROTON_STILL_MISSING: &str =
        "GE-Proton was downloaded but could not be found afterwards.";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_match_the_catalog() {
        assert_eq!(
            confirm_text("/x/y", &confirm_from_local("/m", "17.1")),
            "Install WildStar into:\n\n/x/y\n\nFrom mirror:\n/m\n\nThis writes about 17.1 GB and takes a few minutes."
        );
        assert_eq!(
            confirm_from_web("1.0", "2.0", "the WS Launcher CDN"),
            "Downloads 1.0 GB of the 2.0 GB game data from the WS Launcher CDN, checks it, then builds the client \
             (about 17.7 GB, with English, German and French). The download resumes if it is interrupted."
        );
        assert_eq!(
            confirm_from_web_cached("example.test"),
            "The game data from example.test is already downloaded. This builds the client \
             (about 17.7 GB, with English, German and French)."
        );
        assert_eq!(source_problem("P"), "P (Cog → Source)");
        assert_eq!(
            only_free_here("1.0", "2.0"),
            "Only 1.0 GB free on that drive; this needs about 2.0 GB."
        );
        assert_eq!(
            only_free_cache("1.0", "2.0"),
            "Only 1.0 GB free beside the launcher; the download needs 2.0 GB there."
        );
        assert_eq!(launching_windows("h"), "Launching WildStar → h…");
    }
}
