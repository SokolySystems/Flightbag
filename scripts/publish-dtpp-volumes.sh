#!/usr/bin/env bash
# Publishes the complete d-TPP edition, one pack per FAA volume, as soon as the FAA posts it.
# Every command is idempotent and reads the instant once (`flightbag plan`):
#
#   pending        lists the current and upcoming edition dates whose Release lacks the volume
#                  marker and whose metafile and first bulk archive are posted, as
#                  `editions=...` (to build) and `seed=...` (to seed) in $GITHUB_OUTPUT and on stdout
#   build <date>   downloads the metafile and the bulk archives, packs every volume
#                  (`flightbag build-dtpp-volumes`), checks the volume list against the newest
#                  earlier published edition and uploads the packs to `airac-<date>`, marker last
#   seed <date>    pushes each pack on the Release to the pinning service as a CAR and pins it
#                  there, then drops this command's pins of expired editions
#   alarm          fails when an edition is effective within ALARM_DAYS and its Release does
#                  not list the volumes
#
# A listed edition is never rebuilt except as a dry run: consumers may hold its packs by CID.
#
# Environment:
#   FLIGHTBAG_BIN          flightbag CLI                       (default ./target/release/flightbag)
#   GH_BIN, REPO_SLUG      GitHub CLI and owner/repo           (default gh, $GITHUB_REPOSITORY)
#   NOW_UTC                instant override YYYY-MM-DDTHH:MM:SSZ (default wall clock)
#   WORK_DIR               scratch directory                   (default dist)
#   AERONAV_URL            upstream host                       (default https://aeronav.faa.gov)
#   NFDC_URL               NASR host, for coverage boxes       (default https://nfdc.faa.gov)
#   DTPP_DATE              pending: this edition only; one its Release lists only with DRY_RUN
#   DTPP_MAX_PACK_BYTES    build: largest pack before a volume is split (CLI default otherwise)
#   DTPP_BUILD_FLAGS       build: further `build-dtpp-volumes` flags, split on whitespace
#   ACCEPT_VOLUME_CHANGE   build: true publishes a volume list that differs from the baseline
#   DRY_RUN                build: true packs and checks, compares the packs with any published
#                          for the same date, and uploads nothing
#   ALARM_DAYS             alarm: days before the effective time an edition must be listed (default 7)
#   SEED_ONLY              pending: true seeds the listed DTPP_DATE edition and builds nothing
#   SEED_FILE              seed: this pack only (e.g. dtpp-pc-1.bin), to try the service on one
#   IPFS_*                 seed: as for `scripts/ipfs-pin.sh` and `scripts/ipfs-car.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/dtpp-volumes.sh
source "$ROOT/scripts/dtpp-volumes.sh"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"
# shellcheck source=scripts/ipfs-car.sh
source "$ROOT/scripts/ipfs-car.sh"

BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
GH="${GH_BIN:-gh}"
WORK="${WORK_DIR:-dist}/dtpp-volumes"
export GH_REPO="${REPO_SLUG:-${GITHUB_REPOSITORY:?set REPO_SLUG or GITHUB_REPOSITORY}}"

log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }
die() {
  echo "error: $*" >&2
  exit 1
}
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
size_of() { wc -c <"$1" | tr -d ' '; }
plan_at() { if [ -n "${1:-}" ]; then "$BIN" plan --now "$1"; else "$BIN" plan; fi; }
# The asset list is read whole: `grep -q` closing the pipe early would fail it under pipefail.
release_assets() { "$GH" release view "airac-$1" --json assets --jq '.assets[].name' 2>/dev/null || true; }
listed() { grep -qxF -- "$DTPP_VOLUME_MARKER" <<<"$(release_assets "$1")"; }
is_posted() { curl -fsSIL --max-time 60 -o /dev/null "$1" 2>/dev/null; }

# The cycle that takes effect on `date`; fails for a date that is not an AIRAC date.
cycle_of() {
  local date="$1" cycle
  cycle="$(plan_at "${date}T09:01:00Z" | jq -c --arg g "$DTPP_VOLUME_GRID" '.[$g].current')"
  [ "$(jq -r '.effective_date' <<<"$cycle")" = "$date" ] || die "$date is not an AIRAC effective date"
  echo "$cycle"
}

# Both must be there: the FAA posts the bulk archives hours after the metafile.
edition_posted() {
  local date="$1" airac="$2"
  is_posted "$(dtpp_metafile_url "$airac")" && is_posted "$(dtpp_bulk_zip_url A "$date")"
}

pending() {
  local plan date airac editions=()
  if [ "${SEED_ONLY:-false}" = "true" ]; then
    : "${DTPP_DATE:?SEED_ONLY needs DTPP_DATE}"
    listed "$DTPP_DATE" || die "d-TPP volumes $DTPP_DATE are not listed on airac-$DTPP_DATE; there is nothing to seed"
    printf 'editions=\nseed=%s\n' "$DTPP_DATE" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
    return 0
  fi
  plan="$(plan_at "${NOW_UTC:-}")"
  while IFS=$'\t' read -r date airac; do
    if [ -n "${DTPP_DATE:-}" ]; then
      [ "$date" = "$DTPP_DATE" ] || continue
      if listed "$date" && [ "${DRY_RUN:-false}" != "true" ]; then
        die "d-TPP volumes $date are listed on airac-$date; a listed edition is only rebuilt as a dry run"
      fi
    elif listed "$date"; then
      log "d-TPP volumes $date: listed on airac-$date"
      continue
    fi
    if ! edition_posted "$date" "$airac"; then
      log "d-TPP volumes $date: the metafile or the bulk archives of AIRAC $airac are not posted"
      continue
    fi
    log "d-TPP volumes $date: AIRAC $airac is posted"
    editions+=("$date")
  done < <(jq -r --arg g "$DTPP_VOLUME_GRID" '.[$g] | (.current, .upcoming) | [.effective_date, .airac_code] | @tsv' <<<"$plan")
  if [ -n "${DTPP_DATE:-}" ] && [ "${#editions[@]}" -eq 0 ]; then
    die "$DTPP_DATE is neither the current nor the upcoming edition with a posted metafile and archives"
  fi
  printf 'editions=%s\nseed=%s\n' "${editions[*]:-}" "${editions[*]:-}" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
}

# Downloads the metafile and every bulk archive into `dir`, recording each in `provenance`.
download_upstream() {
  local date="$1" airac="$2" dir="$3" provenance="$4" url letter path archives='[]'
  url="$(dtpp_metafile_url "$airac")"
  log "d-TPP volumes $date: downloading $url"
  curl -fsSL --retry 3 --max-time 600 -o "$dir/d-TPP_Metafile.xml" "$url"
  # Archives are lettered without gaps; the first one missing ends the set. Plates of a
  # truncated set are fetched one by one up to the CLI's cap, past which the build fails.
  for letter in {A..Z}; do
    url="$(dtpp_bulk_zip_url "$letter" "$date")"
    is_posted "$url" || break
    path="$dir/DDTPP$letter.zip"
    log "d-TPP volumes $date: downloading $url"
    curl -fsSL --retry 3 --max-time 3600 -o "$path" "$url"
    archives="$(jq -c --arg u "$url" --arg s "$(sha256_of "$path")" --argjson n "$(size_of "$path")" \
      '. + [{url: $u, sha256_hex: $s, size_bytes: $n}]' <<<"$archives")"
  done
  [ "$archives" != "[]" ] || die "d-TPP volumes $date: no bulk archive is posted"
  jq -n --arg u "$(dtpp_metafile_url "$airac")" --arg s "$(sha256_of "$dir/d-TPP_Metafile.xml")" \
    --argjson n "$(size_of "$dir/d-TPP_Metafile.xml")" --argjson a "$archives" \
    '{metafile: {url: $u, sha256_hex: $s, size_bytes: $n}, archives: $a}' >"$provenance"
}

# The newest earlier edition whose Release lists the volumes, or nothing.
baseline_of() {
  local baseline="$1" steps=0
  while [ "$steps" -lt 6 ]; do
    baseline="$(plan_at "${baseline}T09:00:59Z" | jq -r --arg g "$DTPP_VOLUME_GRID" '.[$g].current.effective_date')"
    steps=$((steps + 1))
    if listed "$baseline"; then
      echo "$baseline"
      return 0
    fi
  done
}

# Fails when the packs built differ in name from those of `baseline`. The FAA rarely regroups
# its volumes; a parse that lost some, or a split, should be seen by an operator before it
# reaches clients.
check_volume_list() {
  local date="$1" built="$2" dir="$3" baseline="$4"
  if [ -z "$baseline" ]; then
    [ "${ACCEPT_VOLUME_CHANGE:-false}" = "true" ] || die "d-TPP volumes $date: no baseline to compare the volume list with"
    log "ACCEPT_VOLUME_CHANGE=true: publishing a first edition"
    return 0
  fi
  printf '%s\n' "$built" | LC_ALL=C sort >"$dir/built.list"
  "$GH" release download "airac-$baseline" -p "$DTPP_VOLUME_MARKER" -D "$dir/baseline" --clobber >/dev/null
  jq -r '.files[].file' "$dir/baseline/$DTPP_VOLUME_MARKER" | LC_ALL=C sort >"$dir/baseline.list"
  if cmp -s "$dir/built.list" "$dir/baseline.list"; then
    log "d-TPP volumes $date: same $(wc -l <"$dir/built.list" | tr -d ' ') packs as $baseline"
    return 0
  fi
  echo "error: d-TPP volumes $date: the volume list differs from $baseline" >&2
  LC_ALL=C comm -13 "$dir/baseline.list" "$dir/built.list" | sed 's/^/  added   /' >&2
  LC_ALL=C comm -23 "$dir/baseline.list" "$dir/built.list" | sed 's/^/  removed /' >&2
  [ "${ACCEPT_VOLUME_CHANGE:-false}" = "true" ] || die "check the metafile's volumes, then publish with ACCEPT_VOLUME_CHANGE=true"
  log "ACCEPT_VOLUME_CHANGE=true: publishing the changed volume list"
}

# A dry run is how reproducibility is checked against an edition already published.
compare_with_published() {
  local date="$1" out="$2" dir="$3"
  "$GH" release download "airac-$date" -p "$DTPP_VOLUME_MARKER" -D "$dir/published" --clobber >/dev/null
  jq -r '"\(.dtpp_binary.file) \(.dtpp_binary.sha256_hex)"' "$out"/dtpp_volume.*.json | LC_ALL=C sort >"$dir/built.sha"
  jq -r '.files[] | "\(.file) \(.sha256_hex)"' "$dir/published/$DTPP_VOLUME_MARKER" | LC_ALL=C sort >"$dir/published.sha"
  if ! cmp -s "$dir/built.sha" "$dir/published.sha"; then
    diff "$dir/published.sha" "$dir/built.sha" >&2 || true
    die "DRY_RUN: the packs built for $date differ from those on airac-$date"
  fi
  log "DRY_RUN: every pack is byte-identical to airac-$date; nothing uploaded"
}

# Uploads every pack in `out` to the edition's Release: the marker is removed first and
# uploaded last, so the edition publisher lists the volumes only once all of them are there.
# Packs left from an earlier upload that this one does not name are deleted before the marker.
upload_volumes() {
  local date="$1" out="$2" provenance="$3" tag="airac-$1" manifest file asset files
  if ! "$GH" release view "$tag" --json tagName >/dev/null 2>&1; then
    # `publish-editions.sh` lifts the prerelease flag once the edition is effective; until then
    # the Release must not become `releases/latest`.
    "$GH" release create "$tag" --title "Flightbag FAA editions — ${date} [Experimental Prototype]" \
      --prerelease --latest=false --notes "**EXPERIMENTAL PROTOTYPE — NOT FOR NAVIGATION OR FLIGHT.** Cycle-stamped FAA editions effective ${date}T09:01:00Z. Verify every artifact against its .sha256 companion."
  fi
  "$GH" release delete-asset "$tag" "$DTPP_VOLUME_MARKER" -y >/dev/null 2>&1 || true
  for manifest in "$out"/dtpp_volume.*.json; do
    file="$(jq -r '.dtpp_binary.file' "$manifest")"
    [ -f "$out/$file.cid.json" ] || die "$file has no CID companion"
    log "uploading $file to $tag"
    "$GH" release upload "$tag" "$out/$file" "$out/$file.sha256" "$out/$file.cid.json" "$manifest" --clobber
  done
  files="$(jq -s '[.[] | {file: .dtpp_binary.file, volume, sha256_hex: .dtpp_binary.sha256_hex,
    size_bytes: .dtpp_binary.size_bytes}] | sort_by(.file)' "$out"/dtpp_volume.*.json)"
  while IFS= read -r asset; do
    case "$asset" in
      dtpp-*.bin | dtpp-*.bin.sha256 | dtpp-*.bin.cid.json | dtpp_volume.*.json) ;;
      *) continue ;;
    esac
    file="${asset%.cid.json}" file="${file%.sha256}"
    [[ "$asset" == dtpp_volume.* ]] && file="dtpp-${asset#dtpp_volume.}" file="${file%.json}.bin"
    jq -e --arg f "$file" 'any(.[]; .file == $f)' <<<"$files" >/dev/null && continue
    log "deleting $asset from $tag: this edition no longer has that volume"
    "$GH" release delete-asset "$tag" "$asset" -y
  done < <(release_assets "$date")
  jq -n --arg a "$DTPP_VOLUME_AUTHORITY" --arg d "$date" --slurpfile p "$provenance" --argjson f "$files" \
    '{authority: $a, effective_date: $d, upstream: $p[0], volumes: ($f | length), files: $f}' >"$out/$DTPP_VOLUME_MARKER"
  "$GH" release upload "$tag" "$out/$DTPP_VOLUME_MARKER" --clobber
}

build() {
  local date="$1" cycle airac dir out zips=() path built flags=() baseline="" compare=false
  # Consumers may hold a listed edition's packs by CID; republishing would change them.
  if listed "$date"; then
    [ "${DRY_RUN:-false}" = "true" ] || die "d-TPP volumes $date are listed on airac-$date; a listed edition is only rebuilt as a dry run"
    # Every pack is compared with the listed ones, which covers the volume list as well.
    compare=true
  else
    # Decided before gigabytes are downloaded: a scheduled run that cannot publish must not.
    baseline="$(baseline_of "$date")"
    if [ -z "$baseline" ] && [ "${ACCEPT_VOLUME_CHANGE:-false}" != "true" ]; then
      die "d-TPP volumes $date: no earlier edition is published to compare the volume list with; publish the first edition with ACCEPT_VOLUME_CHANGE=true"
    fi
  fi
  cycle="$(cycle_of "$date")"
  airac="$(jq -r '.airac_code' <<<"$cycle")"
  dir="$(mkdir -p "$WORK" && cd "$WORK" && pwd)/$date"
  out="$dir/cycle/$date"
  rm -rf "$dir"
  mkdir -p "$dir/upstream" "$out"
  download_upstream "$date" "$airac" "$dir/upstream" "$dir/provenance.json"
  for path in "$dir"/upstream/DDTPP?.zip; do zips+=(--zip "$path"); done
  # Coverage only describes the packs: without the NASR archive they are built the same and
  # advertise the national bounds, so an outage there must not hold the edition back.
  if curl -fsSL --retry 3 --max-time 1800 -o "$dir/upstream/nasr.zip" "$(nasr_zip_url "$date")"; then
    flags+=(--nasr-zip "$dir/upstream/nasr.zip")
  else
    warn "d-TPP volumes $date: no NASR archive at $(nasr_zip_url "$date"); volume manifests get no coverage"
  fi
  [ -z "${DTPP_MAX_PACK_BYTES:-}" ] || flags+=(--max-pack-bytes "$DTPP_MAX_PACK_BYTES")
  # shellcheck disable=SC2206 # flags are split on whitespace by design
  [ -z "${DTPP_BUILD_FLAGS:-}" ] || flags+=($DTPP_BUILD_FLAGS)
  "$BIN" build-dtpp-volumes --cycle "$date" --metafile "$dir/upstream/d-TPP_Metafile.xml" "${zips[@]}" \
    --out-dir "$out" --cache-dir "$dir/cache" ${flags[@]+"${flags[@]}"} >"$dir/report.json"
  # The archives are as large as the packs; the upload needs only the packs.
  rm -rf "$dir/upstream"/*.zip "$dir/cache"
  jq -r '"d-TPP volumes \(.effective_date): \(.volumes | length) packs, \(.plates) plates, \(.bytes) bytes, \(.fetched_individually) plates fetched one by one"' \
    "$dir/report.json" >&2
  for path in "$out"/dtpp-*.bin; do "$BIN" ipfs-cid --write "$path" >/dev/null; done
  built="$(jq -r '.dtpp_binary.file' "$out"/dtpp_volume.*.json)"
  if [ "$compare" = "true" ]; then
    compare_with_published "$date" "$out" "$dir"
    return 0
  fi
  check_volume_list "$date" "$built" "$dir" "$baseline"
  if [ "${DRY_RUN:-false}" = "true" ]; then
    log "DRY_RUN: airac-$date lists no d-TPP volumes to compare with; nothing uploaded"
    return 0
  fi
  upload_volumes "$date" "$out" "$dir/provenance.json"
  rm -rf "$dir"
}

# Names of the pins `seed` makes: its own, so its retention never touches pins made by the
# edition publisher, the chart-set workflow or `ipns-pin-service.sh`.
SEED_PIN_PREFIX="flightbag-airac-dtpp-volumes-"

# Each pack is pushed to the pinning service as a CAR and pinned on its own, so a failure costs
# one volume and a rerun skips every pack the service already holds. A pack the Release does not
# match is refused: the service must hold exactly the bytes the manifest lists.
seed() {
  local date="$1" dir plan current file record cid failed=0 outcome
  : "${IPFS_PIN_SERVICE_URL:?seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?seed needs IPFS_PIN_SERVICE_TOKEN}"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  if ! listed "$date"; then
    log "d-TPP volumes $date: not on airac-$date, nothing to seed"
    return 0
  fi
  dir="$(mkdir -p "$WORK/seed" && cd "$WORK/seed" && pwd)/$date"
  rm -rf "$dir"
  mkdir -p "$dir"
  "$GH" release download "airac-$date" -p "$DTPP_VOLUME_MARKER" -D "$dir"
  if [ -n "${SEED_FILE:-}" ] && ! jq -e --arg f "$SEED_FILE" 'any(.files[]; .file == $f)' "$dir/$DTPP_VOLUME_MARKER" >/dev/null; then
    die "d-TPP volumes $date: $SEED_FILE is not a pack of this edition"
  fi
  while IFS= read -r file; do
    "$GH" release download "airac-$date" -p "$file" -p "$file.cid.json" -D "$dir"
    record="$dir/$file.cid.json"
    cid="$(jq -er '.cid' "$record")"
    if [ "$(sha256_of "$dir/$file")" != "$(jq -r '.sha256_hex' "$record")" ]; then
      echo "::error::d-TPP volumes $date: $file does not match $file.cid.json" >&2
      failed=$((failed + 1))
    else
      outcome=0
      ipfs_car_push "$dir/$file" "$cid" "$SEED_PIN_PREFIX$date/$file" || outcome=$?
      [ "$outcome" -ne 3 ] || die "d-TPP volumes $date: the pinning service refused the token; nothing more is sent"
      [ "$outcome" -eq 0 ] || failed=$((failed + 1))
    fi
    rm -f "$dir/$file"
  done < <(jq -r --arg only "${SEED_FILE:-}" '.files[].file | select($only == "" or . == $only)' "$dir/$DTPP_VOLUME_MARKER")
  rm -rf "$dir"
  [ "$failed" -eq 0 ] || die "d-TPP volumes $date: the pinning service does not hold $failed pack(s); a rerun sends only those"
  log "d-TPP volumes $date: the pinning service holds every pack${SEED_FILE:+ asked for ($SEED_FILE)}"

  # A pin is dropped only once its edition has expired: its date is before the current edition's.
  plan="$(plan_at "${NOW_UTC:-}")"
  current="$(jq -r --arg g "$DTPP_VOLUME_GRID" '.[$g].current.effective_date' <<<"$plan")"
  : >"$WORK/seed/keep"
  IPFS_PIN_PREFIX="$SEED_PIN_PREFIX"
  ipfs_unpin_expired "$current" "$WORK/seed/keep"
}

alarm() {
  local plan now slot cycle date due missing=0
  plan="$(plan_at "${NOW_UTC:-}")"
  now="$(jq -n --arg t "${NOW_UTC:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}" '$t | fromdateiso8601')"
  for slot in current upcoming; do
    cycle="$(jq -c --arg g "$DTPP_VOLUME_GRID" --arg s "$slot" '.[$g][$s] // empty' <<<"$plan")"
    [ -n "$cycle" ] || continue
    date="$(jq -r '.effective_date' <<<"$cycle")"
    due="$(jq -r --argjson d "${ALARM_DAYS:-7}" '(.effective_from_utc | fromdateiso8601) - $d * 86400' <<<"$cycle")"
    if [ "$now" -lt "$due" ]; then
      log "d-TPP volumes $date: due on airac-$date from $(jq -rn --argjson t "$due" '$t | todate')"
    elif listed "$date"; then
      log "d-TPP volumes $date: listed on airac-$date"
    else
      echo "::error::d-TPP volumes $date ($slot, effective $(jq -r '.effective_from_utc' <<<"$cycle")) are not on Release airac-$date" >&2
      missing=$((missing + 1))
    fi
  done
  [ "$missing" -eq 0 ]
}

case "${1:-}" in
  pending) pending ;;
  build) build "${2:?usage: publish-dtpp-volumes.sh build <date>}" ;;
  seed) seed "${2:?usage: publish-dtpp-volumes.sh seed <date>}" ;;
  alarm) alarm ;;
  *) die "usage: publish-dtpp-volumes.sh pending | build <date> | seed <date> | alarm" ;;
esac
