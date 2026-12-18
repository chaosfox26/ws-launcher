#!/usr/bin/env bash
# Builds both launchers into ./dist/ :  WSLauncher.exe (Windows, built first) and WSLauncher (Linux,
# which embeds the Windows exe as its Proton game starter), then the Windows installer
# "WS Setup.exe" (per-user, embeds WSLauncher.exe), and puts THIRD-PARTY-NOTICES.txt and LICENSE beside them.
# Everything is built and checked in target/dist-stage first; dist/ is touched only at the very end, and then only
# the five files named above are replaced (by exact name), so a failed build never leaves dist/ with mixed
# versions, and dist/data (the player's game data) is never touched.
# Needs only this folder plus:
#   - the Rust toolchain (rustup: stable, targets x86_64-unknown-linux-gnu and x86_64-pc-windows-gnu); the build
#     is --locked and offline-capable once Cargo.lock's crates are in the cargo registry cache. Tested with rustc
#     1.100.1 (the toolchain it used is printed at the start); no rust-toolchain.toml is kept on purpose, because
#     rustup would download that toolchain
#   - MinGW-w64 GCC (x86_64-w64-mingw32-gcc, windres) for the Windows target
#   - cargo-zigbuild and zig for the Linux target, so it links against glibc GLIBC_FLOOR (below) and not the
#     build machine's newer glibc (Arch/CachyOS: sudo pacman -S cargo-zigbuild); zig keeps its caches in ~/.cache
#   - objdump, readelf and strings (binutils), which check the finished programs
# At run time the Linux build needs glibc GLIBC_FLOOR or newer, libwayland-client or libX11/libxcb, libxkbcommon
# and an OpenGL/EGL driver (loaded dynamically), and xdg-desktop-portal, else kdialog, else zenity (folder picker).
# Usage: ./build.sh
#        ./build.sh --check-privacy FILE...   only runs the last check (no home folder, user name, project, target,
#                                             cargo or rustup folder inside a program) on the files given
set -euo pipefail
CALLER_DIR="$PWD"
cd "$(dirname "$(readlink -f "$0")")"
ROOT="$PWD"
# Always build into this folder's own target/, whatever CARGO_TARGET_DIR or build.target-dir say elsewhere, so the
# programs copied below are the ones this run built (never an old build from another target folder).
export CARGO_TARGET_DIR="$ROOT/target"
CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-$HOME/.rustup}"
export PATH="$CARGO_HOME_DIR/bin:$HOME/.cargo/bin:$PATH"
# Keep the machine's folder names out of the binaries (panic messages, debug paths): this folder, the target folder,
# and the cargo and rustup homes WHEREVER they are (CARGO_HOME / RUSTUP_HOME may point away from ~/.cargo and
# ~/.rustup, and then the registry paths inside the programs would carry the home folder and user name). A folder
# that is a link is remapped under both of its names. The last matching rule wins in rustc, so the more specific
# folders come last. The gate at the end of this script checks the result.
# (CARGO_ENCODED_RUSTFLAGS, 0x1f separated, because this folder's path may contain spaces.)
SEP=$'\x1f'
REMAP=""
add_remap() { # add_remap FROM TO
  local from="${1%/}" to="$2" real
  case "$from" in "" | /) return 0 ;; esac # never remap the whole file system
  REMAP+="${REMAP:+$SEP}--remap-path-prefix=$from=$to"
  real=$(readlink -m -- "$from") || real=$from
  if [ "$real" != "$from" ]; then REMAP+="${SEP}--remap-path-prefix=$real=$to"; fi
}
add_remap "$ROOT" .
add_remap "$CARGO_TARGET_DIR" /target
add_remap "$CARGO_HOME_DIR" /cargo
add_remap "$RUSTUP_HOME_DIR" /rustup
# The Windows links get no timestamp in the PE header (the same sources then give the same program).
FLAGS_LINUX="$REMAP"
FLAGS_WINDOWS="$REMAP${SEP}-Clink-arg=-Wl,--no-insert-timestamp"
JOBS="${WSLAUNCHER_JOBS:-16}"
# The newest glibc the Linux program may need: 2.28 is the glibc of Debian 10 and RHEL 8, and newer systems run it too.
GLIBC_FLOOR=2.28
TESTED_RUSTC=1.100.1
die() { echo "build.sh: $*" >&2; exit 1; }
# Stops the build when the Linux program shows a sign that it would not start on glibc GLIBC_FLOOR. It checks what the
# loader checks at start-up: only glibc's own libraries may be needed; every entry of the version table (objdump -p,
# "Version References") without the weak flag 0x02 must be a numbered GLIBC_x.y at or below the floor (so not
# GLIBC_PRIVATE or GLIBC_ABI_DT_RELR), even when only weak symbols use it (linkers often leave that flag off; zig's
# link of this program does, so its weak statx makes it need 2.28); no packed relocations (DT_RELR, Android), filter
# libraries or dynamic tags that objdump cannot name; no non-weak symbol without a version; the usual interpreter
# path. A version table line in a form it does not know also stops the build. The tools run in the C locale, so
# their headings are the English ones this reads.
check_glibc() {
  local info refs interp lib needs odd newest
  info=$(LC_ALL=C objdump -p "$1") || { echo "build.sh: objdump cannot read $1" >&2; exit 1; }
  refs=$(awk '/^Version References:/ {v = 1; next} !v || !NF {next}
    /^  required from [^ \t]+:$/ {print "lib " substr($3, 1, length($3) - 1); next}
    /^    0x[0-9a-f]+ 0x[0-9a-f]+ [0-9]+ [^ \t]+$/ {if ($2 != "0x02") print "ver " $4; next}
    {print "bad " NR; exit}' <<<"$info")
  odd=$(sed -n 's/^bad //p' <<<"$refs")
  [ -z "$odd" ] || { echo "build.sh: $1: line $odd of objdump -p, in the version table, is in a form this check cannot read" >&2; exit 1; }
  while read -r lib; do
    case "$lib" in
      libc.so.6 | libm.so.6 | libpthread.so.0 | libdl.so.2 | librt.so.1 | libutil.so.1 | ld-linux-x86-64.so.2) ;;
      *) echo "build.sh: $1 needs $lib; only glibc's own libraries are allowed" >&2; exit 1 ;;
    esac
  done < <(awk '$1 == "NEEDED" {print $2}' <<<"$info"; sed -n 's/^lib //p' <<<"$refs")
  needs=$(sed -n 's/^ver //p' <<<"$refs")
  odd=$(grep -v -E '^(GLIBC_[0-9]+(\.[0-9]+)*)?$' <<<"$needs" | head -n 1 || true)
  [ -z "$odd" ] || { echo "build.sh: $1 needs the version $odd; only numbered GLIBC_x.y versions are allowed" >&2; exit 1; }
  newest=$(grep '^GLIBC_' <<<"$needs" | cut -c7- | sort -uV | tail -n 1 || true)
  [ -n "$newest" ] || { echo "build.sh: $1 has no glibc version needs (static, or not a glibc program), so it cannot be checked" >&2; exit 1; }
  if [ "$(printf '%s\n' "$newest" "$GLIBC_FLOOR" | sort -V | tail -n 1)" != "$GLIBC_FLOOR" ]; then
    echo "build.sh: $1 needs glibc $newest, newer than the floor $GLIBC_FLOOR" >&2; exit 1
  fi
  odd=$(awk '/^Dynamic Section:/ {d = 1; next} /^[^ \t]/ {d = 0} d && $1 ~ /^(RELR|RELRSZ|RELRENT|FILTER|AUXILIARY|0x[0-9a-fA-F]+)$/ && !f {f = $1} END {print f}' <<<"$info")
  [ -z "$odd" ] || { echo "build.sh: $1 has the dynamic entry $odd (packed relocations, a filter library, or a tag objdump cannot name), which glibc $GLIBC_FLOOR cannot be relied on to handle" >&2; exit 1; }
  odd=$(LC_ALL=C readelf --dyn-syms -W "$1" | awk '$7 == "UND" && $5 != "WEAK" && NF >= 8 && $8 !~ /@/ && !f {f = $8} END {print f}') || { echo "build.sh: readelf cannot read the symbols of $1" >&2; exit 1; }
  [ -z "$odd" ] || { echo "build.sh: $1 needs the symbol $odd without a version, so its glibc version cannot be checked" >&2; exit 1; }
  interp=$(LC_ALL=C readelf -l "$1" | sed -n 's/.*Requesting program interpreter: \(.*\)]$/\1/p') || { echo "build.sh: readelf cannot read $1" >&2; exit 1; }
  [ "$interp" = /lib64/ld-linux-x86-64.so.2 ] || { echo "build.sh: $1 asks for the interpreter '$interp', not /lib64/ld-linux-x86-64.so.2" >&2; exit 1; }
  echo "glibc check: $1 needs glibc $newest or newer and no other library (floor $GLIBC_FLOOR)"
}
# Stops the build when a finished program holds a trace of the machine that built it: the home folder, the user name
# (as $USER says and as `id -un` says), this project's folder, the target folder, and the cargo and rustup homes
# (visible in `strings`, found by the registry or panic paths that --remap-path-prefix missed; a folder that is a link
# is searched under both of its names). The text is checked as plain bytes and, for the .exe files, also as UTF-16. It
# reports counts and file names only and never prints what it found, so the report can be pasted anywhere; to look,
# run `strings -a FILE | grep -F` yourself. A user name shorter than 4 characters (for example "ci") is not checked,
# because it would match ordinary words, and a folder name shorter than 5 characters (a remap of "/usr" would
# be one) is not either; the other folders still are.
CLEAN_STRINGS=""
TERM_KIND=() TERM_TEXT=()
add_term() { # add_term KIND TEXT: a folder to search for (and, if it is a link, the folder it points to)
  local kind="$1" text="${2%/}" real i
  [ "${#text}" -ge 5 ] || return 0
  for i in "${!TERM_TEXT[@]}"; do [ "${TERM_TEXT[$i]}" != "$text" ] || return 0; done
  TERM_KIND+=("$kind") TERM_TEXT+=("$text")
  real=$(readlink -m -- "$text") || real=$text
  [ "$real" = "$text" ] || add_term "$kind" "$real"
}
check_privacy() { # check_privacy FILE...
  local f n i bad=0 u short=0 users=""
  TERM_KIND=() TERM_TEXT=()
  add_term "home folder" "$HOME"
  add_term "project folder" "$ROOT"
  add_term "target folder" "$CARGO_TARGET_DIR"
  add_term "cargo home folder" "$CARGO_HOME_DIR"
  add_term "rustup home folder" "$RUSTUP_HOME_DIR"
  for u in "${USER:-}" "$(id -un)"; do
    if [ "${#u}" -lt 4 ]; then short=1; continue; fi
    case " $users " in *" $u "*) ;; *) users+="${users:+ }$u" ;; esac
  done
  CLEAN_STRINGS=$(mktemp)
  for f in "$@"; do
    [ -f "$f" ] || die "$f is not a file, so it cannot be checked for the builder's folder names"
    { strings -a -n 4 -- "$f"; strings -a -n 4 -e l -- "$f"; } >"$CLEAN_STRINGS" || die "strings cannot read $f"
    for i in "${!TERM_TEXT[@]}"; do
      n=$(grep -a -c -F -- "${TERM_TEXT[$i]}" "$CLEAN_STRINGS" || true)
      if [ "$n" -gt 0 ]; then
        echo "build.sh: $f contains the builder's ${TERM_KIND[$i]} ($n lines of strings)" >&2
        bad=1
      fi
    done
    for u in $users; do
      n=$(grep -a -c -F -w -- "$u" "$CLEAN_STRINGS" || true)
      if [ "$n" -gt 0 ]; then
        echo "build.sh: $f contains the builder's user name ($n lines of strings)" >&2
        bad=1
      fi
    done
  done
  [ "$short" = 0 ] || echo "build.sh: note: a user name is shorter than 4 characters, so it was not searched for (the folders were)" >&2
  rm -f -- "$CLEAN_STRINGS"
  CLEAN_STRINGS=""
  [ "$bad" = 0 ] || die "a program carries the builder's folder names; add the missing folder to the remap list at the top of this script and build again (a build stops here and puts nothing into dist/)"
  echo "privacy check: no home, project, target, cargo or rustup folder, and no user name, found in $# file(s)"
}
# The setup and the launcher are linked with their icon (and the setup with its manifest) through windres. When windres
# is missing or fails, cargo only warns and the programs come out without them, so this checks the finished file: it
# must have a .rsrc section of at least $2 bytes (3/4 of its resource files: the section is a little smaller or bigger
# than the files depending on the windres version, and a missing icon leaves no section at all), and (setup) the
# manifest text.
check_resources() { # check_resources EXE MIN_BYTES [MANIFEST_WORD]
  local size
  size=$(LC_ALL=C objdump -h "$1" | awk '$2 == ".rsrc" {print $3; exit}') || die "objdump cannot read $1"
  [ -n "$size" ] || die "$1 has no .rsrc section: it was built without its icon and manifest (windres missing or failed; see the cargo warnings above)"
  [ "$((16#$size))" -ge "$2" ] || die "$1 has a .rsrc section of only $((16#$size)) bytes, smaller than the $2 bytes its icon and manifest need: they are missing or cut short"
  if [ -n "${3:-}" ]; then
    grep -a -q -F -- "$3" "$1" || die "$1 has no application manifest (the text '$3' is not in it)"
  fi
  echo "resource check: $1 has its resources ($((16#$size)) bytes in .rsrc)"
}

if [ "${1:-}" = --check-privacy ]; then
  shift
  [ "$#" -gt 0 ] || die "--check-privacy needs at least one file"
  # The script has moved to its own folder: a relative file name means the folder the command was typed in.
  args=()
  for f in "$@"; do
    case "$f" in /*) args+=("$f") ;; *) args+=("$CALLER_DIR/$f") ;; esac
  done
  set -- "${args[@]}"
  trap '[ -z "$CLEAN_STRINGS" ] || rm -f -- "$CLEAN_STRINGS"' EXIT
  check_privacy "$@"
  exit 0
fi
[ "$#" = 0 ] || die "unknown argument '$1' (usage: ./build.sh, or ./build.sh --check-privacy FILE...)"

for tool in cargo cargo-zigbuild zig objdump readelf strings flock stat; do
  command -v "$tool" >/dev/null || die "'$tool' was not found; the build needs it (see the top of this file)."
done
# Only one build at a time: they share target/ and the staging folder.
exec 9>"$ROOT/.buildlock"
flock -n 9 || die "another build.sh is running in this folder"

# The toolchain this build used (the programs are only reproducible with the same one).
first_line() { "$@" 2>&1 | head -n 1 || true; }
echo "== toolchain =="
echo "rustc:        $(first_line rustc -V)"
echo "cargo:        $(first_line cargo -V)"
echo "cargo-zigbuild: $(first_line cargo-zigbuild --version)"
echo "zig:          $(first_line zig version)"
echo "mingw gcc:    $(first_line x86_64-w64-mingw32-gcc --version)"
echo "binutils:     $(first_line objdump --version)"
echo "remapped:     this folder to ., its target folder to /target, the cargo home to /cargo, the rustup home to /rustup"
case "$(first_line rustc -V)" in
  "rustc $TESTED_RUSTC "*) ;;
  *) echo "build.sh: note: this was tested with rustc $TESTED_RUSTC; another compiler builds fine but not the same bytes" >&2 ;;
esac

# The notices must exist and must have been generated from this very Cargo.lock (they list the crates in it): the
# generator writes the SHA-256 of Cargo.lock into the header, and it is compared here with the file's hash now. (Not
# the file dates: a copy or a checkout gives the notices a fresh date even when they are stale.) Regenerate with
#   python3 -I tools/gen_notices.py
# Both files are checked first, so a missing one stops the build before the long compile. LICENSE is only checked to
# exist: it does not depend on Cargo.lock.
for f in THIRD-PARTY-NOTICES.txt LICENSE; do
  [ -s "$f" ] || die "$f is missing or empty; it ships in dist/ and must be in this folder"
done
NOTICES_LOCK_HASH=$(sed -n 's/^.*from Cargo\.lock (SHA-256 \([0-9a-f]\{64\}\)).*$/\1/p' THIRD-PARTY-NOTICES.txt | head -n 1)
LOCK_HASH=$(sha256sum -- Cargo.lock | cut -d ' ' -f 1)
[ -n "$NOTICES_LOCK_HASH" ] || die "THIRD-PARTY-NOTICES.txt does not say which Cargo.lock it was made from; run: python3 -I tools/gen_notices.py"
[ "$NOTICES_LOCK_HASH" = "$LOCK_HASH" ] ||
  die "THIRD-PARTY-NOTICES.txt was made from another Cargo.lock than this one, so it may not list the crates the programs use; run: python3 -I tools/gen_notices.py"

# Everything is built in this staging folder, then moved into dist/ in one go at the end.
STAGE=target/dist-stage
SHIPPED=("WSLauncher.exe" "WSLauncher" "WS Setup.exe" "THIRD-PARTY-NOTICES.txt" "LICENSE")
clear_stage() { # removes only the five files above (by exact name) and the folder, if then empty
  local f
  for f in "${SHIPPED[@]}"; do rm -f -- "$STAGE/$f"; done
  rmdir -- "$STAGE" 2>/dev/null || true
}
trap '[ -z "$CLEAN_STRINGS" ] || rm -f -- "$CLEAN_STRINGS"; clear_stage' EXIT
clear_stage
mkdir -p "$STAGE"
cp -f -- THIRD-PARTY-NOTICES.txt LICENSE "$STAGE/"
# The program files cargo leaves in target/ are removed by exact name first, so the copies below can only be what
# this run built (cargo makes them again from its cache without compiling when nothing changed).
WIN_OUT="target/x86_64-pc-windows-gnu/release"
LIN_OUT="target/x86_64-unknown-linux-gnu/release"
rm -f -- "$WIN_OUT/WSLauncher.exe" "$WIN_OUT/WSSetup.exe" "$LIN_OUT/WSLauncher"

echo "== 1/3 Windows build (x86_64-pc-windows-gnu) =="
unset WSLAUNCHER_HELPER_EXE
CARGO_ENCODED_RUSTFLAGS="$FLAGS_WINDOWS" cargo build --locked --release -p wslauncher --target x86_64-pc-windows-gnu -j "$JOBS"
cp -f -- "$WIN_OUT/WSLauncher.exe" "$STAGE/WSLauncher.exe"

echo "== 2/3 Linux build (x86_64-unknown-linux-gnu, glibc $GLIBC_FLOOR), embedding the Windows exe as the Proton game starter =="
export WSLAUNCHER_HELPER_EXE="$ROOT/$STAGE/WSLauncher.exe"
CARGO_ENCODED_RUSTFLAGS="$FLAGS_LINUX" cargo zigbuild --locked --release -p wslauncher --target "x86_64-unknown-linux-gnu.$GLIBC_FLOOR" -j "$JOBS"
check_glibc "$LIN_OUT/WSLauncher"
cp -f -- "$LIN_OUT/WSLauncher" "$STAGE/WSLauncher"
chmod +x "$STAGE/WSLauncher"

echo "== 3/3 Windows installer, embedding the staged WSLauncher.exe =="
WSLAUNCHER_SETUP_PAYLOAD="$ROOT/$STAGE/WSLauncher.exe" CARGO_ENCODED_RUSTFLAGS="$FLAGS_WINDOWS" cargo build --locked --release -p wslauncher-setup --target x86_64-pc-windows-gnu -j "$JOBS"
cp -f -- "$WIN_OUT/WSSetup.exe" "$STAGE/WS Setup.exe"

echo "== checks on the finished programs (dist/ is not touched until they all pass) =="
ICO_BYTES=$(stat -c %s -- assets/app.ico)
MAN_BYTES=$(stat -c %s -- crates/wslauncher-setup/setup.manifest)
check_resources "$STAGE/WS Setup.exe" "$(((ICO_BYTES + MAN_BYTES) * 3 / 4))" asInvoker
check_resources "$STAGE/WSLauncher.exe" "$((ICO_BYTES * 3 / 4))"
check_privacy "$STAGE/WSLauncher.exe" "$STAGE/WSLauncher" "$STAGE/WS Setup.exe"

echo "== moving the finished files into dist/ =="
mkdir -p dist
for f in "${SHIPPED[@]}"; do mv -f -- "$STAGE/$f" "dist/$f"; done
rmdir -- "$STAGE" 2>/dev/null || true
ls -l dist/
(cd dist && sha256sum -- "${SHIPPED[@]}")
