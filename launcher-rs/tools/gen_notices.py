#!/usr/bin/env python3
"""Builds THIRD-PARTY-NOTICES.txt, the notices that must travel with the WS Launcher programs.

Run it from anywhere, in isolated mode (it needs only the Python standard library):

    python3 -I tools/gen_notices.py            # rewrites THIRD-PARTY-NOTICES.txt
    python3 -I tools/gen_notices.py --check    # exits 1 if the committed file is out of date

What goes in, and where it comes from (nothing is downloaded; the build needs no folder outside the project):

  * Every third-party crate that is linked into a shipped program. The list comes from Cargo.lock plus
    `cargo tree --offline` for both build targets (WSLauncher for x86_64-unknown-linux-gnu; WSLauncher and
    WSSetup for x86_64-pc-windows-gnu), normal dependencies only, proc-macro crates left out (they run at
    build time and are not part of the program).
  * Each crate's licence texts, read from the cargo registry source folder ($CARGO_HOME/registry/src, the
    folder `cargo fetch` filled). Identical texts are printed once, with the crates that use them.
  * licenses/handwritten/<crate>.txt for crates whose published package has no usable licence file. The
    generator stops when a crate has no text at all, or when a hand-written file is for another version.
  * The Rust standard library notice, the embedded fonts, the MinGW-w64 runtime and winpthreads, the GCC
    runtime library exception, the Linux link-time runtime and the glibc start files and stat wrappers that
    Zig builds into the Linux program, all from the vendored files in licenses/.

Run it after changing Cargo.lock or the font files, and commit the result. To run cargo through a wrapper
(a build queue, a sandbox), pass it as --cargo: for example --cargo '/path/to/q.sh cargo'. Or save the output
of `cargo tree` yourself and pass it with --tree-linux and --tree-windows (see TREE_FORMAT_HELP below).
"""

import argparse
import glob
import hashlib
import os
import re
import shlex
import subprocess
import sys
import textwrap
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DEFAULT = os.path.join(ROOT, "THIRD-PARTY-NOTICES.txt")
LICENSES = os.path.join(ROOT, "licenses")

REGISTRY_SOURCE = "registry+https://github.com/rust-lang/crates.io-index"

# What cargo tree is asked for, per target: (target triple, packages built for it).
TARGETS = [
    ("x86_64-unknown-linux-gnu", ["wslauncher"]),
    ("x86_64-pc-windows-gnu", ["wslauncher", "wslauncher-setup"]),
]
TREE_FORMAT_HELP = (
    "cargo tree --offline --locked -p wslauncher [-p wslauncher-setup] --target TRIPLE "
    "-e normal,no-proc-macro --prefix none --format '{p}'"
)

# A file in a crate counts as a licence text when its name starts like this.
LICENCE_NAME = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|patents)", re.I)
# Folders (REUSE style) whose files are all licence texts, at the top of a crate or deeper.
LICENCE_DIRS = {"licenses", "license", "licences", "licence"}
# Folders never searched (not part of a crate's source).
PRUNE_DIRS = {".git", "target", "node_modules"}
# Where SPDX lines are looked for in crates with a nested REUSE licence folder.
SPDX_EXTENSIONS = {".xml", ".cmake", ".txt", ".md", ".yaml", ".yml", ".in", ".rs", ".toml", ".h", ".c"}
SPDX_ID_LINE = re.compile(r"SPDX-License-Identifier:[ \t]*([^\n]*?)[ \t]*(?:-->)?[ \t]*$", re.M)
SPDX_COPYRIGHT_LINE = re.compile(r"SPDX-FileCopyrightText:[ \t]*([^\n]*?)[ \t]*(?:-->)?[ \t]*$", re.M)

# Crates used under one option of their licence only. The other option's text is not printed.
ONLY_OPTION = {"self_cell": ("Apache-2.0", "apache")}  # crate -> (SPDX option, word in the file name)
# Files in a crate that are not the licence of the code that is linked.
SKIP_FILES = {
    # LICENSES/MIT.txt is a blank template with no holder (the hand-written text replaces it), and the CC0
    # file only covers the crate's documentation.
    "enum-map": {"LICENSES/MIT.txt", "LICENSES/CC0-1.0.txt"},
}

# The five Noto files the launcher embeds itself (crates/wslauncher/src/ui/theme.rs).
OWN_FONTS = [
    "NotoSans-Regular.ttf",
    "NotoSans-Bold.ttf",
    "NotoSans-Black.ttf",
    "NotoSansMono-Regular.ttf",
    "NotoSansMono-Bold.ttf",
]


class Fail(Exception):
    pass


def read_text(path):
    try:
        with open(path, "rb") as f:
            raw = f.read()
        return raw.decode("utf-8")
    except (OSError, UnicodeDecodeError) as e:
        raise Fail(f"cannot read {path} as UTF-8 text: {e}")


def normalise(text):
    """Same text, same bytes: unix line ends, no trailing blanks, no blank lines around it."""
    lines = [ln.rstrip() for ln in text.replace("\r\n", "\n").replace("\r", "\n").split("\n")]
    return "\n".join(lines).strip("\n")


def vendored(name):
    path = os.path.join(LICENSES, name)
    if not os.path.isfile(path):
        raise Fail(f"licenses/{name} is missing")
    return normalise(read_text(path))


# ---------------------------------------------------------------------------------------------------
# Which crates are linked

def run_tree(cargo, triple, packages):
    cmd = shlex.split(cargo) + ["tree", "--offline", "--locked", "--target", triple,
                                "-e", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}"]
    for p in packages:
        cmd += ["-p", p]
    res = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if res.returncode != 0:
        raise Fail(f"{' '.join(cmd)} failed ({res.returncode}):\n{res.stderr.strip()}")
    return res.stdout


def parse_tree(output, source):
    """name -> set of versions of the registry crates in `cargo tree` output; workspace members are skipped."""
    found = set()
    for line in output.splitlines():
        line = line.strip()
        if not line:
            continue
        line = re.sub(r" \((\*|proc-macro)\)$", "", line)
        m = re.match(r"^(\S+) v(\S+)(?: \((.+)\))?$", line)
        if not m:
            raise Fail(f"{source}: cannot read this line of cargo tree output: {line!r}")
        name, version, where = m.groups()
        if where is not None:
            if where.startswith("/") or re.match(r"^[A-Za-z]:[\\/]", where):
                continue  # a crate of this workspace: our own code
            raise Fail(f"{source}: {name} {version} comes from {where}, not the crates.io registry")
        found.add((name, version))
    if not found:
        raise Fail(f"{source}: no crates found; is this cargo tree output?")
    return found


def read_lock():
    with open(os.path.join(ROOT, "Cargo.lock"), "rb") as f:
        raw = f.read()
    lock = tomllib.loads(raw.decode("utf-8"))
    pkgs = {}
    for p in lock["package"]:
        pkgs[(p["name"], p["version"])] = p
    return pkgs, hashlib.sha256(raw).hexdigest()


def registry_dir(arg):
    if arg:
        return arg
    home = os.environ.get("CARGO_HOME") or os.path.join(os.path.expanduser("~"), ".cargo")
    hits = sorted(glob.glob(os.path.join(home, "registry", "src", "index.crates.io-*")))
    if not hits:
        raise Fail(f"no registry sources under {home}/registry/src (run cargo fetch once; this tool never downloads)")
    return hits[0]


# ---------------------------------------------------------------------------------------------------
# Licence texts of one crate

def spdx_scan(crate_dir):
    """licence id -> set of copyright lines, from the SPDX-License-Identifier and SPDX-FileCopyrightText lines in
    the crate's source files (REUSE style). Files inside licence folders are not read. Used only for crates that
    keep a REUSE licence folder below their top folder (wayland-protocols-plasma): the crate's own licence file
    names one licence, while its protocol files carry others and name their own copyright holders."""
    found = {}
    for dp, dns, fns in os.walk(crate_dir):
        dns[:] = sorted(d for d in dns if d not in PRUNE_DIRS and d.lower() not in LICENCE_DIRS)
        for f in sorted(fns):
            if os.path.splitext(f)[1].lower() not in SPDX_EXTENSIONS:
                continue
            path = os.path.join(dp, f)
            if os.path.getsize(path) > 1 << 20:
                continue
            try:
                with open(path, "rb") as fh:
                    text = fh.read().decode("utf-8")
            except (OSError, UnicodeDecodeError):
                continue
            ids = set()
            holders = set()
            for m in SPDX_ID_LINE.finditer(text):
                ids.update(i for i in re.findall(r"[A-Za-z0-9][A-Za-z0-9.+-]*", m.group(1))
                           if i not in ("AND", "OR", "WITH"))
            for m in SPDX_COPYRIGHT_LINE.finditer(text):
                # The holder's name is the notice; contact addresses are left out (they are not part of a notice).
                holders.add(re.sub(r"\s*<[^<>\s]*@[^<>\s]*>", "", m.group(1)).strip())
            for i in ids:
                found.setdefault(i, set()).update(holders)
    return found


def crate_licence_files(crate_dir, manifest, name, used_ids=None):
    """Relative paths of the licence files of one crate, at any depth (a crate may vendor code with its own
    licence: tracing-core's spin module, rfd's window identifier code, the wayland protocol folders).
    A file counts when its name starts like a licence file, or when it sits in a licence folder (LICENSES/ and
    friends). Nested licence folders are REUSE collections of every licence the project knows: there, only the
    texts named by `used_ids` (the SPDX ids found in the crate's files) are taken."""
    rel = []
    for dp, dns, fns in os.walk(crate_dir):
        dns[:] = sorted(d for d in dns if d not in PRUNE_DIRS)
        parts = [] if dp == crate_dir else os.path.relpath(dp, crate_dir).split(os.sep)
        lic_at = [i for i, p in enumerate(parts) if p.lower() in LICENCE_DIRS]
        for f in sorted(fns):
            name_hit = bool(LICENCE_NAME.match(f))
            if not (name_hit or lic_at):
                continue
            if lic_at and not name_hit and lic_at[0] > 0:
                if used_ids is not None and os.path.splitext(f)[0] not in used_ids:
                    continue
            rel.append("/".join(parts + [f]))
    lf = manifest.get("license-file")
    if lf and os.path.isfile(os.path.join(crate_dir, lf)) and lf not in rel:
        rel.append(lf)
    rel = sorted(r for r in rel if r not in SKIP_FILES.get(name, set()))
    if name in ONLY_OPTION:
        word = ONLY_OPTION[name][1]
        rel = [r for r in rel if word in r.lower()]
    return rel


def has_nested_licence_folder(crate_dir):
    """True when a licence folder sits below the top folder of the crate (a vendored REUSE project)."""
    for dp, dns, _ in os.walk(crate_dir):
        dns[:] = sorted(d for d in dns if d not in PRUNE_DIRS)
        if dp != crate_dir and os.path.dirname(dp) != crate_dir and os.path.basename(dp).lower() in LICENCE_DIRS:
            return True
    return False


def spdx_summary(name, version, found):
    lines = [f"Copyright notices named in the source files of {name} {version} (SPDX-FileCopyrightText lines),",
             "grouped by the licence (SPDX-License-Identifier) of the files that carry them. The texts of these",
             "licences are printed in this file; the crate's own licence file is above or below them.", ""]
    for lic in sorted(found):
        lines.append(f"{lic}:")
        lines.extend(f"  {h}" for h in sorted(found[lic]) or ["(no holder named)"])
        lines.append("")
    return "\n".join(lines).rstrip()


def collect(registry, crates):
    """Returns (index, groups): index rows per crate, and text -> sorted list of 'name version'."""
    index = []
    groups = {}
    handwritten_used = []
    apache = vendored("Apache-2.0.txt")
    for (name, version) in sorted(crates):
        cdir = os.path.join(registry, f"{name}-{version}")
        if not os.path.isdir(cdir):
            raise Fail(f"{name} {version} is not in the registry sources ({cdir}); run cargo fetch once")
        manifest = tomllib.loads(read_text(os.path.join(cdir, "Cargo.toml")))["package"]
        spdx = manifest.get("license") or ""
        if not spdx and not manifest.get("license-file"):
            raise Fail(f"{name} {version} declares no licence")
        if name in ONLY_OPTION and ONLY_OPTION[name][0] not in spdx:
            raise Fail(f"{name} {version} no longer offers {ONLY_OPTION[name][0]} (its licence is {spdx!r})")
        texts = []
        used_ids = None
        found = {}
        if has_nested_licence_folder(cdir):
            found = spdx_scan(cdir)
            used_ids = set(found)
        for rel in crate_licence_files(cdir, manifest, name, used_ids):
            t = normalise(read_text(os.path.join(cdir, rel)))
            if t:
                texts.append(t)
        if found:
            texts.append(spdx_summary(name, version, found))
        hw = os.path.join(LICENSES, "handwritten", f"{name}.txt")
        if os.path.isfile(hw):
            t = normalise(read_text(hw))
            if f"{name} {version}" not in t.split("\n", 1)[0]:
                raise Fail(f"licenses/handwritten/{name}.txt is for another version than {name} {version}; "
                           f"check the package's licence and authors again, then update the file")
            texts.append(t)
            handwritten_used.append(f"{name} {version}")
            if "Apache-2.0" in spdx and not any("Apache License" in x for x in texts):
                texts.append(apache)
        if not texts:
            raise Fail(f"{name} {version} ships no licence file and has no licenses/handwritten/{name}.txt")
        for t in dict.fromkeys(texts):
            # Texts that differ only in spacing (indentation, line wrapping) are the same text: print one.
            key = re.sub(r"\s+", " ", t)
            groups.setdefault(key, [t, []])[1].append(f"{name} {version}")
        note = ""
        if name in ONLY_OPTION:
            note = f"used under {ONLY_OPTION[name][0]}"
        index.append((name, version, spdx or manifest.get("license-file"), note))
    return index, groups, handwritten_used


# ---------------------------------------------------------------------------------------------------
# Fonts

def check_own_fonts():
    fdir = os.path.join(ROOT, "assets", "fonts")
    have = sorted(f for f in os.listdir(fdir) if f.lower().endswith(".ttf"))
    if have != sorted(OWN_FONTS):
        raise Fail(f"assets/fonts holds {have}, but the notices cover {sorted(OWN_FONTS)}; "
                   f"add the new font's licence to tools/gen_notices.py and licenses/")
    for f in OWN_FONTS:
        with open(os.path.join(fdir, f), "rb") as fh:
            raw = fh.read()
        want = "Copyright 2022 The Noto Project Authors"
        if want.encode() not in raw and want.encode("utf-16-be") not in raw:
            raise Fail(f"assets/fonts/{f} does not carry the line {want!r} the notice repeats")
    src = read_text(os.path.join(ROOT, "crates", "wslauncher", "src", "ui", "theme.rs"))
    used = sorted(set(re.findall(r'fonts/([A-Za-z0-9_.-]+\.ttf)"', src)))
    if used != sorted(OWN_FONTS):
        raise Fail(f"theme.rs embeds {used}, but the notices cover {sorted(OWN_FONTS)}")


def fonts_section(crates):
    names = {n for n, _ in crates}
    if "epaint_default_fonts" not in names:
        raise Fail("epaint_default_fonts is not linked any more: remove its fonts from the notices by hand")
    check_own_fonts()
    out = []
    out.append("""Eight font files are embedded in WSLauncher and WSLauncher.exe (the launcher window). Five are the
launcher's own; three come with the egui user-interface library (crate epaint_default_fonts, feature
default_fonts) and stay behind them as fallback for symbols Noto lacks. The emoji fonts of egui
(feature monochrome_emoji_fonts) are NOT built in.

1. Noto Sans Regular, Bold and Black; Noto Sans Mono Regular and Bold (assets/fonts/*.ttf).
   Copyright 2022 The Noto Project Authors (https://github.com/notofonts/latin-greek-cyrillic)
   Licence: SIL Open Font License 1.1, below. The files are used as published (as .ttf).
   (The website folder docs/assets/fonts holds WOFF2 subsets of the same fonts; they are not in the programs.)

2. Hack Regular (egui's monospace font), version 3.003.
   Copyright (c) 2018 Source Foundry Authors / Copyright (c) 2003 by Bitstream, Inc. All Rights Reserved.
   Licence: MIT and the Bitstream Vera License (the DejaVu changes are public domain), below.

3. Ubuntu Light (egui's proportional font).
   Copyright 2011 Canonical Ltd.
   Licence: Ubuntu Font Licence 1.0, below.

4. egui-icons (five glyphs: Android, Windows, GitHub, "git" and Apple logos, in egui's private-use area),
   a subset of emoji-icon-font.
   Copyright (c) 2014 John Slegers
   Licence: MIT, below.""")
    out.append(titled("SIL Open Font License 1.1 (Noto Sans, Noto Sans Mono)", vendored("OFL-1.1.txt")))
    out.append(titled("Hack: MIT and Bitstream Vera licences", vendored("Hack-and-Bitstream-Vera.txt")))
    out.append(titled("Ubuntu Font Licence 1.0 (Ubuntu Light)", vendored("Ubuntu-Font-Licence-1.0.txt")))
    out.append(titled("emoji-icon-font, MIT (egui-icons)", vendored("emoji-icon-font-MIT.txt")))
    return "\n\n".join(out)


# ---------------------------------------------------------------------------------------------------
# Layout

RULE = "=" * 80
THIN = "-" * 80


def titled(title, body):
    return f"{THIN}\n{title}\n{THIN}\n\n{body}"


def section(title, body):
    return f"{RULE}\n{title}\n{RULE}\n\n{body}"


def wrap_list(items, indent="  ", width=100):
    lines, cur = [], indent
    for i, it in enumerate(items):
        piece = it + ("," if i < len(items) - 1 else "")
        if len(cur) + len(piece) + 1 > width and cur.strip():
            lines.append(cur.rstrip())
            cur = indent
        cur += piece + " "
    lines.append(cur.rstrip())
    return "\n".join(lines)


def build(index, groups, lock_hash, per_target, handwritten_used, crates):
    header = f"""WS Launcher: third-party notices
================================

WS Launcher itself is free software under the GNU Affero General Public License, version 3 only
(AGPL-3.0-only). Its licence is in the file LICENSE next to this one. The WS Launcher programs
(WSLauncher for Linux, WSLauncher.exe and WS Setup.exe for Windows) contain the third-party software
named below. This file reproduces the copyright notices and licence texts those licences ask to be
included with copies of the programs in binary form.

It is generated by tools/gen_notices.py from Cargo.lock (SHA-256 {lock_hash}),
`cargo tree` for both build targets, and the licence files of each crate's published package.

Contents
  1. Rust crates linked into the programs: {len(index)} crates, listed with their licence, then each licence text once
  2. The Rust standard library
  3. Fonts
  4. The MinGW-w64 runtime and winpthreads (the Windows programs, and the Windows program embedded in the Linux one)
  5. The GCC runtime library (libgcc, linked into the Windows programs)
  6. The Linux program's link-time runtime (Zig compiler-rt, LLVM libunwind)
  7. The glibc start files and stat wrappers in the Linux program (LGPL-2.1-or-later with a linking exception)

Every licence in this file is compatible with the AGPL-3.0-only for the combined programs. Where a crate
offers a choice of licences ("A OR B"), the programs may be used under either; the texts of the options its
package ships are printed. self_cell offers "Apache-2.0 OR GPL-2.0-only" and is used under Apache-2.0 only."""

    # --- 1. crates
    rows = []
    for name, version, spdx, note in index:
        where = ",".join(t for t, _ in per_target[(name, version)])
        rows.append(f"  {name} {version}  [{spdx}]" + (f"  ({note})" if note else "") + f"  {{{where}}}")
    idx_body = (f"The tags {{linux}} and {{windows}} say for which build target cargo links the crate: linux = the\n"
                f"Linux build of the launcher; windows = the Windows launcher and the Windows installer. The Linux\n"
                f"program WSLauncher also contains the Windows launcher (WSLauncher.exe) as its Proton game starter,\n"
                f"so it carries the code of every crate tagged windows as well: all crates listed here apply to it.\n"
                f"Crates marked '(hand-written text)' have a licence text written for this file; see below.\n\n"
                + "\n".join(rows))
    hw = set(handwritten_used)
    idx_body = "\n".join(
        (ln + "  (hand-written text)") if any(ln.startswith(f"  {h}  ") for h in hw) else ln
        for ln in idx_body.split("\n"))
    parts = [header, section("1. RUST CRATES", idx_body)]

    ordered = sorted(groups.values(),
                     key=lambda g: (-len(g[1]), sorted(g[1], key=str.lower)[0].lower(), g[0]))
    texts = []
    for i, (text, users) in enumerate(ordered, 1):
        users = sorted(users, key=str.lower)
        texts.append(f"{THIN}\nLicence text {i} of {len(ordered)}. Used by {len(users)} "
                     f"crate{'s' if len(users) != 1 else ''}:\n{wrap_list(users)}\n{THIN}\n\n{text}")
    parts.append("LICENCE TEXTS OF THE RUST CRATES\n================================\n\n" + "\n\n\n".join(texts))

    # --- 2. std
    std = vendored("Rust-standard-library-COPYRIGHT.txt")
    parts.append(section("2. THE RUST STANDARD LIBRARY",
                         "Every program contains parts of the Rust standard library (and libcore/liballoc), built with rustc.\n"
                         "The notice that the Rust project publishes for it follows. The Apache-2.0, MIT and Unicode-3.0 texts\n"
                         "it names are printed in part 1 of this file; the LLVM exception to Apache-2.0 is in part 6.\n\n" + std))

    # --- 3. fonts
    parts.append(section("3. FONTS", fonts_section(crates)))

    # --- 4. mingw
    parts.append(section("4. THE MINGW-W64 RUNTIME AND WINPTHREADS",
        "WSLauncher.exe and WS Setup.exe are built with MinGW-w64 and statically linked with its runtime\n"
        "(libmingw32, libmingwex and friends) and with winpthreads. The Linux program contains WSLauncher.exe as\n"
        "its Proton game starter, so it carries the same code. MinGW-w64 asks that the file\n"
        "COPYING.MinGW-w64-runtime.txt is included with binary copies; both of its licence files are printed\n"
        "here as shipped in the mingw-w64-crt package (the mingw-w64-winpthreads package ships the same two\n"
        "files, byte for byte).\n\n"
        + titled("COPYING.MinGW-w64-runtime.txt", vendored("MinGW-w64-runtime.txt")) + "\n\n"
        + titled("COPYING.MinGW-w64.txt", vendored("MinGW-w64.txt"))))

    # --- 5. gcc
    parts.append(section("5. THE GCC RUNTIME LIBRARY (LIBGCC)",
        "The Windows programs are linked statically with libgcc and libgcc_eh from GCC (exception handling and\n"
        "arithmetic helpers). Copyright (C) Free Software Foundation, Inc. These files are under the GNU General\n"
        "Public License version 3 or later WITH the GCC Runtime Library Exception 3.1, which allows them to be\n"
        "linked into programs under other licences. Source: https://gcc.gnu.org/. The exception and the GPL\n"
        "text follow.\n\n"
        + titled("GCC Runtime Library Exception, version 3.1", vendored("GCC-Runtime-Library-Exception-3.1.txt")) + "\n\n"
        + titled("GNU General Public License, version 3", vendored("GPL-3.0.txt"))))

    # --- 6. zig
    parts.append(section("6. THE LINUX PROGRAM'S LINK-TIME RUNTIME",
        "The Linux program is linked by Zig (through cargo-zigbuild) against glibc. Zig links two pieces of its\n"
        "own runtime into the program:\n"
        "  * compiler-rt (arithmetic and atomics helpers), Copyright (c) Zig contributors, MIT licence:\n\n"
        + indent(vendored("Zig-compiler-rt-MIT.txt")) + "\n\n"
        "  * LLVM libunwind (stack unwinding for panics), Copyright (c) LLVM Project contributors, Apache-2.0\n"
        "    WITH LLVM-exception. The LLVM project licence file follows (it also names its third-party parts):\n\n"
        + indent(vendored("LLVM-libunwind-LICENSE.txt"))))

    parts.append(glibc_section())

    return "\n\n\n".join(parts) + "\n"


# The files of the glibc sources that Zig ships (lib/libc/glibc in Zig 0.17.1) which the finished Linux program
# (built for glibc 2.28, GLIBC_FLOOR in build.sh) really contains, found in the program itself: the entry code
# `_start`, `.note.ABI-tag`, `__libc_csu_init` and `__libc_csu_fini`, and the five small stat wrappers that glibc
# older than 2.33 links into every program (libc_nonshared). Not in it: crti.o and crtn.o (the program has no
# .init or .fini section), atexit, at_quick_exit, pthread_atfork, mknod, fstat, lstat.
GLIBC_OBJECTS = [
    ("sysdeps/x86_64/start-2.33.S", "2001-2020", "_start, the entry point (crt1.o / Scrt1.o)"),
    ("csu/abi-note.S", "1997-2020", "the .note.ABI-tag section (the Linux kernel ABI the program needs)"),
    ("csu/elf-init-2.33.c", "2002-2020", "__libc_csu_init and __libc_csu_fini (run the init and fini arrays)"),
    ("io/stat-2.32.c", "1996-2020", "stat (libc_nonshared.a)"),
    ("io/stat64-2.32.c", "1996-2020", "stat64 (libc_nonshared.a)"),
    ("io/fstat64-2.32.c", "1996-2020", "fstat64 (libc_nonshared.a)"),
    ("io/lstat64-2.32.c", "1996-2020", "lstat64 (libc_nonshared.a)"),
    ("io/fstatat64-2.32.c", "2005-2020", "fstatat64 (libc_nonshared.a)"),
]
# The sentence of the files' licence header that makes linking them into a program free of the LGPL's relinking terms.
GLIBC_EXCEPTION = ("the Free Software Foundation gives you unlimited permission to link the compiled version of this "
                   "file with other programs, and to distribute those programs without any restriction coming from "
                   "the use of this file")


def glibc_section():
    header = vendored("glibc-start-files-header.txt")
    lgpl = vendored("LGPL-2.1.txt")
    flat = re.sub(r"\s+", " ", header)
    if GLIBC_EXCEPTION not in flat:
        raise Fail("licenses/glibc-start-files-header.txt no longer holds the linking exception of the glibc start files")
    if "Lesser General Public License" not in flat or "version 2.1" not in flat:
        raise Fail("licenses/glibc-start-files-header.txt does not name the LGPL version 2.1 or any later version")
    if not lgpl.startswith("GNU LESSER GENERAL PUBLIC LICENSE") or "Version 2.1, February 1999" not in lgpl.split("\n", 3)[2]:
        raise Fail("licenses/LGPL-2.1.txt is not the GNU Lesser General Public License, version 2.1")
    rows = "\n".join(f"  {path}  (Copyright (C) {years} Free Software Foundation, Inc.)\n      {what}"
                     for path, years, what in GLIBC_OBJECTS)
    return section("7. THE GLIBC START FILES AND STAT WRAPPERS IN THE LINUX PROGRAM",
        "The Linux program is built for glibc 2.28 and newer (build.sh, GLIBC_FLOOR). It uses the glibc of the\n"
        "computer it runs on (libc.so.6 and friends are not shipped here), but a few small pieces of glibc are\n"
        "linked INTO the program itself at build time, as they are into every program linked against glibc: the\n"
        "start-up code and a few wrappers that glibc keeps in libc_nonshared.a. Zig (through cargo-zigbuild) builds\n"
        "them from the copies of the glibc sources that it ships (lib/libc/glibc). They were found by reading the\n"
        "finished program: the entry code, the ABI note, __libc_csu_init and __libc_csu_fini, and five wrappers\n"
        "that call __xstat, __xstat64, __fxstat64, __lxstat64 and __fxstatat64 in libc.so.6. These are the source\n"
        "files, with the copyright line of each:\n\n"
        + rows + "\n\n"
        "Copyright holder: the Free Software Foundation, Inc. (the GNU C Library). Licence: GNU Lesser General\n"
        "Public License, version 2.1 or (at your option) any later version (LGPL-2.1-or-later), WITH the linking\n"
        "exception printed in the header below. Source: https://www.gnu.org/software/libc/. The exception says:\n\n"
        + indent(textwrap.fill('"' + GLIBC_EXCEPTION[0].upper() + GLIBC_EXCEPTION[1:] + '."', width=96)) + "\n\n"
        "So linking these compiled files into the program puts no condition of the LGPL on the program as a\n"
        "whole; it stays under the AGPL-3.0-only. The same header is on every file listed (csu/abi-note.S lacks\n"
        "only the paragraph that tells people who modify a file that they need not keep the exception). The\n"
        "header of csu/elf-init-2.33.c follows, then the licence text.\n\n"
        + titled("Licence header of the glibc start files (csu/elf-init-2.33.c)", header) + "\n\n"
        + titled("GNU Lesser General Public License, version 2.1", lgpl))


def indent(text):
    return "\n".join(("    " + ln) if ln else ln for ln in text.split("\n"))


def main():
    ap = argparse.ArgumentParser(description="Generate THIRD-PARTY-NOTICES.txt (offline).")
    ap.add_argument("--out", default=OUT_DEFAULT)
    ap.add_argument("--check", action="store_true", help="do not write; exit 1 if the file differs")
    ap.add_argument("--cargo", default="cargo", help="the cargo command, e.g. 'cargo' or '/path/q.sh cargo'")
    ap.add_argument("--registry", help="folder with the unpacked crates (default: $CARGO_HOME/registry/src/index.crates.io-*)")
    ap.add_argument("--tree-linux", help="saved cargo tree output for x86_64-unknown-linux-gnu: " + TREE_FORMAT_HELP)
    ap.add_argument("--tree-windows", help="saved cargo tree output for x86_64-pc-windows-gnu")
    args = ap.parse_args()
    try:
        lock, lock_hash = read_lock()
        saved = {"x86_64-unknown-linux-gnu": args.tree_linux, "x86_64-pc-windows-gnu": args.tree_windows}
        per_crate = {}
        for triple, pkgs in TARGETS:
            if saved[triple]:
                out = read_text(saved[triple])
            else:
                out = run_tree(args.cargo, triple, pkgs)
            short = "linux" if "linux" in triple else "windows"
            for key in parse_tree(out, triple):
                per_crate.setdefault(key, []).append(short)
        for key in per_crate:
            p = lock.get(key)
            if p is None:
                raise Fail(f"{key[0]} {key[1]} is in the cargo tree but not in Cargo.lock")
            if p.get("source") != REGISTRY_SOURCE:
                raise Fail(f"{key[0]} {key[1]} has the source {p.get('source')!r}, not the crates.io registry")
        crates = sorted(per_crate)
        index, groups, handwritten_used = collect(registry_dir(args.registry), crates)
        per_target = {k: [(t, True) for t in sorted(v)] for k, v in per_crate.items()}
        text = build(index, groups, lock_hash, per_target, handwritten_used, crates)
    except Fail as e:
        print(f"gen_notices: {e}", file=sys.stderr)
        return 1
    if args.check:
        try:
            old = read_text(args.out)
        except Fail:
            old = None
        if old != text:
            print(f"gen_notices: {args.out} is out of date; run: python3 -I tools/gen_notices.py", file=sys.stderr)
            return 1
        print(f"gen_notices: {args.out} is up to date ({len(index)} crates)")
        return 0
    with open(args.out, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    print(f"gen_notices: wrote {args.out}: {len(index)} crates, {len(groups)} licence texts, {len(text)} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
