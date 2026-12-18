# SPDX-License-Identifier: GPL-3.0-or-later
"""tools-3 (missing mirror files) and tools-4 (a failed or interrupted build can be run again).
Synthetic mirrors in temp folders; main() is run in-process. Run: python3 -I tests/test_wildstar_install_build.py"""
import contextlib
import io
import os
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
_HERE = os.path.dirname(os.path.abspath(__file__))
_u = __import__("importlib.util").util
_spec = _u.spec_from_file_location("_mirror_helpers", os.path.join(_HERE, "_mirror_helpers.py"))
H = _u.module_from_spec(_spec)
_spec.loader.exec_module(H)
wsi = H.load_script()
wsi.INSTALL_BYTES = 1                    # the real value wants 17 GiB free; these mirrors are a few hundred bytes


def run_main(*args):
    out = io.StringIO()
    old = sys.argv
    sys.argv = ["wildstar_install.py", *args]
    try:
        with contextlib.redirect_stdout(out):
            code = wsi.main()
    finally:
        sys.argv = old
    return code, out.getvalue()


class Case(unittest.TestCase):
    def setUp(self):
        self._t = tempfile.TemporaryDirectory()
        self.addCleanup(self._t.cleanup)
        self.root = self._t.name
        self.mirror = os.path.join(self.root, "mirror")
        self.dest = os.path.join(self.root, "install")
        os.makedirs(self.mirror)

    def install(self):
        return run_main("install", self.dest, "--source", self.mirror)


class MissingMirrorFilesTests(Case):
    def test_complete_mirror_installs_and_removes_the_marker(self):
        H.write_mirror(self.mirror)
        code, text = self.install()
        self.assertEqual(code, 0, text)
        self.assertIn("Install complete", text)
        self.assertNotIn("WARNING", text)
        self.assertFalse(os.path.exists(os.path.join(self.dest, wsi.MARKER)))
        self.assertTrue(os.path.isfile(os.path.join(self.dest, "Wildstar.exe")))

    def test_missing_layout_warns_and_exits_non_zero(self):
        H.write_mirror(self.mirror, with_layout=False)
        code, text = self.install()
        self.assertNotEqual(code, 0, text)
        self.assertIn("WARNING: MISSING ARCHIVE: layouts/ClientData.layout is not in the mirror", text)
        self.assertIn("ClientData.archive was NOT built", text)
        self.assertIn("INCOMPLETE", text)
        self.assertNotIn("Install complete", text)
        self.assertFalse(os.path.exists(os.path.join(self.dest, "Patch", "ClientData.archive")))
        self.assertTrue(os.path.isfile(os.path.join(self.dest, "Client64", "WildStar64.exe")), "the rest is still built")

    def test_missing_wildstar_exe_is_copied_only_if_present(self):
        H.write_mirror(self.mirror, with_exe=False)
        code, text = self.install()
        self.assertEqual(code, 0, text)                     # the client does not need the old launcher to run
        self.assertIn("WARNING: Wildstar.exe is not in the mirror", text)
        self.assertNotIn("FileNotFoundError", text)
        self.assertFalse(os.path.exists(os.path.join(self.dest, "Wildstar.exe")))
        self.assertIn("Install complete", text)


class RerunAfterFailureTests(Case):
    def test_a_failed_build_can_be_run_again_and_says_so(self):
        H.write_mirror(self.mirror, with_layout=False)
        code, text = self.install()
        self.assertNotEqual(code, 0)
        # a missing layout is a problem of the mirror: the text must say the rerun fails the same way until it is fixed
        self.assertIn("fails the same way until the mirror is fixed", text)
        self.assertIn("run the same command again", text)
        self.assertIn("is kept", text)
        self.assertTrue(os.path.isfile(os.path.join(self.dest, wsi.MARKER)))
        # the mirror is repaired; the same command must now work, in the same folder
        os.remove(os.path.join(self.mirror, "blocks.pack"))
        H.write_mirror(self.mirror)
        code, text = self.install()
        self.assertEqual(code, 0, text)
        self.assertIn("unfinished install", text)
        with open(os.path.join(self.dest, "Patch", "ClientData.archive"), "rb") as f:
            self.assertEqual(f.read(), b"HEAD012345ARCHIVE-BYTES")
        self.assertFalse(os.path.exists(os.path.join(self.dest, wsi.MARKER)))

    def test_a_failure_that_is_not_the_mirrors_fault_just_says_to_run_again(self):
        H.write_mirror(self.mirror)
        real = wsi.assemble_archive

        def disk_trouble(*a, **k):
            raise OSError("No space left on device")
        wsi.assemble_archive = disk_trouble
        try:
            code, text = self.install()
        finally:
            wsi.assemble_archive = real
        self.assertEqual(code, 1)
        self.assertIn("FAILED: No space left on device", text)
        self.assertIn("Run the same command again", text)
        self.assertNotIn("fails the same way", text)

    def test_a_hostile_mirror_says_the_mirror_must_change(self):
        H.write_mirror(self.mirror)
        real = wsi.read_index

        def hostile(path):
            raise ValueError("unsafe path in the mirror: '../../x'")
        wsi.read_index = hostile
        try:
            code, text = self.install()
        finally:
            wsi.read_index = real
        self.assertEqual(code, 1)
        self.assertIn("fails the same way until the mirror is fixed", text)
        self.assertNotIn("Run the same command again", text)

    def test_an_interrupt_during_the_build_leaves_a_clearable_folder(self):
        H.write_mirror(self.mirror)
        real = wsi.assemble_archive

        def interrupted(*a, **k):
            raise KeyboardInterrupt
        wsi.assemble_archive = interrupted
        try:
            code, text = self.install()
        finally:
            wsi.assemble_archive = real
        self.assertEqual(code, 130)
        self.assertIn("Stopped while building", text)
        self.assertIn("clears the unfinished files", text)
        self.assertTrue(os.path.isfile(os.path.join(self.dest, wsi.MARKER)))
        code, text = self.install()
        self.assertEqual(code, 0, text)

    def test_an_interrupt_before_the_build_keeps_the_download_message(self):
        H.write_mirror(self.mirror)
        real_dl = wsi.shutil.disk_usage             # the --source space check runs before the build phase

        def boom(_):
            raise KeyboardInterrupt
        wsi.shutil.disk_usage = boom
        try:
            code, text = self.install()
        finally:
            wsi.shutil.disk_usage = real_dl
        self.assertEqual(code, 130)
        self.assertIn("continue the download", text)
        self.assertFalse(os.path.exists(os.path.join(self.dest, wsi.MARKER)))

    def test_a_folder_without_the_marker_is_still_refused(self):
        os.makedirs(self.dest)
        with open(os.path.join(self.dest, "mine.txt"), "w") as f:
            f.write("keep me")
        H.write_mirror(self.mirror)
        code, text = self.install()
        self.assertEqual(code, 1)
        self.assertIn("is not empty", text)
        self.assertTrue(os.path.isfile(os.path.join(self.dest, "mine.txt")))

    def test_clearing_only_touches_what_the_installer_makes(self):
        H.write_mirror(self.mirror, with_layout=False)
        self.install()                                           # leaves an unfinished folder with the marker
        with open(os.path.join(self.dest, "mine.txt"), "w") as f:
            f.write("keep me")
        H.write_mirror(self.mirror)
        code, text = self.install()
        self.assertEqual(code, 1)
        self.assertIn("mine.txt", text)
        self.assertIn("Delete the folder yourself", text)
        self.assertTrue(os.path.isfile(os.path.join(self.dest, "mine.txt")))
        self.assertTrue(os.path.isdir(os.path.join(self.dest, "Client64")), "nothing was deleted")

    def test_clearing_does_not_follow_a_link(self):
        H.write_mirror(self.mirror, with_layout=False)
        self.install()
        outside = os.path.join(self.root, "outside")
        os.makedirs(outside)
        with open(os.path.join(outside, "precious.txt"), "w") as f:
            f.write("keep")
        os.rename(os.path.join(self.dest, "Launcher"), os.path.join(self.root, "moved"))
        os.symlink(outside, os.path.join(self.dest, "Launcher"))
        H.write_mirror(self.mirror)
        code, text = self.install()
        self.assertEqual(code, 0, text)
        self.assertTrue(os.path.isfile(os.path.join(outside, "precious.txt")))


if __name__ == "__main__":
    unittest.main()
