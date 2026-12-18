# SPDX-License-Identifier: GPL-3.0-or-later
"""tools-5 (retry rules, Content-Range) and tools-6 (zero-byte manifest entry) of the downloader.
A throw-away HTTP server on 127.0.0.1 serves synthetic bytes; the real CDN is never contacted.
Run: python3 -I tests/test_wildstar_install_download.py"""
import errno
import hashlib
import http.server
import json
import os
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

DATA = bytes(range(256)) * 40          # 10240 bytes
MiB = 1 << 20


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_GET(self):
        srv = self.server
        path = self.path.lstrip("/")
        rng = self.headers.get("Range")
        srv.log.append((path, rng))
        body = srv.files.get(path)
        script = srv.script.get(path, [])
        action = script.pop(0) if script else ("normal",)
        if body is None:
            return self.reply(404, b"nope")
        start = 0
        if rng:
            start = int(rng.split("=")[1].rstrip("-"))
        kind = action[0]
        if kind == "status":
            return self.reply(action[1], b"x")
        if kind == "416" or (rng and start >= len(body)):
            return self.reply(416, b"", {"Content-Range": f"bytes */{len(body)}"})
        if kind == "cut" and not rng:                        # first request: send part of the body, then hang up
            return self.reply(200, body, cut=action[1])
        if kind == "ignore_range" or not rng:
            return self.reply(200, body)
        chunk = body[start:]
        cr = f"bytes {start}-{len(body) - 1}/{len(body)}"
        if kind == "bad_start":
            cr = f"bytes {start + 1}-{len(body) - 1}/{len(body)}"
        elif kind == "no_content_range":
            cr = None
        elif kind == "garbage_range":
            cr = "bytes banana"
        elif kind == "bad_total":
            cr = f"bytes {start}-{len(body) - 1}/{len(body) + 7}"
        elif kind == "overrun":                              # promises fewer bytes than it sends
            cr = f"bytes {start}-{start + 3}/{len(body)}"
        headers = {"Content-Range": cr} if cr else {}
        if kind == "cut":
            return self.reply(206, chunk, headers, cut=action[1])
        return self.reply(206, chunk, headers)

    def reply(self, code, body, headers=None, cut=None):
        self.send_response(code)
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if cut is not None:
            self.wfile.write(body[:cut])
            self.wfile.flush()
            self.close_connection = True
            self.connection.shutdown(2)
            return
        self.wfile.write(body)


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True


class Case(unittest.TestCase):
    def setUp(self):
        self.srv = Server(("127.0.0.1", 0), Handler)
        self.srv.files, self.srv.script, self.srv.log = {}, {}, []
        threading.Thread(target=self.srv.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.srv.server_address[1]}/"
        self._t = tempfile.TemporaryDirectory()
        self.cache = self._t.name
        self.waits = []
        self._sleep = wsi.time.sleep
        wsi.time.sleep = self.waits.append                  # no real waiting between retries
        self.addCleanup(self.cleanup)

    def cleanup(self):
        wsi.time.sleep = self._sleep
        self.srv.shutdown()
        self.srv.server_close()
        self._t.cleanup()

    def entry(self, path="f.bin", data=DATA):
        self.srv.files[path] = data
        return {"path": path, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}

    def dest(self, f):
        return os.path.join(self.cache, *f["path"].split("/"))

    def assert_downloaded(self, f, data=DATA):
        with open(self.dest(f), "rb") as fh:
            self.assertEqual(fh.read(), data)
        with open(self.dest(f) + ".sha256") as fh:
            self.assertEqual(fh.read(), f["sha256"])
        self.assertFalse(os.path.exists(self.dest(f) + ".part"))


class RetryRuleTests(Case):
    def test_plain_download(self):
        f = self.entry()
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual(len(self.srv.log), 1)

    def test_retryable_http_codes(self):
        for code in (408, 429, 500, 502, 503, 504):
            with self.subTest(code=code):
                self.assertTrue(wsi.is_retryable_http(code))
        for code in (400, 401, 403, 404, 410, 416):
            with self.subTest(code=code):
                self.assertFalse(wsi.is_retryable_http(code))

    def test_408_429_and_5xx_are_retried_then_succeed(self):
        for code in (408, 429, 500, 503):
            with self.subTest(code=code):
                f = self.entry(f"c{code}.bin")
                self.srv.script[f["path"]] = [("status", code), ("status", code)]
                wsi.fetch(self.base, self.cache, f)
                self.assert_downloaded(f)
                self.assertEqual(len([1 for p, _ in self.srv.log if p == f["path"]]), 3)
        self.assertEqual(self.waits[:2], [1, 2])             # growing wait between tries

    def test_other_4xx_are_final_at_once(self):
        for code in (400, 401, 403, 404):
            with self.subTest(code=code):
                f = self.entry(f"d{code}.bin")
                self.srv.script[f["path"]] = [("status", code)] * 20
                with self.assertRaises(IOError) as cm:
                    wsi.fetch(self.base, self.cache, f)
                self.assertIn(f"HTTP {code}", str(cm.exception))
                self.assertEqual(len([1 for p, _ in self.srv.log if p == f["path"]]), 1, "a final error was retried")
        self.assertEqual(self.waits, [])

    def test_missing_file_404_is_final(self):
        f = {"path": "gone.bin", "size": 5, "sha256": "0" * 64}
        with self.assertRaises(IOError):
            wsi.fetch(self.base, self.cache, f)
        self.assertEqual(len(self.srv.log), 1)

    def test_a_server_that_never_recovers_gives_up_after_the_first_try_and_12_retries(self):
        f = self.entry()
        self.srv.script[f["path"]] = [("status", 503)] * 50
        with self.assertRaises(IOError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("HTTP 503", str(cm.exception))
        self.assertEqual(len(self.srv.log), 13)
        self.assertEqual(len(self.waits), 12)
        self.assertLessEqual(max(self.waits), 30)

    def test_a_dead_server_is_a_network_error_and_is_retried(self):
        f = self.entry()
        self.srv.shutdown()
        self.srv.server_close()
        self.srv.shutdown = lambda: None                    # the clean-up shuts the server down again; make that harmless
        with self.assertRaises(IOError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("could not download", str(cm.exception))
        self.assertEqual(len(self.waits), 12)

    def test_a_connection_cut_mid_body_resumes_with_a_range(self):
        f = self.entry()
        self.srv.script[f["path"]] = [("cut", 3000)]
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual(self.srv.log[0][1], None)
        self.assertEqual(self.srv.log[1][1], "bytes=3000-")

    def test_the_server_ignoring_range_restarts_from_zero(self):
        f = self.entry()
        os.makedirs(os.path.dirname(self.dest(f)), exist_ok=True)
        with open(self.dest(f) + ".part", "wb") as fh:
            fh.write(DATA[:100])
        self.srv.script[f["path"]] = [("ignore_range",)]
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)

    def test_a_stale_partial_file_that_gets_416_starts_again(self):
        f = self.entry()
        os.makedirs(os.path.dirname(self.dest(f)), exist_ok=True)
        with open(self.dest(f) + ".part", "wb") as fh:
            fh.write(b"\xff" * 100)
        self.srv.script[f["path"]] = [("416",)]
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)


class RetryBudgetTests(Case):
    def test_progress_gives_the_retry_budget_back(self):
        # 10240 bytes, the line drops after 100 bytes on every request: about 103 requests, far more than 13,
        # but every one of them made progress, so the download must finish (the launcher's rule).
        f = self.entry()
        self.srv.script[f["path"]] = [("cut", 100)] * 200
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertGreater(len(self.srv.log), 13)
        self.assertLessEqual(max(self.waits), 1, "after progress the wait starts small again")

    def test_tries_without_progress_still_run_out(self):
        f = self.entry()
        self.srv.script[f["path"]] = [("cut", 0)] * 50           # hangs up before sending a single byte
        with self.assertRaises(IOError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("could not download", str(cm.exception))
        self.assertEqual(len(self.srv.log), 13)
        self.assertEqual(len(self.waits), 12)

    def test_a_stall_after_progress_gets_a_fresh_budget_but_not_an_endless_one(self):
        f = self.entry()
        # five empty tries, then one that brings 500 bytes (the budget is given back), then the server only
        # answers 503: 5 + 1 + 12 retries = 18 requests, and then it still gives up
        self.srv.script[f["path"]] = [("status", 503)] * 5 + [("cut", 500)] + [("status", 503)] * 50
        with self.assertRaises(IOError):
            wsi.fetch(self.base, self.cache, f)
        self.assertEqual(len(self.srv.log), 18)
        self.assertEqual(len(self.waits), 17)


class ContentRangeTests(Case):
    def resume(self, kind):
        f = self.entry()
        os.makedirs(os.path.dirname(self.dest(f)), exist_ok=True)
        with open(self.dest(f) + ".part", "wb") as fh:
            fh.write(DATA[:100])
        self.srv.script[f["path"]] = [(kind,)]
        return f

    def test_a_206_with_the_wrong_start_is_not_trusted(self):
        # without the check these bytes would be glued on at the wrong place and only the checksum would notice
        f = self.resume("bad_start")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual([r for _, r in self.srv.log], ["bytes=100-", None])    # discarded, then fetched whole

    def test_a_206_without_content_range_is_not_trusted(self):
        f = self.resume("no_content_range")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual([r for _, r in self.srv.log], ["bytes=100-", None])

    def test_a_206_with_a_garbled_content_range_is_not_trusted(self):
        f = self.resume("garbage_range")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual(len(self.srv.log), 2)

    def test_a_206_that_sends_more_than_its_content_range_is_not_trusted(self):
        f = self.resume("overrun")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f)
        self.assertEqual(len(self.srv.log), 2)

    def test_a_content_range_total_that_disagrees_with_the_manifest_fails(self):
        f = self.resume("bad_total")
        with self.assertRaises(ValueError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("the manifest says", str(cm.exception))

    def test_check_content_range_directly(self):
        f = {"path": "p", "size": 1000}
        self.assertEqual(wsi.check_content_range("bytes 100-999/1000", 100, f), 900)
        self.assertEqual(wsi.check_content_range("bytes 100-199/*", 100, f), 100)
        for bad in (None, "", "bytes 100-999", "items 100-999/1000", "bytes 200-999/1000", "bytes 100-50/1000"):
            with self.subTest(bad=bad):
                with self.assertRaises(wsi._BadRange):
                    wsi.check_content_range(bad, 100, f)
        with self.assertRaises(ValueError):
            wsi.check_content_range("bytes 100-1000/1001", 100, f)


class LocalFileErrorTests(Case):
    def patched_open(self, failing):
        real = open

        def fake(path, mode="r", *a, **k):
            if str(path).endswith(".part") and ("w" in mode or "a" in mode):
                return failing(real, path, mode, *a, **k)
            return real(path, mode, *a, **k)
        wsi.open = fake                                      # the module looks `open` up in its own namespace first
        self.addCleanup(lambda: wsi.__dict__.pop("open", None))

    def test_a_disk_error_opening_the_part_is_not_retried(self):
        f = self.entry()

        def failing(real, path, mode, *a, **k):
            raise OSError(errno.ENOSPC, "No space left on device")
        self.patched_open(failing)
        with self.assertRaises(wsi.LocalFileError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("could not write", str(cm.exception))
        self.assertIn("No space left", str(cm.exception))
        self.assertEqual(len(self.srv.log), 1)
        self.assertEqual(self.waits, [])

    def test_a_disk_error_while_writing_is_not_retried(self):
        f = self.entry()

        class Failing:
            def __init__(self, fh):
                self.fh = fh

            def write(self, data):
                raise OSError(errno.ENOSPC, "No space left on device")

            def __enter__(self):
                return self

            def __exit__(self, *a):
                self.fh.close()
        self.patched_open(lambda real, path, mode, *a, **k: Failing(real(path, mode, *a, **k)))
        with self.assertRaises(wsi.LocalFileError):
            wsi.fetch(self.base, self.cache, f)
        self.assertEqual(len(self.srv.log), 1)
        self.assertEqual(self.waits, [])


class ZeroByteTests(Case):
    def test_an_empty_manifest_entry_downloads_without_a_request(self):
        f = self.entry("layouts/empty.layout", b"")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f, b"")
        self.assertEqual(self.srv.log, [], "nothing needs to be requested for an empty file")
        self.assertTrue(wsi.is_done(self.dest(f), f))
        wsi.fetch(self.base, self.cache, f)                  # and a second run is a no-op

    def test_a_stale_non_empty_part_for_an_empty_entry_is_replaced(self):
        # the manifest changed to size 0 while an old .part was lying in the cache
        f = self.entry("z.bin", b"")
        os.makedirs(os.path.dirname(self.dest(f)), exist_ok=True)
        with open(self.dest(f) + ".part", "wb") as fh:
            fh.write(b"stale")
        wsi.fetch(self.base, self.cache, f)
        self.assert_downloaded(f, b"")
        self.assertEqual(self.srv.log, [])
        self.assertTrue(wsi.is_done(self.dest(f), f))

    def test_an_empty_entry_with_a_wrong_checksum_still_fails(self):
        f = {"path": "e.bin", "size": 0, "sha256": "a" * 64}
        with self.assertRaises(ValueError) as cm:
            wsi.fetch(self.base, self.cache, f)
        self.assertIn("does not match its checksum", str(cm.exception))

    def test_a_whole_download_with_an_empty_file_completes(self):
        files = {n: f"synthetic {n}".encode() for n in wsi.REQUIRED}
        files["layouts/empty.layout"] = b""
        entries = [self.entry(n, d) for n, d in files.items()]
        self.srv.files["manifest.json"] = json.dumps({"files": entries}).encode()
        wsi.download(self.base, self.cache)
        for e in entries:
            self.assertTrue(wsi.is_done(self.dest(e), e), e["path"])


class ManifestPathTests(Case):
    """Manifest paths get the same rules as index names (Windows device names, trailing dots), not only the regex."""

    def manifest(self, extra):
        files = {n: b"synthetic" for n in wsi.REQUIRED}
        entries = [self.entry(n, d) for n, d in files.items()]
        entries.append({"path": extra, "size": 3, "sha256": "b" * 64})
        self.srv.files["manifest.json"] = json.dumps({"files": entries}).encode()

    def test_hostile_manifest_paths_are_refused(self):
        for bad in ("NUL", "dir/CON.txt", "com1.bin", "a/lpt3", "trailing.", "dir./x", "a/../b", "../x", "./x", "a//b",
                    "nul .txt"):
            with self.subTest(path=bad):
                self.manifest(bad)
                with self.assertRaises(ValueError) as cm:
                    wsi.load_manifest(self.base)
                self.assertIn("unsafe path in the manifest", str(cm.exception))

    def test_ordinary_manifest_paths_still_load(self):
        self.manifest("layouts/ClientData.layout")
        self.assertEqual(len(wsi.load_manifest(self.base)["files"]), len(wsi.REQUIRED) + 1)


if __name__ == "__main__":
    unittest.main()
