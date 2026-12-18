# SPDX-License-Identifier: GPL-3.0-or-later
"""Shared helpers for the wildstar_install.py tests: loads the script and builds SYNTHETIC mirrors in temp
folders (invented names and bytes only, nothing from the real CDN)."""
import hashlib
import importlib.util
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(os.path.dirname(HERE), "wildstar_install.py")

FILETIME_EPOCH = 116444736000000000
GOOD_TIME = FILETIME_EPOCH + 1_600_000_000 * 10_000_000      # 2020-09-13, whole seconds


def load_script():
    """python3 -I leaves the script folder off sys.path, so the module is loaded by path."""
    spec = importlib.util.spec_from_file_location("wildstar_install_under_test", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def sha1(data):
    return hashlib.sha1(data).digest()


# ---- KCAP index builder -----------------------------------------------------------------------------------

def build_index(files, child_dirs=None):
    """files: [(path, sha1, filetime, usize)]; the path may hold hostile text. Folders are made from the '/'
    parts, an empty part makes a folder with an empty name. Returns the bytes of a KCAP/AIDX file."""
    tree = {"dirs": {}, "files": []}
    for path, h, ft, usize in files:
        node = tree
        parts = path.split("/")
        for d in parts[:-1]:
            node = node["dirs"].setdefault(d, {"dirs": {}, "files": []})
        node["files"].append((parts[-1], h, ft, usize))

    blocks = [None]                                   # block 0 is the root record, filled in last

    def emit(node):
        names = bytearray()

        def add(n):
            off = len(names)
            names.extend(n.encode("utf-8") + b"\0")
            return off

        dir_entries = []
        children = []
        for dname, sub in node["dirs"].items():
            dir_entries.append((add(dname), sub))
        file_bytes = bytearray()
        for fname, h, ft, usize in node["files"]:
            file_bytes += struct.pack("<iIqqq", add(fname), 1, ft, usize, usize) + h + b"\0\0\0\0"
        idx = len(blocks)
        blocks.append(None)
        sub_ids = [emit(sub) for _, sub in dir_entries]
        dirs_bytes = b"".join(struct.pack("<Ii", off, sid) for (off, _), sid in zip(dir_entries, sub_ids))
        blocks[idx] = struct.pack("<ii", len(dir_entries), len(node["files"])) + dirs_bytes + bytes(file_bytes) + bytes(names)
        return idx

    top = emit(tree)
    blocks[0] = struct.pack("<IIIi", 0x41494458, 1, 0, top)
    return pack_kcap(blocks)


def pack_kcap(blocks, root=0):
    body = bytearray()
    table = []
    base = 568
    for b in blocks:
        table.append((base + len(body), len(b)))
        body += b
    table_off = base + len(body)
    table_bytes = b"".join(struct.pack("<QQ", o, s) for o, s in table)
    header = bytearray(568)
    header[0:4] = b"KCAP"
    struct.pack_into("<I", header, 4, 1)
    struct.pack_into("<QQQqqQ", header, 520, table_off + len(table_bytes), 0, table_off, len(blocks), root, 0)
    return bytes(header) + bytes(body) + table_bytes


# ---- layout builder ----------------------------------------------------------------------------------------

def build_layout(records, total=None, refs=None, end=True):
    """records: [("lit", bytes) | ("blk", sha1, size) | ("raw", bytes)]. The header is made to match unless total/refs are given."""
    body = bytearray()
    t = r = 0
    for rec in records:
        if rec[0] == "lit":
            body += b"\x00" + struct.pack("<i", len(rec[1])) + rec[1]
            t += len(rec[1])
        elif rec[0] == "blk":
            body += b"\x01" + rec[1] + struct.pack("<i", rec[2])
            t += rec[2]
            r += 1
        else:
            body += rec[1]
    if end:
        body += b"\x02"
    return b"NXLY" + struct.pack("<QI", t if total is None else total, r if refs is None else refs) + bytes(body)


# ---- mirror builder ----------------------------------------------------------------------------------------

def write_mirror(root, loose_files=None, with_layout=True, with_exe=True, extra_client64=(), archive_payload=b"ARCHIVE-BYTES"):
    """A tiny but complete synthetic mirror in root: Client64 (loose) + ClientData (archive).
    extra_client64 adds (name, data) entries to Client64's index (hostile names allowed).
    Returns the dict of what was put where."""
    os.makedirs(os.path.join(root, "16042"), exist_ok=True)
    os.makedirs(os.path.join(root, "layouts"), exist_ok=True)
    blocks = {}

    def put(data):
        h = sha1(data)
        blocks[h] = data
        return h

    exe = b"synthetic WildStar64.exe"
    entries = [("WildStar64.exe", put(exe), GOOD_TIME, len(exe)),
               ("Support/a.dll", put(b"dll-bytes"), GOOD_TIME + 10_000_000, 9)]
    for name, data in extra_client64:
        entries.append((name, put(data), GOOD_TIME, len(data)))
    client64_index = build_index(entries)
    clientdata_index = build_index([("x.bin", put(b"x"), GOOD_TIME, 1)])
    patch_index = build_index([("Client64.index", put(client64_index), GOOD_TIME, len(client64_index)),
                               ("ClientData.index", put(clientdata_index), GOOD_TIME, len(clientdata_index))])
    bootstrap_index = build_index([("Launcher.index", put(build_index([])), GOOD_TIME, 0)])
    pointers = {"Patch.index": put(patch_index), "Bootstrap.index": put(bootstrap_index)}
    for name, h in pointers.items():
        with open(os.path.join(root, "16042", name + ".bin"), "wb") as f:
            f.write(h)
    chunk = put(b"0123456789")
    if with_layout:
        lay = build_layout([("lit", b"HEAD"), ("blk", chunk, 6), ("lit", archive_payload)])
        with open(os.path.join(root, "layouts", "ClientData.layout"), "wb") as f:
            f.write(lay)
    write_pack(root, blocks)
    if with_exe:
        with open(os.path.join(root, "Wildstar.exe"), "wb") as f:
            f.write(b"original launcher")
    return {"archive": b"HEAD012345" + archive_payload, "blocks": blocks}


def write_pack(root, blocks):
    pack = bytearray()
    idx = bytearray()
    for h, data in blocks.items():
        idx += h + struct.pack("<qi", len(pack), len(data))
        pack += data
    with open(os.path.join(root, "blocks.pack"), "wb") as f:
        f.write(pack)
    with open(os.path.join(root, "blocks.idx"), "wb") as f:
        f.write(struct.pack("<i", len(blocks)) + bytes(idx))


def tree_listing(root):
    """Every path under root (files, folders and links), relative, sorted."""
    out = []
    for d, dirs, files in os.walk(root):
        for n in dirs + files:
            out.append(os.path.relpath(os.path.join(d, n), root))
    return sorted(out)
