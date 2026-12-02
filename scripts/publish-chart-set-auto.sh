#!/usr/bin/env bash
# Publishes chart-set editions from CI as soon as the authority posts their bundle. Every
# command is idempotent and reads the instant once (`flightbag plan`), like the edition publisher:
#
#   pending              lists `<set>/<date>` for the current and upcoming edition of every set
#                        whose Release lacks the set's marker and whose bundle is posted, as
#                        `editions=...` in $GITHUB_OUTPUT (and on stdout)
#   build <set>/<date>   downloads the bundle, encodes it with `chartpack-build`, checks the
#                        sheet list against the newest earlier published edition and hands the
#                        sheets to `publish-chart-set.sh` with RELEASE_UPLOAD=true
#   seed <set>/<date>    serves the sheets on the Release from a throwaway node until the
#                        pinning service holds them, then drops this command's pins of
#                        expired editions there
#   alarm                fails when an edition of a set is effective within ALARM_DAYS and its
#                        Release does not list the set
#
# Environment:
#   FLIGHTBAG_BIN          flightbag CLI                       (default ./target/release/flightbag)
#   GH_BIN, REPO_SLUG      GitHub CLI and owner/repo           (default gh, $GITHUB_REPOSITORY)
#   NOW_UTC                instant override YYYY-MM-DDTHH:MM:SSZ (default wall clock)
#   WORK_DIR               scratch directory                   (default dist)
#   CHART_SET_DATE         pending: this edition only; one its Release lists only with DRY_RUN
#   CHARTPACK_BUILD_BIN    build: the encoder                  (default chartpack-build)
#   CHARTPACK_SRC          build: the encoder's source tree, holding the overrides (default .)
#   ACCEPT_SHEET_CHANGE    build: true publishes a sheet list that differs from the baseline
#   DRY_RUN                build: true encodes and checks, compares the sheets with any
#                          published for the same date, and uploads nothing
#   ALARM_DAYS             alarm: days before the effective time an edition must be listed (default 7)
#   IPFS_*                 seed: as for `scripts/ipfs-pin.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/edition-products.sh
source "$ROOT/scripts/edition-products.sh"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
GH="${GH_BIN:-gh}"
WORK="${WORK_DIR:-dist}/chart-set-auto"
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
plan_at() { if [ -n "${1:-}" ]; then "$BIN" plan --now "$1"; else "$BIN" plan; fi; }
# The asset list is read whole: `grep -q` closing the pipe early would fail it under pipefail.
release_lists() {
  local assets
  assets="$("$GH" release view "airac-$2" --json assets --jq '.assets[].name' 2>/dev/null || true)"
  grep -qxF -- "$(chart_set_marker "$1")" <<<"$assets"
}

# The cycle of `grid` that takes effect on `date`; fails for a date that is not on the grid.
cycle_of() {
  local grid="$1" date="$2" cycle
  cycle="$(plan_at "${date}T09:01:00Z" | jq -c --arg g "$grid" '.[$g].current')"
  [ "$(jq -r '.effective_date' <<<"$cycle")" = "$date" ] || die "$date is not an edition date of $grid"
  echo "$cycle"
}

pending() {
  local plan chart_set grid date cycle url editions=()
  plan="$(plan_at "${NOW_UTC:-}")"
  for chart_set in $CHART_SETS; do
    grid="$(chart_set_cycle_grid "$chart_set")"
    for date in $(jq -r --arg g "$grid" '.[$g] | .current.effective_date, .upcoming.effective_date' <<<"$plan"); do
      if [ -n "${CHART_SET_DATE:-}" ]; then
        [ "$date" = "$CHART_SET_DATE" ] || continue
        if release_lists "$chart_set" "$date" && [ "${DRY_RUN:-false}" != "true" ]; then
          die "$chart_set $date is listed on airac-$date; a listed edition is only rebuilt as a dry run"
        fi
      elif release_lists "$chart_set" "$date"; then
        log "$chart_set $date: listed on airac-$date"
        continue
      fi
      cycle="$(cycle_of "$grid" "$date")"
      url="$(chart_set_upstream_url "$chart_set" "$(jq -r '.faa_folder_date' <<<"$cycle")")"
      if ! curl -fsSIL --max-time 60 -o /dev/null "$url"; then
        log "$chart_set $date: $url is not posted"
        continue
      fi
      log "$chart_set $date: $url is posted"
      editions+=("$chart_set/$date")
    done
  done
  if [ -n "${CHART_SET_DATE:-}" ] && [ "${#editions[@]}" -eq 0 ]; then
    die "$CHART_SET_DATE is neither the current nor the upcoming edition with a posted bundle"
  fi
  echo "editions=${editions[*]:-}" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
}

# Fails when the sheets in `catalogue` differ from those of the newest earlier edition whose
# Release lists the set. A changed sheet list means the authority changed its layout, and the
# encoder overrides need an operator's review before such an edition is published.
check_sheet_list() {
  local chart_set="$1" date="$2" catalogue="$3" dir="$4"
  local grid prefix marker baseline="$date" steps=0
  grid="$(chart_set_cycle_grid "$chart_set")"
  prefix="$(chart_set_prefix "$chart_set")"
  marker="$(chart_set_marker "$chart_set")"
  jq -r --arg p "$prefix" '.sheets[] | "\($p)\(.file)"' "$catalogue" | LC_ALL=C sort >"$dir/built.list"
  while [ "$steps" -lt 6 ]; do
    baseline="$(plan_at "${baseline}T09:00:59Z" | jq -r --arg g "$grid" '.[$g].current.effective_date')"
    steps=$((steps + 1))
    release_lists "$chart_set" "$baseline" || continue
    "$GH" release download "airac-$baseline" -p "$marker" -D "$dir/baseline" --clobber >/dev/null
    jq -r '.files[].file' "$dir/baseline/$marker" | LC_ALL=C sort >"$dir/baseline.list"
    if cmp -s "$dir/built.list" "$dir/baseline.list"; then
      log "$chart_set $date: same $(wc -l <"$dir/built.list" | tr -d ' ') sheets as $baseline"
      return 0
    fi
    echo "error: $chart_set $date: the sheet list differs from $baseline" >&2
    LC_ALL=C comm -13 "$dir/baseline.list" "$dir/built.list" | sed 's/^/  added   /' >&2
    LC_ALL=C comm -23 "$dir/baseline.list" "$dir/built.list" | sed 's/^/  removed /' >&2
    [ "${ACCEPT_SHEET_CHANGE:-false}" = "true" ] || die "review the encoder overrides, then publish with ACCEPT_SHEET_CHANGE=true"
    log "ACCEPT_SHEET_CHANGE=true: publishing the changed sheet list"
    return 0
  done
  echo "error: $chart_set $date: no earlier edition is published to compare the sheet list with" >&2
  [ "${ACCEPT_SHEET_CHANGE:-false}" = "true" ] || die "publish the first edition with ACCEPT_SHEET_CHANGE=true"
}

# A dry run is how the pinned encoder is checked against an edition already published.
compare_with_published() {
  local chart_set="$1" date="$2" catalogue="$3" dir="$4" marker
  marker="$(chart_set_marker "$chart_set")"
  if ! release_lists "$chart_set" "$date"; then
    log "DRY_RUN: airac-$date lists no $chart_set to compare with; nothing uploaded"
    return 0
  fi
  "$GH" release download "airac-$date" -p "$marker" -D "$dir/published" --clobber >/dev/null
  jq -r --arg p "$(chart_set_prefix "$chart_set")" '.sheets[] | "\($p)\(.file) \(.sha256)"' "$catalogue" \
    | LC_ALL=C sort >"$dir/built.sha"
  jq -r '.files[] | "\(.file) \(.sha256_hex)"' "$dir/published/$marker" | LC_ALL=C sort >"$dir/published.sha"
  if ! cmp -s "$dir/built.sha" "$dir/published.sha"; then
    diff "$dir/published.sha" "$dir/built.sha" >&2 || true
    die "DRY_RUN: the sheets built for $date differ from those on airac-$date"
  fi
  log "DRY_RUN: every sheet is byte-identical to airac-$date; nothing uploaded"
}

build() {
  local chart_set="${1%%/*}" date="${1#*/}" grid cycle url dir sha args=()
  grid="$(chart_set_cycle_grid "$chart_set")" || die "unknown chart set '$chart_set'"
  # Consumers may hold a listed edition's sheets by CID; republishing would change them.
  if release_lists "$chart_set" "$date" && [ "${DRY_RUN:-false}" != "true" ]; then
    die "$chart_set $date is listed on airac-$date; a listed edition is only rebuilt as a dry run"
  fi
  cycle="$(cycle_of "$grid" "$date")"
  url="$(chart_set_upstream_url "$chart_set" "$(jq -r '.faa_folder_date' <<<"$cycle")")"
  dir="$(mkdir -p "$WORK" && cd "$WORK" && pwd)/$chart_set-$date"
  rm -rf "$dir"
  mkdir -p "$dir"
  log "$chart_set $date: downloading $url"
  curl -fsSL --retry 3 --max-time 3600 -o "$dir/upstream.zip" "$url"
  sha="$(sha256_of "$dir/upstream.zip")"
  log "$chart_set $date: bundle sha256 $sha"
  jq -n --argjson c "$cycle" --arg a "$(chart_set_upstream_authority "$chart_set")" --arg u "$url" --arg s "$sha" \
    '{authority: $a, effective_date: $c.effective_date, expires_date: $c.expires_date,
      effective_from_utc: $c.effective_from_utc, effective_until_utc: $c.effective_until_utc,
      upstream_url: $u, upstream_sha256: $s,
      disclaimer: "EXPERIMENTAL PROTOTYPE — NOT FOR NAVIGATION OR FLIGHT."}' >"$dir/provenance.json"
  while IFS= read -r line; do args+=("$line"); done < <(chart_set_encoder_args "$chart_set")
  (cd "${CHARTPACK_SRC:-.}" && "${CHARTPACK_BUILD_BIN:-chartpack-build}" --zip "$dir/upstream.zip" \
    --split-dir "$dir/split" --provenance "$dir/provenance.json" "${args[@]}")
  # The bundle is the largest file of the run; the sheets still need the space it holds.
  rm -f "$dir/upstream.zip"
  check_sheet_list "$chart_set" "$date" "$dir/split/catalogue.json" "$dir"
  if [ "${DRY_RUN:-false}" = "true" ]; then
    compare_with_published "$chart_set" "$date" "$dir/split/catalogue.json" "$dir"
    return 0
  fi
  RELEASE_UPLOAD=true FLIGHTBAG_BIN="$BIN" WORK_DIR="$dir" \
    "$ROOT/scripts/publish-chart-set.sh" "$chart_set" "$dir/split" "$dir/provenance.json"
  rm -rf "$dir"
}

# Names of the pins `seed` requests: its own, so its retention never touches pins made by the
# edition publisher (`flightbag-airac-<date>`) or by `ipns-pin-service.sh` (`flightbag-ipns/`).
SEED_PIN_PREFIX="flightbag-airac-chart-sets-"

# The pinning service fetches by CID from a peer. Nothing else holds the bytes of a set built
# here, so this run's node serves them until the service has them all; a pin still queued when
# the node stops would never complete, so anything short of `pinned` fails the command.
seed() {
  local chart_set="${1%%/*}" date="${1#*/}" authority dir directory plan grid current
  : "${IPFS_PIN_SERVICE_URL:?seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?seed needs IPFS_PIN_SERVICE_TOKEN}"
  authority="$(chart_set_authority "$chart_set")" || die "unknown chart set '$chart_set'"
  if ! release_lists "$chart_set" "$date"; then
    log "$chart_set $date: not on airac-$date, nothing to seed"
    return 0
  fi
  dir="$(mkdir -p "$WORK/seed" && cd "$WORK/seed" && pwd)/$date"
  rm -rf "$dir"
  "$GH" release download "airac-$date" -p "$(chart_set_prefix "$chart_set")*" \
    -p "chart_${authority}.*.json" -D "$dir"
  directory="$("$BIN" ipfs-dir --cycle-dir "$dir" | jq -er '.directory_cid')"
  IPFS_PIN_PREFIX="$SEED_PIN_PREFIX" FLIGHTBAG_BIN="$BIN" "$ROOT/scripts/ipfs-pin.sh" "$dir"
  rm -rf "$dir"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  psa_holds "$directory" || die "$chart_set $date: the pinning service does not hold $directory"
  log "$chart_set $date: the pinning service holds $directory"

  # A pin is dropped only once its edition has expired: its date is before the current edition's.
  plan="$(plan_at "${NOW_UTC:-}")"
  grid="$(chart_set_cycle_grid "$chart_set")"
  current="$(jq -r --arg g "$grid" '.[$g].current.effective_date' <<<"$plan")"
  : >"$WORK/seed/keep"
  IPFS_PIN_PREFIX="$SEED_PIN_PREFIX"
  ipfs_unpin_expired "$current" "$WORK/seed/keep"
}

alarm() {
  local plan now chart_set grid slot cycle date due missing=0
  plan="$(plan_at "${NOW_UTC:-}")"
  now="$(jq -n --arg t "${NOW_UTC:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}" '$t | fromdateiso8601')"
  for chart_set in $CHART_SETS; do
    grid="$(chart_set_cycle_grid "$chart_set")"
    for slot in current upcoming; do
      cycle="$(jq -c --arg g "$grid" --arg s "$slot" '.[$g][$s] // empty' <<<"$plan")"
      [ -n "$cycle" ] || continue
      date="$(jq -r '.effective_date' <<<"$cycle")"
      due="$(jq -r --argjson d "${ALARM_DAYS:-7}" '(.effective_from_utc | fromdateiso8601) - $d * 86400' <<<"$cycle")"
      if [ "$now" -lt "$due" ]; then
        log "$chart_set $date: due on airac-$date from $(jq -rn --argjson t "$due" '$t | todate')"
      elif release_lists "$chart_set" "$date"; then
        log "$chart_set $date: listed on airac-$date"
      else
        echo "::error::$chart_set $date ($slot, effective $(jq -r '.effective_from_utc' <<<"$cycle")) is not on Release airac-$date" >&2
        missing=$((missing + 1))
      fi
    done
  done
  [ "$missing" -eq 0 ]
}

case "${1:-}" in
  pending) pending ;;
  build) build "${2:?usage: publish-chart-set-auto.sh build <set>/<date>}" ;;
  seed) seed "${2:?usage: publish-chart-set-auto.sh seed <set>/<date>}" ;;
  alarm) alarm ;;
  *) die "usage: publish-chart-set-auto.sh pending | build <set>/<date> | seed <set>/<date> | alarm" ;;
esac
