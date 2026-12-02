# shellcheck shell=bash
# Offline terrain packs (`dem-<slug>.pmtiles`, authorities `world_terrain_dem` and
# `world_terrain_dem_region`); sourced by `publish-editions.sh` and `publish-terrain.sh`, never
# executed. `publish-terrain.sh` copies one Release `terrain-<date>` per upstream posting: every
# pack with its `.sha256`, `.cid.json` and record `terrain.<slug>.json`, then the edition marker
# naming them all, and once the pinning service holds every pack the pinned marker. The edition
# publisher lists the newest edition carrying both markers, and only that one, so clients never
# see a pack that is not on IPFS or an edition that is not complete.

TERRAIN_TAG_PREFIX="terrain-"
TERRAIN_PLAN_ASSET="terrain-plan.json"
TERRAIN_EDITION_MARKER="terrain-edition.json"
TERRAIN_PINNED_MARKER="terrain-pinned.json"

# Slugs of shard `k` of `n` of the plan at `plan`, one per line. Packs go, largest first (by
# upstream tile bytes, slug breaking ties), to the shard holding the fewest bytes so far, so the
# shards differ by less than one pack; every pack lands in exactly one shard.
terrain_shard_slugs() {
  jq -r --argjson k "$2" --argjson n "$3" '
    reduce (.packs | sort_by(-.tile_bytes, .slug))[] as $p
      ([range($n)] | map({bytes: 0, slugs: []});
       (to_entries | min_by(.value.bytes) | .key) as $i
       | .[$i].bytes += $p.tile_bytes | .[$i].slugs += [$p.slug])
    | .[$k].slugs[]' "$1"
}

# Terrain Release tags, newest first. The asset list is read whole: `grep` closing the pipe
# early would fail it under pipefail.
terrain_tags() {
  local tags
  tags="$("$GH" release list --limit 200 --json tagName --jq '.[].tagName')"
  grep -E "^${TERRAIN_TAG_PREFIX}[0-9]{4}-[0-9]{2}-[0-9]{2}\$" <<<"$tags" | sort -r || true
}

# Fills `out` with the pack records of the newest edition that is complete and pinned. An
# edition whose records do not match its markers is skipped whole: a partial or inconsistent
# terrain edition must not replace a complete one.
collect_terrain() {
  local out="$1" tag assets markers record file named listed
  mkdir -p "$out"
  find "$out" -mindepth 1 -delete
  markers="$out/.markers"
  while IFS= read -r tag; do
    [ -n "$tag" ] || continue
    assets="$("$GH" release view "$tag" --json assets --jq '.assets[].name' 2>/dev/null || true)"
    grep -qxF -- "$TERRAIN_EDITION_MARKER" <<<"$assets" || continue
    grep -qxF -- "$TERRAIN_PINNED_MARKER" <<<"$assets" || continue
    rm -rf "$markers"
    mkdir -p "$markers"
    "$GH" release download "$tag" -p "$TERRAIN_EDITION_MARKER" -p "$TERRAIN_PINNED_MARKER" -D "$markers" --clobber >/dev/null || continue
    if ! jq -e --slurpfile p "$markers/$TERRAIN_PINNED_MARKER" \
      '[.files[].ipfs_cid] - $p[0].cids == []' "$markers/$TERRAIN_EDITION_MARKER" >/dev/null 2>&1; then
      warn "terrain $tag: the pinned marker does not cover every pack; not listed"
      continue
    fi
    "$GH" release download "$tag" -p 'terrain.*.json' -D "$out" --clobber >/dev/null || continue
    named="$(jq -r '.files[] | [.file, .sha256_hex, .ipfs_cid] | @tsv' "$markers/$TERRAIN_EDITION_MARKER")"
    listed=0
    for record in "$out"/terrain.*.json; do
      [ -f "$record" ] || continue
      file="$(jq -r '[.file, .sha256_hex, .ipfs_cid] | @tsv' "$record")"
      if grep -qxF -- "$file" <<<"$named"; then
        listed=$((listed + 1))
      else
        warn "terrain $tag: $(basename "$record") is not the pack its edition marker names; not listed"
        listed=-1
        break
      fi
    done
    rm -rf "$markers"
    if [ "$listed" -eq "$(grep -c . <<<"$named")" ]; then
      log "terrain $tag: listing $listed packs"
      return 0
    fi
    [ "$listed" -lt 0 ] || warn "terrain $tag: $listed records for $(grep -c . <<<"$named") packs; not listed"
    find "$out" -mindepth 1 -delete
  done < <(terrain_tags)
}
