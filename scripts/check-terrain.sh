#!/usr/bin/env bash
# Guards the terrain workflow and `publish-terrain.sh` without network access: a fake `gh`
# (Releases as directories), a small upstream planet on disk (`scripts/testing/terrain_fixture.py`),
# the real `flightbag terrain-plan|terrain-build|manifest`, and a fake Kubo and pinning service
# (`scripts/testing/fake_ipfs.py`). Covers what decides whether clients get complete, pinned,
# single-posting terrain: the packs and their order of upload, resuming, the time budget, the
# per-file limit, refusing a posting that changed under an unfinished edition, the seed and its
# retention, the edition publisher listing exactly the newest complete edition, and the alarm.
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
workflow="$root/.github/workflows/terrain.yml"
[ -f "$workflow" ] || fail "terrain workflow missing"
grep -q '^  schedule:' "$workflow" || fail "the terrain workflow lost its schedule trigger"
grep -q '^  workflow_dispatch:' "$workflow" || fail "the terrain workflow must be dispatchable"
grep -q 'group: "flightbag-terrain"' "$workflow" || fail "terrain runs need their own concurrency group"
if grep -Eq 'group: "flightbag-(airac-pages|chart-sets|tile-charts|dtpp-volumes)"' "$workflow"; then
    fail "terrain runs must not share another workflow's concurrency group"
fi
grep -q 'scripts/publish-terrain.sh alarm' "$workflow" || fail "the terrain alarm must run"
grep -q 'gh workflow run airac-pages.yml' "$workflow" || fail "a pinned edition must trigger the publisher"
grep -q 'IPFS_PIN_SERVICE_TOKEN: ${{ secrets.FILEBASE_API_TOKEN }}' "$workflow" || fail "the seed must use the Filebase token"
grep -q 'IPFS_RPC_IMPORT_URL: https://rpc.filebase.io' "$workflow" || fail "the seed must push CARs to Filebase's RPC"
if grep -q 'IPNS_KEY' "$workflow"; then fail "the terrain workflow must never see an IPNS key"; fi
# A daily run with nothing pending builds no CLI: `posted` answers before the build, which
# with everything else that needs the CLI waits on it.
plan_job="$(sed -n '/^  plan:/,/^  build:/p' "$workflow")"
grep -n 'publish-terrain.sh posted\|cargo build' <<<"$plan_job" | head -n 1 | grep -q 'posted' \
    || fail "the plan job must ask whether the posting is pinned before building the CLI"
for step in 'dtolnay/rust-toolchain' 'Swatinem/rust-cache' 'name: Build flightbag CLI' 'name: Plan the posting'; do
    # The step's own `if`: its next line, past an `id`, before the next step starts.
    awk -v s="$step" 'index($0, s) { on = 1; next } on && /^ *id:/ { next } on { print; exit }' <<<"$plan_job" \
        | grep -qF "if: steps.posted.outputs.pinned != 'true'" \
        || fail "'$step' must be skipped when the posting is pinned"
done
grep -qF "seed: \${{ steps.pending.outputs.seed || steps.posted.outputs.seed }}" <<<"$plan_job" \
    || fail "a pinned posting must still name the edition to seed, for retention"
[ "$(grep -B2 -F 'name: flightbag-cli' <<<"$plan_job" | grep -cF "if: steps.pending.outputs.edition != ''")" -eq 1 ] \
    || fail "the CLI artifact exists only when an edition is pending"
if sed -n '/^  alarm:/,$p' "$workflow" | grep -q 'flightbag-cli\|FLIGHTBAG_BIN'; then
    fail "the alarm runs every day and must not need the CLI"
fi
if grep -Eq 'gh release|terrain-build|terrain-plan' "$workflow"; then
    fail "terrain build and Release logic belongs in scripts/publish-terrain.sh, not the YAML"
fi
grep -q -- '--prerelease --latest=false' "$root/scripts/publish-terrain.sh" \
    || fail "a terrain Release must never become releases/latest"
for script in publish-editions.sh publish-terrain.sh; do
    [ "$(wc -l <"$root/scripts/$script")" -le 500 ] || fail "scripts/$script outgrew 500 lines; split it"
done

# shellcheck source=scripts/testing/publisher-fakes.sh
source "$root/scripts/testing/publisher-fakes.sh"

show() { cat "$scratch/run.log" >&2 || true; }

# --- 2. Upstream on disk -------------------------------------------------------------------
# post_planet <variant> <YYYYMMDD>: a posting whose tiles carry <variant>, last modified on that day.
planet="$scratch/upstream/planet.pmtiles"
post_planet() {
    mkdir -p "$(dirname "$planet")"
    python3 "$root/scripts/testing/terrain_fixture.py" "$planet" "$1"
    touch -t "${2}1200" "$planet"
}
echo '[{"name": "fixture", "license": "CC0"}]' >"$scratch/attribution.json"
run_terrain() {
    local settings=() args=()
    for a in "$@"; do
        case "$a" in *=*) settings+=("$a") ;; *) args+=("$a") ;; esac
    done
    : >"$FAKE_LOG"
    : >"$scratch/run.log"
    # `build` and `seed` run as the workflow runs them with one shard: the shard, then the
    # fan-in job, which runs even when the shard failed.
    case "${args[0]}" in
        build | seed)
            local shard=0
            terrain_step "${args[@]}" || shard=1
            terrain_step "finish-${args[0]}" "${args[@]:1}" || return 1
            return "$shard"
            ;;
        *) terrain_step "${args[@]}" ;;
    esac
}
# run_shard <command> <date> [K=V...]: one command alone, as one matrix job runs it.
run_shard() {
    local settings=() args=()
    for a in "$@"; do
        case "$a" in *=*) settings+=("$a") ;; *) args+=("$a") ;; esac
    done
    : >"$FAKE_LOG"
    : >"$scratch/run.log"
    terrain_step "${args[@]}"
}
terrain_step() {
    env FLIGHTBAG_BIN="$real_bin" GH_BIN="$scratch/gh.sh" REPO_SLUG="example/flightbag" \
        WORK_DIR="$scratch/terrain-work" TERRAIN_SOURCE_URL="$planet" \
        TERRAIN_ATTRIBUTION_URL="file://$scratch/attribution.json" \
        ${settings[@]+"${settings[@]}"} "$root/scripts/publish-terrain.sh" "$@" >>"$scratch/run.log" 2>&1
}
rm -rf "$FAKE_GH_ROOT"
mkdir -p "$FAKE_GH_ROOT"
post_planet a 20260911
rel="$FAKE_GH_ROOT/terrain-2026-09-11"
packs=(dem-world.pmtiles dem-z4-8-4.pmtiles dem-z4-4-6.pmtiles)

# --- 3. Pending and the time budget --------------------------------------------------------
run_terrain pending || { show; fail "pending failed"; }
grep -qx 'edition=2026-09-11' "$scratch/run.log" || { show; fail "the posting's day must name the edition"; }
grep -qx 'seed=2026-09-11' "$scratch/run.log" || { show; fail "pending must name the posting to seed"; }
run_terrain FLIGHTBAG_BIN=/nonexistent posted || { show; fail "posted must need no CLI"; }
grep -qx 'seed=2026-09-11' "$scratch/run.log" && grep -qx 'pinned=false' "$scratch/run.log" \
    || { show; fail "posted must name the posting's day, not pinned yet"; }
run_terrain TERRAIN_BUDGET_S=0 build 2026-09-11 || { show; fail "a build out of time must end cleanly"; }
[ -e "$rel/.prerelease" ] || fail "a terrain Release must be a prerelease"
for f in terrain-plan.json terrain-attribution.json; do [ -f "$rel/$f" ] || fail "$f must be on the Release"; done
if compgen -G "$rel/dem-*" >/dev/null || [ -e "$rel/terrain-edition.json" ]; then
    fail "a build out of time must start no pack"
fi
if run_terrain build 2026-09-12; then fail "a build of a date upstream does not post must fail"; fi

# --- 4. Build: every pack with its companions, each record after its pack, marker last ------
run_terrain build 2026-09-11 || { show; fail "the build failed"; }
for f in "${packs[@]}"; do
    for c in "$f" "$f.sha256" "$f.cid.json"; do [ -f "$rel/$c" ] || fail "$c missing from the Release"; done
    slug="${f#dem-}"
    slug="${slug%.pmtiles}"
    pack_line="$(grep -n "^upload terrain-2026-09-11 $f\$" "$FAKE_LOG" | cut -d: -f1)"
    record_line="$(grep -n "^upload terrain-2026-09-11 terrain.$slug.json\$" "$FAKE_LOG" | cut -d: -f1)"
    [ -n "$pack_line" ] && [ -n "$record_line" ] && [ "$pack_line" -lt "$record_line" ] \
        || { cat "$FAKE_LOG" >&2; fail "the record of $f must follow its pack"; }
done
[ "$(tail -n 1 "$FAKE_LOG")" = "upload terrain-2026-09-11 terrain-edition.json" ] \
    || { cat "$FAKE_LOG" >&2; fail "the edition marker must be uploaded last"; }
expect_json "$rel/terrain-edition.json" '[.files[].file] == ["dem-world.pmtiles", "dem-z4-4-6.pmtiles", "dem-z4-8-4.pmtiles"]' \
    "the marker names every pack"
expect_json "$rel/terrain.z4-4-6.json" '.authority == "world_terrain_dem_region" and .min_zoom == 8 and .max_zoom == 11
    and .tiles == 5440 and .elevation_check.sampled_tiles > 0 and .elevation_check.max_m <= 9000 and .tile_format == "webp" and .encoding == "terrarium" and .tile_size == 512
    and (.attribution | contains("Mapterhorn")) and .title == "US Southeast, Caribbean & Central America – Northwest"
    and .url == "https://github.com/example/flightbag/releases/download/terrain-2026-09-11/dem-z4-4-6.pmtiles"
    and .effective_until_utc == "2031-09-11T00:00:00Z"' "a regional record describes its pack"
expect_json "$rel/terrain.world.json" '.authority == "world_terrain_dem" and .min_zoom == 0 and .max_zoom == 7 and .tiles == 85' \
    "the global record describes its pack"
for f in "${packs[@]}"; do
    [ "$(jq -r '.sha256_hex' "$rel/terrain.$(basename "${f#dem-}" .pmtiles).json")" = "$(cut -d' ' -f1 "$rel/$f.sha256")" ] \
        || fail "the record of $f must carry its SHA-256"
done
run_terrain build 2026-09-11 || { show; fail "a repeated build failed"; }
grep -q '^upload' "$FAKE_LOG" && { cat "$FAKE_LOG" >&2; fail "a complete edition must not be uploaded again"; }

# --- 5. Resume: only what is missing is copied, and the copy is reproducible ----------------
sha_before="$(cut -d' ' -f1 "$rel/dem-z4-8-4.pmtiles.sha256")"
rm "$rel/terrain.z4-8-4.json" "$rel/terrain-edition.json"
run_terrain build 2026-09-11 || { show; fail "resuming failed"; }
[ "$(grep -c '^upload terrain-2026-09-11 dem-.*\.pmtiles$' "$FAKE_LOG")" = 1 ] \
    || { cat "$FAKE_LOG" >&2; fail "a resumed build must copy only the missing pack"; }
[ "$(cut -d' ' -f1 "$rel/dem-z4-8-4.pmtiles.sha256")" = "$sha_before" ] || fail "a pack must copy to the same bytes"
[ -f "$rel/terrain-edition.json" ] || fail "a resumed build must complete the edition"

# --- 6. A posting that changed under an unfinished edition stops the build -----------------
rm "$rel/terrain.world.json" "$rel/terrain-edition.json"
post_planet b 20260911
if run_terrain build 2026-09-11; then fail "a build must refuse a changed posting"; fi
grep -q 'upstream posting changed' "$scratch/run.log" || { show; fail "the refusal must name the changed posting"; }
[ -e "$rel/terrain.world.json" ] && fail "nothing of the changed posting may be uploaded"
post_planet a 20260911
run_terrain build 2026-09-11 || { show; fail "the build of the original posting failed"; }

# --- 7. The per-file limit -----------------------------------------------------------------
post_planet a 20270301
if run_terrain TERRAIN_MAX_PACK_BYTES=200 build 2027-03-01; then fail "a pack over the limit must fail the build"; fi
compgen -G "$FAKE_GH_ROOT/terrain-2027-03-01/dem-*" >/dev/null && fail "a pack over the limit must not be uploaded"
rm -rf "$FAKE_GH_ROOT/terrain-2027-03-01"
# A pack that does not hold the tiles the plan counted is not uploaded.
cat >"$scratch/short-pack.sh" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_FLIGHTBAG" "$@"
if [ "$1" = terrain-build ]; then
    out="$(sed -n 's/.*--out-dir \([^ ]*\).*/\1/p' <<<"$*")"
    for r in "$out"/terrain.*.json; do jq '.tiles -= 1' "$r" >"$r.tmp" && mv "$r.tmp" "$r"; done
fi
FAKE
chmod +x "$scratch/short-pack.sh"
if run_terrain FLIGHTBAG_BIN="$scratch/short-pack.sh" build 2027-03-01; then fail "a pack short of the planned tiles must fail the build"; fi
compgen -G "$FAKE_GH_ROOT/terrain-2027-03-01/dem-*" >/dev/null && fail "a pack short of the planned tiles must not be uploaded"
rm -rf "$FAKE_GH_ROOT/terrain-2027-03-01"
# Void sentinels and spikes upstream fail the build before anything of the pack is uploaded.
for fault in spike void; do
    post_planet "$fault" 20270301
    if run_terrain build 2027-03-01; then fail "a $fault tile upstream must fail the build"; fi
    grep -q 'holds elevations' "$scratch/run.log" || { show; fail "the $fault failure must name the elevations"; }
    [ -e "$FAKE_GH_ROOT/terrain-2027-03-01/terrain-edition.json" ] && fail "an edition with a $fault tile must not be completed"
    rm -rf "$FAKE_GH_ROOT/terrain-2027-03-01"
done
# Packs copied from two postings never form an edition: the z7/z8 seam must match.
post_planet a 20260911
rm "$rel/terrain-edition.json"
jq '.upstream.etag = "\"other\""' "$rel/terrain.world.json" >"$scratch/r" && \cp -f "$scratch/r" "$rel/terrain.world.json"
if run_terrain build 2026-09-11; then fail "an edition of packs from two postings must not be completed"; fi
grep -q 'more than one posting' "$scratch/run.log" || { show; fail "the refusal must name the mixed postings"; }
rm "$rel/terrain.world.json"
run_terrain build 2026-09-11 || { show; fail "rebuilding the world pack failed"; }

# --- 8. Seed: every pack is pushed as a CAR; the edition is listable once the service holds all
command -v "${IPFS_BIN:-ipfs}" >/dev/null || fail "the seed guard needs Kubo (scripts/install-kubo.sh)"
provider="$scratch/provider"
mkdir -p "$provider"
exec 3< <(exec python3 "$root/scripts/testing/fake_ipfs.py" "$provider")
fake_pid=$!
read -r port <&3 || fail "fake IPFS provider did not start"
base="http://127.0.0.1:$port"
psa="$base/psa"
# Pins of an older terrain edition: by this command's name (one superseded, one still listed
# live, one of an unchanged pack whose CID this edition shares), as a CAR import names them
# (one superseded, one still listed live), and pins of other commands.
touch "$provider/knobs/psa-remote-node"
shared_cid="$(jq -r '.ipfs_cid' "$rel/terrain.z4-8-4.json")"
for pin in flightbag-terrain-2025-01-01/dem-world.pmtiles=bafy-old-world flightbag-terrain-2025-01-01/dem-z4-4-6.pmtiles=bafy-old-listed \
    "flightbag-terrain-2025-01-01/dem-z4-8-4.pmtiles=$shared_cid" bafy-old-import=bafy-old-import bafy-old-import-listed=bafy-old-import-listed \
    flightbag-airac-2025-01-01=bafy-airac other-product=bafy-other flightbag-ipns/2025-01-01/dem-world.pmtiles=bafy-old-import; do
    id="$(jq -cn --arg n "${pin%%=*}" --arg c "${pin#*=}" '{cid: $c, name: $n, origins: ["/ip4/192.0.2.1/tcp/4001"]}' \
        | curl -fsS -X POST -H "Authorization: Bearer test-token" --data-binary @- "$psa/pins" | jq -r '.requestid')"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins/$id" >/dev/null
done
rm "$provider/knobs/psa-remote-node"
# A newer edition (built, not yet listed) whose pack is pinned: retention must never reach it.
touch "$provider/knobs/psa-remote-node"
curl -fsS -X POST -H "Authorization: Bearer test-token" --data-binary '{"cid": "bafy-new-import", "name": "bafy-new-import", "origins": ["/ip4/192.0.2.1/tcp/4001"]}' "$psa/pins" >/dev/null
rm "$provider/knobs/psa-remote-node"
mkdir -p "$FAKE_GH_ROOT/terrain-2027-03-01"
jq -n '{schema_version: 1, edition: "2027-03-01", files: [{file: "dem-world.pmtiles", ipfs_cid: "bafy-new-import"}]}' \
    >"$FAKE_GH_ROOT/terrain-2027-03-01/terrain-edition.json"
older="$FAKE_GH_ROOT/terrain-2025-01-01"
mkdir -p "$older"
jq -n --arg s "$shared_cid" '{schema_version: 1, edition: "2025-01-01", files: [
    {file: "dem-world.pmtiles", ipfs_cid: "bafy-old-import"}, {file: "dem-z4-4-6.pmtiles", ipfs_cid: "bafy-old-import-listed"},
    {file: "dem-z4-8-4.pmtiles", ipfs_cid: $s}]}' >"$older/terrain-edition.json"
mkdir -p "$scratch/live"
jq -n '{entries: [{ipfs_cid: "bafy-old-listed"}, {ipfs_cid: "bafy-old-import-listed"}]}' >"$scratch/live/manifest.json"
seed_env=(IPFS_RPC_IMPORT_URL="$base" IPFS_PIN_SERVICE_URL="$psa" IPFS_PIN_SERVICE_TOKEN=test-token IPFS_PIN_POLL_S=0
    LIVE_MANIFEST_URL="file://$scratch/live/manifest.json")
imports() { grep -c "^POST /api/v0/dag/import" "$provider/requests" || true; }

touch "$provider/knobs/import-unauthorized"
if run_terrain "${seed_env[@]}" seed 2026-09-11; then fail "a refused token must fail the seed"; fi
rm "$provider/knobs/import-unauthorized"
grep -q 'refused the token; nothing more is sent' "$scratch/run.log" || { show; fail "a refused token must stop the seed"; }
[ "$(imports)" = 1 ] || fail "after a refused token no further pack may be sent"
# Imported but not listed as pinned (yet): the run fails, and the next one checks again.
touch "$provider/knobs/psa-stuck"
if run_terrain "${seed_env[@]}" IPFS_PIN_TIMEOUT_S=1 seed 2026-09-11; then fail "a seed that leaves a pack unpinned must fail"; fi
rm "$provider/knobs/psa-stuck"
grep -q 'the next run checks again' "$scratch/run.log" || { show; fail "an unconfirmed pack must be left to the next run"; }
[ -e "$rel/terrain-pinned.json" ] && fail "an edition the service does not hold in full must not be marked pinned"
# Only the seed's own unfinished pins of this edition may be replaced (by `ipfs_car_push`).
retired() { grep 'psa unpin' "$provider/log" | grep -v ' flightbag-terrain-2026-09-11/' || true; }
[ -z "$(retired)" ] || { cat "$provider/log" >&2; fail "a failed seed must remove nothing"; }
# The time budget stops a run between packs; the next run carries on.
before="$(imports)"
if run_terrain "${seed_env[@]}" TERRAIN_BUDGET_S=0 seed 2026-09-11; then fail "a seed cut short must not succeed"; fi
grep -q 'time budget spent' "$scratch/run.log" || { show; fail "a seed cut short must say so"; }
[ "$(imports)" = "$before" ] || fail "a spent budget must start no further pack"
# A pack on the Release that differs from the edition marker is never sent.
\cp -f "$rel/dem-world.pmtiles" "$scratch/world.keep"
printf 'tampered' >>"$rel/dem-world.pmtiles"
if run_terrain "${seed_env[@]}" seed 2026-09-11; then fail "a pack differing from the edition marker must fail the seed"; fi
grep -q 'dem-world.pmtiles on terrain-2026-09-11 does not match the edition marker' "$scratch/run.log" \
    || { show; fail "the seed must name the pack that differs"; }
[ "$(imports)" = "$before" ] || fail "a pack differing from the edition marker must not be sent"
\cp -f "$scratch/world.keep" "$rel/dem-world.pmtiles"

run_terrain "${seed_env[@]}" LIVE_MANIFEST_URL="file://$scratch/live/missing.json" seed 2026-09-11 \
    || { show; cat "$provider/log" >&2; fail "seeding failed"; }
[ -z "$(retired)" ] || { cat "$provider/log" >&2; fail "no pin may go while the live manifest is unreadable"; }
for f in dem-world.pmtiles dem-z4-4-6.pmtiles; do
    cid="$(jq -r --arg f "$f" '.files[] | select(.file == $f) | .ipfs_cid' "$rel/terrain-edition.json")"
    grep -qx "rpc import $cid" "$provider/log" || { cat "$provider/log" >&2; fail "$f must arrive as a CAR whose root is its listed CID"; }
done
for f in dem-world.pmtiles dem-z4-4-6.pmtiles; do
    cid="$(jq -r --arg f "$f" '.files[] | select(.file == $f) | .ipfs_cid' "$rel/terrain-edition.json")"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$cid&status=pinned" \
        | jq -e --arg n "flightbag-terrain-2026-09-11/$f" '[.results[].pin.name] == [$n]' >/dev/null \
        || fail "$f must be pinned once, under this command's name"
done
grep -q "rpc import $shared_cid" "$provider/log" && { cat "$provider/log" >&2; fail "a pack the service already holds must not be sent again"; }
grep -q '^kubo \|origins' "$provider/log" && { cat "$provider/log" >&2; fail "the seed must not serve the packs from a node"; }
expect_json "$rel/terrain-pinned.json" '(.cids | length) == 3' "the pinned marker names every pack"

: >"$provider/log"
run_terrain "${seed_env[@]}" seed 2026-09-11 || { show; cat "$provider/log" >&2; fail "seeding failed"; }
[ "$(grep -c 'psa unpin' "$provider/log")" = 2 ] || { cat "$provider/log" >&2; fail "exactly the two superseded pins must go"; }
grep -q 'psa unpin flightbag-terrain-2025-01-01/dem-world.pmtiles ' "$provider/log" \
    || { cat "$provider/log" >&2; fail "a superseded pin of this command's name must go"; }
grep -q 'psa unpin bafy-old-import bafy-old-import$' "$provider/log" \
    || { cat "$provider/log" >&2; fail "a superseded pack's import pin must go by CID"; }
grep -q 'psa unpin flightbag-ipns/' "$provider/log" \
    && { cat "$provider/log" >&2; fail "the IPNS product's pin of a superseded pack is not the seed's to remove"; }
: >"$provider/log"
before="$(imports)"
run_terrain "${seed_env[@]}" FAKE_DOWNLOAD_LOG="$scratch/downloads" seed 2026-09-11 || { show; fail "a repeated seed failed"; }
[ "$(imports)" = "$before" ] || fail "a held pack must not be sent again"
grep -q ' dem-' "$scratch/downloads" && { cat "$scratch/downloads" >&2; fail "a held pack must not even be downloaded"; }
grep -q 'psa unpin' "$provider/log" && { cat "$provider/log" >&2; fail "a repeated seed has nothing left to remove"; }
grep -q '^upload' "$FAKE_LOG" && { cat "$FAKE_LOG" >&2; fail "a seed of a pinned edition must not upload again"; }
grep -q 'bafy-new-import' "$provider/log" && { cat "$provider/log" >&2; fail "a newer edition's pins must never be removed"; }
rm -rf "$FAKE_GH_ROOT/terrain-2027-03-01"

# --- 8b. Shards: each runner copies and pushes only its packs; the fan-in writes the markers --
# shard_of <plan> <k> <n>: the slugs shard k of n owns.
shard_of() { (source "$root/scripts/terrain.sh" && terrain_shard_slugs "$@"); }
# Shards partition every plan exactly, and differ by less than its largest pack.
jq -n '{packs: [range(125) | {slug: "p\(.)", tile_bytes: ((. * 7919) % 1546776171 + 1000)}]}' >"$scratch/plan-big.json"
for plan in "$scratch/plan-big.json" "$scratch/terrain-work/terrain/plan.json"; do
    for n in 1 2 3 8; do
        : >"$scratch/shards"
        for k in $(seq 0 $((n - 1))); do
            shard_of "$plan" "$k" "$n" | jq -R --argjson k "$k" '{k: $k, slug: .}' >>"$scratch/shards"
        done
        jq -s --slurpfile plan "$plan" '(map(.slug) | sort) == ($plan[0].packs | map(.slug) | sort)' "$scratch/shards" \
            | grep -qx true || fail "the $n shards of $(basename "$plan") must hold every pack exactly once"
        jq -s --slurpfile plan "$plan" '($plan[0].packs | map({(.slug): .tile_bytes}) | add) as $b
            | (group_by(.k) | map(map($b[.slug]) | add)) as $sums
            | (length > 0) and ($sums | length) == ([.[].k] | unique | length)
            and ($sums | max) - ($sums | min) <= ($plan[0].packs | map(.tile_bytes) | max)' "$scratch/shards" \
            | grep -qx true || fail "the $n shards of $(basename "$plan") must differ by less than one pack"
    done
done
# Largest first, each to the lightest shard: these packs split into equal shards of bytes.
jq -n '{packs: ([900, 500, 400, 300, 200, 200, 100, 100, 100, 100, 50, 50] | to_entries
    | map({slug: "q\(.key)", tile_bytes: .value}))}' >"$scratch/plan-skew.json"
for n in 2 3; do
    sums="$(for k in $(seq 0 $((n - 1))); do
        shard_of "$scratch/plan-skew.json" "$k" "$n" | jq -R . | jq -s --slurpfile plan "$scratch/plan-skew.json" \
            '. as $mine | [$plan[0].packs[] | select(.slug as $s | $mine | index($s)) | .tile_bytes] | add'
    done | sort -u)"
    [ "$sums" = "$((3000 / n))" ] || fail "$n shards of the skewed plan must hold equal bytes, not $(echo $sums)"
done
if run_shard TERRAIN_SHARD=2 TERRAIN_SHARDS=2 pending; then
    fail "a shard number past the shard count must be refused"
fi

# Two shards rebuild the edition from scratch: neither writes a marker, the fan-in does.
cp -R "$rel" "$scratch/whole"
rm -rf "$rel"
shard_plan="$scratch/terrain-work/terrain/plan.json"
cp "$shard_plan" "$scratch/shard-plan.json"
run_shard TERRAIN_PLAN="$scratch/shard-plan.json" open 2026-09-11 || { show; fail "opening the edition failed"; }
grep -qx 'create terrain-2026-09-11' "$FAKE_LOG" || { cat "$FAKE_LOG" >&2; fail "open must create the edition's Release"; }
for k in 0 1; do
    run_shard TERRAIN_PLAN="$scratch/shard-plan.json" TERRAIN_SHARD="$k" TERRAIN_SHARDS=2 build 2026-09-11 \
        || { show; fail "shard $k of the build failed"; }
    grep -Eq 'terrain-edition.json|^create|terrain-plan.json' "$FAKE_LOG" \
        && { cat "$FAKE_LOG" >&2; fail "a build shard must write neither the Release, its plan nor the edition marker"; }
    shard_of "$scratch/shard-plan.json" "$k" 2 | sed 's/.*/terrain.&.json/' | sort >"$scratch/want"
    sed -n 's/^upload terrain-2026-09-11 \(terrain\.[^ ]*\.json\).*/\1/p' "$FAKE_LOG" | sort >"$scratch/got"
    cmp -s "$scratch/want" "$scratch/got" || { cat "$FAKE_LOG" >&2; fail "build shard $k must upload exactly its own packs"; }
    if [ "$k" = 0 ]; then
        run_shard TERRAIN_PLAN="$scratch/shard-plan.json" finish-build 2026-09-11 || { show; fail "an early fan-in must end cleanly"; }
        [ -e "$rel/terrain-edition.json" ] && fail "the fan-in must not complete an edition while a shard's packs are missing"
    fi
done
run_shard TERRAIN_PLAN="$scratch/shard-plan.json" finish-build 2026-09-11 || { show; fail "the build fan-in failed"; }
cmp -s "$rel/terrain-edition.json" "$scratch/whole/terrain-edition.json" \
    || fail "sharded and single-runner builds must complete the same edition"

# Two seed shards push only their own packs and leave the pinned marker to the fan-in.
for f in "${packs[@]}"; do
    cid="$(jq -r --arg f "$f" '.files[] | select(.file == $f) | .ipfs_cid' "$rel/terrain-edition.json")"
    curl -fsS -H "Authorization: Bearer test-token" "$psa/pins?cid=$cid&limit=100" | jq -r '.results[].requestid' \
        | while IFS= read -r id; do curl -fsS -X DELETE -H "Authorization: Bearer test-token" "$psa/pins/$id"; done
done
for k in 0 1; do
    : >"$scratch/downloads"
    run_shard "${seed_env[@]}" TERRAIN_PLAN="$scratch/shard-plan.json" TERRAIN_SHARD="$k" TERRAIN_SHARDS=2 \
        FAKE_DOWNLOAD_LOG="$scratch/downloads" seed 2026-09-11 || { show; fail "shard $k of the seed failed"; }
    grep -q 'terrain-pinned.json' "$FAKE_LOG" && { cat "$FAKE_LOG" >&2; fail "a seed shard must never write the pinned marker"; }
    shard_of "$scratch/shard-plan.json" "$k" 2 | jq -R . | jq -s . >"$scratch/mine.json"
    jq -r --slurpfile m "$scratch/mine.json" '.files[] | select(.slug as $s | $m[0] | index($s)) | .file' \
        "$rel/terrain-edition.json" | sort >"$scratch/want"
    grep -o 'dem-[^ ]*\.pmtiles' "$scratch/downloads" | sort -u >"$scratch/got"
    cmp -s "$scratch/want" "$scratch/got" || { cat "$scratch/downloads" >&2; fail "seed shard $k must push exactly its own packs"; }
done
run_shard "${seed_env[@]}" finish-seed 2026-09-11 || { show; fail "the seed fan-in failed"; }
cmp -s "$rel/terrain-pinned.json" "$scratch/whole/terrain-pinned.json" \
    || fail "the seed fan-in must mark the edition pinned once every shard's packs are held"
rm -rf "$scratch/whole"

# The workflow fans out over the plan's shards and in through one job per marker.
[ "$(grep -c 'shard: ${{ fromJSON(needs.plan.outputs.shards) }}' "$workflow")" = 2 ] \
    || fail "the build and the seed must each run as a matrix over the plan's shards"
[ "$(grep -c 'fail-fast: false' "$workflow")" = 2 ] || fail "a failing shard must not cancel the others"
[ "$(grep -c 'publish-terrain.sh finish-build' "$workflow")" = 1 ] || fail "one job alone writes the edition marker"
[ "$(grep -c 'publish-terrain.sh finish-seed' "$workflow")" = 1 ] || fail "one job alone writes the pinned marker"
for job in build-finish seed-finish; do
    sed -n "/^  $job:/,/^  [a-z-]*:\$/p" "$workflow" | grep -q "if: \${{ !cancelled()" \
        || fail "the $job fan-in must run after a failed shard too"
done
grep -q 'TERRAIN_PLAN="$RUNNER_TEMP/plan/plan.json"' "$workflow" || fail "shards must split the plan job's plan"
sed -n '/^  plan:/,/^  [a-z-]*:$/p' "$workflow" | grep -q 'publish-terrain.sh open "$EDITION"' \
    || fail "the plan job must open the Release before the shards start"

# --- 9. The edition publisher lists exactly the newest complete, pinned edition -------------
collect() {
    rm -rf "$scratch/collected" "$scratch/cycles"
    mkdir -p "$scratch/cycles"
    (
        GH="$scratch/gh.sh"
        log() { echo "==> $*" >&2; }
        warn() { echo "warning: $*" >&2; }
        # shellcheck source=scripts/terrain.sh
        source "$root/scripts/terrain.sh"
        collect_terrain "$scratch/collected"
    ) >"$scratch/run.log" 2>&1
    "$real_bin" manifest --cycles-dir "$scratch/cycles" --url-template 'https://x.invalid/{date}/{file}' \
        --terrain-dir "$scratch/collected" --out "$scratch/manifest.json" >/dev/null
}
newer="$FAKE_GH_ROOT/terrain-2027-03-01"
mkdir -p "$newer"
cp "$rel"/* "$newer/"
for f in "$newer"/terrain.*.json; do jq '.effective_date = "2027-03-01"' "$f" >"$f.tmp" && mv "$f.tmp" "$f"; done
rm "$newer/terrain-pinned.json"
collect
expect_json "$scratch/manifest.json" '[.entries[] | .effective_date] | unique == ["2026-09-11"]' \
    "an edition not pinned in full must not replace the listed one"
cp "$rel/terrain-pinned.json" "$newer/"
collect
expect_json "$scratch/manifest.json" '[.entries[] | .effective_date] | unique == ["2027-03-01"]' \
    "the newest complete, pinned edition replaces the older one"
expect_json "$scratch/manifest.json" '([.entries[].authority] | sort) == ["world_terrain_dem", "world_terrain_dem_region", "world_terrain_dem_region"]
    and all(.entries[]; .storage == "release_only" and (.ipfs_cid | startswith("baf")) and .airac_code == ""
        and .tile_format == "webp" and .encoding == "terrarium" and .tile_size == 512 and (.attribution | length) > 0
        and (.title | length) > 0)' "every terrain entry carries its tier, CID, encoding and attribution"
jq '.ipfs_cid = "bafyother"' "$newer/terrain.z4-4-6.json" >"$scratch/r" && mv "$scratch/r" "$newer/terrain.z4-4-6.json"
collect
expect_json "$scratch/manifest.json" '[.entries[] | .effective_date] | unique == ["2026-09-11"]' \
    "an edition with a record its marker does not name is not listed"
rm -rf "$newer"
grep -q 'collect_terrain "$WORK/terrain"' "$root/scripts/publish-editions.sh" || fail "the edition publisher must collect terrain"
grep -q -- '--terrain-dir "$WORK/terrain"' "$root/scripts/publish-editions.sh" || fail "the rolling manifest must list terrain"

# --- 10. Alarm -----------------------------------------------------------------------------
mv "$rel/terrain-pinned.json" "$scratch/pinned.held"
run_terrain NOW_UTC=2026-09-24T23:59:59Z alarm || { show; fail "the alarm must stay quiet for two weeks"; }
if run_terrain NOW_UTC=2026-09-25T00:00:00Z alarm; then fail "the alarm must fire after two weeks"; fi
grep -q '::error::terrain 2026-09-11' "$scratch/run.log" || { show; fail "the alarm must name the posting"; }
mv "$scratch/pinned.held" "$rel/terrain-pinned.json"
run_terrain FLIGHTBAG_BIN=/nonexistent NOW_UTC=2026-12-01T00:00:00Z alarm \
    || { show; fail "the alarm must stay quiet once the edition is pinned, without the CLI"; }
run_terrain FLIGHTBAG_BIN=/nonexistent posted || { show; fail "posted failed"; }
grep -qx 'pinned=true' "$scratch/run.log" || { show; fail "posted must see the pinned edition"; }
run_terrain pending || { show; fail "pending failed"; }
grep -qx 'edition=' "$scratch/run.log" || { show; fail "a pinned edition is not pending"; }
grep -qx 'seed=2026-09-11' "$scratch/run.log" || { show; fail "a pinned edition is still seeded, for retention"; }
sed -n '/^  seed-finish:/,/^  [a-z-]*:$/p' "$workflow" | grep -q "if: \${{ !cancelled() && needs.plan.result == 'success' }}" \
    || fail "the seed fan-in must also run when nothing is pending, for retention"

# --- 11. A full publisher run lists the edition, and IPNS signing is unaffected --------------
held="$scratch/terrain-release"
rm -rf "$held"
cp -R "$rel" "$held"
reset_world
cp -R "$held" "$rel"
run_publisher "2026-11-01T00:00:00Z" || { show; fail "the edition publisher failed with terrain listed"; }
manifest="$scratch/work/manifest.json"
expect_json "$manifest" '[.entries[] | select(.authority | startswith("world_terrain_dem")) | .file] | sort
    == ["dem-world.pmtiles", "dem-z4-4-6.pmtiles", "dem-z4-8-4.pmtiles"]' "the publisher lists every pack"
expect_json "$manifest" '[.entries[] | select(.authority == "faa_nasr")] | length > 0' "aeronautical editions stay listed"
expect_json "$scratch/work/cycles.json" '.editions.world_terrain_dem.current | .site_path == null
    and (.release_url | endswith("/terrain-2026-09-11/dem-world.pmtiles")) and .effective_from_utc == "2026-09-11T00:00:00Z"' \
    "the index carries the terrain edition with its Release URL and off the static site"
if compgen -G "$site/cycles/*/dem-*" >/dev/null; then fail "no terrain pack may be staged on the site"; fi
curl -fsS -X POST "$base/api/v0/key/gen?arg=flightbag-faa_nasr" >/dev/null
env IPFS_KUBO_RPC_URL="$base" IPNS_STATE_DIR="$scratch/ipns-state" "$root/scripts/ipns-publish.sh" "$manifest" \
    >"$scratch/names.json" 2>"$scratch/run.log" || { show; fail "IPNS publishing must not fail on terrain without a key"; }
expect_json "$scratch/names.json" 'keys == ["faa_nasr"]' "products with a key are still signed while terrain has none"

echo "terrain checks passed"
