#!/usr/bin/env bash
# Publishes one chart set built by `chartpack-build --split-dir` as an edition: lays the sheets
# out as a cycle directory, computes their CIDs, pins them where `scripts/ipfs-pin.sh` is told
# to (IPFS_* variables) and, with RELEASE_UPLOAD=true, uploads every sheet to the cycle's
# Release, marker last. The next run of `publish-editions.sh` lists the sheets in the rolling
# manifest.
#
#   scripts/publish-chart-set.sh <set> <split dir> <provenance.json>
#
# `<set>` is a row of CHART_SETS in `edition-products.sh`; `<split dir>` holds `catalogue.json`
# and the sheet packs; `<provenance.json>` records the upstream bundle (`effective_date`,
# `upstream_url`, `upstream_sha256`).
#
# Environment:
#   FLIGHTBAG_BIN   flightbag CLI                (default ./target/release/flightbag)
#   WORK_DIR        cycle directories are built under $WORK_DIR/chart-sets (default dist)
#   RELEASE_UPLOAD  true uploads the sheets to the Release after pinning
#   GH_BIN, REPO_SLUG, IPFS_*  as for `scripts/ipfs-pin.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/edition-products.sh
source "$ROOT/scripts/edition-products.sh"

chart_set="${1:?usage: publish-chart-set.sh <set> <split dir> <provenance.json>}"
split_dir="${2:?usage: publish-chart-set.sh <set> <split dir> <provenance.json>}"
provenance="${3:?usage: publish-chart-set.sh <set> <split dir> <provenance.json>}"
BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
authority="$(chart_set_authority "$chart_set")" || { echo "error: unknown chart set '$chart_set'" >&2; exit 2; }

date="$(jq -er '.effective_date' "$provenance")"
cycle_dir="${WORK_DIR:-dist}/chart-sets/$chart_set/$date"
rm -rf "$cycle_dir"
"$BIN" chart-set --catalogue "$split_dir/catalogue.json" --cycle "$date" --authority "$authority" \
  --file-prefix "$(chart_set_prefix "$chart_set")" \
  --upstream-url "$(jq -er '.upstream_url' "$provenance")" \
  --upstream-sha256 "$(jq -er '.upstream_sha256' "$provenance")" --out-dir "$cycle_dir"
FLIGHTBAG_BIN="$BIN" exec "$ROOT/scripts/ipfs-pin.sh" "$cycle_dir"
