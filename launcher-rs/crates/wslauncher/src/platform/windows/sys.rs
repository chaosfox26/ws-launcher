//! The small Win32 layer shared by direct Play and the `--launch` helper. Owner: worker "win+cli".
use crate::cmdline::command_line_wide;
use std::ffi::{CStr, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, MessageBoxW, MB_ICONERROR, MB_OK,
};

const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;

/// A Win32 handle that is closed when dropped.
pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

// SAFETY: a Win32 process handle is a kernel object reference, valid from any thread of the process; the
// value owns it exclusively and closes it once, so moving it to another thread is sound.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is owned by this value and closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// A started client process.
pub struct Child {
    pub process: OwnedHandle,
    pub pid: u32,
}

/// NUL-terminated UTF-16 copy of `s` (for the Win32 `W` functions).
pub fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// The last Win32 error as readable text (`Error::from_raw_os_error` asks the system for the message).
pub fn last_error_text() -> String {
    // SAFETY: GetLastError has no preconditions.
    std::io::Error::from_raw_os_error(unsafe { GetLastError() } as i32).to_string()
}

/// `CreateProcessW` the way the game needs it (SPEC-B 3.3): `lpApplicationName` = the exe, `lpCommandLine`
/// = `command_line` WITHOUT the program name in front (it must start with `/auth`), `cwd` as given, no
/// handle inheritance, the launcher's own environment, no console window. Both returned handles of the new
/// process are owned: the thread handle is closed here, the process handle is in [`Child`].
pub fn create_process(
    exe: &OsStr,
    command_line: &str,
    cwd: Option<&Path>,
) -> Result<Child, String> {
    let app = wide(exe);
    let mut cmd = command_line_wide(command_line)?;
    let cwd_w = cwd
        .filter(|c| !c.as_os_str().is_empty())
        .map(|c| wide(c.as_os_str()));
    // SAFETY: both structs are plain data; zeroed is a valid initial state, `cb` is set below.
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `app` and `cwd_w` are NUL-terminated and outlive the call; `cmd` is a mutable NUL-terminated
    // buffer (CreateProcessW may write into it); `si`/`pi` are valid for the call.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            cwd_w.as_ref().map_or(null(), |c| c.as_ptr()),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(last_error_text());
    }
    drop(OwnedHandle(pi.hThread));
    Ok(Child {
        process: OwnedHandle(pi.hProcess),
        pid: pi.dwProcessId,
    })
}

/// Is the started client still running? (WAIT_TIMEOUT, 0x102, from a zero-length wait means yes.)
pub fn is_running(child: &Child) -> bool {
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: the handle is owned by `child` and open.
    unsafe { WaitForSingleObject(child.process.raw(), 0) == 0x102 }
}

/// End a started client if it is still running (exit code 0); a finished one is left alone.
pub fn terminate(child: &Child) {
    use windows_sys::Win32::System::Threading::TerminateProcess;
    if is_running(child) {
        // SAFETY: the handle is owned by `child` and open.
        unsafe { TerminateProcess(child.process.raw(), 0) };
    }
}

struct Search {
    pid: u32,
    found: bool,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the address of the `Search` that `has_visible_window` keeps alive for the call.
    let search = unsafe { &mut *(lparam as *mut Search) };
    let mut pid = 0u32;
    // SAFETY: `hwnd` comes from EnumWindows; `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
        search.found = true;
        return 0; // stop
    }
    1
}

/// Does process `pid` own a visible top-level window (a minimized one counts as visible)? (SPEC-B 3.6)
pub fn has_visible_window(pid: u32) -> bool {
    let mut search = Search { pid, found: false };
    // SAFETY: the callback only touches `search`, which outlives the call.
    unsafe { EnumWindows(Some(enum_proc), &mut search as *mut Search as LPARAM) };
    search.found
}

/// Local time of day (hour, minute, second), for `launch.log`.
pub fn local_hms() -> (u32, u32, u32) {
    // SAFETY: SYSTEMTIME is plain data; GetLocalTime fills it.
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    (
        u32::from(t.wHour),
        u32::from(t.wMinute),
        u32::from(t.wSecond),
    )
}

/// A GUI-subsystem program has no console of its own. For the text modes (`--version`, `--self-check`,
/// `--install`, ...) attach to the console of the program that started us, and point the standard
/// output/error handles at it when they were not redirected (the C# did `AttachConsole(-1)`, PR:23).
/// Does nothing (and nothing is lost) when there is no parent console or the handles are already set.
///
/// Returns whether text written to standard error will reach anyone: true when a console was attached or the
/// handle was redirected somewhere, false when started from Explorer or the Start menu (nobody sees it).
pub fn attach_parent_console() -> bool {
    // SAFETY: plain Win32 console calls; the opened CONOUT$ handles are kept for the life of the process.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            let name = wide(OsStr::new("CONOUT$"));
            for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if !usable_handle(GetStdHandle(which)) {
                    // Read and write access with both kinds of sharing: a write-only handle without read
                    // sharing makes some redirected starts print nothing.
                    let con = CreateFileW(
                        name.as_ptr(),
                        GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        null(),
                        OPEN_EXISTING,
                        0,
                        null_mut(),
                    );
                    if con != INVALID_HANDLE_VALUE {
                        SetStdHandle(which, con);
                    }
                }
            }
        }
        usable_handle(GetStdHandle(STD_ERROR_HANDLE))
    }
}

/// A standard handle that exists (a GUI program started from Explorer gets null).
fn usable_handle(h: HANDLE) -> bool {
    !h.is_null() && h != INVALID_HANDLE_VALUE
}

/// Show `text` in an error message box (for a failure nobody would otherwise see).
pub fn show_error_box(title: &str, text: &str) {
    let title = wide(OsStr::new(title));
    let text = wide(OsStr::new(text));
    // SAFETY: both strings are NUL-terminated UTF-16 that live until the call returns; no owner window.
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// The Wine version when this program runs under Wine/Proton (`wine_get_version` exported by ntdll),
/// otherwise `None`.
pub fn wine_version() -> Option<String> {
    let ntdll = wide(OsStr::new("ntdll.dll"));
    // SAFETY: ntdll is always loaded; the looked-up export, when present, is Wine's
    // `const char *wine_get_version(void)`.
    unsafe {
        let module = GetModuleHandleW(ntdll.as_ptr());
        if module.is_null() {
            return None;
        }
        let proc = GetProcAddress(module, c"wine_get_version".as_ptr().cast())?;
        let get_version: unsafe extern "C" fn() -> *const std::ffi::c_char =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(proc);
        let p = get_version();
        if p.is_null() {
            return Some(String::from("unknown"));
        }
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *const std::ffi::c_void, co_init: u32) -> i32;
    fn CoUninitialize();
}

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

/// COM set up for the current thread, undone when dropped.
struct ComApartment {
    undo: bool,
}

impl ComApartment {
    /// Single-threaded apartment, as the shell asks for before `ShellExecute`: a default browser registered
    /// through a COM handler (DelegateExecute) may need it. S_OK and S_FALSE (already set up the same way)
    /// both count as one initialisation to undo; a failure or a different mode on the thread is not undone
    /// and the call goes on without it (it worked that way before).
    fn enter() -> Self {
        // SAFETY: plain COM call with a null reserved pointer, made on the thread that will use COM.
        let hr =
            unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        ComApartment {
            undo: com_init_needs_undo(hr),
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.undo {
            // SAFETY: balances the successful CoInitializeEx of `enter` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Does this `CoInitializeEx` result need a `CoUninitialize`? S_OK (0) and S_FALSE (1): yes; any failure
/// (including RPC_E_CHANGED_MODE, 0x80010106, "the thread already runs COM in another mode"): no.
fn com_init_needs_undo(hr: i32) -> bool {
    hr >= 0
}

/// Open `url` with the user's default handler (the Register button). ShellExecuteW returns a
/// value above 32 on success. It runs on whatever thread the caller made, so COM is set up here first.
pub fn shell_open(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide(OsStr::new("open"));
    let target = wide(OsStr::new(url));
    let _com = ComApartment::enter();
    // SAFETY: both strings are NUL-terminated UTF-16 that live until the call returns.
    let r = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if r as isize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute error {}", r as isize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;

    #[test]
    fn only_a_successful_com_start_is_undone() {
        assert!(com_init_needs_undo(0)); // S_OK
        assert!(com_init_needs_undo(1)); // S_FALSE
        assert!(!com_init_needs_undo(RPC_E_CHANGED_MODE));
        assert!(!com_init_needs_undo(0x8007_000E_u32 as i32)); // E_OUTOFMEMORY
    }
}
