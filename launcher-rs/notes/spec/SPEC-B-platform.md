# SPEC-B: platform, play, bridge protocol (what the Rust launcher must reproduce)

Written 16 Dec 2026 from the C# sources (the read-only specification). Every statement carries a
`file:line` reference. Nothing here was invented: where the source is silent or ambiguous this is said
("AMBIGUOUS", "SOURCE QUIRK", "NOT IN SOURCE").

Source files, all under `launcher-linux/src/Tools/`. Short names used below:

| Short | File |
|---|---|
| LL | `NexusUnleashed.Launcher.Linux/LinuxLauncher.cs` (877 lines) |
| GW | `NexusUnleashed.Launcher.Linux/GtkWindow.cs` |
| PD | `NexusUnleashed.Launcher.Linux/ProtonDownloads.cs` |
| DE | `NexusUnleashed.Launcher.Linux/DesktopEntry.cs` |
| LXP | `NexusUnleashed.Launcher.Linux/NexusUnleashed.Launcher.Linux.csproj` |
| MF | `NexusUnleashed.Launcher/MainForm.cs` (the Windows launcher window; also the home of `LaunchClient`) |
| PR | `NexusUnleashed.Launcher/Program.cs` |
| BB | `NexusUnleashed.Launcher/BrowserBridge.cs` |
| LC | `NexusUnleashed.Launcher/LauncherConfig.cs` |
| PO | `NexusUnleashed.Launcher/Portable.cs` |
| CL | `NexusUnleashed.Launcher/ClientLocator.cs` |
| WA | `NexusUnleashed.Launcher/WebAssets.cs` |
| IX | `NexusUnleashed.Launcher/web/index.html` (the page: the UI side of the bridge contract) |
| IS / HM | `NexusUnleashed.Launcher/InstallService.cs`, `HttpMirrorSource.cs` (only quoted for labels and cache rules; the installer itself belongs to another spec) |

Settings fields, installer internals (index/archive/layout formats) and the cache protocol are other specs'
business; this file covers them only where platform/play/bridge code touches them.

---------------------------------------------------------------------------------------------------

## 0. Read this first: discrepancies and decisions the overseer must rule on

1. **"The game quits when the launcher's Exit is clicked" (PLAN.md parity item 3) is NOT what the C# does.**
   Nothing in the C# kills the game when the launcher closes. On Linux the opposite is built in: Proton is
   started under `setsid` precisely so that closing the launcher does NOT take the game down (LL:694-695).
   The only "kill on Exit" logic is in the `--launch` helper (MF:563-591): it ends a client process that is
   still alive 5 s after the *client's own* last window disappeared (the game's own Exit menu leaves the
   process behind under Proton, "music still playing"). Section 3.6 describes it. Recommendation: implement
   exactly that (game-Exit watch in `--launch`), and do NOT add a launcher-Exit-kills-game behaviour unless
   the owner says so.
2. **The C# Windows launcher (MF) is a smaller program than the Linux launcher (LL).** MF: local-mirror
   install only, no HTTP/CDN source, no CDN probe, no Proton, no app menu, no `setProton`/`probeCdn`/
   `setAppMenu`/`listProtonReleases`/`downloadProton` commands, and `setSourceMode` that only knows
   `cdn`/`custom` (MF:460-473). PLAN.md says the Rust Windows build has "same look, same behavior" as Linux
   minus Proton and the app menu. This spec therefore treats LL as the behaviour to reproduce on both OSes and
   uses MF only for the Windows-specific parts (CreateProcessW, helper watch, window frame, DPI). Section 10.6
   lists where MF and LL differ so nobody copies the wrong text.
3. **`SameDrive` in LL:621-630 does not do what its name says on Linux** (section 4.4). Needs a ruling.
4. **A command handler exception toast is not scrubbed by `HideCdnHost`** (LL:204). See section 5.5.
5. **No single-instance guard exists** (section 12.1). Parity = none; flagged for a ruling only.
6. The C# `Play` never validates that the Proton prefix/`STEAM_COMPAT_*` setup works; a failing Proton shows
   only in `data/logs/proton.txt`, the launcher already said "Launching WildStar through ..." (LL:716-726).

---------------------------------------------------------------------------------------------------

## 1. Process model, command line, exit codes

### 1.1 Linux executable (`NexusUnleashed`, assembly name LXP:16)

Entry `LinuxLauncher.Main` (LL:52-88). First argument decides:

| Args | Behaviour | Exit code |
|---|---|---|
| none (`""`) | windowed launcher (`RunWindowed`, LL:57-58, 108-126) | 0 after the window ends; 1 on startup failure |
| `--bridge <file>` (needs at least 2 args, LL:61) | headless: serve the UI, write its URL (contains an access token) into `<file>`, print `Nexus Unleashed: serving the interface on 127.0.0.1:<port>; settings in <data dir>` (LL:128-136); runs until close or until no page for 5 s | 0 (1 if UI assets missing) |
| `--install-desktop-entry` | loads config, sets `AppMenu=true`, saves, `DesktopEntry.Ensure(look, true)`, prints `Added Nexus Unleashed to the app menu.` (LL:64-71) | 0 |
| `--remove-desktop-entry` | loads config, sets `AppMenu=false`, saves, `DesktopEntry.Remove()`, prints `Removed the Nexus Unleashed desktop entry and icons (the next start puts the hidden entry back).` (LL:73-80) | 0 |
| anything else (also a lone `--bridge`) | prints to stderr `Nexus Unleashed launcher. Run it with no arguments.` newline `  --install-desktop-entry   show it in the app menu` newline `  --remove-desktop-entry    remove its desktop entry and icons` (LL:82-86) | 2 |

Windowed start order (LL:108-126): (1) `GtkWindow.Init()`; if no display: stderr
`Nexus Unleashed needs a desktop session (no display was found).`, exit 1 (LL:110-114). (2) `Start()`: verify
the embedded UI, create the bridge, start the command queue; on failure print the problem to stderr, exit 1
(LL:90-99). (3) `DesktopEntry.Ensure(cfg.Look, cfg.AppMenu)` inside try/catch; failure prints
`Desktop entry not written: <message>` to stderr and continues (LL:117-119). (4) create the window with the
page URL and Look (LL:121). (5) when the exit signal fires, quit the GTK loop (LL:122). (6) `window.Run()`
blocks; afterwards `Stop()` (cancel install token, dispose bridge, LL:101-106) and return 0.

The exit signal (`exit` task, LL:28) fires on: the page sending `close` (LL:157-161, 224); the page's last
WebSocket going away and staying away 5 s *after a page had connected once* (LL:177-187); nothing else. The
GTK side adds its own paths (section 9.1: Alt+F4, 20 s backstop).

**Rust mapping.** There is no web page in the Rust launcher, so the `--bridge` headless mode and the
WebSocket/HTTP code have no equivalent; PLAN.md replaces them with `--install <dir> --source ... --yes`.
The three other modes (no args, `--install-desktop-entry`, `--remove-desktop-entry`, usage + exit 2) must be
kept with the same text and exit codes. In the Rust version "the page went away" becomes "the window closed".

### 1.2 Windows executable (C# `NexusUnleashed Launcher.exe`, PR:15-59; this is also the Linux build's "game starter")

| Args | Behaviour |
|---|---|
| `--verify-config` | attach to the parent console (`AttachConsole(-1)`, PR:23), run `ConfigFirstRunTest` (prints what it found, `PASS:`/`FAILED:`), exit code 0 pass / 1 fail / 2 skipped (config already existed) (PR:21-26; `ConfigFirstRunTest.cs`). Test-only. |
| `--compile <mirrorRoot> <gameDir> [host] [lang]` (needs 3+ args) | headless install from a local mirror; prints `  [ ppp%] phase  label` lines, `COMPILE OK: <msg>` or `COMPILE FAILED: <msg>` (PR:29-36). No exit code is set (process exit 0 either way). Test-only. The Rust `--install` replaces it. |
| `--launch <exe path> <args...>` (needs 2+ args) | game starter, section 3.4. Exit code = the client's exit code (PR:43-48). |
| `--bridge <file>` | sets `MainForm.BridgeUrlFile`, then falls through to the GUI in bridge mode (PR:52-58): an invisible 1x1 owner form plus the bridge, for hosts that draw the page themselves. Superseded by the Linux launcher; not needed in Rust. |
| none / anything else | the GUI (WebView2) (PR:55-58). Note: unknown args are ignored and open the GUI; `--launch` with exactly one argument also opens the GUI (the `Length >= 2` test, PR:43). |

DPI: `Application.SetHighDpiMode(PerMonitorV2)` (PR:55); manifest `requestedExecutionLevel asInvoker`,
Windows 10/11 supportedOS GUID (`app.manifest`). The Rust Windows build must be `asInvoker` (never elevate)
and DPI-aware per monitor.

---------------------------------------------------------------------------------------------------

## 2. Where state lives (`Portable`), because Play, Proton, the helper and the logs all hang off it

PO:42-60 `Resolve()`: root = `<AppContext.BaseDirectory>/data` if it can be created and a probe file
`.writable` can be written and deleted (PO:64-80, "tested by writing"); then `IsPortable = true`. Otherwise
`IsPortable = false` and root = `<LocalApplicationData>/NexusUnleashed/Launcher` (Linux: `$XDG_DATA_HOME` or
`~/.local/share`; Windows `%LOCALAPPDATA%`) (PO:54-57). `Portable.Path(parts...)` joins under the root and
creates the *parent directory of the result* (PO:31-39) (so `Path("proton", ".keep")` creates `data/proton/`).

Everything this launcher writes beside itself (Linux names; `<data>` = root above):

| Path | Written by | Reference |
|---|---|---|
| `<data>/config.json` | settings | LC:225-229 (other spec) |
| `<data>/cache/mirror-<12 hex>/...` | HTTP install cache, id = first 12 lowercase hex of SHA-256 of the UTF-8 URL after `Trim().TrimEnd('/')` | LL:609-613 |
| `<data>/protons/<folder>/` | downloaded GE-Proton | PD:36, 81 |
| `<data>/protons/.download-<tag>/` | temp work dir, deleted on success, failure and cancel | PD:84-86, 143-146 |
| `<data>/proton/` | the default Proton prefix (`STEAM_COMPAT_DATA_PATH`) | LL:668-670 |
| `<data>/logs/proton.txt` | Proton run header lines and everything Proton prints | LL:693, 718 |
| `<data>/runtime/NexusUnleashed Launcher.exe` | the embedded Windows starter, written on demand | LL:793-810 |
| `<data>/runtime/launch.log` | the starter's window-watch log (it is written beside the starter's own exe, MF:575) | MF:571-577 |
| `<exe dir>/mirror` | default `MirrorRoot` (NOT under `data/`) | LC:47 |
| `<data>/WebView2/` | Windows C# only (WebView2 profile) | MF:108-109. Not needed in Rust. |

Outside `data/` the Linux launcher writes only the desktop entry and icons (section 8). Nothing else.
The first connection of the UI toasts, once per run, when not portable:
Linux `This folder is not writable, so settings are stored at <Portable.Root>.` (LL:216-221);
Windows C# longer text (MF:195-196, 376-377): `This folder is not writable, so settings are stored per-user at <root> instead of beside the launcher. Move it somewhere writable to keep it self-contained.`
(Use the Linux text on both OSes, or the Windows text on Windows: AMBIGUOUS, trivial.)

`ClientConnector` seed (read-only, belongs to the settings spec): `<exe dir>/ClientConnector/config.json`,
else `<ApplicationData>/NexusUnleashed/ClientConnector/config.json` (CL:83-100). Mentioned only because it
decides the initial GameDirectory/Host/Language of a fresh config.

---------------------------------------------------------------------------------------------------

## 3. Play

### 3.1 Preconditions and the client executable

Command `play` -> `Play()` (LL:311, 646). Steps, in order (LL:648-727):

1. `binary = ClientLocator.FindClientBinary(cfg.GameDirectory)` (LL:648). None: toast
   `No client found. Open the cog → Game Directory to pick an install, or Install one.` and stop (LL:649-653).
2. Proton resolution (Linux only, 3.5).
3. Build the argument list (3.2) and start (3.3 Windows / 3.5 Linux).

`FindClientBinary` (CL:32-60): empty/missing directory -> null. Names tried in this order: `WildStar64.exe`,
`WildStar32.exe`. For each name: `<dir>/<name>`, then `<dir>/Client64/<name>`, then `<dir>/Client/<name>`
(File.Exists, case-sensitive on Linux). If none: recursive search of `<dir>` for `WildStar*.exe`, first file
whose file name equals one of the two names ignoring case (CL:51-54); any error -> null. The installed layout
puts it at `<dir>/Client64/WildStar64.exe`. **Exe name = `WildStar64.exe`; working directory = the directory
that holds the found binary (`Client64`)** (LL:698; MF:560).
SOURCE QUIRK: `PushState` calls this on every push (LL:362); with no client in a big non-empty folder that is a
full recursive directory walk each time. Acceptable; cache if it shows up in profiles.

### 3.2 The argument list, exact order

Twelve tokens (LL:673-677; MF:539 gives the same as one string):

```
/auth <host> /authNc <host> /lang <lang> /patcher <host> /SettingsKey WildStar /realmDataCenterId 9
```

- `<host>` = `cfg.Host`, the normalized server address (`NormalizeHost`, LC:195-223): letters, digits, `.`,
  `-`, `:`, `[`, `]` only, so it can never contain a space or a quote. Default `bezgelor.com` (LC:14).
- `<lang>` = `cfg.Language`, always one of `en`, `de`, `fr` (LC:80-84, applied on load LC:156-160 and on
  `setLanguage`).
- `WildStar` and `9` are literals. No quotes anywhere, no program-name token, no trailing space.
- Windows string form (MF:539): `$"/auth {host} /authNc {host} /lang {lang} /patcher {host} /SettingsKey WildStar /realmDataCenterId 9"`.

### 3.3 Windows: direct start (`MF.Play` -> `LaunchClient`, MF:524-598)

`LaunchClient(binary, commandLine, wait:false)` calls `CreateProcessW` (declared MF:810-814) with:

| Parameter | Value (MF:559-560) |
|---|---|
| `lpApplicationName` | the full path of `WildStar64.exe` exactly as `FindClientBinary` returned it |
| `lpCommandLine` | the string in 3.2, which **starts with `/auth`** (no exe token, no quoting) |
| `lpProcessAttributes`, `lpThreadAttributes` | null |
| `bInheritHandles` | false |
| `dwCreationFlags` | 0 |
| `lpEnvironment` | null (the launcher's own environment is inherited unchanged; nothing is added) |
| `lpCurrentDirectory` | `Path.GetDirectoryName(binary)` (the `Client64` folder) |
| `lpStartupInfo` | zeroed `STARTUPINFO` with only `cb` set (MF:558) |

Why this exact shape (MF:533-536, 550-554; LL:679-682; PR:38-42): the client reads its raw command line
through `GetCommandLineW` and needs it to **begin with `/auth`**. Started the usual way (the program path
first in the command line, which is what `CreateProcess` with a null application name, `ShellExecute`, Wine
and Proton always produce) the client "hands off to WildStar.exe, the old patcher, which fails with 'Failed to
connect to patch server' against the retired CDN" (LL:680-682, tested 16 Dec 2026). Passing the exe via
`lpApplicationName` while `lpCommandLine` starts with `/auth` is the only way to get that command line.

Rust notes (not in source, derived): `CreateProcessW` may write into `lpCommandLine`, so pass a mutable,
NUL-terminated UTF-16 buffer; do not use `std::process::Command` on Windows for the game (it always builds a
command line that begins with the program path). `CREATE_UNICODE_ENVIRONMENT` is not needed with a null
environment.

After the call: no wait, handles closed (MF:595-597). Success toast `Launching WildStar → <host>…`
(MF:542). A failing `CreateProcessW` throws `Win32Exception(GetLastError)`, caught at MF:544-547 and toasted
as `Could not launch the client: <system message>`. The launcher does not track the game afterwards.

### 3.4 `--launch` helper mode (the Windows starter that Linux/Proton runs)

`<starter> --launch <exe path> <arg> <arg> ...` (PR:43-48):

- `args[1]` = path of `WildStar64.exe` in Windows form; `commandLine = string.Join(' ', args[2..])` with no
  quoting (PR:45). Because Play passes the 12 tokens of 3.2 as separate argv entries, they are re-joined with
  single spaces, giving exactly the 3.3 string.
- Calls `LaunchClient(args[1], commandLine, wait: true)` (PR:46) and sets the process exit code to the value
  returned: the client's exit code (`GetExitCodeProcess`, cast with `unchecked((int)c)`, MF:592) or 0 (see
  3.6). No window is ever opened in this mode ("Waits for the game so Proton keeps its session up while it
  runs; no window opens", PR:42).
- `CreateProcessW` failure is NOT caught here: the exception ends the helper with a .NET unhandled-exception
  crash (non-zero code, text in Proton's log). NOT IN SOURCE how the Rust helper should report it; recommend:
  write the error to `launch.log` and exit non-zero.
- Wait loop: see 3.6.
- Stdout/stderr: the helper prints nothing itself. It writes its log to `launch.log` beside its own exe
  (3.6).

Under Wine/Proton the cwd passed to the client is the Windows-form directory of the exe, e.g. `Z:\...\Client64`
(`Path.GetDirectoryName` of the `Z:\` path).

The Rust design (PLAN.md): the Rust **Windows build** is this helper (its `--launch` mode); the Linux build
embeds that Windows build and writes it to `<data>/runtime/` (3.5.4). The helper must therefore be buildable
as a normal Windows binary with no console, no window, and the same `--launch` contract above.

### 3.5 Linux: through Proton (`LL.Play`, LL:646-727)

#### 3.5.1 Proton choice
`proton = ResolveProton(cfg.ProtonPath)` (LL:655; rules in section 7.3).
- Resolved: continue.
- Null and `cfg.ProtonPath` non-blank (the saved choice is gone): toast
  `The chosen Proton (<folder name>) is gone. Cog → Proton to pick another.` and stop (LL:656-660).
- Null and nothing chosen: no Proton exists: `StartProtonDownload(tag:null, thenPlay:true)` (LL:661-666), i.e.
  fetch the newest GE-Proton, then call `Play()` again when it finished (section 7.5).

#### 3.5.2 Prefix and compat dirs
- `prefix` = `cfg.ProtonPrefix` if not blank, else `<data>/proton` (LL:668-669); `Directory.CreateDirectory`
  (LL:670). The layout inside (`pfx/`, `version`, `config_info`, ...) is created by Proton itself, not by the
  launcher (NOT IN SOURCE; Proton behaviour).
- `STEAM_COMPAT_DATA_PATH` = prefix (LL:713).
- `STEAM_COMPAT_CLIENT_INSTALL_PATH` = `~/.local/share/Steam` if that directory exists, else the prefix
  (LL:712, 714). (`~` = `Environment.SpecialFolder.UserProfile`.)
- No other environment variable is set or changed except `NU_LOG` (3.5.3). Everything else (DISPLAY,
  WAYLAND_DISPLAY, PATH, LD_*, ...) is inherited from the launcher process. No `WINEDEBUG`, `PROTON_*`,
  `DXVK_*`, `WINEPREFIX` or `SteamGameId` is set.

#### 3.5.3 The process that is started (exact)

```
setsid /bin/sh -c 'exec "$0" "$@" >>"$NU_LOG" 2>&1 </dev/null' \
       <proton dir>/proton  run  <starter path>  --launch  <windowsBinary>  /auth <host> /authNc <host> /lang <lang> /patcher <host> /SettingsKey WildStar /realmDataCenterId 9
```

(LL:696-710.) Details:
- Program `setsid`, found through `PATH`; `UseShellExecute=false`; working directory = the Linux directory of
  the client binary (`Client64`) (LL:696-700). Argument vector (each its own argv entry): `/bin/sh`, `-c`, the
  script `exec "$0" "$@" >>"$NU_LOG" 2>&1 </dev/null`, then `$0` = `<proton dir>/proton` (`Path.Combine(proton,"proton")`),
  then `run`, `<starter>`, `--launch`, `<windowsBinary>`, then the 12 game tokens (LL:701-710).
- `NU_LOG` (environment) = `<data>/logs/proton.txt` (LL:693, 705).
- `windowsBinary` = `"Z:" + Path.GetFullPath(binary).Replace('/', '\\')` (LL:689): the client path through
  Wine's `Z:` drive mapping (root of the Linux filesystem).
- `starter` = the extracted Windows helper (3.5.4).
- Reasons recorded in the source: Proton's output goes straight to the log through `sh`, not through the
  launcher, "so the launcher can then close while the game keeps running, without leaving Proton writing into
  a closed pipe" (LL:691-692); `setsid` gives Proton "a session of its own, so the game is not taken down with
  the launcher (closing it, or the terminal it was started from, signals the launcher's whole process group).
  Seen 16 Dec 2026" (LL:694-695). Do NOT start `proton run WildStar64.exe` directly (LL:679-682).
- Before starting, one line is appended to `proton.txt` (LL:718):
  `=== <yyyy-MM-ddTHH:mm:ss local time> <proton folder name> run <starter file name> --launch <windowsBinary> <12 tokens joined by single spaces>` + `\n`.
  `<starter file name>` is `NexusUnleashed Launcher.exe` in C#. Rust: whatever the embedded helper is named.
- On successful spawn: toast `Launching WildStar through <proton folder name> → <host>…` (LL:721). The
  `Process` object is disposed immediately (`using`, LL:719); **the launcher keeps no handle, no PID and does
  not wait**. `Process.Start` returning null -> `InvalidOperationException("Proton did not start.")`.
- Any exception (missing `setsid`, unwritable log, ...) -> toast `Could not launch the client: <message>`
  (LL:723-726). A spawn that succeeds but where Proton then fails produces NO toast; the evidence is only in
  `proton.txt` / `launch.log` (SOURCE QUIRK, section 0 item 6).
- The shell wrapper makes the child's stdin `/dev/null` and appends stdout+stderr to the log. A Rust
  `Command` with `pre_exec(setsid)` and the log opened in append mode would be equivalent; the wrapper must
  keep the same two guarantees (own session; output not through the launcher).

#### 3.5.4 The Windows starter file
`FindWindowsLauncher()` (LL:793-810): the Windows launcher is an embedded resource named
`runtime/NexusUnleashed Launcher.exe` (LXP:45-47, built first; looked up at LL:795). If the resource is missing: toast
`This launcher was built without its game starter. Rebuild it with build.sh.` and stop (LL:683-688).
Target path `<data>/runtime/NexusUnleashed Launcher.exe` (LL:797). If a file of the same length exists and its
SHA-256 equals the resource's, it is reused unchanged; otherwise the resource is written to `<path>.new` and
moved over the target with overwrite (LL:798-809). Written lazily, the first time Play needs it (and again only
if the embedded copy differs), never at startup.

#### 3.5.5 Failure messages (all toasts)
See the catalog in section 11. Summary: no client; chosen Proton gone; starter missing; spawn exception;
download failures (section 7).

### 3.6 Game-exit watch inside `--launch` (MF:563-594)

Only the `wait:true` path (the helper) has it. Direct Windows Play (3.3) does not.

State: `hadWindow=false`, `had=false`, `goneMs=0`, a stopwatch. Log helper `Note(s)` appends
`<HH:mm:ss local> +<elapsed seconds, one decimal>s <s>\r\n` to `<helper exe dir>/launch.log` and ignores
errors (MF:573-577). Sequence:
1. Note `started pid <pid>` (MF:578).
2. Loop while `WaitForSingleObject(hProcess, 500) != 0` (i.e. the client has not exited; poll every 500 ms)
   (MF:579):
   - `now = HasVisibleWindow(pid)`: enumerate all top-level windows (`EnumWindows`), true if one belongs to the
     client's process id (`GetWindowThreadProcessId`) and `IsWindowVisible` (minimized counts as visible)
     (MF:618-628).
   - when `now != had`: Note `window shown` / `no window`; `had = now` (MF:582).
   - `now`: `hadWindow = true; goneMs = 0`. Else if `hadWindow` and `(goneMs += 500) >= 5000`: Note
     `window gone 5 s: ending the client`; `TerminateProcess(hProcess, 0)`; `WaitForSingleObject(hProcess, 5000)`;
     break (MF:583-590).
   - Never kills a client that has not yet shown a window (`hadWindow` guards it).
3. `GetExitCodeProcess` -> exit code (0 if the call fails); Note `client exited, code <n>` (MF:592-593);
   close handles; return the code (the helper's exit code, PR:46).

Meaning: when the player uses the *game's* Exit and Proton leaves the process behind, the helper ends it 5 s
after the last client window went away (MF:565-567). Ten consecutive 500 ms polls with no window are
required; a window that reappears resets the count.

SOURCE QUIRKS: a `WaitForSingleObject` result other than 0 for any reason (including WAIT_FAILED) is treated
as "still running", so a bad handle would loop forever. The Rust version should treat `WAIT_FAILED` as exit.

### 3.7 What the launcher does when the game is already running
Nothing: there is no check. Pressing Play twice starts two clients (no guard in LL:646-727 or MF:524-548).
(Rust may add a guard; not parity.)

---------------------------------------------------------------------------------------------------

## 4. Linux launcher state machine and install orchestration

### 4.1 State
Persistent, in `cfg` (loaded once at construction, LL:25): see section 6.6 for which command saves what.
Runtime flags: `installing` (volatile, LL:43; **also true while a Proton download runs**, LL:755), `installCts`
(LL:42), CDN probe fields `cdnStatus` (`checking` initially), `cdnMs`, `cdnDetail`, `cdnCheckedUtc`,
`cdnProbing` (LL:35-39), `protonReleases`, `protonReleasesNote`, `listingReleases` (LL:45-47), `clients`,
`connectedOnce` (LL:30, 40).

### 4.2 The three modes of the main button (decided by the page from `installing` and `clientFound`; IX:708-724)

| `installing` | `clientFound` | Button text | Click sends | Colour |
|---|---|---|---|---|
| true | any | `Cancel` | `cancelInstall` | red (`.cancel` on the whole split button) |
| false | true | `Play` | `play` | green |
| false | false | `Install` | `install` | green |

`clientFound` = `FindClientBinary(cfg.GameDirectory) != null` (LL:362, 368). Transitions: Install -> (confirm)
-> installing -> (done/fail/cancel) -> Play or Install by whether the client now exists. A Proton download
also flips to `Cancel` and back (LL:755-758, 780-784). `Cancel` during either calls `installCts.Cancel()`
(LL:310); the Proton download shares that token (LL:757).

### 4.3 Idle and progress text (page side, IX:726-775)
- `progress` message: bar width = `clamp(percent, 0, 100)` %, left label = `label` or `Working…`, right label =
  `phase` with its first letter upper-cased (`prepare`->`Prepare`, `download`->`Download`, `compile`->`Compile`,
  `done`->`Done`, `proton`->`Proton`).
- `state` message while NOT installing: bar 100%, left label `Ready to play` if `clientFound` else
  `Not installed`, right label `ver.16042  100%` if `clientFound` else empty (two ordinary spaces in the
  string at IX:774, which HTML collapses to one; the initial markup uses two `&nbsp;`, IX:481: so the very
  first paint shows a wider gap than after the first state push. AMBIGUOUS; use one space or two nbsp
  consistently).
- While installing the `state` message leaves the progress labels alone; only `progress` messages change them.

Progress texts produced by the backend (the labels shown in the left label):
- install prepare: `Reading mirror manifest…` (IS:41, phase `prepare`, 0)
- HTTP download: `Reading the mirror's file list…` (HM:120, phase `download`, 0); per file at most every 250 ms
  (and always on completion): `Downloading <path> · <done GB, 1 decimal> / <total GB, 1 decimal> GB · <MB/s integer> MB/s` (HM:151);
  retry: `Connection problem (<message with CDN host scrubbed>). Retrying in <n> s…` (HM:187); verify:
  `Checking <path>…` (HM:192); end `Download complete.` (100) (HM:131)
- compile: `Compiling client…`, `Compiling launcher data…` (phase `compile`, percent = 100 * modulesDone / 8) (IS:54, 56)
- end: `Install complete.` (phase `done`, 100) (IS:61)
- Proton: sections 7.4/7.5.

### 4.4 Install orchestration (`StartInstall`, LL:484-606), in order
Runs inside the single command queue, so dialogs block later commands (but `close` and dialog replies bypass
it, section 10.4). If `installing` is already true it returns silently (LL:486).

1. `url = cfg.MirrorUrl()`; `local = (url == null)` (LL:488-489). Source semantics, LC:89-94:
   `cdn` -> the CDN base URL; `custom` with a valid http(s) address -> that address trimmed; anything else
   (mode `mirror`) -> null.
2. `cfg.SourceProblem()` non-null: toast `<problem> (Cog → Source)` and stop (LL:490-494). Problems (LC:100-114):
   `cdn` never (CDN available); `mirror` never; `custom`: empty -> `Enter a mirror address under Source first.`;
   starts with `magnet:` or ends with `.torrent` (case-insensitive) -> `Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json.`;
   not http/https -> `The custom source must be an http:// or https:// address.`.
3. Local mirror: `MirrorState(cfg.MirrorRoot)` must be ready, else toast
   `No mirror folder set. Cog → Source → Choose mirror folder.` (blank root) or
   `Mirror at <root> cannot be used: <note>. Cog → Source to change it.` and stop (LL:495-505). MirrorState
   (LL:444-452), first match wins: blank -> (false, `Not set`); folder missing -> `Folder is missing`; no `16042/`
   dir -> `No 16042/ folder — this is not a mirror`; no `layouts/` dir -> `No layouts/ — archives could not be rebuilt`;
   no `blocks.pack` file -> `No blocks.pack — metadata only, no file content`; else (true, `Ready`).
   (Windows C# uses backslashes in these notes, MF:228-230; use the Linux text everywhere.)
4. HTTP source: ask the server first, "the size shown and the space check need its file list" (LL:507-523):
   `new HttpMirrorSource(url, MirrorCacheDir(url))` and `LoadManifestAsync` (60 s inside, HM:64-70) giving
   `(total, remaining)` bytes. Failure: dispose and toast
   `Could not reach the download source <SourceName(url)>: <HideCdnHost(innermost exception message)>` and stop (LL:517-522).
   `SourceName(url)` = `the Nexus Unleashed CDN` if `url == CdnBaseUrl`, else the URL's host, else the URL (LL:615-617).
5. Folder: `PickFolder("Choose the folder to install into. An empty folder is expected.", cfg.GameDirectory)`;
   the start path passed on is `""` when it does not exist (LL:346, 525). Cancelled -> dispose, stop.
6. A folder that already holds a client is refused: toast
   `<dir> already contains a client. Choose an empty folder — this would overwrite it.` (LL:528-533).
7. Space (LL:535-552): `installBytes = 15 GiB` (local) or `18 GiB` (HTTP) (LL:537; the comment says about
   13.6 GB for English only, about 16.7 GB with de+fr, 3.1 GB extra, LL:535-536). `free = FreeSpace(dir)`:
   `AvailableFreeSpace` (user-available bytes) of the nearest existing ancestor of `dir`; any error -> 0
   (LL:632-642). `sameDrive = http != null && SameDrive(dir, http.CacheDir)`;
   `needHere = installBytes + (sameDrive ? remaining : 0)`.
   - `free > 0 && free < needHere`: dispose, toast `Only <Gb(free)> GB free on that drive; this needs about <Gb(needHere)> GB.` stop.
   - else if HTTP and not sameDrive and `cacheFree = FreeSpace(cacheDir)` is `> 0` and `< remaining`: toast
     `Only <Gb(cacheFree)> GB free beside the launcher; the download needs <Gb(remaining)> GB there.` stop.
   - `free <= 0` (unknown) skips the check silently.
   - `Gb(bytes)` = `bytes / 1e9` printed as `0.0` with `.` as the decimal mark (LL:619; the app uses
     invariant globalization, LXP:18). It is decimal GB while `installBytes` is GiB: the printed numbers do
     not match the thresholds exactly. Reproduce as is.
   - **SOURCE QUIRK / needs ruling:** `SameDrive` (LL:621-630) compares `new DriveInfo(path).RootDirectory.FullName`
     of the nearest existing ancestor of each path. On Unix .NET `RootDirectory` is just the path given, not the
     mount point (verified in this session with the installed .NET runtime: `new DriveInfo("/usr/share").RootDirectory.FullName`
     is `/usr/share`, not `/`). So `SameDrive` is true only when both nearest-existing folders are the very same
     folder (or when an exception occurs, which returns true). In practice the C# nearly always takes the
     "different drive" branch, i.e. it never adds `remaining` to the install requirement, and checks the
     cache folder separately. The intended meaning is "same filesystem". Recommendation: implement the intended
     meaning (compare `st_dev`); it is stricter (needs `installBytes + remaining` when both are on one disk)
     and fails earlier instead of mid-install. Owner decides.
8. Confirm dialog (title `Install`): `Install WildStar into:\n\n<dir>\n\n<from>` where `<from>` is
   - local: `From mirror:\n<MirrorRoot>\n\nThis writes about 13.6 GB and takes a few minutes.`
   - HTTP with `remaining > 0`: `Downloads <Gb(remaining)> GB of the <Gb(total)> GB game data from <SourceName(url)>, checks it, then builds the client (about 16.7 GB, with English, German and French). The download resumes if it is interrupted.`
   - HTTP with `remaining == 0`: `The game data from <SourceName(url)> is already downloaded. This builds the client (about 16.7 GB, with English, German and French).`
   (LL:554-560). Declined -> dispose, stop. The dialog is OK/Cancel with a question icon (GW:194).
9. `cfg.GameDirectory = dir; Save()` (LL:566-567). **The directory is saved at confirm time, before the
   install succeeds.**
10. Source object: the HTTP source, or `LocalMirrorSource(MirrorRoot)`; failure -> toast
    `Mirror at <root> could not be opened: <message>` and stop (LL:569-579).
11. `installing = true`, new `CancellationTokenSource`, `PushState()` (button flips to Cancel) (LL:581-584).
12. Background task, NOT awaited ("the queue keeps serving Cancel and the settings while this runs", LL:588):
    `InstallService.InstallAsync(mirror, dir, cfg.Host, cfg.Language, Report, ct)` where `Report` posts
    `{type:"progress", phase, percent, label}` (LL:586, 592). An exception becomes a failed result with
    `HideCdnHost(innermost message)` (LL:593). On success with an HTTP source: `DeletePack()` and the extra
    sentence ` The downloaded game data was removed to free space.` appended; a failed or cancelled install
    keeps the pack to resume (LL:595-597). Then dispose the source, `installing=false`, dispose the token,
    toast `<result message><extra>`, `PushState()` (LL:598-604).
    Result messages (IS): success `Compiled a clean WildStar 16042 install. Press Play to launch against <host>.`;
    `Install canceled.`; `Compile finished but WildStar64.exe was not found.`; `No install directory was chosen.`
    The `host`/`lang` used are the values at the moment of confirm.

`MirrorCacheDir(url)` and the cache-id rule: section 2.

### 4.5 Game directory and mirror pickers
- `pickGameDir` (LL:456-467): folder dialog titled `Pick your WildStar folder (an existing install to Play, or an empty folder to Install into)`
  starting at `cfg.GameDirectory`; cancelled -> nothing. Otherwise save `GameDirectory` (any folder accepted);
  if no client there: toast `No client here yet — hit Install to put WildStar into this folder.`; `PushState()`.
- `pickMirror` (LL:469-480): title `Choose the mirror folder Install compiles from (holds 16042, layouts and blocks.pack)`,
  start `cfg.MirrorRoot`; cancelled -> nothing. Otherwise save `MirrorRoot` whatever its state, `PushState()`, toast
  `Mirror set. Install will compile from it.` or `That folder is not usable as a mirror: <note>.`.

---------------------------------------------------------------------------------------------------

## 5. Live CDN probe (`ProbeCdnAsync`, LL:395-442)

### 5.1 Client
One static HTTP client, whole-request timeout **8 s**, header `User-Agent: NexusUnleashedLauncher/1.0` ("same
name the installer uses", LL:395-400; HM:58). The timeout covers connect, headers and reading the body
(default completion option, LL:414-415), so "no reply in 8 s" can also mean a stalled body.

### 5.2 When it runs (all fire-and-forget)
| Trigger | `force` | Source |
|---|---|---|
| UI connected (`__connected`) | false | LL:215 |
| `probeCdn` command (the page sends it whenever the Source section is opened, IX:544) | false | LL:252 |
| `setSourceMode` with mode `cdn` after saving | true | LL:248 |

Gate (LL:406-407): unless `force`, return immediately (no state push) when `cdnStatus != "checking"` and the
last finish was less than 20 s ago (`cdnCheckedUtc`). Always return if a probe is already in flight (one at a
time, `Interlocked.Exchange(ref cdnProbing, 1)`). Initial `cdnCheckedUtc = DateTime.MinValue`, initial status
`checking`, `cdnMs = 0`, `cdnDetail = ""`.

### 5.3 The request and the result
1. `cdnStatus = "checking"`; `PushState()` (LL:410).
2. `GET <CdnBaseUrl>manifest.json` with request header `Cache-Control: no-cache` (LL:412-413). Stopwatch starts
   before the request, stops after the body was read, before parsing (LL:411, 414-416).
3. Non-2xx: `cdnStatus="offline"`, `cdnDetail = "HTTP <code>"`; **`cdnMs` is left at its previous value**
   (LL:417-420).
4. 2xx: parse JSON; `files` must be an array whose entries each have a numeric `size`; `total` = sum of
   sizes, `n` = entry count; `version` string if present else `?`. Then `cdnStatus="live"`, `cdnMs =
   stopwatch ms`, `cdnDetail = "build <version> · <n> files · <total/1e9, one decimal> GB"` with U+00B7 middle
   dot and single spaces, decimal GB, e.g. `build 16042 · 103 files · 17.7 GB` (LL:423-429). Only these
   fields are read; the SHA-256 checks and path safety are the installer's job, not the probe's.
5. Failures (LL:432-435):
   - timeout/cancel (`TaskCanceledException`) -> offline, `no reply in 8 s`
   - `HttpRequestException` with DNS-resolution error -> offline, `no internet / DNS`; any other HTTP error ->
     offline, `cannot connect`
   - malformed JSON (`JsonException`) -> offline, `bad manifest`
   - any other exception (missing `files`, wrong types, ...) -> offline, the .NET exception type name
     (`KeyNotFoundException`, `InvalidOperationException`, ...). **AMBIGUOUS for Rust**: type names have no
     Rust equivalent. Use a short fixed string for "manifest parsed but had the wrong shape" (`bad manifest`
     is the natural choice) and say so in the log; only the displayed detail text differs.
6. `finally`: `cdnCheckedUtc = now`, probe flag cleared, `PushState()` (LL:436-441).

### 5.4 How the page shows it (IX:735-747)
- Pill (`#cdn-status`) class = status; text = `live` (plus ` · <cdnMs> ms` when `cdnMs` is non-zero),
  `checking…`, or `offline` (any unknown status string also reads `offline`); tooltip = `cdnDetail`.
- `#cdn-detail` (next to the glowing tag) = `cdnDetail` verbatim. It is NOT cleared while `checking`, so the
  previous result's detail stays until the new one arrives (consequence of LL:410 not resetting `cdnDetail`).
- The CDN row gets the `off` style (dimmed, `cursor:not-allowed`) when `!cdnAvailable || status == "offline"`.
  The row stays clickable (the handler is attached regardless, IX:663), so offline CDN can still be selected.
- Fallback when `cdnStatus` is absent: `cdnAvailable ? live : offline` (IX:738).

### 5.5 Showing the CDN only as a tag; `HideCdnHost` coverage
- The CDN is shown ONLY as the animated gradient/glow tag `Nexus Unleashed` (`.nxtag`, text hard-coded in the
  page, IX:425; CSS IX:183-190, reduced-motion disables the animation IX:190) followed by the live detail.
  State carries `cdnLabel = "Nexus Unleashed"` (LC:66) but the page ignores it. The base URL and host are never
  sent to the page (the state message has no such field, LL:364-392).
- `HideCdnHost(text)` replaces the CDN host name, case-insensitively, by `Nexus Unleashed CDN` (LC:71-72).
  Applied at exactly: manifest-failure toast (LL:520), install-failure message (LL:593), download-retry label
  (HM:187). `SourceName` supplies `the Nexus Unleashed CDN` for dialogs (LL:615-617).
- SOURCE GAP: other texts that could embed the host are NOT scrubbed: the generic command-failure toast
  `<cmd> failed: <message>` (LL:204), the Proton download failure (GitHub only, so harmless), any
  `Result.Message` from `InstallService` other than the caught-exception path. Recommendation for Rust: run
  EVERY string that reaches the screen (toasts, progress labels, dialog text) through the scrubber once, at
  the single point where messages are posted; also scrub the base URL, not only the host. This is stricter
  than the C#, never weaker, and satisfies PLAN.md item 4 ("its raw address never reaches the screen").
- A user-entered custom source host is shown on purpose (`SourceName`, LL:617).

---------------------------------------------------------------------------------------------------

## 6. Source modes, language, server, look, settings persistence

### 6.1 Source modes and their display (IX:424-432, 663-678; LL:236-250)
| Mode (`sourceMode`) | Meaning | Radio | Extra row |
|---|---|---|---|
| `cdn` (default; also any unknown value, LC:86) | the Nexus Unleashed CDN | first radio on when mode is neither `custom` nor `mirror` | title `Nexus Unleashed CDN`, pill, subtitle `Downloads the game data (about 17.7 GB), resumes if interrupted`, then the glowing tag row |
| `custom` | another https mirror folder with a `manifest.json` | second radio | text field (placeholder `https://…/wildstar-16042/`), enabled only in this mode |
| `mirror` | a mirror folder on this computer, nothing downloaded | third radio | subtitle = `mirrorNote` (`Not set`, `Folder is missing`, ...); path box = `mirrorRoot` or `No folder chosen.`; button `Choose mirror folder…` |

Page behaviour: clicking a radio row applies the mode immediately (optimistic), sends `setSourceMode`, and
for `custom` focuses the field (IX:672). The custom field sends `setSourceUrl` on `change` and on `blur`
(IX:666-667). The page's value for the field is overwritten by state unless the field has focus (IX:748).
Backend `setSourceMode` (LL:236-250): value is trimmed and de-quoted (`Trim().Trim('"')`) then normalized;
`cdn` while `!CdnAvailable` (a const true, LC:60) toasts `The Nexus Unleashed CDN is not serving right now.`
and re-pushes state; otherwise save, push, and probe with `force` when the mode is `cdn`.
Backend `setSourceUrl` (LL:254-257): save `value.Trim()` only; no push, no validation (validation happens at
Install time).

### 6.2 Languages
`en`, `de`, `fr` only (LC:80-84: trimmed, de-quoted, lower-cased; anything else -> `en`). Page: select with
`English` / `Deutsch` / `Français` (IX:447-451). `setLanguage` saves and does not push state (LL:230-234); the
page already shows the choice. The value is the `/lang` token (3.2).

### 6.3 Server (the address Play connects to)
Page (IX:550-574): panel with a text field (placeholder `localhost or play.example.com`, max length 253).
Saves on Enter (then blur) and on blur, only if non-empty and different from the last saved value; Escape
restores. Sends `setHost <value>`; shows `Play connects to <value>` in the subtitle and `Saved.` for 2.5 s.
Empty input restores the saved value. Backend (LL:259-268): `NormalizeHost(value)`; a null host -> toast the
problem and push state (which resets the field); else save, toast `Server set to <host>.` only if the
normalized host differs from the trimmed input, push state. `NormalizeHost` (LC:195-223): trim, strip quotes;
if it starts with `{` parse JSON and take the first of `Hostname, HostName, hostname, Host, host, Address,
address` that is a string (JSON error -> `That is not a server address or a server-list entry.`); a pasted
absolute URL (contains `://`) reduces to `host` or `host:port` (port only if not the scheme default); then
empty -> `Enter a server address.`; longer than 253 -> `That address is too long.`; any character outside
ASCII letters/digits/`.`/`-`/`:`/`[`/`]` -> `"<text>" is not a server address (only letters, digits, '.', '-' and ':' are allowed).`
(the message omits `[` `]` though they are allowed). Same function is used for the saved host on load (LC:155-160).

### 6.4 Look (Nexus / Bezgelor)
`look` is `bezgelor` or anything-else-means `nexus` (LC:22). Menu: a select `Nexus Unleashed` / `Bezgelor`
(IX:465-468); subtitle `<Nexus Unleashed|Bezgelor> logo and icon` (IX:589). On change the page swaps the
logo immediately (IX:577-590): `logo-nexus.png` (width 322 px) or `logo-bezgelor.png` (width 300 px, class
`bezgelor`), alt text `Nexus Unleashed`/`Bezgelor`, and sends `setLook`. Backend (LL:290-295): normalize,
save, `LookChanged()`, push state. `LookChanged()` (LL:138-145): on the GTK thread `window.SetLook(look)` (sets
the window icon from asset `<look>-256.png`, GW:105-116); then, when a window exists, rewrites the desktop entry
for the new look (errors ignored) (section 8). Assets (for reuse in Rust): `web/logo-nexus.png`,
`web/logo-bezgelor.png`, `web/bg.jpg`; icons `NexusUnleashed.Launcher.Linux/assets/{nexus,bezgelor}-{16,32,48,64,128,256}.png`
(12 files). The Windows C# window icon comes from the exe's associated icon (MF:57, `app.ico`); the C#
Windows `setLook` only saves and pushes (MF:431-435).

### 6.5 App menu
Linux only. See section 8. Command `setAppMenu` (LL:297-307): `AppMenu = (value equals "true", case-insensitive)`;
save; `DesktopEntry.Ensure(look, AppMenu)`; toast `Nexus Unleashed is in your app menu.` or
`Nexus Unleashed is out of your app menu.`; any exception -> toast `App menu: <message>`; always `PushState()`.

### 6.6 What each command persists and pushes (settings persistence on each change)

| Command | Saves | Pushes state | Toast |
|---|---|---|---|
| `setLanguage` | `Language` | no | no |
| `setSourceMode` | `SourceMode` (unless refused) | yes | refusal only |
| `setSourceUrl` | `CustomSourceUrl` | no | no |
| `setHost` | `Host` | yes (also on refusal) | see 6.3 |
| `setProton` | `ProtonPath` | yes | yes (7.6) |
| `setLook` | `Look` | yes | no |
| `setAppMenu` | `AppMenu` | yes | yes |
| `pickGameDir` | `GameDirectory` | yes | maybe |
| `pickMirror` | `MirrorRoot` | yes | yes |
| `install` | `GameDirectory` (at confirm) | yes (twice+) | yes |
| `downloadProton` (success, picked from menu) | `ProtonPath` = downloaded folder | yes | yes |

`Save()` writes the whole JSON, indented (LC:225-229); every change writes immediately; there is no debounce.

---------------------------------------------------------------------------------------------------

## 7. Proton management (Linux only; none of it exists in the Windows build)

### 7.1 Where Protons are found (`FindProtons`, LL:836-875)
Roots, scanned in this order, immediate subdirectories only (LL:841-851):
1. `<data>/protons` (`ProtonDownloads.Root`, PD:36; note calling `Root` creates the folder, side effect)
2. `~/.local/share/Steam/compatibilitytools.d`
3. `/usr/share/steam/compatibilitytools.d`
4. `~/.local/share/Steam/steamapps/common` (Valve's own Proton versions)

A subdirectory counts when it contains a file named `proton` (`IsProton`, LL:830). Unreadable roots are
skipped silently. Duplicates removed. NOT searched: `~/.steam/root`, Flatpak Steam, `$STEAM_EXTRA_COMPAT_TOOLS_PATHS`.
For each build: name = folder name; `version` file (if present) `"<unix timestamp> <name>"`: the first token
parsed as the sort stamp (0 if unparsable/missing), the rest is the version name (LL:856-865).
Label: `name (version)` when a version name exists and differs from the folder name (case-insensitive), else
`name`; then ` — system` appended if the path starts with `/usr/`, else ` — downloaded` if it is under
`<data>/protons/` (em dash, spaces on both sides) (LL:867-871). Sorted by stamp descending, then label
ascending, ordinal ignore-case (LL:874). The list is recomputed (disk scan) on every `PushState` (LL:387, 386).

### 7.2 Menu data sent to the page
State fields `protonPath` (saved choice, `""` = automatic), `protonActive` (folder name only, no label, of
`ResolveProton`, `""` if none), `protonOptions` = array of `{path, label}`, `protonReleases` = array of
`{tag, mb}` for releases NOT yet installed (or the field `null` before the list was fetched),
`protonReleasesNote` = text (LL:385-391). `mb` = `Size / 1048576` integer division.
Page rendering (IX:622-660): the Proton row is hidden until `protonOptions` is an array; select entries:
`Automatic` (+ ` — <protonActive>` when known) with value `""`; one option per build (value = path, text =
label); then, if releases or a note exist, an option group `Download GE-Proton` with a disabled option for the
note and `<tag> (<mb> MB download)` options with value `download:<tag>`. Subtitle: `Play uses <protonActive>` or
`No Proton found`. Selecting a `download:` entry resets the select to the current choice, sends
`downloadProton <tag>` and closes the menu (IX:612-619); any other choice sends `setProton <value>`. The
list is rebuilt only when options/active/releases/note changed; the selection is restored from `protonPath`
(IX:625-658).

### 7.3 Choosing the Proton (`ResolveProton`, LL:816-826)
- Saved choice non-blank: valid only if `<choice>/proton` exists, returned as is; else null (NOT falling back
  to automatic; Play then reports the choice as gone, 3.5.1).
- Automatic: the first entry of the sorted list that lives under `<data>/protons/` (newest downloaded);
  else the build whose folder name is exactly `Proton-CachyOS Latest`; else the first (newest) entry; else null.

### 7.4 Listing GE-Proton releases (`ProtonDownloads.ListAsync`, PD:39-72)
- API: `GET https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=20`, header
  `Accept: application/vnd.github+json`, `User-Agent: NexusUnleashedLauncher/1.0` ("GitHub's API refuses
  requests without a User-Agent. A generic name: nothing about the player", PD:30-31). No token. 20 s timeout
  for the whole call (PD:41-45). Non-success status -> exception.
- Keep an entry when: not `draft`, not `prerelease`, `tag_name` starts with `GE-Proton` and contains only ASCII
  letters/digits/`-`/`.`/`_` (PD:52-55, 152). Then candidate folder names in order `<tag>-x86_64`, then `<tag>`:
  the first candidate that has BOTH an asset `<folder>.tar.gz` and an asset `<folder>.sha512sum` is used; both
  `browser_download_url`s must be `https` on host exactly `github.com` or the entry is dropped (PD:57-69).
  `Release(tag, folder, tarUrl, shaUrl, size = tar asset size)`; `Installed` = `<data>/protons/<folder>/proton` exists (PD:20-23).
  Order = the API's (newest first).
- When the menu is opened (`listProtonReleases`, sent whenever the Proton panel is toggled open, IX:609) the
  backend fetches once: if `protonReleases != null` or a listing is running, nothing happens (LL:734). It sets
  note `Looking for GE-Proton releases…`, pushes, fetches in the background, then clears the note on success or
  sets `Could not list GE-Proton releases: <message>` on failure, and pushes again (LL:732-745). After a
  failure the list stays null so the next menu open retries.

### 7.5 Downloading (`StartProtonDownload`, LL:752-787; `InstallAsync`, PD:78-147)
- `downloadProton <tag>` (LL:288) -> `StartProtonDownload(tag, thenPlay:false)`. Play with no Proton ->
  `(null, thenPlay:true)` (newest release, LL:664, 767-768).
- Returns silently if `installing`. Sets `installing`, new token, `PushState`, posts
  `{progress, phase "proton", percent 0.0, label "Getting GE-Proton…"}` (label `No Proton found: getting GE-Proton…` when
  `thenPlay`) (LL:755-759).
- Release lookup: the cached list or a fresh `ListAsync(ct)` (LL:766); `tag == null` -> first element; else the
  element with that tag. Missing -> error `No GE-Proton release was found.` / `<tag> is not in the release list.`
  (LL:770).
- `InstallAsync`: already installed -> return it (PD:82). Else work dir `<data>/protons/.download-<tag>`
  (recreated, PD:84-86), then:
  1. checksum file: `GET <shaUrl>` as text (no explicit timeout: the client has an infinite timeout, PD:29),
     first whitespace-separated token lower-cased must be 128 chars else `The release's checksum file could not be read.` (PD:90-92).
  2. tarball: `GET <tarUrl>` (redirects followed by default), streamed in 1 MiB reads into
     `<work>/<folder>.tar.gz` while computing SHA-512; progress at most every 250 ms:
     `percent = done * 90 / total` (0 if total unknown), label `Downloading <tag>: <done MiB> of <max(total,done) MiB> MB`
     with integer division by 1048576 (PD:96-116). Mismatch -> `<tag> failed its checksum check, so it was not used. Try again.` (PD:117-119).
  3. progress 92 `Unpacking <tag>…`; run the system `tar` with arguments `-xzf <tarball> -C <work>/x --no-same-owner`,
     stderr captured; non-zero exit -> `Unpacking failed: <stderr trimmed>` (PD:124-134). `<work>/x/<folder>/proton`
     must exist else `<tag> did not contain a Proton.` (PD:136-138). Move `<work>/x/<folder>` to
     `<data>/protons/<folder>`; progress 100 `<tag> is ready.` (PD:139-141).
  4. `finally`: delete the work dir, errors ignored (PD:143-146).
  SOURCE QUIRK: on cancel the running `tar` child is not killed (the token only cancels the wait, PD:131-132).
  The Rust version should kill the child on cancel.
  Rust note: the system `tar` is a hard requirement of the C# (README: "tar and setsid"); a pure-Rust
  `tar`+`flate2` extraction that preserves symlinks and the executable bit is acceptable if it refuses members
  that would land outside the folder (the comment's stated reason for using `tar`, PD:122-123).
- Completion (LL:773-786): success and not `thenPlay`: `cfg.ProtonPath = <dir>` saved (so the menu pick
  becomes the chosen Proton) and toast `<tag> downloaded. Play will use it.`; success with `thenPlay`: no config
  change ("stays on Automatic, which prefers it", LL:750) and toast `<tag> downloaded.`, then `Play()` runs
  again automatically. Cancel: `Proton download cancelled.` Other failure: `Proton download failed: <message>`.
  Then `installing=false`, token disposed, toast, `PushState()`. (Note the spelling: "cancelled" here,
  "canceled" for installs.)

### 7.6 Picking and deleting
- `setProton <path or "">` (LL:270-285): non-blank value must be one of the currently found builds else toast
  `That Proton is no longer there. Pick another one.` + push state. Else save `ProtonPath` (blank = Automatic),
  then toast `Proton: automatic (<active folder name or "none found">).` or `Proton: <folder name>. Play will use it.`; push.
- **Deleting a Proton: NOT IN SOURCE.** There is no delete command, button, or code path anywhere in LL, PD or
  the page. (The task brief lists "deleting"; the C# has none. Do not invent it; if wanted, it is a new
  feature needing an owner decision. The only deletion is the temp work dir, PD:143-146.)

---------------------------------------------------------------------------------------------------

## 8. Desktop entry and icons (`DesktopEntry`, DE:1-103), Linux only

Purpose (DE:3-15): on Wayland the taskbar finds the icon through a desktop entry named after the window's
app id (`nexus-unleashed`); without it a generic icon shows. So the launcher keeps the entry up to date on
every start.

- App id constant `nexus-unleashed` (GW:20). Entry file `~/.local/share/applications/nexus-unleashed.desktop`
  (DE:23). Icons `~/.local/share/icons/hicolor/<s>x<s>/apps/nexus-unleashed-<look>.png` for sizes 16, 32, 48,
  64, 128, 256 and looks `nexus`, `bezgelor` (DE:19-24). `~` = the user profile directory.
- `Ensure(look, inMenu)` (DE:27-61):
  1. For all 12 icon combos: the PNG comes from the embedded `assets/<look>-<size>.png` (missing asset ->
     skipped); written only when the file is missing or its bytes differ (DE:31-41). If any icon changed, the
     modification time of `~/.local/share/icons/hicolor` is set to now (hicolor "notices new icons by its
     folder's time") (DE:42-43).
  2. Entry text exactly (each line ends `\n`, DE:45-56):
     ```
     [Desktop Entry]
     Type=Application
     Name=Nexus Unleashed
     Comment=Install and play WildStar
     Exec="<exe path with \ -> \\ and " -> \">"
     Path=<directory of the exe>
     Icon=nexus-unleashed-<nexus|bezgelor>
     StartupWMClass=nexus-unleashed
     Categories=Game;
     Terminal=false
     NoDisplay=true        <- only when NOT in the app menu
     ```
     `<exe path>` = the launcher's own path (`Environment.ProcessPath`, error `The launcher's own path is unknown.`
     if unknown). `Icon` uses the NORMALIZED look. SOURCE GAP: only `\` and `"` are escaped; `%`, `$`, backtick
     are not (desktop-entry spec requires more). Rust should escape them properly; for normal install paths the
     result is identical.
  3. If the file exists with identical text and no icon changed: stop. Else create the directory, write the
     file, and `RefreshDesktop()` (DE:57-60).
- `RefreshDesktop()` (DE:69-93): runs, in background with output discarded, in order: `kbuildsycoca6`, then
  `kbuildsycoca5`, then `update-desktop-database <applications dir>`. After `kbuildsycoca6` starts successfully
  the loop stops (`break`, DE:89), so KDE 6 runs only that one; if `kbuildsycoca6` is not installed
  (`Win32Exception` swallowed, DE:91), it tries `kbuildsycoca5` (no stop) and then `update-desktop-database`.
  Reason: KDE reads entries from its KSycoca cache and the taskbar only switched after `kbuildsycoca6` ran
  (tested 16 Dec 2026, DE:63-66). Never blocks and never fails the launcher.
- `Remove()` (DE:95-102): deletes the entry file, all 12 look icons, and the legacy icons
  `nexus-unleashed.png` for each size ("the first version of this"). Missing files are fine (`File.Delete`).
  It does not refresh the desktop cache and does not touch the hicolor folder time.
- Callers: window start (always, hidden unless `AppMenu`) (LL:118); look change when a window exists (LL:144);
  `setAppMenu` (LL:302); the two CLI flags (LL:68, 77). "Look-dependent" = the `Icon=` name and which PNG set
  the window icon uses.
- Page: the App menu row is shown only if state has a boolean `appMenu` (IX:595-600); click sends
  `setAppMenu` with the opposite of the current value (IX:594); subtitle `In your app menu. Click to remove it`
  / `Add Nexus Unleashed to your app menu`.
- Windows build: none of this exists (the C# Windows state has no `appMenu`).

---------------------------------------------------------------------------------------------------

## 9. Window behaviour

### 9.1 Linux window (`GtkWindow`, GTK 3 + WebKitGTK 4.1; the Rust native window must match the behaviour, not the toolkit)

- App identity: program name `nexus-unleashed` and application name `Nexus Unleashed` (GW:35-36). **The
  window's Wayland app id / X11 WM_CLASS must be `nexus-unleashed`** so the taskbar matches the desktop entry
  (`StartupWMClass`).
- Title `Nexus Unleashed` (GW:45). Size **1024 x 708** (`Width=1024`, `Height=686+22`; the page's frame is
  686 px high and 22 px more let the logo hang below it, GW:21, 46). **Not resizable** (GW:47). Created
  centred on screen (`GTK_WIN_POS_CENTER`, GW:69).
- Frameless and transparent: no decorations; on KDE Wayland an empty, hidden custom titlebar widget is set
  first so GTK stays client-side and KWin draws no title bar (GW:49-54). When the compositor supports an alpha
  visual the window is transparent (so the page's 12 px rounded corners show) and GTK's own shadow/border/margin
  is removed with CSS `window, decoration { background: transparent; box-shadow: none; border: none; margin: 0; border-radius: 12px; }` (GW:56-68).
  Rust: undecorated, per-pixel alpha window with the 12 px rounded frame drawn by the UI.
- Content: the page's `.win` is 1024 px wide with a 54 px title bar, a 556 px art area, a 74 px bottom bar and a
  1 px border (IX:19-22, 49, 62), the logo overhanging the bottom edge by 23 px (IX:214). Background colour
  beneath is transparent (GW:78-79).
- Drag: a mouse press in the page's title strip (left button; not on the minimize/close buttons, the open menu
  or tab elements, IX:509-514) sends `drag`; the window then calls `begin_move_drag` with the **last left-button
  press's root coordinates and timestamp** recorded by `OnPress` (GW:130-139, 154-157). Only left button
  (button 1).
- Minimize: `gtk_window_iconify` (GW:158). Close button: the page sends `close` to the backend and to the
  window; the window sets `closing`, hides itself immediately, and arms a 20 s backstop that quits the main loop
  anyway (GW:159-165, 221-227). The backend meanwhile gets `close` and ends the loop sooner via the exit signal.
- Alt+F4 / window manager close (`delete-event`): same as the close button: tell the page/backend `close`, hide,
  20 s backstop; the event is consumed (returns true) (GW:71, 211-219).
- Window icon: asset `<look>-256.png` via GdkPixbuf (GW:105-116); set at creation and on every Look change.
- Folder chooser (GTK native): title from the request (default `Choose a folder`), action select-folder,
  accept label `_Select`, cancel label `_Cancel`, create-folder button on, start folder only if it exists;
  accept returns the absolute path (GW:179-191). Cancel -> no path.
- Confirm dialog: modal GTK message dialog, question icon, OK/Cancel; markup `<b>title</b>\n\n<text>` with
  both escaped, title default `Confirm`; result `ok = (response == OK)` (GW:192-201).
- Web-only behaviours that do not carry over: right-click menu is suppressed unless env `NU_DEVTOOLS=1` (which
  also enables WebKit developer tools) (GW:81-85); JavaScript cannot open windows (GW:83); navigation away from
  the page's own origin is refused and http(s) targets open in the desktop browser (GW:229-241). The page
  contains no links, so the last one is dormant.
- DPI: handled by GTK (scale factor); the page is laid out in CSS pixels. No explicit code. Rust: honour the
  display scale factor; design size 1024 x 708 logical px.
- Threading: all GTK calls on the thread that runs the loop; other threads queue work with `g_idle_add`
  (GW:11-12, 95-100). Rust: UI thread owns the window; backend jobs send messages to it.

### 9.2 Windows window (`MainForm`, MF:22-101; relevant to the Rust Windows build)
- Borderless form, centre screen, `AutoScaleMode.Dpi`, client size **1024 x (684 + 24) = 1024 x 708** (MF:27-29,
  58-62), back colour `#141519` (MF:31, 62), double-buffered. The 24 px "ledge" under the 684 px frame is the
  footer colour so the cog/logo seems to hang off the bottom.
- Rounded corners: a window `Region` with radius `round(12 * DeviceDpi / 96) * 2` diameter arcs on all four
  corners, re-applied on `Shown` and `DpiChanged` (MF:84-101). The comment says a layered/TransparencyKey
  window is avoided because it makes WebView2 stop receiving input (MF:22-26); with a native renderer the
  Rust build can use per-pixel alpha instead (equivalent look).
- Title/icon: `Nexus Unleashed Launcher`; icon from the exe (MF:56-57).
- Drag: `ReleaseCapture` + `SendMessage(WM_NCLBUTTONDOWN, HTCAPTION)` (MF:795-799). Minimize: `WindowState =
  Minimized` (MF:423). Close: `Close()` (MF:424).
- WebView2 particulars (profile folder, missing-runtime dialog, virtual host `app.nexus`, no-store cache,
  context menu/zoom/accelerator keys disabled, DevTools left ON, MF:103-331) have no equivalent in a native
  renderer; keep only the intent: no context menu, no zoom, no browser accelerator keys.

---------------------------------------------------------------------------------------------------

## 10. The bridge protocol (page <-> backend): the contract the native UI must reproduce

Transport in C#: WebSocket text frames carrying one JSON object each (BB). The Rust build has no web view, so
the transport disappears; what must be kept is the **message set, payloads, ordering and which side effects
follow**. The native UI must (a) emit exactly the commands of 10.2 with the same values on the same user
actions (10.5), and (b) render exactly the state/progress/toast/host messages of 10.3. It is recommended to
keep the same message types as Rust enums so the headless `--install` test mode and the UI share one backend.

### 10.1 Envelope
- Page -> backend: `{"cmd": "<name>"}` or `{"cmd": "<name>", "value": "<string>"}`. The page always sends the
  value as a **string** (`String(value)`, IX:505; `__nuSend`, BB:407-409). The backend reads `value` with
  `JsonElement.ToString()`: for a string that is the raw text, for any other JSON kind its JSON text; missing ->
  null (LL:197-198). Booleans therefore arrive as `"true"` / `"false"`.
- Backend -> page: `{"type": "state"|"progress"|"toast"|"host", ...}` (LL:321-323, 364-392, 586, 759).
- Messages are broadcast to every connected page; messages sent while no page is connected are dropped (no
  buffer, BB:65-72). Not an issue for a single native window.

### 10.2 Commands the backend accepts (`Dispatch`, LL:209-317)
Commands run **one at a time from a FIFO queue in the order sent** (LL:19-22 doc, 189-207). Exceptions: `close`
and `hostReply` skip the queue (LL:157-170). A command that throws is reported as toast
`<cmd or "A message"> failed: <message>` (LL:201-205). Unknown command -> toast `"<cmd>" is not part of the Linux launcher.` (LL:313-315).

| `cmd` | `value` | Effect |
|---|---|---|
| `__connected` (internal, queued by the bridge when a page connects, LL:177-183) | none | `PushState()`; fire a non-forced CDN probe; first time only: toast the not-writable notice if `!Portable.IsPortable` (LL:213-222). In Rust: run once when the window is ready. |
| `close` | none | set exit signal -> quit (LL:224, 157-161) |
| `drag`, `minimize` | none | ignored by the backend (the window handles them, LL:225) |
| `pickGameDir` | none | 4.5 |
| `pickMirror` | none | 4.5 |
| `setLanguage` | `en`/`de`/`fr` (anything else -> en) | 6.2 |
| `setSourceMode` | `cdn`/`custom`/`mirror` | 6.1 |
| `probeCdn` | none | non-forced CDN probe (5.2) |
| `setSourceUrl` | text | 6.1 |
| `setHost` | text | 6.3 |
| `setProton` | folder path, or `""` | 7.6 |
| `listProtonReleases` | none | 7.4 |
| `downloadProton` | release tag, e.g. `GE-Proton11-19` | 7.5 (value trimmed) |
| `setLook` | `nexus`/`bezgelor` | 6.4 |
| `setAppMenu` | `"true"`/`"false"` | 6.5 |
| `install` | none | 4.4 |
| `cancelInstall` | none | `installCts?.Cancel()` (no toast; the running job reports `Install canceled.`) |
| `play` | none | 3 |
| `hostReply` (window -> backend, never sent by the UI proper) | JSON text of a reply object | completes the pending dialog request whose `id` matches (LL:162-170) |
| `backendGone` (page -> window only, on WebSocket close, BB:390) | none | window ignores it (GW:141-171 has no branch for it) |

Command-name list for the Windows C# (MF:417-489): `drag, minimize, close, pickGameDir, setLook, setHost, pickMirror,
setLanguage, setSourceMode, setSourceUrl, install, cancelInstall, play` (see 10.6 for the differences).

### 10.3 Messages the backend sends

#### `state` (full snapshot; `PushState`, LL:360-393). Every field, in the order sent:

| Field | Type | Value |
|---|---|---|
| `type` | string | `"state"` |
| `gameDirectory` | string or null | `cfg.GameDirectory` |
| `clientFound` | bool | `FindClientBinary(gameDirectory) != null` |
| `installing` | bool | the shared flag (install OR Proton download) |
| `host` | string | `cfg.Host` |
| `sourceMode` | string | normalized `cdn`/`custom`/`mirror` |
| `customSourceUrl` | string | `cfg.CustomSourceUrl` |
| `language` | string | `cfg.Language` |
| `look` | string | normalized `nexus`/`bezgelor` |
| `appMenu` | bool | `cfg.AppMenu` (its presence makes the page show the App menu row) |
| `mirrorRoot` | string | `cfg.MirrorRoot` |
| `mirrorReady` | bool | MirrorState ready (page ignores it) |
| `mirrorNote` | string | MirrorState note |
| `cdnAvailable` | bool | const true |
| `cdnLabel` | string | `Nexus Unleashed` (page ignores it) |
| `cdnStatus` | string | `checking` / `live` / `offline` |
| `cdnMs` | number | ms of the last successful probe |
| `cdnDetail` | string | detail text (5.3) |
| `sourceProblem` | string or null | `cfg.SourceProblem()` (page ignores it) |
| `protonPath` | string | saved choice, `""` = automatic |
| `protonActive` | string | folder name of the resolved Proton or `""` |
| `protonOptions` | array of `{path, label}` | 7.1 (its presence makes the page show the Proton row) |
| `protonReleases` | array of `{tag, mb}` or null | not-installed releases, null until fetched |
| `protonReleasesNote` | string | `""`, `Looking for GE-Proton releases…`, or the failure text |

Fields the page actually reads: all except `mirrorReady`, `cdnLabel`, `sourceProblem` (IX:733-776). A native
UI may keep these three for parity; they carry information worth surfacing (`sourceProblem` could drive the
Install button's tooltip) but doing so is a change, not parity.

`PushState` call sites (so the UI refreshes at the same moments): on connect (LL:214); `setSourceMode` (refusal
and success, LL:242, 247); `setHost` (LL:262, 266); `setProton` (LL:276, 284); `setLook` (LL:294); `setAppMenu`
(LL:306); `pickGameDir`/`pickMirror` (LL:466, 478); install start and end (LL:584, 604); CDN probe start and end
(LL:410, 440); Proton listing start and end (LL:737, 743); Proton download start and end (LL:758, 784). NOT
pushed by `setLanguage`, `setSourceUrl`.

#### `progress`
`{"type":"progress","phase":<string>,"percent":<number 0-100>,"label":<string>}` (LL:586, 759, 773). Phases in
use: `prepare`, `download`, `compile`, `done`, `proton`. Texts in 4.3 and 7.5. Rate: installer side throttles at
250 ms per file; Proton download at 250 ms.

#### `toast`
`{"type":"toast","text":<string>}` (LL:323). The page shows it centred at the top (64 px from the top, max 70%
width, 12.5 px text, rounded dark box), fades in/out in 0.2 s, stays 4.2 s, a new toast replaces the current
one and restarts the 4.2 s timer (IX:218-222, 778-784).

#### `host` (backend -> window; dialogs only the native window can show)
`{"type":"host","id":"<32 hex>","op":"pickFolder","title":<string>,"start":<string>}` and
`{"type":"host","id":..., "op":"confirm","title":<string>,"text":<string>}` (LL:326-356). The reply is the
command `hostReply` with `value` = JSON text of `{"id":<same id>,"path":<string>}` (pick, accepted),
`{"id":...}` (pick, cancelled), `{"id":...,"ok":true|false}` (confirm), or `{"id":...,"error":"unknown request <op>"}`
(GW:173-207). The backend waits at most 30 minutes, or until exit, and treats a timeout as cancel (LL:339-341).
Rust: replace by direct, awaited native dialogs with the same titles, start folders, button labels and results.
`pickFolder` returns the path only when the value is a JSON string (LL:347-349).

### 10.4 Queue and re-entrancy rules to preserve
- One command at a time, FIFO; a long `install` *command* (dialogs, manifest fetch) holds the queue until the
  background job is launched (then it returns, LL:589-606), so settings and Cancel stay responsive during the
  actual download/compile.
- `close` is honoured immediately even while a dialog is open (LL:155-161).
- Dialog replies are matched by id and complete immediately (LL:162-170).
- `installing` guards both installs and Proton downloads (LL:486, 754); a second `install`/`downloadProton`
  while busy is silently ignored.

### 10.5 What the page does on each user action (so the native UI sends the same commands)
All handlers: IX:508-785.

| UI element | Action | Sends |
|---|---|---|
| title strip (not on buttons/menu) | left mouse down | `drag` |
| `–` button | click | `minimize` |
| `✕` button | click | `close` |
| main button | click | `cancelInstall` (mode cancel), `play` (mode play), `install` (otherwise) |
| gear button right of main button | click | none: toggles the menu (folds all sub-panels when toggled) |
| click anywhere outside the menu | click | none: closes the menu and folds all sub-panels (IX:524-536) |
| menu row `Game Directory` | click | `pickGameDir` (and opens its small panel showing the path and status) |
| menu row `Source` | click | toggles the Source panel; when it opens: `probeCdn` |
| CDN option / Custom option / Local mirror option | click | `setSourceMode cdn` / `custom` / `mirror` |
| custom URL field | change or blur | `setSourceUrl <text>` |
| `Choose mirror folder…` button | click | `pickMirror` (menu stays open) |
| menu row `Install a client` | click | closes the menu, then `install` |
| menu row `Language` | click | toggles the panel; select change -> `setLanguage <code>` |
| menu row `Server` | click | toggles the panel, focuses and selects the field; saving -> `setHost <text>` (6.3) |
| menu row `Proton` (Linux) | click | toggles the panel; when it opens: `listProtonReleases` |
| Proton select | change | `setProton <path or "">`, or `downloadProton <tag>` for `download:<tag>` entries (then closes menu) |
| menu row `Look` | click | toggles the panel; select change -> `setLook <nexus|bezgelor>` |
| menu row `App menu` (Linux) | click | `setAppMenu true/false` (opposite of current) |

Menu geometry/behaviour: 216 px wide, anchored 18 px from the window's right edge and 86 px above the bottom
(above the Play button), max height `window height - 140 px` with its own scrolling, 5 px padding, dark panel
(IX:96-101). Menu row order top to bottom: Game Directory (+ panel), Source (+ panel), Install a client,
Language (+ panel), Server (+ panel), Proton (+ panel; Linux, hidden until state), Look (+ panel), App menu
(Linux, hidden until state) (IX:416-472). Row titles and subtitles: `Game Directory` / `Where WildStar is installed`;
`Source` / `Where Install downloads the game`; `Install a client` / `Compile a fresh copy into a folder you choose`;
`Language` / `What the client starts in`; `Server` / `Where Play connects` (later `Play connects to <host>`);
`Proton` / `What Play runs the game with`; `Look` / `Logo and icon`; `App menu` / `Add Nexus Unleashed to your app menu`.
Game Directory panel: path text (`No folder selected.` if none; shown in the panel, `No install selected.` is the
initial markup only, IX:419) and status line: no client and a directory set -> `Status: empty folder — hit Install to download the client here` (accent blue, `Install` bold);
client found -> `Status: client found — ready to Play` (green); no directory -> empty (IX:763-769). Note this
text still says "download" although Install may be from a local mirror.
The sub-panels only expand when their row is clicked; Source/Proton panels do not auto-close the menu.
The visual specification (colours, fonts, sizes) is a different spec; the sizes above are repeated only
because they affect behaviour (menu must fit the window).

Dead code in the page (no markup or never triggered; ignore): tab strip `.ttabs/.ttab` and `.page` switching
CSS, account dialog `.acct`, "Server & Tools" panel CSS `.pnl/.tabs/.srvbar/.grid/.log/.tools...`, `.tag`,
`.sb.export`, toggles `.tg` (IX:24-35, 224-404). The only `#titlebar` content is the two window buttons
(IX:409-411).

### 10.6 Where the Windows C# differs (do NOT copy these into Rust; listed so nobody does)
- `pickGameDir` toast: `No client here yet — hit Install to download WildStar into this folder.` (MF:510) vs
  Linux `... put WildStar into this folder.` (LL:465).
- `setSourceMode` (MF:460-473): `value != "custom" && !CdnAvailable` -> `The Nexus Unleashed CDN is not serving yet.`;
  stores only `custom` or `cdn` (so `mirror` degrades to `cdn`!). Linux accepts `mirror` (LL:236-250).
- `StartInstall` (MF:635-730): local mirror only (no HTTP source, no probe, no cache); folder dialog; space check
  `free > 0 && free < 15 GiB` -> `Only <free GiB integer> GB free on that drive. A full install is about 14 GB.`;
  confirm `Compile a fresh client into:\n\n<dir>\n\nFrom mirror:\n<MirrorRoot>\n\nThis writes about 13.6 GB and takes a few minutes.`
  (MessageBox OK/Cancel, title `Install`); mirror notes use `\` separators; no-mirror toast `No mirror set. Cog → Source → Choose mirror folder.`.
- Windows `state` has only: `type, gameDirectory, clientFound, installing, host, sourceMode, customSourceUrl, language, look,
  mirrorRoot, mirrorReady, mirrorNote, cdnAvailable, cdnLabel, sourceProblem` (MF:741-758): no `appMenu`, no `cdn*` live
  fields, no Proton fields. The page copes by hiding those rows.
- Unknown command toast `"<cmd>" is not part of this launcher.` (MF:486).
- `close` in the Windows C# closes the form (MF:424).
The Rust Windows build: use LL's behaviour for everything shared, omit Proton and App menu (page hides them
automatically when the fields are absent; the native UI should hide them by `cfg(target_os)`).

### 10.7 Transport details (for completeness; not to be reproduced unless the overseer keeps `--bridge`)
BB: loopback TCP listener on 127.0.0.1 with an OS-chosen port (BB:37, 59-60); URL
`http://127.0.0.1:<port>/<128-bit lowercase-hex token>/index.html` (BB:44-46); only GET; the Host header must
equal `127.0.0.1:<port>` (else 403) (BB:108-113); the path must start with `/<token>/` (else 404) (BB:115-120); the
WebSocket is at `<token>/ws`, requires `Upgrade: websocket`, a key, and an Origin that is absent or
`http://127.0.0.1:<port>` (else 400) (BB:126-136); `bridge.js` is generated and injected as the first script in
`<head>` of `index.html` (BB:139-170, 366-412); responses carry `Cache-Control: no-store`,
`X-Content-Type-Options: nosniff`, `Connection: close` (BB:206-210); max header 32 KiB, max message 16 MiB
(BB:34-35); ping answered with pong; a close frame ends the session; page count changes call back into the
backend (BB:251-298). Assets served from the embedded `web/` set only, exact-name lookup (WA:24-82), with
content types in WA:49-65. The injected script defines `window.chrome.webview` (`postMessage`,
`addEventListener('message')`) and `window.__nuSend(cmd, value)`, routes `drag`/`minimize` to the native window
only (never to the backend), sends `close` to both, and forwards `{type:"host"}` messages to the native window
instead of the page (BB:366-412).

---------------------------------------------------------------------------------------------------

## 11. Complete catalog of user-visible texts owned by this spec

Toasts (Linux launcher unless marked):
- `This folder is not writable, so settings are stored at <root>.` (once, first connection, LL:220)
- `<cmd or A message> failed: <message>` (LL:204)
- `"<cmd>" is not part of the Linux launcher.` (LL:314)
- `The Nexus Unleashed CDN is not serving right now.` (LL:241)
- `Server set to <host>.` (LL:265) and the NormalizeHost problems (6.3)
- `That Proton is no longer there. Pick another one.` (LL:274)
- `Proton: automatic (<name or none found>).` / `Proton: <name>. Play will use it.` (LL:281-283)
- `Nexus Unleashed is in your app menu.` / `Nexus Unleashed is out of your app menu.` / `App menu: <message>` (LL:303-305)
- `No client here yet — hit Install to put WildStar into this folder.` (LL:465)
- `Mirror set. Install will compile from it.` / `That folder is not usable as a mirror: <note>.` (LL:479)
- `<problem> (Cog → Source)` (LL:492); the problem texts are in 4.4 step 2
- `No mirror folder set. Cog → Source → Choose mirror folder.` / `Mirror at <root> cannot be used: <note>. Cog → Source to change it.` (LL:500-502)
- `Could not reach the download source <name>: <message>` (LL:520)
- `<dir> already contains a client. Choose an empty folder — this would overwrite it.` (LL:531)
- `Only <x> GB free on that drive; this needs about <y> GB.` (LL:544); `Only <x> GB free beside the launcher; the download needs <y> GB there.` (LL:550)
- `Mirror at <root> could not be opened: <message>` (LL:576)
- `<install result message>[ The downloaded game data was removed to free space.]` (LL:603)
- `No client found. Open the cog → Game Directory to pick an install, or Install one.` (LL:651)
- `The chosen Proton (<name>) is gone. Cog → Proton to pick another.` (LL:658)
- `This launcher was built without its game starter. Rebuild it with build.sh.` (LL:686)
- `Launching WildStar through <proton name> → <host>…` (LL:721); Windows `Launching WildStar → <host>…` (MF:542)
- `Could not launch the client: <message>` (LL:725; MF:546)
- `<tag> downloaded.` / `<tag> downloaded. Play will use it.` / `Proton download cancelled.` / `Proton download failed: <message>` (LL:775-778)
- Proton listing note texts (7.4).

Dialog texts: folder pickers (4.5, 4.4 step 5), confirm `Install` (4.4 step 8). Progress texts: 4.3, 7.5.
Console texts: 1.1, 1.2. Log texts: 3.5.3, 3.6.

Characters used in the strings and which must be reproduced exactly (Unicode): `…` U+2026, `—` U+2014,
`→` U+2192, `·` U+00B7. Font must be able to draw them.

---------------------------------------------------------------------------------------------------

## 12. Other platform behaviour found

### 12.1 Single instance
None. No lock file, no mutex, no check in LL, MF, PR. Two launchers can run side by side (each with its own
bridge on its own port) and both write the same `config.json` (last writer wins, no merging). Parity = none.
NOT IN SOURCE whether the owner wants a guard; flagged only.

### 12.2 Logging
No general log. Files: `<data>/logs/proton.txt` (3.5.3, grows forever, no rotation) and
`<data>/runtime/launch.log` (3.6, grows forever). Console output only in the CLI modes (1.1, 1.2) and the
three startup errors (stderr). Per-command errors go to the toast, not a file.

### 12.3 Crash and error handling
- No global exception handler (Linux or Windows): an unhandled exception on a non-command thread ends the
  process with .NET's default crash output. Command handlers are wrapped (LL:196-205; MF:407-414) and become toasts.
- The install background job catches everything and always resets `installing` (LL:589-605). The Proton job
  does too, except that code after the catch (the `Toast`/`PushState`/`Play()` tail) is outside any guard
  (LL:780-785).
- Config load failure never stops start-up (LC:140-183, other spec).
- "Said, not swallowed" is the stated rule (LL:203; MF:402-406): every failure surfaces as a toast.

### 12.4 Environment variables read by the launcher itself
Only `NU_DEVTOOLS` (GW:81, window debug) and, through .NET, `XDG_DATA_HOME` for the fallback data dir. Everything
else the launcher exports is for Proton (3.5.2). The Rust build need not keep `NU_DEVTOOLS`.

### 12.5 External programs the Linux launcher runs
`setsid`, `/bin/sh`, `<proton>/proton` (play); `tar` (Proton unpack); `kbuildsycoca6`, `kbuildsycoca5`,
`update-desktop-database` (desktop refresh). README adds: system GTK 3 + WebKitGTK 4.1 and a Vulkan driver
(README, "What a player needs"); the Rust build drops the web-view requirement.

### 12.6 Network endpoints touched by this spec's code
CDN `manifest.json` probe (5), mirror downloads (installer spec), GitHub releases API and github.com release
assets (7.4/7.5). All use `User-Agent: NexusUnleashedLauncher/1.0` (LL:398; PD:31; HM:58). No telemetry or
other endpoints exist in LL/PD/DE/GW.

### 12.7 Privacy-relevant facts
- The game command line, Proton path and Windows path are written to `proton.txt` (`=== ...` header, LL:718); it
  contains the player's Linux paths. Never ship `data/` (README says so).
- The Windows path form `Z:` + full Linux path appears in the same header.
- The build refuses to embed the build machine's username (build.sh:28, README): the embedded starter and
  assets must not contain the author's paths. The Rust build must keep that property.

---------------------------------------------------------------------------------------------------

## 13. Test hints derived from the above (for whoever writes the Rust tests)

1. Argument list: unit test that Play builds exactly the 12 tokens of 3.2 for each language/host, and the
   joined string equals MF:539's format.
2. Helper contract: `--launch` with a stand-in client (a tiny Windows test exe) must observe a command line
   whose first characters are `/auth` (not the exe path); check under Wine or Proton (overseer-run, one real
   launch, per PLAN.md check 4).
3. Proton spawn: a fake `proton` script that records `argv` and the environment: expect `setsid`, the `sh -c`
   wrapper, `run <starter> --launch Z:\...`, `STEAM_COMPAT_DATA_PATH`, `STEAM_COMPAT_CLIENT_INSTALL_PATH`, `NU_LOG`;
   the launcher process killed afterwards must not take the fake Proton down.
4. Probe: local stand-in server returning (a) a valid manifest, (b) 403, (c) invalid JSON, (d) a hang >8 s,
   (e) closed port; expected `live/offline` and detail strings of 5.3; 20 s reuse gate; `force` bypass.
5. Proton list: a fake releases JSON with drafts, prereleases, missing sha512sum, a non-github URL, an
   `x86_64` and a plain asset; expected filtering and order (7.4). Checksum mismatch must leave no folder and no
   `.download-*` directory.
6. Desktop entry: golden-file test of the generated text for both looks and `inMenu` true/false, using a
   scratch `HOME`; second call must be a no-op (no icon rewrite, no refresh).
7. HideCdnHost: feed every toast/progress/dialog path an error containing the CDN host and assert it never
   appears (use the stricter rule of 5.5).
8. State machine: table-driven test for the button mode (4.2) and for `installing` being shared by install
   and Proton download.
