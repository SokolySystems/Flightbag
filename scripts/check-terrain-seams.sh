#!/usr/bin/env bash
# Guards the terrain seam check, `flightbag terrain-seams`, which compares tiles where packs
# meet: pack edges, a region's lowest zoom against the global pack, and the Mercator edge.
# The verdict per fault (offset, cut-short, misplaced or missing tiles, polar truncation) is
# covered by the fixture tests of `flightbag_tiles::terrain::seams`; this guard runs the CLI on
# packs built by the real `terrain-build` and checks that a failing seam fails the command,
# `--report-only` prints and succeeds, and a run that compares nothing never passes.
#
#   check-terrain-seams.sh                      the guard, offline
#   check-terrain-seams.sh --edition [SAMPLES]  report-only over the published edition, by range
#                                               reads ($MANIFEST_URL, default the Pages manifest)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
cargo build --quiet --locked -p flightbag-cli
bin="$root/target/debug/flightbag"

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

if [ "${1:-}" = "--edition" ]; then
    manifest="${MANIFEST_URL:-https://luofang34.github.io/Flightbag/manifest.json}"
    mapfile -t urls < <(curl -fsSL "$manifest" \
        | jq -r '.entries[] | select(.authority | startswith("world_terrain_dem")) | .url')
    [ "${#urls[@]}" -gt 0 ] || fail "$manifest lists no terrain pack"
    echo "==> terrain seams of ${#urls[@]} published packs (report only)" >&2
    exec "$bin" terrain-seams --report-only --samples "${2:-2}" "${urls[@]}"
fi

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

# --- 1. Packs from the real build -----------------------------------------------------------
# The fixture planet's tiles are constant per tile, so every region tile steps against its
# neighbours and its parent: a real build of known-bad seams.
planet="$scratch/planet.pmtiles"
python3 "$root/scripts/testing/terrain_fixture.py" "$planet" seams
"$bin" terrain-plan --source "$planet" >"$scratch/plan.json"
etag="$(jq -r '.upstream.etag' "$scratch/plan.json")"
mapfile -t slugs < <(jq -r '.packs[] | select(.tiles > 0) | .slug' "$scratch/plan.json")
[ "${#slugs[@]}" -ge 2 ] || fail "the fixture plan names fewer than two packs"
for slug in "${slugs[@]}"; do
    "$bin" terrain-build --source "$planet" --etag "$etag" --pack "$slug" \
        --url-base https://example.invalid --out-dir "$scratch/packs" >/dev/null
done
packs=("$scratch"/packs/dem-*.pmtiles)

# --- 2. Verdicts reach the exit status -------------------------------------------------------
if "$bin" terrain-seams --samples 2 "${packs[@]}" >"$scratch/fail.json" 2>"$scratch/fail.err"; then
    fail "seams that step must fail terrain-seams"
fi
grep -q 'terrain seams: [0-9]* of [0-9]* seams failed' "$scratch/fail.err" \
    || fail "a failing run must say how many seams failed: $(cat "$scratch/fail.err")"
[ "$(jq '.failures | length' "$scratch/fail.json")" -gt 0 ] || fail "the report must list the failed seams"
jq -e '.compared > 0 and .compared >= (.failures | length)' "$scratch/fail.json" >/dev/null \
    || fail "the report must count the seams it compared"

"$bin" terrain-seams --report-only --samples 2 "${packs[@]}" >"$scratch/report.json" \
    || fail "--report-only must succeed when seams fail"
cmp -s "$scratch/fail.json" "$scratch/report.json" || fail "--report-only must print the same report"

# --- 3. Nothing compared never passes --------------------------------------------------------
# The global pack alone has no regional seam to compare.
if "$bin" terrain-seams --report-only "$scratch/packs/dem-world.pmtiles" >/dev/null 2>&1; then
    fail "a run that compares no seam must fail, report-only or not"
fi
if "$bin" terrain-seams --report-only --min-compared 1000000 "${packs[@]}" >/dev/null 2>&1; then
    fail "--min-compared must fail a run that compares fewer seams"
fi
if "$bin" terrain-seams "$scratch/packs/world.pmtiles" >/dev/null 2>&1; then
    fail "a file not named after a pack must be refused"
fi

# --- 4. Polar cap against the Mercator packs --------------------------------------------------
# No polar container is published, so there is no cap to compare with the packs at 84-85.05°.
echo "not checked: polar cap against the Mercator packs (no cap container)" >&2

echo "==> terrain seam guard passed" >&2
