#!/usr/bin/env bash
# Reads changed paths, one per line, and succeeds when any of them can change what the Rust
# gates (fmt, clippy, tests, docs, cross builds) see. Only paths known to be outside every crate's
# inputs are skipped: shell and Python under `scripts/` (crates embed fixtures from
# `scripts/testing/` subdirectories, so those count), workflows other than CI's own, Markdown,
# docs, and the IPNS names file. An unknown path counts as affecting Rust.
#
#   git diff --name-only <base> <head> | scripts/ci-affects-rust.sh
set -euo pipefail

while IFS= read -r path; do
  [ -n "$path" ] || continue
  case "$path" in
    .github/workflows/ci.yml) exit 0 ;;
    scripts/*/*/*) exit 0 ;;
    scripts/*.sh | scripts/testing/*.sh | scripts/testing/*.py | scripts/*.mjs) ;;
    .github/*) ;;
    docs/* | *.md | ipns-names.json | LICENSE) ;;
    *) exit 0 ;;
  esac
done
exit 1
