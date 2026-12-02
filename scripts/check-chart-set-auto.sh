#!/usr/bin/env bash
# Guards the chart-set workflow and `publish-chart-set-auto.sh` without network access: a fake
# `gh` (Releases as directories), bundles served from disk through `file://` and a fake encoder,
# with the real `flightbag plan|chart-set|ipfs-cid`. Covers what decides whether consumers get
# a chart-set edition on time: an edition already listed or not yet posted is skipped, a posted
# one is built and uploaded marker last, a changed sheet list is refused unless accepted, a dry
# run uploads nothing, and the alarm fires exactly inside its window.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# --- 1. Workflow ---------------------------------------------------------------------------
workflow="$root/.github/workflows/chart-sets.yml"
[ -f "$workflow" ] || fail "chart-set workflow missing"
grep -q '^  schedule:' "$workflow" || fail "chart-set workflow lost its schedule trigger"
grep -q '^  workflow_dispatch:' "$workflow" || fail "chart-set workflow must be dispatchable"
# A multi-hour encoder run must never queue the cutover runs of the edition publisher.
grep -q 'group: "flightbag-chart-sets"' "$workflow" || fail "chart-set runs need their own concurrency group"
if grep -q 'flightbag-airac-pages' "$workflow"; then fail "chart-set runs must not share the publisher's concurrency group"; fi
grep -Eq '^  CHARTPACK_BUILD_REV: [0-9a-f]{40}$' "$workflow" || fail "the encoder must be pinned to a full commit"
grep -q 'cargo build --locked --release -p maplibre-chartpack-build' "$workflow" \
    || fail "the encoder must build from the vendored lockfile"
[ -f "$root/.github/chartpack-build.Cargo.lock" ] || fail "the encoder lockfile is not vendored"
grep -q 'gh workflow run airac-pages.yml' "$workflow" || fail "a published set must trigger the publisher"
grep -q 'scripts/publish-chart-set-auto.sh alarm' "$workflow" || fail "the hand-over alarm must run"
if grep -Eq 'gh release|chartpack-build --zip' "$workflow"; then
    fail "chart-set build and Release logic belongs in scripts/publish-chart-set-auto.sh, not the YAML"
fi

# --- 2. Script against fakes ---------------------------------------------------------------
# shellcheck source=scripts/testing/publisher-fakes.sh
source "$root/scripts/testing/publisher-fakes.sh"

# Fake encoder: one sheet per name in FAKE_SHEETS, whose bytes depend on the bundle.
cat >"$scratch/chartpack-build.sh" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
zip="" split="" provenance=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --zip) zip="$2"; shift 2 ;;
        --split-dir) split="$2"; shift 2 ;;
        --provenance) provenance="$2"; shift 2 ;;
        *) shift ;;
    esac
done
echo "encode $(jq -r '.effective_date' "$provenance")" >>"$FAKE_LOG"
mkdir -p "$split"
sheets='[]'
for sheet in $FAKE_SHEETS; do
    printf 'MLCHART1 %s %s' "$sheet" "$(cat "$zip")" >"$split/$sheet.chartpack"
    if command -v sha256sum >/dev/null 2>&1; then sha="$(sha256sum "$split/$sheet.chartpack" | cut -d' ' -f1)"
    else sha="$(shasum -a 256 "$split/$sheet.chartpack" | cut -d' ' -f1)"; fi
    sheets="$(jq --arg id "$sheet" --arg sha "$sha" --argjson n "$(wc -c <"$split/$sheet.chartpack" | tr -d ' ')" \
        '. + [{id: $id, name: $id, file: "\($id).chartpack", bytes: $n, sha256: $sha, bounds_deg: [-80, 40, -70, 45], max_zoom: 12}]' <<<"$sheets")"
done
jq -n --argjson s "$sheets" --slurpfile p "$provenance" \
    '{format: "chartpack-catalogue", version: 1, provenance: $p[0], sheets: $s}' >"$split/catalogue.json"
FAKE
chmod +x "$scratch/chartpack-build.sh"

aeronav="$scratch/aeronav"
posted() { mkdir -p "$aeronav/visual/$1/All_Files" && printf '%s' "$2" >"$aeronav/visual/$1/All_Files/Sectional.zip"; }
# run_auto <now> [VAR=value ...] <command> [argument]
run_auto() {
    local now="$1" settings=()
    shift
    while [[ "$1" == *=* ]]; do
        settings+=("$1")
        shift
    done
    : >"$FAKE_LOG"
    : >"$scratch/output"
    env FLIGHTBAG_BIN="$real_bin" GH_BIN="$scratch/gh.sh" REPO_SLUG="example/flightbag" \
        WORK_DIR="$scratch/work" NOW_UTC="$now" GITHUB_OUTPUT="$scratch/output" \
        AERONAV_URL="file://$aeronav" CHARTPACK_BUILD_BIN="$scratch/chartpack-build.sh" \
        CHARTPACK_SRC="$scratch" FAKE_SHEETS="new-york point-barrow" ${settings[@]+"${settings[@]}"} \
        "$root/scripts/publish-chart-set-auto.sh" "$@" >"$scratch/run.log" 2>&1
}
show() { cat "$scratch/run.log" >&2 || true; }
marker="vfr_sectional_chartpack.upstream.json"
now="2026-12-01T12:00:00Z"

rm -rf "$FAKE_GH_ROOT" "$aeronav"
mkdir -p "$FAKE_GH_ROOT/airac-2026-12-24"
touch "$FAKE_GH_ROOT/airac-2026-12-24/.prerelease"

# No edition is listed yet, the current bundle is posted, the upcoming one is not.
posted 10-29-2026 "bundle of 2026-10-29"
run_auto "$now" pending || { show; fail "pending exited non-zero"; }
grep -qx 'editions=vfr_sectional_chartpack/2026-10-29' "$scratch/output" || { show; fail "only the posted current edition is pending"; }

# Without an earlier edition the sheet list has no baseline: refused, then accepted explicitly.
if run_auto "$now" build vfr_sectional_chartpack/2026-10-29; then fail "a first edition must need ACCEPT_SHEET_CHANGE"; fi
expect_log '^upload ' 0 "a refused edition must upload nothing"
run_auto "$now" ACCEPT_SHEET_CHANGE=true build vfr_sectional_chartpack/2026-10-29 || { show; fail "accepted first build failed"; }
[ -f "$FAKE_GH_ROOT/airac-2026-10-29/$marker" ] || fail "the set marker must reach the Release"
[ "$(grep '^upload ' "$FAKE_LOG" | tail -n 1)" = "upload airac-2026-10-29 $marker" ] || { cat "$FAKE_LOG" >&2; fail "the marker must be uploaded last"; }
[ -e "$FAKE_GH_ROOT/airac-2026-10-29/.prerelease" ] || fail "a Release created for a set must start as a prerelease"
expect_json "$FAKE_GH_ROOT/airac-2026-10-29/chart_faa_vfr_sectional_chartpack.new-york.json" \
    '.upstream_url == "file://'"$aeronav"'/visual/10-29-2026/All_Files/Sectional.zip"' "the sheet manifest must record the bundle URL"
[ ! -e "$scratch/work/chart-set-auto/vfr_sectional_chartpack-2026-10-29" ] || fail "a published build must leave no scratch behind"

# Listed current, unposted upcoming: nothing to do, nothing encoded.
run_auto "$now" pending || { show; fail "idle pending exited non-zero"; }
grep -qx 'editions=' "$scratch/output" || { show; fail "an idle run must list no edition"; }
expect_log '^encode ' 0 "an idle run must not encode"

# The upcoming bundle appears with the same sheets: built and listed beside the current one.
posted 12-24-2026 "bundle of 2026-12-24"
run_auto "$now" pending || { show; fail "pending after posting exited non-zero"; }
grep -qx 'editions=vfr_sectional_chartpack/2026-12-24' "$scratch/output" || { show; fail "the posted upcoming edition is pending"; }
run_auto "$now" DRY_RUN=true build vfr_sectional_chartpack/2026-12-24 || { show; fail "dry run failed"; }
expect_log '^upload ' 0 "a dry run must upload nothing"
# The runner has room for the bundle or the sheets beside the encoder, not for much more.
[ ! -e "$scratch/work/chart-set-auto/vfr_sectional_chartpack-2026-12-24/upstream.zip" ] || fail "the bundle must be deleted once encoded"
run_auto "$now" build vfr_sectional_chartpack/2026-12-24 || { show; fail "upcoming build failed"; }
[ -f "$FAKE_GH_ROOT/airac-2026-12-24/$marker" ] || fail "the upcoming set marker must reach the Release"

# A dry run of a published edition compares bytes: equal passes, a re-posted bundle fails.
run_auto "$now" DRY_RUN=true build vfr_sectional_chartpack/2026-12-24 || { show; fail "an identical rebuild must pass its dry run"; }
grep -q 'byte-identical' "$scratch/run.log" || { show; fail "the dry run must report the comparison"; }
posted 12-24-2026 "re-posted bundle of 2026-12-24"
if run_auto "$now" DRY_RUN=true build vfr_sectional_chartpack/2026-12-24; then fail "a dry run must fail when the bytes differ"; fi
expect_log '^upload ' 0 "a failing dry run must upload nothing"

# A listed edition is never republished: consumers may hold its sheets by CID. Forcing its date
# is a dry run only, and an unknown date is refused.
if run_auto "$now" CHART_SET_DATE=2026-12-24 pending; then fail "forcing a listed edition must need DRY_RUN"; fi
run_auto "$now" CHART_SET_DATE=2026-12-24 DRY_RUN=true pending || { show; fail "a forced dry run exited non-zero"; }
grep -qx 'editions=vfr_sectional_chartpack/2026-12-24' "$scratch/output" || { show; fail "a forced dry run lists the edition"; }
if run_auto "$now" build vfr_sectional_chartpack/2026-12-24; then fail "building a listed edition must be refused"; fi
expect_log '^(encode|upload) ' 0 "a refused rebuild must neither encode nor upload"
if run_auto "$now" CHART_SET_DATE=2026-12-25 DRY_RUN=true pending; then fail "a date that is not current or upcoming must be refused"; fi

# The authority changes its sheet layout: refused without upload, published once accepted.
rm "$FAKE_GH_ROOT/airac-2026-12-24/$marker"
if run_auto "$now" FAKE_SHEETS="new-york point-barrow guam" build vfr_sectional_chartpack/2026-12-24; then
    fail "a changed sheet list must fail the build"
fi
grep -q 'added   sectional-guam.chartpack' "$scratch/run.log" || { show; fail "the refusal must name the added sheet"; }
expect_log '^upload ' 0 "a changed sheet list must upload nothing"
[ ! -e "$FAKE_GH_ROOT/airac-2026-12-24/$marker" ] || fail "a refused set must not be marked"
run_auto "$now" FAKE_SHEETS="new-york point-barrow guam" ACCEPT_SHEET_CHANGE=true build vfr_sectional_chartpack/2026-12-24 \
    || { show; fail "an accepted sheet change must publish"; }
[ -f "$FAKE_GH_ROOT/airac-2026-12-24/sectional-guam.chartpack" ] || fail "the accepted new sheet must reach the Release"

# Alarm: 2026-12-24T09:01Z is the upcoming effective time; the window opens 7 days before.
rm "$FAKE_GH_ROOT/airac-2026-12-24/$marker"
run_auto "2026-12-17T09:00:59Z" alarm || { show; fail "the alarm must stay quiet before its window"; }
if run_auto "2026-12-17T09:01:00Z" alarm; then fail "the alarm must fire inside its window"; fi
grep -q '::error::vfr_sectional_chartpack 2026-12-24' "$scratch/run.log" || { show; fail "the alarm must name the edition"; }
run_auto "2026-12-17T09:01:00Z" ALARM_DAYS=3 alarm || { show; fail "ALARM_DAYS must move the window"; }
touch "$FAKE_GH_ROOT/airac-2026-12-24/$marker"
run_auto "2026-12-20T00:00:00Z" alarm || { show; fail "the alarm must stay quiet once the edition is listed"; }
rm "$FAKE_GH_ROOT/airac-2026-10-29/$marker"
if run_auto "$now" alarm; then fail "the alarm must fire for an effective edition that is not listed"; fi

# Seed: the service must end up holding the set; only this command's expired pins are removed.
fake_pid=""
provider="$scratch/provider"
mkdir -p "$provider"
exec 3< <(exec python3 "$root/scripts/testing/fake_ipfs.py" "$provider")
fake_pid=$!
trap 'kill "$fake_pid" 2>/dev/null || true; rm -rf "$scratch"' EXIT
read -r port <&3 || fail "fake IPFS provider did not start"
psa="http://127.0.0.1:$port/psa"
# Pins of other owners and editions, made before the run; reading a request back completes it.
touch "$provider/knobs/psa-remote-node"
for name in flightbag-airac-chart-sets-2026-09-03 flightbag-airac-chart-sets-2026-10-29 flightbag-airac-2026-09-03 flightbag-ipns/old; do
    id="$(jq -cn --arg n "$name" '{cid: "bafy-\($n)", name: $n, origins: ["/ip4/192.0.2.1/tcp/4001"]}' \
        | curl -fsS -X POST -H "Authorization: Bearer test-token" --data-binary @- "$psa/pins" | jq -r '.requestid')"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins/$id" >/dev/null
done
rm "$provider/knobs/psa-remote-node"
seed_env=(IPFS_KUBO_RPC_URL="http://127.0.0.1:$port" IPFS_PIN_SERVICE_URL="$psa" IPFS_PIN_SERVICE_TOKEN=test-token IPFS_PIN_POLL_S=0)
touch "$provider/knobs/psa-stuck"
if run_auto "$now" "${seed_env[@]}" IPFS_PIN_TIMEOUT_S=1 seed vfr_sectional_chartpack/2026-12-24; then
    fail "a seed that leaves its pin queued must fail"
fi
rm "$provider/knobs/psa-stuck"
grep -q 'psa unpin' "$provider/log" && fail "a failed seed must remove nothing"
run_auto "$now" "${seed_env[@]}" seed vfr_sectional_chartpack/2026-12-24 || { show; fail "seeding failed"; }
grep -q 'the pinning service holds' "$scratch/run.log" || { show; fail "the seed must confirm the pin"; }
[ "$(grep -c 'psa unpin' "$provider/log")" = 1 ] || { cat "$provider/log" >&2; fail "exactly one expired pin of this command must go"; }
grep -q 'psa unpin flightbag-airac-chart-sets-2026-09-03 ' "$provider/log" || { cat "$provider/log" >&2; fail "the expired seed pin must go"; }

echo "chart-set auto-publish checks passed"
