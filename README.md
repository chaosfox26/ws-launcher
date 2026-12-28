<h1 align="center">WS Launcher</h1>

<p align="center"><strong>Install WildStar and play it, from one small program.</strong><br>
For Windows and Linux, and for macOS (requires being built locally). Free, with no telemetry. To play you need an account on your server, such as Bezgelor.</p>

<p align="center">
<a href="https://github.com/chaosfox26/ws-launcher/releases/latest"><b>Download</b></a> &nbsp;·&nbsp;
<a href="https://chaosfox26.github.io/ws-launcher/">Website</a> &nbsp;·&nbsp;
<a href="launcher-rs/CODE_MAP.md">Code map</a> &nbsp;·&nbsp;
<a href="launcher-rs/API_MAP.md">API map</a> &nbsp;·&nbsp;
<a href="LICENSE">Licence</a>
</p>

<p align="center"><img src="launcher-rs/docs/assets/launcher-window.webp" alt="The WS Launcher window: WildStar artwork, a progress line that says Ready to play, and a Play button" width="720"></p>

WS Launcher downloads WildStar (build 16042) from the community CDN, checks every file, builds the game and starts it. On Windows it runs the game directly; on Linux it runs it through Proton, and on macOS through Wine. It is made for private servers such as [Bezgelor](https://github.com/jrimmer/bezgelor), in close collaboration with Kaihanga.

## Get it

Download from the [latest release](https://github.com/chaosfox26/ws-launcher/releases/latest):

| File | For |
|---|---|
| `WS-Setup-windows-x86_64.exe` | Windows 10 or later: installs the launcher with shortcuts and an uninstaller. Not code-signed, so Windows asks once: More info, then Run anyway. |
| `WSLauncher-windows-x86_64.exe` | Windows, no installer: runs from any folder. |
| `WSLauncher-linux-x86_64` | Linux (glibc 2.28 or newer, Wayland or X11): `chmod +x`, then run it. |
| `SHA256SUMS` | Checksums of every file: `sha256sum -c SHA256SUMS`. |

### macOS: build it yourself

There is no Mac download yet. On a Mac with Apple Silicon, with [Homebrew](https://brew.sh) and [Rust](https://rustup.rs) installed:

```
brew install mingw-w64
rustup target add aarch64-apple-darwin x86_64-pc-windows-gnu
cd launcher-rs
./build.sh
dist/WSLauncher
```

For full setup instructions, including Rust and Rosetta, see the [launcher README](launcher-rs/README.md#macos).

### Install and play

Press **Install** (about 17.7 GB, resumable) or point **Game Directory** at a WildStar folder you already have. Step by step: [the website](https://chaosfox26.github.io/ws-launcher/).

## Get the game files without the launcher

The CDN is open: no account, no key, no sign-up. You can download the 16 files (17.7 GB) yourself, keep your own copy, mirror them, or build your own tools on them.

- File list with sizes and SHA-256 checksums: [manifest.json](https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/manifest.json)
- Every file is at `https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/<path from the manifest>`. Downloads can be resumed, and web pages may read the files too.
- The website has a [table with direct links](https://chaosfox26.github.io/ws-launcher/#files).

Everything at once, with the reference script (Python 3, nothing to install; it resumes and checks every file):

```
python3 community/wildstar_install.py download my-mirror
```

To turn your copy into a playable game folder, point the launcher at it (gear menu, Source, Local mirror), or run `python3 community/wildstar_install.py install --help`.

## What is in this repository

| Folder | What it is |
|---|---|
| [`launcher-rs/`](launcher-rs/) | The launcher: the window, the command line and the Windows installer, in Rust. Build with `./build.sh`. |
| [`community/`](community/) | `wildstar_install.py`: a stand-alone installer in Python (standard library only) that builds the same client, with its tests. |

Read the code through the maps:

- **[Code map](launcher-rs/CODE_MAP.md)**: every file, function, type and test, with its line number and what it is for.
- **[API map](launcher-rs/API_MAP.md)**: every public item, every command-line flag, every environment variable and every `config.json` key.
- **[Known issues](launcher-rs/KNOWN-ISSUES.md)**: the short list for this release. The full development log is [FAILURES.md](launcher-rs/notes/FAILURES.md).
- [Launcher README](launcher-rs/README.md): building, testing, layout and behaviour in detail.

## Status

Version 0.1. Tested for real on Linux (a full install from the CDN, and Play through Proton). The macOS version was tested on one Apple Silicon Mac (install from the CDN, and Play through Wine). The Windows programs have run under Wine; they have not been run on real Windows yet.

## Contributing

Bug reports and fixes are welcome, above all from real Windows: see [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately: [SECURITY.md](SECURITY.md).

## Licence and credits

[AGPL-3.0-only](LICENSE), the same licence as the Bezgelor server. [`THIRD-PARTY-NOTICES.txt`](launcher-rs/THIRD-PARTY-NOTICES.txt) carries the notices for the libraries, fonts and runtimes the programs are built with. The `.index` and `.archive` formats were documented from [Nexus.Archive](https://github.com/jasoncouture/Nexus.Archive) by Jason Couture (GPL-3.0). The reference installer is GPL-3.0-or-later. WildStar, its artwork and its game data belong to their owners; this is a community project.
