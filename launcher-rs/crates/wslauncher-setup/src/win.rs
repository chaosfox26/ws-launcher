//! The Win32 side of the installer: dialogs, files, shortcuts (IShellLinkW) and the uninstall entry.
use crate::plan::{self, Mode, RegValue};
use std::ffi::{c_void, OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::core::{GUID, HRESULT, PWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW, CREATE_NO_WINDOW};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, SHChangeNotify, SHGetKnownFolderPath, SHCNE_ASSOCCHANGED,
    SHCNF_IDLIST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO,
};

/// The launcher, embedded by build.rs (empty when the setup was built without one).
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.exe"));
/// The licence text and the third-party notices, copied from the workspace root by build.rs.
static LICENSE_TEXT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/license.txt"));
static NOTICES_TEXT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notices.txt"));

const TITLE: &str = "WS Launcher setup";

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Shows a message box, except in silent mode (`plan::show_box`): then it shows nothing and returns 0.
fn message(text: &str, style: u32, silent: bool) -> i32 {
    if !plan::show_box(silent) {
        return 0;
    }
    // The uninstall question comes from a background copy of this program, so ask Windows to bring the box
    // to the front (MB_SETFOREGROUND) and keep it above the Settings window (MB_TOPMOST).
    let style = style | MB_SETFOREGROUND | MB_TOPMOST;
    // SAFETY: both strings are NUL-terminated and live for the call; no owner window.
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide(TITLE).as_ptr(), style) }
}
/// Only called when not silent (silent runs use the defaults in `plan`); would answer "no" if it were.
fn ask(text: &str, silent: bool) -> bool {
    message(text, MB_YESNO | MB_ICONQUESTION, silent) == IDYES
}
fn info(text: &str, silent: bool) {
    message(text, MB_OK | MB_ICONINFORMATION, silent);
}
/// Exit code 1. A box is shown unless silent: then the non-zero exit code is the only report, so an
/// unattended run still cannot look like a success and can never wait on a dialog.
fn fail(text: &str, silent: bool) -> i32 {
    message(text, MB_OK | MB_ICONERROR, silent);
    1
}

/// A command line the setup cannot read: shows the reason (unless silent) and returns exit code 2.
pub fn refuse_arguments(text: &str, silent: bool) -> i32 {
    message(text, MB_OK | MB_ICONERROR, silent);
    2
}

pub fn run(mode: Mode) -> i32 {
    match mode {
        Mode::Install { silent } => install(silent),
        Mode::Uninstall { silent } => uninstall_start(silent),
        Mode::UninstallRun { dir, silent } => uninstall_run(&dir, silent),
        Mode::Usage { silent } => {
            message(plan::USAGE, MB_OK | MB_ICONINFORMATION, silent);
            2
        }
    }
}

// ---- install ---------------------------------------------------------------------------------------------

fn install(silent: bool) -> i32 {
    if PAYLOAD.len() < 1024 {
        return fail(
            "This setup was built without the launcher inside it, so it cannot install anything.",
            silent,
        );
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) else {
        return fail(
            "Windows did not say where your local app folder is (LOCALAPPDATA is not set).",
            silent,
        );
    };
    let dir = plan::install_dir(&local.to_string_lossy());
    let update = Path::new(&plan::join(&dir, plan::LAUNCHER_EXE)).exists();
    if !silent {
        let what = if update { "Update" } else { "Install" };
        if !ask(
            &format!(
                "{what} {} {} for your Windows account?\n\nFolder: {dir}\n\nNo admin rights are needed. A Start menu \
                 shortcut is added, and the launcher keeps its settings and downloads in that folder.\n\n{}",
                plan::APP_NAME,
                plan::VERSION,
                plan::LICENCE_NOTE
            ),
            silent,
        ) {
            return 0;
        }
    }
    let desktop = plan::wants_desktop_shortcut(silent, || {
        ask("Add a shortcut on your desktop too?", silent)
    });

    if let Err(e) = fs::create_dir_all(&dir) {
        return fail(&format!("Could not create {dir}:\n{e}"), silent);
    }
    let exe = PathBuf::from(plan::join(&dir, plan::LAUNCHER_EXE));
    if let Err(e) = write_replacing(&exe, PAYLOAD) {
        return fail(
            &format!(
                "Could not write {}:\n{e}\n\nIf WS Launcher is open, close it and run the setup again.",
                exe.display()
            ),
            silent,
        );
    }
    let mut problems = Vec::new();
    // The licence and the notices belong beside the launcher; a failure here is reported, not fatal.
    for (name, text) in [
        (plan::LICENSE_FILE, LICENSE_TEXT),
        (plan::NOTICES_FILE, NOTICES_TEXT),
    ] {
        if let Err(e) = write_replacing(Path::new(&plan::join(&dir, name)), text) {
            problems.push(format!("{name}: {e}"));
        }
    }
    let uninstaller = PathBuf::from(plan::join(&dir, plan::UNINSTALL_EXE));
    let me = std::env::current_exe().ok();
    if me
        .as_deref()
        .map(|m| !same_file(m, &uninstaller))
        .unwrap_or(false)
    {
        if let Err(e) = fs::copy(me.as_ref().unwrap(), &uninstaller) {
            return fail(
                &format!("Could not write {}:\n{e}", uninstaller.display()),
                silent,
            );
        }
    }

    let _com = Com::init();
    match known_folder(&FOLDERID_Programs) {
        Some(p) => {
            if let Err(e) = make_shortcut(&p.join(plan::SHORTCUT), &exe, &dir) {
                problems.push(format!("Start menu shortcut: {e}"));
            }
        }
        None => problems.push("Start menu folder not found".into()),
    }
    let desktop_link = known_folder(&FOLDERID_Desktop).map(|p| p.join(plan::SHORTCUT));
    if let Some(link) = &desktop_link {
        if desktop {
            if let Err(e) = make_shortcut(link, &exe, &dir) {
                problems.push(format!("desktop shortcut: {e}"));
            }
        } else if update && shortcut_points_at(link, &exe) {
            // An update where the player no longer wants it. Only our own shortcut: a "WS Launcher" shortcut
            // that points at a portable copy elsewhere is not ours to delete.
            let _ = fs::remove_file(link);
        }
    }
    // launcher + uninstaller + licence texts
    let size = PAYLOAD.len() as u64 * 2 + (LICENSE_TEXT.len() + NOTICES_TEXT.len()) as u64;
    if let Err(e) = write_uninstall_entry(&dir, size) {
        problems.push(format!("Installed apps entry: {e}"));
    }
    // SAFETY: plain notification, no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };

    if !problems.is_empty() {
        return fail(
            &format!(
                "The launcher was installed in {dir}, but some parts failed:\n\n{}",
                problems.join("\n")
            ),
            silent,
        );
    }
    if !silent
        && ask(
            &format!(
                "{} {} is installed.\n\nStart it now?",
                plan::APP_NAME,
                plan::VERSION
            ),
            silent,
        )
    {
        let _ = Command::new(&exe).current_dir(&dir).spawn();
    }
    0
}

/// The temporary name `write_replacing` uses for `path`: `<path>.new`.
fn new_name(path: &Path) -> PathBuf {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".new");
    PathBuf::from(tmp)
}

/// Write to `<path>.new`, then rename it over `path` in one step (fails cleanly, leaving the old file in
/// place, if the old file is open). The old file is never deleted first, so a failed rename (for example
/// while a virus scanner holds the new file) cannot leave the player without a launcher.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = new_name(path);
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn write_uninstall_entry(dir: &str, size: u64) -> Result<(), String> {
    let mut key: HKEY = null_mut();
    // SAFETY: the subkey is NUL-terminated; `key` receives the handle, closed below.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(plan::UNINSTALL_KEY).as_ptr(),
            0,
            null(),
            0,
            KEY_WRITE,
            null(),
            &mut key,
            null_mut(),
        )
    };
    if rc != 0 {
        return Err(format!("registry error {rc}"));
    }
    let mut result = Ok(());
    for v in plan::uninstall_values(dir, size) {
        let rc = match v {
            RegValue::Str(name, value) => {
                let data = wide(&value);
                // SAFETY: `data` is a NUL-terminated UTF-16 buffer of the stated byte length.
                unsafe {
                    RegSetValueExW(
                        key,
                        wide(name).as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr() as *const u8,
                        (data.len() * 2) as u32,
                    )
                }
            }
            RegValue::Dword(name, value) => {
                let bytes = value.to_le_bytes();
                // SAFETY: four bytes, as REG_DWORD needs.
                unsafe { RegSetValueExW(key, wide(name).as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4) }
            }
        };
        if rc != 0 {
            result = Err(format!("registry error {rc}"));
        }
    }
    // SAFETY: closing the key opened above.
    unsafe { RegCloseKey(key) };
    result
}

// ---- uninstall -------------------------------------------------------------------------------------------

/// Run from the install folder: copy myself to %TEMP% and let that copy do the work, so the folder
/// (including this uninstall.exe) can be deleted.
fn uninstall_start(silent: bool) -> i32 {
    let Ok(me) = std::env::current_exe() else {
        return fail("Could not find the uninstaller's own path.", silent);
    };
    let Some(dir) = me.parent().map(|d| d.to_string_lossy().into_owned()) else {
        return fail("Could not find the install folder.", silent);
    };
    // Refuse a folder that is not ours here, before any copy exists, so the exit code (1) says so even
    // in silent mode: the temp copy's own exit code cannot reach whoever started this process.
    if !is_our_folder(&dir) {
        return refuse(&dir, silent);
    }
    // A second click on Uninstall while the first copy is still running would start a second copy.
    if SingleInstance::is_running() {
        return fail(already_running(), silent);
    }
    let temp =
        std::env::temp_dir().join(format!("WSLauncher-uninstall-{}.exe", std::process::id()));
    if let Err(e) = fs::copy(&me, &temp) {
        return fail(
            &format!(
                "Could not prepare the uninstaller in {}:\n{e}",
                temp.display()
            ),
            silent,
        );
    }
    let mut cmd = Command::new(&temp);
    cmd.arg("--uninstall-run").arg(&dir);
    if silent {
        cmd.arg("/S");
    }
    match cmd.spawn() {
        Ok(_) => 0,
        Err(e) => {
            // Nothing will ever run the copy, so nothing else would delete it.
            let _ = fs::remove_file(&temp);
            fail(&format!("Could not start the uninstaller:\n{e}"), silent)
        }
    }
}

/// The temp copy's work. Whatever way it ends, any message box has closed by then and only then does
/// the copy schedule its own deletion (a copy that is still showing a box cannot be deleted).
fn uninstall_run(dir: &str, silent: bool) -> i32 {
    // The guard lives only inside the match arm, so it is held while any question or result box is
    // open and let go just before the self-delete is scheduled (which needs no guard).
    let code = match SingleInstance::acquire() {
        Some(_guard) => uninstall_run_inner(dir, silent),
        None => fail(already_running(), silent),
    };
    schedule_self_delete();
    code
}

fn already_running() -> &'static str {
    "WS Launcher is already being uninstalled. Wait for that uninstaller to finish."
}

/// A named mutex that lets one temp uninstaller work at a time (per Windows session).
struct SingleInstance(HANDLE);
impl SingleInstance {
    const NAME: &'static str = "Local\\WSLauncherUninstall";
    /// `SYNCHRONIZE`: the least access that opens a mutex.
    const SYNCHRONIZE: u32 = 0x0010_0000;

    /// The guard, or `None` when another uninstaller already holds it. If Windows cannot create the mutex
    /// at all the uninstall goes ahead unguarded: a guard must never be the reason nothing can be removed.
    fn acquire() -> Option<SingleInstance> {
        // SAFETY: the name is NUL-terminated; the handle (if any) is closed in `drop`.
        let h = unsafe { CreateMutexW(null(), 0, wide(Self::NAME).as_ptr()) };
        if h.is_null() {
            return Some(SingleInstance(null_mut()));
        }
        // SAFETY: reads this thread's last error, set by the call just above.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: `h` is the handle opened above.
            unsafe { CloseHandle(h) };
            return None;
        }
        Some(SingleInstance(h))
    }

    /// Whether an uninstaller holds the mutex now.
    fn is_running() -> bool {
        // SAFETY: the name is NUL-terminated; an opened handle is closed at once.
        let h = unsafe { OpenMutexW(Self::SYNCHRONIZE, 0, wide(Self::NAME).as_ptr()) };
        if h.is_null() {
            return false;
        }
        // SAFETY: `h` is the handle opened above.
        unsafe { CloseHandle(h) };
        true
    }
}
impl Drop for SingleInstance {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the mutex handle from `acquire`, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Whether `dir` is plainly a WS Launcher install folder (`plan::safe_to_remove` on the real disk).
fn is_our_folder(dir: &str) -> bool {
    plan::safe_to_remove(dir, |name| Path::new(&plan::join(dir, name)).exists())
}

fn refuse(dir: &str, silent: bool) -> i32 {
    fail(
        &format!("{dir} does not look like a WS Launcher install, so nothing was removed."),
        silent,
    )
}

fn uninstall_run_inner(dir: &str, silent: bool) -> i32 {
    if !is_our_folder(dir) {
        return refuse(dir, silent);
    }
    let data = PathBuf::from(plan::join(dir, plan::DATA_DIR));
    if !silent
        && !ask(
            &format!(
                "Remove {} from this computer?\n\nFolder: {dir}",
                plan::APP_NAME
            ),
            silent,
        )
    {
        return 0;
    }
    let remove_data = plan::wants_data_removed(silent, data.exists(), || {
        ask(
            "Also delete the launcher's settings, logs and downloaded files (its \"data\" folder)?\n\n\
             Your installed WildStar game is not touched, unless you installed it inside that data folder.",
            silent,
        )
    });

    // Which shortcuts are ours is decided now, while the launcher file still exists: the check can then
    // ask the disk (8.3 names, other spellings of the same path) and not only compare text.
    let _com = Com::init();
    let exe = PathBuf::from(plan::join(dir, plan::LAUNCHER_EXE));
    let our_links = our_shortcuts(&exe);

    // The launcher goes first: if it is open, this fails ("Access is denied") and returns while
    // uninstall.exe is still in place, so the player can close the launcher and uninstall again.
    if exe.exists() {
        if let Err(e) = fs::remove_file(&exe) {
            return fail(
                &format!(
                    "Could not remove {}:\n{e}\n\nIf WS Launcher is open, close it and uninstall again.",
                    exe.display()
                ),
                silent,
            );
        }
    }
    // The uninstall.exe that started us may still be closing: give it a few seconds.
    let uninstaller = PathBuf::from(plan::join(dir, plan::UNINSTALL_EXE));
    let end = Instant::now() + Duration::from_secs(10);
    while uninstaller.exists() && fs::remove_file(&uninstaller).is_err() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut problems = Vec::new();
    if remove_data {
        if let Err(e) = fs::remove_dir_all(&data) {
            problems.push(format!("{}: {e}", data.display()));
        }
    }
    // The licence texts, and any half-written `.new` file an interrupted update left behind.
    for name in [plan::LICENSE_FILE, plan::NOTICES_FILE, plan::LAUNCHER_EXE] {
        let path = PathBuf::from(plan::join(dir, name));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(new_name(&path));
    }
    let _ = fs::remove_dir(dir); // only when empty: a kept data folder stays

    for link in &our_links {
        if let Err(e) = fs::remove_file(link) {
            problems.push(format!("{}: {e}", link.display()));
        }
    }
    // SAFETY: the subkey is NUL-terminated.
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(plan::UNINSTALL_KEY).as_ptr()) };
    // SAFETY: plain notification, no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };

    if !problems.is_empty() {
        return fail(
            &format!(
                "{} was removed, but these could not be deleted:\n\n{}",
                plan::APP_NAME,
                problems.join("\n")
            ),
            silent,
        );
    }
    let kept = if data.exists() {
        format!(
            "\n\nIts settings and downloads were kept in {}.",
            data.display()
        )
    } else {
        String::new()
    };
    info(&format!("{} was removed.{kept}", plan::APP_NAME), silent);
    0
}

/// The temp copy of the uninstaller deletes itself a moment after it exits.
fn schedule_self_delete() {
    use std::os::windows::process::CommandExt;
    if let Ok(me) = std::env::current_exe() {
        let name = me
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.starts_with("WSLauncher-uninstall-") {
            return; // only ever the temp copy
        }
        // The system programs by full path, started in the system folder: a bare name would also be looked
        // up in this process's folder (%TEMP%) first, where a planted cmd.exe or ping.bat could sit.
        let Some(sys) = system_dir() else {
            return; // better a leftover temp file than running something that was not looked up safely
        };
        let cmd = sys.join("cmd.exe");
        let ping = sys.join("PING.EXE");
        // The extra outer quotes are the ones cmd /C strips, so the quoted paths inside stay intact.
        let _ = Command::new(cmd)
            .raw_arg(format!(
                "/C \"\"{}\" 127.0.0.1 -n 3 >NUL & del /F /Q \"{}\"\"",
                ping.display(),
                me.display()
            ))
            .current_dir(&sys)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// The Windows system folder (`C:\Windows\System32`), from the API and not from the environment.
fn system_dir() -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    // SAFETY: the buffer is writable for the length given.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..n])))
}

// ---- shell helpers ---------------------------------------------------------------------------------------

struct Com;
impl Com {
    fn init() -> Com {
        // SAFETY: called once per thread; S_FALSE (already initialised) is fine too.
        unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Com
    }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut p: PWSTR = null_mut();
    // SAFETY: `p` receives a CoTaskMem string that is freed below.
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut p) };
    if hr < 0 || p.is_null() {
        return None;
    }
    // SAFETY: `p` is a NUL-terminated UTF-16 string from the shell.
    let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    let s = OsString::from_wide(unsafe { std::slice::from_raw_parts(p, len) });
    unsafe { CoTaskMemFree(p as *const c_void) };
    Some(PathBuf::from(s))
}

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

type QueryInterface =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type Release = unsafe extern "system" fn(*mut c_void) -> u32;
type SetStr = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
type SetIcon = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;
type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;

/// Method `index` of a COM object's vtable.
unsafe fn method<T: Copy>(obj: *mut c_void, index: usize) -> T {
    let vtbl = *(obj as *const *const usize);
    std::mem::transmute_copy(&*vtbl.add(index))
}

type GetPath = unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> HRESULT;
type Load = unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT;

/// The target stored in the `.lnk` file `link`, or `None` if there is no such shortcut or it cannot be read.
fn shortcut_target(link: &Path) -> Option<String> {
    if !link.exists() {
        return None;
    }
    let mut sl: *mut c_void = null_mut();
    // SAFETY: standard COM creation; every pointer below is checked and released.
    unsafe {
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut sl,
        );
        if hr < 0 || sl.is_null() {
            return None;
        }
        let release_sl = method::<Release>(sl, 2);
        let found = (|| {
            let mut pf: *mut c_void = null_mut();
            if method::<QueryInterface>(sl, 0)(sl, &IID_IPERSIST_FILE, &mut pf) < 0 {
                return None;
            }
            // IPersistFile: 5 Load (mode 0 = STGM_READ, so the file is only read)
            let loaded = method::<Load>(pf, 5)(pf, wide(link).as_ptr(), 0);
            method::<Release>(pf, 2)(pf);
            if loaded < 0 {
                return None;
            }
            // IShellLinkW: 3 GetPath. S_OK (0) only: S_FALSE means the link has no file path.
            let mut buf = vec![0u16; 4096];
            let hr =
                method::<GetPath>(sl, 3)(sl, buf.as_mut_ptr(), buf.len() as i32, null_mut(), 0);
            if hr != 0 {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        })();
        release_sl(sl);
        found
    }
}

/// Whether `link` is a shortcut to `exe` (the installed launcher): the only kind of shortcut we delete.
/// COM must be initialised on this thread.
fn shortcut_points_at(link: &Path, exe: &Path) -> bool {
    let Some(target) = shortcut_target(link) else {
        return false;
    };
    plan::same_path(&target, &exe.to_string_lossy()) || same_file(Path::new(&target), exe)
}

/// The Start menu and desktop shortcuts that point at `exe` (the installed launcher). One that points at
/// some other copy of the launcher is not ours and is left alone. COM must be initialised on this thread.
fn our_shortcuts(exe: &Path) -> Vec<PathBuf> {
    [&FOLDERID_Programs, &FOLDERID_Desktop]
        .into_iter()
        .filter_map(known_folder)
        .map(|p| p.join(plan::SHORTCUT))
        .filter(|link| shortcut_points_at(link, exe))
        .collect()
}

/// A `.lnk` to `target`, started in `workdir`, with the target's own icon. Overwrites an existing one.
fn make_shortcut(link: &Path, target: &Path, workdir: &str) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let check = |hr: HRESULT, what: &str| {
        if hr < 0 {
            Err(format!("{what} failed (0x{hr:08X})"))
        } else {
            Ok(())
        }
    };
    let mut sl: *mut c_void = null_mut();
    // SAFETY: standard COM creation; every pointer below is checked and released.
    unsafe {
        check(
            CoCreateInstance(
                &CLSID_SHELL_LINK,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ISHELL_LINK_W,
                &mut sl,
            ),
            "creating the shortcut",
        )?;
        let release_sl = method::<Release>(sl, 2);
        // IShellLinkW: 7 SetDescription, 9 SetWorkingDirectory, 17 SetIconLocation, 20 SetPath
        let r = (|| {
            let t = wide(target);
            check(method::<SetStr>(sl, 20)(sl, t.as_ptr()), "SetPath")?;
            check(
                method::<SetStr>(sl, 9)(sl, wide(workdir).as_ptr()),
                "SetWorkingDirectory",
            )?;
            check(
                method::<SetStr>(sl, 7)(sl, wide("Install and play WildStar").as_ptr()),
                "SetDescription",
            )?;
            check(
                method::<SetIcon>(sl, 17)(sl, t.as_ptr(), 0),
                "SetIconLocation",
            )?;
            let mut pf: *mut c_void = null_mut();
            check(
                method::<QueryInterface>(sl, 0)(sl, &IID_IPERSIST_FILE, &mut pf),
                "IPersistFile",
            )?;
            // IPersistFile: 6 Save
            let saved = method::<Save>(pf, 6)(pf, wide(link).as_ptr(), 1);
            method::<Release>(pf, 2)(pf);
            check(saved, "saving the shortcut")
        })();
        release_sl(sl);
        r
    }
}
