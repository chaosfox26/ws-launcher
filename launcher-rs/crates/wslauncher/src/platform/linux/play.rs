//! Play through Proton (SPEC-B 3.5) and the embedded Windows helper. Owner: worker "linux".
//!
//! The process that is started (LinuxLauncher.cs:696-710), exactly:
//!
//! ```text
//! setsid /bin/sh -c 'exec "$0" "$@" >>"$WSLAUNCHER_LOG" 2>&1 </dev/null' \
//!        <proton dir>/proton run <starter> --launch <Z:\client path> /auth <host> /authNc <host> ...
//! ```
//!
//! [`build_play_command`] is a pure function that produces the whole description ([`PlaySpec`]); [`play`] only
//! prepares the folders, appends the log header and spawns it detached.
use super::storage::{self, Storage};
use crate::platform::{play_args, PlayRequest};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The shell wrapper: Proton's output goes straight into the log through `sh`, not through the launcher, so
/// a launcher that crashes or is killed does not leave the game writing into a dead pipe, and the game
/// keeps running. A normal Exit closes the games separately (see `stop_started`). stdin is /dev/null.
pub const SH_SCRIPT: &str = "exec \"$0\" \"$@\" >>\"$WSLAUNCHER_LOG\" 2>&1 </dev/null";

/// What the process needs from its surroundings; tests build their own.
#[derive(Clone, Debug)]
pub struct Env {
    /// The user's home (`~`), used to find `~/.local/share/Steam`.
    pub home: PathBuf,
    /// The extracted Windows starter (`runtime::ensure_helper`).
    pub helper: PathBuf,
    /// Local time, `yyyy-MM-ddTHH:mm:ss`, for the log header.
    pub now: String,
    /// Where a blank `ProtonPrefix` goes (`<root>/proton`): the data folder, or the per-user data folder when
    /// the data folder refuses Proton's symlinks (audit #9). `None`: the request's own data folder, as it is.
    pub storage: Option<Storage>,
}

impl Env {
    pub fn real(helper: PathBuf, data_root: &Path) -> Env {
        Env {
            home: super::proton::home_dir(),
            helper,
            now: local_timestamp(),
            storage: Some(storage::for_data_root(data_root)),
        }
    }
}

/// The whole command, ready to spawn. Nothing in it is a shell string except [`SH_SCRIPT`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaySpec {
    /// `setsid` (found through PATH).
    pub program: String,
    /// `/bin/sh -c <script> <proton>/proton run <starter> --launch <Z:\...> <12 game tokens>`
    pub args: Vec<OsString>,
    /// Only what is added to the inherited environment: `WSLAUNCHER_LOG`, `STEAM_COMPAT_DATA_PATH`,
    /// `STEAM_COMPAT_CLIENT_INSTALL_PATH` (nothing else is set or changed, SPEC-B 3.5.2).
    pub envs: Vec<(String, OsString)>,
    /// The client's own folder (`Client64`).
    pub cwd: PathBuf,
    /// `<data>/logs/proton.txt`
    pub log_path: PathBuf,
    /// Proton prefix (`STEAM_COMPAT_DATA_PATH`); created before the start.
    pub prefix: PathBuf,
    /// The line appended to the log before the start (ends with `\n`).
    pub log_header: String,
    /// Folder name of the Proton in use (for the "Launching WildStar through ..." toast).
    pub proton_name: String,
}

/// `Z:` + the full Linux path with `/` turned into `\`: the client path as Wine sees it (LL:689).
pub fn windows_path(client: &Path) -> String {
    let full = std::path::absolute(client).unwrap_or_else(|_| client.to_path_buf());
    format!("Z:{}", full.to_string_lossy().replace('/', "\\"))
}

/// `windows_binary` (`Z:\home\me\Games\...`) with the home folder at its start shown as `~`
/// (`~\Games\...`). Only a whole leading folder name matches (a home `me` is not `me2`), and
/// nothing changes for an empty or root home.
fn home_as_tilde(windows_binary: &str, home: &Path) -> String {
    let home = home.to_string_lossy();
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return windows_binary.to_string();
    }
    let win_home = format!("Z:{}", home.replace('/', "\\"));
    match windows_binary.strip_prefix(&win_home) {
        Some(rest) if rest.is_empty() || rest.starts_with('\\') => format!("~{rest}"),
        _ => windows_binary.to_string(),
    }
}

/// Build the Proton invocation (pure apart from one `is_dir` check for the Steam folder; the prefix folder
/// comes from `env.storage`, which `Env::real` fills by testing the data folder).
pub fn build_play_command(req: &PlayRequest, env: &Env) -> Result<PlaySpec, String> {
    let proton_dir = req.proton_dir.trim();
    if proton_dir.is_empty() {
        return Err("No Proton was chosen.".to_string());
    }
    let proton_dir = PathBuf::from(proton_dir);
    let proton_name = proton_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cwd = req
        .client
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("{} has no folder.", req.client.display()))?
        .to_path_buf();

    let prefix = if req.proton_prefix.trim().is_empty() {
        // The folder is judged by a real test symlink (`storage`), not by guessing at file systems.
        env.storage
            .as_ref()
            .map_or(&req.data_root, |s| &s.root)
            .join("proton")
    } else {
        PathBuf::from(&req.proton_prefix)
    };
    let steam = env.home.join(".local").join("share").join("Steam");
    let client_install = if steam.is_dir() {
        steam
    } else {
        prefix.clone()
    };
    let log_path = req.data_root.join("logs").join("proton.txt");

    let windows_binary = windows_path(&req.client);
    let tokens = play_args(&req.host, &req.language);

    let mut args: Vec<OsString> = vec![
        "/bin/sh".into(),
        "-c".into(),
        SH_SCRIPT.into(),
        proton_dir.join("proton").into_os_string(),
        "run".into(),
        env.helper.clone().into_os_string(),
        "--launch".into(),
        windows_binary.clone().into(),
    ];
    args.extend(tokens.iter().map(OsString::from));

    let starter_name = env
        .helper
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The log is what players are asked to send for help: show their home folder as `~`, not their user name.
    let log_header = format!(
        "=== {} {} run {} --launch {} {}\n",
        env.now,
        proton_name,
        starter_name,
        home_as_tilde(&windows_binary, &env.home),
        tokens.join(" ")
    );

    Ok(PlaySpec {
        program: "setsid".to_string(),
        args,
        envs: vec![
            (
                "WSLAUNCHER_LOG".to_string(),
                log_path.clone().into_os_string(),
            ),
            (
                "STEAM_COMPAT_DATA_PATH".to_string(),
                prefix.clone().into_os_string(),
            ),
            (
                "STEAM_COMPAT_CLIENT_INSTALL_PATH".to_string(),
                client_install.into_os_string(),
            ),
        ],
        cwd,
        log_path,
        prefix,
        log_header,
        proton_name,
    })
}

/// Create the prefix and log folders, append the header, spawn detached. Nothing is waited for: a thread only
/// reaps the `setsid` process so it does not stay a zombie while the launcher is open.
pub fn start(spec: &PlaySpec) -> Result<(), String> {
    fs::create_dir_all(&spec.prefix).map_err(|e| format!("{}: {e}", spec.prefix.display()))?;
    if let Some(dir) = spec.log_path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Neither log may grow for ever: past a few MB the old one is kept as `<name>.1` and a fresh one starts.
    rotate_log(&spec.log_path, MAX_LOG_BYTES);
    if let Some(dir) = spec
        .args
        .get(5) // the game starter, which writes `launch.log` beside itself
        .and_then(|helper| Path::new(helper).parent())
    {
        rotate_log(&dir.join("launch.log"), MAX_LOG_BYTES);
    }
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&spec.log_path)
        .map_err(|e| format!("{}: {e}", spec.log_path.display()))?;
    log.write_all(spec.log_header.as_bytes())
        .map_err(|e| format!("{}: {e}", spec.log_path.display()))?;
    drop(log);

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in &spec.envs {
        cmd.env(k, v);
    }
    // A name unique to this start: every process the game spawns inherits it, wherever Wine puts it
    // (own session, own process group), and no other start or program has it.
    let marker = new_start_marker();
    cmd.env(START_MARKER_VAR, &marker);
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", spec.program))?;
    remember_started(Started { marker });
    let log_path = spec.log_path.clone();
    let began = std::time::Instant::now();
    std::thread::spawn(move || {
        let status = child.wait();
        // Proton that ends within seconds did not run the game (prefix could not be built, bad Proton, ...):
        // keep the last line of its log so the player gets a reason instead of silence.
        if began.elapsed() < EARLY_EXIT_WINDOW {
            remember_early_exit(&log_path, began.elapsed(), status.ok());
        }
    });
    Ok(())
}

/// A Proton that ends sooner than this after Play did not get as far as the game.
const EARLY_EXIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(15);

type EarlyExits = Vec<(PathBuf, String)>;
static EARLY_EXITS: std::sync::Mutex<EarlyExits> = std::sync::Mutex::new(Vec::new());

/// The last non-empty line of a log (its final 8 KB are read), cut to 200 characters.
fn last_log_line(log: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(8192))).ok()?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    Some(line.chars().take(200).collect())
}

fn remember_early_exit(
    log: &Path,
    after: std::time::Duration,
    status: Option<std::process::ExitStatus>,
) {
    let how = match status.and_then(|s| s.code()) {
        Some(0) => "ended".to_string(),
        Some(code) => format!("stopped with code {code}"),
        None => "was stopped".to_string(),
    };
    let mut text = format!(
        "Proton {how} after {} s, before the game was up.",
        after.as_secs().max(1)
    );
    if let Some(line) = last_log_line(log) {
        text.push_str(&format!(" The last line of logs/proton.txt: {line}"));
    }
    let mut all = EARLY_EXITS.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|(p, _)| p != log);
    all.push((log.to_path_buf(), text));
}

/// For the controller: the note about a Proton that ended within seconds of Play (once; `None` when the last
/// start of this data folder is still running or ran for a while). Check shortly after Play.
#[allow(dead_code)] // the controller shows it (wave 2); tests cover it here
pub fn take_early_exit(data_root: &Path) -> Option<String> {
    let log = data_root.join("logs").join("proton.txt");
    let mut all = EARLY_EXITS.lock().unwrap_or_else(|p| p.into_inner());
    let at = all.iter().position(|(p, _)| *p == log)?;
    Some(all.remove(at).1)
}

/// The environment variable that tags every process of one start (see [`new_start_marker`]).
const START_MARKER_VAR: &str = "WSLAUNCHER_START";

/// A name for one start that no other start has, not even one from another WS Launcher window or an earlier
/// run: this launcher's pid, the time in nanoseconds and a counter.
fn new_start_marker() -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// A game this launcher started, remembered so Exit can close it (owner's ruling, 16 Dec 2026).
#[derive(Clone, Debug)]
struct Started {
    /// The value of `WSLAUNCHER_START` in the environment of that start and everything it spawned.
    marker: String,
}

static STARTED: std::sync::Mutex<Vec<Started>> = std::sync::Mutex::new(Vec::new());

fn remember_started(s: Started) {
    STARTED.lock().unwrap_or_else(|p| p.into_inner()).push(s);
}

/// The pids of live processes whose environment has `WSLAUNCHER_START=<marker>`: only the processes of that
/// one start, in whatever session or process group Wine has put them. A game another WS Launcher window
/// started, or another Wine tool using the same prefix, has no such variable and is never matched.
fn game_pids(marker: &str) -> Vec<i32> {
    let want = format!("{START_MARKER_VAR}={marker}").into_bytes();
    let me = std::process::id() as i32;
    let Ok(dir) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Ok(environ) = fs::read(e.path().join("environ")) else {
            continue;
        };
        if environ.split(|b| *b == 0).any(|v| v == want.as_slice()) {
            out.push(pid);
        }
    }
    out
}

/// Exit: close every game this launcher started, by SIGTERM to each process of the start (exact pids, see
/// [`game_pids`]) and, after [`STOP_GRACE`], SIGKILL to any that stayed. Wine's own `wineserver -k` is not used: it ends everything in the prefix, including a game
/// another WS Launcher window started there. Nothing started, nothing done. Never fails; what it could not
/// stop is written to stderr.
pub fn stop_started() {
    let started: Vec<Started> =
        std::mem::take(&mut *STARTED.lock().unwrap_or_else(|p| p.into_inner()));
    stop_list(&started);
}

/// How long Exit waits for the processes of a start to end after the polite request, before it kills the
/// ones that are still there. Found in the first real Proton run: once the Wine server is gone, an idle
/// helper such as `winedevice.exe` never answers SIGTERM, and it stayed behind after the launcher had left.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// [`stop_started`] for a given list (tests use a local one, so parallel tests never close each other's games).
fn stop_list(started: &[Started]) {
    stop_list_within(started, STOP_GRACE);
}

/// [`stop_list`] with the grace period given (tests use a short one). SIGTERM goes to every process of a
/// start; the ones that still carry its marker after `grace` get SIGKILL. The marker is read again just
/// before the kill, so a pid that ended and was reused by an unrelated process is never signalled. When
/// everything ends at once, nothing waits for the whole grace period.
fn stop_list_within(started: &[Started], grace: std::time::Duration) {
    for s in started {
        for pid in game_pids(&s.marker) {
            // SAFETY: plain signal to one exact pid found just above.
            if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
                eprintln!("Could not stop game process {pid}");
            }
        }
        let end = std::time::Instant::now() + grace;
        let mut left = game_pids(&s.marker);
        while !left.is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
            left = game_pids(&s.marker);
        }
        for pid in left {
            // SAFETY: plain signal to one exact pid that still carries this start's marker.
            let failed = unsafe { libc::kill(pid, libc::SIGKILL) } != 0;
            if failed && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                eprintln!("Could not stop game process {pid}");
            }
        }
    }
}

/// A log above this size is moved aside when the next start opens it.
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

/// Keep `log` from growing without limit: above `max` bytes it becomes `<log>.1` (replacing an older one) and
/// the next write starts a fresh file. Best effort: a log that cannot be moved just keeps growing.
fn rotate_log(log: &Path, max: u64) {
    if fs::metadata(log).is_ok_and(|m| m.len() > max) {
        let mut old = log.as_os_str().to_owned();
        old.push(".1");
        let _ = fs::rename(log, PathBuf::from(old));
    }
}

/// Start the game detached; Ok(()) once spawned. Err(text) is shown as a toast, complete as it should read
/// (the missing-helper text, or `Could not launch the client: <message>`).
pub fn play(req: &PlayRequest) -> Result<(), String> {
    let helper = super::runtime::ensure_helper(&req.data_root).map_err(launch_error)?;
    let env = Env::real(helper, &req.data_root);
    // A Proton on a drive mounted noexec can never start: say so instead of "Launching..." and nothing.
    let proton = req.proton_dir.trim();
    if !proton.is_empty() && storage::is_noexec(Path::new(proton)) {
        return Err(format!(
            "Could not launch the client: {proton} is on a drive that does not allow running programs \
             (mounted noexec). Mount the drive with exec, or choose a Proton on another drive."
        ));
    }
    build_play_command(req, &env)
        .and_then(|spec| start(&spec))
        .map_err(|e| format!("Could not launch the client: {e}"))
}

/// The usual "Could not launch the client:" in front of a failure (a game starter that could not be written,
/// ...). The "no embedded helper" text already reads as a whole sentence for the player and stays as it is.
fn launch_error(e: String) -> String {
    if e == super::runtime::NO_HELPER {
        e
    } else {
        format!("Could not launch the client: {e}")
    }
}

/// Local time as `yyyy-MM-ddTHH:mm:ss` (the C# `DateTime.Now:s`).
pub fn local_timestamp() -> String {
    // SAFETY: time() with a null pointer is always valid; localtime_r fills our zeroed struct.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return String::from("0000-00-00T00:00:00");
        }
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn request(tmp: &Path, prefix: &str) -> PlayRequest {
        PlayRequest {
            client: tmp.join("WildStar").join("Client64").join("WildStar64.exe"),
            host: "play.example.test".to_string(),
            language: "de".to_string(),
            data_root: tmp.join("data"),
            proton_dir: tmp
                .join("protons")
                .join("GE-Proton9-9")
                .to_string_lossy()
                .into_owned(),
            proton_prefix: prefix.to_string(),
        }
    }

    fn env(tmp: &Path) -> Env {
        Env {
            home: tmp.join("home"),
            helper: tmp
                .join("data")
                .join("runtime")
                .join("WSLauncher Starter.exe"),
            now: "2026-12-16T18:30:05".to_string(),
            storage: None,
        }
    }

    fn env_of<'a>(spec: &'a PlaySpec, key: &str) -> &'a OsString {
        &spec
            .envs
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("{key} not set"))
            .1
    }

    /// A stand-in "game": `sh` that starts `sleep` and waits, tagged with `marker` and the shared `prefix` the
    /// way Play tags a start. With `own_session` the sleeper is moved into its own session (`setsid`), the way
    /// Wine can move a client out of the starter's process group.
    fn spawn_game(prefix: &Path, marker: &str, own_session: bool) -> std::process::Child {
        let script = if own_session {
            "setsid sleep 60 & wait"
        } else {
            "sleep 60 & wait"
        };
        Command::new("setsid")
            .args(["/bin/sh", "-c", script])
            .env("STEAM_COMPAT_DATA_PATH", prefix)
            .env(START_MARKER_VAR, marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn wait_for_pids(marker: &str, count: usize) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while game_pids(marker).len() < count && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn kill_all(marker: &str) {
        for pid in game_pids(marker) {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    #[test]
    fn stop_closes_only_the_marked_start_even_with_a_shared_prefix_and_a_moved_session() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path().join("prefix");
        let (mine, theirs) = (new_start_marker(), new_start_marker());
        assert_ne!(mine, theirs, "every start has its own marker");
        let mut game = spawn_game(&prefix, &mine, true);
        // another WS Launcher window's game: the SAME prefix, its own marker; it must survive (linux-4)
        let mut other = spawn_game(&prefix, &theirs, false);
        wait_for_pids(&mine, 2); // the shell and the sleeper
        wait_for_pids(&theirs, 2);
        // the sleeper left the starter's process group, as Wine can do (linux-9): still found by its marker
        let sleeper_moved = game_pids(&mine)
            .iter()
            .any(|p| unsafe { libc::getpgid(*p) } != game.id() as i32);
        assert!(
            sleeper_moved,
            "the stand-in must be outside the starter's group"
        );
        assert_eq!(game_pids(&theirs).len(), 2, "sh and sleep");

        stop_list(&[Started {
            marker: mine.clone(),
        }]);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !game_pids(&mine).is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let left = game_pids(&mine);
        let _ = game.wait();
        assert!(left.is_empty(), "the marked start is closed: {left:?}");
        assert!(
            matches!(other.try_wait(), Ok(None)) && game_pids(&theirs).len() == 2,
            "another start in the same prefix is untouched"
        );
        stop_list(&[]); // nothing started, nothing done
        kill_all(&theirs);
        let _ = other.wait();
    }

    /// A start whose processes ignore SIGTERM is still gone after the grace period (the Wine helper
    /// `winedevice.exe` did exactly that in the first real Proton run). `trap '' TERM` makes the shell and
    /// the sleeper it starts ignore the request.
    #[test]
    fn a_process_that_ignores_the_polite_request_is_killed_after_the_grace_period() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path().join("prefix");
        let marker = new_start_marker();
        let mut stubborn = Command::new("setsid")
            .args(["/bin/sh", "-c", "trap '' TERM; sleep 60 & wait"])
            .env("STEAM_COMPAT_DATA_PATH", &prefix)
            .env(START_MARKER_VAR, &marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_for_pids(&marker, 2); // the shell and the sleeper
        assert_eq!(game_pids(&marker).len(), 2, "sh and sleep");
        // the premise: a plain SIGTERM does not end them
        for pid in game_pids(&marker) {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(game_pids(&marker).len(), 2, "the stand-in ignores SIGTERM");

        let grace = std::time::Duration::from_millis(400);
        let began = std::time::Instant::now();
        stop_list_within(
            &[Started {
                marker: marker.clone(),
            }],
            grace,
        );
        let took = began.elapsed();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !game_pids(&marker).is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let left = game_pids(&marker);
        let _ = stubborn.wait();
        assert!(left.is_empty(), "the stubborn start is gone: {left:?}");
        assert!(took >= grace, "it waited the grace period first: {took:?}");
        assert!(
            took < std::time::Duration::from_secs(4),
            "and not much longer: {took:?}"
        );
    }

    /// Processes that end at once are not waited for: Exit does not sit through the whole grace period.
    #[test]
    fn exit_does_not_wait_the_grace_period_when_everything_ends_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path().join("prefix");
        let marker = new_start_marker();
        let mut game = spawn_game(&prefix, &marker, false);
        wait_for_pids(&marker, 2);
        let began = std::time::Instant::now();
        stop_list_within(
            &[Started {
                marker: marker.clone(),
            }],
            std::time::Duration::from_secs(30),
        );
        let took = began.elapsed();
        let _ = game.wait();
        assert!(game_pids(&marker).is_empty(), "the start is closed");
        assert!(
            took < std::time::Duration::from_secs(5),
            "no waiting for the grace period: {took:?}"
        );
    }

    #[test]
    fn every_start_tags_its_processes_with_a_new_marker_that_stop_can_find() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("marker.txt");
        let spec = PlaySpec {
            program: "/bin/sh".to_string(),
            args: vec![
                "-c".into(),
                format!("echo \"$WSLAUNCHER_START\" > '{}'; sleep 60", out.display()).into(),
            ],
            envs: vec![],
            cwd: tmp.path().to_path_buf(),
            log_path: tmp.path().join("data/logs/proton.txt"),
            prefix: tmp.path().join("data/proton"),
            log_header: "=== h\n".to_string(),
            proton_name: "Fake".to_string(),
        };
        let before = STARTED.lock().unwrap().len();
        start(&spec).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let marker = loop {
            let m = fs::read_to_string(&out)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !m.is_empty() {
                break m;
            }
            assert!(std::time::Instant::now() < end, "the stand-in never ran");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(
            STARTED
                .lock()
                .unwrap()
                .iter()
                .skip(before)
                .any(|s| s.marker == marker),
            "the start was remembered under the marker its processes carry"
        );
        assert!(!game_pids(&marker).is_empty());
        stop_list(&[Started {
            marker: marker.clone(),
        }]);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !game_pids(&marker).is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(game_pids(&marker).is_empty());
    }

    #[test]
    fn default_prefix_command_spec() {
        let tmp = Path::new("/t");
        let req = request(tmp, "");
        let spec = build_play_command(&req, &env(tmp)).unwrap();
        assert_eq!(spec.program, "setsid");
        assert_eq!(spec.cwd, Path::new("/t/WildStar/Client64"));
        let a: Vec<String> = spec
            .args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(a.len(), 8 + 12);
        assert_eq!(
            &a[..3],
            [
                "/bin/sh",
                "-c",
                "exec \"$0\" \"$@\" >>\"$WSLAUNCHER_LOG\" 2>&1 </dev/null"
            ]
        );
        assert_eq!(a[3], "/t/protons/GE-Proton9-9/proton");
        assert_eq!(a[4], "run");
        assert_eq!(a[5], "/t/data/runtime/WSLauncher Starter.exe");
        assert_eq!(a[6], "--launch");
        assert_eq!(a[7], "Z:\\t\\WildStar\\Client64\\WildStar64.exe");
        // the 12 game tokens start with /auth (the client needs that, SPEC-B 3.2)
        assert_eq!(a[8], "/auth");
        assert_eq!(
            &a[8..],
            [
                "/auth",
                "play.example.test",
                "/authNc",
                "play.example.test",
                "/lang",
                "de",
                "/patcher",
                "play.example.test",
                "/SettingsKey",
                "WildStar",
                "/realmDataCenterId",
                "9"
            ]
        );
        // environment: exactly three additions
        assert_eq!(spec.envs.len(), 3);
        assert_eq!(env_of(&spec, "WSLAUNCHER_LOG"), "/t/data/logs/proton.txt");
        assert_eq!(env_of(&spec, "STEAM_COMPAT_DATA_PATH"), "/t/data/proton");
        // no Steam folder under the (fake) home: the prefix stands in
        assert_eq!(
            env_of(&spec, "STEAM_COMPAT_CLIENT_INSTALL_PATH"),
            "/t/data/proton"
        );
        assert_eq!(spec.prefix, Path::new("/t/data/proton"));
        assert_eq!(spec.log_path, Path::new("/t/data/logs/proton.txt"));
        assert_eq!(spec.proton_name, "GE-Proton9-9");
        assert_eq!(
            spec.log_header,
            "=== 2026-12-16T18:30:05 GE-Proton9-9 run WSLauncher Starter.exe --launch \
             Z:\\t\\WildStar\\Client64\\WildStar64.exe /auth play.example.test /authNc play.example.test /lang de \
             /patcher play.example.test /SettingsKey WildStar /realmDataCenterId 9\n"
        );
    }

    #[test]
    fn custom_prefix_and_existing_steam_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("home/.local/share/Steam");
        fs::create_dir_all(&steam).unwrap();
        let custom = tmp.path().join("my prefix");
        let req = request(tmp.path(), &custom.to_string_lossy());
        let spec = build_play_command(&req, &env(tmp.path())).unwrap();
        assert_eq!(env_of(&spec, "STEAM_COMPAT_DATA_PATH"), custom.as_os_str());
        assert_eq!(
            env_of(&spec, "STEAM_COMPAT_CLIENT_INSTALL_PATH"),
            steam.as_os_str()
        );
        assert_eq!(spec.prefix, custom);
        // whitespace-only prefix means the default
        let req = request(tmp.path(), "   ");
        let spec = build_play_command(&req, &env(tmp.path())).unwrap();
        assert_eq!(spec.prefix, tmp.path().join("data/proton"));
        // the log path and WSLAUNCHER_LOG do not depend on the prefix
        assert_eq!(
            env_of(&spec, "WSLAUNCHER_LOG"),
            tmp.path().join("data/logs/proton.txt").as_os_str()
        );
    }

    #[test]
    fn language_and_host_change_only_their_tokens_and_errors_are_clear() {
        let tmp = Path::new("/t");
        let mut req = request(tmp, "");
        req.host = "h:6600".into();
        req.language = "fr".into();
        let spec = build_play_command(&req, &env(tmp)).unwrap();
        let a: Vec<String> = spec
            .args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(a[9], "h:6600");
        assert_eq!(a[13], "fr");
        req.proton_dir = " ".into();
        assert_eq!(
            build_play_command(&req, &env(tmp)).unwrap_err(),
            "No Proton was chosen."
        );
        let mut req = request(tmp, "");
        req.client = PathBuf::from("WildStar64.exe");
        assert!(build_play_command(&req, &env(tmp)).is_err());
    }

    #[test]
    fn windows_path_maps_the_linux_root_to_z() {
        assert_eq!(
            windows_path(Path::new("/a/b c/WildStar64.exe")),
            "Z:\\a\\b c\\WildStar64.exe"
        );
    }

    #[test]
    fn local_timestamp_has_the_iso_shape() {
        let s = local_timestamp();
        assert_eq!(s.len(), 19, "{s}");
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], "T");
        assert_eq!(&s[13..14], ":");
    }

    /// The real wrapper with a FAKE `proton` script in a temp folder (never a real Proton, never the owner's
    /// prefix): proves the sh wrapper's quoting, the environment, the log redirect and the working folder.
    #[test]
    fn the_wrapper_runs_a_fake_proton_with_the_right_argv_env_and_log() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let fake = root.join("protons").join("Fake Proton");
        fs::create_dir_all(&fake).unwrap();
        let record = root.join("record.txt");
        fs::write(
            fake.join("proton"),
            format!(
                "#!/bin/sh\n{{ echo \"cwd=$(pwd)\"; echo \"data=$STEAM_COMPAT_DATA_PATH\"; echo \"steam=$STEAM_COMPAT_CLIENT_INSTALL_PATH\"; \
                 for a in \"$@\"; do echo \"arg=$a\"; done; }} > '{}'\necho from-proton-stdout\necho from-proton-stderr >&2\n",
                record.display()
            ),
        )
        .unwrap();
        fs::set_permissions(fake.join("proton"), fs::Permissions::from_mode(0o755)).unwrap();
        let client = root.join("WildStar").join("Client64");
        fs::create_dir_all(&client).unwrap();

        let mut req = request(root, "");
        req.proton_dir = fake.to_string_lossy().into_owned();
        let spec = build_play_command(&req, &env(root)).unwrap();
        start(&spec).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let log_text = loop {
            let text = fs::read_to_string(&spec.log_path).unwrap_or_default();
            if (text.contains("from-proton-stderr") && record.exists())
                || std::time::Instant::now() > deadline
            {
                break text;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert!(
            log_text.starts_with(
                "=== 2026-12-16T18:30:05 Fake Proton run WSLauncher Starter.exe --launch "
            ),
            "{log_text}"
        );
        assert!(
            log_text.contains("from-proton-stdout\n") && log_text.contains("from-proton-stderr\n"),
            "{log_text}"
        );
        let rec = fs::read_to_string(&record).unwrap();
        let lines: Vec<&str> = rec.lines().collect();
        assert_eq!(lines[0], format!("cwd={}", client.display()));
        assert_eq!(
            lines[1],
            format!("data={}", root.join("data/proton").display())
        );
        assert_eq!(
            lines[2],
            format!("steam={}", root.join("data/proton").display())
        );
        assert_eq!(lines[3], "arg=run");
        assert!(lines[4].ends_with("WSLauncher Starter.exe"), "{}", lines[4]);
        assert_eq!(lines[5], "arg=--launch");
        assert_eq!(lines[7], "arg=/auth");
        assert!(
            root.join("data/proton").is_dir(),
            "the prefix folder is created"
        );
    }

    #[test]
    fn play_without_an_embedded_helper_says_so() {
        // Only meaningful for dev builds (no WSLAUNCHER_HELPER_EXE) and without the dev override.
        if super::super::runtime::has_embedded_helper()
            || std::env::var_os("WSLAUNCHER_HELPER_PATH").is_some()
        {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let req = request(tmp.path(), "");
        let err = play(&req).unwrap_err();
        assert!(err.contains("no embedded Windows helper"), "{err}");
        assert!(
            !tmp.path().join("data").exists(),
            "nothing may be created when the helper is missing"
        );
    }

    #[test]
    fn a_data_folder_that_refuses_symlinks_puts_the_default_prefix_in_the_fallback_folder() {
        // audit #9 (fs-kinds-1): the prefix moves, the log and the helper stay where they are
        let tmp = Path::new("/t");
        let mut e = env(tmp);
        e.storage = Some(Storage {
            root: PathBuf::from("/u/share/WSLauncher"),
            notice: Some("refused".to_string()),
        });
        let spec = build_play_command(&request(tmp, ""), &e).unwrap();
        assert_eq!(spec.prefix, Path::new("/u/share/WSLauncher/proton"));
        assert_eq!(
            env_of(&spec, "STEAM_COMPAT_DATA_PATH"),
            "/u/share/WSLauncher/proton"
        );
        assert_eq!(spec.log_path, Path::new("/t/data/logs/proton.txt"));
        // a prefix the player chose is theirs: never moved
        let spec = build_play_command(&request(tmp, "/mine/pfx"), &e).unwrap();
        assert_eq!(spec.prefix, Path::new("/mine/pfx"));
    }

    #[test]
    fn a_proton_that_ends_within_seconds_leaves_a_note_with_the_last_log_line() {
        // a stand-in "Proton" that fails at once, the way a prefix that cannot be built does
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("data/logs/proton.txt");
        let spec = PlaySpec {
            program: "/bin/sh".to_string(),
            args: vec![
                "-c".into(),
                "echo 'OSError: symlink refused' >> \"$WSLAUNCHER_LOG\"; echo >> \"$WSLAUNCHER_LOG\"; exit 3"
                    .into(),
            ],
            envs: vec![("WSLAUNCHER_LOG".to_string(), log.clone().into_os_string())],
            cwd: tmp.path().to_path_buf(),
            log_path: log,
            prefix: tmp.path().join("data/proton"),
            log_header: "=== header\n".to_string(),
            proton_name: "Fake".to_string(),
        };
        start(&spec).unwrap();
        let data = tmp.path().join("data");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let note = loop {
            if let Some(n) = take_early_exit(&data) {
                break n;
            }
            assert!(std::time::Instant::now() < end, "no note arrived");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(
            note.starts_with("Proton stopped with code 3 after"),
            "{note}"
        );
        assert!(
            note.ends_with("The last line of logs/proton.txt: OSError: symlink refused"),
            "{note}"
        );
        assert_eq!(take_early_exit(&data), None, "told once");
    }

    #[test]
    fn the_last_log_line_skips_blank_lines_and_is_cut_to_a_sane_length() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("l.txt");
        fs::write(&log, format!("first\n{}\n\n  \n", "x".repeat(500))).unwrap();
        assert_eq!(last_log_line(&log).unwrap(), "x".repeat(200));
        assert_eq!(last_log_line(&tmp.path().join("none")), None);
        fs::write(&log, "").unwrap();
        assert_eq!(last_log_line(&log), None);
    }

    #[test]
    fn a_log_above_the_limit_is_moved_aside_and_a_small_one_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("proton.txt");
        let old = tmp.path().join("proton.txt.1");
        fs::write(&log, vec![b'x'; 100]).unwrap();
        rotate_log(&log, 100);
        assert!(log.exists() && !old.exists(), "at the limit: kept");
        fs::write(&log, vec![b'y'; 101]).unwrap();
        fs::write(&old, b"older").unwrap();
        rotate_log(&log, 100);
        assert!(!log.exists(), "the next start opens a fresh file");
        assert_eq!(
            fs::read(&old).unwrap(),
            vec![b'y'; 101],
            "the old .1 is replaced"
        );
        rotate_log(&tmp.path().join("missing.txt"), 100); // nothing there: fine
    }

    #[test]
    fn start_rotates_both_logs_but_not_small_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let runtime = data.join("runtime");
        fs::create_dir_all(data.join("logs")).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        let log = data.join("logs/proton.txt");
        let launch = runtime.join("launch.log");
        let big = vec![b'a'; MAX_LOG_BYTES as usize + 1];
        fs::write(&log, &big).unwrap();
        fs::write(&launch, &big).unwrap();
        let spec = PlaySpec {
            program: "/bin/sh".to_string(),
            args: vec![
                "-c".into(),
                "exit 0".into(),
                "x".into(),
                "x".into(),
                "x".into(),
                runtime.join("WSLauncher Starter.exe").into(),
            ],
            envs: vec![],
            cwd: tmp.path().to_path_buf(),
            log_path: log.clone(),
            prefix: data.join("proton"),
            log_header: "=== new\n".to_string(),
            proton_name: "Fake".to_string(),
        };
        start(&spec).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "=== new\n");
        assert_eq!(
            fs::read(data.join("logs/proton.txt.1")).unwrap().len(),
            big.len()
        );
        assert!(!launch.exists() && runtime.join("launch.log.1").exists());
        // a second start with a small log keeps appending
        start(&spec).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "=== new\n=== new\n");
    }

    #[test]
    fn the_log_header_shows_the_home_folder_as_a_tilde() {
        let tmp = Path::new("/homes/someone");
        let mut req = request(tmp, "");
        req.client = PathBuf::from("/homes/someone/Games/WildStar/Client64/WildStar64.exe");
        let mut e = env(tmp);
        e.home = PathBuf::from("/homes/someone");
        let spec = build_play_command(&req, &e).unwrap();
        assert!(
            spec.log_header
                .contains("--launch ~\\Games\\WildStar\\Client64\\WildStar64.exe /auth"),
            "{}",
            spec.log_header
        );
        assert!(!spec.log_header.contains("someone"), "{}", spec.log_header);
        // the command itself still gets the full path
        assert_eq!(
            spec.args[7],
            "Z:\\homes\\someone\\Games\\WildStar\\Client64\\WildStar64.exe"
        );
        // whole folder names only, and a client outside the home stays as it is
        assert_eq!(
            home_as_tilde("Z:\\homes\\someone2\\x.exe", Path::new("/homes/someone")),
            "Z:\\homes\\someone2\\x.exe"
        );
        assert_eq!(
            home_as_tilde("Z:\\run\\media\\x.exe", Path::new("/homes/someone/")),
            "Z:\\run\\media\\x.exe"
        );
        assert_eq!(home_as_tilde("Z:\\a.exe", Path::new("/")), "Z:\\a.exe");
        assert_eq!(home_as_tilde("Z:\\a.exe", Path::new("")), "Z:\\a.exe");
    }

    #[test]
    fn a_failed_game_starter_write_gets_the_usual_launch_prefix() {
        // the data folder is a plain file, so `runtime/` cannot be made
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::write(&data, b"not a folder").unwrap();
        let raw = super::super::runtime::ensure_helper_with(&data, b"MZ").unwrap_err();
        assert!(!raw.starts_with("Could not launch"), "{raw}");
        let shown = launch_error(raw.clone());
        assert_eq!(shown, format!("Could not launch the client: {raw}"));
        // the missing-helper text is already a whole sentence and is not prefixed
        assert_eq!(
            launch_error(super::super::runtime::NO_HELPER.to_string()),
            super::super::runtime::NO_HELPER
        );
    }
}
