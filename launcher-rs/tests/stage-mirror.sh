#!/usr/bin/env bash
# Stages a scratch copy of the local mirror that yields all 103 fingerprint files (the frozen mirror lacks the
# German/French layouts and Wildstar.exe, so a plain install from it gives 100 files; see SPEC-A section 11 F1).
# Big files are symlinked (never copied), nothing is written into the source mirror.
#   usage: tests/stage-mirror.sh <mirror folder> <folder holding Wildstar.exe> <folder holding the DE/FR .layout files> <out folder>
set -euo pipefail
MIRROR=$(readlink -f "$1"); EXE_DIR=$(readlink -f "$2"); DEFR=$(readlink -f "$3"); OUT=$4
mkdir -p "$OUT/layouts"
ln -sfn "$MIRROR/blocks.pack" "$OUT/blocks.pack"
ln -sfn "$MIRROR/16042" "$OUT/16042"
cp "$MIRROR/blocks.idx" "$MIRROR/version.txt" "$OUT/"
cp "$MIRROR"/layouts/*.layout "$OUT/layouts/"
cp "$DEFR/ClientDataDE.layout" "$DEFR/ClientDataFR.layout" "$OUT/layouts/"
cp "$EXE_DIR/Wildstar.exe" "$OUT/"
echo "staged: $OUT"
