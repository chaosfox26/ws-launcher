# SPEC-A: core logic of the Nexus Unleashed launcher (config, install, mirror, index/archive)

Written 16 Dec 2026 from the C# sources (read-only specification). Every statement carries a reference
`[file:line]`. Aliases (all paths relative to the `launcher-linux/` folder of the project):

| Alias | Folder |
|---|---|
| `L/`  | `src/Tools/NexusUnleashed.Launcher/` (shared + Windows code) |
| `LL/` | `src/Tools/NexusUnleashed.Launcher.Linux/` (Linux UI and install flow) |
| `V/`  | `src/vendor/NexusUnleashed.Archive/` (index/archive reader) |
| `CDN/`| `cdn/` (manifest.json, make-layout.py, make-manifest.py, layouts/ for DE and FR) |
| `MIR/`| `../restored/realm-portable/CDN/Mirror/` (real local mirror, read only, FROZEN) |

Conventions: "C#:" means what the C# does. "RUST:" is a requirement or recommendation for the rewrite. A statement
marked **AMBIGUOUS** or **FINDING** is explained in section 11. All integers on disk are little endian. "hash" is
SHA-1 (20 bytes) unless it says SHA-256. Hex is always lower case.

Which C# UI is the spec? There are two install flows. `L/MainForm.cs:635-730` (Windows) is an older, local-mirror-only
flow (no CDN, 15 GiB check only). `LL/LinuxLauncher.cs:484-642` (Linux) is a superset (CDN, custom URL, local mirror,
resume, cache). PLAN.md wants one behavior on both platforms, so this document specifies the Linux flow and notes
the Windows differences in 8.9. `InstallService`/`HttpMirrorSource`/`LauncherConfig`/`Portable`/`ClientLocator` are
shared by both builds.

---------------------------------------------------------------------------------------------------------------

## 1. Constants

| Name | Value | Ref |
|---|---|---|
| DefaultHost | `bezgelor.com` | `L/LauncherConfig.cs:14` |
| CdnAvailable | `true` | `L/LauncherConfig.cs:60` |
| CdnBaseUrl | `https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/` (trailing `/`) | `L/LauncherConfig.cs:63` |
| CdnLabel | `Nexus Unleashed` | `L/LauncherConfig.cs:66` |
| CdnHost | `d17s00zad4zt3s.cloudfront.net` | `L/LauncherConfig.cs:67` |
| HideCdnHost replacement | `Nexus Unleashed CDN`, ordinal case-insensitive replace of CdnHost; `null` stays `null` | `L/LauncherConfig.cs:71-72` |
| Client names | `WildStar64.exe`, `WildStar32.exe` (this order) | `L/ClientLocator.cs:23` |
| Client subfolders searched | `Client64`, `Client` (this order) | `L/ClientLocator.cs:43` |
| HTTP User-Agent (installer and CDN probe) | `NexusUnleashedLauncher/1.0` | `L/HttpMirrorSource.cs:58`, `LL/LinuxLauncher.cs:398` |
| Manifest name | `manifest.json` | `L/HttpMirrorSource.cs:26` |
| Pack name | `blocks.pack` | `L/HttpMirrorSource.cs:27` |
| Mirror generation folder | `16042` (ctor default `gen`) | `L/InstallService.cs:131` |
| Game server ports | none in the launcher: host only, passed as `/auth <host>` etc. (no port added) | `LL/LinuxLauncher.cs:673-677` |
| `/realmDataCenterId` | `9` ; `/SettingsKey` `WildStar` | `LL/LinuxLauncher.cs:676`, `L/MainForm.cs:539` |

There are no other hard-coded ports or hosts in the core. (Proton/GE-Proton download URLs are in `LL/ProtonDownloads.cs`, out of scope here.)

---------------------------------------------------------------------------------------------------------------

## 2. config.json (LauncherConfig)

### 2.1 Location

`<DataDir>/config.json`, where `DataDir = Portable.Root` (section 3) [`L/LauncherConfig.cs:118-120`]. Created by `Portable.Path`
(creates the parent directory) [`L/Portable.cs:31-40`]; `Save` also does `Directory.CreateDirectory(DataDir)` [`L/LauncherConfig.cs:227`].

### 2.2 Schema

JSON object, **property names exactly as below (PascalCase), matched case-SENSITIVELY** (System.Text.Json default;
no `PropertyNameCaseInsensitive` is set for the config) [`L/LauncherConfig.cs:122`, `:146`]. Serialized order = declaration order.
Unknown properties are ignored on read and dropped on the next write.

| JSON name | Type | Default when missing/new | Notes | Ref |
|---|---|---|---|---|
| `GameDirectory` | string or null | `null`, then seeded (2.5) | install/play folder; written as `null` if unknown | `:11` |
| `Host` | string | `"bezgelor.com"` | normalized on load (2.4) | `:14-16` |
| `Language` | string | `"en"` | only `en`/`de`/`fr` after load | `:17` |
| `Look` | string | `"nexus"` | `"nexus"` or `"bezgelor"`; NOT normalized on load, normalized on use/set (`NormalizeLook`: `== "bezgelor"` ? `"bezgelor"` : `"nexus"`) | `:20-22` |
| `AppMenu` | bool | `false` | Linux only meaning (desktop-entry visibility) | `:25` |
| `ProtonPath` | string | `""` | Linux only; empty = automatic | `:30` |
| `ProtonPrefix` | string | `""` | Linux only; empty = `<DataDir>/proton` | `:33`, `LL/LinuxLauncher.cs:668-670` |
| `MirrorRoot` | string | `<exe dir>/mirror` (see 2.6) | local mirror folder | `:47` |
| `SourceMode` | string | `"cdn"` | `cdn`/`custom`/`mirror`; NOT normalized on load, normalized on use | `:75` |
| `CustomSourceUrl` | string | `""` | trimmed on set, not validated until install | `:76`, `LL/LinuxLauncher.cs:254-257` |

`const` members (DefaultHost, CdnAvailable, CdnBaseUrl, CdnLabel, CdnHost) and statics are NOT serialized.
All four Linux/Windows fields are written by both builds (one shared class).

Example (synthetic values) of what `Save` writes: 2-space indent (`WriteIndented`) [`L/LauncherConfig.cs:122`], UTF-8 without BOM, no trailing newline, `\n` line endings:

```
{
  "GameDirectory": "/games/wildstar",
  "Host": "bezgelor.com",
  "Language": "en",
  "Look": "nexus",
  "AppMenu": false,
  "ProtonPath": "",
  "ProtonPrefix": "",
  "MirrorRoot": "/opt/nu/mirror",
  "SourceMode": "cdn",
  "CustomSourceUrl": ""
}
```

C# escapes non-ASCII and `< > & ' +` in strings as `\uXXXX` (default JavaScriptEncoder). RUST: either is accepted by both readers; raw UTF-8 is fine. A real
file from a 16 Dec 2026 run has exactly these 10 keys in this order (checked: keys of `dist/data/config.json`).

### 2.3 Load algorithm (`LauncherConfig.Load`, once at launcher start) [`L/LauncherConfig.cs:140-183`, `LL/LinuxLauncher.cs:25`]

1. If `config.json` exists: read all text (BOM stripped by `File.ReadAllText`), deserialize.
   - Parse errors, wrong JSON types (e.g. `"Host": 5`, `"AppMenu": null`), comments, trailing commas, an empty file => exception => step 4 (the catch-all at `:167-170`).
   - A document that is the literal `null` => `cfg == null` => step 4.
   - Missing property => the default above. A string property explicitly `null` => stays `null` (C# string is nullable). RUST: treat null as "null-equivalent":
     `Host` null => fixed by 3 below to the default; `Language` null => `"en"`; `GameDirectory` null/blank => seeded; `Look` null => acts as `nexus`;
     `SourceMode` null => acts as `cdn`; `CustomSourceUrl`/`ProtonPath`/`ProtonPrefix` null => acts as `""`; `MirrorRoot` null => "Not set" in the mirror check [`LL/LinuxLauncher.cs:446`].
2. If `GameDirectory` is null/whitespace => `ClientLocator.ClientFolderDefault()` (2.5) (may stay `null`) [`:150-151`].
3. `(savedHost,_) = NormalizeHost(cfg.Host)`; `savedLang = NormalizeLanguage(cfg.Language)`. If `savedHost != cfg.Host || savedLang != cfg.Language` (ordinal string compare, null-safe):
   `cfg.Host = savedHost ?? DefaultHost; cfg.Language = savedLang;` then `Save()` inside try/catch that swallows everything [`:155-162`]. So a saved
   `"Language": "EN"` becomes `en` and the file is rewritten; a saved invalid host becomes `bezgelor.com`; a saved host with surrounding spaces/quotes/a pasted URL is corrected to its host[:port]. `Look`, `SourceMode` are left as saved.
4. Otherwise (file missing, corrupt, `null` document): `seeded = new LauncherConfig { GameDirectory = ClientFolderDefault() }`; `(host,lang) = ClientLocator.LauncherDefaults()`;
   if `host` is non-blank, `seeded.Host = host` (**not** run through NormalizeHost here; the next Load will normalize it); if `lang` is non-blank, `seeded.Language = NormalizeLanguage(lang)` [`:172-175`].
   Then `Save()` (swallowing errors) so the file exists after a first run [`:180`]. Return `seeded`.
5. **A corrupt or `null` config file is overwritten with the defaults on the spot, with no backup** [`:167-182`]. RUST: matching this is acceptable; a safer deviation (rename the bad file to `config.json.bad` before writing) is allowed and recommended, but must still yield defaults.

`Save` = `CreateDirectory(DataDir)` then `WriteAllText(path, json)` (not atomic) [`:225-229`]. Errors propagate to the caller; the UI command loop turns them into a toast `"<cmd> failed: <message>"` [`LL/LinuxLauncher.cs:201-205`]. RUST: write to a temp file and rename is fine.

### 2.4 Normalizers

**NormalizeLanguage(lang)** [`:80-84`]: `l = (lang ?? "").Trim().Trim('"').ToLowerInvariant()`; return `l` if it is `"de"` or `"fr"`, else `"en"`. (Trim = Unicode whitespace.)

**NormalizeSourceMode(mode)** [`:86`]: `"custom"` or `"mirror"` (case-sensitive, no trimming) stay; anything else (including `null`, `"CDN"`, `"Mirror"`) => `"cdn"`.

**NormalizeLook** [`:22`]: see 2.2.

**NormalizeHost(input) -> (Host, Problem)** [`:195-223`]:
1. `text = (input ?? "").Trim().Trim('"').Trim()`.
2. If `text` starts with `{`: parse it as JSON (strict `JsonDocument.Parse`). On parse failure return `(null, "That is not a server address or a server-list entry.")` [`:210`]. Otherwise try the keys, in this order,
   `Hostname, HostName, hostname, Host, host, Address, address`; the first one present with JSON type String sets `text = value.Trim()` (no quote stripping) and stops [`:203-208`]. If none matches, `text` stays the JSON text and fails step 5.
3. URL pasted whole: if `Uri.TryCreate(text, Absolute)` succeeds, `uri.Host.Length > 0`, **and** `text` contains `"://"`: `text = uri.IsDefaultPort ? uri.Host : uri.Host + ":" + uri.Port` [`:214-215`]. (.NET `Uri.Host` is lower-cased, IPv6 keeps its brackets; "default port" = the scheme's default, e.g. 80 for http, 443 for https; with no explicit port on an unknown scheme it is also "default". Path, query and user-info are dropped.)
4. `text.Length == 0` => `(null, "Enter a server address.")`; `text.Length > 253` => `(null, "That address is too long.")` [`:217-218`] (length in UTF-16 units).
5. Every char must be ASCII letter/digit or one of `. - : [ ]`; otherwise `(null, "\"<text>\" is not a server address (only letters, digits, '.', '-' and ':' are allowed).")` [`:219-221`]. (No underscore, no `/`, no space, no non-ASCII. Case is kept. No port-range or structure check: `"a:b:c"` and `":"` pass.)
6. Return `(text, null)`.

Setting the host in the UI: `(host,problem)=NormalizeHost(value)`; if `host==null` toast `problem`, re-push state, change nothing; else `cfg.Host=host; Save()`; if `host != (value ?? "").Trim()` toast `"Server set to <host>."` [`LL/LinuxLauncher.cs:259-268`].

### 2.5 ClientConnector seed file (read only, never written)

`ReadConfig` looks for the first existing of [`L/ClientLocator.cs:90-95`]:
1. `<exe dir>/ClientConnector/config.json`
2. `<ApplicationData>/NexusUnleashed/ClientConnector/config.json` (`%APPDATA%` on Windows; `$XDG_CONFIG_HOME` or `~/.config` on Linux)

It parses it as JSON and reads top-level string properties (case-SENSITIVE): `ClientPath` => GameDirectory seed [`:65-68`]; `HostName` and `Language` => host/language seed [`:73-81`]. Any exception (missing file, bad JSON, a property that is not a string) => `default` (null/null) [`:104-106`]. Used only to seed (2.3 steps 2 and 4).

### 2.6 MirrorRoot default

`<AppContext.BaseDirectory>/mirror` [`L/LauncherConfig.cs:47`]; the comment [`:38-46`] explains why there is no machine-specific path and no fallback. `AppContext.BaseDirectory` = directory of the running executable (single-file app; trailing separator; **AMBIGUOUS** whether symlinks are resolved: RUST should use `current_exe()`'s directory, symlinks resolved). The value is saved into config.json at first run, so a copied folder keeps the OLD absolute path (existing behavior).

### 2.7 Source modes, mirror URL, problems

- `MirrorUrl()` [`:89-94`]: mode `cdn` => `CdnBaseUrl`; mode `custom` and `IsHttpUrl(CustomSourceUrl)` => `CustomSourceUrl.Trim()` (as typed, **no `/` added here**); everything else (incl. `mirror`, bad custom URL) => `null`. `null` means "local mirror" to the install flow [`LL/LinuxLauncher.cs:488-489`].
- `IsHttpUrl(u)` [`:96-97`]: `Uri.TryCreate((u ?? "").Trim(), Absolute)` and scheme is `http` or `https`.
- `SourceProblem()` (null = OK) [`:100-114`], mode normalized first:
  - `cdn` => `null` (because `CdnAvailable` is true; else `"The Nexus Unleashed CDN is not serving right now. Pick another source."`).
  - `mirror` => `null` (the local folder is checked separately, 8.1).
  - `custom`: `url=(CustomSourceUrl ?? "").Trim()`; empty => `"Enter a mirror address under Source first."`; starts with `magnet:` (ignore case) or ends with `.torrent` (ignore case) => `"Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json."`; not `IsHttpUrl` => `"The custom source must be an http:// or https:// address."`; else `null`.
- UI setters [`LL/LinuxLauncher.cs:230-257`]: `setLanguage` => `NormalizeLanguage`, Save (no toast); `setSourceMode` => `NormalizeSourceMode(value.Trim().Trim('"'))`; if `cdn` and not `CdnAvailable` toast and keep; else save, push state, and if `cdn` force a CDN probe (10.3); `setSourceUrl` => `Trim()`, Save, no validation; `setLook` => `NormalizeLook(value.Trim())`, Save [`:290-295`]; `pickGameDir` sets `GameDirectory` to the chosen folder (any folder, no check) and toasts `"No client here yet — hit Install to put WildStar into this folder."` if `FindClientBinary` is null [`:456-467`]; `pickMirror` sets `MirrorRoot` even if unusable and toasts `"Mirror set. Install will compile from it."` or `"That folder is not usable as a mirror: <note>."` [`:469-480`].

---------------------------------------------------------------------------------------------------------------

## 3. Portable (data folder)

[`L/Portable.cs`] `Root` is resolved once (lazy) [`:25`, `:42-58`]:
1. `beside = <exe dir>/data` [`:44`]. `IsWritable(beside)`: `CreateDirectory(beside)`, write an empty file `beside/.writable`, delete it; any exception => not writable [`:64-80`]. Writable => `IsPortable = true`, Root = `beside` [`:46-50`].
2. Else `IsPortable = false`, Root = `<LocalApplicationData>/NexusUnleashed/Launcher` [`:55-57`] (`%LOCALAPPDATA%\NexusUnleashed\Launcher`; Linux `$XDG_DATA_HOME` or `~/.local/share` + `/NexusUnleashed/Launcher`). The directory is created lazily by `Path()`/`Save`.
3. `Path(parts...)` = join(Root, parts...) and `CreateDirectory(parent of the result)`; the last component itself is never created [`:31-40`]. Examples used: `Path("config.json")`, `Path("cache","mirror-<id>")` (creates `cache/`), `Path("logs","proton.txt")`, `Path("proton",".keep")`.
4. When `IsPortable` is false the UI toasts once per launch: `"This folder is not writable, so settings are stored at <Root>."` [`LL/LinuxLauncher.cs:216-221`].

The Linux headless bridge prints `"Nexus Unleashed: serving the interface on 127.0.0.1:<port>; settings in <Root>"` [`LL/LinuxLauncher.cs:132`] (UI spec, not core).

---------------------------------------------------------------------------------------------------------------

## 4. ClientLocator.FindClientBinary(gameDirectory) [`L/ClientLocator.cs:32-60`]

1. Null/blank path or directory does not exist => `null` [`:34-35`].
2. For `name` in [`WildStar64.exe`, `WildStar32.exe`]: return `<dir>/<name>` if the file exists; else for `sub` in [`Client64`, `Client`] return `<dir>/<sub>/<name>` if it exists [`:37-49`]. (So WildStar64 is preferred over WildStar32 at every depth.)
3. Fallback: first file from `EnumerateFiles(dir, "WildStar*.exe", AllDirectories)` whose file name equals (case-insensitive) one of the two names; any exception => `null` [`:51-59`]. Pattern casing is platform default (case-sensitive on Linux), so the installed `Wildstar.exe` (lower-case s, written to the game root) is never the client. RUST: match names case-insensitively on all platforms is acceptable, but `Wildstar.exe` must still not count (it is not in the name list).
4. "Already contains a client" (8.4) and the post-install check (6.9) both use this function; the recursive step 3 means a client anywhere below the chosen folder counts.

---------------------------------------------------------------------------------------------------------------

## 5. Program.cs modes (the Windows-side `NexusUnleashed Launcher.exe`)

[`L/Program.cs`] arguments are checked in this order; the first that matches wins:

| Mode | Match | Behavior | Ref |
|---|---|---|---|
| `--verify-config` | `args[0]=="--verify-config"` | attach to parent console; run the first-run self test (below); exit code = its return | `:21-26` |
| `--compile <mirrorRoot> <gameDir> [host] [lang]` | `args.Length>=3 && args[0]=="--compile"` | `LocalMirrorSource(args[1])`, `InstallAsync(mirror, args[2], host=args[3] ?? "127.0.0.1", lang=args[4] ?? "en", progress, CancellationToken.None)`; progress line `"  [{Percent,5:F0}%] {Phase,-8} {Label}"`; finally prints `"COMPILE OK: <message>"` or `"COMPILE FAILED: <message>"`. The process exit code is always 0 (exit code never set); an exception from the install is NOT caught (crash) | `:29-36` |
| `--launch <exe> <args...>` | `args.Length>=2 && args[0]=="--launch"` | `commandLine = string.Join(' ', args[2..])` (plain join, NO quoting, no program-name token); `ExitCode = LaunchClient(args[1], commandLine, wait:true)`; no window | `:38-48` |
| `--bridge <file>` | `args.Length>=2` | UI bridge mode (UI spec) | `:51-53` |
| otherwise | | opens the GUI | `:55-59` |

The Linux binary has its own entry [`LL/LinuxLauncher.cs:52-88`]: no args => window; `--bridge <file>` => headless UI server; `--install-desktop-entry` / `--remove-desktop-entry`; anything else prints a 3-line usage to stderr and returns exit code 2.

### 5.1 `--launch` in detail (`MainForm.LaunchClient`) [`L/MainForm.cs:556-598`]

- Win32 `CreateProcessW(applicationName = binary, commandLine = <the joined string>, no security attrs, inheritHandles=false, flags=0, env=null, cwd = directory of binary)`. Failure => `Win32Exception(GetLastError)` thrown from Main (unhandled crash, nonzero exit). RUST: print the error to stderr and exit non-zero (1).
- The command line given by Play is exactly: `/auth <host> /authNc <host> /lang <lang> /patcher <host> /SettingsKey WildStar /realmDataCenterId 9` [`L/MainForm.cs:539`, `LL/LinuxLauncher.cs:673-677`], i.e. the client's raw command line **begins with `/auth`** (this is why Proton needs this Windows helper: `[LL/LinuxLauncher.cs:679-683]`, `[L/Program.cs:38-42]`).
- `wait:true` loop [`:563-594`]: poll `WaitForSingleObject(process, 500 ms)` until it returns 0 (exited). Each iteration `now = process owns a visible top-level window` (`EnumWindows` + `IsWindowVisible`, minimized counts) [`:618-628`]. If `now` then `hadWindow=true, goneMs=0`; else if `hadWindow` then `goneMs += 500` and when `goneMs >= 5000`: log, `TerminateProcess(process, 0)`, wait up to 5000 ms, leave the loop. Rationale: under Proton the client can outlive its own Exit (window gone, music still playing) [`:565-567`].
- Exit code: `GetExitCodeProcess` => `int` (unchecked cast) => the helper's own exit code [`:592`, `L/Program.cs:47`]. Handles closed at the end.
- Log `launch.log` beside the helper exe (`<AppContext.BaseDirectory>/launch.log`; under Proton that is `data/runtime/launch.log`), append only, CRLF line endings, line format `HH:mm:ss +<elapsed seconds, 1 decimal>s <message>` with messages `started pid <pid>`, `window shown`, `no window` (printed only when the visibility state changes), `window gone 5 s: ending the client`, `client exited, code <code>`. Write errors are swallowed [`:573-577`].

### 5.2 `--verify-config` (first-run self test) [`L/ConfigFirstRunTest.cs`]

Prints `storage`, `portable`, `config before` (`present`/`absent`); if a config already exists prints a SKIPPED line and returns 2 [`:26-31`]; else calls `Load()`, checks the file now exists, `Host` and `Language` non-blank, `MirrorRoot` starts with the exe dir, and (if portable) that `Root` is under the exe dir; prints `PASS: ...` and returns 0, else `FAILED: <n> problem(s).` and returns 1 [`:79-86`]. Out of scope for the RUST port unless wanted for check 3 of PLAN.md.

---------------------------------------------------------------------------------------------------------------

## 6. InstallService (the compile algorithm) [`L/InstallService.cs`]

### 6.1 Source abstraction `IMirrorSource` [`:110-118`]

`PrepareAsync(report, ct)`; `WriteBlockToFile(hashHex, path)`; `WriteNamedIndex(name, outPath)`; `WriteLauncherExeAsync(outPath, ct)`; `HasLayout(module)`; `AssembleArchive(module, outPath)`.
Implementations: `LocalMirrorSource` (section 7) and `HttpMirrorSource` (section 8) which downloads into a cache folder and then delegates everything to a `LocalMirrorSource(cacheDir)` [`L/HttpMirrorSource.cs:132`, `:219-225`].

### 6.2 Tables [`:25-29`]

- `ArchiveModules` (module -> folder under the game dir): `ClientData`->`Patch`, `ClientDataEN`->`Patch`, `ClientDataDE`->`Patch`, `ClientDataFR`->`Patch`, `LauncherData`->`Bootstrap`. Each is rebuilt as `<gameDir>/<folder>/<module>.archive` from `layouts/<module>.layout`.
- `LooseModules`: `Client64`, `Client`, `Launcher`. Their files are written loose to `<gameDir>/<module>/<path>`.
- The install ALWAYS builds all four client data archives (EN, DE, FR and the base ClientData), regardless of `cfg.Language`; `language` is passed to `InstallAsync` but unused there [`:31-33`].

### 6.3 `InstallAsync(mirror, gameDir, host, language, report, ct)` step by step [`:31-71`]

1. `gameDir` null/whitespace => return `Result(false, "No install directory was chosen.")` [`:35-36`]. `CreateDirectory(gameDir)` [`:37`].
2. `report(prepare, 0, "Reading mirror manifest…")` [`:41`] (also for a local mirror). `await mirror.PrepareAsync(report, ct)` (HTTP: download, 8.5; local: no-op) [`:42`].
3. Create folders `Patch`, `Bootstrap`, `Client64`, `Client`, `Launcher` under `gameDir` (always, even if they stay empty) [`:44-45`].
4. Roots [`:47-50`]:
   - `WriteNamedIndex("Patch.index", <gameDir>/Patch/Patch.index)` and `WriteNamedIndex("Bootstrap.index", <gameDir>/Bootstrap/Bootstrap.index)` (7.4). **No mtime is set on these two**: they carry the install-time mtime.
   - `WriteLauncherExeAsync(<gameDir>/Wildstar.exe)` (7.5). No mtime set (a `File.Copy` keeps the source's mtime on Linux; observed, 10.4).
5. `modulesDone = 0, moduleCount = 8` (constant) [`:52`]. Process `<gameDir>/Patch/Patch.index` with folder `Patch` (per child: `report(compile, 100.0*(++modulesDone)/8, "Compiling client…")`), then `<gameDir>/Bootstrap/Bootstrap.index` with folder `Bootstrap` (label `"Compiling launcher data…"`) [`:53-56`]. With the real 16042 data there are 6 + 2 children, so the bar reaches exactly 75% after Patch and 100% after Bootstrap; the percent is not clamped in the service (the UI clamps 0..100 [`L/web/index.html:725`]).
6. `report(done, 100, "Install complete.")` [`:61`].
7. `binary = FindClientBinary(gameDir)`; `null` => `Result(false, "Compile finished but WildStar64.exe was not found.")` [`:62-64`]; else `Result(true, "Compiled a clean WildStar 16042 install. Press Play to launch against <host>.")` [`:65`].
8. `OperationCanceledException` (incl. TaskCanceled) anywhere in the try => `Result(false, "Install canceled.")` [`:67-70`]. **Any other exception propagates** to the caller.

The caller wrapper (Linux) turns an exception into `Result(false, HideCdnHost(ex.GetBaseException().Message))` [`LL/LinuxLauncher.cs:592-593`].
Nothing is cleaned up after a failure or cancel: partially written game files stay.

### 6.4 `ProcessManifestAsync(mirror, manifestPath, gameDir, folder, onModule, ct)` [`:73-103`]

`man = Archive.FromFile(manifestPath)` (parse the .index, section 9). For each file entry `child` of `man.IndexFile.GetFiles()` (enumeration order, 9.7):
1. `ct.ThrowIfCancellationRequested()` [`:78`].
2. `name = child.Path` (e.g. `ClientData.index`, flat in both roots); `hash = lower-hex(child.Hash)`; `idxOut = <gameDir>/<folder>/<name>` [`:79-81`].
3. `mirror.WriteBlockToFile(hash, idxOut)` (the module's own `.index` file is the block with that SHA-1) then `SetMTime(idxOut, child.WriteTime)` [`:82-83`].
4. `mod = name` minus a trailing `.index` (only if it ends with `.index`) [`:84`].
5. If `ArchiveModules` has `mod` AND `mirror.HasLayout(mod)`: `AssembleArchive(mod, <gameDir>/<archiveFolder>/<mod>.archive)` (7.6). No mtime is set: **the `.archive` files carry install-time mtimes** (comment `:87`: "archives are exempt from the mtime check") [`:86-87`].
6. Else if `LooseModules` contains `mod`: parse `idxOut` as an index; for **every** file entry (all levels): `p = <gameDir>/<mod>/<f.Path>`; `WriteBlockToFile(hash(f), p)`; `SetMTime(p, f.WriteTime)`. Runs with `Parallel.ForEach`, degree = processor count, honoring `ct` [`:88-98`]. Comment: the mtime MUST equal the index WriteTime or the client rejects the install [`:97`].
7. Anything else (an ArchiveModule without a layout, or an unknown module) => silently nothing more (the `.index` file was still written in step 3). E.g. a local mirror without DE/FR layouts yields `ClientDataDE.index` and no `ClientDataDE.archive` (FINDING F1).
8. `onModule()` (progress), `await Task.Yield()` [`:100-101`].

Details of what is NOT done: no size check against `UncompressedSize`/`CompressedSize`; no SHA-1 verification of written blocks; file flags (compression bits) are ignored (blocks are copied verbatim; in the real 16042 data every loose entry has flags `1`, `UncompressedSize == CompressedSize`, and SHA-1(block) == entry hash and block length == size; verified, SHA-1 and length, on all 77 entries of Launcher.index and Client64.index; Client.index was only parsed (10 files, flags 1); for ClientData.index only the existence of the loose block file was checked for the first 200 entries). RUST: copy verbatim; verifying SHA-1 of every written loose file is a recommended optional check (not required for parity).
Path rule: `f.Path` uses the OS directory separator joined by `Path.Combine` (9.5). C# does no `..`/absolute-path sanitation of index paths. RUST: **reject** (fail the install) any index path that is absolute, has a `..` component, a NUL, or (on Linux) a backslash; none occurs in the real data (checked on the 4 loose indexes).

### 6.5 `SetMTime(path, writeTime)` [`:105-106`]

`File.SetLastWriteTimeUtc(path, writeTime.UtcDateTime)` inside try/catch that **swallows every error**. `writeTime` comes from the FILETIME (9.4): full 100 ns precision is kept (.NET converts ticks to a `timespec` with nanoseconds; on NTFS it is the exact FILETIME). RUST: set mtime to exactly `unix_ns = (filetime - 116444736000000000) * 100`; on failure at least log a warning and count it; **recommended deviation**: fail the install (the client rejects wrong mtimes; the fingerprint compares whole seconds). Access time is not specified.

### 6.6 Which files get which mtime (matches `tests/fingerprint-16042.tsv` header)

| File(s) | mtime |
|---|---|
| `Patch/<Mod>.index`, `Bootstrap/<Mod>.index` (the 6 + 2 child indexes) | index WriteTime of the root entry |
| every loose file in `Client/`, `Client64/`, `Launcher/` | index WriteTime of its own entry |
| `Patch/*.archive`, `Bootstrap/LauncherData.archive` | install time (file creation) |
| `Patch/Patch.index`, `Bootstrap/Bootstrap.index` | install time |
| `Wildstar.exe` | install time if downloaded and copied by a tool that does not preserve it; with the C# `File.Copy` it carries the source file's mtime (fingerprint shows `1786447818` = mtime of the source `Wildstar.exe`) |

The fingerprint's own header says mtimes are not checked for the four "install time" classes [`tests/fingerprint-16042.tsv:3`].

### 6.7 Progress model (what the UI shows)

`Progress(Phase, Percent, Label)` [`:23`]; the UI posts it as `{type:"progress", phase, percent, label}` [`LL/LinuxLauncher.cs:586`], shows `label` (or `Working…`) left, `Phase` with the first letter upper-cased right, bar width = clamp(percent, 0, 100) [`L/web/index.html:725-731`]. Emitted sequence:

| Phase | Percent | Label | Where |
|---|---|---|---|
| `prepare` | 0 | `Reading mirror manifest…` | `InstallService.cs:41` |
| `download` | 0 | `Reading the mirror's file list…` | `HttpMirrorSource.cs:120` |
| `download` | `100*(doneBefore+have)/max(total,1)` | `Downloading <path> · <a:0.0> / <b:0.0> GB · <mbps:0> MB/s` (a = (doneBefore+have)/1e9, b = total/1e9, mbps = (have-startLen)/1048576/max(elapsed s, 0.001)); throttled to once per 250 ms except when `have >= size`; the first report of a file fires immediately | `:144-152` |
| `download` | same formula with `kept` | `Connection problem (<HideCdnHost(message)>). Retrying in <n> s…` | `:186-187` |
| `download` | `100*(doneBefore+size)/max(total,1)` | `Checking <path>…` | `:192` |
| `download` | 100 | `Download complete.` | `:131` |
| `compile` | `100*k/8`, k = 1.. per child | `Compiling client…` (6 times) then `Compiling launcher data…` (2 times) | `InstallService.cs:54,56` |
| `done` | 100 | `Install complete.` | `:61` |

Number formats: decimal point `.`; "0.0"/"0" are .NET custom formats (round half away from zero on the exact value). The headless `--compile` line uses `{Percent,5:F0}` (width 5, right aligned; `F0` of 12.5/37.5/62.5/87.5 prints 13/38/63/88 under .NET Core 3+ rounding; UNVERIFIED here, dotnet was not run) and `{Phase,-8}` (left aligned, padded to 8).

### 6.8 Cancel behavior

`cancelInstall` => `installCts.Cancel()` [`LL/LinuxLauncher.cs:310`]; also on launcher exit [`:104`]. The token is honored: between manifest children [`InstallService.cs:78`], between loose files (Parallel options) [`:92`], in every HTTP request/read/delay (8.5), and in the SHA-256 loop. It is NOT checked inside `AssembleArchive`, `WriteBlockToFile`, or while a single archive is being written (a 13 GB archive runs to completion before cancel is seen). Result text `"Install canceled."`; the `.part` files stay in the cache for resume; the pack is NOT deleted (`DeletePack` runs only on success). RUST: checking the token between layout records inside assembly is an allowed improvement.

### 6.9 Success and the pack removal

Linux flow: `r.Ok && http != null` => `http.DeletePack()` and the toast gets the suffix `" The downloaded game data was removed to free space."` [`LL/LinuxLauncher.cs:595-597`]; then `Dispose` of the source, `installing=false`, toast `r.Message + extra`, push state [`:598-604`]. A failed/cancelled install keeps the pack "to resume" [`:596`]. For a custom/CDN web install the next install after a success re-downloads the pack (pack, marker and part are all deleted, 8.7).

---------------------------------------------------------------------------------------------------------------

## 7. Local mirror: formats and `LocalMirrorSource`

### 7.1 Folder layout (`root`)

```
<root>/blocks.pack            concatenated blocks (content-addressed), 17,635,406,208 bytes for 16042
<root>/blocks.idx             index of blocks.pack (7.2)
<root>/16042/<40 hex>.bin     optional loose copy of one block (fallback), file name = lower-hex SHA-1 of the content
<root>/16042/<Name>.bin       "named pointer" files: exactly 20 raw bytes = SHA-1 of the block they name (7.4)
<root>/layouts/<Module>.layout   archive templates (7.3)
<root>/version.txt            "16042\n" (6 bytes); not read by any code (see 7.7)
<root>/mirrors.txt            0 bytes in the real mirror; not read by any code (grep over the whole source tree finds no use)
<root>/Wildstar.exe           optional launcher exe, copied to <gameDir>/Wildstar.exe if present
```

`LocalMirrorSource(root, gen="16042")` [`L/InstallService.cs:131-144`]: `layoutDir = root/layouts`. If BOTH `blocks.pack` and `blocks.idx` exist: read `blocks.idx` fully, build a map hash -> (offset,size) (later duplicate hashes overwrite earlier), and memory-map `blocks.pack` read-only. If either is missing there is no pack map and every block comes from `16042/<hash>.bin`.

UI readiness check (`MirrorState`, Linux text) [`LL/LinuxLauncher.cs:444-452`]: blank => `(false,"Not set")`; missing dir => `"Folder is missing"`; no `16042` dir => `"No 16042/ folder — this is not a mirror"`; no `layouts` dir => `"No layouts/ — archives could not be rebuilt"`; no `blocks.pack` file => `"No blocks.pack — metadata only, no file content"`; else `(true,"Ready")`. (Rust launcher, deliberate change: a folder with `blocks.pack` but no `blocks.idx` is `(false, "blocks.idx is missing, so blocks.pack cannot be used")`; see SPEC.md.)

### 7.2 blocks.idx [`L/InstallService.cs:137-140`]

No magic, no header beyond the count.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | `count` (i32 LE) |
| 4 + 32*k | 20 | block SHA-1 (raw bytes; the map key is its lower-hex) |
| 4 + 32*k + 20 | 8 | `offset` into `blocks.pack` (i64 LE) |
| 4 + 32*k + 28 | 4 | `size` in bytes (i32 LE) |

File length = `4 + 32*count`. C# does not validate this (a short file => index exception). RUST: validate `len >= 4 + 32*count` and `offset+size <= pack length`, and `size >= 0`. In the real 16042 file: `count = 197326` (`0x0302ce`), length 6,314,436 = 4 + 32*197326, entries sorted by hash ascending, all offsets 8-byte aligned, no overlaps, no zero sizes, max block 177,787,240 bytes; the last block ends at 17,635,406,207 and the pack is 17,635,406,208 bytes (1 byte of trailing alignment). The reader does not require sorting.

`GetBlock(hashHex)` [`:149-153`]: if the pack map has the hash: read `size` bytes at `offset` from the pack; else read the whole loose file `<root>/16042/<hash>.bin` (`BlockPath` `:148`); a missing loose file => `FileNotFoundException`. (When the map exists but lacks a hash, the loose file is the fallback.) RUST: stream pack ranges straight to the destination instead of buffering (largest block is 169 MiB).

### 7.3 layouts: `<root>/layouts/<Module>.layout` ("NXLY")

Reader: [`L/InstallService.cs:177-191`]; producer: `CDN/make-layout.py:1-37, 99-137`; confirmed on real files.

```
offset 0  : "NXLY"            4 bytes ASCII magic          (NOT checked by the C#: the first 16 bytes are skipped)
offset 4  : total_size  u64   size of the finished .archive in bytes   (not read by the C#)
offset 12 : ref_count   u32   number of tag-1 records                  (not read by the C#)
offset 16 : records ... until a record with tag 2 (or end of file)
record tag 0 (literal) : u8 0x00, i32 len, then `len` raw bytes copied to the output
record tag 1 (block)   : u8 0x01, 20-byte SHA-1, i32 size ; output gets the FIRST `size` bytes of that block
record tag 2 (end)     : u8 0x02
```

C# loop [`:185-190`]: read one byte `tag`; `tag == 2` or EOF (`-1`) ends; `tag == 0` literal; **any other tag value** is treated as a block record. Literal copy streams `len` bytes in 1 MiB chunks and throws `EndOfStreamException("<layoutPath> ends early")` if the layout runs out [`:188`]. A block record reads the block via `GetBlock` and writes `b[0..size)`: if the block is shorter than `size` the write throws; if longer only the prefix is written [`:189`]. Output file: `FileMode.Create` (truncate), no share, 4 MiB buffer [`:177-183`]; the output directory is created first [`:180`].
RUST (validation additions that do not change valid output): require magic `NXLY`; fail on any tag other than 0, 1, 2; fail if the literal `len < 0`; fail if a block is shorter than `size`; at the end require output length == `total_size` and number of tag-1 records == `ref_count`; hash the output? (not required).

Verified on the real files (read-only parse, whole-file scan of each layout; blocks resolved through blocks.idx, never reading blocks.pack beyond the examples in section 10):

| Layout | Layout bytes | total_size (= archive bytes) | ref_count | Records seen | In `MIR/layouts`? |
|---|---|---|---|---|---|
| `LauncherData` | 7,094 | 730,952 | 56 | 57 literals + 56 refs + end tag | yes |
| `ClientDataEN` | 3,015,806 | 1,358,879,240 | 26,515 | 26,516 + 26,515 | yes |
| `ClientData` | 12,389,160 | 13,112,843,160 | 115,003 | 115,004 + 115,003 | yes |
| `ClientDataDE` | 2,932,432 | 1,577,737,560 | 28,148 | 28,149 + 28,148 | NO (only `CDN/layouts/`, generated by `make-layout.py`) |
| `ClientDataFR` | 2,945,266 | 1,498,869,416 (= fingerprint archive size) | 28,312 | 28,313 + 28,312 | NO (only `CDN/layouts/`) |

In all five, every referenced hash exists in the real `blocks.idx`, and every record's `size` equals the idx `size` (0 mismatches). Output length == `total_size` in all five (the literal lengths plus the block sizes add up exactly). Records always alternate literal, ref, literal, ... and end with a literal followed by tag 2; the layout file ends right after the `0x02` byte (7,094 bytes for LauncherData: end tag at offset 7,093).
Real layouts only contain tag 1 for block records.

### 7.4 Named pointer files and `WriteNamedIndex` [`L/InstallService.cs:158-165`]

`<root>/16042/<namedFile>.bin` (`namedFile` = `Patch.index` or `Bootstrap.index`, so `Patch.index.bin`, `Bootstrap.index.bin`) is read WHOLE and used as the hash: exactly **20 raw bytes** (SHA-1 of the target block, not hex text). The C# does not check the length (a wrong length yields a bogus hash and a "file not found"/"not in pack" failure). RUST: require exactly 20 bytes. The block is then fetched with `GetBlock` and written (`File.WriteAllBytes`, overwrite) to `outPath` (parent created) [`:160-164`].
In the real mirror, `16042/` holds 7 pointer files: `Bootstrap.index.bin`, `Client.index.bin`, `ClientData.index.bin`, `ClientDataDE.index.bin`, `ClientDataFR.index.bin`, `Launcher.exe.bin`, `Patch.index.bin`; the installer uses only the first and last-but-one (`Bootstrap`, `Patch`). (`Launcher.exe.bin`'s target hash `f4cba6696f47d7ccb6615a6df036f8da9a6d74d5` is NOT in `blocks.idx` and has no loose file: unused; FINDING F4.)
Real example: `Patch.index.bin` = `d1e3ae442ddd61d8319c583d42732a0f4f8f513e`, and `16042/d1e3ae44...513e.bin` is 1,128 bytes with that SHA-1.

### 7.5 `WriteLauncherExeAsync` [`L/InstallService.cs:167-173`]

If `<root>/Wildstar.exe` exists: `File.Copy(src, outPath, overwrite)`; otherwise **do nothing, silently**. (In the real local mirror `MIR/` there is NO `Wildstar.exe`; the real one is one level up at `restored/realm-portable/CDN/Wildstar.exe`, 2,421,760 bytes, SHA-256 `9942866e...d297` = the manifest value. FINDING F1.) Wildstar.exe is not part of the index chain.

### 7.6 `AssembleArchive(module, outPath)` summary

`layoutPath = <root>/layouts/<module>.layout`; algorithm 7.3. `HasLayout(module)` = file `<root>/layouts/<module>.layout` exists [`:175`]. Result is the official `.archive` bytes: 'KCAP' archive container (9.8). Proven on real data: assembling `MIR/layouts/LauncherData.layout` gives 730,952 bytes with SHA-256 `e9455610e4485766097b5d54a9a4220ddf514482c86046db22b46e77d25ca7bc` = the fingerprint value for `Bootstrap/LauncherData.archive`.

### 7.7 version.txt and mirrors.txt

Not used by any code path. `version.txt` is listed in the CDN manifest (6 bytes `16042\n`, SHA-256 `7e5bab7b...7dea`), downloaded and cached like any file, never read. `mirrors.txt` is not in the manifest and never read.

---------------------------------------------------------------------------------------------------------------

## 8. Web install: HttpMirrorSource and the Linux install flow

### 8.1 StartInstall order of checks and messages (Linux) [`LL/LinuxLauncher.cs:484-606`]

(Ignored if an install is already running [`:486`].)
1. `url = cfg.MirrorUrl()`; `local = (url == null)` [`:488-489`].
2. `cfg.SourceProblem()` non-null => toast `<problem> (Cog → Source)`; stop [`:490-494`].
3. If `local`: `MirrorState(cfg.MirrorRoot)`; not ready => toast `"No mirror folder set. Cog → Source → Choose mirror folder."` (root blank) or `"Mirror at <root> cannot be used: <note>. Cog → Source to change it."`; stop [`:495-505`].
4. If not `local`: `http = new HttpMirrorSource(url, MirrorCacheDir(url))`, then `LoadManifestAsync(None)` => `(total, remaining)`. Any exception => `http.Dispose()`, toast `"Could not reach the download source <SourceName(url)>: <HideCdnHost(ex.GetBaseException().Message)>"`; stop [`:507-523`]. (This is where a bad manifest, e.g. an unsafe path, is reported before any folder question.)
5. Ask the install folder: title `"Choose the folder to install into. An empty folder is expected."`, start at `cfg.GameDirectory` if it exists; cancelled => stop [`:525-526`]. This is asked EVERY time (never silently reuses the game directory) [`L/MainForm.cs:656-662`].
6. If `FindClientBinary(dir) != null` => toast `"<dir> already contains a client. Choose an empty folder — this would overwrite it."`; stop [`:528-533`]. (Refused outright, no override.)
7. Free space (8.2). Then confirmation (8.3). Then `cfg.GameDirectory = dir; Save()` [`:566-567`], create the source (`LocalMirrorSource(cfg.MirrorRoot)` for local, else the existing `http`; creation error => toast `"Mirror at <root> could not be opened: <message>"`) [`:569-579`]; mark installing, create the cancel token; run `InstallAsync(mirror, dir, cfg.Host, cfg.Language, Report, ct)` in the background [`:581-605`].

### 8.2 Free-space rule [`:535-552`]

- `installBytes = (local ? 15 : 18) * 1024^3` (15 GiB local, 18 GiB web) [`:537`]. These are binary GiB (1 GiB = 1,073,741,824 bytes); the figures printed to the player are decimal GB (`Gb`, below), so 18 GiB prints as 19.3 GB. The C# comment says English-only local install about 13.6 GB, and CDN with DE+FR (+3.1 GB) about 16.7 GB, both in decimal GB [`:535-536`]; those estimates are too low for the real client, which is 103 files and 17,697,776,612 bytes (17.7 GB, 16.5 GiB).
- RUST (audit fixes of 17 Dec 2026): a web install still needs a fixed 18 GiB (19.3 GB). A local install needs the sizes of the archives the mirror's layouts really give plus 0.5 GiB for the loose files, the two index files and `Wildstar.exe`, and the confirm text prints that same figure (about 17 to 18 GB for a full mirror), not a fixed 13.6 GB. The sum saturates, and a manifest that claims more than 256 GiB is refused. On one drive a web install therefore needs about 37.0 GB free (19.3 GB for the game plus 17.7 GB for the download). The confirm texts below say "about 17.7 GB" where the C# said 16.7 GB.
- `free = FreeSpace(dir)`: `statvfs`/`DriveInfo.AvailableFreeSpace` (bytes available to the user) of the **nearest existing ancestor** of `dir`; any exception => `0` [`:632-642`]. A value `<= 0` DISABLES the check.
- `sameDrive` (only meaningful with `http`): both paths' nearest existing ancestors have the same mount root; any exception => `true` [`:621-630`]. RUST: compare `st_dev` (Linux) / volume root (Windows).
- `needHere = installBytes + (sameDrive ? remaining : 0)`. If `free > 0 && free < needHere` => toast `"Only <Gb(free)> GB free on that drive; this needs about <Gb(needHere)> GB."`; stop [`:538-546`].
- Else if `http != null && !sameDrive` and `FreeSpace(http.CacheDir) > 0` and `< remaining` => toast `"Only <Gb(cacheFree)> GB free beside the launcher; the download needs <Gb(remaining)> GB there."`; stop [`:547-552`].
- `Gb(bytes) = (bytes/1e9)` formatted `0.0` (decimal GB) [`:619`].
- On every stop above, `http.Dispose()` is called.

### 8.3 Confirmation [`:554-564`]

Dialog title `Install`, text `"Install WildStar into:\n\n<dir>\n\n<from>"` where `<from>` is:
- local: `"From mirror:\n<MirrorRoot>\n\nThis writes about 13.6 GB and takes a few minutes."`
- web, `remaining > 0`: `"Downloads <Gb(remaining)> GB of the <Gb(total)> GB game data from <SourceName(url)>, checks it, then builds the client (about 16.7 GB, with English, German and French). The download resumes if it is interrupted."`
- web, `remaining == 0`: `"The game data from <SourceName(url)> is already downloaded. This builds the client (about 16.7 GB, with English, German and French)."`

`SourceName(url)` [`:615-617`]: `url == CdnBaseUrl` => `"the Nexus Unleashed CDN"`; else the URL host if it parses; else the URL string. The confirm "OK" is required; anything else => `http.Dispose()`, stop. (The Windows C# text differs, 8.9.)

### 8.4 Cache folder [`:608-613`]

`MirrorCacheDir(url) = Portable.Path("cache", "mirror-" + id)` with `id` = first 12 lower-case hex chars of SHA-256 over the UTF-8 bytes of `url.Trim().TrimEnd('/')` (all trailing slashes removed, before `HttpMirrorSource` adds one). Real check: CDN `https://d17s00zad4zt3s.cloudfront.net/wildstar-16042` => `a9679fd6167e` (matches the real cache folder `data/cache/mirror-a9679fd6167e`); with the trailing slash hashed it would be `779f4e38ee88`, which is wrong. The cache holds the manifest files at their manifest paths (`blocks.idx`, `blocks.pack`, `layouts/*.layout`, `16042/*.bin`, `version.txt`, `Wildstar.exe`) plus `<file>.sha256` markers and `<file>.part` partials. The cache directory itself is created by `FetchAsync` when the first file is written.

### 8.5 HttpMirrorSource

**Constructor** [`L/HttpMirrorSource.cs:44-59`]: `url = (baseUrl ?? "").Trim()`; append `/` if it does not end with `/`; must parse as absolute `http`/`https` URI else `ArgumentException("Not an http(s) address: <baseUrl>")`. `cache = full path of cacheDir`. HTTP client: connect timeout 30 s, **no overall timeout** (infinite), no automatic decompression (no `Accept-Encoding` sent; bytes must be received raw), default redirect following, header `User-Agent: NexusUnleashedLauncher/1.0`. RUST: same; additionally a read-stall timeout (e.g. 60 s with no bytes) that surfaces as a retriable error is a recommended improvement (C# can hang forever on a stalled socket until Cancel).

**Manifest** (`LoadManifestAsync`, cached per instance) [`:64-80`]: GET `<base>manifest.json` with a 60 s linked timeout (`:69`); non-2xx => `HttpRequestException`; body decoded as text; JSON, property names **case-insensitive** [`:34`]:

```
{ "version": "16042",
  "files": [ { "path": "blocks.idx", "size": 6314436, "sha256": "<64 lowercase hex>" }, ... ] }
```
(`version` is parsed but never validated or used by the installer; the CDN probe prints it.) A real example is `CDN/manifest.json` (16 files, total 17,665,432,308 bytes; `blocks.pack` 17,635,406,208 bytes is last).
Then returns `(total, remaining)`: `total = Σ size`; `remaining = Σ over files that are not IsCached of (size - PartLength)` [`:73-79`].

**Validate** [`:82-97`] (each failure is an `InvalidDataException`, messages exact):
- `Files` null or empty => `"The mirror's manifest lists no files."`
- per file: `path` null, or fails `^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*$` (culture-invariant), or any `/`-split component equals `.` or `..` => `"The mirror's manifest has an unsafe path: <path>"` [`:32`, `:88`]. (.NET `$` also matches before a final `\n`; RUST must match strictly with no trailing newline allowed; C# accepting `"a\n"` is a bug, not a requirement.)
- `size < 0`, or `sha256` null or not `^[0-9a-f]{64}$` => `"The mirror's manifest has a bad entry for <path>."` [`:33`, `:90-91`]. (A missing `size` property deserializes to 0; missing `sha256` => bad entry.)
- duplicate path, compared case-insensitively => `"The mirror's manifest lists <path> twice."`
- required paths (case-insensitive lookup): `blocks.pack`, `blocks.idx`, `16042/Patch.index.bin`, `16042/Bootstrap.index.bin`; first missing => `"The mirror's manifest is missing <name>."` [`:94`]. Layouts, `Wildstar.exe`, `version.txt` are NOT required by the validator (a manifest without layouts passes and installs without archives; FINDING F5).

**Cache state** [`:99-116`]: `Local(f) = cache/<path with '/' -> OS separator>`. `IsCached(f)` = file exists AND its length == `size` AND `<file>.sha256` exists AND its text, trimmed, equals the manifest `sha256` (IO errors => false). The file's content is NOT re-hashed on later runs. `PartLength(f)` = length of `<file>.part` if it exists and `<= size`, else 0.

**PrepareAsync** [`:118-133`]: report `download 0 "Reading the mirror's file list…"`; load manifest; iterate files **ordered by size ascending** (stable: manifest order for ties), so the pack comes last [`:124`]; for each: cancel check; if not cached => `FetchAsync(f, done, total)`; then `done += f.Size` (also for cached files); finally report `download 100 "Download complete."` and construct `LocalMirrorSource(cache)` (this loads `blocks.idx` into memory and maps `blocks.pack`) [`:131-132`].

**FetchAsync(f, doneBefore, total)** [`:135-201`]:
1. `dest`, `part = dest + ".part"`; create dest's directory; delete `dest + ".sha256"` (if present) [`:137-139`]; if `part` exists and is longer than `size`, delete it [`:140`].
2. Loop `attempt = 0,1,2,...` [`:154`]:
   - `have = length(part)` (0 if absent). If `have == size` => leave the loop (go to verify) [`:156-157`].
   - GET `<base><path>` with `HttpCompletionOption.ResponseHeadersRead`; if `have > 0` add `Range: bytes=<have>-` [`:160-161`].
   - Status handling [`:163-165`]: if `have > 0` and status `200 OK` => the server ignored the range: `have = 0` (restart; the part will be truncated). Else if `416 Range Not Satisfiable` => delete `part` and `continue` the loop (this consumes an attempt number, no wait, no message). Then any non-2xx => `HttpRequestException` (retriable). `206` and `200` are accepted; `Content-Range` is not checked.
   - Stream the body in 1 MiB reads, appending to `part` (`FileMode.Create` if `have==0`, else `Append`) [`:167-176`]. If `have + n > size` => throw `InvalidDataException("<path> is larger on the server than the manifest says.")` (NOT retried) [`:173`]. After each chunk: `Progress(have)` (throttled, 6.7).
   - If the body ends with `have == size` => leave the loop; else throw `IOException("The connection closed early while downloading <path>.")` [`:178-179`].
   - **Retry rule** [`:181-189`]: an exception is retried only if the token is not cancelled, `attempt < 12`, and it is `HttpRequestException`, `IOException` (includes disk-full and the early-close error) or `TaskCanceledException` (timeouts), and not `InvalidDataException`. On retry: `wait = min(30, 1 << min(attempt, 5))` seconds, i.e. attempts 0..5 wait 1, 2, 4, 8, 16, 30 s and attempts 6..11 wait 30 s; report the "Connection problem" line (6.7) with the percent computed from the bytes kept in `part`; `await Delay(wait, ct)`. The `attempt` counter is **never reset** during a file, so a file survives at most 12 retries (13 tries); the 13th failure propagates the original exception. Cancel during the wait => `OperationCanceledException` => "Install canceled.".
3. Verify [`:192-200`]: report `Checking <path>…`; SHA-256 of `part` (streamed, lower hex); mismatch => delete `part`, throw `InvalidDataException("<path> downloaded but its checksum does not match the mirror's manifest, so it was discarded. Try Install again.")`; match => `File.Move(part, dest, overwrite)` then write `dest + ".sha256"` containing the 64 hex chars (no newline) [`:199-200`].
4. A manifest entry of size 0: `part` never gets created, so the SHA-256 step throws `FileNotFoundException` (C# bug; FINDING F6). RUST: create an empty file and its marker.

Errors that escape (`InvalidDataException`, exhausted retries, IO) abort the install; the UI shows `HideCdnHost(message)` (so the raw CDN host never reaches the screen) [`LL/LinuxLauncher.cs:593`].

**DeletePack()** [`:210-217`]: dispose the local source (releases the mmap), then delete `blocks.pack`, `blocks.pack.sha256`, `blocks.pack.part`, swallowing IO/permission errors. Other cached files (`blocks.idx`, layouts, pointers, `Wildstar.exe`, `version.txt`) stay.

**Delegation** [`:219-225`]: `WriteBlockToFile`, `WriteNamedIndex`, `WriteLauncherExeAsync`, `HasLayout`, `AssembleArchive` call the inner `LocalMirrorSource` (rooted at the cache folder, generation `16042`); before `PrepareAsync` completes they throw `InvalidOperationException("The mirror has not been downloaded yet.")`. Note the web path therefore reads `Wildstar.exe` from the cache root, the layouts from `cache/layouts`, the pointers from `cache/16042/`.

### 8.6 Resume semantics (summary)

A cancelled/failed install keeps `<file>.part`; the next Install (same URL => same cache folder) continues from the part's length with a `Range` request, hashes at the end, and skips fully cached files by marker. A complete part (`have == size`) with no marker goes straight to verification.

### 8.7 After success

`DeletePack` (6.9). The game folder is complete; `cfg.GameDirectory = dir` was saved BEFORE the install started (a failed install leaves it set).

### 8.8 Live CDN status probe (uses CdnBaseUrl and the manifest) [`LL/LinuxLauncher.cs:395-442`]

Separate `HttpClient`, timeout 8 s, same User-Agent. `ProbeCdnAsync(force)`: unless `force`, skip when `cdnStatus != "checking"` and the last result is under 20 s old; only one probe at a time (an interlocked flag). Sets status `checking`, pushes state, GETs `<CdnBaseUrl>manifest.json` with `Cache-Control: no-cache`, times it (ms). Non-success => `offline`, detail `HTTP <code>`. Success: parses `files[]` summing `size` and counting, reads optional `version` (`?` if absent) => status `live`, `cdnMs = elapsed ms`, detail `build <ver> · <n> files · <total/1e9:0.0> GB`. Exceptions: `TaskCanceledException` => `offline`/`no reply in 8 s`; `HttpRequestException` => `offline`/(`no internet / DNS` if name-resolution error else `cannot connect`); `JsonException` => `offline`/`bad manifest`; others => `offline`/<exception type name>. Always records the time and pushes state afterwards. Probed on page connect (non-forced), on the Source menu opening (`probeCdn`, non-forced), and forced after switching the source to `cdn` [`:215`, `:248`, `:252`]. The UI pill text: `live · <ms> ms`, `checking…`, `offline` [`L/web/index.html:733-737`]. (UI details: another spec.)

### 8.9 Windows C# differences (do not reproduce unless PLAN says so)

`L/MainForm.cs:635-730`: local mirror only; `MirrorState` messages use `16042\`, `layouts\` [`:228-230`]; free check is `free > 0 && free < 15 GiB` on the drive root only [`:683-688`] with text `"Only <free/1024^3> GB free on that drive. A full install is about 14 GB."`; confirm text `"Compile a fresh client into:\n\n<dir>\n\nFrom mirror:\n<root>\n\nThis writes about 13.6 GB and takes a few minutes."` (title `Install`, OK/Cancel) [`:690-694`]; uses `cfg.GameDirectory` as the starting folder; no HTTP source. PLAN.md says one Rust code base with the Linux (CDN-capable) behavior on both OSes.

---------------------------------------------------------------------------------------------------------------

## 9. Reading .index files (and the 'KCAP' container)

Only `.index` files are ever parsed by the installer (Patch.index, Bootstrap.index, and the four loose-module indexes). `.archive` files are only produced from layouts (7.6); the archive reader (`ArchiveFile`) is not used by the installer. Both share one container, 'KCAP'.

### 9.1 File header (568 bytes) [`V/ArchiveHeader.cs:7-44`, `V/DataHeader.cs:5-33`; size from `Marshal.SizeOf` `V/ArchiveFileBase.cs:112-119`]

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 4 | `Signature` u32 | `0x5041434B`; on disk the bytes are `4B 43 41 50` = "KCAP". Not equal => `InvalidDataException("File header value ... does not match expected ...")` [`ArchiveHeader.cs:39`] |
| 4 | 4 | `Version` u32 | written as 1; **not checked** by the reader |
| 8 | 512 | reserved | zero |
| 520 | 8 | `FileSize` u64 | total file size (not checked by the reader) |
| 528 | 8 | `Reserved` u64 | the archive writer stores "free bytes"; the reader ignores it ("Doesn't seem to matter") |
| 536 | 8 | `BlockTableOffset` u64 | file offset of the block table |
| 544 | 8 | `BlockCount` i64 | number of block-table entries |
| 552 | 8 | `RootBlockIndex` i64 | which block holds the root record |
| 560 | 8 | `ReverseSeekGuard` u64 | must be 0 (comment); **not checked** |

Any exception while reading is rewrapped as `InvalidDataException("Failed to read file <name>", inner)` [`V/ArchiveFileBase.cs:126-152`].

### 9.2 Block table [`V/ArchiveFileBase.cs:94-109`, `V/BlockInfoHeader.cs:5-17`]

`BlockCount` entries of 16 bytes at `BlockTableOffset`: `{ u64 Offset, u64 Size }` each. A block with `Size == 0` is "no data" (`GetBlockView` returns null) [`V/ArchiveFileBase.cs:80-84`]; block 0 is the empty block `(0,0)` in real files. A block's bytes are `file[Offset .. Offset+Size)`.

### 9.3 Root record [`V/RootIndexBlock.cs:5-35`, `V/ArchiveFileBase.cs:61-67`, `:126-138`]

The block `RootBlockIndex` holds: `u32 ArchiveType` (`0x41494458` = "XDIA" on disk = AIDX index; `0x41415243` = "CRAA" on disk = AARC archive) [`V/ArchiveType.cs:3-6`], `u32 Version`; if `Version == 1`: `u32 BuildNumber`; if `Version == 2`: `u32 BlockCount` (entry count of the archive data table); other versions => `InvalidDataException("Unknown file version <v> for archive type <t>")`. Then `i32 BlockIndex`. Unknown type => `InvalidOperationException("Unknown archive type: <t>")`. Index files: type AIDX, version 1, BuildNumber 16042 (`0x3EAA`), `BlockIndex` = block of the root folder. Archive files: type AARC, version 2 (see 9.8).

### 9.4 Folder block [`V/FolderEntry.cs:10-54`, `V/FolderPointer.cs`, `V/FileEntry.cs`]

The root folder is the block `BlockIndex` of the root record; its name is `""`. A folder block is:

```
i32 subdirCount
i32 fileCount
subdirCount * FolderPointer (8 bytes):  u32 NameOffset, i32 FolderBlock (block index of the child folder block)
fileCount   * FileEntry   (56 bytes)
name table: the rest of the block, starting at  dataSize = 8*subdirCount + 56*fileCount + 8
```

Names: for an item, seek to `dataSize + NameOffset` and read characters until a NUL. The C# reads them with a `BinaryReader` over UTF-8 (`ReadChar`), so names are **NUL-terminated UTF-8** (all real names are ASCII) [`:45-52`]. `NameOffset` is a byte offset into the name table. A name offset past the block => IO exception.

**FileEntry (56 bytes, `V/FileEntry.cs:8, 21-42`):**

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | `NameOffset` i32 |
| 4 | 4 | `Flags` u32: `1` File, `2` CompressedDeflate, `4` CompressedLzma [`V/ArchiveFileFlags.cs:5-10`]; real entries are `1` (loose indexes) and `1` or `5` (ClientData.index: 9,308 entries `1`, 122,091 entries `5` = LZMA, where `UncompressedSize != CompressedSize`) |
| 8 | 8 | `WriteTime` i64 = Windows FILETIME (100 ns ticks since 1601-01-01 UTC) |
| 16 | 8 | `UncompressedSize` i64 |
| 24 | 8 | `CompressedSize` i64 |
| 32 | 20 | `Hash` SHA-1 (of the stored block bytes; is the lookup key into the mirror) |
| 52 | 4 | `Reserved` u32 (observed 0) |

(The C# checks `(Flags & 1) == 1` only via a debugger break [`V/FolderEntry.cs:34-35`], which has no effect in a normal run.)
`DateTimeOffset.FromFileTime(ft)` [`:26`] throws for negative/oversized values. FILETIME => Unix: `unix_100ns = ft - 116444736000000000`; `secs = unix_100ns / 10_000_000` (floor), `nanos = (unix_100ns % 10_000_000) * 100`. Real example: `0x01D44EDD9EEAE47F` => `1537226686 s + 151,999,900 ns`.

### 9.5 Path building and enumeration order

Child path = `Path.Combine(parentPath, name)` where the root's parent path is empty (so top-level names stay bare) [`V/FolderEntry.cs:95-99`]; the OS separator is used (`/` on Linux). .NET `Path.Combine` drops the parent if `name` is rooted; ignore (real data has no such names). Folders keep their full relative path in `Name`/`Path` [`:38-42`].
Enumeration (`GetFiles()` = recursive `EnumerateChildren` filtered to files) [`V/IndexFile.cs:52-55`, `V/FolderEntry.cs:73-93`]: for each folder, FIRST all child folders in pointer order (each emitted, then its descendants depth-first), THEN the folder's own files in entry order. File order only affects processing/progress order; the set of files and their mtimes is what matters.

### 9.6 Index parse algorithm (for RUST)

1. Read the 568-byte header; check signature; read `BlockCount` entries at `BlockTableOffset` (validate they lie inside the file).
2. Read block `RootBlockIndex` => root record; require type AIDX; `Version` 1 or 2; take `BlockIndex`.
3. Recursively parse folder blocks as 9.4; collect `(relative path, flags, filetime, uncompressed size, compressed size, sha1)`.
4. Do NOT compute SHA-1 over the whole index file (the C# `IndexFile` does, [`V/IndexFile.cs:21-25`], but nothing uses it) and do not open a sibling `.archive` ([`V/Archive.cs:97-113`] opens `<name>.archive` if it exists; unused by the installer).

### 9.7 What the installer does NOT use (for completeness)

LZMA/Deflate decompression [`V/Archive.cs:55-82`] (5-byte LZMA properties then raw stream, input size `CompressedSize - 5`, output `UncompressedSize`) is never invoked by the install; compressed entries only exist in `ClientData.index`, which the installer copies as an opaque file and never opens. `FileDataEntry` [`V/FileDataEntry.cs:19-27`] (`i32 BlockIndex, 20-byte hash, i64 UncompressedSize`) is the AARC entry-table row (9.8). The Patcher/ and Http patch source in `V/Patcher/` are not used by the launcher.

### 9.8 The .archive container (produced by layouts; reference for validation)

Per `CDN/make-layout.py:1-37` (rules read off three official 16042 archives) and the reader [`V/ArchiveFile.cs:19-32`, `V/RootIndexBlock.cs`]: same 568-byte header (9.1; `Reserved`@528 = free bytes). From byte 568 to the end the file is a sequence of chunks `[i64 n][n bytes payload][i64 n]`, `n` a multiple of 16, `n > 0` used, `n < 0` free; payloads start on 16-byte boundaries. Block 0 = `(0,0)`. Root block (AARC, version 2): `u32 'AARC', u32 2, u32 entryCount, i32 entryTableBlockIndex`. Entry table: per data block `i32 blockIndex, 20-byte SHA-1, i64 storedSize` (the STORED, compressed size; "the client rejects an entry whose size is the uncompressed one"). Data blocks are the stored (compressed) bytes from the mirror, one per distinct SHA-1. The official archives and the generated DE/FR ones differ in block order and padding but are both valid. Real LauncherData.archive header: `FileSize=730952`, `Reserved=336`, `BlockTableOffset=421184`, `BlockCount=59`, `RootBlockIndex=1`, root block `43524141 02000000 38000000 02000000` (type AARC, version 2, 56 entries, table in block 2).

---------------------------------------------------------------------------------------------------------------

## 10. Worked example and test vectors (real data, read only)

All from `MIR/` (blocks.pack never read in full; only the byte ranges stated).

### 10.1 blocks.idx

```
00000000: ce 02 03 00                                   count = 0x0302ce = 197326   (file = 6,314,436 = 4 + 32*197326)
entry 0 @4:  00 00 13 fb 42 5f 17 59 8d 81 72 63 f9 a0 dd 29 2c f5 d6 07   hash 000013fb425f17598d817263f9a0dd292cf5d607
             00 00 00 00 00 00 00 00                                      offset 0
             eb 60 00 00                                                  size 0x60eb = 24811
entry 1 @36: hash 0000623a4cdc59d7e1be8bcb89195409ae661ae5, offset f0 60 00 00 00 00 00 00 = 24816, size 2e 21 00 00 = 8494
entry 197325 @6314404: hash fffffff7a6c1ba0c3deb6e79135a1f2a9e350184, offset 40 9f 26 1b 04 00 00 00 = 17635385152, size 3f 52 00 00 = 21055
```
Checks done: `blocks.pack[0 .. 24811)` is byte-identical to `16042/000013fb425f17598d817263f9a0dd292cf5d607.bin` (24,811 bytes); SHA-1 of `blocks.pack[24816 .. 24816+8494)` = `0000623a4cdc59d7e1be8bcb89195409ae661ae5`; last block ends at 17635385152 + 21055 = 17,635,406,207, pack length 17,635,406,208.

### 10.2 Pointer + Patch.index (1,128 bytes)

`16042/Patch.index.bin` = 20 bytes `d1 e3 ae 44 2d dd 61 d8 31 9c 58 3d 42 73 2a 0f 4f 8f 51 3e` => block `d1e3ae442ddd61d8319c583d42732a0f4f8f513e` (1,128 bytes, SHA-1 verified).
`16042/Bootstrap.index.bin` = `2d638dadff03934fc0aa329657382acd4a5a0f2c` => 840 bytes.

Patch.index:
```
0x000: 4b 43 41 50  01 00 00 00  <512 zero bytes to 0x208>        Signature 'KCAP', Version 1
0x208: 68 04 00 00 00 00 00 00   FileSize        = 0x468 = 1128
0x210: 00 00 00 00 00 00 00 00   Reserved        = 0
0x218: 60 02 00 00 00 00 00 00   BlockTableOffset= 0x260 = 608
0x220: 03 00 00 00 00 00 00 00   BlockCount      = 3
0x228: 02 00 00 00 00 00 00 00   RootBlockIndex  = 2
0x230: 00 00 00 00 00 00 00 00   ReverseSeekGuard= 0        (header ends at 0x238 = 568)
0x260: block table  [0]=(0x000,0)   00*16
                    [1]=(0x2a0,0x1be): a0 02 00 00 00 00 00 00 be 01 00 00 00 00 00 00   (672, 446)
                    [2]=(0x240,0x10) : 40 02 00 00 00 00 00 00 10 00 00 00 00 00 00 00   (576, 16)
0x240: root record (block 2): 58 44 49 41  01 00 00 00  aa 3e 00 00  01 00 00 00
        => type 0x41494458 (AIDX), Version 1, BuildNumber 0x3eaa = 16042, BlockIndex 1
0x2a0: folder block (block 1, 446 bytes): 00 00 00 00 | 06 00 00 00      subdirCount 0, fileCount 6
0x2a8: FileEntry 0 (56 bytes):
        00 00 00 00                 NameOffset 0   => "Client.index"
        01 00 00 00                 Flags 1
        7f e4 ea 9e dd 4e d4 01     WriteTime 0x01D44EDD9EEAE47F = 1537226686 s + 151,999,900 ns
        78 05 00 00 00 00 00 00     UncompressedSize 1400
        78 05 00 00 00 00 00 00     CompressedSize   1400
        3b f1 9e 6d 1c 39 04 3f c3 65 61 aa 05 9b 05 b9 01 49 8c 97   Hash 3bf19e6d1c39043fc36561aa059b05b901498c97 (= 16042/Client.index.bin)
        00 00 00 00                 Reserved
        (entry 1 starts at 0x2e0 with NameOffset 0x0d)
name table @ 0x2a0 + 8 + 56*6 = 0x3f8, 102 bytes:
  "Client.index\0Client64.index\0ClientData.index\0ClientDataDE.index\0ClientDataEN.index\0ClientDataFR.index\0"
```
Parsed children of Patch.index (name, FILETIME unix seconds, unc size, hash): `Client.index` 1537226686, 1400, `3bf19e6d...8c97`; `Client64.index` 1537226686, 1400, `cd3bd39f4ce558e5a92822727e78ce78857bd72c`; `ClientData.index` 1537225233, 12,435,112, `fca2e32282ba5fb7108ac498b14f9629a580a27f`; `ClientDataDE.index` 1537225369, 2,031,704, `94e1f647b5ebfece69d696c2f39b5e40c91ea5e5`; `ClientDataEN.index` 1537225305, 2,030,264, `225516c8c0870bf5ecaa6e74f2b33263225d9189`; `ClientDataFR.index` 1537225435, 2,037,016, `9d1ffa52619e2f9e0217f620d69de6b67a57b920`. These sizes and (whole-second) mtimes equal the `Patch/*.index` lines of the fingerprint.
Bootstrap.index (840 bytes, 2 files): `Launcher.index` 1537225663 (0x1D44EDB3D38CA2D), 5,112, `9da358603a1164d756727379212fb1ba1bb756a0`; `LauncherData.index` 1537225663, 5,160, `c67f6b667396094f45d664dbecd369627d88ba90`.
Launcher.index: 67 files in subfolder `locales/` and top level; Client64.index (block `cd3bd39f...`, 1,400 bytes): 10 files, e.g. `WildStar64.exe` WriteTime 0x01D44EDD9D7BBA49 => 1537226683 s + 745,748,100 ns, 13,927,576 bytes, hash `a5974e9628897fc1965b7a740bce68df5b621175` (fingerprint `Client64/WildStar64.exe` 13927576, 1537226683). `Client.index`: 10 files.

### 10.3 Layout (LauncherData.layout, 7,094 bytes)

```
00000000: 4e 58 4c 59                         "NXLY"
00000004: 48 27 0b 00 00 00 00 00             total_size = 0x0b2748 = 730,952
0000000c: 38 00 00 00                         ref_count  = 56
00000010: 00 e0 02 00 00                      tag 0, len = 0x2e0 = 736
00000015: 4b 43 41 50 01 00 00 00 ...         736 literal bytes (the 'KCAP' header and the first chunk framing)
000002f5: 01 98 48 df d3 3d 1b cb b1 2b 55 af 72 35 38 9a 10 b7 98 55 1b  21 4d 00 00
                                              tag 1, hash 9848dfd33d1bcbb12b55af7235389a10b798551b, size 0x4d21 = 19745
0000030e: 00 1f 00 00 00 ...                  tag 0, len 31 (offset 782 = 0x30e)
... (56 ref records, 57 literal records) ...
00001b8d: 01 48 79 7b 78 f9 7e 64 dd fa c8 64 92 b6 74 d5 f4 a6 14 7e aa  1e 78 00 00
                                              last ref (offset 7053): hash 48797b78f97e64ddfac86492b674d5f4a6147eaa, size 0x781e = 30750
00001ba6: 00  0a 00 00 00  00 00 20 78 00 00 00 00 00 00
                                              last literal (offset 7078): tag 0, len 10, payload 00 00 20 78 00 00 00 00 00 00
00001bb5: 02                                  end tag at offset 7093 = last byte of the file (7,094 bytes)
```
Assembling it (literals + first `size` bytes of each referenced block, resolved through `blocks.idx`/`blocks.pack`) yields 730,952 bytes whose SHA-256 is `e9455610e4485766097b5d54a9a4220ddf514482c86046db22b46e77d25ca7bc` (= fingerprint `Bootstrap/LauncherData.archive`). The output begins `4b 43 41 50 01 00 00 00`; header values `FileSize 730952, Reserved 336, BlockTableOffset 421184, BlockCount 59, RootBlockIndex 1`; root block 16 bytes at 624 = `43 52 41 41 02 00 00 00 38 00 00 00 02 00 00 00`; entry table block 2 at 637,760 (2,048 bytes capacity, 56 entries used), entry 0 = `(blockIndex 3, hash 9848dfd3...551b, storedSize 19745)`.

### 10.4 Fingerprint relationships (`tests/fingerprint-16042.tsv`, 103 data lines)

`Wildstar.exe` 2,421,760 bytes sha256 `9942866e...d297`, mtime `1786447818` (equals the mtime of the source file in `restored/realm-portable/CDN/`). `Patch/Patch.index` 1,128 bytes sha256 `807597da...ccb`, `Bootstrap/Bootstrap.index` 840 bytes (both byte-identical to their pointer blocks; mtime = install time `1797446991`). Archive sizes: `ClientData` 13,112,843,160, `ClientDataEN` 1,358,879,240, `ClientDataDE` 1,577,737,560, `ClientDataFR` 1,498,869,416, `LauncherData` 730,952; the first three plus LauncherData equal layout `total_size`.

### 10.5 Other vectors

- Cache id: `sha256("https://d17s00zad4zt3s.cloudfront.net/wildstar-16042")[0:12]` = `a9679fd6167e`.
- `.sha256` marker for `version.txt`: file content is the 64 chars `7e5bab7ba388c7dd370982a63e4bddd6f943df5eff78a5e739d04b591b487dea` (= SHA-256 of `"16042\n"`), no newline.
- Retry waits for attempts 0..12: 1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30, then fail.
- NormalizeLanguage: `"EN"`->`en`; `" \"De\" "`->`de`; `"fr"`->`fr`; `"es"`->`en`; `null`->`en`.
- NormalizeSourceMode: `"mirror"`->`mirror`; `"custom"`->`custom`; `"Custom"`->`cdn`; `null`->`cdn`.
- NormalizeHost: `"bezgelor.com"` -> `bezgelor.com`; `"  \"Example.COM\"  "` -> `Example.COM` (case kept; no URL step because no `://`); `"https://Bezgelor.com/path"` -> `bezgelor.com`; `"https://h.example:8443/x"` -> `h.example:8443`; `"https://h.example:443/x"` -> `h.example`; `{"Name":"Bezgelor","Hostname":"bezgelor.com"}` -> `bezgelor.com`; `{"Name":"x"}` -> error `"{...}" is not a server address (...)`; `"{oops"` -> `That is not a server address or a server-list entry.`; `""` -> `Enter a server address.`; `"a b"` -> `"a b" is not a server address (only letters, digits, '.', '-' and ':' are allowed).`; 254 `a`s -> `That address is too long.`.
- Install-size gate: web install, empty cache, cache and game folder on the same drive: `installBytes = 18*1024^3 = 19,327,352,832`, `remaining = total = 17,665,432,308` (the real manifest), `needHere = 36,992,785,140`, shown as `"37.0"` GB. Local install: `15*1024^3 = 16,106,127,360` (shown only if free is below it, as `Gb`).

---------------------------------------------------------------------------------------------------------------

## 11. Ambiguities, findings and cautions (read before coding)

**F1 (blocks the byte-identical check as written).** The frozen local mirror `restored/realm-portable/CDN/Mirror/` has NO `Wildstar.exe` and NO `ClientDataDE.layout` / `ClientDataFR.layout`: `LocalMirrorSource` then silently skips them (7.5, 6.4 step 7). A headless install from that folder alone yields 100 files, not the 103 of `tests/fingerprint-16042.tsv` (missing: `Wildstar.exe`, `Patch/ClientDataDE.archive`, `Patch/ClientDataFR.archive`). The 103-file fingerprint comes from the CDN flow (cache = manifest files). To reproduce it from local data without touching frozen files, stage a scratch mirror folder of symlinks: `blocks.pack`, `blocks.idx`, `16042/` from `MIR/`; `layouts/` = the 3 layouts from `MIR/layouts` + `ClientDataDE.layout` and `ClientDataFR.layout` from `CDN/layouts/`; `Wildstar.exe` from `restored/realm-portable/CDN/Wildstar.exe`. All their block hashes exist in the real `blocks.idx` (verified). The Rust launcher must treat a missing layout as "skip the archive" (like C#) but SHOULD print a loud warning naming the missing layouts/`Wildstar.exe` (FAIL LOUDLY rule).
**F2.** `SetMTime` swallows errors in C# (6.5); a failure would silently produce an install the client rejects. Rust should surface it.
**F3.** A corrupt `config.json` is overwritten by defaults with no backup (2.3 step 5). `LauncherDefaults` host is saved un-normalized at first run (2.3 step 4).
**F4.** `Launcher.exe.bin` pointer target is absent from `blocks.idx`; unused (7.4).
**F5.** The manifest validator does not require layouts or `Wildstar.exe`; an incomplete manifest would pass validation and give an install with no archives and no `Wildstar.exe` (the post-check only requires a client binary, 6.3 step 7). Rust should warn loudly.
**F6.** C# manifest regex `$` accepts a trailing `\n`; a zero-size manifest file crashes the C# fetch (8.5).
**F7.** **AMBIGUOUS**: whether `AppContext.BaseDirectory` resolves symlinks (2.6); exact `F0`/`0.0` rounding at ties (6.7, 8.2): UNVERIFIED (dotnet not run).
**F8.** Windows C# UI is the older local-only flow (8.9); the Rust Windows build is expected to follow the Linux flow.
**F9.** Retry counter never resets per file (8.5): 12 retries per file in total; a 17.6 GB pack on a very flaky link can exhaust it. Matching C# is required for parity; resetting the counter after progress would be a safe, recommended improvement (document the deviation if made).
**F10.** `File.Copy` preserves mtime on Linux in .NET (observed via the fingerprint's `Wildstar.exe` mtime), Rust `fs::copy` does not; the mtime of `Wildstar.exe` is not checked, either is acceptable.
**F11.** The mtime comparison used by the game client is not visible in this source; the fingerprint compares whole seconds. Setting the exact 100 ns value (6.5) is a superset.

## 12. Headless mode required by PLAN.md (NEW, not in C#)

`NexusUnleashed --install <dir> --source cdn|mirror:<folder>|url:<https url> --yes`: reuse exactly sections 6-8. `cdn` => `HttpMirrorSource(CdnBaseUrl, MirrorCacheDir(CdnBaseUrl))`; `url:` => the same with that URL; `mirror:<folder>` => `LocalMirrorSource(folder)` with the 8.1 step 3 readiness check. Print each progress report as in `--compile` (6.7 formats are suggested), skip the dialogs but keep the "already contains a client" refusal (8.1 step 6) and the free-space refusal (8.2); `--yes` stands for the confirmation (8.3). Exit 0 only if `InstallAsync` returned `Ok` AND the post-check passes (client binary found, all five archives present, every written file's size matches its index entry); anything else non-zero with the message first. After a successful web install call `DeletePack` exactly as 6.9 does (a flag to keep the pack for tests is advisable so the resume/stand-in-server check of PLAN.md can repeat).
