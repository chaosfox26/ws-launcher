#!/usr/bin/env python3
"""Zero-drift validator and catalog generator for the WS Launcher documentation.

It checks CODE_MAP.md and API_MAP.md against the real source tree, then writes docs/catalog.js (the data
read by tooling: `window.CATALOG = {...};`).  docs/index.html and docs/assets/ are never read or
written.  Python 3.8+, standard library only, deterministic, safe from any cwd.

Usage:
    python3 docs/sync_docs.py            validate, then regenerate docs/catalog.js
    python3 docs/sync_docs.py --check    validate and compare, never write (exit 1 on any drift, a missing or stale
                                         catalog.js, or an item whose file is not in the catalog file set; a catalog.js
                                         with CRLF line endings is compared as LF)
    python3 docs/sync_docs.py --report   validate and print the counts (never writes, never compares catalog.js; cannot
                                         be combined with --check: exit 2)
    python3 docs/sync_docs.py --self-test  run the built-in unit checks of the parsers
    python3 docs/sync_docs.py --root DIR   use DIR as the project root (testing)

Checks (every error names file, line and problem; ALL errors are listed, grouped by check):
 1 layout     (root folders starting with "." are ignored) CODE_MAP.md "## 1." table `| Path | Layer | Role |`: every path exists, every project file
              is listed (folder rows only for docs/assets/, assets/source/, dist/, graphify-out/, target/
              and only when the Role says `(folder)`), every crates/**/*.rs file has a
              ``### `path` (N lines)`` section whose N is the real line count, no section for a missing file.
 2 symbols    `| Symbol | Kind | Line | Role |` rows: Line is inside the file, the last `::` segment of the
              Symbol is a whole word on that line (for a .rs file the comments are blanked first, so a name that
              only appears in a comment does not count); rows ascending by Line (warning only).
 3 refs       every `path:line` / `path:line-line` span in both maps (fenced code blocks are skipped): the path
              resolves to exactly one real file (a complete path such as `Cargo.toml` wins; otherwise a unique
              suffix such as `controller/mod.rs`), the line exists, and the nearest backticked identifier before
              it (same paragraph, table row or list item) occurs on that line: an identifier-like span as a whole
              word (last `::` segment), a message span (`INSTALL FAILED: <message>`) by its fixed text before
              the first `<` or `{`.  No preceding span: only file and line are checked.
 4 api        API_MAP.md `| Item | Kind | Line | Signature | Contract |` rows match 1:1 the public items
              of crates/wslauncher-core/src (see `RustFile.scan_items`), the Line holds the item name, every
              pub field / variant is named in Signature or Contract, the Signature occurs in the source (fn, const, type
              and so on; for a struct, enum or trait the whole body: fields, variants, trait methods; `/* ... */` or
              `...` in a Signature is a wildcard).
              `#[cfg(any(test, feature = ..))] pub mod testutil` items are OPTIONAL: validated when documented,
              never required (the spec says skip them; the maps document them).
 5 flags      "--x" / "/S" string literals of the CLI sources versus the `| Flag |` tables.
 6 env        WSLAUNCHER_* tokens in crates/**/*.rs, build.sh, tests/* versus the `| Variable |` tables
              (only names with the WSLAUNCHER_ prefix are compared; other names such as HOME are documentation).
 7 config     `| Key | Type | Default |` table versus the keys config.rs reads in `from_json`
              (string literal given to `map.get(..)` or as 2nd argument of a helper taking `&map`) and
              writes (fields of the struct under `#[serde(rename_all = "PascalCase")]`).
 8 walkthrough  every `### Walkthrough: <title>` block has a numbered list of 2..14 steps, each with a reference.
 9 bare line numbers  in both maps, outside fenced code blocks and backtick spans, no "line 12" / "lines 3-9" /
              "line #12" / "line: 12" / "L120" prose (the word line or lines, any case, then a digit; a no-break space
              counts as a space) and no `path.rs:12` written without backticks; a line number must be a `path:line`
              reference so check 3 can verify it.  A backticked span that is clearly a line reference but not exactly
              `path:line` or `path:first-last` (en-dash range, `path:L12`, `path#L12`, `path: 12`, `path:12:5`) is reported
              as malformed.
 Rust files with an unclosed or stray bracket are reported ("unbalanced brackets", with the line); the scan stops
 that range at the unmatched bracket instead of looping.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import datetime
import os
import re
import signal
import sys
import tempfile
import threading
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterator, List, NamedTuple, Optional, Sequence, Set, Tuple

DEFAULT_ROOT = Path(__file__).resolve().parent.parent
CODE_MAP, API_MAP, INDEX_HTML = "CODE_MAP.md", "API_MAP.md", "docs/index.html"
CORE_SRC = "crates/wslauncher-core/src"
CORE_TESTS = "crates/wslauncher-core/tests"
CLI_FILES = ["crates/wslauncher/src/cli.rs", "crates/wslauncher/src/cli/install.rs",
             "crates/wslauncher/src/cmdline.rs", "crates/wslauncher-setup/src/plan.rs"]
CONFIG_FILE = "crates/wslauncher-core/src/config.rs"
ENV_EXTRA_FILES = ["build.sh"]
# Directories never listed (generated or private); root-level only unless noted.
SKIP_DIR_NAMES = {".git", "target", "__pycache__"}           # at any depth
SKIP_ROOT_DIRS = {"dist", "graphify-out", "test-out"}       # at the root only (test-out: gitignored output);
#                                                           every root folder starting with "." is skipped too (.git, .impeccable, ...)
SKIP_ROOT_FILES = {".buildlock"}                            # gitignored transient lock file
SKIP_PREFIXES = ("assets/source/",)
FOLDER_ROWS = {"docs/assets/", "assets/source/", "dist/", "graphify-out/", "target/"}
GENERATED_FOLDERS = {"dist/", "graphify-out/", "target/"}   # a fresh checkout may lack them
GENERATED_FILES = {"docs/catalog.js"}                       # our own output: listed in the layout, may be missing before the first run
KINDS = {"fn", "method", "struct", "enum", "variant", "trait", "const", "static", "type", "mod",
         "impl", "test", "file"}
BINARY_EXT = {".png", ".jpg", ".jpeg", ".webp", ".ico", ".ttf", ".otf", ".woff", ".woff2", ".exe", ".gif"}
REF_EXTS = "rs|toml|sh|py|md|manifest|tsv|txt|json|html|lock|yml|yaml"
REF_RE = re.compile(r"^([A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:%s)):(\d+)(?:-(\d+))?$" % REF_EXTS)
SPAN_RE = re.compile(r"`([^`\n]+)`")
FLAG_RE = re.compile(r"^(?:--[a-z][a-z0-9-]*|/S)$")
ENV_RE = re.compile(r"WSLAUNCHER_[A-Z0-9_]+")
MAX_ROUTE = 10
# A line number written in prose: "line 12", "Lines 3-9", "line #12", "line: 12", "line:12", "line no. 12", "line number 12",
# "ln 12" (any case; any Unicode space counts as a space, and a full-width colon as a colon), "L120", "L 120" or
# "at L 120" (capital L only).  Check 3 can only verify a `path:line` reference.
COLONS = ":\uff1a"
BARE_LINE_RE = re.compile(r"\b(?:lines?|ln)(?:\s+(?:(?:no|nos|num|number|numbers)\b\.?\s*)?#?\s*|\s*[#%s]\s*#?\s*)\d"
                          r"|\b(?-i:L)\s?\d+\b" % COLONS, re.IGNORECASE)
# A backticked span that is clearly meant as a line reference but is not the exact `path:line` / `path:line-line`
# form (en-dash range, `L120`, `#L120`, `path: 12`, `path line 12`, `path:12:5`): check 3 would skip it silently.
MALFORMED_REF_RE = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:%s)(?:\s*[%s#]\s*(?:L|lines?\s*#?\s*[%s]?\s*)?|\s+(?:L|lines?)\s*#?\s*[%s]?\s*)\d"
                              % (REF_EXTS, COLONS, COLONS, COLONS), re.IGNORECASE)
# A span that is only a file name, directly followed by the line number outside the backticks: `a.rs`:12
SPLIT_REF_RE = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:%s)$" % REF_EXTS)
SPLIT_NUM_RE = re.compile(r"^\s*[%s#]\s*L?\d+" % COLONS)
# A `path:line` reference in prose, outside backticks: check 3 never sees it.
PLAIN_REF_RE = re.compile(r"(?<![\w./-])[A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:%s)(?:[%s]|#L?)L?\d" % (REF_EXTS, COLONS))


# ----------------------------------------------------------------------------- error collection
class Report:
    """Collects errors (grouped by check) and warnings; printing order is insertion order."""

    def __init__(self) -> None:
        self.errors: Dict[str, List[str]] = {}
        self.warnings: List[str] = []

    def err(self, group: str, where: str, msg: str) -> None:
        self.errors.setdefault(group, []).append("%s: %s" % (where, msg))

    def warn(self, where: str, msg: str) -> None:
        self.warnings.append("%s: %s" % (where, msg))

    def count(self) -> int:
        return sum(len(v) for v in self.errors.values())

    def print(self, stream) -> None:
        for group, items in self.errors.items():
            print("[%s] %d error(s)" % (group, len(items)), file=stream)
            for it in items:
                print("  - " + it, file=stream)
        if self.warnings:
            print("[warnings] %d" % len(self.warnings), file=stream)
            for w in self.warnings:
                print("  - " + w, file=stream)


# ----------------------------------------------------------------------------- generic text helpers
def split_lines(text: str) -> List[str]:
    """Lines as an editor or `sed -n Np` counts them: split on LF only, CR dropped, no phantom last line."""
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return [ln[:-1] if ln.endswith("\r") else ln for ln in lines]


def split_md_row(line: str) -> List[str]:
    """Split a Markdown table row into cells.  `\\|` is a literal pipe; a `|` inside a backtick span
    does not split either (lenient, like the model script)."""
    s = line.strip()
    if not s.startswith("|"):
        return []
    cells: List[str] = []
    buf: List[str] = []
    in_code = False
    i, n = 1, len(s)
    while i < n:
        ch = s[i]
        if ch == "\\" and i + 1 < n and s[i + 1] == "|":
            buf.append("|")
            i += 2
            continue
        if ch == "`":
            in_code = not in_code
        elif ch == "|" and not in_code:
            cells.append("".join(buf).strip())
            buf = []
            i += 1
            continue
        buf.append(ch)
        i += 1
    tail = "".join(buf).strip()
    if tail:
        cells.append(tail)
    return cells


def is_md_separator(cells: Sequence[str]) -> bool:
    return bool(cells) and all(re.fullmatch(r":?-{2,}:?", c.strip()) for c in cells)


def strip_ticks(s: str) -> str:
    s = s.strip()
    return s[1:-1].strip() if len(s) >= 2 and s[0] == "`" and s[-1] == "`" else s


def plain(s: str) -> str:
    """Markdown to plain text: no backticks or bold markers, single spaces."""
    return re.sub(r"\s+", " ", s.replace("`", "").replace("**", "")).strip()


def shorten(s: str, n: int = 160) -> str:
    return s if len(s) <= n else s[: n - 3].rstrip() + "..."


def word_on_line(needle: str, line: str) -> bool:
    """`needle` as a whole word of `line`.  A needle with whitespace is a plain substring test."""
    if not needle:
        return False
    if re.search(r"\s", needle):
        return needle in line
    return re.search(r"(?<![A-Za-z0-9_])%s(?![A-Za-z0-9_])" % re.escape(needle), line) is not None


def ident_needle(span: str) -> str:
    """The word a reference identifier must show on its line: leading `&`/`mut `, a call tail
    `(..)` and generics are dropped, then the last `::` segment is taken."""
    s = span.strip()
    s = re.sub(r"^&\s*(?:mut\s+)?", "", s)
    s = re.sub(r"^mut\s+", "", s)
    m = re.match(r"^([^()\s]+)\s*\(.*\)$", s)
    if m:
        s = m.group(1)
    seg = s.split("::")[-1]
    m = re.match(r"^([A-Za-z_]\w*)<.*>$", seg)
    return m.group(1) if m else seg


IDENT_LIKE_RE = re.compile(r"[A-Za-z_]\w*|--[a-z][a-z0-9-]*|/S|[A-Za-z0-9_][A-Za-z0-9_.-]*")


def ident_check(span: str, line: str) -> Optional[Tuple[bool, str]]:
    """Does the reference identifier `span` show on `line`?  Returns (ok, what was looked for), or None when
    nothing can be checked.  An identifier-like span (`Config::load(x)`, `--yes`, `config.json`) must occur
    as a whole word (last `::` segment).  A phrase (a message such as `INSTALL FAILED: <message>`) is checked by
    its fixed text before the first `<` or `{` placeholder, if that is at least 3 characters long."""
    need = ident_needle(span)
    if IDENT_LIKE_RE.fullmatch(need):
        return word_on_line(need, line), need
    prefix = re.split(r"[<{]", span)[0].strip()
    if len(prefix) >= 3:
        return prefix in line, prefix
    return None


def normalise_sig(s: str) -> str:
    """Whitespace-normalise a Rust signature so a one-line doc copy matches multi-line source.  The body of a
    struct, enum or trait is part of the signature: `{ a, b, }` equals `{a, b}`; `#[attr]` markers are dropped."""
    s = re.sub(r"#\[[^\]]*\]", " ", s)                # field and variant attributes are not part of the signature
    s = re.sub(r"\s+", " ", s.strip())
    s = re.sub(r",\s*(?=[)\]>}])", "", s)          # trailing comma before a closer
    s = re.sub(r"\s+(?=[)\]>}])", "", s)
    s = re.sub(r"(?<=[(\[<{])\s+", "", s)
    return s.rstrip("{; ").strip()


def sig_in_source(sig: str, window: str, whole: bool = False) -> bool:
    """`sig` (with `...` wildcards) occurs in the normalised source `window`.  A block comment such as
    `{ /* private: a, b */ }` is a wildcard too (the maps use it for the hidden fields of a struct).
    With `whole`, the signature must also reach the end of the source item unless it ends in a wildcard: a struct,
    enum or trait row that shows only the header (`pub trait T`) would otherwise hide a changed body."""
    pieces = [normalise_sig(p) for p in re.sub(r"/\*.*?\*/", "...", sig, flags=re.S).split("...")]
    pos = 0
    hay = normalise_sig(window)
    last = max((i for i, p in enumerate(pieces) if p), default=-1)
    for i, p in enumerate(pieces):
        if not p:
            continue
        if whole and i == last and i == len(pieces) - 1:
            # no trailing wildcard: the last piece must be the end of the source item
            if not hay.endswith(p) or len(hay) - len(p) < pos:
                return False
            return True
        k = hay.find(p, pos)
        if k < 0:
            return False
        pos = k + len(p)
    return True


def parse_span_ref(content: str) -> Optional[Tuple[str, int, int]]:
    """`path:line` or `path:line-line` span content -> (path, first, last) or None."""
    m = REF_RE.match(content.strip())
    if not m:
        return None
    a = int(m.group(2))
    return m.group(1), a, int(m.group(3)) if m.group(3) else a


# ----------------------------------------------------------------------------- the project on disk
class Project:
    """Read-only view of the project tree with caching."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self._text: Dict[str, Optional[str]] = {}
        self._lines: Dict[str, List[str]] = {}
        self._code_lines: Dict[str, List[str]] = {}
        self.files = self._walk()
        self.file_set = set(self.files)

    def _walk(self) -> List[str]:
        out: List[str] = []
        for dp, dns, fns in os.walk(str(self.root)):
            rel_dir = Path(dp).relative_to(self.root).as_posix()
            rel_dir = "" if rel_dir == "." else rel_dir
            dns[:] = sorted(d for d in dns if d not in SKIP_DIR_NAMES
                            and not (rel_dir == "" and (d in SKIP_ROOT_DIRS or d.startswith("."))))
            for fn in sorted(fns):
                rel = (rel_dir + "/" + fn) if rel_dir else fn
                if rel in SKIP_ROOT_FILES or rel.startswith(SKIP_PREFIXES) or fn.endswith(".pyc"):
                    continue
                out.append(rel)
        return sorted(out)

    def exists(self, rel: str) -> bool:
        return (self.root / rel).exists()

    def is_text(self, rel: str) -> bool:
        return (Path(rel).suffix.lower() not in BINARY_EXT and Path(rel).name != "Cargo.lock"
                and not rel.startswith(tuple(GENERATED_FOLDERS)))

    def text(self, rel: str) -> Optional[str]:
        if rel in SKIP_READ:                        # docs/index.html is never read; docs/catalog.js is our output
            return None
        if rel not in self._text:
            p = self.root / rel
            try:
                self._text[rel] = p.read_bytes().decode("utf-8").replace("\r\n", "\n")
            except (OSError, UnicodeDecodeError):
                self._text[rel] = None
        return self._text[rel]

    def lines(self, rel: str) -> List[str]:
        if rel not in self._lines:
            t = self.text(rel)
            self._lines[rel] = split_lines(t) if t is not None else []
        return self._lines[rel]

    def code_lines(self, rel: str) -> List[str]:
        """Like `lines`, but a .rs file has its comments (line, block and doc comments) blanked to spaces, so a
        name that only appears in a comment is not found.  Line numbers are unchanged."""
        if not rel.endswith(".rs"):
            return self.lines(rel)
        if rel not in self._code_lines:
            t = self.text(rel)
            self._code_lines[rel] = split_lines(tokenize_rust(t)[1]) if t is not None else []
        return self._code_lines[rel]

    def resolve(self, ref_path: str) -> Tuple[Optional[str], str]:
        """Unique-suffix match of a (possibly shortened) path.  Returns (path, error text)."""
        if ref_path in self.file_set:               # a complete path is never ambiguous (`Cargo.toml` = the root one)
            return ref_path, ""
        hits = [f for f in self.files if f.endswith("/" + ref_path)]
        if len(hits) == 1:
            return hits[0], ""
        if not hits:
            return None, "no file matches path `%s`" % ref_path
        return None, "path `%s` is ambiguous (%s)" % (ref_path, ", ".join(hits[:4]))


# ----------------------------------------------------------------------------- markdown model
@dataclass
class Table:
    header: List[str]
    line: int
    h2: str
    h3: str
    h3_line: int
    rows: List[Tuple[int, List[str]]] = field(default_factory=list)


class MdDoc:
    """Headings and tables of a Markdown file (code fences are skipped everywhere)."""

    def __init__(self, name: str, text: str) -> None:
        self.name = name
        self.lines = split_lines(text)
        self.tables: List[Table] = []
        self.headings: List[Tuple[int, int, str]] = []
        self.fenced: Set[int] = set()
        self._parse()

    def _parse(self) -> None:
        h2 = h3 = ""
        h3_line = 0
        cur: Optional[Table] = None
        sep_seen = False
        in_fence = False
        for no, raw in enumerate(self.lines, 1):
            if re.match(r"^\s*(```|~~~)", raw):
                in_fence = not in_fence
                self.fenced.add(no)
                cur = None
                continue
            if in_fence:
                self.fenced.add(no)
                continue
            m = re.match(r"^(#{1,6})\s+(.*?)\s*$", raw)
            if m:
                level, title = len(m.group(1)), m.group(2)
                self.headings.append((no, level, title))
                if level <= 2:
                    h2, h3, h3_line = title, "", 0
                elif level == 3:
                    h3, h3_line = title, no
                cur = None
                continue
            if raw.lstrip().startswith("|"):
                cells = split_md_row(raw)
                if cur is None:
                    cur = Table(cells, no, h2, h3, h3_line)
                    self.tables.append(cur)
                    sep_seen = False
                elif not sep_seen and is_md_separator(cells):
                    sep_seen = True
                else:
                    cur.rows.append((no, cells))
                continue
            cur = None


# ----------------------------------------------------------------------------- reference extraction
@dataclass
class RefHit:
    line: int
    text: str
    path: str
    first: int
    last: int
    ident: Optional[str]


def iter_ref_hits(lines: Sequence[str], skip: Set[int], first_line: int = 1) -> Iterator[RefHit]:
    """Every `path:line` span of the lines, with the nearest preceding non-reference backticked span of
    the same paragraph / table row / list item (None when there is none)."""
    ident: Optional[str] = None
    for off, raw in enumerate(lines):
        no = first_line + off
        if no in skip:
            ident = None
            continue
        s = raw.strip()
        if not s or s.startswith("#") or s.startswith("|") or re.match(r"^([-*+]|\d+[.)])\s", s):
            ident = None
        for m in SPAN_RE.finditer(raw):
            content = m.group(1)
            ref = parse_span_ref(content)
            if ref is None:
                ident = content
            else:
                yield RefHit(no, content, ref[0], ref[1], ref[2], ident)


def refs_in_text(text: str) -> List[Tuple[str, int, int]]:
    """References of a cell or step text, in order, as (path, first, last)."""
    out = []
    for m in SPAN_RE.finditer(text):
        ref = parse_span_ref(m.group(1))
        if ref:
            out.append(ref)
    return out


# ----------------------------------------------------------------------------- Rust tokenizer
class Tok(NamedTuple):
    kind: str      # id | life | str | chr | num | p
    text: str
    line: int
    start: int
    end: int


RAW_STR_RE = re.compile(r'(?:b|c)?r(#*)"')
IDENT_RE = re.compile(r"[^\W\d]\w*")


def tokenize_rust(src: str) -> Tuple[List[Tok], str]:
    """Tokens of Rust source (comments dropped) and `nocomment`, the source with comments blanked."""
    n, i, line = len(src), 0, 1
    toks: List[Tok] = []
    nocom = list(src)

    def blank(a: int, b: int) -> None:
        for k in range(a, b):
            if nocom[k] != "\n":
                nocom[k] = " "

    while i < n:
        c = src[i]
        if c == "\n":
            line += 1
            i += 1
            continue
        if c.isspace():
            i += 1
            continue
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
            continue
        if src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            line += src.count("\n", i, j)
            i = j
            continue
        m = RAW_STR_RE.match(src, i)
        if m:
            close = '"' + m.group(1)
            j = src.find(close, m.end())
            j = n if j < 0 else j + len(close)
            toks.append(Tok("str", src[i:j], line, i, j))
            line += src.count("\n", i, j)
            i = j
            continue
        if c == '"' or (c in "bc" and src.startswith('"', i + 1)):
            j = i + (1 if c == '"' else 2)
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            j = min(n, j + 1)
            toks.append(Tok("str", src[i:j], line, i, j))
            line += src.count("\n", i, j)
            i = j
            continue
        if c == "b" and src.startswith("'", i + 1):
            i += 1
            c = "'"
        if c == "'":
            if src.startswith("\\", i + 1):
                j = i + 3
                while j < n and src[j] != "'":
                    j += 1
                j += 1
                toks.append(Tok("chr", src[i:j], line, i, j))
            elif src.startswith("'", i + 2):
                j = i + 3
                toks.append(Tok("chr", src[i:j], line, i, j))
            else:
                mm = IDENT_RE.match(src, i + 1)
                j = mm.end() if mm else i + 1
                toks.append(Tok("life", src[i:j], line, i, j))
            i = j
            continue
        if c.isalpha() or c == "_":
            mm = IDENT_RE.match(src, i + 2) if src.startswith("r#", i) else None
            mm = mm or IDENT_RE.match(src, i)
            j = mm.end() if mm else i + 1
            toks.append(Tok("id", src[i:j], line, i, j))
            i = j
            continue
        if c.isdigit():
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            if src.startswith(".", j) and j + 1 < n and src[j + 1].isdigit():
                j += 1
                while j < n and (src[j].isalnum() or src[j] == "_"):
                    j += 1
            toks.append(Tok("num", src[i:j], line, i, j))
            i = j
            continue
        toks.append(Tok("p", c, line, i, i + 1))
        i += 1
    return toks, "".join(nocom)


def string_value(tok: Tok) -> str:
    """The text between the quotes of a string token (escapes are left as written)."""
    m = re.match(r'^(?:b|c)?r?(#*)"(.*)"\1$', tok.text, re.S)
    return m.group(2) if m else tok.text.strip('"')


def link_brackets(toks: Sequence[Tok]) -> List[int]:
    match = [-1] * len(toks)
    stack: List[int] = []
    pairs = {")": "(", "]": "[", "}": "{"}
    for i, t in enumerate(toks):
        if t.kind != "p":
            continue
        if t.text in "([{":
            stack.append(i)
        elif t.text in pairs and stack and toks[stack[-1]].text == pairs[t.text]:
            j = stack.pop()
            match[i], match[j] = j, i
    return match


def unbalanced_message(tok: Tok) -> str:
    return "unbalanced brackets: `%s` has no matching bracket, so the scanner stops that range and cannot read the rest" % tok.text


# ----------------------------------------------------------------------------- Rust public API scanner
class ApiItem:
    """One public item found in the crate."""

    def __init__(self, key: str, kind: str, name: str, line: int, modpath: Tuple[str, ...], sig: str) -> None:
        self.key, self.kind, self.name, self.line = key, kind, name, line
        self.modpath, self.sig = modpath, sig
        self.fields: List[str] = []
        self.variants: List[str] = []
        self.file = ""
        self.alt_lines: List[int] = []
        self.optional = False        # inside `pub mod testutil` (feature-gated): checked when documented, never required


def expand_use_tree(toks: Sequence[Tok], i: int, end: int, match: Sequence[int]) -> List[str]:
    """Leaf names of a `use` tree between token indexes [i, end): `a::{B, c::D as E, self, *}` -> B, E ..."""
    leaves: List[str] = []
    last = ""
    while i < end:
        t = toks[i]
        if t.kind == "p" and t.text == "{":
            close = match[i]
            if close < i:                          # unclosed `{`: nothing to read (the file is reported as unbalanced)
                return leaves
            j = i + 1
            while j < close:
                k = j
                depth = 0
                while k < close and not (depth == 0 and toks[k].text == ","):
                    if toks[k].text in ("{", "(", "[") and toks[k].kind == "p":
                        k = match[k]
                    k += 1
                for leaf in expand_use_tree(toks, j, k, match):
                    leaves.append(last if leaf == "self" and last else leaf)
                j = k + 1
            return leaves
        if t.kind == "id" and t.text == "as" and i + 1 < end:
            return [toks[i + 1].text]
        if t.kind == "id" or (t.kind == "p" and t.text == "*"):
            last = t.text
        i += 1
    return [last] if last else []


class RustFile:
    """Parse one Rust file: tokens, the public items of the crate API, and helpers for tests/fields."""

    def __init__(self, rel: str, src: str, modpath: Tuple[str, ...]) -> None:
        self.rel, self.src, self.modpath = rel, src, modpath
        self.toks, self.nocom = tokenize_rust(src)
        self.match = link_brackets(self.toks)
        self.items: List[ApiItem] = []
        self.private_mods: List[Tuple[str, ...]] = []
        self.types: Dict[Tuple[Tuple[str, ...], str], bool] = {}   # (modpath, type name) -> is public
        self.test_ranges: List[Tuple[int, int]] = []               # line ranges of `mod tests`
        self.optional = False                                      # True while scanning `mod testutil`

    # -- small helpers
    def t(self, i: int) -> str:
        return self.toks[i].text if 0 <= i < len(self.toks) else ""

    def is_p(self, i: int, ch: str) -> bool:
        return 0 <= i < len(self.toks) and self.toks[i].kind == "p" and self.toks[i].text == ch

    def skip_group(self, i: int) -> int:
        """Token index after the bracket group opened at token i.  An opener without a closing bracket ends the
        range (everything after it is unreadable), so the walk can never restart from an earlier token."""
        if self.match[i] > i:
            return self.match[i] + 1
        return len(self.toks) if self.is_p(i, "(") or self.is_p(i, "[") or self.is_p(i, "{") else i + 1

    def close_of(self, i: int, end: int) -> int:
        """Index of the bracket closing the opener at token i, or `end` when it has none (unbalanced: stop the range there)."""
        c = self.match[i]
        return c if i < c < end else end

    def unbalanced(self) -> Optional[Tok]:
        """The first bracket token without a partner (an unclosed opener or a stray closer), or None."""
        for tk, m in zip(self.toks, self.match):
            if m < 0 and tk.kind == "p" and tk.text in "([{)]}":
                return tk
        return None

    def find_end(self, k: int, end: int, stop_brace: bool) -> Tuple[int, str]:
        """First `;` (or `{` when stop_brace) at nesting depth 0 from token k."""
        while k < end:
            tk = self.toks[k]
            if tk.kind == "p":
                if tk.text in "([" or (tk.text == "{" and not stop_brace):
                    k = self.skip_group(k)
                    continue
                if tk.text == ";" or (tk.text == "{" and stop_brace):
                    return k, tk.text
            k += 1
        return end, ""

    def skip_generics(self, k: int) -> int:
        if not self.is_p(k, "<"):
            return k
        depth = 0
        while k < len(self.toks):
            if self.is_p(k, "<"):
                depth += 1
            elif self.is_p(k, ">") and not self.is_p(k - 1, "-"):
                depth -= 1
                if depth == 0:
                    return k + 1
            k += 1
        return k

    def split_commas(self, a: int, b: int) -> List[Tuple[int, int]]:
        """Token ranges separated by top-level commas (brackets and angle brackets respected)."""
        out, start, angle, k = [], a, 0, a
        while k < b:
            tk = self.toks[k]
            if tk.kind == "p":
                if tk.text in "([{":
                    k = self.skip_group(k)
                    continue
                prev = self.toks[k - 1] if k > a else None
                if tk.text == "<" and prev is not None and (prev.kind == "id" or prev.text in (":", ">", "<")):
                    angle += 1
                elif tk.text == ">" and angle and prev is not None and prev.text not in ("-", "="):
                    angle -= 1
                elif tk.text == "," and angle == 0:
                    out.append((start, k))
                    start = k + 1
            k += 1
        if start < b:
            out.append((start, b))
        return out

    def fields_of(self, a: int, b: int) -> List[Tuple[str, bool]]:
        """(name, is_pub) of the named fields in a struct body [a, b)."""
        res = []
        for s, e in self.split_commas(a, b):
            k = s
            while self.is_p(k, "#") and self.is_p(k + 1, "["):
                k = self.skip_group(k + 1)
            public = False
            if self.t(k) == "pub":
                if self.is_p(k + 1, "("):
                    k = self.skip_group(k + 1)
                else:
                    public = True
                    k += 1
            if k + 1 < e and self.toks[k].kind == "id" and self.is_p(k + 1, ":") and not self.is_p(k + 2, ":"):
                res.append((self.toks[k].text, public))
        return res

    def variants_of(self, a: int, b: int) -> List[str]:
        res = []
        for s, e in self.split_commas(a, b):
            k = s
            while self.is_p(k, "#") and self.is_p(k + 1, "["):
                k = self.skip_group(k + 1)
            if k < e and self.toks[k].kind == "id":
                res.append(self.toks[k].text)
        return res

    @staticmethod
    def attr_gates_test(text: str) -> bool:
        if re.match(r"^test$", text):
            return True
        return text.startswith("cfg(") and re.search(r"\btest\b", text) is not None and "not(test)" not in text

    # -- the scanner
    def scan_items(self) -> None:
        """Walk the whole file.  Public items are collected in `self.items` per the module docstring rules:
        skipped: cfg(test)/#[test] gated items, `mod tests` / `mod testutil`, pub(crate|super|in) items,
        items of private modules, items inside fn bodies and trait bodies, members of `impl Trait for T`."""
        self._block(0, len(self.toks), self.modpath, None, True)

    def _start_off(self, k: int) -> int:
        return self.toks[k].start if k < len(self.toks) else len(self.nocom)

    def _end_off(self, k: int) -> int:
        return self.toks[k].end if k < len(self.toks) else len(self.nocom)

    def _emit(self, kind: str, name: str, start_tok: int, end_off: int, modpath: Tuple[str, ...],
              impl: Optional[str], keyname: Optional[str] = None) -> ApiItem:
        parts = list(modpath) + ([impl] if impl else []) + [keyname or name]
        tk = self.toks[start_tok]
        it = ApiItem("::".join(parts), kind, keyname or name, tk.line, modpath, self.nocom[tk.start:end_off])
        it.file = self.rel
        it.optional = self.optional
        self.items.append(it)
        return it

    def _block(self, i: int, end: int, modpath: Tuple[str, ...], impl: Optional[str], visible: bool) -> None:
        toks = self.toks
        while i < end:
            gated = feature = False
            while self.is_p(i, "#") and (self.is_p(i + 1, "[") or (self.is_p(i + 1, "!") and self.is_p(i + 2, "["))):
                lb = i + 2 if self.is_p(i + 1, "!") else i + 1
                text = "".join(x.text for x in toks[lb + 1:self.close_of(lb, len(toks))])
                if self.attr_gates_test(text):
                    gated = True
                    feature = feature or "feature=" in text
                i = self.skip_group(lb)
            if i >= end:
                break
            first = i
            public = False
            if self.t(i) == "pub":
                if self.is_p(i + 1, "("):
                    i = self.skip_group(i + 1)
                else:
                    public = True
                    i += 1
            j = i
            while self.t(j) in ("default", "async", "unsafe", "extern") or \
                    (self.t(j) == "const" and self.t(j + 1) in ("fn", "unsafe", "async", "extern")):
                if self.t(j) == "extern" and j + 1 < len(toks) and toks[j + 1].kind == "str":
                    j += 1
                j += 1
            kw = self.t(j)
            show = public and visible and not gated
            if kw == "mod" and j + 1 < len(toks):
                i = self._mod(first, j, end, modpath, public, visible, gated, feature)
            elif kw == "impl":
                brace, _ = self.find_end(j + 1, end, True)
                i = self._impl(j, brace, end, modpath, visible, gated)
            elif kw == "fn":
                term, ch = self.find_end(j + 2, end, True)
                if show:
                    self._emit("method" if impl else "fn", self.t(j + 1), first, self._start_off(term), modpath, impl)
                i = self.skip_group(term) if ch == "{" else term + 1
            elif kw in ("struct", "enum", "union"):
                i = self._struct(first, j, end, modpath, impl, show)
            elif kw == "trait":
                term, ch = self.find_end(j + 2, end, True)
                self.types[(modpath, self.t(j + 1))] = public and visible
                if show and impl is None:
                    # the signature of a trait is its header AND its body (the method list), so a changed method is seen
                    stop = self._start_off(term) if ch != "{" else self._end_off(self.close_of(term, end))
                    self._emit("trait", self.t(j + 1), first, stop, modpath, None)
                i = self.skip_group(term) if ch == "{" else term + 1
            elif kw in ("type", "const", "static"):
                name_i = j + 2 if (kw == "static" and self.t(j + 1) == "mut") else j + 1
                term, _ = self.find_end(j + 1, end, False)
                name = self.t(name_i)
                if kw == "type":
                    self.types[(modpath, name)] = public and visible
                if show and name != "_" and not (kw == "type" and impl):
                    self._emit(kw, name, first, self._end_off(term), modpath, impl)
                i = term + 1
            elif kw == "use":
                term, _ = self.find_end(j + 1, end, False)
                if show and impl is None:
                    for leaf in expand_use_tree(toks, j + 1, term, self.match):
                        self._emit("reexport", leaf, first, self._end_off(term), modpath, None)
                i = term + 1
            elif kw == "macro_rules":
                k = j + 3
                i = self.skip_group(k) if self.is_p(k, "{") or self.is_p(k, "(") else k + 1
                if self.is_p(i, ";"):
                    i += 1
            else:
                term, ch = self.find_end(j, end, True)
                i = self.skip_group(term) if ch == "{" else term + 1
                if self.is_p(i, ";"):
                    i += 1

    def _mod(self, first: int, j: int, end: int, modpath: Tuple[str, ...], public: bool, visible: bool,
             gated: bool, feature: bool) -> int:
        name = self.t(j + 1)
        tests = name in ("tests", "testutil")
        if self.is_p(j + 2, ";"):
            if public and visible and not gated and not tests:
                self._emit("mod", name, first, self.toks[j + 2].end, modpath, None)
            elif not gated and not tests:
                self.private_mods.append(modpath + (name,))
            return j + 3
        if not self.is_p(j + 2, "{"):
            return j + 2
        close = self.close_of(j + 2, end)          # an unclosed `mod` body ends the range, never restarts the scan
        if name == "tests":
            self.test_ranges.append((self.toks[j].line, self.toks[min(close, len(self.toks) - 1)].line))
        if public and visible and not gated and not tests:
            self._emit("mod", name, first, self.toks[j + 2].start, modpath, None)
            self._block(j + 3, close, modpath + (name,), None, True)
        elif public and visible and name == "testutil" and feature and not self.optional:
            self.optional = True                   # `#[cfg(any(test, feature = ".."))] pub mod testutil`
            self._emit("mod", name, first, self.toks[j + 2].start, modpath, None)
            self._block(j + 3, close, modpath + (name,), None, True)
            self.optional = False
        return close + 1

    def _impl(self, j: int, brace: int, end: int, modpath: Tuple[str, ...], visible: bool, gated: bool) -> int:
        if brace >= len(self.toks) or not self.is_p(brace, "{"):
            return brace + 1
        k = self.skip_generics(j + 1)
        name, trait_impl = "", False
        while k < brace:
            x = self.toks[k]
            if x.kind == "id" and x.text == "for":
                trait_impl = True
            elif x.kind == "id" and x.text == "where":
                break
            elif x.kind == "p" and x.text == "<":
                k = self.skip_generics(k)
                continue
            elif x.kind == "id" and not trait_impl:
                name = x.text
            k += 1
        close = self.close_of(brace, end)
        if not trait_impl and name and visible and not gated:
            self._block(brace + 1, close, modpath, name, True)
        return close + 1

    def _struct(self, first: int, j: int, end: int, modpath: Tuple[str, ...], impl: Optional[str], show: bool) -> int:
        kw, name = self.t(j), self.t(j + 1)
        k = self.skip_generics(j + 2)
        pub_decl = self.toks[first].text == "pub" and not self.is_p(first + 1, "(")
        self.types[(modpath, name)] = pub_decl
        term, ch = self.find_end(k, end, True)
        it = None
        if show and impl is None:
            it = self._emit("enum" if kw == "enum" else "struct", name, first,
                            self._start_off(term) if ch == "{" else self._end_off(term), modpath, None)
        if ch == "{":
            close = self.close_of(term, end)
            if it is not None:
                it.sig = self.nocom[self.toks[first].start:self._end_off(close)]    # header AND body: fields and variants are compared too
                if kw == "enum":
                    it.variants = self.variants_of(term + 1, close)
                else:
                    it.fields = [n for n, pub in self.fields_of(term + 1, close) if pub]
            return close + 1
        return term + 1


def module_path_of(rel: str) -> Tuple[str, ...]:
    """crates/wslauncher-core/src/mirror/http.rs -> ('mirror', 'http'); lib.rs -> (); mirror/mod.rs -> ('mirror',)."""
    parts = rel[len(CORE_SRC) + 1:-3].split("/")
    if parts[-1] in ("lib", "mod"):
        parts.pop()
    return tuple(parts)


def scan_core_api(proj: Project, rep: Report) -> Tuple[Dict[str, ApiItem], Dict[str, RustFile]]:
    """Public items of the core crate keyed by `module::[Type::]name`; also all parsed files."""
    rust: Dict[str, RustFile] = {}
    items: Dict[str, ApiItem] = {}
    private: List[Tuple[str, ...]] = []
    for rel in proj.files:
        if rel.startswith(CORE_SRC + "/") and rel.endswith(".rs"):
            src = proj.text(rel)
            if src is None:
                rep.err("api", rel, "file is not valid UTF-8")
                continue
            rf = RustFile(rel, src, module_path_of(rel))
            bad = rf.unbalanced()
            if bad is not None:
                rep.err("api", where(rel, bad.line), unbalanced_message(bad))
            rf.scan_items()
            rust[rel] = rf
            private.extend(rf.private_mods)
    for rf in rust.values():
        for it in rf.items:
            if any(it.modpath[:len(p)] == p for p in private):
                continue
            if it.kind in ("method", "const") and it.key.count("::") > len(it.modpath):
                owner = it.key.split("::")[len(it.modpath)]
                if rf.types.get((it.modpath, owner), True) is False:
                    continue
            if it.key in items:
                items[it.key].alt_lines.append(it.line)
            else:
                items[it.key] = it
    return items, rust


# ----------------------------------------------------------------------------- the parsed model
@dataclass
class LayoutRow:
    line: int
    path: str
    layer: str
    role: str
    folder: bool


@dataclass
class SymRow:
    line: int
    file: str
    symbol: str
    kind: str
    src_line: int
    role: str


@dataclass
class ApiRow:
    line: int
    item: str
    kind: str
    src_line: int
    sig: str
    contract: str


@dataclass
class NamedRow:
    """A flag / env var / config key table row."""
    line: int
    name: str
    header: List[str]
    cells: List[str]


@dataclass
class Walk:
    line: int
    title: str
    intro: str
    steps: List[Tuple[int, str]]    # (line of the step's first line, text of the whole step)


@dataclass
class Model:
    code: MdDoc
    api: MdDoc
    layout: List[LayoutRow] = field(default_factory=list)
    layout_line: int = 0
    sections: Dict[str, Tuple[int, int]] = field(default_factory=dict)
    symbols: List[SymRow] = field(default_factory=list)
    api_rows: List[ApiRow] = field(default_factory=list)
    flags: List[NamedRow] = field(default_factory=list)
    envs: List[NamedRow] = field(default_factory=list)
    configs: List[NamedRow] = field(default_factory=list)
    walks: List[Walk] = field(default_factory=list)
    stats: Dict[str, int] = field(default_factory=dict)


SECTION_RE = re.compile(r"^`([^`]+)`\s*\((\d+)\s+lines?\)\s*$")


def hdr(t: Table, *names: str) -> bool:
    return [h.strip() for h in t.header[:len(names)]] == list(names)


def parse_model(proj: Project, rep: Report) -> Optional[Model]:
    docs: List[MdDoc] = []
    for name in (CODE_MAP, API_MAP):
        txt = proj.text(name)
        if txt is None:
            rep.err("layout", name, "file is missing or not UTF-8")
            return None
        docs.append(MdDoc(name, txt))
    m = Model(docs[0], docs[1])
    cells_at = lambda cells, k: cells[k] if k < len(cells) else ""   # noqa: E731

    for t in m.code.tables:
        if hdr(t, "Path", "Layer", "Role") and t.h2.startswith("1."):
            m.layout_line = m.layout_line or t.line
            for no, c in t.rows:
                if len(c) < 3:
                    rep.err("layout", "%s:%d" % (CODE_MAP, no), "layout row needs 3 cells (Path, Layer, Role), found %d" % len(c))
                    continue
                p = strip_ticks(c[0])
                m.layout.append(LayoutRow(no, p, strip_ticks(c[1]), " | ".join(c[2:]), p.endswith("/")))
        elif hdr(t, "Symbol", "Kind", "Line"):
            sec = SECTION_RE.match(t.h3) if t.h3 else None
            if not sec:
                rep.err("symbols", "%s:%d" % (CODE_MAP, t.line), "symbol table is not under a ### `path` (N lines) heading")
                continue
            for no, c in t.rows:
                if len(c) < 4:
                    rep.err("symbols", "%s:%d" % (CODE_MAP, no), "symbol row needs 4 cells, found %d" % len(c))
                    continue
                ln = c[2].strip()
                m.symbols.append(SymRow(no, sec.group(1), strip_ticks(c[0]), c[1].strip().strip("`"),
                                        int(ln) if ln.isdigit() else -1, " | ".join(c[3:])))
                if not ln.isdigit():
                    rep.err("symbols", "%s:%d" % (CODE_MAP, no), "Line cell `%s` is not an integer" % ln)
    if not m.layout:
        rep.err("layout", CODE_MAP, "no layout table found: expected a `| Path | Layer | Role |` table under a `## 1.` heading")
    for no, lvl, title in m.code.headings:
        sec = SECTION_RE.match(title) if lvl == 3 else None
        if sec:
            if sec.group(1) in m.sections:
                rep.err("layout", "%s:%d" % (CODE_MAP, no), "duplicate section for `%s`" % sec.group(1))
            m.sections[sec.group(1)] = (no, int(sec.group(2)))

    for t in m.api.tables:
        if hdr(t, "Item", "Kind", "Line", "Signature", "Contract"):
            for no, c in t.rows:
                if len(c) < 5:
                    rep.err("api", "%s:%d" % (API_MAP, no), "API row needs 5 cells, found %d" % len(c))
                    continue
                ln = c[2].strip()
                m.api_rows.append(ApiRow(no, strip_ticks(c[0]), c[1].strip().strip("`"), int(ln) if ln.isdigit() else -1,
                                         c[3], " | ".join(c[4:])))
                if not ln.isdigit():
                    rep.err("api", "%s:%d" % (API_MAP, no), "Line cell `%s` is not an integer" % ln)
        elif t.header and t.header[0].strip() == "Flag":
            for no, c in t.rows:
                for span in SPAN_RE.findall(cells_at(c, 0)):
                    tok = span.split()[0] if span.split() else ""
                    if FLAG_RE.match(tok):
                        m.flags.append(NamedRow(no, tok, t.header, c))
        elif t.header and t.header[0].strip() == "Variable":
            for no, c in t.rows:
                for span in SPAN_RE.findall(cells_at(c, 0)):
                    if re.fullmatch(r"[A-Z][A-Z0-9_]*", span.strip()):
                        m.envs.append(NamedRow(no, span.strip(), t.header, c))
        elif hdr(t, "Key", "Type", "Default"):
            for no, c in t.rows:
                key = strip_ticks(cells_at(c, 0))
                if key:
                    m.configs.append(NamedRow(no, key, t.header, c))
    m.walks = parse_walkthroughs(m.code)
    return m


def parse_walkthroughs(doc: MdDoc) -> List[Walk]:
    out: List[Walk] = []
    heads = doc.headings
    for hi, (no, _lvl, title) in enumerate(heads):
        mt = re.match(r"^Walkthrough:\s*(.+)$", title)
        if not mt:
            continue
        stop = heads[hi + 1][0] if hi + 1 < len(heads) else len(doc.lines) + 1
        intro: List[str] = []
        steps: List[Tuple[int, str]] = []
        blank = False
        base = -1                                   # indent of the first numbered line: the indent of the steps
        width = 3                                   # content offset of a step ("1. " is 3): deeper than that is nested
        for ln in range(no + 1, stop):
            if ln in doc.fenced:
                continue
            raw = doc.lines[ln - 1]
            st = re.match(r"^(\s*)(\d+)[.)]\s+(.*)$", raw)
            if st and steps and len(st.group(1).expandtabs(4)) >= base + width:
                # a numbered line indented to the content of the step above (CommonMark: at least the width of its
                # marker, "1. " = 3 columns) is a nested item and belongs to that step; less is a sibling step
                steps[-1] = (steps[-1][0], steps[-1][1] + " " + raw.strip())
                blank = False
            elif st:
                if not steps:
                    base = len(st.group(1).expandtabs(4))
                    width = len(st.group(2)) + 2
                steps.append((ln, st.group(3)))
                blank = False
            elif not raw.strip():
                blank = True
            elif steps:
                if blank and not raw.startswith((" ", "\t")):
                    break
                steps[-1] = (steps[-1][0], steps[-1][1] + " " + raw.strip())
                blank = False
            else:
                intro.append(raw.strip())
        out.append(Walk(no, mt.group(1).strip(), plain(" ".join(intro)), steps))
    return out


# ----------------------------------------------------------------------------- checks
def where(doc: str, line: int) -> str:
    return "%s:%d" % (doc, line)


def check_layout(proj: Project, m: Model, rep: Report) -> None:
    g = "1 layout"
    listed: Set[str] = set()
    folders: List[str] = []
    for r in m.layout:
        w = where(CODE_MAP, r.line)
        if r.path in listed:
            rep.err(g, w, "path `%s` is listed twice" % r.path)
        listed.add(r.path)
        if r.folder:
            if "(folder)" not in r.role:
                rep.err(g, w, "folder row `%s` must say `(folder)` in the Role cell" % r.path)
            if r.path not in FOLDER_ROWS:
                rep.err(g, w, "folder row `%s` is not allowed (allowed: %s); list files one by one" % (r.path, ", ".join(sorted(FOLDER_ROWS))))
            if r.path not in GENERATED_FOLDERS and not (proj.root / r.path).is_dir():
                rep.err(g, w, "folder `%s` does not exist" % r.path)
            folders.append(r.path)
        elif (not (proj.root / r.path).is_file() and not r.path.startswith(tuple(GENERATED_FOLDERS))
              and r.path not in GENERATED_FILES):
            rep.err(g, w, "path `%s` does not exist (or is not a file)" % r.path)
    for f in proj.files:
        if f not in listed and not any(f.startswith(p) for p in folders):
            rep.err(g, where(CODE_MAP, m.layout_line), "file `%s` exists but is not listed in the layout table" % f)
    rs = [f for f in proj.files if f.startswith("crates/") and f.endswith(".rs")]
    for f in rs:
        if f not in m.sections:
            rep.err(g, CODE_MAP, "no `### `%s` (N lines)` section for this .rs file" % f)
    for path, (no, n) in m.sections.items():
        if path not in proj.file_set:
            rep.err(g, where(CODE_MAP, no), "section for `%s` but the file does not exist" % path)
            continue
        text = proj.text(path) or ""
        real, wc = len(proj.lines(path)), text.count("\n")
        if n not in (real, wc):
            rep.err(g, where(CODE_MAP, no), "`%s` says %d lines, the file has %d" % (path, n, real))


def check_symbols(proj: Project, m: Model, rep: Report) -> None:
    g = "2 symbols"
    last: Dict[str, int] = {}
    for r in m.symbols:
        w = where(CODE_MAP, r.line)
        if r.file not in proj.file_set:
            continue                                 # reported by check 1
        if r.kind not in KINDS:
            rep.err(g, w, "unknown Kind `%s` for `%s` (allowed: %s)" % (r.kind, r.symbol, ", ".join(sorted(KINDS))))
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*", r.symbol):
            rep.err(g, w, "Symbol `%s` must be one identifier or Type::member" % r.symbol)
        lines = proj.lines(r.file)
        if r.src_line < 1 or r.src_line > len(lines):
            if r.src_line != -1:
                rep.err(g, w, "`%s` line %d is outside %s (%d lines)" % (r.symbol, r.src_line, r.file, len(lines)))
            continue
        word = r.symbol.split("::")[-1]
        code = proj.code_lines(r.file)
        if len(code) != len(lines):
            code = lines                            # cannot happen (the blanking keeps every newline); never index out of range
        if not word_on_line(word, code[r.src_line - 1]):
            why = "only in a comment on" if word_on_line(word, lines[r.src_line - 1]) else "not on"
            rep.err(g, w, "`%s`: word `%s` is %s %s:%d (the line is: %s)" % (r.symbol, word, why, r.file, r.src_line, shorten(lines[r.src_line - 1].strip(), 70)))
        if r.src_line < last.get(r.file, 0):
            rep.warn(w, "`%s` (line %d) is not in ascending Line order within %s" % (r.symbol, r.src_line, r.file))
        last[r.file] = r.src_line


def check_refs(proj: Project, m: Model, rep: Report) -> int:
    g = "3 references"
    n = 0
    for doc in (m.code, m.api):
        for h in iter_ref_hits(doc.lines, doc.fenced):
            n += 1
            w = where(doc.name, h.line)
            path, err = proj.resolve(h.path)
            if path is None:
                rep.err(g, w, "reference `%s`: %s" % (h.text, err))
                continue
            lines = proj.lines(path)
            if h.first < 1 or h.last < h.first or h.last > len(lines):
                rep.err(g, w, "reference `%s`: line range is outside %s (%d lines)" % (h.text, path, len(lines)))
                continue
            res = ident_check(h.ident, lines[h.first - 1]) if h.ident is not None else None
            if res is not None and not res[0]:
                rep.err(g, w, "reference `%s`: `%s` is not on %s:%d (the line is: %s)" % (h.text, res[1], path, h.first, shorten(lines[h.first - 1].strip(), 70)))
    return n


def bare_line_hits(lines: Sequence[str], skip: Set[int]) -> List[int]:
    """Line numbers (1-based) whose prose, outside fenced blocks and backtick spans, says "line 12" / "lines 3-9"."""
    return [no for no, raw in enumerate(lines, 1) if no not in skip and BARE_LINE_RE.search(SPAN_RE.sub("", raw))]


def malformed_ref_hits(lines: Sequence[str], skip: Set[int]) -> List[Tuple[int, str]]:
    """(line, span) of every backticked span outside fenced blocks that looks like a line reference of a file but is not
    exactly `path:line` or `path:line-line` (ASCII digits and ASCII hyphen)."""
    out = []
    for no, raw in enumerate(lines, 1):
        if no in skip:
            continue
        for mm in SPAN_RE.finditer(raw):
            span = mm.group(1).strip()
            if parse_span_ref(span) is None and MALFORMED_REF_RE.match(span):
                out.append((no, mm.group(1)))
            elif SPLIT_REF_RE.match(span) and SPLIT_NUM_RE.match(raw[mm.end():]):
                out.append((no, raw[mm.start() + 1:mm.end() + len(SPLIT_NUM_RE.match(raw[mm.end():]).group(0))]))
    return out


def plain_ref_hits(lines: Sequence[str], skip: Set[int]) -> List[Tuple[int, str]]:
    """(line, text) of every `path.rs:12` written in prose, outside fenced blocks and backtick spans."""
    out = []
    for no, raw in enumerate(lines, 1):
        if no in skip:
            continue
        for mm in PLAIN_REF_RE.finditer(SPAN_RE.sub("", raw)):
            out.append((no, mm.group(0)))
    return out


def check_bare_lines(m: Model, rep: Report) -> None:
    g = "9 bare line numbers"
    for doc in (m.code, m.api):
        for no in bare_line_hits(doc.lines, doc.fenced):
            rep.err(g, where(doc.name, no), "bare line number, write it as `path:line` so --check can verify it (the line is: %s)" % shorten(doc.lines[no - 1].strip(), 70))
        for no, span in malformed_ref_hits(doc.lines, doc.fenced):
            rep.err(g, where(doc.name, no), "malformed line reference `%s`: write it as `path:line` or `path:first-last` (digits and a plain hyphen only) so --check can verify it" % shorten(span, 70))
        for no, text in plain_ref_hits(doc.lines, doc.fenced):
            rep.err(g, where(doc.name, no), "line reference `%s` is not in backticks: write it as `path:line` so --check can verify it" % shorten(text, 70))


def collect_api_docs(m: Model) -> Dict[str, List[ApiRow]]:
    d: Dict[str, List[ApiRow]] = {}
    for r in m.api_rows:
        d.setdefault(r.item, []).append(r)
    return d


def check_api(proj: Project, m: Model, rep: Report, scan: Dict[str, ApiItem]) -> None:
    g = "4 api parity"
    docs = collect_api_docs(m)
    for key, rows in docs.items():
        for extra in rows[1:]:
            rep.err(g, where(API_MAP, extra.line), "item `%s` is documented twice (first at line %d)" % (key, rows[0].line))
    for key in sorted(set(scan) - set(docs), key=lambda k: (scan[k].file, scan[k].line)):
        it = scan[key]
        if it.optional:
            continue
        rep.err(g, where(it.file, it.line), "public item `%s` (%s) is missing from API_MAP.md" % (key, it.kind))
    for key in sorted(set(docs) - set(scan), key=lambda k: docs[k][0].line):
        rep.err(g, where(API_MAP, docs[key][0].line), "API_MAP.md row `%s` has no public item in the source (stale or misspelled)" % key)
    for key, rows in docs.items():
        if key not in scan:
            continue
        it, r = scan[key], rows[0]
        w = where(API_MAP, r.line)
        lines = proj.lines(it.file)
        if r.src_line not in [it.line] + it.alt_lines:
            if 1 <= r.src_line <= len(lines) and word_on_line(it.name, lines[r.src_line - 1]):
                rep.warn(w, "`%s`: Line %d holds the name but the definition is at %s:%d" % (key, r.src_line, it.file, it.line))
            else:
                rep.err(g, w, "`%s`: Line %d is wrong; `%s` is defined at %s:%d" % (key, r.src_line, it.name, it.file, it.line))
        if r.kind != it.kind:
            rep.err(g, w, "`%s`: Kind is `%s` but the source item is a `%s`" % (key, r.kind, it.kind))
        text = r.sig + " " + r.contract
        miss = [n for n in it.fields + it.variants if not re.search(r"(?<![A-Za-z0-9_])%s(?![A-Za-z0-9_])" % re.escape(n), text)]
        if miss:
            rep.err(g, w, "`%s`: pub field/variant name(s) not mentioned in Signature or Contract: %s" % (key, ", ".join(miss)))
        if it.kind in ("fn", "method", "const", "static", "type", "mod", "reexport", "struct", "enum", "trait"):
            spans = SPAN_RE.findall(r.sig)
            if not spans:
                rep.err(g, w, "`%s`: the Signature cell must hold the signature in backticks" % key)
            elif not sig_in_source(spans[0], it.sig):
                rep.err(g, w, "`%s`: signature `%s` does not occur in the source at %s:%d (source: `%s`)" % (key, shorten(spans[0], 90), it.file, it.line, shorten(normalise_sig(it.sig), 90)))
            elif it.kind in ("struct", "enum", "trait") and not sig_in_source(spans[0], it.sig, whole=True):
                rep.err(g, w, "`%s`: the signature shows only the header of the %s; write the body too (fields, variants or trait methods), or `{ ... }` to leave it out on purpose (source: `%s`)" % (key, it.kind, shorten(normalise_sig(it.sig), 90)))


def string_literals(rf: RustFile, skip_tests: bool = True) -> List[Tuple[str, Tok]]:
    out = []
    for tk in rf.toks:
        if tk.kind == "str" and not (skip_tests and any(a <= tk.line <= b for a, b in rf.test_ranges)):
            out.append((string_value(tk), tk))
    return out


def flag_sources(proj: Project, rep: Report) -> Tuple[Dict[str, Tuple[str, int]], Dict[str, Tuple[str, int]]]:
    """(exact literals, words found anywhere inside string literals) -> {flag: (file, line)}; first occurrence wins."""
    exact: Dict[str, Tuple[str, int]] = {}
    anywhere: Dict[str, Tuple[str, int]] = {}
    for rel in CLI_FILES:
        src = proj.text(rel)
        if src is None:
            rep.err("5 flags", rel, "source file missing")
            continue
        rf = RustFile(rel, src, ())
        bad = rf.unbalanced()
        if bad is not None:
            rep.err("5 flags", where(rel, bad.line), unbalanced_message(bad))
        rf.scan_items()
        for val, tk in string_literals(rf):
            if FLAG_RE.match(val):
                exact.setdefault(val, (rel, tk.line))
            for mm in re.finditer(r"(?<![\w-])(--[a-z][a-z0-9-]*)", val):
                anywhere.setdefault(mm.group(1), (rel, tk.line + val.count("\n", 0, mm.start())))
    return exact, anywhere


def check_flags(proj: Project, m: Model, rep: Report) -> Dict[str, Tuple[str, int]]:
    g = "5 cli flags"
    exact, anywhere = flag_sources(proj, rep)
    table: Dict[str, int] = {}
    for r in m.flags:
        table.setdefault(r.name, r.line)
    for f in sorted(set(exact) - set(table)):
        rep.err(g, where(*exact[f]), "flag `%s` is in the source but not in any `| Flag |` table of API_MAP.md" % f)
    for f in sorted(set(table) - set(exact) - set(anywhere), key=lambda x: table[x]):
        rep.err(g, where(API_MAP, table[f]), "flag `%s` is documented but appears nowhere in %s" % (f, ", ".join(p.split("/")[-1] for p in CLI_FILES)))
    locs = dict(anywhere)
    locs.update(exact)
    return locs


def env_source_files(proj: Project) -> List[str]:
    files = [f for f in proj.files if f.startswith("crates/") and f.endswith(".rs")]
    files += [f for f in ENV_EXTRA_FILES if f in proj.file_set]
    files += [f for f in proj.files if f.startswith("tests/") and proj.is_text(f)]
    return files


def check_env(proj: Project, m: Model, rep: Report) -> Dict[str, Tuple[str, int]]:
    g = "6 env vars"
    first: Dict[str, Tuple[str, int]] = {}
    for rel in env_source_files(proj):
        for no, ln in enumerate(proj.lines(rel), 1):
            for mm in ENV_RE.finditer(ln):
                first.setdefault(mm.group(0), (rel, no))
    table: Dict[str, int] = {}
    for r in m.envs:
        if r.name.startswith("WSLAUNCHER_"):
            table.setdefault(r.name, r.line)
    for v in sorted(set(first) - set(table)):
        rep.err(g, where(*first[v]), "env var `%s` is used in the source but not in an env table (`| Variable |`) of API_MAP.md" % v)
    for v in sorted(set(table) - set(first), key=lambda x: table[x]):
        rep.err(g, where(API_MAP, table[v]), "env var `%s` is documented but no source file mentions it" % v)
    return first


def serde_pascal_case(field_name: str) -> str:
    """The JSON key serde's `rename_all = "PascalCase"` gives a snake_case field: the first letter and the first
    letter after each underscore are upper-cased, every other character is kept as written (`scale_2x` -> `Scale2x`;
    `str.title()` would give `Scale2X`)."""
    return "".join(part[:1].upper() + part[1:] for part in field_name.split("_"))


def config_keys(proj: Project) -> Tuple[Dict[str, int], Dict[str, int], List[str]]:
    """(keys read, keys written, problems).  Read: string literals right after `get (` or after `map ,`
    inside non-test code of config.rs.  Written: the fields of the struct preceded by
    #[serde(rename_all = "PascalCase")] (snake_case -> PascalCase); a per-field `rename` is not supported."""
    src = proj.text(CONFIG_FILE)
    if src is None:
        return {}, {}, ["%s is missing" % CONFIG_FILE]
    rf = RustFile(CONFIG_FILE, src, ())
    bad = rf.unbalanced()
    if bad is not None:
        return {}, {}, ["line %d: %s" % (bad.line, unbalanced_message(bad))]
    rf.scan_items()
    toks = rf.toks
    read: Dict[str, int] = {}
    problems: List[str] = []
    for i, tk in enumerate(toks):
        if tk.kind != "str" or i < 2 or any(a <= tk.line <= b for a, b in rf.test_ranges):
            continue
        a, b = toks[i - 2].text, toks[i - 1].text
        if (a == "get" and b == "(") or (a == "map" and b == ","):
            read.setdefault(string_value(tk), tk.line)
    write: Dict[str, int] = {}
    for i, tk in enumerate(toks):
        if tk.kind == "str" and string_value(tk) == "PascalCase" and toks[i - 1].text == "=" and toks[i - 2].text == "rename_all":
            k = i
            while k < len(toks) and toks[k].text != "struct":
                k += 1
            brace, ch = rf.find_end(k, len(toks), True)
            for name, _pub in rf.fields_of(brace + 1, rf.match[brace]):
                write[serde_pascal_case(name)] = toks[brace].line
            if "rename" in "".join(t.text + " " for t in toks[brace:rf.match[brace]] if t.kind == "id"):
                problems.append("a field `rename` attribute is used: the key extraction rule must be extended")
    return read, write, problems


def check_config(proj: Project, m: Model, rep: Report) -> Dict[str, int]:
    g = "7 config keys"
    read, write, problems = config_keys(proj)
    for p in problems:
        rep.err(g, CONFIG_FILE, p)
    for k in sorted(set(read) - set(write)):
        rep.err(g, where(CONFIG_FILE, read[k]), "key `%s` is read by from_json but is not a field of the serialised struct" % k)
    for k in sorted(set(write) - set(read)):
        rep.err(g, CONFIG_FILE, "struct field gives JSON key `%s` but from_json never reads it" % k)
    table: Dict[str, int] = {}
    for r in m.configs:
        if r.name in table:
            rep.err(g, where(API_MAP, r.line), "config key `%s` is documented twice" % r.name)
        table.setdefault(r.name, r.line)
    keys = set(read) | set(write)
    for k in sorted(keys - set(table)):
        rep.err(g, where(CONFIG_FILE, read.get(k, 1)), "config key `%s` is missing from the `| Key | Type | Default |` table of API_MAP.md" % k)
    for k in sorted(set(table) - keys, key=lambda x: table[x]):
        rep.err(g, where(API_MAP, table[k]), "config key `%s` is documented but config.rs has no such key" % k)
    return read


def check_walkthroughs(m: Model, rep: Report) -> None:
    g = "8 walkthroughs"
    seen: Set[str] = set()
    for w in m.walks:
        at = where(CODE_MAP, w.line)
        if w.title in seen:
            rep.err(g, at, "walkthrough title `%s` is used twice" % w.title)
        seen.add(w.title)
        if not 2 <= len(w.steps) <= 14:
            rep.err(g, at, "walkthrough `%s` has %d numbered step(s); it needs 2 to 14" % (w.title, len(w.steps)))
        for ln, text in w.steps:
            if not refs_in_text(text):
                rep.err(g, where(CODE_MAP, ln), "walkthrough `%s`: this step has no `path:line` reference" % w.title)


# ----------------------------------------------------------------------------- docs/catalog.js
CATALOG_JS = "docs/catalog.js"
CATALOG_HEAD = "// generated by docs/sync_docs.py \u2014 do not edit"
CATALOG_VAR = "window.CATALOG = "
SKIP_READ = {INDEX_HTML, CATALOG_JS}      # never read as project text (index.html is not ours; catalog.js is our output)
KIND_GROUPS = {"fn": ("fn", "method", "test"),
               "type": ("struct", "enum", "trait", "type", "variant", "mod", "impl", "reexport"),
               "const": ("const", "static")}
LANGS = {".rs": "rust", ".sh": "shell", ".py": "python", ".toml": "toml", ".manifest": "manifest"}
ABBREVIATIONS = ("e.g.", "i.e.", "etc.", "vs.", "approx.")


def json_for_script(obj: Any) -> str:
    """Single-line JSON for a .js file: `</` is written `<\\/` and U+2028/U+2029 are escaped."""
    s = json.dumps(obj, ensure_ascii=False, separators=(",", ":"), sort_keys=False)
    return s.replace("</", "<\\/").replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")


def catalog_text(catalog: Dict[str, Any]) -> str:
    return "%s\n%s%s;\n" % (CATALOG_HEAD, CATALOG_VAR, json_for_script(catalog))


def parse_catalog_text(text: str) -> Optional[Dict[str, Any]]:
    """The object of an existing catalog.js, or None when the file is not in the generated shape."""
    lines = text.split("\n")
    if len(lines) < 2 or lines[0] != CATALOG_HEAD or not lines[1].startswith(CATALOG_VAR) or not lines[1].endswith(";"):
        return None
    try:
        obj = json.loads(lines[1][len(CATALOG_VAR):-1])
    except ValueError:
        return None
    return obj if isinstance(obj, dict) else None


def first_sentence(text: str, limit: int = 200) -> str:
    """The first sentence of a Markdown text as plain text, at most `limit` characters."""
    ref = r"`[A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:%s):\d+(?:-\d+)?`" % REF_EXTS
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)             # [text](url) -> text
    text = re.sub(r"\s*\([^()]*?\b(?:at|in)\s+%s\s*\)" % ref, "", text)    # "(`start` at `x.rs:5`)"
    text = re.sub(r"\s*\(\s*%s\s*\)|\s*%s" % (ref, ref), "", text)         # drop `path:line` references
    t = re.sub(r"\s+([,.;:])", r"\1", plain(text))
    cut = len(t)
    for mm in re.finditer(r"[.!?](?=\s+[A-Z0-9(\"'])", t):
        if not t[:mm.end()].lower().endswith(ABBREVIATIONS) and not re.search(r"(?<![A-Za-z0-9])[A-Za-z]\.$", t[:mm.end()]):
            cut = mm.end()
            break
    s = t[:cut]
    return s if len(s) <= limit else s[:limit - 3].rstrip() + "..."


def crate_and_module(path: str) -> Tuple[str, Tuple[str, ...]]:
    """crates/wslauncher-core/src/mirror/http.rs -> ('wslauncher_core', ('mirror', 'http')); lib.rs/mod.rs/main.rs collapse."""
    parts = path.split("/")
    if parts[0] == "crates" and len(parts) > 2:
        crate, rest = parts[1].replace("-", "_"), parts[2:]
    else:
        crate, rest = "root", parts
    if len(rest) > 1 and rest[0] == "src":
        rest = rest[1:]
    rest = rest[:-1] + [re.sub(r"\.[^.]*$", "", rest[-1])]
    if len(rest) >= 1 and rest[-1] in ("mod", "lib", "main") and path.endswith(".rs"):
        rest = rest[:-1]
    return crate, tuple(re.sub(r"[^A-Za-z0-9_]", "_", c) for c in rest)


class CatalogBuilder:
    """Builds the docs/catalog.js object from the validated model."""

    def __init__(self, proj: Project, m: Model, scan: Dict[str, ApiItem], flag_locs: Dict[str, Tuple[str, int]],
                 env_locs: Dict[str, Tuple[str, int]], cfg_lines: Dict[str, int]) -> None:
        self.proj, self.m, self.scan = proj, m, scan
        self.flag_locs, self.env_locs, self.cfg_lines = flag_locs, env_locs, cfg_lines
        self.files: List[Dict[str, Any]] = []
        self.file_set: Set[str] = set()
        self.items: List[Dict[str, Any]] = []
        self.ids: Dict[str, int] = {}
        self.by_id: Dict[str, Dict[str, Any]] = {}
        self.problems: List[str] = []

    # -- helpers
    def uid(self, raw: str) -> str:
        base = re.sub(r"[^A-Za-z0-9_.:#/~=+@,-]", "_", raw)
        n = self.ids.get(base, 0) + 1
        self.ids[base] = n
        return base if n == 1 else "%s-%d" % (base, n)

    @staticmethod
    def refs_with_ident(text: str) -> List[Tuple[str, Tuple[str, int, int]]]:
        out, ident = [], ""
        for mm in SPAN_RE.finditer(text):
            ref = parse_span_ref(mm.group(1))
            if ref is None:
                need = ident_needle(mm.group(1))
                ident = need if IDENT_LIKE_RE.fullmatch(need) else shorten(plain(mm.group(1)), 40)
            else:
                out.append((ident, ref))
        return out

    def extras(self, text: str) -> List[Dict[str, Any]]:
        """Steps from the `path:line` references of a cell text (label = identifier before the reference)."""
        out = []
        for ident, ref in self.refs_with_ident(text):
            path, _err = self.proj.resolve(ref[0])
            if path is None or path not in self.file_set or not 1 <= ref[1] <= len(self.proj.lines(path)):
                continue
            out.append({"label": ident or "%s:%d" % (path.split("/")[-1], ref[1]), "file": path, "line": ref[1]})
        return out

    def route(self, file: str, line: int, name: str, extra: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
        crate, mods = crate_and_module(file)
        steps: List[Dict[str, Any]] = []
        parts = file.split("/")
        if parts[0] == "crates" and len(parts) > 2:
            for entry in ("lib.rs", "main.rs"):
                if "crates/%s/src/%s" % (parts[1], entry) in self.proj.file_set:
                    steps.append({"label": "Crate " + parts[1], "file": "crates/%s/src/%s" % (parts[1], entry), "line": 1})
                    break
        steps.append({"label": "Module " + ("::".join(mods) if mods else parts[-1]), "file": file, "line": 1})
        steps.append({"label": name, "file": file, "line": line})
        out: List[Dict[str, Any]] = []
        for s in steps:                       # same place twice: the item replaces a module step; a module step after a crate step is dropped
            if out and (out[-1]["file"], out[-1]["line"]) == (s["file"], s["line"]):
                if str(out[-1]["label"]).startswith("Module "):
                    out[-1] = s
                elif not str(s["label"]).startswith("Module "):
                    out.append(s)
            else:
                out.append(s)
        seen = {(s["file"], s["line"]) for s in out}
        for s in extra:
            if len(out) >= len(steps) + 5:
                break
            if (s["file"], s["line"]) not in seen:
                seen.add((s["file"], s["line"]))
                out.append(s)
        return out

    def add(self, kind: str, raw_id: str, name: str, sig: str, summary: str, file: str, line: int,
            extra: List[Dict[str, Any]], merge: bool = False, source: str = "") -> None:
        if file not in self.file_set:
            self.problems.append("%s: `%s:%s` is not in the catalog file set (item `%s` dropped; files = .rs, build.sh, Cargo.toml, setup.manifest)" % (source or "catalog", file, line, raw_id))
            return
        base = re.sub(r"[^A-Za-z0-9_.:#/~=+@,-]", "_", raw_id)
        if merge and base in self.by_id:
            have = self.by_id[base]["route"]
            seen = {(s["file"], s["line"]) for s in have}
            for s in extra:
                if len(have) < 3 + 5 and (s["file"], s["line"]) not in seen:
                    seen.add((s["file"], s["line"]))
                    have.append(s)
            return
        item = {"id": self.uid(raw_id), "kind": kind, "name": name, "sig": sig, "summary": summary,
                "file": file, "line": line, "route": self.route(file, line, name, extra)}
        self.items.append(item)
        self.by_id[item["id"]] = item

    @staticmethod
    def group_of(kind: str) -> str:
        for g, ks in KIND_GROUPS.items():
            if kind in ks:
                return g
        return ""

    @staticmethod
    def pick(header: List[str], cells: List[str], names: Sequence[str]) -> str:
        for n in names:
            for k, h in enumerate(header):
                if h.strip() == n and k < len(cells):
                    return cells[k]
        return ""

    # -- the item sources
    def collect_files(self) -> None:
        for r in self.m.layout:
            lang = LANGS.get(Path(r.path).suffix) if not r.folder else None
            if r.path.endswith("Cargo.toml") or r.path == "build.sh":
                lang = LANGS[Path(r.path).suffix]
            if not lang or r.path not in self.proj.file_set or r.path in SKIP_READ:
                continue
            if r.path.startswith(("docs/", "notes/", "assets/", "dist/")):
                continue
            text = self.proj.text(r.path)
            if text is None:
                continue
            self.files.append({"path": r.path, "lines": len(self.proj.lines(r.path)), "lang": lang,
                               "role": first_sentence(r.role), "code": text})
            self.file_set.add(r.path)
        for f in self.files:
            p = str(f["path"])
            self.add("file", "file:" + p, p, "%d lines" % f["lines"], str(f["role"]), p, 1, [])

    def core_api(self) -> None:
        for r in self.m.api_rows:
            it = self.scan.get(r.item)
            g = self.group_of(it.kind) if it else ""
            if it is None or not g:
                continue
            crate = it.file.split("/")[1].replace("-", "_")
            spans = SPAN_RE.findall(r.sig)
            self.add(g, "%s:%s::%s" % (g, crate, it.key), it.key, plain(spans[0]) if spans else plain(r.sig),
                     first_sentence(r.contract), it.file, it.line, self.extras(r.contract), source="%s:%d" % (API_MAP, r.line))

    def symbols(self) -> None:
        for r in self.m.symbols:
            g = self.group_of(r.kind)
            if not g:
                continue
            crate, mods = crate_and_module(r.file)
            lines = self.proj.lines(r.file)
            sig = shorten(lines[r.src_line - 1].strip(), 200) if 1 <= r.src_line <= len(lines) else ""
            self.add(g, "%s:%s" % (g, "::".join((crate,) + mods + (r.symbol,))), r.symbol, sig, first_sentence(r.role), r.file,
                     r.src_line, self.extras(r.role), merge=True, source="%s:%d" % (CODE_MAP, r.line))

    def flags(self) -> None:
        seen: Set[str] = set()
        for r in self.m.flags:
            if r.name in seen or r.name not in self.flag_locs:
                continue
            seen.add(r.name)
            file, line = self.flag_locs[r.name]
            args = plain(self.pick(r.header, r.cells, ("Arguments", "Argument")))
            args = "" if re.match(r"none\b", args, re.I) else args
            self.add("cli", "cli:" + r.name, r.name, shorten(("%s %s" % (r.name, args)).strip(), 160),
                     first_sentence(self.pick(r.header, r.cells, ("What it does", "Meaning", "Effect"))), file, line,
                     self.extras(" ".join(r.cells)), source="%s:%d" % (API_MAP, r.line))

    def envs(self) -> None:
        seen: Set[str] = set()
        for r in self.m.envs:
            if not r.name.startswith("WSLAUNCHER_") or r.name in seen or r.name not in self.env_locs:
                continue
            seen.add(r.name)
            file, line = self.env_locs[r.name]
            self.add("env", "env:" + r.name, r.name, r.name, first_sentence(self.pick(r.header, r.cells, ("Effect",))), file, line,
                     self.extras(" ".join(r.cells)), source="%s:%d" % (API_MAP, r.line))

    def configs(self) -> None:
        for r in self.m.configs:
            if r.name not in self.cfg_lines:
                continue
            sig = plain("%s, default %s" % (self.pick(r.header, r.cells, ("Type",)), self.pick(r.header, r.cells, ("Default",))))
            self.add("config", "config:" + r.name, r.name, sig, first_sentence(self.pick(r.header, r.cells, ("Meaning and rules", "Meaning"))),
                     CONFIG_FILE, self.cfg_lines[r.name], self.extras(" ".join(r.cells)), source="%s:%d" % (API_MAP, r.line))

    def formats(self) -> None:
        """One item per `###` heading inside the `## 8. ... On-Disk Formats` section of API_MAP.md."""
        doc = self.m.api
        heads = doc.headings
        start = next((i for i, h in enumerate(heads) if h[1] == 2 and re.match(r"^8\.", h[2]) and "on-disk formats" in h[2].lower()), -1)
        if start < 0:
            self.problems.append("%s: no `## 8. On-Disk Formats` section: no format items were made" % API_MAP)
            return
        for i in range(start + 1, len(heads)):
            no, lvl, title = heads[i]
            if lvl <= 2:
                break
            if lvl != 3:
                continue
            stop = next((h[0] for h in heads[i + 1:] if h[1] <= 3), len(doc.lines) + 1)
            body = [doc.lines[n - 1] for n in range(no + 1, stop) if n not in doc.fenced]
            text = "\n".join(body)
            para = next((ln for ln in body if ln.strip() and not ln.lstrip().startswith(("|", "#"))), "")
            refs = [x for x in self.refs_with_ident(text) if self.proj.resolve(x[1][0])[0] in self.file_set
                    and 1 <= x[1][1] <= len(self.proj.lines(self.proj.resolve(x[1][0])[0] or ""))]
            if not refs:
                self.problems.append("%s:%d: format `%s` has no valid `path:line` reference to a catalog file" % (API_MAP, no, plain(title)))
                continue
            path = self.proj.resolve(refs[0][1][0])[0] or ""
            slug = re.sub(r"[^a-z0-9]+", "-", plain(title).lower()).strip("-")
            self.add("format", "format:" + slug, plain(title), plain(title), first_sentence(para), path, refs[0][1][1],
                     self.extras(text), source="%s:%d" % (API_MAP, no))

    def walkthroughs(self) -> List[Dict[str, Any]]:
        out = []
        for w in self.m.walks:
            steps = []
            for ln, text in w.steps:
                for ident, ref in self.refs_with_ident(text):
                    path, _err = self.proj.resolve(ref[0])
                    if path is None or not 1 <= ref[1] <= len(self.proj.lines(path)):
                        continue
                    if path not in self.file_set:
                        self.problems.append("%s:%d: walkthrough `%s`: step reference `%s:%d` is not a catalog file (step dropped)" % (CODE_MAP, ln, w.title, path, ref[1]))
                    else:
                        steps.append({"label": plain(text), "file": path, "line": ref[1]})  # full text: the page links every (path:line) in it
                    break
            slug = re.sub(r"[^a-z0-9]+", "-", w.title.lower()).strip("-")
            out.append({"id": "walk:" + slug, "title": w.title, "summary": first_sentence(w.intro), "steps": steps})
        return out

    def build(self) -> Dict[str, Any]:
        self.collect_files()
        self.core_api()
        self.symbols()
        self.flags()
        self.envs()
        self.configs()
        self.formats()
        walks = self.walkthroughs()
        return {"generated": "", "counts": {"files": len(self.files), "items": len(self.items)},
                "files": self.files, "items": self.items, "walkthroughs": walks}


# ----------------------------------------------------------------------------- driver
def run(root: Path, check: bool, report_only: bool) -> int:
    if check and report_only:
        # --report never compares docs/catalog.js, so with --check it would exit 0 on a stale or missing catalog
        print("--check and --report cannot be combined: --check already validates everything --report does and "
              "also compares docs/catalog.js", file=sys.stderr)
        return 2
    proj = Project(root)
    rep = Report()
    m = parse_model(proj, rep)
    if m is None:
        rep.print(sys.stderr)
        return 1
    scan, _rust = scan_core_api(proj, rep)
    check_layout(proj, m, rep)
    check_symbols(proj, m, rep)
    nrefs = check_refs(proj, m, rep)
    check_api(proj, m, rep, scan)
    flag_locs = check_flags(proj, m, rep)
    env_locs = check_env(proj, m, rep)
    cfg_lines = check_config(proj, m, rep)
    check_walkthroughs(m, rep)
    check_bare_lines(m, rep)
    for f in proj.files:
        if f not in SKIP_READ and proj.is_text(f) and proj.text(f) is None:
            rep.err("encoding", f, "text file is not valid UTF-8")
    if rep.count():
        print("DOCS DRIFT DETECTED: %d error(s)" % rep.count(), file=sys.stderr)
        rep.print(sys.stderr)
        return 1
    builder = CatalogBuilder(proj, m, scan, flag_locs, env_locs, cfg_lines)
    catalog = builder.build()
    c = catalog["counts"]
    kinds: Dict[str, int] = {}
    for it in catalog["items"]:
        kinds[it["kind"]] = kinds.get(it["kind"], 0) + 1
    summary = ("%d catalog files, %d items (%s), %d walkthroughs; %d references checked"
               % (c["files"], c["items"], ", ".join("%d %s" % (n, k) for k, n in sorted(kinds.items())),
                  len(catalog["walkthroughs"]), nrefs))
    if rep.warnings:
        rep.print(sys.stderr)
    if builder.problems:
        print("[catalog] %d item(s) dropped or missing:" % len(builder.problems), file=sys.stderr)
        for p in builder.problems:
            print("  - " + p, file=sys.stderr)
    if report_only:
        print("counts: " + json.dumps(c))
        print("OK (validated): " + summary)
        return 0
    target = root / CATALOG_JS
    try:
        # CRLF is normalised before comparing: git autocrlf on Windows turns the LF file into CRLF, which is not drift
        old_text: Optional[str] = target.read_bytes().decode("utf-8").replace("\r\n", "\n")
    except (OSError, UnicodeDecodeError):
        old_text = None
    old = parse_catalog_text(old_text) if old_text is not None else None
    if old is not None and {k: v for k, v in old.items() if k != "generated"} == {k: v for k, v in catalog.items() if k != "generated"}:
        catalog["generated"] = old.get("generated", "")          # nothing changed: keep the old date
    else:
        catalog["generated"] = datetime.date.today().isoformat()
    new_text = catalog_text(catalog)
    if check:
        if builder.problems:
            print("DOCS DRIFT DETECTED: the catalog cannot include every item (see [catalog] above).", file=sys.stderr)
            return 1
        if old_text is None:
            print("DOCS DRIFT DETECTED: %s is missing. Run `python3 docs/sync_docs.py`." % CATALOG_JS, file=sys.stderr)
            return 1
        if new_text != old_text:
            print("DOCS DRIFT DETECTED: %s is out of date. Run `python3 docs/sync_docs.py`." % CATALOG_JS, file=sys.stderr)
            return 1
        print("OK (0 drift): " + summary)
        return 0
    if new_text != old_text:
        tmp = target.with_name(target.name + ".tmp")
        tmp.write_bytes(new_text.encode("utf-8"))
        os.replace(str(tmp), str(target))
        print("Updated docs/catalog.js (%d bytes): %s" % (len(new_text.encode("utf-8")), summary))
    else:
        print("docs/catalog.js already up to date: " + summary)
    return 0


# ----------------------------------------------------------------------------- self test
SAMPLE_RS = '''
//! crate doc with pub fn fake()
pub mod alpha;
mod hidden;
pub(crate) mod internal;
pub use alpha::{One, two::Three, Four as Five};
/// doc "quote
pub const LIMIT: [u8; 3] = [1, 2, 3];
pub static NAME: &str = "a;b";
pub type Cb<'a> = &'a (dyn Fn(u8) -> u8 + Sync);
#[derive(Debug)]
pub struct Point<T: Clone> where T: Copy { pub x: HashMap<String, T>, pub(crate) y: u8, z: u8,
    #[allow(dead_code)] pub w: Option<(u8, u8)> }
pub struct Tuple(pub u8, u8);
pub enum Shape { Dot, Line(u8, u8), Box { w: u8 }, Big = 1 << 2, }
pub trait Draw: Sync { fn draw(&self); fn skip(&self) {} }
pub(crate) fn not_public() {}
pub fn free(a: u8,
    b: &str,
) -> Result<(), ()> { let s = r#"pub fn inside_string() {}"#; let c = '}'; let l: &'static str = "x"; Ok(()) }
pub const fn konst() -> u8 { 1 }
impl Point<u8> {
    pub const ORIGIN: u8 = 0;
    pub fn new() -> Self { todo!() }
    fn private(&self) {}
    pub(super) fn sup(&self) {}
}
impl Draw for Point<u8> { fn draw(&self) {} }
struct Hidden;
impl Hidden { pub fn nope(&self) {} }
pub mod nested {
    pub fn inner() {}
    pub mod deep { pub fn deeper() {} }
}
#[cfg(test)]
mod tests { pub fn t() {} }
#[cfg(any(test, feature = "testutil"))]
pub mod testutil { pub fn helper() {} }
#[cfg(test)]
pub fn only_in_tests() {}
#[cfg(not(test))]
pub fn real_only() {}
'''


def run_self_test() -> int:
    fails: List[str] = []

    def eq(name: str, got: object, want: object) -> None:
        if got != want:
            fails.append("%s: got %r, wanted %r" % (name, got, want))

    eq("split plain", split_md_row("| a | b | c |"), ["a", "b", "c"])
    eq("split escaped pipe", split_md_row(r"| `x\|y` | z \| w | q |"), ["`x|y`", "z | w", "q"])
    eq("split pipe in code", split_md_row("| `a|b` | c |"), ["`a|b`", "c"])
    eq("separator", is_md_separator(["---", ":--:", "--"]), True)
    eq("not separator", is_md_separator(["a", "---"]), False)
    eq("ref", parse_span_ref("cli.rs:98"), ("cli.rs", 98, 98))
    eq("ref range", parse_span_ref("controller/mod.rs:10-20"), ("controller/mod.rs", 10, 20))
    eq("ref not", parse_span_ref("config.json"), None)
    eq("ref not path", parse_span_ref("x:12"), None)
    eq("needle", ident_needle("&mut Config::load(dir)"), "load")
    eq("needle generic", ident_needle("Vec<u8>"), "Vec")
    eq("word", word_on_line("load", "pub fn load(dir)"), True)
    eq("word partial", word_on_line("load", "pub fn reload(dir)"), False)
    eq("word flag", word_on_line("--yes", 'value("--yes")'), True)
    eq("lines", split_lines("a\r\nb\n"), ["a", "b"])
    eq("sig ws", sig_in_source("pub fn free(a: u8, b: &str) -> X", "pub fn free(\n   a: u8,\n   b: &str,\n) -> X "), True)
    eq("sig wildcard", sig_in_source("pub fn f(...) -> X", "pub fn f(a: u8, b: u8) -> X"), True)
    eq("sig mismatch", sig_in_source("pub fn f(a: u8)", "pub fn f(a: u16)"), False)
    eq("json escape", json_for_script({"a": "</script> \u2028"}), '{"a":"<\\/script> \\u2028"}')
    eq("sentence", first_sentence("Reads `config.json`, e.g. the host. Then it saves."), "Reads config.json, e.g. the host.")
    eq("sentence cut", len(first_sentence("word " * 100)), 200)
    eq("bare line", bare_line_hits(["| a | line 12 |"], set()), [1])
    eq("bare lines range", bare_line_hits(["see Lines 3-9 here"], set()), [1])
    eq("bare ref ok", bare_line_hits(["| `path.rs:12` | x |"], set()), [])
    eq("bare in backticks ok", bare_line_hits(["the text `line 12` stays"], set()), [])
    eq("bare in fence ok", bare_line_hits(["line 12", "x"], {1}), [])
    eq("bare header ok", bare_line_hits(["### `a.rs` (12 lines)", "the first line of 12"], set()), [])
    eq("module path", crate_and_module("crates/wslauncher-core/src/mirror/http.rs"), ("wslauncher_core", ("mirror", "http")))
    eq("module collapse", crate_and_module("crates/wslauncher/src/ui/mod.rs"), ("wslauncher", ("ui",)))
    eq("module lib", crate_and_module("crates/wslauncher-core/src/lib.rs"), ("wslauncher_core", ()))
    eq("catalog text", parse_catalog_text(catalog_text({"generated": "x", "a": [1]})), {"generated": "x", "a": [1]})
    rf = RustFile("crates/wslauncher-core/src/sample.rs", SAMPLE_RS, ("sample",))
    rf.scan_items()
    got = {i.key: i.kind for i in rf.items}
    want = {
        "sample::alpha": "mod", "sample::One": "reexport", "sample::Three": "reexport", "sample::Five": "reexport",
        "sample::LIMIT": "const", "sample::NAME": "static", "sample::Cb": "type", "sample::Point": "struct",
        "sample::Tuple": "struct", "sample::Shape": "enum", "sample::Draw": "trait", "sample::free": "fn",
        "sample::konst": "fn", "sample::Point::ORIGIN": "const", "sample::Point::new": "method",
        "sample::Hidden::nope": "method", "sample::nested": "mod", "sample::nested::inner": "fn",
        "sample::nested::deep": "mod", "sample::nested::deep::deeper": "fn", "sample::real_only": "fn",
        "sample::testutil": "mod", "sample::testutil::helper": "fn",
    }
    eq("scan keys", sorted(got), sorted(want))
    eq("scan kinds", got, want)
    eq("optional testutil", sorted(i.key for i in rf.items if i.optional), ["sample::testutil", "sample::testutil::helper"])
    eq("private type", rf.types[(("sample",), "Hidden")], False)
    eq("private mod", rf.private_mods, [("sample", "hidden"), ("sample", "internal")])
    by = {i.key: i for i in rf.items}
    eq("pub fields", by["sample::Point"].fields, ["x", "w"])
    eq("variants", by["sample::Shape"].variants, ["Dot", "Line", "Box", "Big"])
    eq("fn line", by["sample::free"].line, 18)
    eq("test range", len(rf.test_ranges), 1)
    toks, _ = tokenize_rust('let a = \'\\\'\'; let b: &\'a u8; let c = b"x\\"y"; /* /* nested */ */ r##"a"#b"##')
    eq("tokenizer", [t.kind for t in toks], ["id", "id", "p", "chr", "p", "id", "id", "p", "p", "life", "id", "p", "id", "id", "p", "str", "p", "str"])
    eq("string value", string_value(toks[-1]), 'a"#b')
    self_test_line_refs(eq)
    self_test_signatures(eq)
    self_test_scanner_limits(eq)
    self_test_misc(eq)
    self_test_project(eq)
    if fails:
        print("SELF-TEST FAILED (%d):" % len(fails), file=sys.stderr)
        for f in fails:
            print("  - " + f, file=sys.stderr)
        return 1
    print("self-test OK")
    return 0


def self_test_line_refs(eq) -> None:
    """tools-7: line references in prose and in spans that used to escape both checks."""
    for text in ("line #12", "line: 12", "Line:12", "line 12", "lines 3–9", "see L120 here", "line  12", "LINE #7",
                 "at L 120", "ln 12", "Ln: 12", "line no. 12", "line No 12", "line number 12", "lines numbers 3-9",
                 "line \uff1a12", "line\u00a0#12", "L120-L130"):
        eq("bare form %r" % text, bare_line_hits([text], set()), [1])
    for text in ("online 3", "the line of text", "a Lx2 b", "L", "1 line", "a (12 lines)", "line number", "the line number is", "ln"):
        eq("not bare %r" % text, bare_line_hits([text], set()), [])
    for span in ("a.rs:10–20", "a.rs:10—20", "a.rs:L120", "a.rs#L120", "a.rs line 120", "a.rs L120", "a.rs: 12",
                 "a.rs:12:5", "a.rs:line 5", "controller/mod.rs:3..9", "a.rs:1 2", "a.rs :12", "a.rs\uff1a12"):
        eq("malformed %r" % span, [s for _n, s in malformed_ref_hits(["x `%s` y" % span], set())], [span])
    for span in ("a.rs:12", "a.rs:10-20", "config.json", "build.sh 2>&1", "Cargo.toml", "x:12", "fn foo(a: u8)", "a.rs"):
        eq("well formed %r" % span, malformed_ref_hits(["x `%s` y" % span], set()), [])
    eq("split ref", [s for _n, s in malformed_ref_hits(["x `a.rs`:12 y"], set())], ["a.rs`:12"])
    eq("split ref hash", len(malformed_ref_hits(["x `a.rs`#L12 y"], set())), 1)
    eq("split ref ok", malformed_ref_hits(["x `a.rs`: the file, `b.rs` 12 lines"], set()), [])
    eq("malformed in fence ok", malformed_ref_hits(["`a.rs:1–2`", "x"], {1}), [])
    eq("plain ref", [t for _n, t in plain_ref_hits(["see controller/mod.rs:120 and `a.rs:3`, also b.toml#L5"], set())],
       ["controller/mod.rs:1", "b.toml#L5"])
    eq("plain ref ok", plain_ref_hits(["only `a.rs:3` and the file a.rs. Then x.rs: none"], set()), [])
    eq("plain ref in fence ok", plain_ref_hits(["a.rs:3"], {1}), [])


def self_test_signatures(eq) -> None:
    """tools-8: struct, enum and trait signatures are compared with the source text, trait bodies included."""
    body = "pub struct P<T> where T: Copy {\n    #[allow(dead_code)]\n    pub x: T,\n    pub y: u8,\n}"
    eq("struct one line", sig_in_source("pub struct P<T> where T: Copy { pub x: T, pub y: u8 }", body), True)
    eq("struct field type", sig_in_source("pub struct P<T> where T: Copy { pub x: T, pub y: u16 }", body), False)
    eq("struct extra field", sig_in_source("pub struct P<T> where T: Copy { pub x: T, pub y: u8, pub z: u8 }", body), False)
    eq("struct hidden", sig_in_source("pub struct P<T> where T: Copy { /* private: x, y */ }", body), True)
    eq("struct wildcard", sig_in_source("pub struct P<T> where T: Copy { pub x: T, ... }", body), True)
    eq("tuple struct", sig_in_source("pub struct W(Arc<AtomicBool>);", "pub struct W(Arc<AtomicBool>);"), True)
    eq("tuple struct type", sig_in_source("pub struct W(Arc<AtomicU8>);", "pub struct W(Arc<AtomicBool>);"), False)
    eq("enum variants", sig_in_source("pub enum E { A, B(u8), C { w: u8 } }", "pub enum E {\n    A,\n    B(u8),\n    C { w: u8 },\n}"), True)
    eq("enum changed", sig_in_source("pub enum E { A, B(u8) }", "pub enum E { A, B(u16) }"), False)
    trait = "pub trait Draw: Sync {\n    fn draw(&self, n: u8) -> u8;\n    fn skip(&self) {}\n}"
    eq("trait body", sig_in_source("pub trait Draw: Sync { fn draw(&self, n: u8) -> u8; fn skip(&self) {} }", trait), True)
    eq("trait method changed", sig_in_source("pub trait Draw: Sync { fn draw(&self, n: u16) -> u8; ... }", trait), False)
    eq("trait header only matches the header", sig_in_source("pub trait Draw: Sync", trait), True)
    # tools-8 (repair): a header-only row hides a changed body, so a struct, enum or trait row must reach the end
    eq("trait header only is not whole", sig_in_source("pub trait Draw: Sync", trait, whole=True), False)
    eq("trait body whole", sig_in_source("pub trait Draw: Sync { fn draw(&self, n: u8) -> u8; fn skip(&self) {} }", trait, whole=True), True)
    eq("trait body whole, wildcard", sig_in_source("pub trait Draw: Sync { ... }", trait, whole=True), True)
    eq("trait trailing wildcard", sig_in_source("pub trait Draw: Sync { fn draw(&self, n: u8) -> u8; ...", trait, whole=True), True)
    eq("trait short body is not whole", sig_in_source("pub trait Draw: Sync { fn draw(&self, n: u8) -> u8; }", trait, whole=True), False)
    eq("struct header only is not whole", sig_in_source("pub struct P<T> where T: Copy", body, whole=True), False)
    eq("struct hidden whole", sig_in_source("pub struct P<T> where T: Copy { /* private: x, y */ }", body, whole=True), True)
    eq("unit struct whole", sig_in_source("pub struct U", "pub struct U;", whole=True), True)
    eq("tuple struct whole", sig_in_source("pub struct W(Arc<AtomicBool>)", "pub struct W(Arc<AtomicBool>);", whole=True), True)
    rf = RustFile("crates/wslauncher-core/src/sample.rs", SAMPLE_RS, ("sample",))
    rf.scan_items()
    by = {i.key: i for i in rf.items}
    eq("scanner struct sig has body", "pub w: Option<(u8, u8)>" in by["sample::Point"].sig, True)
    eq("scanner enum sig has body", normalise_sig(by["sample::Shape"].sig).startswith("pub enum Shape {Dot, Line(u8, u8), Box {w: u8}, Big"), True)
    eq("scanner trait sig has body", "fn skip(&self) {}" in by["sample::Draw"].sig, True)
    eq("scanner fn sig has no body", "let s" in by["sample::free"].sig, False)


def deadline_in_thread(seconds: int, fn):
    """with_deadline without signals (Windows has no SIGALRM): run fn in a daemon thread and stop waiting after the
    deadline.  The stuck thread cannot be killed, but it dies with the process, and the self-test fails instead of hanging."""
    box: Dict[str, Any] = {}

    def work() -> None:
        try:
            box["value"] = fn()
        except BaseException as e:                   # handed to the caller below
            box["error"] = e

    th = threading.Thread(target=work, daemon=True)
    th.start()
    th.join(seconds)
    if th.is_alive():
        raise TimeoutError("did not finish within %d s" % seconds)
    if "error" in box:
        raise box["error"]
    return box.get("value")


def with_deadline(seconds: int, fn):
    """Run fn(); a hang (a scanner loop that never ends) becomes a TimeoutError instead of blocking the self-test."""
    if not hasattr(signal, "SIGALRM"):
        return deadline_in_thread(seconds, fn)

    def on_alarm(_signum, _frame):
        raise TimeoutError("did not finish within %d s" % seconds)

    old = signal.signal(signal.SIGALRM, on_alarm)
    signal.alarm(seconds)
    try:
        return fn()
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, old)


def self_test_scanner_limits(eq) -> None:
    """tools-9: an unclosed body ends its range; the scan finishes and the file is reported as unbalanced."""
    # the thread fallback used where SIGALRM is missing (Windows): result, error and hang
    eq("thread deadline value", deadline_in_thread(2, lambda: 7), 7)
    try:
        deadline_in_thread(2, lambda: 1 // 0)
        eq("thread deadline error", "returned", "ZeroDivisionError")
    except ZeroDivisionError:
        eq("thread deadline error", "ZeroDivisionError", "ZeroDivisionError")
    stop = threading.Event()
    try:
        deadline_in_thread(1, lambda: stop.wait(30))
        eq("thread deadline hang", "returned", "TimeoutError")
    except TimeoutError:
        eq("thread deadline hang", "TimeoutError", "TimeoutError")
    finally:
        stop.set()
    cases = {
        "impl": "pub struct A;\nimpl A {\n    pub fn f() {}\n",
        "mod": "pub mod m {\n    pub fn f() {}\n",
        "struct": "pub struct S {\n    pub a: u8,\n",
        "enum": "pub enum E {\n    A,\n",
        "trait": "pub trait T {\n    fn f();\n",
        "attr": "#[derive(Debug\npub struct X;\n",
        "pub(": "pub(crate fn f() {}\npub fn g() {}\n",
        "use": "pub use a::{B, c::{D, E};\n",
        "tests mod": "#[cfg(test)]\nmod tests {\n    fn t() {}\n",
        "fn body": "pub fn f() {\n    let a = (1;\n",
        "stray closer": "pub fn f() {}\n}\npub fn g() {}\n",
    }
    for name, src in cases.items():
        rf = RustFile("crates/wslauncher-core/src/x.rs", src, ("x",))
        try:
            with_deadline(2, rf.scan_items)
        except TimeoutError as e:
            eq("scan ends: " + name, str(e), "")
            continue
        bad = rf.unbalanced()
        eq("unbalanced found: " + name, bad is not None, True)
        if bad is not None:
            eq("unbalanced message: " + name, "unbalanced brackets" in unbalanced_message(bad), True)
    ok = RustFile("crates/wslauncher-core/src/x.rs", "pub mod m { pub fn f() {} }\n", ("x",))
    ok.scan_items()
    eq("balanced file", (ok.unbalanced(), sorted(i.key for i in ok.items)), (None, ["x::m", "x::m::f"]))
    part = RustFile("crates/wslauncher-core/src/x.rs", "pub fn a() {}\npub struct A;\nimpl A {\n    pub fn f() {}\n", ("x",))
    part.scan_items()
    eq("items before the unclosed impl are kept", sorted(i.key for i in part.items), ["x::A", "x::A::f", "x::a"])


def self_test_misc(eq) -> None:
    """tools-13 (serde key spelling) and tools-14 (nested walkthrough items)."""
    eq("pascal", serde_pascal_case("game_directory"), "GameDirectory")
    eq("pascal digit", serde_pascal_case("scale_2x"), "Scale2x")
    eq("pascal digit mid", serde_pascal_case("a_1b_c"), "A1bC")
    eq("pascal single", serde_pascal_case("host"), "Host")
    eq("pascal keeps case", serde_pascal_case("my_URL_x"), "MyURLX")
    eq("pascal double underscore", serde_pascal_case("a__b"), "AB")

    def steps(md: str) -> List[Tuple[int, str]]:
        walks = parse_walkthroughs(MdDoc("T.md", md))
        return walks[0].steps if walks else []

    nested = "### Walkthrough: Demo\nIntro text.\n\n1. First `a.rs:1`\n   1. nested `a.rs:2`\n   2. nested two\n2. Second `a.rs:3`\n3. Third `a.rs:4`\n\n## Next\n"
    got = steps(nested)
    eq("nested items stay in their step", [ln for ln, _t in got], [4, 7, 8])
    eq("nested text joined", "nested `a.rs:2`" in got[0][1] and "nested two" in got[0][1], True)
    flat = "### Walkthrough: Demo\n1. one `a.rs:1`\n2. two `a.rs:2`\n3. three `a.rs:3`\n"
    eq("flat steps", len(steps(flat)), 3)
    indented = "### Walkthrough: Demo\n  1. one `a.rs:1`\n  2. two `a.rs:2`\n      1. deep\n  3. three `a.rs:3`\n"
    eq("indented steps", [ln for ln, _t in steps(indented)], [2, 3, 5])
    # a sibling step indented by 1 or 2 spaces is not a nested item (CommonMark); 3 or more is
    for pad, want in ((" ", [2, 3, 4]), ("  ", [2, 3, 4]), ("   ", [2, 4])):
        md = "### Walkthrough: D\n1. one `a.rs:1`\n%s2. two `a.rs:2`\n3. three `a.rs:3`\n" % pad
        eq("step indented by %d" % len(pad), [ln for ln, _t in steps(md)], want)


MINI_LIB = """pub struct Pt { pub x: u8, pub y: u8 }
pub trait Shape { fn area(&self) -> u32; }
pub enum Mode { A, B }
// the f helper below
pub fn f() -> u8 { 1 }
mod config;
"""
MINI_CONFIG = """use serde::Serialize;
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Cfg { pub host: Option<String>, pub scale_2x: bool }
impl Cfg { pub fn from_json(map: &Map) { let _ = map.get("Host"); let _ = map.get("Scale2x"); } }
"""
MINI_API = [
    "| `Pt` | struct | 1 | `pub struct Pt { pub x: u8, pub y: u8 }` | A point. `x`, `y`. |",
    "| `Shape` | trait | 2 | `pub trait Shape { fn area(&self) -> u32; }` | A shape. |",
    "| `Mode` | enum | 3 | `pub enum Mode { A, B }` | Mode `A` or `B`. |",
    "| `f` | fn | 5 | `pub fn f() -> u8` | Returns one. |",
]
MINI_SYMS = ["| f | fn | 5 | The helper. |"]


def write_mini_project(root: Path, lib: str = MINI_LIB, api: Sequence[str] = MINI_API, syms: Sequence[str] = MINI_SYMS,
                       code_extra: str = "", config: str = MINI_CONFIG) -> None:
    """A tiny synthetic project that passes every check (synthetic names only)."""
    src = {"crates/wslauncher-core/src/lib.rs": lib, "crates/wslauncher-core/src/config.rs": config,
           "crates/wslauncher/src/cli.rs": "", "crates/wslauncher/src/cli/install.rs": "",
           "crates/wslauncher/src/cmdline.rs": "", "crates/wslauncher-setup/src/plan.rs": ""}
    layout = ["| `API_MAP.md` | Docs | The API map. |", "| `CODE_MAP.md` | Docs | The code map. |",
              "| `docs/catalog.js` | Docs | Generated. |"]
    sections = []
    for rel, text in sorted(src.items()):
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(text.encode("utf-8"))
        layout.append("| `%s` | Rust | A source file. |" % rel)
        sec = "### `%s` (%d lines)\n" % (rel, len(split_lines(text)))
        if rel.endswith("core/src/lib.rs") and syms:
            sec += "\n| Symbol | Kind | Line | Role |\n|---|---|---|---|\n" + "\n".join(syms) + "\n"
        sections.append(sec)
    code = "# Code map\n\n## 1. Layout\n\n| Path | Layer | Role |\n|---|---|---|\n" + "\n".join(sorted(layout)) + \
           "\n\n## 2. Files\n\n" + "\n".join(sections) + code_extra
    cfg = "| `Host` | string | none |\n| `Scale2x` | bool | false |"
    apimap = "# API map\n\n## 1. Items\n\n| Item | Kind | Line | Signature | Contract |\n|---|---|---|---|---|\n" + "\n".join(api) + \
             "\n\n## 2. Config\n\n| Key | Type | Default |\n|---|---|---|\n" + cfg + \
             "\n\n## 8. On-Disk Formats\n\n### Demo format\n\nA demo format, written by `Pt` at `lib.rs:1`.\n"
    (root / "docs").mkdir(exist_ok=True)
    (root / "CODE_MAP.md").write_bytes(code.encode("utf-8"))
    (root / "API_MAP.md").write_bytes(apimap.encode("utf-8"))


def mini_run(root: Path, check: bool, report: bool = False) -> Tuple[int, str]:
    """(exit code, stderr text) of `run` on a synthetic project; both streams are captured."""
    err = io.StringIO()
    with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
        try:
            rc = with_deadline(10, lambda: run(root, check, report))
        except TimeoutError as e:
            rc = -1
            err.write("TIMEOUT " + str(e))
    return rc, err.getvalue()


def self_test_project(eq) -> None:
    """End-to-end runs of `run` on synthetic projects: tools-8 (signatures), 9 (unclosed body), 10 (comment-only symbol
    line), 11 (--check with --report), 12 (CRLF catalog), 13 (a key with a digit), and the line-reference forms of tools-7."""
    with tempfile.TemporaryDirectory(prefix="sync_docs_selftest_") as td:
        base = Path(td) / "base"
        write_mini_project(base)
        rc, err = mini_run(base, False)
        eq("mini: write", (rc, err), (0, ""))
        if rc != 0:
            return                                    # the rest builds on a good catalog
        rc, err = mini_run(base, True)
        eq("mini: check clean", (rc, err), (0, ""))
        eq("mini: report clean", mini_run(base, False, True)[0], 0)
        cat = base / CATALOG_JS
        good = cat.read_bytes()
        # tools-12: git autocrlf on Windows turns the LF catalog into CRLF; that is not drift
        cat.write_bytes(good.replace(b"\n", b"\r\n"))
        eq("catalog CRLF is not drift", mini_run(base, True), (0, ""))
        # tools-11: --check with --report is refused, and a stale or missing catalog fails --check
        eq("check+report refused", mini_run(base, True, True)[0], 2)
        cat.write_bytes(good.replace(b"Pt", b"Qt", 1))
        rc, err = mini_run(base, True)
        eq("stale catalog fails --check", (rc, "out of date" in err), (1, True))
        cat.unlink()
        rc, err = mini_run(base, True)
        eq("missing catalog fails --check", (rc, "is missing" in err), (1, True))
        # the argparse level: --check and --report are exclusive (exit 2 from argparse)
        with contextlib.redirect_stderr(io.StringIO()):
            try:
                main(["--check", "--report"])
                eq("argparse exclusive", "returned", "SystemExit")
            except SystemExit as e:
                eq("argparse exclusive", e.code, 2)

        def broken(name: str, expect: str, **kw: Any) -> None:
            root = Path(td) / name
            write_mini_project(root, **kw)
            rc, err = mini_run(root, True)
            eq("%s: exit code" % name, rc, 1)
            eq("%s: reports %r" % (name, expect), expect in err, True)

        api = list(MINI_API)
        # tools-8: a changed public field, trait method or enum variant is drift now
        broken("struct field", "does not occur in the source", api=[api[0].replace("y: u8", "y: u16")] + api[1:])
        broken("trait method", "does not occur in the source", api=api[:1] + [api[1].replace("-> u32", "-> u64")] + api[2:])
        broken("enum variant", "does not occur in the source", api=api[:2] + [api[2].replace("A, B", "A, C")] + api[3:])
        # tools-8 (repair): a row that shows only the header of a struct, enum or trait hides a changed body
        broken("trait header only", "shows only the header", api=api[:1] + [api[1].replace("pub trait Shape { fn area(&self) -> u32; }", "pub trait Shape")] + api[2:])
        broken("struct header only", "shows only the header", api=[api[0].replace("{ pub x: u8, pub y: u8 }", "")] + api[1:])
        # tools-9: an unclosed body ends the scan with a report, never a hang
        broken("unclosed impl", "unbalanced brackets", lib=MINI_LIB + "impl Pt {\n    pub fn new() {}\n")
        broken("unclosed mod", "unbalanced brackets", lib=MINI_LIB + "pub mod m {\n    pub fn g() {}\n")
        broken("unclosed config", "unbalanced brackets", config=MINI_CONFIG + "impl Cfg {\n")
        # tools-10: the Line of a symbol row must show the name in code, not in a comment
        broken("symbol in comment", "only in a comment", syms=["| f | fn | 4 | The helper. |"])
        # tools-7: stale line numbers written in forms that used to escape both checks
        for name, extra, expect in (
                ("en-dash range", "\nSee `lib.rs:1\u20133` for it.\n", "malformed line reference"),
                ("L form", "\nSee `lib.rs:L3` for it.\n", "malformed line reference"),
                ("hash form", "\nSee `lib.rs#L3`.\n", "malformed line reference"),
                ("plain path", "\nSee crates/wslauncher-core/src/lib.rs:3 for it.\n", "not in backticks"),
                ("line hash", "\nIt is on line #3.\n", "bare line number"),
                ("line colon", "\nIt is on line: 3.\n", "bare line number"),
                ("nbsp", "\nIt is on line\u00a03.\n", "bare line number"),
                ("L120", "\nIt is at L120.\n", "bare line number"),
                ("ln", "\nIt is on ln 3.\n", "bare line number"),
                ("line no", "\nIt is on line no. 3.\n", "bare line number"),
                ("at L 3", "\nIt is at L 3.\n", "bare line number"),
                ("full-width colon", "\nIt is on line \uff1a3.\n", "bare line number"),
                ("split ref", "\nSee `lib.rs`:3 for it.\n", "malformed line reference")):
            broken("ref " + name, expect, code_extra=extra)
        ok = Path(td) / "ref ok"
        write_mini_project(ok, code_extra="\nSee `Pt` at `lib.rs:1` and `lib.rs:1-3`.\n")
        eq("well formed references pass", mini_run(ok, False)[0], 0)
        # tools-13: a field with a digit gives the serde key `Scale2x`; the table says `Scale2X`, so that is drift
        wrong = Path(td) / "digit"
        write_mini_project(wrong)
        api_map = (wrong / "API_MAP.md")
        api_map.write_bytes(api_map.read_bytes().replace(b"`Scale2x`", b"`Scale2X`"))
        rc, err = mini_run(wrong, True)
        eq("digit key spelled like serde", (rc, "Scale2x" in err), (1, True))


def main(argv: Optional[Sequence[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Validate CODE_MAP.md / API_MAP.md against the source and write docs/catalog.js (the Code guide data).")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="validate and compare; never write; exit 1 on any drift")
    mode.add_argument("--report", action="store_true", help="validate and print the counts; never write (not combinable with --check)")
    ap.add_argument("--self-test", action="store_true", help="run the built-in unit checks of the parsers")
    ap.add_argument("--root", help=argparse.SUPPRESS)
    args = ap.parse_args(argv)
    if args.self_test:
        return run_self_test()
    root = Path(args.root).resolve() if args.root else DEFAULT_ROOT
    if not root.is_dir():
        print("root folder not found: %s" % root, file=sys.stderr)
        return 2
    return run(root, args.check, args.report)


if __name__ == "__main__":
    raise SystemExit(main())
