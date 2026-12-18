#!/usr/bin/env python3
"""Tests for tools/gen_notices.py (stdlib only, no cargo, no registry). Run: python3 -I tools/test_gen_notices.py"""

import importlib.util
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("gen_notices", os.path.join(HERE, "gen_notices.py"))
gn = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gn)


def write(path, text=""):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


class TreeParsing(unittest.TestCase):
    def test_registry_crates_workspace_members_and_repeats(self):
        out = ("wslauncher v1.0.0 (/some/where/crates/wslauncher)\n"
               "ahash v0.8.17\nahash v0.8.17 (*)\nwindows-sys v0.101.0\n"
               "wslauncher-setup v1.0.0 (C:\\proj\\crates\\setup)\n")
        self.assertEqual(gn.parse_tree(out, "t"), {("ahash", "0.8.17"), ("windows-sys", "0.101.0")})

    def test_git_source_is_refused(self):
        with self.assertRaises(gn.Fail):
            gn.parse_tree("foo v1.0.0 (https://github.com/x/foo#abc)\n", "t")

    def test_garbage_and_empty_are_refused(self):
        with self.assertRaises(gn.Fail):
            gn.parse_tree("error: something\n", "t")
        with self.assertRaises(gn.Fail):
            gn.parse_tree("\n", "t")


class LicenceFiles(unittest.TestCase):
    def test_finds_top_files_and_reuse_folder_but_not_readme(self):
        with tempfile.TemporaryDirectory() as d:
            for f in ["LICENSE-MIT", "LICENSE-APACHE", "COPYRIGHT", "NOTICE", "README.md", "Cargo.toml"]:
                write(os.path.join(d, f), "x")
            write(os.path.join(d, "LICENSES", "MIT.txt"), "x")
            got = gn.crate_licence_files(d, {}, "somecrate")
            self.assertEqual(sorted(got), ["COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT", "LICENSES/MIT.txt", "NOTICE"])

    def test_vendored_licence_files_deep_in_a_crate_are_found(self):
        # tracing-core (src/spin/LICENSE) and rfd (a vendored window identifier module) ship code with its own
        # licence below src/; wayland-protocols has protocols/COPYING. The old top-level-only search missed them.
        with tempfile.TemporaryDirectory() as d:
            write(os.path.join(d, "LICENSE"), "x")
            write(os.path.join(d, "src", "spin", "LICENSE"), "x")
            write(os.path.join(d, "protocols", "COPYING"), "x")
            write(os.path.join(d, "src", "spin", "mod.rs"), "x")
            write(os.path.join(d, "target", "LICENSE"), "build output, not the crate")
            got = gn.crate_licence_files(d, {}, "somecrate")
            self.assertEqual(sorted(got), ["LICENSE", "protocols/COPYING", "src/spin/LICENSE"])

    def test_nested_reuse_folder_takes_only_the_licences_the_files_name(self):
        with tempfile.TemporaryDirectory() as d:
            for f in ["LGPL-2.1-or-later.txt", "MIT.txt", "CC0-1.0.txt"]:
                write(os.path.join(d, "vendor", "LICENSES", f), "x")
            self.assertTrue(gn.has_nested_licence_folder(d))
            got = gn.crate_licence_files(d, {}, "somecrate", {"LGPL-2.1-or-later", "MIT"})
            self.assertEqual(sorted(got), ["vendor/LICENSES/LGPL-2.1-or-later.txt", "vendor/LICENSES/MIT.txt"])

    def test_a_top_level_licence_folder_is_not_a_nested_one(self):
        with tempfile.TemporaryDirectory() as d:
            write(os.path.join(d, "LICENSES", "MIT.txt"), "x")
            self.assertFalse(gn.has_nested_licence_folder(d))

    def test_spdx_scan_groups_copyright_holders_by_licence(self):
        with tempfile.TemporaryDirectory() as d:
            write(os.path.join(d, "p", "a.xml"),
                  "<!--\n  SPDX-FileCopyrightText: 2015 Ann Example <ann@example.org>\n  SPDX-FileCopyrightText: 2016 Bob Example -->\n"
                  "<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->\n")
            write(os.path.join(d, "p", "b.xml"),
                  "SPDX-FileCopyrightText: 2012 Cy Example\nSPDX-License-Identifier: MIT OR (Apache-2.0 WITH x)\n")
            write(os.path.join(d, "p", "LICENSES", "MIT.txt"), "SPDX-License-Identifier: GPL-3.0-only")
            found = gn.spdx_scan(d)
            self.assertEqual(found["LGPL-2.1-or-later"], {"2015 Ann Example", "2016 Bob Example"})
            self.assertEqual(found["MIT"], {"2012 Cy Example"})
            self.assertNotIn("GPL-3.0-only", found)
            self.assertNotIn("OR", found)
            text = gn.spdx_summary("c", "1.0.0", found)
            self.assertIn("LGPL-2.1-or-later:\n  2015 Ann Example\n  2016 Bob Example", text)

    def test_self_cell_keeps_only_its_apache_text(self):
        with tempfile.TemporaryDirectory() as d:
            for f in ["LICENSE-APACHE", "LICENSE-GPLv2"]:
                write(os.path.join(d, f), "x")
            self.assertEqual(gn.crate_licence_files(d, {}, "self_cell"), ["LICENSE-APACHE"])

    def test_enum_map_template_is_skipped(self):
        with tempfile.TemporaryDirectory() as d:
            for f in ["Apache-2.0.txt", "MIT.txt", "CC0-1.0.txt"]:
                write(os.path.join(d, "LICENSES", f), "x")
            self.assertEqual(gn.crate_licence_files(d, {}, "enum-map"), ["LICENSES/Apache-2.0.txt"])


class Normalise(unittest.TestCase):
    def test_line_ends_and_blank_edges(self):
        self.assertEqual(gn.normalise("\r\n\r\nabc  \r\ndef\t\r\n\r\n"), "abc\ndef")


class Collect(unittest.TestCase):
    def _registry(self, d, name, version, license_, files):
        cdir = os.path.join(d, f"{name}-{version}")
        write(os.path.join(cdir, "Cargo.toml"), f'[package]\nname = "{name}"\nversion = "{version}"\nlicense = "{license_}"\n')
        for f, t in files.items():
            write(os.path.join(cdir, f), t)

    def test_same_text_is_printed_once_and_a_crate_without_text_stops_the_run(self):
        with tempfile.TemporaryDirectory() as d:
            self._registry(d, "aaa", "1.0.0", "MIT", {"LICENSE": "MIT text\n  same"})
            self._registry(d, "bbb", "2.0.0", "MIT", {"LICENSE-MIT": "MIT   text same\n"})
            index, groups, _ = gn.collect(d, [("aaa", "1.0.0"), ("bbb", "2.0.0")])
            self.assertEqual(len(index), 2)
            self.assertEqual(len(groups), 1)
            self.assertEqual(sorted(next(iter(groups.values()))[1]), ["aaa 1.0.0", "bbb 2.0.0"])
            self._registry(d, "ccc", "3.0.0", "MIT", {})
            with self.assertRaises(gn.Fail) as cm:
                gn.collect(d, [("ccc", "3.0.0")])
            self.assertIn("ccc 3.0.0", str(cm.exception))

    def test_a_nested_licence_text_reaches_the_groups(self):
        with tempfile.TemporaryDirectory() as d:
            self._registry(d, "ddd", "1.0.0", "MIT", {"LICENSE": "Top MIT text", "src/spin/LICENSE": "Spin MIT text by Someone"})
            _, groups, _ = gn.collect(d, [("ddd", "1.0.0")])
            self.assertEqual(sorted(t for t, _ in groups.values()), ["Spin MIT text by Someone", "Top MIT text"])

    def test_missing_registry_folder_stops_the_run(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(gn.Fail):
                gn.collect(d, [("nope", "1.0.0")])


class GlibcSection(unittest.TestCase):
    """Part 7: the glibc start files and stat wrappers that Zig builds into the Linux program (O18)."""

    def test_the_section_names_the_objects_the_licence_and_the_linking_exception(self):
        text = gn.glibc_section()
        self.assertTrue(text.startswith(gn.RULE + "\n7. THE GLIBC START FILES"))
        for word in ["_start", ".note.ABI-tag", "__libc_csu_init", "__libc_csu_fini", "stat64", "fstatat64",
                     "LGPL-2.1-or-later", "Free Software Foundation, Inc.", "unlimited permission to link",
                     "GNU LESSER GENERAL PUBLIC LICENSE", "Version 2.1, February 1999"]:
            self.assertIn(word, text)
        for path, years, _ in gn.GLIBC_OBJECTS:
            self.assertIn(f"  {path}  (Copyright (C) {years} Free Software Foundation, Inc.)", text)
        # what the finished program does not contain is not claimed
        for absent in ["crti", "atexit", "pthread_atfork", "mknod"]:
            self.assertNotIn(f"  {absent}", text)

    def test_the_whole_file_lists_part_7_in_its_contents_and_ends_with_it(self):
        out = gn.build([], {}, "0" * 64, {}, [], [("epaint_default_fonts", "0.0.0")])
        self.assertIn("  7. The glibc start files and stat wrappers in the Linux program", out.split("\n1. RUST CRATES")[0])
        self.assertEqual(out.count("7. THE GLIBC START FILES AND STAT WRAPPERS IN THE LINUX PROGRAM"), 1)
        self.assertTrue(out.index("6. THE LINUX PROGRAM'S LINK-TIME RUNTIME") <
                        out.index("7. THE GLIBC START FILES AND STAT WRAPPERS"))
        self.assertTrue(out.rstrip().endswith("That's all there is to it!"))

    def test_a_header_without_the_exception_stops_the_run(self):
        with tempfile.TemporaryDirectory() as d:
            for name in ["glibc-start-files-header.txt", "LGPL-2.1.txt"]:
                with open(os.path.join(gn.LICENSES, name), encoding="utf-8") as f:
                    write(os.path.join(d, name), f.read())
            write(os.path.join(d, "glibc-start-files-header.txt"),
                  "Copyright (C) 2002-2020 Free Software Foundation, Inc.\nLGPL version 2.1 or later.\n")
            old = gn.LICENSES
            gn.LICENSES = d
            try:
                with self.assertRaises(gn.Fail) as cm:
                    gn.glibc_section()
            finally:
                gn.LICENSES = old
            self.assertIn("linking exception", str(cm.exception))

    def test_a_wrong_licence_text_stops_the_run(self):
        with tempfile.TemporaryDirectory() as d:
            with open(os.path.join(gn.LICENSES, "glibc-start-files-header.txt"), encoding="utf-8") as f:
                write(os.path.join(d, "glibc-start-files-header.txt"), f.read())
            write(os.path.join(d, "LGPL-2.1.txt"), "GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n")
            old = gn.LICENSES
            gn.LICENSES = d
            try:
                with self.assertRaises(gn.Fail) as cm:
                    gn.glibc_section()
            finally:
                gn.LICENSES = old
            self.assertIn("LGPL-2.1.txt", str(cm.exception))

    def test_a_missing_vendored_file_stops_the_run(self):
        with tempfile.TemporaryDirectory() as d:
            old = gn.LICENSES
            gn.LICENSES = d
            try:
                with self.assertRaises(gn.Fail):
                    gn.glibc_section()
            finally:
                gn.LICENSES = old


if __name__ == "__main__":
    unittest.main()
