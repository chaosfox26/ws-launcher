# Publishing the WS Launcher website

The website is `docs/index.html` with `docs/assets/` (images and fonts). It is one static page: no build step, no script
from elsewhere and no external request, so it also works when opened from disk.

## How it is published

On GitHub the site sits at `launcher-rs/docs/`, which GitHub Pages cannot serve from a branch folder (it only accepts a
root-level `/docs`). The workflow `.github/workflows/pages.yml` at the top of the repository therefore copies
`index.html` and `assets/` into a clean folder and deploys that. It runs on every push to `main` that changes either.
In the repository, **Settings -> Pages -> Source** must be **GitHub Actions**.

`docs/catalog.js` and `docs/sync_docs.py` are tooling for the code maps (below). They are not part of the website.

## Refresh the generated data after a code change

`docs/catalog.js` is generated from `CODE_MAP.md`, `API_MAP.md` and the real source by `docs/sync_docs.py`
(Python 3, standard library only, works from any folder).

```
python3 docs/sync_docs.py            # check the maps against the source, then rewrite docs/catalog.js
python3 docs/sync_docs.py --check    # same checks, writes nothing, exits non-zero on any drift
python3 docs/sync_docs.py --self-test
```

What the check verifies: every line number in the maps, every `path:line` reference, that every public item of
`wslauncher-core`, every command-line flag, every `WSLAUNCHER_*` environment variable and every `config.json` key is
documented exactly once (nothing missing, nothing stale), and that `docs/catalog.js` is up to date.

Details of the checks: `--check` and `--report` cannot be combined (exit 2). A `catalog.js` with Windows line endings is not drift (the `.gitattributes` rule keeps `catalog.js`, the two maps and `sync_docs.py` on LF). Comments in `.rs` files are blanked before a symbol is looked for, so a row that points at a comment line is reported. Struct, enum and trait rows are compared with the source including their bodies (`/* ... */` or `...` in a Signature cell is a wildcard). Malformed line references (an en-dash range, `L120`, `path#L120`, `path: 12`) and `path:line` written without backticks are reported. A Rust file with unclosed brackets is reported as "unbalanced brackets" instead of hanging the scan, and nested numbered items in a walkthrough belong to the step above.

When you edit a Rust file, line numbers move. Run the script, fix the numbers it names in `CODE_MAP.md` / `API_MAP.md`,
run it again until it prints OK, and commit `docs/catalog.js` together with the maps.

## Before you publish

Run the project's privacy gate on `docs/` and on the two maps (no personal data, no machine paths), and open the page once
locally to look at it.
