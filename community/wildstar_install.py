#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""
wildstar_install.py: reference installer for the WildStar 16042 client, in the WS Launcher mirror format.

It downloads the mirror from the CDN (or reads a local copy of it) and builds a complete client folder,
the same way WS Launcher does: every loose file is copied out of the block store by its
SHA-1 and stamped with its official timestamp, and every .archive is reassembled from its layout recipe.

    python3 wildstar_install.py install  <empty folder>                  # download from the CDN, then build
    python3 wildstar_install.py install  <empty folder> --source <dir>   # build from a local mirror copy
    python3 wildstar_install.py download <cache folder>                  # only download and check the mirror

Needs Python 3.9 or later and nothing else. Runs on Windows, Linux and macOS.

The .index/.archive container format is documented from Nexus.Archive by Jason Couture (GPL-3.0),
https://github.com/jasoncouture/Nexus.Archive . This script is released under the GPL-3.0 or later.
"""
import argparse
import hashlib
import http.client
import json
import mmap
import os
import re
import shutil
import struct
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

CDN_URL = "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/"
USER_AGENT = "WildStarReferenceInstaller/1.0"
GIB = 1024 ** 3
INSTALL_BYTES = 17 * GIB                     # the finished client is 17.7 GB (16.5 GiB)

SAFE_PATH = re.compile(r"^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
REQUIRED = ("blocks.pack", "blocks.idx", "16042/Patch.index.bin", "16042/Bootstrap.index.bin")

# Modules stored as one .archive (rebuilt from layouts/<module>.layout), and the folder it goes in.
ARCHIVE_MODULES = {"ClientData": "Patch", "ClientDataEN": "Patch", "ClientDataDE": "Patch",
                   "ClientDataFR": "Patch", "LauncherData": "Bootstrap"}
# Modules written as loose files; the folder has the module's name.
LOOSE_MODULES = {"Client64", "Client", "Launcher"}
# The two root indexes and the folder each one lives in.
ROOTS = (("Patch.index", "Patch"), ("Bootstrap.index", "Bootstrap"))

FILETIME_UNIX_EPOCH = 116444736000000000     # Windows FILETIME (100 ns since 1601) of 1970-01-01


def say(msg):
    print(msg, flush=True)


# ---------------------------------------------------------------------------------------------------------
# Download
# ---------------------------------------------------------------------------------------------------------

def http_get(url, start=0):
    headers = {"User-Agent": USER_AGENT, "Cache-Control": "no-cache"}
    if start:
        headers["Range"] = f"bytes={start}-"
    return urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=60)


def load_manifest(base_url):
    with http_get(base_url + "manifest.json") as r:
        manifest = json.loads(r.read().decode("utf-8"))
    files = manifest.get("files") or []
    if not files:
        raise ValueError("the manifest lists no files")
    seen = set()
    for f in files:
        path, size, sha = f.get("path"), f.get("size"), f.get("sha256")
        if not isinstance(path, str) or not SAFE_PATH.match(path):
            raise ValueError(f"unsafe path in the manifest: {path!r}")
        try:
            safe_parts(path)                       # the same rules as index names: ".", "..", device names, a trailing "."
        except ValueError:
            raise ValueError(f"unsafe path in the manifest: {path!r}") from None
        if not isinstance(size, int) or size < 0 or not isinstance(sha, str) or not HEX64.match(sha):
            raise ValueError(f"bad manifest entry for {path}")
        if path.lower() in seen:
            raise ValueError(f"the manifest lists {path} twice")
        seen.add(path.lower())
    for need in REQUIRED:
        if need.lower() not in seen:
            raise ValueError(f"the manifest is missing {need}")
    return manifest


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 22):
            h.update(chunk)
    return h.hexdigest()


def is_done(dest, f):
    """A finished file has its .sha256 marker, written only after its checksum matched."""
    marker = dest + ".sha256"
    if not (os.path.isfile(dest) and os.path.isfile(marker)) or os.path.getsize(dest) != f["size"]:
        return False
    with open(marker, encoding="ascii") as m:
        return m.read().strip() == f["sha256"]


class LocalFileError(Exception):
    """A problem with a file on this computer (disk full, no permission). Retrying cannot fix it."""


class _BadRange(Exception):
    """A 206 answer whose Content-Range cannot be trusted: the partial file is thrown away and fetched again."""


CONTENT_RANGE = re.compile(r"^bytes (\d+)-(\d+)/(\d+|\*)$", re.IGNORECASE)


def is_retryable_http(code):
    """Server-side trouble and "slow down" answers are worth another try; every other 4xx is final."""
    return code >= 500 or code in (408, 429)


def check_content_range(header, have, f):
    """Checks the Content-Range of a 206 answer against what was asked for. Returns the number of bytes it covers."""
    size = f["size"]
    m = CONTENT_RANGE.match((header or "").strip())
    if not m:
        raise _BadRange("the server sent a partial answer without a usable Content-Range")
    start, end, total = int(m.group(1)), int(m.group(2)), m.group(3)
    if end < start:
        raise _BadRange("the server sent a Content-Range that ends before it starts")
    if start != have:
        raise _BadRange(f"the server sent bytes from {start} when {have} were asked for")
    if total != "*" and int(total) != size:
        raise ValueError(f"{f['path']} is {total} bytes on the server but the manifest says {size}")
    if end >= size:
        raise ValueError(f"{f['path']} is larger on the server than the manifest says")
    return end - start + 1


def receive(r, f, part, have):
    """Stores the body of an answer in the .part file. Returns None when the body was read to its end, or a
    short text for a network problem (the caller retries). A file problem raises LocalFileError."""
    size, path = f["size"], f["path"]
    limit = size
    if r.status == 206:
        limit = have + check_content_range(r.headers.get("Content-Range"), have, f)
    elif r.status != 200:
        return f"the server answered HTTP {r.status}"
    elif have:                                         # the server ignored the Range request: start over
        have = 0
    try:
        out = open(part, "ab" if have else "wb")
    except OSError as e:
        raise LocalFileError(f"could not write {part}: {e}") from None
    with out:
        last = time.monotonic()
        while True:
            try:
                chunk = r.read(1 << 20)
            except (OSError, http.client.HTTPException) as e:      # the connection broke: a network problem
                return str(e) or type(e).__name__
            if not chunk:
                return None
            if have + len(chunk) > limit:
                if r.status == 206:
                    raise _BadRange("the server sent more bytes than its Content-Range says")
                raise ValueError(f"{path} is larger on the server than the manifest says")
            try:
                out.write(chunk)
            except OSError as e:
                raise LocalFileError(f"could not write {part}: {e}") from None
            have += len(chunk)
            if size > 100_000_000 and time.monotonic() - last > 5:
                last = time.monotonic()
                say(f"  {path}: {have / 1e9:.2f} of {size / 1e9:.2f} GB")


def try_once(base_url, f, part, have):
    """One request. Returns None when the body arrived, or a short text for a problem worth retrying.
    Anything that retrying cannot fix (HTTP 404, a full disk, a size that disagrees) is raised."""
    try:
        r = http_get(base_url + f["path"], have)
    except urllib.error.HTTPError as e:
        e.close()
        if e.code == 416 and have:                     # our partial file does not fit the server's file
            os.remove(part)
            return "the partial file does not fit the server's file; starting again"
        if is_retryable_http(e.code):
            return f"HTTP {e.code}"
        raise IOError(f"the server answered HTTP {e.code} for {f['path']}") from None
    except (urllib.error.URLError, http.client.HTTPException, OSError) as e:
        return str(e) or type(e).__name__             # no connection, no DNS, a timeout: a network problem
    try:
        with r:
            return receive(r, f, part, have)
    except _BadRange as e:
        if os.path.exists(part):
            os.remove(part)
        return str(e)


def fetch(base_url, cache, f):
    dest = os.path.join(cache, *f["path"].split("/"))
    if is_done(dest, f):
        return
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    part, size = dest + ".part", f["size"]
    if size == 0:                                          # nothing to download: an empty part is the file,
        try:                                               # also over a stale non-empty one left by an older manifest
            open(part, "wb").close()
        except OSError as e:
            raise LocalFileError(f"could not write {part}: {e}") from None
    error = "the connection closed early"
    attempt = 0                                            # 0 = first try, 1..12 = retries, 13 = a last look
    while True:
        have = os.path.getsize(part) if os.path.exists(part) else 0
        if have > size:
            os.remove(part)
            have = 0
        if have == size:
            break
        if attempt == 13:
            raise IOError(f"could not download {f['path']} ({error})")
        if attempt:
            wait = min(30, 1 << min(attempt - 1, 5))
            say(f"  connection problem ({error}), retrying in {wait} s")
            time.sleep(wait)
        error = try_once(base_url, f, part, have) or "the connection closed early"
        now = os.path.getsize(part) if os.path.exists(part) else 0
        # Like the launcher: a try that brought new bytes gives the retry budget back, so a 17 GB pack on a
        # flaky line is not abandoned after 12 drops that each made progress. Tries with no progress still run out.
        attempt = 1 if now > have else attempt + 1

    say(f"  checking {f['path']}")
    if sha256_of(part) != f["sha256"]:
        os.remove(part)
        raise ValueError(f"{f['path']} does not match its checksum and was deleted; run again")
    os.replace(part, dest)
    with open(dest + ".sha256", "w", encoding="ascii") as m:
        m.write(f["sha256"])


def download(base_url, cache, need_install_space_in=None):
    say(f"Reading the manifest from {base_url}")
    manifest = load_manifest(base_url)
    files = sorted(manifest["files"], key=lambda f: f["size"])      # small files first, the pack last
    left = 0
    for f in files:
        dest = os.path.join(cache, *f["path"].split("/"))
        if not is_done(dest, f):
            left += f["size"] - (os.path.getsize(dest + ".part") if os.path.exists(dest + ".part") else 0)
    check_space(cache, left, need_install_space_in)
    say(f"Downloading {len(files)} files ({left / 1e9:.1f} GB still to fetch) into {cache}")
    for f in files:
        fetch(base_url, cache, f)
    say("Download complete; every file matches the manifest.")


def check_space(cache, download_left, install_dir):
    os.makedirs(cache, exist_ok=True)
    need = {cache: download_left}
    if install_dir:
        if os.stat(install_dir).st_dev == os.stat(cache).st_dev:
            need[cache] += INSTALL_BYTES
        else:
            need[install_dir] = INSTALL_BYTES
    for where, n in need.items():
        free = shutil.disk_usage(where).free
        if free < n:
            raise OSError(f"not enough space in {where}: needs {n / GIB:.1f} GiB, has {free / GIB:.1f} GiB")


# ---------------------------------------------------------------------------------------------------------
# Paths from the mirror are data, not trusted: the same rules as the WS Launcher (archive.rs, SPEC-A 6.4)
# ---------------------------------------------------------------------------------------------------------

DEVICE_NAMES = {"CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"}
DEVICE_DIGITS = "123456789¹²³"       # COM1-COM9 and LPT1-LPT9, also with a superscript digit


def is_reserved_device_name(component):
    """True for a Windows device name (CON, NUL, COM1, ...), any case, with or without an extension (nul.txt)."""
    stem = component.split(".")[0].rstrip(" ").upper()      # Windows ignores spaces before the dot: "nul .txt" is NUL
    if stem in DEVICE_NAMES:
        return True
    return len(stem) == 4 and stem[:3] in ("COM", "LPT") and stem[3] in DEVICE_DIGITS


def safe_parts(name):
    """Splits a name that came out of an index into its path parts, or raises ValueError if it is not a plain
    relative path. Refused: empty names and parts, ".", "..", a leading "/", backslashes, NUL, ":" (a drive such
    as C: or an NTFS stream), a part ending in "." or a space (Windows renames it), and device names.
    The rule is the same on every system, so a mirror that is harmless on Linux is not a trap on Windows."""
    bad = ValueError(f"unsafe path in the mirror: {name[:120]!r}")
    if not isinstance(name, str) or not name or name.startswith("/") or "\0" in name or "\\" in name:
        raise bad
    parts = name.split("/")
    for c in parts:
        if c in ("", ".", "..") or ":" in c or c.endswith((".", " ")) or is_reserved_device_name(c):
            raise bad
    return parts


def safe_target(root, *names):
    """root joined with the checked parts of every name. Last guard: the real path (symbolic links followed)
    must still lie strictly inside root, so even a link planted in the install folder cannot lead a write out."""
    parts = []
    for n in names:
        parts.extend(safe_parts(n))
    path = os.path.join(root, *parts)
    real_root, real = os.path.realpath(root), os.path.realpath(path)
    try:
        inside = real != real_root and os.path.commonpath([real_root, real]) == real_root
    except ValueError:                                     # a different drive on Windows
        inside = False
    if not inside:
        raise ValueError(f"refusing to write outside the install folder: {path[:200]!r}")
    return path


# ---------------------------------------------------------------------------------------------------------
# The mirror: blocks.idx + blocks.pack, 16042/<Name>.bin pointers, layouts/<Module>.layout
# ---------------------------------------------------------------------------------------------------------

IDX_ENTRY = 32


def parse_blocks_idx(idx, pack_len):
    """{SHA-1: (offset, size)} from blocks.idx, checked as the launcher does: the length, no negative values,
    and every block inside blocks.pack. A hash listed twice keeps the later entry."""
    if len(idx) < 4:
        raise ValueError("blocks.idx is too short")
    count = struct.unpack_from("<i", idx, 0)[0]
    if count < 0:
        raise ValueError("blocks.idx has a negative block count")
    need = 4 + IDX_ENTRY * count
    if len(idx) < need:
        raise ValueError(f"blocks.idx is {len(idx)} bytes but its {count} entries need {need}")
    index = {}
    for k in range(count):
        o = 4 + IDX_ENTRY * k
        offset, size = struct.unpack_from("<qi", idx, o + 20)    # SHA-1 (20), offset int64, size int32
        if offset < 0 or size < 0:
            raise ValueError(f"blocks.idx entry {k} has a negative offset or size")
        if offset + size > pack_len:
            raise ValueError(f"blocks.idx entry {k} ({idx[o:o + 20].hex()}) lies outside blocks.pack")
        index[idx[o:o + 20]] = (offset, size)
    return index


class Mirror:
    def __init__(self, root):
        self.root = root
        with open(os.path.join(root, "blocks.idx"), "rb") as f:
            idx = f.read()
        self._file = open(os.path.join(root, "blocks.pack"), "rb")
        self.pack = b""
        try:
            pack_len = os.fstat(self._file.fileno()).st_size
            self.index = parse_blocks_idx(idx, pack_len)
            if pack_len:                                   # an empty file cannot be mapped
                self.pack = mmap.mmap(self._file.fileno(), 0, access=mmap.ACCESS_READ)
        except BaseException:
            self._file.close()
            raise

    def block(self, sha1):
        entry = self.index.get(sha1)
        if entry:
            off, size = entry
            return self.pack[off:off + size]
        try:
            with open(os.path.join(self.root, "16042", sha1.hex() + ".bin"), "rb") as f:   # loose-block fallback
                return f.read()
        except FileNotFoundError:
            raise ValueError(f"block {sha1.hex()} is not in the mirror "
                             f"(not in blocks.pack and no 16042/{sha1.hex()}.bin)") from None

    def pointer(self, name):
        """16042/<name>.bin holds the 20-byte SHA-1 of a root block."""
        with open(os.path.join(self.root, "16042", name + ".bin"), "rb") as f:
            data = f.read(20)
        if len(data) != 20:
            raise ValueError(f"16042/{name}.bin is not a 20-byte hash")
        return data

    def layout(self, module):
        return os.path.join(self.root, "layouts", module + ".layout")

    def close(self):
        if not isinstance(self.pack, bytes):
            self.pack.close()
        self._file.close()


# ---------------------------------------------------------------------------------------------------------
# WildStar .index files (container "KCAP", root type "AIDX")
# ---------------------------------------------------------------------------------------------------------

INDEX_HEADER_SIZE = 568
MAX_FOLDER_DEPTH = 64                                       # real indexes nest 1 deep; this only stops hostile loops
FILETIME_MAX = 2_650_467_743_999_999_999                    # 9999-12-31, the last time the client accepts


def read_index(path):
    """Returns [(relative path with '/', SHA-1 bytes, FILETIME, uncompressed size)] for every file listed.
    Every offset, count, name and time is checked; a damaged or hostile index raises ValueError."""
    with open(path, "rb") as f:
        data = f.read()
    try:
        return parse_index(path, data)
    except (struct.error, IndexError, UnicodeDecodeError, RecursionError) as e:
        raise ValueError(f"{path} is damaged ({e})") from None


def parse_index(path, data):
    if data[:4] != b"KCAP":
        raise ValueError(f"{path} is not a WildStar index (no KCAP signature)")
    if len(data) < INDEX_HEADER_SIZE:
        raise ValueError(f"{path} is too short to be an index")
    # header: signature u32, version u32, 512 reserved bytes, then the data header at offset 520:
    # file size u64, reserved u64, block table offset u64, block count i64, root block index i64, guard u64
    _, _, table_off, block_count, root_block, _ = struct.unpack_from("<QQQqqQ", data, 520)
    if block_count < 0 or table_off + 16 * block_count > len(data):
        raise ValueError(f"{path} has a block table outside the file")
    blocks = []
    for i in range(block_count):
        off, size = struct.unpack_from("<QQ", data, table_off + 16 * i)       # offset, size
        if off + size > len(data):
            raise ValueError(f"{path}: block {i} lies outside the file")
        blocks.append((off, size))

    def block(i):
        if not 0 <= i < len(blocks):
            raise ValueError(f"{path}: block index {i} is out of range")
        off, size = blocks[i]
        return data[off:off + size]

    root = block(root_block)
    if len(root) < 16:
        raise ValueError(f"{path}: the root record is truncated")
    archive_type, _version = struct.unpack_from("<II", root, 0)
    if archive_type != 0x41494458:                                  # "AIDX"
        raise ValueError(f"{path} is not an index (root type {archive_type:#x})")
    top_folder = struct.unpack_from("<i", root, 12)[0]             # type, version, build/count, folder block

    files = []
    seen = set()

    def walk(block_no, prefix, depth):
        if depth > MAX_FOLDER_DEPTH:
            raise ValueError(f"{path}: folders are nested too deeply")
        if block_no in seen:
            raise ValueError(f"{path}: folder block {block_no} is referenced twice")
        seen.add(block_no)
        b = block(block_no)
        n_dirs, n_files = struct.unpack_from("<ii", b, 0)
        if n_dirs < 0 or n_files < 0:
            raise ValueError(f"{path}: a folder block has a negative entry count")
        names_at = 8 + 8 * n_dirs + 56 * n_files                   # the name table follows the entries
        if names_at > len(b):
            raise ValueError(f"{path}: a folder block is shorter than its entry count")

        def name(off):
            if not 0 <= off < len(b) - names_at:
                raise ValueError(f"{path}: a name offset lies outside its folder block")
            end = b.find(b"\0", names_at + off)
            if end < 0:
                raise ValueError(f"{path}: a name is not terminated")
            return b[names_at + off:end].decode("utf-8")

        subdirs = [struct.unpack_from("<Ii", b, 8 + 8 * k) for k in range(n_dirs)]    # name offset, block
        for k in range(n_files):
            o = 8 + 8 * n_dirs + 56 * k
            # name offset i32, flags u32, FILETIME i64, uncompressed i64, compressed i64, SHA-1 20, reserved u32
            name_off, _flags, filetime, usize, csize = struct.unpack_from("<iIqqq", b, o)
            rel = prefix + name(name_off)
            safe_parts(rel)                                        # nothing unsafe leaves this function
            if not 0 <= filetime <= FILETIME_MAX:
                raise ValueError(f"{path}: {rel} has an invalid file time ({filetime})")
            if usize < 0 or csize < 0:
                raise ValueError(f"{path}: {rel} has a negative size")
            files.append((rel, b[o + 32:o + 52], filetime, usize))
        for name_off, sub_block in subdirs:
            folder = prefix + name(name_off)
            safe_parts(folder)
            walk(sub_block, folder + "/", depth + 1)

    walk(top_folder, "", 0)
    return files


def set_mtime(path, filetime):
    ns = (filetime - FILETIME_UNIX_EPOCH) * 100
    os.utime(path, ns=(ns, ns))


def write_file(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)


def assemble_archive(mirror, layout_path, out_path):
    """Follows a layout recipe: 16-byte header ("NXLY", total size u64, block-record count u32), then records
    until tag 2 (or the end of the file). Tag 0: int32 length + that many raw bytes. Tag 1: 20-byte SHA-1 +
    int32 size, copy that block's first size bytes. Checked as the launcher does: only tags 0, 1 and 2, no
    negative length, nothing past the end of the layout, a block never shorter than asked, and the finished
    size and block count equal to the header. The archive is written to a .part file and renamed only when
    every check passed, so a bad recipe never leaves a believable archive behind."""
    with open(layout_path, "rb") as f:
        lay = f.read()
    if len(lay) < 16:
        raise ValueError(f"{layout_path} is too short to be a layout")
    if lay[:4] != b"NXLY":
        raise ValueError(f"{layout_path} is not a layout (no NXLY signature)")
    total_size, ref_count = struct.unpack_from("<QI", lay, 4)
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    tmp = out_path + ".part"
    try:
        with open(tmp, "wb", buffering=1 << 22) as out:
            write_layout(mirror, lay, layout_path, out, total_size, ref_count)
        os.replace(tmp, out_path)
    except BaseException:
        if os.path.exists(tmp):
            os.remove(tmp)
        raise


def write_layout(mirror, lay, layout_path, out, total_size, ref_count):
    i, written, refs = 16, 0, 0
    while i < len(lay):                                   # the end of the file also ends the layout
        tag = lay[i]
        i += 1
        if tag == 2:
            break
        if tag == 0:
            if i + 4 > len(lay):
                raise ValueError(f"{layout_path} ends early")
            n = struct.unpack_from("<i", lay, i)[0]
            i += 4
            if n < 0:
                raise ValueError(f"{layout_path} has a negative literal length")
            if n > len(lay) - i:
                raise ValueError(f"{layout_path} ends early")
            out.write(lay[i:i + n])
            i += n
            written += n
        elif tag == 1:
            if i + 24 > len(lay):
                raise ValueError(f"{layout_path} ends early")
            sha1 = lay[i:i + 20]
            size = struct.unpack_from("<i", lay, i + 20)[0]
            i += 24
            if size < 0:
                raise ValueError(f"{layout_path} has a negative block size")
            block = mirror.block(sha1)
            if len(block) < size:
                raise ValueError(f"block {sha1.hex()} is shorter than the layout needs")
            out.write(block[:size])
            written += size
            refs += 1
        else:
            raise ValueError(f"{layout_path}: unknown record tag {tag} at byte {i - 1}")
    if written != total_size:
        raise ValueError(f"{layout_path}: the rebuilt archive would be {written} bytes but the layout says {total_size}")
    if refs != ref_count:
        raise ValueError(f"{layout_path}: it has {refs} block records but its header says {ref_count}")


# ---------------------------------------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------------------------------------

def build(mirror_dir, dest):
    """Builds the client in dest. Returns a list of loud warnings for things that did not stop the build.
    Anything in the warnings that starts with "MISSING ARCHIVE" means the client is not complete."""
    warnings = []
    mirror = Mirror(mirror_dir)
    try:
        for folder in ("Patch", "Bootstrap", "Client64", "Client", "Launcher"):
            os.makedirs(os.path.join(dest, folder), exist_ok=True)

        # 1. the root indexes, through their pointer files
        for name, folder in ROOTS:
            write_file(safe_target(dest, folder, name), mirror.block(mirror.pointer(name)))
        # 2. the original launcher program (some mirrors do not carry it; the client does not need it to run)
        exe = os.path.join(mirror_dir, "Wildstar.exe")
        if os.path.isfile(exe):
            shutil.copyfile(exe, os.path.join(dest, "Wildstar.exe"))
        else:
            warnings.append("Wildstar.exe is not in the mirror, so Wildstar.exe was NOT installed "
                            "(the client folder has no launcher exe).")

        # 3. every module listed by the root indexes
        with ThreadPoolExecutor(max_workers=min(16, (os.cpu_count() or 4))) as pool:
            for name, folder in ROOTS:
                for child, sha1, filetime, _ in read_index(os.path.join(dest, folder, name)):
                    child_path = safe_target(dest, folder, child)
                    write_file(child_path, mirror.block(sha1))             # the module's own .index
                    set_mtime(child_path, filetime)                        # the client checks this time
                    module = child[:-6] if child.endswith(".index") else child

                    if module in ARCHIVE_MODULES:
                        if not os.path.isfile(mirror.layout(module)):
                            warnings.append(f"MISSING ARCHIVE: layouts/{module}.layout is not in the mirror, so "
                                            f"{ARCHIVE_MODULES[module]}/{module}.archive was NOT built.")
                            continue
                        out = safe_target(dest, ARCHIVE_MODULES[module], module + ".archive")
                        say(f"  building {ARCHIVE_MODULES[module]}/{module}.archive")
                        assemble_archive(mirror, mirror.layout(module), out)   # archives keep install time
                    elif module in LOOSE_MODULES:
                        entries = read_index(child_path)
                        say(f"  writing {module}/ ({len(entries)} files)")

                        def one(entry, module=module):
                            rel, file_sha1, file_time, usize = entry
                            data = mirror.block(file_sha1)
                            if len(data) != usize or hashlib.sha1(data).digest() != file_sha1:
                                raise ValueError(f"{module}/{rel}: block does not match the index")
                            p = safe_target(dest, module, rel)
                            write_file(p, data)
                            set_mtime(p, file_time)        # MUST equal the index time or the client refuses it
                        list(pool.map(one, entries))
    finally:
        mirror.close()
    return warnings


def has_files(folder):
    if not os.path.isdir(folder):
        return False
    with os.scandir(folder) as it:
        return any(True for _ in it)


# A marker file tells the next run that the folder holds an unfinished build made by this script.
MARKER = ".wildstar_install_unfinished"
OWN_NAMES = ("Patch", "Bootstrap", "Client64", "Client", "Launcher", "Wildstar.exe", MARKER)


def prepare_install_folder(dest):
    """Makes sure dest is empty. A folder left by an interrupted or failed build of this script (it has the
    marker) is cleared first, but only the names this script creates; anything else makes it stop."""
    if not has_files(dest):
        return
    names = os.listdir(dest)
    if MARKER not in names:
        raise OSError(f"{dest} is not empty; choose an empty folder")
    other = sorted(n for n in names if n not in OWN_NAMES)
    if other:
        raise OSError(f"{dest} holds an unfinished install, but also files that are not from it "
                      f"({', '.join(other[:5])}). Delete the folder yourself, or move those files away, then run again")
    say(f"{dest} holds an unfinished install from an earlier run; clearing it")
    for n in names:
        p = os.path.join(dest, n)
        if os.path.isdir(p) and not os.path.islink(p):
            shutil.rmtree(p)
        else:
            os.remove(p)


def main():
    ap = argparse.ArgumentParser(description="Download and build the WildStar 16042 client (WS Launcher format).")
    sub = ap.add_subparsers(dest="cmd", required=True)
    ins = sub.add_parser("install", help="build a client into an empty folder")
    ins.add_argument("dest", help="the empty folder to install into")
    ins.add_argument("--source", help="a local mirror folder to build from (default: download from the CDN)")
    ins.add_argument("--url", default=CDN_URL, help="the mirror's base URL (default: the WS Launcher CDN)")
    ins.add_argument("--cache", help="where downloads go (default: <dest>.download next to the install folder)")
    ins.add_argument("--keep-pack", action="store_true", help="keep the 17.6 GB blocks.pack after installing")
    dl = sub.add_parser("download", help="only download and check the mirror")
    dl.add_argument("cache", help="the folder to download into")
    dl.add_argument("--url", default=CDN_URL)
    a = ap.parse_args()

    phase, dest, mirror_dir = "start", None, None
    try:
        if a.cmd == "download":
            download(a.url if a.url.endswith("/") else a.url + "/", os.path.abspath(a.cache))
            return 0

        dest = os.path.abspath(a.dest)
        prepare_install_folder(dest)
        os.makedirs(dest, exist_ok=True)
        started = time.monotonic()
        phase = "download"
        if a.source:
            mirror_dir = os.path.abspath(a.source)
            if shutil.disk_usage(dest).free < INSTALL_BYTES:
                raise OSError(f"not enough space in {dest}: needs {INSTALL_BYTES / GIB:.0f} GiB")
        else:
            mirror_dir = os.path.abspath(a.cache or dest.rstrip("/\\") + ".download")
            download(a.url if a.url.endswith("/") else a.url + "/", mirror_dir, dest)
        say(f"Building the client in {dest}")
        phase = "build"
        with open(os.path.join(dest, MARKER), "w", encoding="ascii") as m:
            m.write("This install did not finish. Run the same wildstar_install.py command again to clear it and rebuild.\n")
        warnings = build(mirror_dir, dest)
        for w in warnings:
            say(f"WARNING: {w}")
        if not os.path.isfile(os.path.join(dest, "Client64", "WildStar64.exe")):
            raise RuntimeError("the build finished but Client64/WildStar64.exe is missing")
        if any(w.startswith("MISSING ARCHIVE") for w in warnings):
            raise RuntimeError("the install is INCOMPLETE: at least one .archive was not built (see the warnings above)")
        os.remove(os.path.join(dest, MARKER))                  # only a finished install loses its marker
        phase = "done"
        if not a.source and not a.keep_pack:
            for p in ("blocks.pack", "blocks.pack.sha256"):
                if os.path.exists(os.path.join(mirror_dir, p)):
                    os.remove(os.path.join(mirror_dir, p))
            say("Deleted the downloaded blocks.pack (use --keep-pack to keep it).")
        say(f"Install complete in {time.monotonic() - started:.0f} s: {dest}")
        return 0
    except KeyboardInterrupt:
        if phase == "build":
            say(f"Stopped while building. The download is kept. Run the same command again: it clears the "
                f"unfinished files in {dest} and builds again.")
        else:
            say("Stopped. Run the same command again to continue the download.")
        return 130
    except Exception as e:                                   # one clear line for the user, not a traceback
        say(f"FAILED: {e}")
        if phase == "build":
            if isinstance(e, (ValueError, RuntimeError)):
                # The mirror's own data is wrong (unsafe or damaged files, a missing layout): running again
                # without changing it would fail the same way.
                say(f"The download ({mirror_dir}) is kept, but the mirror itself has the problem above, so the same "
                    f"command fails the same way until the mirror is fixed or downloaded again. Then run the same "
                    f"command again: it clears the unfinished files in {dest} and builds again.")
            else:
                say(f"The download ({mirror_dir}) is kept. Run the same command again: it clears the unfinished "
                    f"files in {dest} and builds again.")
        return 1


if __name__ == "__main__":
    sys.exit(main())
