# SPDX-License-Identifier: GPL-3.0-or-later
"""tools-1 / security-1: names from a mirror's index files must never lead a write outside the install folder.
Uses only synthetic mirrors in temp folders. Run: python3 -I tests/test_wildstar_install_paths.py"""
import os
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
_HERE = os.path.dirname(os.path.abspath(__file__))
_spec = __import__("importlib.util").util.spec_from_file_location("_mirror_helpers", os.path.join(_HERE, "_mirror_helpers.py"))
H = __import__("importlib.util").util.module_from_spec(_spec)
_spec.loader.exec_module(H)
wsi = H.load_script()
wsi.say = lambda msg: None                      # keep the test output quiet

HOSTILE = [
    "../../x", "../x", "a/../../x", "a/../b", "/abs/path/x", "C:\\x", "C:/x", "a\\..\\b", "a\\b", "..\\x",
    "./x", "a/./b", "a//b", "a/", "x:stream", "CON", "nul.txt", "a/COM1", "lpt\u00b9", "aux.dat", "conin$",
    "trailing.", "trailing ", "dir./file", "dir /file", ".", "..",
]


class SafePartsTests(unittest.TestCase):
    def test_ordinary_names_are_split(self):
        self.assertEqual(wsi.safe_parts("a"), ["a"])
        self.assertEqual(wsi.safe_parts("Support/engine64.dll"), ["Support", "engine64.dll"])
        self.assertEqual(wsi.safe_parts(".hidden/x.tar.gz"), [".hidden", "x.tar.gz"])
        self.assertEqual(wsi.safe_parts("computer/lptx/comm"), ["computer", "lptx", "comm"])   # not device names

    def test_every_hostile_name_is_refused(self):
        for name in HOSTILE + ["", "a\0b", "\0"]:
            with self.subTest(name=name):
                with self.assertRaises(ValueError):
                    wsi.safe_parts(name)

    def test_device_names_match_the_launcher_rule(self):
        for n in ("CON", "con", "PRN", "AUX", "NUL", "COM1", "com9", "LPT3", "COM\u00b2", "CONOUT$", "nul.txt", "Aux.tar.gz"):
            self.assertTrue(wsi.is_reserved_device_name(n), n)
        for n in ("COM0", "COM10", "LPT", "console", "nulx", "com", "x.nul"):
            self.assertFalse(wsi.is_reserved_device_name(n), n)

    def test_a_space_before_the_dot_does_not_hide_a_device_name(self):
        # Windows ignores the spaces, so "nul .txt" is NUL. (The Rust launcher accepts these; this script is stricter.)
        for n in ("nul .txt", "CON .txt", "com1  .log", "Aux .tar.gz"):
            self.assertTrue(wsi.is_reserved_device_name(n), n)
            with self.assertRaises(ValueError, msg=n):
                wsi.safe_parts("dir/" + n)
        self.assertEqual(wsi.safe_parts("nul x.txt"), ["nul x.txt"])        # a different name, not a device


class SafeTargetTests(unittest.TestCase):
    def test_stays_inside_and_joins_names(self):
        with tempfile.TemporaryDirectory() as t:
            root = os.path.join(t, "install")
            os.makedirs(root)
            p = wsi.safe_target(root, "Client64", "Support/a.dll")
            self.assertEqual(p, os.path.join(root, "Client64", "Support", "a.dll"))

    def test_a_link_inside_the_install_folder_cannot_lead_out(self):
        with tempfile.TemporaryDirectory() as t:
            root, outside = os.path.join(t, "install"), os.path.join(t, "outside")
            os.makedirs(os.path.join(root, "Client64"))
            os.makedirs(outside)
            os.symlink(outside, os.path.join(root, "Client64", "link"))          # a safe-looking name, an unsafe place
            with self.assertRaises(ValueError):
                wsi.safe_target(root, "Client64", "link/evil.txt")
            with open(os.path.join(outside, "target"), "w") as f:
                f.write("keep")
            os.symlink(os.path.join(outside, "target"), os.path.join(root, "Client64", "filelink"))
            with self.assertRaises(ValueError):
                wsi.safe_target(root, "Client64", "filelink")


    def test_a_path_on_another_drive_is_refused(self):
        # os.path.commonpath raises ValueError for paths on different Windows drives; that must mean "outside".
        # Windows itself is NOT available here, so the exception is simulated.
        with tempfile.TemporaryDirectory() as t:
            root = os.path.join(t, "install")
            os.makedirs(root)
            real = wsi.os.path.commonpath

            def other_drive(paths):
                raise ValueError("Paths don't have the same drive")
            wsi.os.path.commonpath = other_drive
            try:
                with self.assertRaises(ValueError) as cm:
                    wsi.safe_target(root, "Client64", "a.dll")
            finally:
                wsi.os.path.commonpath = real
            self.assertIn("outside the install folder", str(cm.exception))


class HostileMirrorTests(unittest.TestCase):
    """A hostile mirror lists unsafe names in a module index. Nothing may be written outside the install folder."""

    def run_hostile(self, name):
        with tempfile.TemporaryDirectory() as t:
            mirror, outer = os.path.join(t, "mirror"), os.path.join(t, "outer")
            install = os.path.join(outer, "deep", "install")
            os.makedirs(mirror)
            os.makedirs(install)
            H.write_mirror(mirror, extra_client64=[(name, b"PWNED")])
            mirror_before = H.tree_listing(mirror)
            outer_before = {p for p in H.tree_listing(outer) if not (p + os.sep).startswith(os.path.join("deep", "install") + os.sep)
                            and p != os.path.join("deep", "install")}
            err = None
            try:
                wsi.build(mirror, install)
            except ValueError as e:
                err = str(e)
            # nothing new anywhere outside the install folder, in the temp tree or beside it
            everything = H.tree_listing(t)
            inside = os.path.relpath(install, t)
            stray = [p for p in everything
                     if p not in ("mirror", "outer", os.path.join("outer", "deep")) and not p.startswith("mirror" + os.sep)
                     and not (p == inside or p.startswith(inside + os.sep))]
            self.assertEqual(stray, [], f"files appeared outside the install folder for {name!r}")
            self.assertEqual(H.tree_listing(mirror), mirror_before)
            self.assertEqual(outer_before, {"deep"})
            return err, install

    def test_unsafe_index_names_are_refused_and_nothing_escapes(self):
        for name in HOSTILE:
            with self.subTest(name=name):
                err, install = self.run_hostile(name)
                self.assertIsNotNone(err, f"{name!r} was accepted")
                self.assertIn("unsafe path", err)
                self.assertFalse(os.path.exists(os.path.join(install, "Client64", "PWNED")))

    def test_the_command_line_fails_with_one_clear_line_and_writes_nothing_outside(self):
        import contextlib
        import io
        with tempfile.TemporaryDirectory() as t:
            mirror, install = os.path.join(t, "mirror"), os.path.join(t, "deep", "install")
            os.makedirs(mirror)
            H.write_mirror(mirror, extra_client64=[("../../escaped.txt", b"PWNED")])
            wsi.INSTALL_BYTES = 1
            quiet, wsi.say = wsi.say, lambda m: print(m, flush=True)       # this test reads the player's messages
            self.addCleanup(setattr, wsi, "say", quiet)
            old, out = sys.argv, io.StringIO()
            sys.argv = ["wildstar_install.py", "install", install, "--source", mirror]
            try:
                with contextlib.redirect_stdout(out):
                    code = wsi.main()
            finally:
                sys.argv = old
            self.assertEqual(code, 1)
            self.assertIn("FAILED: ", out.getvalue())
            self.assertIn("unsafe path", out.getvalue())
            self.assertFalse(os.path.exists(os.path.join(t, "escaped.txt")))
            self.assertFalse(os.path.exists(os.path.join(t, "deep", "escaped.txt")))

    def test_a_planted_link_is_stopped_by_the_last_guard(self):
        with tempfile.TemporaryDirectory() as t:
            mirror, install, outside = (os.path.join(t, n) for n in ("mirror", "install", "outside"))
            for d in (mirror, install, outside):
                os.makedirs(d)
            os.makedirs(os.path.join(install, "Client64"))
            os.symlink(outside, os.path.join(install, "Client64", "Support"))       # "Support/a.dll" is a normal name
            H.write_mirror(mirror)
            with self.assertRaises(ValueError) as cm:
                wsi.build(mirror, install)
            self.assertIn("outside the install folder", str(cm.exception))
            self.assertEqual(os.listdir(outside), [])

    def test_hostile_names_in_the_root_index_are_refused_too(self):
        # the child names of Patch.index / Bootstrap.index are joined onto the install folder as well
        with tempfile.TemporaryDirectory() as t:
            mirror, install = os.path.join(t, "mirror"), os.path.join(t, "install")
            os.makedirs(mirror)
            os.makedirs(install)
            info = H.write_mirror(mirror)
            evil_root = H.build_index([("../../escaped.index", H.sha1(b"zz"), H.GOOD_TIME, 2)])
            h = H.sha1(evil_root)
            info["blocks"][h] = evil_root
            with open(os.path.join(mirror, "16042", "Patch.index.bin"), "wb") as f:
                f.write(h)
            H.write_pack(mirror, info["blocks"])
            with self.assertRaises(ValueError):
                wsi.build(mirror, install)
            self.assertFalse(os.path.exists(os.path.join(t, "escaped.index")))

    def test_a_clean_mirror_still_builds_exactly(self):
        with tempfile.TemporaryDirectory() as t:
            mirror, install = os.path.join(t, "mirror"), os.path.join(t, "install")
            os.makedirs(mirror)
            os.makedirs(install)
            info = H.write_mirror(mirror)
            warnings = wsi.build(mirror, install)
            self.assertEqual(warnings, [])
            with open(os.path.join(install, "Client64", "WildStar64.exe"), "rb") as f:
                self.assertEqual(f.read(), b"synthetic WildStar64.exe")
            with open(os.path.join(install, "Client64", "Support", "a.dll"), "rb") as f:
                self.assertEqual(f.read(), b"dll-bytes")
            self.assertEqual(os.stat(os.path.join(install, "Client64", "Support", "a.dll")).st_mtime_ns,
                             (H.GOOD_TIME + 10_000_000 - H.FILETIME_EPOCH) * 100)
            with open(os.path.join(install, "Patch", "ClientData.archive"), "rb") as f:
                self.assertEqual(f.read(), info["archive"])


class IndexReaderTests(unittest.TestCase):
    def read(self, data):
        with tempfile.TemporaryDirectory() as t:
            p = os.path.join(t, "x.index")
            with open(p, "wb") as f:
                f.write(data)
            return wsi.read_index(p)

    def test_reads_files_and_folders(self):
        data = H.build_index([("a.bin", b"\1" * 20, H.GOOD_TIME, 5), ("d/e/f.bin", b"\2" * 20, H.GOOD_TIME, 6)])
        got = sorted((r, s) for r, _, _, s in self.read(data))
        self.assertEqual(got, [("a.bin", 5), ("d/e/f.bin", 6)])

    def test_damaged_indexes_fail_cleanly(self):
        good = H.build_index([("a.bin", b"\1" * 20, H.GOOD_TIME, 5)])
        cases = {"empty": b"", "short": good[:300], "cut": good[:-20],
                 "negative time": H.build_index([("a", b"\1" * 20, -5, 1)]),
                 "huge time": H.build_index([("a", b"\1" * 20, (1 << 62), 1)]),
                 "negative size": H.build_index([("a", b"\1" * 20, H.GOOD_TIME, -1)])}
        for label, data in cases.items():
            with self.subTest(label):
                with self.assertRaises(ValueError):
                    self.read(data)

    def test_a_folder_loop_does_not_recurse_forever(self):
        import struct
        # one folder block that lists itself as its own sub-folder
        names = b"d\0"
        folder = struct.pack("<ii", 1, 0) + struct.pack("<Ii", 0, 1) + names
        root = struct.pack("<IIIi", 0x41494458, 1, 0, 1)
        with self.assertRaises(ValueError) as cm:
            self.read(H.pack_kcap([root, folder]))
        self.assertIn("twice", str(cm.exception))


if __name__ == "__main__":
    unittest.main()
