#!/usr/bin/env bash
# Guards the d-TPP volume workflow and `publish-dtpp-volumes.sh` without network access: a fake
# `gh` (Releases as directories), a metafile and bulk archives served from disk through
# `file://`, the real `flightbag build-dtpp-volumes|plan|ipfs-cid|manifest`, and a fake Kubo and
# pinning service (`scripts/testing/fake_ipfs.py`). Covers what decides whether clients get the
# full edition on time and intact: posting detection, the pack contents (STARs in, minimums
# and deleted rows out, shared plates once), reproducible bytes, the split of a volume over the
# limit, the marker uploaded last, the volume-list guard, the edition publisher listing exactly
# the marked packs, each volume's coverage boxes, the IPNS fold behind the `faa_dtpp` name, the
# Filebase seed (CAR push, per-pack pins, seed-only reruns) and the alarm.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
scratch="$(mktemp -d)"
fake_pid=""
trap '[ -z "$fake_pid" ] || kill "$fake_pid" 2>/dev/null; rm -rf "$scratch"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# --- 1. Workflow ---------------------------------------------------------------------------
workflow="$root/.github/workflows/dtpp-volumes.yml"
[ -f "$workflow" ] || fail "d-TPP volume workflow missing"
grep -q '^  schedule:' "$workflow" || fail "the volume workflow lost its schedule trigger"
grep -q '^  workflow_dispatch:' "$workflow" || fail "the volume workflow must be dispatchable"
grep -q 'group: "flightbag-dtpp-volumes"' "$workflow" || fail "volume runs need their own concurrency group"
if grep -Eq 'flightbag-airac-pages|flightbag-chart-sets' "$workflow"; then fail "volume runs must not share another workflow's concurrency group"; fi
grep -q 'scripts/publish-dtpp-volumes.sh alarm' "$workflow" || fail "the hand-over alarm must run"
grep -q 'gh workflow run airac-pages.yml' "$workflow" || fail "published volumes must trigger the publisher"
grep -q 'IPFS_PIN_SERVICE_TOKEN: ${{ secrets.FILEBASE_API_TOKEN }}' "$workflow" || fail "the seed must use the Filebase token"
grep -q 'IPFS_RPC_IMPORT_URL: https://rpc.filebase.io' "$workflow" || fail "the seed must push CARs to Filebase's RPC"
grep -q "EDITIONS: \${{ needs.plan.outputs.seed }}" "$workflow" || fail "the seed must take the plan's seed list, so seed-only runs work"
# The seed job needs the Filebase token only; IPNS keys stay with the publisher's signing job.
if grep -q 'IPNS_KEY' "$workflow"; then fail "the volume workflow must never see an IPNS key"; fi
if grep -Eq 'gh release|build-dtpp-volumes' "$workflow"; then
    fail "volume build and Release logic belongs in scripts/publish-dtpp-volumes.sh, not the YAML"
fi
for script in publish-editions.sh publish-dtpp-volumes.sh; do
    [ "$(wc -l <"$root/scripts/$script")" -le 500 ] || fail "scripts/$script outgrew 500 lines; split it"
done

# shellcheck source=scripts/testing/publisher-fakes.sh
source "$root/scripts/testing/publisher-fakes.sh"

# --- 2. Upstream on disk -------------------------------------------------------------------
# post_edition <AIRAC> <date> <variant>: a metafile whose cycle is <AIRAC> and two bulk archives
# named after <date>. NE-2 spans NJ and NY, KEWR and KLGA share one STAR, and minimums and a
# deleted row must stay out. Variants: `extra` adds volume SW-1, `metafile-only` posts no
# archive, and any other word goes into every plate's bytes.
aeronav="$scratch/aeronav"
cat >"$scratch/post_edition.py" <<'PY'
import sys, zipfile
from pathlib import Path
root, airac, date, variant = Path(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
def rec(code, name, pdf, extra=""):
    return f"<record>{extra}<chart_code>{code}</chart_code><chart_name>{name}</chart_name><pdf_name>{pdf}</pdf_name><faanfd18/></record>"
volumes = [
    ("NJ", "NE-2", "EWR", "KEWR", [rec("MIN", "TAKEOFF MINIMUMS", "NETO.PDF"), rec("APD", "AIRPORT DIAGRAM", "00285AD.PDF"),
        rec("IAP", "ILS OR LOC RWY 22L", "00285IL22L.PDF"), rec("STR", "PHLBO FOUR", "00285PHLBO.PDF"),
        rec("IAP", "VOR RWY 11", "DELETED_JOB.PDF", "<useraction>D</useraction>")]),
    ("NY", "NE-2", "LGA", "KLGA", [rec("STR", "PHLBO FOUR", "00285PHLBO.PDF"), rec("DP", "LGA SEVEN", "00289LGA.PDF")]),
    ("TX", "SC-5", "AUS", "KAUS", [rec("ODP", "TAKEOFF OBSTACLE NOTES", "06042ODP.PDF")]),
]
if variant == "extra":
    volumes.append(("CO", "SW-1", "DEN", "KDEN", [rec("APD", "AIRPORT DIAGRAM", "00001AD.PDF")]))
body = "".join(
    f'<state_code ID="{st}"><city_name ID="X" volume="{vol}"><airport_name ID="X" apt_ident="{faa}" icao_ident="{icao}">{"".join(rs)}</airport_name></city_name></state_code>'
    for st, vol, faa, icao, rs in volumes)
meta = root / "d-tpp" / airac / "xml_data"
meta.mkdir(parents=True, exist_ok=True)
(meta / "d-TPP_Metafile.xml").write_text(f'<?xml version="1.0" encoding="utf-8"?>\n<digital_tpp cycle="{airac}">{body}</digital_tpp>\n')
if variant == "metafile-only":
    sys.exit(0)
plates = ["00285AD.PDF", "00285IL22L.PDF", "00285PHLBO.PDF", "NETO.PDF", "00289LGA.PDF", "06042ODP.PDF", "00001AD.PDF"]
terminal = root / "upload_313-d" / "terminal"
terminal.mkdir(parents=True, exist_ok=True)
yymmdd = date[2:4] + date[5:7] + date[8:10]
for letter, names in (("A", plates[:4]), ("B", plates[4:])):
    with zipfile.ZipFile(terminal / f"DDTPP{letter}_{yymmdd}.zip", "w", zipfile.ZIP_DEFLATED) as z:
        for name in names:
            z.writestr(name, f"%PDF-1.4\n{name} {variant}\n" + "x" * 600)
PY
post_edition() { python3 -I "$scratch/post_edition.py" "$aeronav" "$@"; }

# post_nasr <date>: a NASR subscription built from the waypoint fixtures, which place KEWR (NJ)
# but neither KLGA nor KAUS, so NE-2 gets an NJ box only and SC-5 none.
nfdc="$scratch/nfdc"
post_nasr() {
    python3 -I - "$nfdc/webContent/28DaySub/28DaySubscription_Effective_$1.zip" \
        "$root/crates/flightbag-nasr/src/waypoints/fixtures" <<'PY'
import io, sys, zipfile
from pathlib import Path
out, fixtures = Path(sys.argv[1]), Path(sys.argv[2])
out.parent.mkdir(parents=True, exist_ok=True)
inner = io.BytesIO()
with zipfile.ZipFile(inner, "w") as z:
    for table in ("APT_BASE", "APT_RWY", "APT_RWY_END", "NAV_BASE", "FIX_BASE"):
        z.write(fixtures / f"{table}.csv", f"{table}.csv")
with zipfile.ZipFile(out, "w") as z:
    z.writestr("CSV_Data/26_Nov_2026_CSV.zip", inner.getvalue())
PY
}

# run_volumes <now> [VAR=value ...] <command> [argument]
run_volumes() {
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
        AERONAV_URL="file://$aeronav" NFDC_URL="file://$nfdc" DTPP_BUILD_FLAGS="--skip-qa-floors --max-fetches 0" \
        ${settings[@]+"${settings[@]}"} "$root/scripts/publish-dtpp-volumes.sh" "$@" >"$scratch/run.log" 2>&1
}
show() { cat "$scratch/run.log" >&2 || true; }
marker="dtpp_volumes.upstream.json"
now="2026-12-01T12:00:00Z"
cur="$FAKE_GH_ROOT/airac-2026-11-26"
upc="$FAKE_GH_ROOT/airac-2026-12-24"

# Reads a pack and prints `<airport> <chart_code> <pdf_name>` per catalog row, after checking
# every blob against its catalog digest.
cat >"$scratch/catalog.py" <<'PY'
import hashlib, json, struct, sys
data = open(sys.argv[1], "rb").read()
assert data[:8] == b"FBDTPP01", "magic"
n = struct.unpack("<I", data[8:12])[0]
base = 12 + n
for e in json.loads(data[12:base]):
    blob = data[base + e["rel_offset"]: base + e["rel_offset"] + e["length"]]
    assert blob.startswith(b"%PDF-") and hashlib.sha256(blob).hexdigest() == e["sha256_hex"], e["pdf_name"]
    print(e["airport_ident"], e["chart_code"], e["pdf_name"])
PY
catalog() { python3 -I "$scratch/catalog.py" "$1"; }

rm -rf "$FAKE_GH_ROOT" "$aeronav"
mkdir -p "$FAKE_GH_ROOT"

# --- 3. Pending ----------------------------------------------------------------------------
run_volumes "$now" pending || { show; fail "pending exited non-zero"; }
grep -qx 'editions=' "$scratch/output" || { show; fail "nothing is pending before the FAA posts"; }
post_edition 2612 2026-11-26 first
post_edition 2613 2026-12-24 metafile-only
run_volumes "$now" pending || { show; fail "pending exited non-zero"; }
grep -qx 'editions=2026-11-26' "$scratch/output" || { show; fail "only an edition with metafile and archives is pending"; }

# --- 4. Build, marker last ------------------------------------------------------------------
if run_volumes "$now" build 2026-11-26; then fail "a first edition must need ACCEPT_VOLUME_CHANGE"; fi
expect_log '^upload ' 0 "a refused edition must upload nothing"
grep -q 'downloading' "$scratch/run.log" && { show; fail "a first edition refused for lack of a baseline must download nothing"; }
post_nasr 2026-11-26
run_volumes "$now" ACCEPT_VOLUME_CHANGE=true build 2026-11-26 || { show; fail "accepted first build failed"; }
[ "$(grep '^upload ' "$FAKE_LOG" | tail -n 1)" = "upload airac-2026-11-26 $marker" ] || { cat "$FAKE_LOG" >&2; fail "the marker must be uploaded last"; }
expect_log "^upload airac-2026-11-26 $marker\$" 1 "the marker must be uploaded once, after every pack"
[ -e "$cur/.prerelease" ] || fail "a Release created for the volumes must start as a prerelease"
for f in dtpp-ne-2.bin dtpp-ne-2.bin.sha256 dtpp-ne-2.bin.cid.json dtpp_volume.ne-2.json dtpp-sc-5.bin dtpp_volume.sc-5.json; do
    [ -f "$cur/$f" ] || fail "$f must reach the Release"
done
expect_json "$cur/dtpp_volume.ne-2.json" '.authority == "faa_dtpp_volume" and .title == "Northeast 2" and .states == ["NJ", "NY"]' \
    "the volume manifest names its authority, title and states"
expect_json "$cur/$marker" '[.files[].file] == ["dtpp-ne-2.bin", "dtpp-sc-5.bin"] and (.upstream.archives | length) == 2' \
    "the marker lists every pack and the archives it was built from"
catalog "$cur/dtpp-ne-2.bin" >"$scratch/ne-2.rows" || fail "dtpp-ne-2.bin must be a valid FBDTPP01 pack"
cat >"$scratch/ne-2.expected" <<'ROWS'
KEWR APD 00285AD.PDF
KEWR IAP 00285IL22L.PDF
KEWR STAR 00285PHLBO.PDF
KLGA DP 00289LGA.PDF
KLGA STAR 00285PHLBO.PDF
ROWS
cmp -s "$scratch/ne-2.rows" "$scratch/ne-2.expected" || { diff "$scratch/ne-2.expected" "$scratch/ne-2.rows" >&2; fail "NE-2 must hold STARs and no minimums or deleted rows, in a stable order"; }
expect_json "$cur/dtpp_volume.ne-2.json" '.counts == {airports: 2, plate_records: 5, unique_pdfs: 4}' \
    "a plate two airports share must be packed once"
expect_json "$cur/dtpp_volume.ne-2.json" '.dtpp_binary.coverage == [[-74.369, 40.492, -73.968, 40.893]]
    and .dtpp_binary.bounds == [-74.369, 40.492, -73.968, 40.893]' \
    "a volume gets a box per state around its placed airports, and bounds around the boxes"
expect_json "$cur/dtpp_volume.sc-5.json" '(.dtpp_binary | has("coverage") | not) and .dtpp_binary.bounds == [-179.9, 17.5, -64.0, 71.6]' \
    "a volume with no placed airport keeps the national bounds and lists no coverage"
[ ! -e "$scratch/work/dtpp-volumes/2026-11-26" ] || fail "a published build must leave no scratch behind"

# --- 5. Reproducibility and listed editions --------------------------------------------------
# Without the NASR archive the manifests lose their coverage, and the packs stay the same.
rm -rf "$nfdc"
run_volumes "$now" DRY_RUN=true build 2026-11-26 || { show; fail "an identical rebuild must pass its dry run"; }
grep -q 'byte-identical' "$scratch/run.log" || { show; fail "the dry run must report the comparison"; }
grep -q 'volume manifests get no coverage' "$scratch/run.log" || { show; fail "a missing NASR archive must be reported"; }
expect_log '^upload ' 0 "a dry run must upload nothing"
[ ! -e "$scratch/work/dtpp-volumes/2026-11-26/upstream/DDTPPA.zip" ] || fail "the archives must be deleted once packed"
post_edition 2612 2026-11-26 reposted
if run_volumes "$now" DRY_RUN=true build 2026-11-26; then fail "a dry run must fail when the bytes differ"; fi
if run_volumes "$now" build 2026-11-26; then fail "building a listed edition must be refused"; fi
expect_log '^upload ' 0 "a refused rebuild must upload nothing"
if run_volumes "$now" DTPP_DATE=2026-11-26 pending; then fail "forcing a listed edition must need DRY_RUN"; fi
run_volumes "$now" DTPP_DATE=2026-11-26 DRY_RUN=true pending || { show; fail "a forced dry run exited non-zero"; }
grep -qx 'editions=2026-11-26' "$scratch/output" || { show; fail "a forced dry run lists the edition"; }

# --- 6. Volume list, split, stale packs ------------------------------------------------------
post_edition 2613 2026-12-24 extra
run_volumes "$now" pending || { show; fail "pending after posting exited non-zero"; }
grep -qx 'editions=2026-12-24' "$scratch/output" || { show; fail "the posted upcoming edition is pending"; }
if run_volumes "$now" build 2026-12-24; then fail "a changed volume list must fail the build"; fi
grep -q 'added   dtpp-sw-1.bin' "$scratch/run.log" || { show; fail "the refusal must name the added volume"; }
expect_log '^upload ' 0 "a changed volume list must upload nothing"
run_volumes "$now" ACCEPT_VOLUME_CHANGE=true build 2026-12-24 || { show; fail "an accepted volume change must publish"; }
[ -f "$upc/dtpp-sw-1.bin" ] || fail "the accepted new volume must reach the Release"
# A plate is about 630 bytes and the split reserves 512 per catalog row, so KEWR fits 3600 bytes
# alone and KLGA goes into a part of its own.
rm "$upc/$marker"
run_volumes "$now" ACCEPT_VOLUME_CHANGE=true DTPP_MAX_PACK_BYTES=3600 build 2026-12-24 || { show; fail "a split build failed"; }
for f in dtpp-ne-2a.bin dtpp-ne-2b.bin; do [ -f "$upc/$f" ] || fail "an oversized volume must be split into $f"; done
for f in "$upc"/dtpp-*.bin; do [ "$(wc -c <"$f" | tr -d ' ')" -le 3600 ] || fail "$(basename "$f") exceeds the pack limit"; done
expect_json "$upc/dtpp_volume.ne-2b.json" '.title == "Northeast 2B" and .states == ["NY"]' "a part keeps its own title and states"
for f in dtpp-ne-2.bin dtpp-ne-2.bin.sha256 dtpp-ne-2.bin.cid.json dtpp_volume.ne-2.json; do
    [ ! -e "$upc/$f" ] || fail "$f of the unsplit volume must be deleted from the Release"
done
[ "$(grep '^upload ' "$FAKE_LOG" | tail -n 1)" = "upload airac-2026-12-24 $marker" ] || fail "the marker must follow the deletions"

# --- 7. The edition publisher lists exactly the marked packs ---------------------------------
for product in nasr waypoints cifp dtpp; do
    for date in 2026-11-26 2026-12-24; do post "$product-$date" "first posting"; done
done
manifest="$scratch/work/manifest.json"
# The rolling manifest carries a volume's coverage beside its bounds.
run_publisher "$now" || { show; fail "the edition publisher failed"; }
expect_json "$manifest" '[.entries[] | select(.authority == "faa_dtpp_volume" and .effective_date == "2026-11-26") | [.file, .coverage]]
    == [["dtpp-ne-2.bin", [[-74.369, 40.492, -73.968, 40.893]]], ["dtpp-sc-5.bin", null]]' \
    "the edition publisher must pass each volume's coverage through"
# An upload still in progress (no marker yet) is not listed.
mv "$upc/$marker" "$scratch/marker.held"
run_publisher "$now" || { show; fail "the edition publisher failed"; }
expect_json "$manifest" '[.entries[] | select(.authority == "faa_dtpp_volume") | .effective_date] | unique == ["2026-11-26"]' \
    "packs of an edition without its marker must not be listed"
mv "$scratch/marker.held" "$upc/$marker"
# A complete, self-consistent pack the marker does not name (left from an earlier upload) must
# not be listed.
jq '.volume = "ZZ-9" | .dtpp_binary.file = "dtpp-zz-9.bin"' "$upc/dtpp_volume.sc-5.json" >"$upc/dtpp_volume.zz-9.json"
jq '.file = "dtpp-zz-9.bin"' "$upc/dtpp-sc-5.bin.cid.json" >"$upc/dtpp-zz-9.bin.cid.json"
cp "$upc/dtpp-sc-5.bin" "$upc/dtpp-zz-9.bin"
run_publisher "$now" || { show; fail "the edition publisher failed"; }
expect_json "$manifest" '[.entries[] | select(.authority == "faa_dtpp_volume") | "\(.effective_date) \(.file)"]
    == ["2026-11-26 dtpp-ne-2.bin", "2026-11-26 dtpp-sc-5.bin",
        "2026-12-24 dtpp-ne-2a.bin", "2026-12-24 dtpp-ne-2b.bin", "2026-12-24 dtpp-sc-5.bin", "2026-12-24 dtpp-sw-1.bin"]' \
    "the rolling manifest lists every marked pack of both editions, and nothing else"
expect_json "$manifest" 'all(.entries[] | select(.authority == "faa_dtpp_volume");
    .storage == "release_only" and (.ipfs_cid | startswith("bafk")) and (.title | length) > 0 and (.states | length) > 0
    and .effective_from_utc == "\(.effective_date)T09:01:00Z")' \
    "each volume entry carries storage, CID, title, states and its window"
expect_json "$manifest" '.entries[] | select(.authority == "faa_dtpp") | (has("title") | not) and .file == "dtpp_plates.bin"' \
    "the legacy sample pack stays listed, unchanged"
expect_json "$scratch/work/cycles.json" '.editions.faa_dtpp_volume.current.site_path == null' "volume packs stay off the static site"
if compgen -G "$site/cycles/*/dtpp-*.bin" >/dev/null; then fail "no volume pack may be staged on the site"; fi

# --- 8. IPNS: volumes follow the faa_dtpp name ----------------------------------------------
provider="$scratch/provider"
mkdir -p "$provider"
exec 3< <(exec python3 "$root/scripts/testing/fake_ipfs.py" "$provider")
fake_pid=$!
read -r port <&3 || fail "fake IPFS provider did not start"
base="http://127.0.0.1:$port"
curl -fsS -X POST "$base/api/v0/key/gen?arg=flightbag-faa_dtpp" >/dev/null
jq '{schema_version, disclaimer, ipfs: null, entries: [.entries[] | select(.authority == "faa_dtpp_volume")][:1]}' "$manifest" >"$scratch/stale.json"
ipns() {
    env IPFS_KUBO_RPC_URL="$base" IPNS_STATE_DIR="$scratch/ipns-state-$1" "$root/scripts/ipns-publish.sh" "${@:2}" \
        >"$scratch/names.json" 2>"$scratch/run.log" || { show; fail "ipns-publish.sh exited non-zero"; }
}
ipns one "$manifest"
expect_json "$scratch/names.json" 'keys == ["faa_dtpp"]' "the volumes are published under the faa_dtpp name, not a name of their own"
grep -q 'faa_dtpp_volume' "$scratch/run.log" && { show; fail "no product may be looked up for the volume authority"; }
curl -fsS "$base/ipfs/$(cat "$scratch/ipns-state-one/faa_dtpp.cid")" >"$scratch/product.json"
expect_json "$scratch/product.json" '([.entries[].authority] | unique) == ["faa_dtpp", "faa_dtpp_volume"]
    and ([.entries[] | select(.authority == "faa_dtpp_volume")] | length) == 6' \
    "the faa_dtpp product lists the sample pack and every volume"
# The first manifest listing either authority supplies the whole product: never a mix.
ipns two "$scratch/stale.json" "$manifest"
curl -fsS "$base/ipfs/$(cat "$scratch/ipns-state-two/faa_dtpp.cid")" >"$scratch/product.json"
expect_json "$scratch/product.json" '[.entries[].file] == ["dtpp-ne-2.bin"]' "a product never mixes entries of two manifests"

# --- 9. Seed: every pack is pushed as a CAR and pinned by name; nothing is fetched from us ---
command -v "${IPFS_BIN:-ipfs}" >/dev/null || fail "the seed guard needs Kubo (scripts/install-kubo.sh)"
psa="$base/psa"
touch "$provider/knobs/psa-remote-node"
for name in flightbag-airac-dtpp-volumes-2026-10-29 flightbag-airac-dtpp-volumes-2026-11-26 flightbag-airac-chart-sets-2026-09-03 flightbag-airac-2026-10-29; do
    id="$(jq -cn --arg n "$name" '{cid: "bafy-\($n)", name: $n, origins: ["/ip4/192.0.2.1/tcp/4001"]}' \
        | curl -fsS -X POST -H "Authorization: Bearer test-token" --data-binary @- "$psa/pins" | jq -r '.requestid')"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins/$id" >/dev/null
done
rm "$provider/knobs/psa-remote-node"
# No Kubo RPC: the seed must not need a node of its own, nor offer one to the service.
seed_env=(IPFS_RPC_IMPORT_URL="$base" IPFS_PIN_SERVICE_URL="$psa" IPFS_PIN_SERVICE_TOKEN=test-token IPFS_PIN_POLL_S=0)
packs="$(jq -r '.files[].file' "$upc/$marker")"
pack_count="$(grep -c . <<<"$packs")"
[ "$pack_count" -gt 1 ] || fail "the seed guard needs an edition of several packs"
imports() { grep -c "^POST /api/v0/dag/import" "$provider/requests" || true; }

touch "$provider/knobs/import-unauthorized"
if run_volumes "$now" "${seed_env[@]}" seed 2026-12-24; then fail "a refused token must fail the seed"; fi
rm "$provider/knobs/import-unauthorized"
grep -q 'refused the token' "$scratch/run.log" || { show; fail "a refused token must be named"; }
[ "$(imports)" = 1 ] || fail "after a refused token no further pack may be sent"

touch "$provider/knobs/import-fails"
if run_volumes "$now" "${seed_env[@]}" seed 2026-12-24; then fail "a failed import must fail the seed"; fi
rm "$provider/knobs/import-fails"
[ "$(imports)" = "$((1 + pack_count))" ] || fail "a failed import must not stop the other packs"
grep -q "does not hold $pack_count pack(s)" "$scratch/run.log" || { show; fail "the seed must count the packs it could not place"; }

touch "$provider/knobs/psa-stuck"
if run_volumes "$now" "${seed_env[@]}" IPFS_PIN_TIMEOUT_S=1 seed 2026-12-24; then fail "a seed that leaves a pin queued must fail"; fi
rm "$provider/knobs/psa-stuck"
grep -q 'psa unpin' "$provider/log" && fail "a failed seed must remove nothing"

: >"$provider/log"
if run_volumes "$now" "${seed_env[@]}" SEED_FILE=dtpp-xx-9.bin seed 2026-12-24; then fail "SEED_FILE must name a pack of the edition"; fi
before="$(imports)"
run_volumes "$now" "${seed_env[@]}" SEED_FILE="$(head -n 1 <<<"$packs")" seed 2026-12-24 || { show; grep -q 'pin-roots=false is not supported' "$scratch/run.log" && fail "Filebase refuses pin-roots=false: the import must pin its roots"; fail "seeding one pack failed"; }
grep -q 'holds every pack asked for' "$scratch/run.log" || { show; fail "a one-pack seed must say what it covered"; }
[ "$(imports)" = "$((before + 1))" ] || fail "a one-pack seed must send exactly that pack"
unlisted="$(sed -n 2p <<<"$packs")"
touch "$provider/knobs/import-unlisted"
run_volumes "$now" "${seed_env[@]}" IPFS_PIN_TIMEOUT_S=1 SEED_FILE="$unlisted" seed 2026-12-24 || { show; fail "an import the service does not list must fall back to a named pin"; }
rm "$provider/knobs/import-unlisted"
grep -q 'lists no pin for the import' "$scratch/run.log" || { show; fail "an unlisted import pin must be reported"; }
grep -qx "psa pin flightbag-airac-dtpp-volumes-2026-12-24/$unlisted $(jq -r '.cid' "$upc/$unlisted.cid.json")" "$provider/log" \
    || { cat "$provider/log" >&2; fail "an unlisted import must get a named pin"; }
run_volumes "$now" "${seed_env[@]}" seed 2026-12-24 || { show; fail "seeding failed"; }
grep -q 'the pinning service holds every pack' "$scratch/run.log" || { show; fail "the seed must confirm every pack"; }
while IFS= read -r pack; do
    cid="$(jq -r '.cid' "$upc/$pack.cid.json")"
    grep -qx "rpc import $cid" "$provider/log" || { cat "$provider/log" >&2; fail "$pack must arrive as a CAR whose root is its listed CID"; }
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$cid&status=pinned" \
        | jq -e --arg n "flightbag-airac-dtpp-volumes-2026-12-24/$pack" '.count == 1 and .results[0].pin.name == $n' >/dev/null \
        || fail "$pack must be pinned exactly once, under its own name, so retention can remove it"
    [ "$pack" = "$unlisted" ] || grep -qx "psa replace $cid $cid -> flightbag-airac-dtpp-volumes-2026-12-24/$pack $cid" "$provider/log" \
        || { cat "$provider/log" >&2; fail "$pack's import pin must be renamed, not joined by a second pin"; }
done <<<"$packs"
grep -q '^kubo \|origins' "$provider/log" && { cat "$provider/log" >&2; fail "the seed must not serve the packs from a node"; }
# Pins of 2026-12-24 left unfinished by the stuck-pin run above are dropped before their import.
[ "$(grep 'psa unpin' "$provider/log" | grep -vc ' flightbag-airac-dtpp-volumes-2026-12-24/')" = 1 ] \
    || { cat "$provider/log" >&2; fail "exactly one expired pin of this command must go"; }
grep -q 'dropping the unfinished pin' "$scratch/run.log" || { show; fail "a pin left queued by an earlier run must be dropped before the import"; }
grep -q 'psa unpin flightbag-airac-dtpp-volumes-2026-10-29 ' "$provider/log" || { cat "$provider/log" >&2; fail "the expired seed pin must go"; }

before="$(imports)"
run_volumes "$now" "${seed_env[@]}" seed 2026-12-24 || { show; fail "reseeding failed"; }
[ "$(imports)" = "$before" ] || fail "a rerun must not send packs the service holds"

first="$(head -n 1 <<<"$packs")"
cp "$upc/$first" "$scratch/pack.bak"
printf 'tampered' >>"$upc/$first"
if run_volumes "$now" "${seed_env[@]}" seed 2026-12-24; then fail "a pack that differs from its CID record must fail the seed"; fi
grep -q "$first does not match" "$scratch/run.log" || { show; fail "the mismatching pack must be named"; }
\cp -f "$scratch/pack.bak" "$upc/$first"

# Without a name, an import's pin keeps the name Filebase gives it, the bare CID, for a caller
# whose retention matches pins by CID.
printf 'unnamed import' >"$scratch/unnamed.bin"
unnamed="$("$real_bin" ipfs-cid "$scratch/unnamed.bin" | jq -r '.[0].cid')"
: >"$provider/log"
env "${seed_env[@]}" bash -c 'set -euo pipefail; log() { echo "==> $*" >&2; }; warn() { echo "warning: $*" >&2; }
    source "$1/scripts/ipfs-pin.sh"; source "$1/scripts/ipfs-car.sh"; ipfs_car_push "$2" "$3"' _ "$root" "$scratch/unnamed.bin" "$unnamed" \
    2>"$scratch/run.log" || { show; fail "ipfs_car_push without a name failed"; }
grep -q '==> IPFS: imported {"Cid":{"/":"'"$unnamed"'"}' "$scratch/run.log" || { show; fail "an import must log the Root the service reports"; }
grep -q 'psa replace' "$provider/log" && { cat "$provider/log" >&2; fail "an unnamed import's pin must keep the service's name"; }
curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$unnamed&status=pinned" \
    | jq -e --arg c "$unnamed" '.count == 1 and .results[0].pin.name == $c' >/dev/null \
    || fail "an unnamed import must be pinned once, under its bare CID"

# Once 2026-12-24 has expired, retention removes every pin the seed made for it, renamed
# import pins included, and leaves no pin of its packs behind.
: >"$provider/log"
run_volumes "2027-02-01T12:00:00Z" "${seed_env[@]}" seed 2026-12-24 || { show; fail "seeding after expiry failed"; }
grep -q "already holds $first ($(jq -r '.cid' "$upc/$first.cid.json")) as \[\"flightbag-airac-dtpp-volumes-2026-12-24/$first\"\]" "$scratch/run.log" \
    || { show; fail "a held pack must be logged with the names of its pins"; }
while IFS= read -r pack; do
    cid="$(jq -r '.cid' "$upc/$pack.cid.json")"
    grep -qx "psa unpin flightbag-airac-dtpp-volumes-2026-12-24/$pack $cid" "$provider/log" \
        || { cat "$provider/log" >&2; fail "$pack's pin must be removed once its edition expires"; }
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$cid&status=queued,pinning,pinned,failed" | jq -e '.count == 0' >/dev/null \
        || fail "no pin of $pack may outlive its edition"
done <<<"$packs"

run_volumes "$now" SEED_ONLY=true DTPP_DATE=2026-12-24 pending || { show; fail "seed-only planning failed"; }
grep -qx 'editions=' "$scratch/output" && grep -qx 'seed=2026-12-24' "$scratch/output" \
    || { show; fail "seed-only must seed the listed edition and build nothing"; }
if run_volumes "$now" SEED_ONLY=true DTPP_DATE=2027-01-21 pending; then fail "seed-only must refuse an edition that is not listed"; fi

# --- 10. Alarm: 2026-12-24T09:01Z is the upcoming effective time; the window opens 7 days before.
rm "$upc/$marker"
run_volumes "2026-12-17T09:00:59Z" alarm || { show; fail "the alarm must stay quiet before its window"; }
if run_volumes "2026-12-17T09:01:00Z" alarm; then fail "the alarm must fire inside its window"; fi
grep -q '::error::d-TPP volumes 2026-12-24' "$scratch/run.log" || { show; fail "the alarm must name the edition"; }
run_volumes "2026-12-17T09:01:00Z" ALARM_DAYS=3 alarm || { show; fail "ALARM_DAYS must move the window"; }
touch "$upc/$marker"
run_volumes "2026-12-20T00:00:00Z" alarm || { show; fail "the alarm must stay quiet once the edition is listed"; }
rm "$cur/$marker"
if run_volumes "$now" alarm; then fail "the alarm must fire for an effective edition that is not listed"; fi

echo "d-TPP volume checks passed"
