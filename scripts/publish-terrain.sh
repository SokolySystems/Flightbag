#!/usr/bin/env bash
# Publishes the offline terrain packs of the current upstream posting (`scripts/terrain.sh`).
# Every command is idempotent and resumable; a pack is copied, uploaded and pinned on its own,
# so a run that ends early loses at most the pack it was working on:
#
#   posted           prints `seed=<date>` of the upstream's current posting and `pinned=true`
#                    when its edition is pinned in full, `pinned=false` otherwise (to
#                    $GITHUB_OUTPUT too); needs no CLI, so a daily run with nothing to do
#                    builds none
#   pending          prints `edition=<date>` (to $GITHUB_OUTPUT too) when the upstream's
#                    current posting is not yet pinned in full, `edition=` otherwise,
#                    `seed=<date>` of that posting either way, and `shards=[0,…]`, the
#                    TERRAIN_SHARDS shard numbers; the plan stays in $WORK/plan.json
#   open <date>      creates Release `terrain-<date>` with its plan, before the shards start
#   build <date>     copies every pack of this shard missing from Release `terrain-<date>` out
#                    of the upstream (`flightbag terrain-build`) and uploads it with its
#                    companions and record
#   finish-build <date>  uploads the edition marker once every pack of the plan is there; the
#                    only command that writes it, run after every shard's build
#   seed <date>      pushes each pack of this shard the pinning service lacks as a CAR, within
#                    the time budget
#   finish-seed <date>  uploads the pinned marker once the service holds every pack, the only
#                    command that writes it, then drops the pins of older editions' packs the
#                    live manifest no longer lists; run daily after every shard's seed, so an
#                    edition completes over several runs and a superseded one goes once the
#                    publisher drops it
#   alarm            fails when the upstream's posting is ALARM_DAYS old and still not listable
#
# `build` and `seed` work on shard TERRAIN_SHARD of TERRAIN_SHARDS (`terrain_shard_slugs`), so
# several runners share an edition: each uploads only its own packs' assets, and the markers,
# which name every pack, come from the finish commands alone.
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
#   TERRAIN_PLAN             build/seed/finish-*: the plan `pending` wrote, instead of planning again
#   TERRAIN_SHARD, TERRAIN_SHARDS  build/seed: this shard and the shard count (default 0 of 1);
#                            pending: the shard count to emit
#   TERRAIN_BUDGET_S         build/seed: no further pack is started after this many seconds
#                            (default 16200, leaving a 6-hour job time to finish the pack at hand)
#   LIVE_MANIFEST_URL        seed: deployed rolling manifest; without it no pin is removed
#   NOW_UTC                  alarm: instant override YYYY-MM-DDTHH:MM:SSZ
#   ALARM_DAYS               alarm: days a posting may take to be listed (default 14)
#   IPFS_*                   seed: as for `scripts/ipfs-pin.sh` and `scripts/ipfs-car.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/terrain.sh
source "$ROOT/scripts/terrain.sh"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"
# shellcheck source=scripts/ipfs-car.sh
source "$ROOT/scripts/ipfs-car.sh"

BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
GH="${GH_BIN:-gh}"
WORK="${WORK_DIR:-dist}/terrain"
SOURCE="${TERRAIN_SOURCE_URL:-https://download.mapterhorn.com/planet.pmtiles}"
ATTRIBUTION_URL="${TERRAIN_ATTRIBUTION_URL:-https://download.mapterhorn.com/attribution.json}"
BUDGET_S="${TERRAIN_BUDGET_S:-16200}"
SHARD="${TERRAIN_SHARD:-0}"
SHARDS="${TERRAIN_SHARDS:-1}"
[[ "$SHARDS" =~ ^[1-9][0-9]*$ && "$SHARD" =~ ^[0-9]+$ && "$SHARD" -lt "$SHARDS" ]] \
  || { echo "error: shard $SHARD of $SHARDS is not a shard" >&2; exit 1; }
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

# The day of the upstream's current posting, as `flightbag terrain-plan` names the edition: the
# UTC date of its Last-Modified (of its modification time for a local file).
posting_date() {
  local modified
  case "$SOURCE" in
    http://* | https://*)
      modified="$(curl -fsSIL --max-time 60 "$SOURCE" | tr -d '\r' \
        | awk -F': ' 'tolower($1) == "last-modified" { v = $2 } END { print v }')" \
        || die "terrain: $SOURCE is unreachable"
      [ -n "$modified" ] || die "terrain: $SOURCE sends no Last-Modified"
      jq -Rr 'strptime("%a, %d %b %Y %H:%M:%S GMT") | strftime("%Y-%m-%d")' <<<"$modified" \
        || die "terrain: Last-Modified '$modified' of $SOURCE is not an HTTP date"
      ;;
    *) date -u -r "$SOURCE" +%F ;;
  esac
}

posted() {
  local date pinned=false
  date="$(posting_date)"
  if has_line "$(assets_of "$date")" "$TERRAIN_PINNED_MARKER"; then
    log "terrain $date: complete and pinned"
    pinned=true
  fi
  printf 'seed=%s\npinned=%s\n' "$date" "$pinned"
  [ -z "${GITHUB_OUTPUT:-}" ] || printf 'seed=%s\npinned=%s\n' "$date" "$pinned" >>"$GITHUB_OUTPUT"
}

# The plan `pending` wrote (TERRAIN_PLAN), or a fresh one; prints its date either way.
load_plan() {
  if [ -n "${TERRAIN_PLAN:-}" ]; then
    mkdir -p "$WORK"
    [ "$TERRAIN_PLAN" -ef "$WORK/plan.json" ] || cp "$TERRAIN_PLAN" "$WORK/plan.json"
    jq -r '.edition' "$WORK/plan.json"
  else
    plan_upstream
  fi
}

# Slugs of this run's shard of the plan.
shard_slugs() { terrain_shard_slugs "$WORK/plan.json" "$SHARD" "$SHARDS"; }

pending() {
  local edition="" posting shards
  posting="$(plan_upstream)"
  edition="$posting"
  if has_line "$(assets_of "$edition")" "$TERRAIN_PINNED_MARKER"; then
    log "terrain $edition: complete and pinned"
    edition=""
  fi
  shards="$(jq -cn --argjson n "$SHARDS" '[range($n)]')"
  printf 'edition=%s\nseed=%s\nshards=%s\n' "$edition" "$posting" "$shards"
  [ -z "${GITHUB_OUTPUT:-}" ] || printf 'edition=%s\nseed=%s\nshards=%s\n' "$edition" "$posting" "$shards" >>"$GITHUB_OUTPUT"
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
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets etag slug file tiles out record built started="$SECONDS" mine
  [ "$(load_plan)" = "$date" ] || die "terrain $date: upstream now posts $(jq -r '.edition' "$WORK/plan.json")"
  mine="$(shard_slugs)"
  assets="$(assets_of "$date")"
  open_edition "$date" "$assets"
  if has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: every pack is on $tag"
    return 0
  fi
  etag="$(jq -r '.upstream.etag' "$WORK/plan.json")"
  out="$WORK/build"
  while IFS=$'\t' read -r slug file tiles; do
    if ! has_line "$mine" "$slug" || has_line "$assets" "terrain.$slug.json"; then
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
  log "terrain $date: shard $SHARD of $SHARDS has every pack on $tag"
}

finish_build() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets missing
  [ "$(load_plan)" = "$date" ] || die "terrain $date: upstream now posts $(jq -r '.edition' "$WORK/plan.json")"
  assets="$(assets_of "$date")"
  if has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: every pack is on $tag"
    return 0
  fi
  missing="$(jq -r '.packs[].slug' "$WORK/plan.json" | while IFS= read -r slug; do
    has_line "$assets" "terrain.$slug.json" || echo "$slug"
  done)"
  if [ -n "$missing" ]; then
    log "terrain $date: $(grep -c . <<<"$missing") packs are not on $tag yet; a later run adds them"
    return 0
  fi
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

# Each run pushes as many packs as its time budget allows, as CARs (`ipfs_car_push`): the
# service cannot fetch from a runner, which accepts no inbound connection. A pack the service
# already holds costs one status request, so later runs carry on where this one stopped, and
# one imported but not yet listed as pinned is confirmed by the next run.
seed() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets file sha cid dir="$WORK/seed" held=0 total started="$SECONDS" outcome mine
  : "${IPFS_PIN_SERVICE_URL:?seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?seed needs IPFS_PIN_SERVICE_TOKEN}"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  assets="$(assets_of "$date")"
  if ! has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: not every pack is on $tag yet; nothing to seed"
    return 0
  fi
  [ "$(load_plan)" = "$date" ] || die "terrain $date: upstream now posts $(jq -r '.edition' "$WORK/plan.json")"
  mine="$(shard_slugs | jq -R . | jq -sc .)"
  rm -rf "$dir"
  mkdir -p "$dir"
  "$GH" release download "$tag" -p "$TERRAIN_EDITION_MARKER" -D "$dir" --clobber >/dev/null
  total="$(jq --argjson mine "$mine" '[.files[] | select(.slug as $s | $mine | index($s))] | length' "$dir/$TERRAIN_EDITION_MARKER")"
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
    outcome=0
    ipfs_car_push "$dir/$file" "$cid" "$SEED_PIN_PREFIX$date/$file" || outcome=$?
    rm -f "$dir/$file"
    [ "$outcome" -ne 3 ] || die "terrain $date: the pinning service refused the token; nothing more is sent"
    if [ "$outcome" -eq 0 ]; then
      held=$((held + 1))
    else
      warn "terrain $date: the pinning service does not list $file ($cid) as pinned yet; the next run checks again"
    fi
  done < <(jq -r --argjson mine "$mine" '.files[] | select(.slug as $s | $mine | index($s)) | [.file, .sha256_hex, .ipfs_cid] | @tsv' \
    "$dir/$TERRAIN_EDITION_MARKER")
  log "terrain $date: the pinning service holds $held of shard $SHARD's $total packs"
  [ "$held" -eq "$total" ]
}

finish_seed() {
  local date="$1" tag="$TERRAIN_TAG_PREFIX$1" assets cid dir="$WORK/seed" held=0 total
  : "${IPFS_PIN_SERVICE_URL:?finish-seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?finish-seed needs IPFS_PIN_SERVICE_TOKEN}"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  assets="$(assets_of "$date")"
  if ! has_line "$assets" "$TERRAIN_EDITION_MARKER"; then
    log "terrain $date: not every pack is on $tag yet; nothing is pinned in full"
    return 0
  fi
  rm -rf "$dir"
  mkdir -p "$dir"
  "$GH" release download "$tag" -p "$TERRAIN_EDITION_MARKER" -D "$dir" --clobber >/dev/null
  total="$(jq '.files | length' "$dir/$TERRAIN_EDITION_MARKER")"
  while IFS= read -r cid; do
    if psa_holds "$cid"; then held=$((held + 1)); fi
  done < <(jq -r '.files[].ipfs_cid' "$dir/$TERRAIN_EDITION_MARKER")
  log "terrain $date: the pinning service holds $held of $total packs"
  [ "$held" -eq "$total" ] || return 1
  if ! has_line "$assets" "$TERRAIN_PINNED_MARKER"; then
    jq '{schema_version: 1, edition, cids: [.files[].ipfs_cid]}' "$dir/$TERRAIN_EDITION_MARKER" >"$dir/$TERRAIN_PINNED_MARKER"
    "$GH" release upload "$tag" "$dir/$TERRAIN_PINNED_MARKER" --clobber
  fi
  unpin_superseded "$date" "$dir"
}

# Drops the pins of packs of editions before `date` that neither the deployed manifest nor this
# edition lists, so a client following the live manifest never loses its source. Pins named by
# this command are matched by name; a pin the service named itself (an import whose rename did
# not happen) is matched by CID against the edition markers of the older terrain Releases.
unpin_superseded() {
  local date="$1" dir="$2" tag cid id name
  [ -n "${LIVE_MANIFEST_URL:-}" ] || { log "terrain: no live manifest given; no pin is removed"; return 0; }
  if ! curl -fsSL --max-time 60 "$LIVE_MANIFEST_URL" | jq -r '.entries[].ipfs_cid // empty' >"$dir/keep" 2>/dev/null; then
    warn "terrain: the live manifest is unreadable; no pin is removed"
    return 0
  fi
  # Packs are copied byte for byte, so an unchanged pack keeps its CID across editions.
  jq -r '.files[].ipfs_cid' "$dir/$TERRAIN_EDITION_MARKER" >>"$dir/keep"
  IPFS_PIN_PREFIX="$SEED_PIN_PREFIX"
  ipfs_unpin_expired "$date" "$dir/keep"
  while IFS= read -r tag; do
    [[ "${tag#"$TERRAIN_TAG_PREFIX"}" < "$date" ]] || continue
    rm -rf "$dir/older"
    "$GH" release download "$tag" -p "$TERRAIN_EDITION_MARKER" -D "$dir/older" --clobber >/dev/null 2>&1 || continue
    while IFS= read -r cid; do
      grep -qxF -- "$cid" "$dir/keep" && continue
      while IFS=$'\t' read -r id name; do
        log "terrain: unpinning $name ($cid) of $tag at the pinning service"
        psa DELETE "/pins/$id" >/dev/null || warn "terrain: unpinning $cid of $tag failed"
      # Only this command's pins: an import's, named by its CID, or one under its prefix. A pin
      # of the same CID under another name, such as the IPNS product's, belongs to its owner.
      done < <(psa GET "/pins?cid=$cid&status=queued,pinning,pinned,failed&limit=1000" \
        | jq -r --arg c "$cid" --arg p "$SEED_PIN_PREFIX" \
          '.results[]? | select(.pin.name == $c or (.pin.name // "" | startswith($p))) | [.requestid, .pin.name] | @tsv' || true)
    done < <(jq -r '.files[].ipfs_cid' "$dir/older/$TERRAIN_EDITION_MARKER")
  done < <(terrain_tags)
}

alarm() {
  local edition now due
  edition="$(posting_date)"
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
  posted) posted ;;
  pending) pending ;;
  build) build "${2:?usage: publish-terrain.sh build <date>}" ;;
  open)
    date="${2:?usage: publish-terrain.sh open <date>}"
    [ "$(load_plan)" = "$date" ] || die "terrain $date: upstream now posts $(jq -r '.edition' "$WORK/plan.json")"
    open_edition "$date" "$(assets_of "$date")"
    ;;
  finish-build) finish_build "${2:?usage: publish-terrain.sh finish-build <date>}" ;;
  seed) seed "${2:?usage: publish-terrain.sh seed <date>}" ;;
  finish-seed) finish_seed "${2:?usage: publish-terrain.sh finish-seed <date>}" ;;
  alarm) alarm ;;
  *) die "usage: publish-terrain.sh posted | pending | open <date> | build <date> | finish-build <date> | seed <date> | finish-seed <date> | alarm" ;;
esac
