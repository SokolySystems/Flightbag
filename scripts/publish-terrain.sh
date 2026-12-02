#!/usr/bin/env bash
# Publishes the offline terrain packs of the current upstream posting (`scripts/terrain.sh`).
# Every command is idempotent and resumable; a pack is copied, uploaded and pinned on its own,
# so a run that ends early loses at most the pack it was working on:
#
#   pending          prints `edition=<date>` (to $GITHUB_OUTPUT too) when the upstream's
#                    current posting is not yet pinned in full, `edition=` otherwise, and
#                    `seed=<date>` of that posting either way
#   build <date>     copies every pack missing from Release `terrain-<date>` out of the upstream
#                    (`flightbag terrain-build`) and uploads it with its companions and record,
#                    then the edition marker once every pack of the plan is there
#   seed <date>      serves each pack the pinning service lacks from a throwaway node until the
#                    service holds it, uploads the pinned marker once it holds all of them, then
#                    drops this command's pins of older editions the live manifest no longer
#                    lists; run daily, so a superseded edition goes once the publisher drops it
#   alarm            fails when the upstream's posting is ALARM_DAYS old and still not listable
#
# The plan records the upstream ETag, and every read of a build is checked against it: an
# edition never mixes two postings. A posting that changes under an unfinished edition stops
# the build until a maintainer deletes that Release.
#
# Environment:
#   FLIGHTBAG_BIN            flightbag CLI                     (default ./target/release/flightbag)
#   GH_BIN, REPO_SLUG        GitHub CLI and owner/repo         (default gh, $GITHUB_REPOSITORY)
#   WORK_DIR                 scratch directory                 (default dist)
#   TERRAIN_SOURCE_URL       upstream planet                   (default Mapterhorn's planet.pmtiles)
#   TERRAIN_ATTRIBUTION_URL  upstream source list, kept on the Release
#   TERRAIN_MAX_PACK_BYTES   build: largest pack (CLI default otherwise)
#   TERRAIN_BUDGET_S         build/seed: no further pack is started after this many seconds
#                            (default 16200, leaving a 6-hour job time to finish the pack at hand)
#   LIVE_MANIFEST_URL        seed: deployed rolling manifest; without it no pin is removed
#   NOW_UTC                  alarm: instant override YYYY-MM-DDTHH:MM:SSZ
#   ALARM_DAYS               alarm: days a posting may take to be listed (default 14)
#   IPFS_*                   seed: as for `scripts/ipfs-pin.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/terrain.sh
source "$ROOT/scripts/terrain.sh"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
GH="${GH_BIN:-gh}"
WORK="${WORK_DIR:-dist}/terrain"
SOURCE="${TERRAIN_SOURCE_URL:-https://download.mapterhorn.com/planet.pmtiles}"
ATTRIBUTION_URL="${TERRAIN_ATTRIBUTION_URL:-https://download.mapterhorn.com/attribution.json}"
BUDGET_S="${TERRAIN_BUDGET_S:-16200}"
SEED_PIN_PREFIX="flightbag-terrain-"
DRY_RUN=false
export GH_REPO="${REPO_SLUG:-${GITHUB_REPOSITORY:?set REPO_SLUG or GITHUB_REPOSITORY}}"

log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }
# ipfs-pin.sh reports a provider that answers for another CID through `problem`.
problem() {
  shift
  echo "error: $*" >&2
}
die() {
  echo "error: $*" >&2
  exit 1
}
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
assets_of() { "$GH" release view "$TERRAIN_TAG_PREFIX$1" --json assets --jq '.assets[].name' 2>/dev/null || true; }
has_line() { grep -qxF -- "$2" <<<"$1"; }

# Writes the plan of the upstream's current posting to `$WORK/plan.json` and prints its date.
plan_upstream() {
  mkdir -p "$WORK"
  "$BIN" terrain-plan --source "$SOURCE" >"$WORK/plan.json" || die "terrain: planning from $SOURCE failed"
  jq -r '.edition' "$WORK/plan.json"
}

pending() {
  local edition="" posting
  posting="$(plan_upstream)"
  edition="$posting"
  if has_line "$(assets_of "$edition")" "$TERRAIN_PINNED_MARKER"; then
    log "terrain $edition: complete and pinned"
    edition=""
  fi
  printf 'edition=%s\nseed=%s\n' "$edition" "$posting"
  [ -z "${GITHUB_OUTPUT:-}" ] || printf 'edition=%s\nseed=%s\n' "$edition" "$posting" >>"$GITHUB_OUTPUT"
}

# Creates the edition's Release with its plan, or checks that the plan it carries is the one
# of the posting upstream serves now.
open_edition() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets="$2" recorded
  if ! "$GH" release view "$tag" --json tagName >/dev/null 2>&1; then
    # Never `releases/latest`: that belongs to the aeronautical editions.
    "$GH" release create "$tag" --prerelease --latest=false \
      --title "Flightbag terrain — ${date} [Experimental Prototype]" \
      --notes "**EXPERIMENTAL PROTOTYPE — NOT FOR NAVIGATION OR FLIGHT.** Terrarium elevation packs copied from the Mapterhorn planet posted ${date}. Attribution: see terrain-attribution.json. Verify every pack against its .sha256 companion." \
      || die "terrain $date: creating $tag failed"
  fi
  if has_line "$assets" "$TERRAIN_PLAN_ASSET"; then
    mkdir -p "$WORK/recorded"
    "$GH" release download "$tag" -p "$TERRAIN_PLAN_ASSET" -D "$WORK/recorded" --clobber >/dev/null
    recorded="$(jq -r '.upstream.etag' "$WORK/recorded/$TERRAIN_PLAN_ASSET")"
    [ "$recorded" = "$(jq -r '.upstream.etag' "$WORK/plan.json")" ] \
      || die "terrain $date: the upstream posting changed (ETag $recorded on $tag); delete Release $tag to rebuild it"
    return 0
  fi
  cp "$WORK/plan.json" "$WORK/$TERRAIN_PLAN_ASSET"
  curl -fsSL --max-time 120 -o "$WORK/terrain-attribution.json" "$ATTRIBUTION_URL" \
    || die "terrain $date: the upstream attribution list is unavailable"
  "$GH" release upload "$tag" "$WORK/$TERRAIN_PLAN_ASSET" "$WORK/terrain-attribution.json" --clobber
}

build() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets etag slug file tiles out record built started="$SECONDS"
  [ "$(plan_upstream)" = "$date" ] || die "terrain $date: upstream now posts $(jq -r '.edition' "$WORK/plan.json")"
  assets="$(assets_of "$date")"
  open_edition "$date" "$assets"
  if has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: every pack is on $tag"
    return 0
  fi
  etag="$(jq -r '.upstream.etag' "$WORK/plan.json")"
  out="$WORK/build"
  while IFS=$'\t' read -r slug file tiles; do
    if has_line "$assets" "terrain.$slug.json"; then
      continue
    fi
    if [ "$((SECONDS - started))" -ge "$BUDGET_S" ]; then
      log "terrain $date: time budget spent; the next run continues with $slug"
      return 0
    fi
    rm -rf "$out"
    log "terrain $date: copying $file"
    "$BIN" terrain-build --source "$SOURCE" --etag "$etag" --pack "$slug" \
      --url-base "https://github.com/$GH_REPO/releases/download/$tag" --out-dir "$out" \
      ${TERRAIN_MAX_PACK_BYTES:+--max-bytes "$TERRAIN_MAX_PACK_BYTES"} >/dev/null \
      || die "terrain $date: building $file failed"
    record="$out/terrain.$slug.json"
    built="$(jq -r '.tiles' "$record")"
    [ "$built" = "$tiles" ] || die "terrain $date: $file holds $built tiles, the plan $tiles"
    [ "$(sha256_of "$out/$file")" = "$(jq -r '.sha256_hex' "$record")" ] \
      || die "terrain $date: $file does not match its record"
    # The record goes last: it is what marks the pack as uploaded.
    "$GH" release upload "$tag" "$out/$file" "$out/$file.sha256" "$out/$file.cid.json" --clobber
    "$GH" release upload "$tag" "$record" --clobber
  done < <(jq -r '.packs[] | [.slug, .file, .tiles] | @tsv' "$WORK/plan.json")
  rm -rf "$out"
  write_edition_marker "$date"
}

# The marker names every pack of the plan by its uploaded record, and goes up last.
write_edition_marker() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" records="$WORK/records"
  rm -rf "$records"
  "$GH" release download "$tag" -p 'terrain.*.json' -D "$records" --clobber >/dev/null
  jq -n --slurpfile plan "$WORK/plan.json" --arg d "$date" \
    '{schema_version: 1, edition: $d, upstream: $plan[0].upstream,
      files: [inputs | {slug, file, size_bytes, sha256_hex, ipfs_cid, tiles}] | sort_by(.file)}' \
    "$records"/terrain.*.json >"$WORK/$TERRAIN_EDITION_MARKER"
  if ! jq -e --slurpfile plan "$WORK/plan.json" \
    '([.files[].slug] | sort) == ([$plan[0].packs[].slug] | sort)' "$WORK/$TERRAIN_EDITION_MARKER" >/dev/null; then
    die "terrain $date: the records on $tag are not the packs of the plan"
  fi
  # The global pack and the regions meet at z7/z8: they must come from one posting.
  if ! jq -e -s --slurpfile plan "$WORK/plan.json" 'all(.[]; .upstream.etag == $plan[0].upstream.etag)' \
    "$records"/terrain.*.json >/dev/null; then
    die "terrain $date: the packs on $tag were copied from more than one posting"
  fi
  "$GH" release upload "$tag" "$WORK/$TERRAIN_EDITION_MARKER" --clobber
  log "terrain $date: all $(jq '.files | length' "$WORK/$TERRAIN_EDITION_MARKER") packs are on $tag"
}

# Asks the service to hold `cid` from this run's node. A request left by an earlier run names
# origins that are gone, so it is replaced rather than waited on.
pin_from_node() {
  local cid="$1" name="$2" earlier origins body request delegate deadline
  earlier="$(psa GET "/pins?cid=$cid&status=queued,pinning,failed&limit=1" | jq -r '.results[0].requestid // empty')" || return 1
  origins="$(kubo id --max-time 30 | jq -c '[.Addresses[]? | select(test("/(127\\.0\\.0\\.1|::1)/") | not)] | .[:20]')" || return 1
  body="$(jq -cn --arg cid "$cid" --arg name "$name" --argjson origins "$origins" '{cid: $cid, name: $name, origins: $origins}')"
  if [ -n "$earlier" ]; then
    request="$(psa POST "/pins/$earlier" --data-binary "$body")" || return 1
  else
    request="$(psa POST /pins --data-binary "$body")" || return 1
  fi
  while IFS= read -r delegate; do
    kubo "swarm/connect?arg=$(jq -rn --arg a "$delegate" '$a|@uri')" --max-time 30 >/dev/null 2>&1 || true
  done < <(jq -r '.delegates[]?' <<<"$request")
  deadline=$((SECONDS + IPFS_PIN_TIMEOUT_S))
  while :; do
    [ "$(jq -r '.pin.cid' <<<"$request")" = "$cid" ] || { warn "the pinning service answered for another CID than $cid"; return 1; }
    case "$(jq -r '.status' <<<"$request")" in
      pinned) return 0 ;;
      failed) warn "the pinning service failed to pin $name ($cid)"; return 1 ;;
    esac
    [ "$SECONDS" -lt "$deadline" ] || { warn "the pinning service is still fetching $name ($cid)"; return 1; }
    sleep "$IPFS_PIN_POLL_S"
    request="$(psa GET "/pins/$(jq -r '.requestid' <<<"$request")")" || return 1
  done
}

seed() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets file sha cid got dir="$WORK/seed" held=0 total started="$SECONDS"
  : "${IPFS_PIN_SERVICE_URL:?seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?seed needs IPFS_PIN_SERVICE_TOKEN}"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  assets="$(assets_of "$date")"
  if ! has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: not every pack is on $tag yet; nothing to seed"
    return 0
  fi
  rm -rf "$dir"
  mkdir -p "$dir"
  "$GH" release download "$tag" -p "$TERRAIN_EDITION_MARKER" -D "$dir" --clobber >/dev/null
  total="$(jq '.files | length' "$dir/$TERRAIN_EDITION_MARKER")"
  trap ipfs_teardown EXIT
  ipfs_setup
  [ -n "${IPFS_KUBO_RPC_URL:-}" ] || die "terrain $date: no node to serve the packs from"
  while IFS=$'\t' read -r file sha cid; do
    if psa_holds "$cid"; then
      held=$((held + 1))
      continue
    fi
    if [ "$((SECONDS - started))" -ge "$BUDGET_S" ]; then
      log "terrain $date: time budget spent; the next run continues with $file"
      break
    fi
    "$GH" release download "$tag" -p "$file" -D "$dir" --clobber >/dev/null || die "terrain $date: downloading $file failed"
    [ "$(sha256_of "$dir/$file")" = "$sha" ] || die "terrain $date: $file on $tag does not match the edition marker"
    got="$(kubo_add "$dir/$file" "$SEED_PIN_PREFIX$date/$file")" || die "terrain $date: importing $file failed"
    [ "$got" = "$cid" ] || die "terrain $date: the node imported $file as $got, expected $cid"
    log "terrain $date: serving $file ($cid) to the pinning service"
    if pin_from_node "$cid" "$SEED_PIN_PREFIX$date/$file"; then
      held=$((held + 1))
    fi
    # The runner's disk holds one pack at a time.
    kubo "pin/rm?arg=$cid&recursive=true" --max-time 120 >/dev/null 2>&1 || true
    kubo "repo/gc" --max-time 600 >/dev/null 2>&1 || true
    rm -f "$dir/$file"
  done < <(jq -r '.files[] | [.file, .sha256_hex, .ipfs_cid] | @tsv' "$dir/$TERRAIN_EDITION_MARKER")
  log "terrain $date: the pinning service holds $held of $total packs"
  [ "$held" -eq "$total" ] || return 1
  if ! has_line "$assets" "$TERRAIN_PINNED_MARKER"; then
    jq '{schema_version: 1, edition, cids: [.files[].ipfs_cid]}' "$dir/$TERRAIN_EDITION_MARKER" >"$dir/$TERRAIN_PINNED_MARKER"
    "$GH" release upload "$tag" "$dir/$TERRAIN_PINNED_MARKER" --clobber
  fi
  unpin_superseded "$date" "$dir"
}

# Drops this command's pins of editions before `date` whose packs the deployed manifest does not
# list, so a client following the live manifest never loses its source.
unpin_superseded() {
  local date="$1" dir="$2"
  [ -n "${LIVE_MANIFEST_URL:-}" ] || { log "terrain: no live manifest given; no pin is removed"; return 0; }
  if ! curl -fsSL --max-time 60 "$LIVE_MANIFEST_URL" | jq -r '.entries[].ipfs_cid // empty' >"$dir/keep" 2>/dev/null; then
    warn "terrain: the live manifest is unreadable; no pin is removed"
    return 0
  fi
  # Packs are copied byte for byte, so an unchanged pack keeps its CID across editions and may
  # still be held under an older edition's pin.
  jq -r '.files[].ipfs_cid' "$dir/$TERRAIN_EDITION_MARKER" >>"$dir/keep"
  IPFS_PIN_PREFIX="$SEED_PIN_PREFIX"
  ipfs_unpin_expired "$date" "$dir/keep"
}

alarm() {
  local edition now due
  edition="$(plan_upstream)"
  now="$(jq -n --arg t "${NOW_UTC:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}" '$t | fromdateiso8601')"
  due="$(jq -n --arg d "$edition" --argjson days "${ALARM_DAYS:-14}" '($d + "T00:00:00Z" | fromdateiso8601) + $days * 86400')"
  if has_line "$(assets_of "$edition")" "$TERRAIN_PINNED_MARKER"; then
    log "terrain $edition: listable"
  elif [ "$now" -lt "$due" ]; then
    log "terrain $edition: due by $(jq -rn --argjson t "$due" '$t | todate')"
  else
    echo "::error::terrain $edition: the upstream posting is not built and pinned in full $((${ALARM_DAYS:-14})) days on" >&2
    return 1
  fi
}

case "${1:-}" in
  pending) pending ;;
  build) build "${2:?usage: publish-terrain.sh build <date>}" ;;
  seed) seed "${2:?usage: publish-terrain.sh seed <date>}" ;;
  alarm) alarm ;;
  *) die "usage: publish-terrain.sh pending | build <date> | seed <date> | alarm" ;;
esac
