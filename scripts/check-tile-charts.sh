#!/usr/bin/env bash
# Guards the tile-chart workflow, `publish-tile-charts.sh` and the publisher's listing of its
# products without network access: a fake `gh` (Releases as directories), ArcGIS item summaries
# served from disk through `file://`, a fake `build-charts` in front of the real CLI, and the
# fake pinning service. Covers what decides whether a chart reaches consumers under the right
# edition: nothing is built while the service carries another edition or an unreadable one, a
# service that moves mid-harvest discards the build, records reach the Release after the bytes,
# only the edition in force is listed, seeding must end pinned, and the alarm fires on time.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
scratch="$(mktemp -d)"
fake_pid=""
trap 'kill "$fake_pid" 2>/dev/null || true; rm -rf "$scratch"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# --- 1. Workflow ---------------------------------------------------------------------------
workflow="$root/.github/workflows/tile-charts.yml"
[ -f "$workflow" ] || fail "tile-chart workflow missing"
grep -q '^  schedule:' "$workflow" || fail "tile-chart workflow lost its schedule trigger"
grep -q 'group: "flightbag-tile-charts"' "$workflow" || fail "tile-chart runs need their own concurrency group"
if grep -Eq 'flightbag-airac-pages|flightbag-chart-sets' "$workflow"; then fail "tile-chart runs must not share another workflow's group"; fi
grep -q 'gh workflow run airac-pages.yml' "$workflow" || fail "a published edition must trigger the publisher"
grep -q 'scripts/publish-tile-charts.sh alarm' "$workflow" || fail "the hand-over alarm must run"
if grep -Eq 'IPNS_KEY_' "$workflow"; then fail "the tile-chart workflow must never see IPNS keys"; fi
if grep -Eq 'gh release|build-charts' "$workflow"; then
    fail "harvest and Release logic belongs in scripts/publish-tile-charts.sh, not the YAML"
fi
grep -q 'IPFS_RPC_IMPORT_URL: https://rpc.filebase.io' "$workflow" || fail "the seed must push CARs to Filebase's RPC"
grep -q "EDITIONS: \${{ needs.plan.outputs.seed }}" "$workflow" || fail "the seed must take the plan's seed list, so a listed edition is seeded on every run"
grep -q "if: \${{ !cancelled() && needs.plan.outputs.seed != '' }}" "$workflow" \
    || fail "the seed must run whenever an edition is listed, not only after a build"
sed -n '/^  seed:/,/^  [a-z]*:$/p' "$workflow" | grep -q 'contents: write' \
    || fail "the seed must be able to upload the pinned record the publisher lists by"
[ "$(wc -l <"$root/scripts/publish-tile-charts.sh")" -le 500 ] || fail "scripts/publish-tile-charts.sh outgrew 500 lines; split it"

# --- 2. Script against fakes ---------------------------------------------------------------
# shellcheck source=scripts/testing/publisher-fakes.sh
source "$root/scripts/testing/publisher-fakes.sh"

items="$scratch/items"
mkdir -p "$items"
item_of() { case "$1" in vfr_terminal) echo ba711890a6f24720bf63a77c5aeb1e64 ;; ifr_low) echo 97ab03c55bb442b897daeba53a5cc85d ;; ifr_high) echo 0cb4491ce486481e9d81de2234b13332 ;; esac; }
service() { jq -n --arg s "$2" '{snippet: $s}' >"$items/$(item_of "$1")"; }
service_all() { for p in vfr_terminal ifr_low ifr_high; do service "$p" "$1"; done; }

# Fake harvest: a PMTiles stand-in and the manifest `build-charts` writes, from the real plan.
# FAKE_FLIP_TO makes the service move to another edition while the harvest runs.
cat >"$scratch/charts.sh" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
[ "$1" = "build-charts" ] || exec "$REAL_FLIGHTBAG" "$@"
shift
series="" date="" out=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --series) series="$2"; shift 2 ;;
        --cycle) date="$2"; shift 2 ;;
        --out-dir) out="$2"; shift 2 ;;
        *) shift ;;
    esac
done
product="${series//-/_}"
echo "harvest $product $date" >>"$FAKE_LOG"
[ -z "${FAKE_FLIP_TO:-}" ] || for item in "$FAKE_ITEMS"/*; do jq -n --arg s "Updated with the latest charts on $FAKE_FLIP_TO." '{snippet: $s}' >"$item"; done
artifact="$product.pmtiles"
mkdir -p "$out"
printf 'PMTiles %s %s' "$product" "$date" >"$out/$artifact"
if command -v sha256sum >/dev/null 2>&1; then sha="$(sha256sum "$out/$artifact" | cut -d' ' -f1)"; else sha="$(shasum -a 256 "$out/$artifact" | cut -d' ' -f1)"; fi
printf '%s  %s\n' "$sha" "$artifact" >"$out/$artifact.sha256"
cycle="$("$REAL_FLIGHTBAG" plan --now "${date}T12:00:00Z" | jq '.faa_charts_56_day.current')"
jq -n --argjson c "$cycle" --arg a "faa_$product" --arg f "$artifact" --arg s "$sha" \
    --argjson n "$(wc -c <"$out/$artifact" | tr -d ' ')" '{schema_version: 1, disclaimer: "test",
    edition_id: "flightbag-\($a)-\($c.effective_date)", authority: $a, airac_code: $c.airac_code,
    cycle_index: $c.cycle_index, effective_date: $c.effective_date, expires_date: $c.expires_date,
    effective_from_utc: $c.effective_from_utc, effective_until_utc: $c.effective_until_utc,
    upstream_url: "https://upstream.invalid", upstream_sha256_hex: ("0" * 64),
    chart_pmtiles: {file: $f, size_bytes: $n, sha256_hex: $s, tile_count: 1, min_zoom: 5, max_zoom: 9, bounds: [-180, 11, -56, 74]}}' \
    >"$out/chart_faa_$product.json"
FAKE
chmod +x "$scratch/charts.sh"

run_tiles() {
    local now="$1" settings=()
    shift
    while [[ "$1" == *=* ]]; do
        settings+=("$1")
        shift
    done
    : >"$FAKE_LOG"
    : >"$scratch/output"
    env FLIGHTBAG_BIN="$scratch/charts.sh" GH_BIN="$scratch/gh.sh" REPO_SLUG="example/flightbag" \
        WORK_DIR="$scratch/work" NOW_UTC="$now" GITHUB_OUTPUT="$scratch/output" FAKE_ITEMS="$items" \
        ARCGIS_ITEMS_URL="file://$items" ${settings[@]+"${settings[@]}"} \
        "$root/scripts/publish-tile-charts.sh" "$@" >"$scratch/run.log" 2>&1
}
show() { cat "$scratch/run.log" >&2 || true; }
now="2026-11-01T12:00:00Z"
rel="$FAKE_GH_ROOT/airac-2026-10-29"
rm -rf "$FAKE_GH_ROOT"
mkdir -p "$FAKE_GH_ROOT"

# The service still carries the previous edition, or says nothing readable: nothing is built.
service_all "Updated with the latest charts on 09-03-2026."
run_tiles "$now" pending || { show; fail "pending exited non-zero"; }
grep -qx 'editions=' "$scratch/output" || { show; fail "an edition the service does not carry is not pending"; }
grep -q 'carries 2026-09-03' "$scratch/run.log" || { show; fail "pending must name the edition the service carries"; }
service_all "Updated with the latest charts."
run_tiles "$now" pending || { show; fail "pending with an unreadable summary exited non-zero"; }
grep -qx 'editions=' "$scratch/output" || { show; fail "an unreadable summary must not let a build start"; }
if run_tiles "$now" build ifr_high/2026-10-29; then fail "a build must re-check the service"; fi
expect_log '^harvest ' 0 "a refused build must not harvest"

# The alarm waits ALARM_HOURS after the effective time, then says the service lags.
run_tiles "2026-11-01T09:00:59Z" alarm || { show; fail "the alarm must stay quiet inside its grace period"; }
service_all "Updated with the latest charts on 09/03/2026"
if run_tiles "2026-11-01T09:01:00Z" alarm; then fail "the alarm must fire after its grace period"; fi
grep -q '::error::ifr_high 2026-10-29 .*still carries 2026-09-03' "$scratch/run.log" || { show; fail "the alarm must blame the lagging service"; }

# The service carries the edition in force (in any of FAA's date spellings): every product is pending.
service vfr_terminal "Updated with the latest charts on 10/29/2026"
service ifr_low "Updated with the latest charts on 10-29-2026."
service ifr_high "Updated with the latest charts on 10-29-26."
run_tiles "$now" pending || { show; fail "pending exited non-zero"; }
grep -qx 'editions=vfr_terminal/2026-10-29 ifr_low/2026-10-29 ifr_high/2026-10-29' "$scratch/output" \
    || { show; fail "every product the service carries is pending"; }
if run_tiles "2026-11-01T09:01:00Z" alarm; then fail "the alarm must fire for a carried edition that is not built"; fi
grep -q 'the build is failing' "$scratch/run.log" || { show; fail "the alarm must blame the build when the service is current"; }

# Only the edition in force is ever built.
if run_tiles "$now" build ifr_high/2026-12-24; then fail "an edition that is not in force must be refused"; fi

# The service moves on during the harvest: nothing reaches the Release.
if run_tiles "$now" FAKE_FLIP_TO=12-24-2026 build ifr_high/2026-10-29; then fail "a build across a service update must fail"; fi
expect_log '^upload ' 0 "a discarded harvest must upload nothing"
service_all "Updated with the latest charts on 10-29-26."

# A good build: bytes first, then the records the publisher lists.
run_tiles "$now" build ifr_high/2026-10-29 || { show; fail "building ifr_high failed"; }
[ -e "$rel/.prerelease" ] || fail "a Release created here must start as a prerelease"
grep '^upload ' "$FAKE_LOG" | head -n 1 | grep -q 'ifr_high.pmtiles$' || { cat "$FAKE_LOG" >&2; fail "the bytes must be uploaded first"; }
grep '^upload ' "$FAKE_LOG" | tail -n 2 | grep -q 'ifr_high.pmtiles.cid.json' || { cat "$FAKE_LOG" >&2; fail "the CID record must come last"; }
for name in ifr_high.pmtiles ifr_high.pmtiles.sha256 ifr_high.pmtiles.cid.json chart_faa_ifr_high.json; do
    [ -f "$rel/$name" ] || fail "$name must reach the Release"
done
run_tiles "$now" pending || { show; fail "pending after a build exited non-zero"; }
grep -qx 'editions=vfr_terminal/2026-10-29 ifr_low/2026-10-29' "$scratch/output" || { show; fail "a listed product is not pending"; }
grep -qx 'seed=vfr_terminal/2026-10-29 ifr_low/2026-10-29 ifr_high/2026-10-29' "$scratch/output" \
    || { show; fail "every listed or pending edition in force is seeded"; }
if run_tiles "$now" build ifr_high/2026-10-29; then fail "a listed edition must not be rebuilt"; fi
if run_tiles "2026-11-05T00:00:00Z" alarm; then fail "products not built must still alarm"; fi
if grep -q '::error::ifr_high' "$scratch/run.log"; then fail "the alarm must stay quiet for a listed product"; fi

# The publisher lists the edition in force only: an upcoming edition of a tile-service product
# on its Release would hand the product's IPNS name over without the edition consumers need now.
reset_world
mkdir -p "$FAKE_GH_ROOT/airac-2026-12-24"
run_tiles "$now" build ifr_high/2026-10-29 || { show; fail "rebuilding ifr_high in a fresh world failed"; }
for name in ifr_high.pmtiles.sha256 ifr_high.pmtiles.cid.json; do cp "$rel/$name" "$FAKE_GH_ROOT/airac-2026-12-24/"; done
jq '.effective_date = "2026-12-24" | .effective_from_utc = "2026-12-24T09:01:00Z" | .effective_until_utc = "2027-02-18T09:01:00Z" | .expires_date = "2027-02-18"' \
    "$rel/chart_faa_ifr_high.json" >"$FAKE_GH_ROOT/airac-2026-12-24/chart_faa_ifr_high.json"
# An IPFS-only artifact has no other source: it is listed only once its seed recorded the
# pinning service holding exactly its CID.
for pinned in none '{"schema_version": 1, "cids": ["bafy-other"]}'; do
    [ "$pinned" = none ] || printf '%s' "$pinned" >"$rel/ifr_high.pmtiles.pinned.json"
    run_publisher "2026-11-24T04:00:00Z" || { cat "$scratch/run.log" >&2; fail "publisher run exited non-zero"; }
    expect_json "$site/manifest.json" '[.entries[] | select(.authority == "faa_ifr_high")] == []' \
        "an IPFS-only edition must not be listed before its CID is recorded as pinned ($pinned)"
    grep -q 'ifr_high 2026-10-29: the pinning service is not recorded as holding ifr_high.pmtiles' "$scratch/run.log" \
        || { cat "$scratch/run.log" >&2; fail "the publisher must say why it held the edition back"; }
done
jq -n --arg c "$(jq -r '.cid' "$rel/ifr_high.pmtiles.cid.json")" '{schema_version: 1, cids: ["bafy-earlier", $c]}' \
    >"$rel/ifr_high.pmtiles.pinned.json"
cp "$rel/ifr_high.pmtiles.pinned.json" "$FAKE_GH_ROOT/airac-2026-12-24/"
run_publisher "2026-11-24T04:00:00Z" || { cat "$scratch/run.log" >&2; fail "publisher run exited non-zero"; }
expect_json "$site/manifest.json" '[.entries[] | select(.authority == "faa_ifr_high") | .effective_date] == ["2026-10-29"]' \
    "only the tile-service edition in force may be listed"
expect_json "$site/manifest.json" '[.entries[] | select(.authority == "faa_ifr_high")][0] | .storage == "ipfs" and (.ipfs_cid | startswith("baf"))' \
    "a tile-service edition is listed by CID"
expect_log '^build charts' 0 "the publisher must not build tile-service products"
# The seed below writes the record itself; the one placed here for the publisher must not stand in for it.
rm "$rel/ifr_high.pmtiles.pinned.json"

# Seed: the PMTiles are pushed as a CAR and pinned by name; nothing is fetched from this runner,
# and only this product's expired pins go.
command -v "${IPFS_BIN:-ipfs}" >/dev/null || fail "the seed guard needs Kubo (scripts/install-kubo.sh)"
provider="$scratch/provider"
mkdir -p "$provider"
exec 3< <(exec python3 "$root/scripts/testing/fake_ipfs.py" "$provider")
fake_pid=$!
read -r port <&3 || fail "fake IPFS provider did not start"
base="http://127.0.0.1:$port"
psa="$base/psa"
touch "$provider/knobs/psa-remote-node"
for name in flightbag-airac-ifr_high-2026-09-03 flightbag-airac-ifr_low-2026-09-03 flightbag-airac-2026-09-03 flightbag-airac-chart-sets-2026-09-03 flightbag-ipns/old; do
    id="$(jq -cn --arg n "$name" '{cid: "bafy-\($n)", name: $n, origins: ["/ip4/192.0.2.1/tcp/4001"]}' \
        | curl -fsS -X POST -H "Authorization: Bearer test-token" --data-binary @- "$psa/pins" | jq -r '.requestid')"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins/$id" >/dev/null
done
rm "$provider/knobs/psa-remote-node"
seed_env=(IPFS_RPC_IMPORT_URL="$base" IPFS_PIN_SERVICE_URL="$psa" IPFS_PIN_SERVICE_TOKEN=test-token IPFS_PIN_POLL_S=0)
imports() { grep -c "^POST /api/v0/dag/import" "$provider/requests" || true; }
cid="$(jq -r '.cid' "$rel/ifr_high.pmtiles.cid.json")"

touch "$provider/knobs/import-unauthorized"
if run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29; then fail "a refused token must fail the seed"; fi
rm "$provider/knobs/import-unauthorized"
grep -q 'ifr_high 2026-10-29: the pinning service refused the token' "$scratch/run.log" || { show; fail "a refused token must be named"; }
touch "$provider/knobs/import-fails"
if run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29; then fail "a failed import must fail the seed"; fi
rm "$provider/knobs/import-fails"
grep -q 'the next run sends it again' "$scratch/run.log" || { show; fail "a failed import must say it is retried"; }
touch "$provider/knobs/psa-stuck"
if run_tiles "$now" "${seed_env[@]}" IPFS_PIN_TIMEOUT_S=1 seed ifr_high/2026-10-29; then fail "a seed left queued must fail"; fi
rm "$provider/knobs/psa-stuck"
if grep -q 'psa unpin' "$provider/log"; then fail "a failed seed must remove nothing"; fi
[ -e "$rel/ifr_high.pmtiles.pinned.json" ] && fail "a failed seed must record nothing as pinned"

\cp -f "$rel/ifr_high.pmtiles.cid.json" "$scratch/cid.keep"
jq '.sha256_hex = "0000"' "$scratch/cid.keep" >"$rel/ifr_high.pmtiles.cid.json"
if run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29; then fail "a PMTiles that differs from its CID record must not be seeded"; fi
\cp -f "$scratch/cid.keep" "$rel/ifr_high.pmtiles.cid.json"

run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29 || { show; fail "seeding failed"; }
grep -q "the pinning service holds $cid" "$scratch/run.log" || { show; fail "the seed must confirm the pin"; }
grep -qx "rpc import $cid" "$provider/log" || { cat "$provider/log" >&2; fail "the PMTiles must arrive as a CAR whose root is its listed CID"; }
curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$cid&status=pinned" \
    | jq -e '.count == 1 and .results[0].pin.name == "flightbag-airac-ifr_high-2026-10-29/ifr_high.pmtiles"' >/dev/null \
    || fail "the PMTiles must be pinned exactly once, under its own name, so retention can remove it"
grep -q '^kubo \|origins' "$provider/log" && { cat "$provider/log" >&2; fail "the seed must not serve the PMTiles from a node"; }
expect_json "$rel/ifr_high.pmtiles.pinned.json" ".cids == [\"$cid\"]" "the seed must record the pinned CID on the Release"
# The pin the stuck run above left unfinished is dropped before the import; it is not expired.
[ "$(grep 'psa unpin' "$provider/log" | grep -vc ' flightbag-airac-ifr_high-2026-10-29/')" = 1 ] \
    || { cat "$provider/log" >&2; fail "exactly one expired pin of this product must go"; }
grep -q 'psa unpin flightbag-airac-ifr_high-2026-09-03 ' "$provider/log" || { cat "$provider/log" >&2; fail "the product's expired pin must go"; }

# A held edition is not sent again: every run seeds every listed edition, cheaply.
before="$(imports)"
run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29 || { show; fail "reseeding failed"; }
[ "$(imports)" = "$before" ] || fail "an edition the service holds must not be sent again"
expect_json "$rel/ifr_high.pmtiles.pinned.json" ".cids == [\"$cid\"]" "a reseed must not duplicate the recorded CID"
# A CID recorded earlier (an earlier upload of the edition) is kept, and a held edition with no
# record yet gets one without any transfer.
jq '.cids = ["bafy-earlier"]' "$rel/ifr_high.pmtiles.pinned.json" >"$scratch/p" && \cp -f "$scratch/p" "$rel/ifr_high.pmtiles.pinned.json"
run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29 || { show; fail "reseeding failed"; }
expect_json "$rel/ifr_high.pmtiles.pinned.json" ".cids == [\"bafy-earlier\", \"$cid\"]" "recorded CIDs are only ever added"
rm "$rel/ifr_high.pmtiles.pinned.json"
run_tiles "$now" "${seed_env[@]}" seed ifr_high/2026-10-29 || { show; fail "reseeding a held edition failed"; }
[ "$(imports)" = "$before" ] || fail "recording a held edition must not send it again"
[ -f "$rel/ifr_high.pmtiles.pinned.json" ] || fail "a held edition must get its record"
run_tiles "$now" "${seed_env[@]}" seed ifr_low/2026-10-29 || { show; fail "seeding an unlisted edition must be a no-op"; }
grep -q 'nothing to seed' "$scratch/run.log" || { show; fail "an unlisted edition has nothing to seed"; }

echo "tile-chart checks passed"
