# SPDX-License-Identifier: GPL-3.0-or-later
"""tools-2 / security-6: the layout recipe and blocks.idx are checked like the launcher does (layout.rs, local.rs).
Synthetic data only. Run: python3 -I tests/test_wildstar_install_layout.py"""
import os
import struct
import sys
import tempfile
import threading
import unittest

sys.dont_write_bytecode = True
_HERE = os.path.dirname(os.path.abspath(__file__))
_u = __import__("importlib.util").util
_spec = _u.spec_from_file_location("_mirror_helpers", os.path.join(_HERE, "_mirror_helpers.py"))
H = _u.module_from_spec(_spec)
_spec.loader.exec_module(H)
wsi = H.load_script()
wsi.say = lambda msg: None

B1, B2 = H.sha1(b"AAAAAAAAAA"), H.sha1(b"0123456789abcdef")
BLOCKS = {B1: b"AAAAAAAAAA", B2: b"0123456789abcdef"}


class FakeMirror:
    def block(self, sha1):
        if sha1 not in BLOCKS:
            raise ValueError("missing block")
        return BLOCKS[sha1]


class AssembleTests(unittest.TestCase):
    def run_layout(self, lay):
        """Runs assemble_archive in a watchdog thread: a layout that loops forever must fail the test, not hang it."""
        with tempfile.TemporaryDirectory() as t:
            lp, out = os.path.join(t, "x.layout"), os.path.join(t, "out", "x.archive")
            with open(lp, "wb") as f:
                f.write(lay)
            result = {}

            def work():
                try:
                    wsi.assemble_archive(FakeMirror(), lp, out)
                    with open(out, "rb") as f:
                        result["data"] = f.read()
                except Exception as e:                         # noqa: BLE001 - the test reads the error text
                    result["error"] = str(e)
                    result["left"] = sorted(os.listdir(os.path.dirname(out))) if os.path.isdir(os.path.dirname(out)) else []
            th = threading.Thread(target=work, daemon=True)
            th.start()
            th.join(10)
            self.assertFalse(th.is_alive(), "the assembler is stuck in a loop")
            return result

    def fails(self, lay, text):
        r = self.run_layout(lay)
        self.assertIn("error", r, f"accepted a bad layout, wrote {r.get('data')!r}")
        self.assertIn(text, r["error"])
        self.assertEqual(r["left"], [], "a failed assembly left a file behind")

    def test_a_good_layout_assembles(self):
        lay = H.build_layout([("lit", b"HEAD"), ("blk", B1, 10), ("lit", b"--"), ("blk", B2, 4), ("lit", b""), ("lit", b"TAIL")])
        self.assertEqual(self.run_layout(lay)["data"], b"HEADAAAAAAAAAA--0123TAIL")

    def test_empty_layout_and_a_layout_without_end_tag(self):
        self.assertEqual(self.run_layout(H.build_layout([]))["data"], b"")
        self.assertEqual(self.run_layout(H.build_layout([("lit", b"abc")], end=False))["data"], b"abc")

    def test_negative_literal_length_fails_and_never_loops(self):
        # the old script moved the cursor backwards by this record and looped for ever
        lay = H.build_layout([("raw", b"\x00" + struct.pack("<i", -4))], total=0, refs=0)
        self.fails(lay, "negative literal length")

    def test_negative_block_size_fails(self):
        lay = H.build_layout([("raw", b"\x01" + B1 + struct.pack("<i", -1))], total=0, refs=1)
        self.fails(lay, "negative block size")

    def test_literal_longer_than_the_layout_fails(self):
        lay = H.build_layout([("raw", b"\x00" + struct.pack("<i", 1000) + b"abc")], total=1000, refs=0, end=False)
        self.fails(lay, "ends early")

    def test_truncated_records_fail(self):
        self.fails(H.build_layout([("raw", b"\x00\x01")], total=0, refs=0, end=False), "ends early")      # half a length
        self.fails(H.build_layout([("raw", b"\x01" + B1[:10])], total=0, refs=1, end=False), "ends early")  # half a block record

    def test_block_shorter_than_the_layout_needs_fails(self):
        self.fails(H.build_layout([("blk", B1, 11)]), "shorter than the layout needs")

    def test_unknown_tag_fails(self):
        self.fails(H.build_layout([("lit", b"abc"), ("raw", b"\x07")]), "unknown record tag 7")

    def test_total_size_must_match_the_header(self):
        self.fails(H.build_layout([("lit", b"abc")], total=4), "would be 3 bytes but the layout says 4")
        self.fails(H.build_layout([("lit", b"abc")], total=2), "would be 3 bytes but the layout says 2")

    def test_ref_count_must_match_the_header(self):
        self.fails(H.build_layout([("blk", B1, 10)], refs=2), "1 block records but its header says 2")
        self.fails(H.build_layout([("blk", B1, 10)], refs=0), "1 block records but its header says 0")

    def test_bad_header_fails(self):
        self.fails(b"", "too short")
        self.fails(b"NXLY" + b"\0" * 8, "too short")
        self.fails(b"ZZZZ" + b"\0" * 12 + b"\x02", "no NXLY")

    def test_missing_block_fails_cleanly(self):
        self.fails(H.build_layout([("blk", b"\x09" * 20, 4)]), "missing block")


class BlocksIdxTests(unittest.TestCase):
    def entry(self, h, off, size):
        return h + struct.pack("<qi", off, size)

    def test_good_index_parses_and_later_duplicates_win(self):
        idx = struct.pack("<i", 3) + self.entry(B1, 0, 10) + self.entry(B2, 10, 16) + self.entry(B1, 0, 4)
        got = wsi.parse_blocks_idx(idx, 26)
        self.assertEqual(got, {B1: (0, 4), B2: (10, 16)})

    def test_bad_indexes_fail(self):
        cases = {
            "too short": (b"\0\0", "too short"),
            "negative count": (struct.pack("<i", -1), "negative block count"),
            "count beyond the file": (struct.pack("<i", 2) + self.entry(B1, 0, 1), "need"),
            "negative offset": (struct.pack("<i", 1) + self.entry(B1, -1, 1), "negative offset or size"),
            "negative size": (struct.pack("<i", 1) + self.entry(B1, 0, -5), "negative offset or size"),
            "past the end of the pack": (struct.pack("<i", 1) + self.entry(B1, 5, 10), "outside blocks.pack"),
            "offset overflows": (struct.pack("<i", 1) + self.entry(B1, 2 ** 63 - 1, 10), "outside blocks.pack"),
        }
        for label, (idx, text) in cases.items():
            with self.subTest(label):
                with self.assertRaises(ValueError) as cm:
                    wsi.parse_blocks_idx(idx, 12)
                self.assertIn(text, str(cm.exception))

    def test_mirror_refuses_a_bad_index_and_closes_the_pack(self):
        with tempfile.TemporaryDirectory() as t:
            with open(os.path.join(t, "blocks.pack"), "wb") as f:
                f.write(b"0123456789")
            with open(os.path.join(t, "blocks.idx"), "wb") as f:
                f.write(struct.pack("<i", 1) + self.entry(B1, 4, 100))
            with self.assertRaises(ValueError):
                wsi.Mirror(t)

    def test_mirror_reads_blocks_and_reports_a_missing_one(self):
        with tempfile.TemporaryDirectory() as t:
            H.write_pack(t, {B1: BLOCKS[B1]})
            m = wsi.Mirror(t)
            try:
                self.assertEqual(m.block(B1), b"AAAAAAAAAA")
                with self.assertRaises(ValueError) as cm:
                    m.block(B2)
                self.assertIn("is not in the mirror", str(cm.exception))
            finally:
                m.close()

    def test_mirror_with_an_empty_pack_opens(self):
        with tempfile.TemporaryDirectory() as t:
            H.write_pack(t, {})
            wsi.Mirror(t).close()


if __name__ == "__main__":
    unittest.main()
