//! Headless install (SPEC-A 12, SPEC-A 8.1 to 8.4): `WSLauncher --install <dir> --source
//! cdn|mirror:<folder>|url:<http(s) url> --yes [--host H] [--lang xx] [--keep-pack] [--cache-dir DIR]`.
//!
//! Same order of checks as the window's install (SPEC-A 8.1): source usable, folder holds no client yet,
//! free space, confirmation text (`--yes` stands for the click), then the install and a second look at
//! what was written. Exit 0 only when the install returned ok AND the verification passed.
//! Every printed string passes through `hide_cdn_host`. Owner: worker "win+cli".
//!
//! After a verified install the folder, the source (CDN, custom address or mirror folder), and the server
//! (`--host`) and language (`--lang` when they were given), are saved in the launcher's settings, so the
//! window opens on the install, shows the source it came from and Play connects to the server the final
//! message names (audit cli-build-8). The download cache of a web source is always
//! `<cache dir>/mirror-<id>`, so `--cache-dir` can never make a mirror's files replace other files of a
//! folder (audit cli-build-9).
use crate::controller::space::{self, FolderChecks};
use crate::controller::texts;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use wslauncher_core::client::{find_client_binary, free_space, same_filesystem};
use wslauncher_core::config::{LauncherConfig, LoadOutcome};
use wslauncher_core::install::{
    install, install_incomplete, probe_install_folder, verify_install, InstallResult, Verification,
    ARCHIVE_MODULES,
};
use wslauncher_core::mirror::http::{
    check_download_source, http_cache_dir, HttpMirrorSource, HttpOptions,
};
use wslauncher_core::mirror::local::LocalMirrorSource;
use wslauncher_core::mirror::state::mirror_state;
use wslauncher_core::mirror::MirrorSource;
use wslauncher_core::portable::Portable;
use wslauncher_core::progress::{CancelToken, Progress};
use wslauncher_core::text::{
    format_gb, hide_cdn_host_str, is_http_url, mirror_cache_id, normalize_host, normalize_language,
    source_name, CDN_AVAILABLE, CDN_BASE_URL, DEFAULT_HOST,
};

/// What to do about a download cache on a FAT drive, said in command-line terms.
const CACHE_ON_FAT_HINT: &str =
    "Pass --cache-dir with a folder on a drive with a different format, such as NTFS.";

/// Where the game data comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The WS Launcher CDN.
    Cdn,
    /// A local mirror folder.
    Mirror(String),
    /// Any other web mirror (the stand-in server uses `http://127.0.0.1:<port>/`).
    Url(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallArgs {
    pub dir: String,
    pub source: Source,
    pub yes: bool,
    /// The server the client is told about. `DEFAULT_HOST` unless `--host` was given.
    pub host: String,
    /// Was `--host` given? Only then is the server saved in the settings (audit cli-build-8).
    pub host_given: bool,
    /// en | de | fr
    pub language: String,
    /// Was `--lang` given? Only then is the language saved in the settings.
    pub language_given: bool,
    pub keep_pack: bool,
    pub cache_dir: Option<PathBuf>,
}

/// Parse `args` (the whole command line, `args[0]` is `--install`). `Err` is the problem text; the caller
/// prints it with the usage and exits 2.
pub fn parse_args(args: &[String]) -> Result<InstallArgs, String> {
    let mut it = args.iter().skip(1);
    let dir = match it.next() {
        Some(d) if !d.starts_with("--") && !d.trim().is_empty() => d.clone(),
        _ => return Err(
            "--install needs the folder to install into, e.g. --install <dir> --source cdn --yes"
                .into(),
        ),
    };
    let mut source: Option<Source> = None;
    let mut yes = false;
    let mut host = DEFAULT_HOST.to_string();
    let mut host_given = false;
    let mut language = "en".to_string();
    let mut language_given = false;
    let mut keep_pack = false;
    let mut cache_dir: Option<PathBuf> = None;
    while let Some(opt) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match opt.as_str() {
            "--yes" => yes = true,
            "--keep-pack" => keep_pack = true,
            "--source" => source = Some(parse_source(&value("--source")?)?),
            "--host" => {
                let h = value("--host")?;
                host = normalize_host(&h).map_err(|e| format!("--host: {e}"))?;
                host_given = true;
            }
            "--lang" => {
                let l = value("--lang")?;
                let n = normalize_language(&l);
                if l.trim().to_lowercase() != n {
                    return Err(format!(
                        "--lang must be en, de or fr (got \"{}\")",
                        l.trim()
                    ));
                }
                language = n.to_string();
                language_given = true;
            }
            "--cache-dir" => {
                let d = value("--cache-dir")?;
                if d.trim().is_empty() {
                    return Err("--cache-dir needs a folder".into());
                }
                cache_dir = Some(PathBuf::from(d));
            }
            other => return Err(format!("unknown option for --install: {other}")),
        }
    }
    let source = source.ok_or(
        "--install needs --source cdn, --source mirror:<folder> or --source url:<http(s) url>",
    )?;
    Ok(InstallArgs {
        dir,
        source,
        yes,
        host,
        host_given,
        language,
        language_given,
        keep_pack,
        cache_dir,
    })
}

fn parse_source(s: &str) -> Result<Source, String> {
    if s == "cdn" {
        return Ok(Source::Cdn);
    }
    if let Some(folder) = s.strip_prefix("mirror:") {
        if folder.trim().is_empty() {
            return Err("--source mirror: needs a folder (mirror:<folder>)".into());
        }
        return Ok(Source::Mirror(folder.to_string()));
    }
    if let Some(url) = s.strip_prefix("url:") {
        if !is_http_url(url) {
            return Err("--source url: needs an http(s) address (url:https://host/path)".into());
        }
        // Plain http is refused except for this machine, the same rule as the window and the download
        // code (audit #6, cli-build-10): said now, before anything else is asked.
        check_download_source(url).map_err(|e| format!("--source url: {e}"))?;
        return Ok(Source::Url(url.trim().to_string()));
    }
    Err("--source must be cdn, mirror:<folder> or url:<http(s) url>".into())
}

// ------------------------------------------------------------------------------------------ output

/// Where lines go. The real one is stdout/stderr; the tests collect them.
pub trait Sink: Sync {
    fn out(&self, line: &str);
    fn err(&self, line: &str);
}

pub struct StdSink;

impl Sink for StdSink {
    fn out(&self, line: &str) {
        // A closed pipe must not panic the install, so `println!` is not used.
        let _ = writeln!(std::io::stdout().lock(), "{line}");
    }
    fn err(&self, line: &str) {
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

/// Every string that is printed goes through here, so the CDN's raw address can never reach the screen.
struct Say<'a>(&'a dyn Sink);

impl Say<'_> {
    fn out(&self, s: &str) {
        self.0.out(&hide_cdn_host_str(s));
    }
    fn err(&self, s: &str) {
        self.0.err(&hide_cdn_host_str(s));
    }
}

/// One progress report as a line (SPEC-A 6.7, the C# `--compile` format `"  [{Percent,5:F0}%] {Phase,-8} {Label}"`).
pub fn progress_line(p: &Progress) -> String {
    format!(
        "  [{:>5}%] {:<8} {}",
        p.percent.round() as i64,
        p.phase.as_str(),
        p.label
    )
}

// ---------------------------------------------------------------------------------- decisions (pure)

/// The free-space refusals of SPEC-A 8.2. `free` and the free figure of `cache` of 0 mean "unknown" and
/// disable their check. `same_drive` and `cache` only matter for a web install (`remaining` > 0 or a cache
/// folder). `cache` is the download cache folder and the space free on its drive; the text names that
/// folder, because with `--cache-dir` it is not "beside the launcher" (audit cli-build-15).
pub fn space_problem(
    install_bytes: u64,
    free: u64,
    same_drive: bool,
    remaining: u64,
    cache: Option<(&Path, u64)>,
) -> Option<String> {
    let need_here = space::need_here(install_bytes, remaining, same_drive);
    if free > 0 && free < need_here {
        return Some(format!(
            "Only {} GB free on that drive; this needs about {} GB.",
            format_gb(free),
            format_gb(need_here)
        ));
    }
    if let Some((cache_folder, cache_free)) = cache {
        if !same_drive && cache_free > 0 && cache_free < remaining {
            return Some(format!(
                "Only {} GB free on the drive that holds the download cache folder {}; the download needs {} GB there.",
                format_gb(cache_free),
                cache_folder.display(),
                format_gb(remaining)
            ));
        }
    }
    None
}

/// The confirmation text of SPEC-A 8.3 (`--yes` answers it). The manifest's warnings are not repeated
/// here: they were printed when the manifest was loaded (audit cli-build-4), and a web install is only
/// offered when the manifest lists all five layouts, so "English, German and French" is always true.
pub fn confirmation_text(dir: &str, plan: &Plan) -> String {
    let from = match plan {
        Plan::Local {
            root,
            install_bytes,
            ..
        } => format!(
            "From mirror:\n{root}\n\nThis writes about {} GB and takes a few minutes.",
            format_gb(*install_bytes)
        ),
        Plan::Web { url, total, remaining, .. } if *remaining > 0 => format!(
            "Downloads {} GB of the {} GB game data from {}, checks it, then builds the client \
             (about 17.7 GB, with English, German and French). The download resumes if it is interrupted.",
            format_gb(*remaining),
            format_gb(*total),
            source_name(url)
        ),
        Plan::Web { url, .. } => format!(
            "The game data from {} is already downloaded. This builds the client \
             (about 17.7 GB, with English, German and French).",
            source_name(url)
        ),
    };
    format!("Install WildStar into:\n\n{dir}\n\n{from}")
}

/// Is the install a success: it returned ok AND the verification (when it ran) found no problem.
fn is_success(result: &InstallResult, verification: Option<&Verification>) -> bool {
    result.ok && verification.is_some_and(Verification::ok)
}

/// The final report: problems and warnings first, then the `INSTALL OK:` / `INSTALL FAILED:` line, and the
/// exit code (0 only on success).
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub code: i32,
    pub lines: Vec<String>,
}

/// `extra_warnings`: things found after the install (for example the pack could not be removed).
/// `suffix` is appended to the message of a successful install.
pub fn conclude(
    result: &InstallResult,
    verification: Option<&Verification>,
    extra_warnings: &[String],
    suffix: &str,
) -> Outcome {
    let mut lines = Vec::new();
    if let Some(v) = verification {
        lines.extend(v.problems.iter().map(|p| format!("PROBLEM: {p}")));
    }
    lines.extend(result.warnings.iter().map(|w| format!("WARNING: {w}")));
    lines.extend(extra_warnings.iter().map(|w| format!("WARNING: {w}")));
    if let Some(v) = verification {
        lines.extend(v.notes.iter().map(|n| format!("NOTE: {n}")));
        if v.ok() {
            lines.push(format!(
                "Verified {} files against their index entries.",
                v.files_checked
            ));
        }
    }
    let success = is_success(result, verification);
    if success {
        lines.push(format!("INSTALL OK: {}{suffix}", result.message));
    } else if result.ok {
        // Installed, but the second look found problems.
        let problems = verification
            .map(|v| v.problems.join("; "))
            .unwrap_or_default();
        lines.push(format!(
            "INSTALL FAILED: The install finished but failed verification: {problems}"
        ));
    } else {
        lines.push(format!("INSTALL FAILED: {}", result.message));
    }
    Outcome {
        code: i32::from(!success),
        lines,
    }
}

// ------------------------------------------------------------------------------------------ the run

/// What the install reads from. Built before any question is asked, so a bad source is reported first.
pub enum Plan {
    Local {
        root: String,
        /// Space the install needs, from the mirror's layouts (the check and the confirm text use it).
        install_bytes: u64,
        /// Archives whose layout the mirror folder does not have. The headless check needs all five, so
        /// an install from it is refused before anything is built (audit cli-build-4).
        missing_layouts: Vec<&'static str>,
    },
    Web {
        http: Box<HttpMirrorSource>,
        url: String,
        total: u64,
        remaining: u64,
        /// What the manifest does not list (printed as soon as the manifest is loaded).
        warnings: Vec<String>,
        /// Archives whose layout the manifest does not list. The headless check needs all five, so a
        /// web install with any of these is refused before a byte is downloaded (audit cli-build-4).
        missing_layouts: Vec<&'static str>,
    },
}

/// The machine side of an install, replaceable by tests.
pub struct Env {
    /// The launcher's data folder (settings and the web cache `<root>/cache/mirror-<id>`). `None` = the
    /// real one, looked up only when it is needed: a web install without `--cache-dir`, or the settings
    /// saved after a verified install.
    pub portable: Option<Portable>,
    /// Where the settings seed a first folder from (the ClientConnector file); `None` in tests.
    pub user_config_dir: Option<PathBuf>,
    /// Free space of a folder's drive, 0 = unknown. Real: `free_space`; tests swap it, because no test
    /// can fill a drive (audit cli-build-20).
    pub free_space: fn(&Path) -> u64,
    /// Are the two folders on the same drive? Real: `same_filesystem`; tests swap it, because a test has
    /// no second drive.
    pub same_drive: fn(&Path, &Path) -> bool,
    /// `None` = production HTTP behaviour.
    pub http: Option<HttpOptions>,
    /// Space the client needs; `None` = from the mirror's layouts (local) / 18 GiB (web).
    pub install_bytes: Option<u64>,
    /// The drive questions about the folders (links, FAT); real in production.
    pub checks: FolderChecks,
}

impl Env {
    /// The data folder: the one given, else the real one (resolving it creates `data/` beside the exe).
    fn portable(&self) -> &Portable {
        self.portable.as_ref().unwrap_or_else(|| Portable::global())
    }
}

/// `--install` for the real process.
pub fn run(args: &InstallArgs) -> i32 {
    execute(
        args,
        &Env {
            portable: None,
            user_config_dir: wslauncher_core::client::user_config_dir(),
            free_space,
            same_drive: same_filesystem,
            http: None,
            install_bytes: None,
            checks: FolderChecks::real(),
        },
        &StdSink,
        &CancelToken::new(),
    )
}

/// Why the source cannot be used at all, said before anything is opened: the CDN is switched off in this
/// build (the window says the same, audit cli-build-22).
fn source_refusal(source: &Source, cdn_available: bool) -> Option<String> {
    (matches!(source, Source::Cdn) && !cdn_available).then(|| texts::CDN_NOT_SERVING.to_string())
}

/// The download cache folder of a web source: `<--cache-dir>/mirror-<id>`, or the launcher's own
/// `<data>/cache/mirror-<id>`. The `mirror-<id>` folder is always created for the launcher alone, so files
/// named by a mirror can only land in a folder that is the launcher's (audit cli-build-9).
fn cache_folder(args: &InstallArgs, env: &Env, url: &str) -> PathBuf {
    match &args.cache_dir {
        Some(dir) => dir.join(format!("mirror-{}", mirror_cache_id(url))),
        None => http_cache_dir(env.portable().root(), url),
    }
}

/// The archives (of the five the headless check needs) whose layout the manifest does not list.
fn missing_layouts(http: &HttpMirrorSource) -> Vec<&'static str> {
    let Some(manifest) = http.manifest() else {
        return Vec::new();
    };
    ARCHIVE_MODULES
        .iter()
        .map(|(module, _)| *module)
        .filter(|module| manifest.find(&format!("layouts/{module}.layout")).is_none())
        .collect()
}

/// The archives (of the five the headless check needs) whose layout a local mirror folder does not have.
fn missing_local_layouts(source: &LocalMirrorSource) -> Vec<&'static str> {
    ARCHIVE_MODULES
        .iter()
        .map(|(module, _)| *module)
        .filter(|module| !source.has_layout(module))
        .collect()
}

/// The refusal for a source that cannot give the five archives the headless check needs, in the same
/// words for a web source and a mirror folder. `what` is "download source" or "mirror folder".
fn missing_layouts_refusal(what: &str, missing: &[&str], nothing_was: &str) -> String {
    format!(
        "The {what} is missing parts of the game data ({}), so the client could not be built completely. Nothing was {nothing_was}. Use another source.",
        missing.join(", ")
    )
}

fn open_plan(args: &InstallArgs, env: &Env) -> Result<Plan, String> {
    if let Some(problem) = source_refusal(&args.source, CDN_AVAILABLE) {
        return Err(problem);
    }
    let url = match &args.source {
        Source::Mirror(root) => {
            let (ready, note) = mirror_state(root);
            return if ready {
                let source = LocalMirrorSource::open(root)
                    .map_err(|e| format!("Mirror at {root} could not be opened: {e}"))?;
                Ok(Plan::Local {
                    root: root.clone(),
                    install_bytes: space::local_install_bytes(&source),
                    missing_layouts: missing_local_layouts(&source),
                })
            } else {
                Err(format!("Mirror at {root} cannot be used: {note}."))
            };
        }
        Source::Cdn => CDN_BASE_URL.to_string(),
        Source::Url(u) => u.clone(),
    };
    // An unprotected address is refused with its own text, not as "could not reach" (audit #6).
    check_download_source(&url).map_err(|e| e.to_string())?;
    let cache = cache_folder(args, env, &url);
    let unreachable = |e: &dyn std::fmt::Display| {
        format!(
            "Could not reach the download source {}: {}",
            source_name(&url),
            hide_cdn_host_str(&e.to_string())
        )
    };
    let http = match &env.http {
        Some(o) => HttpMirrorSource::with_options(&url, &cache, o.clone()),
        None => HttpMirrorSource::new(&url, &cache),
    }
    .map_err(|e| unreachable(&e))?;
    let (total, remaining) = http.load_manifest().map_err(|e| unreachable(&e))?;
    // A manifest whose sizes no mirror could have is refused before anything is asked (audit security-4).
    if let Some(problem) = space::absurd_total_problem(total) {
        return Err(problem);
    }
    let warnings = http.warnings();
    let missing_layouts = missing_layouts(&http);
    Ok(Plan::Web {
        http: Box::new(http),
        url,
        total,
        remaining,
        warnings,
        missing_layouts,
    })
}

/// Loads the launcher's settings and says on stderr what the load changed on its own, for example a saved
/// Custom server address that cannot be used and was replaced by the default server (audit config-7). The
/// load rewrites the file, so a note is said by the first load only: once per run, and not again by the
/// next window or command.
fn load_settings(env: &Env, say: &Say) -> LoadOutcome {
    let outcome = LauncherConfig::load_detailed(env.portable(), env.user_config_dir.as_deref());
    for note in &outcome.notes {
        say.err(&format!("NOTE: {note}"));
    }
    outcome
}

/// A path as absolute text, so the saved settings do not depend on the folder the command ran in.
fn absolute_text(path: &str) -> String {
    std::path::absolute(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| path.to_string())
}

/// Saves what a verified install decided (audit cli-build-8): the install folder, the source (CDN, custom
/// address or mirror folder), and the server and the language when `--host` and `--lang` were given. The settings are read again here, because the install
/// may have taken hours and a window may have changed them meanwhile. A settings file that could not be
/// set aside is never overwritten (`save_guarded`).
fn remember_install(args: &InstallArgs, env: &Env) -> Result<(), String> {
    let portable = env.portable();
    // No notes here: the load at the start of the command already said them, and a settings file that
    // could not be rewritten would otherwise say the same note twice.
    let outcome = LauncherConfig::load_detailed(portable, env.user_config_dir.as_deref());
    let mut blocked = outcome.blocked.clone();
    let mut cfg = outcome.config;
    cfg.game_directory = Some(absolute_text(&args.dir));
    // The source the install came from, as the window keeps it after the player chose it there: the mode,
    // and the address or the mirror folder that goes with it (audit cli-build-8). The CDN is only saved
    // while it is serving, as the window's Source menu does.
    match &args.source {
        Source::Cdn => {
            if CDN_AVAILABLE {
                cfg.set_source_mode("cdn");
            }
        }
        Source::Url(url) => {
            cfg.set_custom_source_url(url);
            cfg.set_source_mode("custom");
        }
        Source::Mirror(root) => {
            cfg.mirror_root = Some(absolute_text(root));
            cfg.set_source_mode("mirror");
        }
    }
    if args.host_given {
        cfg.set_host(&args.host)?;
        let mode = if args.host.eq_ignore_ascii_case(DEFAULT_HOST) {
            "bezgelor"
        } else {
            "custom"
        };
        cfg.set_server_mode(mode);
    }
    if args.language_given {
        cfg.set_language(&args.language);
    }
    cfg.save_guarded(portable, &mut blocked).map(|_| ())
}

/// The whole headless install. Returns the exit code: 0 = installed and verified, 1 = failed or refused,
/// 2 = `--yes` missing (the confirmation text was printed).
pub fn execute(args: &InstallArgs, env: &Env, sink: &dyn Sink, cancel: &CancelToken) -> i32 {
    let say = Say(sink);
    let fail = |msg: &str| -> i32 {
        say.out(&format!("INSTALL FAILED: {msg}"));
        1
    };

    // 1. the source is usable (SPEC-A 8.1 steps 3 and 4)
    let mut plan = match open_plan(args, env) {
        Ok(p) => p,
        Err(msg) => return fail(&msg),
    };
    if let (Plan::Local { install_bytes, .. }, Some(over)) = (&mut plan, env.install_bytes) {
        *install_bytes = over;
    }
    let dir = args.dir.as_str();

    // 1b. what the manifest warned about is said at once, and a source that cannot give a client the
    //     headless check accepts is refused before anything is downloaded or built (audit cli-build-4):
    //     a web source by its manifest, a mirror folder by the layouts it holds
    match &plan {
        Plan::Web {
            warnings,
            missing_layouts,
            ..
        } => {
            for w in warnings {
                say.out(&format!("WARNING: {w}"));
            }
            if !missing_layouts.is_empty() {
                return fail(&missing_layouts_refusal(
                    "download source",
                    missing_layouts,
                    "downloaded",
                ));
            }
        }
        Plan::Local {
            missing_layouts, ..
        } => {
            if !missing_layouts.is_empty() {
                return fail(&missing_layouts_refusal(
                    "mirror folder",
                    missing_layouts,
                    "built",
                ));
            }
        }
    }

    // 2a. the folder is not, does not hold and is not inside the mirror or the download cache, has no
    //     link in it, is not on a FAT drive, and the cache is not on one either (audit install-2,
    //     fs-kinds-2)
    let mirror_root = match &args.source {
        Source::Mirror(root) => Some(Path::new(root.as_str())),
        _ => None,
    };
    let cache_dir = match &plan {
        Plan::Web { http, .. } => Some(http.cache_dir()),
        Plan::Local { .. } => None,
    };
    if let Some(problem) = space::install_folder_problem(
        &env.checks,
        Path::new(dir),
        mirror_root,
        cache_dir,
        CACHE_ON_FAT_HINT,
    ) {
        return fail(&problem);
    }

    // 2. the folder holds no client yet (step 6): refused outright, unless an earlier install there was
    //    never finished (it carries the marker), which is installed over (audit #2)
    let unfinished = install_incomplete(Path::new(dir));
    if find_client_binary(dir).is_some() && !unfinished {
        return fail(&format!(
            "{dir} already contains a client. Choose an empty folder — this would overwrite it."
        ));
    }

    // 2b. "an empty folder" is enforced, as in the window: a folder that holds files, the launcher's own
    //     data folder and anything around or inside it are refused (audit player-docs-accuracy-4)
    if let Some(problem) =
        space::install_folder_content_problem(Path::new(dir), env.portable().root(), unfinished)
    {
        return fail(&problem);
    }

    // 3. free space (SPEC-A 8.2)
    let (install_bytes, remaining, cache) = match &plan {
        Plan::Local { install_bytes, .. } => (*install_bytes, 0, None),
        Plan::Web {
            http, remaining, ..
        } => (
            env.install_bytes.unwrap_or(space::WEB_INSTALL_BYTES),
            *remaining,
            Some(http.cache_dir().to_path_buf()),
        ),
    };
    let same_drive = cache
        .as_deref()
        .is_none_or(|c| (env.same_drive)(Path::new(dir), c));
    let cache_space = cache.as_deref().map(|c| (c, (env.free_space)(c)));
    if let Some(problem) = space_problem(
        install_bytes,
        (env.free_space)(Path::new(dir)),
        same_drive,
        remaining,
        cache_space,
    ) {
        return fail(&problem);
    }

    // 3b. can the folder be written? Found before the download, not after it (audit failure-paths-4)
    if let Err(e) = probe_install_folder(Path::new(dir)) {
        return fail(&e.to_string());
    }

    // 4. the confirmation (SPEC-A 8.3); `--yes` stands for the click
    say.out(&confirmation_text(dir, &plan));
    if !args.yes {
        say.err("Nothing was installed: add --yes to confirm and start the install.");
        return 2;
    }

    // 5. open the source and install
    let local_source;
    let source: &dyn MirrorSource = match &plan {
        Plan::Local { root, .. } => match LocalMirrorSource::open(root) {
            Ok(s) => {
                local_source = s;
                &local_source
            }
            Err(e) => return fail(&format!("Mirror at {root} could not be opened: {e}")),
        },
        Plan::Web { http, .. } => http.as_ref(),
    };
    // The settings are loaded here, once, before the install starts, so a note about them (a replaced server
    // address) is said first and not after hours of downloading (audit config-7). The server Play will use,
    // for the closing message: the one asked for, else the one already saved.
    let saved = load_settings(env, &say).config;
    let host = if args.host_given {
        args.host.clone()
    } else {
        saved.play_host().to_string()
    };
    let last_line = Mutex::new(String::new());
    let report = |p: Progress| {
        let line = progress_line(&p);
        let mut last = last_line.lock().unwrap_or_else(|e| e.into_inner());
        if *last != line {
            say.out(&line);
            *last = line;
        }
    };
    let result = match install(source, dir, &host, &args.language, &report, cancel) {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string()),
    };

    // 6. a second look at what is on disk. The installer excuses archives without a layout; the headless
    //    check does not (SPEC-A 12: all five archives must be present), so nothing is skipped here.
    let verification = result.ok.then(|| verify_install(Path::new(dir), &[]));

    // 7. after a good web install the downloaded pack is deleted (SPEC-A 6.9) unless --keep-pack
    let mut extra_warnings = Vec::new();
    let mut suffix = String::new();
    let success = is_success(&result, verification.as_ref());
    if success && !args.keep_pack {
        if let Plan::Web { http, .. } = &plan {
            match http.delete_pack() {
                Ok(()) => suffix.push_str(" The downloaded game data was removed to free space."),
                Err(e) => extra_warnings.push(format!(
                    "The downloaded game data could not be removed: {e}"
                )),
            }
        }
    }

    // 8. a verified install is remembered: the window opens on this folder (audit cli-build-8). The
    //    install itself worked, so a settings file that cannot be written is a warning, not a failure.
    if success {
        match remember_install(args, env) {
            Ok(()) => say.out(
                "Saved the install folder and the source (and --host and --lang, when given) in the launcher's settings.",
            ),
            Err(e) => extra_warnings.push(format!(
                "The install worked, but the launcher's settings could not be saved: {e}"
            )),
        }
    }
    let outcome = conclude(&result, verification.as_ref(), &extra_warnings, &suffix);
    for line in &outcome.lines {
        say.out(line);
    }
    outcome.code
}

#[cfg(test)]
mod tests;
