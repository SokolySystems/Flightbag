#!/usr/bin/env bash
# Publishes the tile-service chart products (`product_build` = tile-service in
# `edition-products.sh`) from CI. The FAA chart tile service serves only the edition in force
# and says which one in its ArcGIS item summary ("Updated with the latest charts on <date>"),
# so an edition is built only when that date is exactly the edition in force: imagery of
# another edition is never published under this edition's date. Every command reads the
# instant once (`flightbag plan`) and is idempotent:
#
#   pending                lists `<product>/<date>` for every product whose edition in force is
#                          not on its Release and that the service already carries, as
#                          `editions=...`, and every edition in force that is or will be on its
#                          Release, as `seed=...`, in $GITHUB_OUTPUT (and on stdout)
#   build <product>/<date> harvests the edition (`flightbag build-charts`), checks the service
#                          did not change edition meanwhile, uploads the PMTiles and `.sha256`,
#                          then its manifest and `.cid.json`, which make the publisher list it
#   seed <product>/<date>  pushes the PMTiles on the Release to the pinning service as a CAR
#                          and pins it there, unless the service already holds it, records the
#                          pinned CID on the Release (`<artifact>.pinned.json`, which the
#                          publisher requires before it lists the product), then drops this
#                          product's pins of expired editions there
#   alarm                  fails when the edition in force of a product is not on its Release
#                          ALARM_HOURS after its effective time, naming the service's edition
#
# Environment:
#   FLIGHTBAG_BIN       flightbag CLI                          (default ./target/release/flightbag)
#   GH_BIN, REPO_SLUG   GitHub CLI and owner/repo              (default gh, $GITHUB_REPOSITORY)
#   NOW_UTC             instant override YYYY-MM-DDTHH:MM:SSZ  (default wall clock)
#   WORK_DIR            scratch directory                      (default dist)
#   ARCGIS_ITEMS_URL    ArcGIS item metadata base (default https://www.arcgis.com/sharing/rest/content/items)
#   CHART_THREADS       build: harvest threads                 (default 16)
#   ALARM_HOURS         alarm: hours after the effective time  (default 72)
#   IPFS_*              seed: as for `scripts/ipfs-pin.sh` and `scripts/ipfs-car.sh`
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/edition-products.sh
source "$ROOT/scripts/edition-products.sh"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"
# shellcheck source=scripts/ipfs-car.sh
source "$ROOT/scripts/ipfs-car.sh"

BIN="${FLIGHTBAG_BIN:-$ROOT/target/release/flightbag}"
GH="${GH_BIN:-gh}"
WORK="${WORK_DIR:-dist}/tile-charts"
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
tile_products() {
  local product
  for product in $PRODUCTS; do
    [ "$(product_build "$product")" != "tile-service" ] || echo "$product"
  done
}
in_force() { jq -r --arg g "$(product_cycle_grid "$2")" '.[$g].current.effective_date' <<<"$1"; }

# Whether airac-<date> carries what makes the publisher list the product: its manifest and the
# `.cid.json` that gives it an address. The asset list is read whole: `grep -q` closing the pipe
# early would fail it under pipefail.
release_has() {
  local assets
  assets="$("$GH" release view "airac-$1" --json assets --jq '.assets[].name' 2>/dev/null || true)"
  grep -qxF -- "$2" <<<"$assets"
}
release_lists() {
  local assets
  assets="$("$GH" release view "airac-$2" --json assets --jq '.assets[].name' 2>/dev/null || true)"
  grep -qxF -- "$(product_manifest "$1")" <<<"$assets" && grep -qxF -- "$(product_cid_record "$1")" <<<"$assets"
}

# The edition the service carries, as YYYY-MM-DD, from its item summary; nothing when the
# summary is unreadable or names no date, which callers treat as "not this edition".
service_edition() {
  local summary
  summary="$(curl -fsSL --max-time 60 "${ARCGIS_ITEMS_URL:-https://www.arcgis.com/sharing/rest/content/items}/$(product_tile_item "$1")?f=json" \
    | jq -r '.snippet // empty' 2>/dev/null || true)"
  [[ "$summary" =~ ([0-9]{1,2})[-/]([0-9]{1,2})[-/]([0-9]{4}|[0-9]{2})([^0-9]|$) ]] || return 0
  local year="${BASH_REMATCH[3]}"
  [ "${#year}" -eq 4 ] || year="20$year"
  printf '%s-%02d-%02d\n' "$year" "$((10#${BASH_REMATCH[1]}))" "$((10#${BASH_REMATCH[2]}))"
}

# Every listed edition in force is seeded on every run: a seed cut short is completed by the
# next one, and one that finds the service holding the edition sends nothing.
pending() {
  local plan product date carried editions=() seeds=()
  plan="$(plan_at "${NOW_UTC:-}")"
  for product in $(tile_products); do
    date="$(in_force "$plan" "$product")"
    if release_lists "$product" "$date"; then
      log "$product $date: listed on airac-$date"
      seeds+=("$product/$date")
      continue
    fi
    carried="$(service_edition "$product")"
    if [ "$carried" != "$date" ]; then
      log "$product $date: the tile service carries ${carried:-no readable edition}; waiting"
      continue
    fi
    log "$product $date: the tile service carries it"
    editions+=("$product/$date")
    seeds+=("$product/$date")
  done
  printf 'editions=%s\nseed=%s\n' "${editions[*]:-}" "${seeds[*]:-}" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
}

build() {
  local product="${1%%/*}" date="${1#*/}" plan series artifact dir carried
  series="$(product_chart_series "$product")" || die "'$product' is not a tile-service product"
  plan="$(plan_at "${NOW_UTC:-}")"
  [ "$(in_force "$plan" "$product")" = "$date" ] || die "$product $date is not the edition in force"
  release_lists "$product" "$date" && die "$product $date is already listed on airac-$date"
  carried="$(service_edition "$product")"
  [ "$carried" = "$date" ] || die "$product $date: the tile service carries ${carried:-no readable edition}"

  artifact="$(product_artifact "$product")"
  dir="$(mkdir -p "$WORK" && cd "$WORK" && pwd)/$date"
  rm -rf "$dir"
  mkdir -p "$dir"
  "$BIN" build-charts --series "$series" --cycle "$date" --threads "${CHART_THREADS:-16}" \
    --cache-dir "$WORK/cache" --out-dir "$dir" >/dev/null
  rm -rf "$WORK/cache"
  # A harvest takes long enough for the service to move to the next edition mid-way.
  carried="$(service_edition "$product")"
  [ "$carried" = "$date" ] || die "$product $date: the tile service moved to ${carried:-an unreadable edition} during the harvest"
  [ "$(jq -r '.effective_date' "$dir/$(product_manifest "$product")")" = "$date" ] \
    || die "$product $date: build-charts labelled another edition"

  if ! "$GH" release view "airac-$date" --json tagName >/dev/null 2>&1; then
    # `publish-editions.sh` lifts the prerelease flag once the edition is effective.
    "$GH" release create "airac-$date" --prerelease --latest=false \
      --title "Flightbag FAA editions — ${date} [Experimental Prototype]" \
      --notes "**EXPERIMENTAL PROTOTYPE — NOT FOR NAVIGATION OR FLIGHT.** Cycle-stamped FAA editions effective ${date}T09:01:00Z. Verify every artifact against its .sha256 companion."
  fi
  # The bytes go first: the manifest and `.cid.json` that `ipfs-pin.sh` uploads after them are
  # what the publisher lists, and seeding reads the bytes from the Release.
  "$GH" release upload "airac-$date" "$dir/$artifact" "$dir/$artifact.sha256" --clobber
  RELEASE_UPLOAD=true FLIGHTBAG_BIN="$BIN" "$ROOT/scripts/ipfs-pin.sh" "$dir"
  release_lists "$product" "$date" || die "$product $date: the records did not reach airac-$date"
  rm -rf "$dir"
}

# Adds `cid` to `<artifact>.pinned.json` on airac-<date>, keeping any CID recorded before, so the
# publisher lists the product: a storage "ipfs" entry has no other source, and one listed
# before the service holds it cannot be downloaded.
record_pinned() {
  local date="$1" artifact="$2" cid="$3" dir="$4" record="$4/$2.pinned.json"
  rm -f "$record"
  if release_has "$date" "$artifact.pinned.json"; then
    "$GH" release download "airac-$date" -p "$artifact.pinned.json" -D "$dir" --clobber >/dev/null
    jq -e --arg c "$cid" '.cids | index($c)' "$record" >/dev/null && return 0
  else
    jq -n '{schema_version: 1, cids: []}' >"$record"
  fi
  jq --arg c "$cid" '.cids += [$c]' "$record" >"$record.new" && mv "$record.new" "$record"
  "$GH" release upload "airac-$date" "$record" --clobber
  log "$artifact $date: recorded $cid as pinned"
}

# The pinning service cannot fetch from a CI runner, which accepts no inbound connection, so
# the PMTiles are pushed to it. Anything short of `pinned` fails, and the next run sends it again.
seed() {
  local product="${1%%/*}" date="${1#*/}" artifact dir cid plan prefix outcome=0
  : "${IPFS_PIN_SERVICE_URL:?seed needs IPFS_PIN_SERVICE_URL}" "${IPFS_PIN_SERVICE_TOKEN:?seed needs IPFS_PIN_SERVICE_TOKEN}"
  IPFS_PIN_SERVICE_URL="${IPFS_PIN_SERVICE_URL%/}"
  product_chart_series "$product" >/dev/null || die "'$product' is not a tile-service product"
  if ! release_lists "$product" "$date"; then
    log "$product $date: not on airac-$date, nothing to seed"
    return 0
  fi
  artifact="$(product_artifact "$product")"
  # Retention removes this product's pins requested by name, never the publisher's
  # (`flightbag-airac-<date>`) or the IPNS job's. A CAR import's pin carries a name Filebase
  # chooses (logged by `ipfs_car_await_pinned`) and is not removed here.
  prefix="flightbag-airac-$product-"
  dir="$(mkdir -p "$WORK/seed" && cd "$WORK/seed" && pwd)/$date"
  rm -rf "$dir"
  "$GH" release download "airac-$date" -p "$artifact" -p "$artifact.cid.json" -D "$dir"
  cid="$(jq -er '.cid' "$dir/$artifact.cid.json")" || die "$product $date: $artifact.cid.json names no CID"
  [ "$(sha256_of "$dir/$artifact")" = "$(jq -r '.sha256_hex' "$dir/$artifact.cid.json")" ] \
    || die "$product $date: $artifact does not match $artifact.cid.json"
  ipfs_car_push "$dir/$artifact" "$cid" || outcome=$?
  [ "$outcome" -ne 3 ] || die "$product $date: the pinning service refused the token"
  [ "$outcome" -eq 0 ] || die "$product $date: the pinning service does not hold $cid; the next run sends it again"
  log "$product $date: the pinning service holds $cid"
  record_pinned "$date" "$artifact" "$cid" "$dir"
  rm -rf "$dir"

  # A pin is dropped only once its edition has expired: its date is before the one in force.
  plan="$(plan_at "${NOW_UTC:-}")"
  : >"$WORK/seed/keep"
  IPFS_PIN_PREFIX="$prefix"
  ipfs_unpin_expired "$(in_force "$plan" "$product")" "$WORK/seed/keep"
}

alarm() {
  local plan now product cycle date due carried missing=0
  plan="$(plan_at "${NOW_UTC:-}")"
  now="$(jq -n --arg t "${NOW_UTC:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}" '$t | fromdateiso8601')"
  for product in $(tile_products); do
    cycle="$(jq -c --arg g "$(product_cycle_grid "$product")" '.[$g].current' <<<"$plan")"
    date="$(jq -r '.effective_date' <<<"$cycle")"
    due="$(jq -r --argjson h "${ALARM_HOURS:-72}" '(.effective_from_utc | fromdateiso8601) + $h * 3600' <<<"$cycle")"
    if release_lists "$product" "$date"; then
      log "$product $date: listed on airac-$date"
    elif [ "$now" -lt "$due" ]; then
      log "$product $date: due on airac-$date by $(jq -rn --argjson t "$due" '$t | todate')"
    else
      carried="$(service_edition "$product")"
      if [ "$carried" = "$date" ]; then
        echo "::error::$product $date is not on Release airac-$date although the tile service carries it; the build is failing" >&2
      else
        echo "::error::$product $date is not on Release airac-$date: the tile service still carries ${carried:-no readable edition}" >&2
      fi
      missing=$((missing + 1))
    fi
  done
  [ "$missing" -eq 0 ]
}

case "${1:-}" in
  pending) pending ;;
  build) build "${2:?usage: publish-tile-charts.sh build <product>/<date>}" ;;
  seed) seed "${2:?usage: publish-tile-charts.sh seed <product>/<date>}" ;;
  alarm) alarm ;;
  *) die "usage: publish-tile-charts.sh pending | build <product>/<date> | seed <product>/<date> | alarm" ;;
esac
