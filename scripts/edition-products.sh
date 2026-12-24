# shellcheck shell=bash
# Product table of the edition publisher; sourced, never executed.
#
# One row per product of one authority, spread over the functions below. Supporting another
# product means adding its row to each function and, for a product the publisher builds, its
# `flightbag probe-<name>` and `flightbag build-<name>` subcommands.

PRODUCTS="nasr waypoints cifp dtpp airport_surface vfr_sectional vfr_terminal ifr_low ifr_high"

product_artifact() {
  case "$1" in
    nasr) echo "airspace.pmtiles" ;;
    waypoints) echo "nasr_waypoints.bin" ;;
    cifp) echo "cifp_procedures.bin" ;;
    dtpp) echo "dtpp_plates.bin" ;;
    airport_surface) echo "airport_surface.pmtiles" ;;
    vfr_sectional | vfr_terminal | ifr_low | ifr_high) echo "$1.pmtiles" ;;
    *) return 1 ;;
  esac
}

product_manifest() {
  case "$1" in
    nasr) echo "manifest.json" ;;
    waypoints) echo "waypoints_faa_nasr_waypoints.json" ;;
    cifp) echo "cifp_faa_cifp.json" ;;
    dtpp) echo "dtpp_faa_dtpp.json" ;;
    airport_surface) echo "airport_surface_faa_airport_surface.json" ;;
    vfr_sectional | vfr_terminal | ifr_low | ifr_high) echo "chart_faa_$1.json" ;;
    *) return 1 ;;
  esac
}

product_authority() {
  case "$1" in
    waypoints) echo "faa_nasr_waypoints" ;;
    nasr | cifp | dtpp | airport_surface | vfr_sectional | vfr_terminal | ifr_low | ifr_high) echo "faa_$1" ;;
    *) return 1 ;;
  esac
}

# Where the artifact bytes are published.
#   release  Release asset, copied to the static site when small enough.
#   ipfs     IPFS only: too large for the static site and useless to a browser as a Release
#            asset, which is served without CORS headers. Its Release carries the manifest, the
#            `.sha256` and the `.cid.json` companion, and the bytes are fetched by CID.
product_storage() {
  case "$1" in
    nasr | waypoints | cifp | dtpp | airport_surface) echo "release" ;;
    vfr_sectional | vfr_terminal | ifr_low | ifr_high) echo "ipfs" ;;
    *) return 1 ;;
  esac
}

# Who builds an edition.
#   auto          the publisher, as soon as the authority posts it.
#   tile-service  `publish-tile-charts.sh`, from the chart tile service, which serves only the
#                 edition in force: an edition is built once the service says it carries it, so
#                 there is never an upcoming one, and the publisher lists only the current one.
#   manual        an operator. Such an edition is listed once its manifest and companions are on
#                 the cycle's Release.
product_build() {
  case "$1" in
    nasr | waypoints | cifp | dtpp | airport_surface) echo "auto" ;;
    vfr_terminal | ifr_low | ifr_high) echo "tile-service" ;;
    vfr_sectional) echo "manual" ;;
    *) return 1 ;;
  esac
}

# `flightbag build-charts --series` of a tile-service product, and the ArcGIS item whose
# summary names the edition the service carries ("Updated with the latest charts on <date>").
# The MapServer's own `documentInfo.subject` is not updated with the tiles, so it is not used.
product_chart_series() {
  case "$1" in
    vfr_terminal) echo "vfr-terminal" ;;
    ifr_low) echo "ifr-low" ;;
    ifr_high) echo "ifr-high" ;;
    *) return 1 ;;
  esac
}
product_tile_item() {
  case "$1" in
    vfr_terminal) echo "ba711890a6f24720bf63a77c5aeb1e64" ;;
    ifr_low) echo "97ab03c55bb442b897daeba53a5cc85d" ;;
    ifr_high) echo "0cb4491ce486481e9d81de2234b13332" ;;
    *) return 1 ;;
  esac
}

# Key of the cycle grid in `flightbag plan` that the product follows.
product_cycle_grid() {
  case "$1" in
    nasr | waypoints | cifp | dtpp | airport_surface) echo "faa_nasr_28_day" ;;
    vfr_sectional | vfr_terminal | ifr_low | ifr_high) echo "faa_charts_56_day" ;;
    *) return 1 ;;
  esac
}

# The marker records the upstream validators an edition was built from. It is deleted before
# and uploaded after the edition's other assets, so its presence means the upload completed.
product_marker() { echo "$1.upstream.json"; }

product_cid_record() { echo "$(product_artifact "$1").cid.json"; }

# Whether `<artifact>.pinned.json` on <tag> names the CID of <record>, as the seed writes once the
# pinning service holds it. A tile-service artifact listed before that has no provider at all.
# Arguments: <tag> <asset list> <artifact> <record>; uses the caller's `$GH`, `$WORK`, `has_line`.
ipfs_only_pinned() {
  has_line "$2" "$3.pinned.json" || return 1
  "$GH" release download "$1" -p "$3.pinned.json" -D "$WORK/pinned/$1" --clobber >/dev/null \
    && jq -e --arg c "$(jq -r '.cid' "$4")" '.cids | index($c)' "$WORK/pinned/$1/$3.pinned.json" >/dev/null
}

# --- Chart sets ----------------------------------------------------------------------------
# A series published sheet by sheet: `chartpack-build --split-dir` writes one pack per sheet
# and `flightbag chart-set` lays them out as cycle artifacts, each with its `.sha256`, its
# `.cid.json` and a `chart_<authority>.<sheet>.json` manifest (storage `release_only`: Release
# assets kept off the static site). The chart-set workflow builds and uploads a set once its
# bundle is posted (`scripts/publish-chart-set-auto.sh`, through `scripts/publish-chart-set.sh`,
# which an operator can also run); the set's marker is uploaded last, so its presence means
# every sheet of the set is on the Release, and only then are the sheets listed.

CHART_SETS="vfr_sectional_chartpack"

chart_set_authority() {
  case "$1" in
    vfr_sectional_chartpack) echo "faa_vfr_sectional_chartpack" ;;
    *) return 1 ;;
  esac
}

# Keeps the sheet files of a set apart from every other artifact of the flat cycle directory.
chart_set_prefix() {
  case "$1" in
    vfr_sectional_chartpack) echo "sectional-" ;;
    *) return 1 ;;
  esac
}

chart_set_cycle_grid() {
  case "$1" in
    vfr_sectional_chartpack) echo "faa_charts_56_day" ;;
    *) return 1 ;;
  esac
}

chart_set_marker() { echo "$1.upstream.json"; }

# --- Chart-set upstream and encoder (`publish-chart-set-auto.sh`) -----------------------------
# Where the authority posts the bundle of the edition whose `flightbag plan` folder date is $2.
# AERONAV_URL replaces the host so the guards can serve a bundle from disk.
chart_set_upstream_url() {
  case "$1" in
    vfr_sectional_chartpack) echo "${AERONAV_URL:-https://aeronav.faa.gov}/visual/$2/All_Files/Sectional.zip" ;;
    *) return 1 ;;
  esac
}

# The authority named in the provenance the encoder embeds in every sheet and its catalogue.
# Sheet bytes, and so their CIDs, depend on it.
chart_set_upstream_authority() {
  case "$1" in
    vfr_sectional_chartpack) echo "faa_vfr_sectional" ;;
    *) return 1 ;;
  esac
}

# `chartpack-build` arguments besides the bundle, the output and the provenance, one per line.
# Paths are relative to the encoder's source tree, which carries the reviewed overrides.
chart_set_encoder_args() {
  case "$1" in
    vfr_sectional_chartpack)
      printf '%s\n' --body earth --profile faa-sectional \
        --overrides crates/maplibre-chartpack-build/overrides/faa-sectional.json \
        --title "FAA VFR Sectional Charts"
      ;;
    *) return 1 ;;
  esac
}

# What the marker of an edition records of the probe on stdin: the edition is rebuilt when it
# differs. ETags are left out: they can differ between the mirrors behind one upstream host,
# which would read as a re-post on every run. A probe that names the artifact format it builds
# adds it, so a new format rebuilds that product's listed editions the way a re-post does; one
# that names a correction adds its number, which rebuilds that edition alone. The markers of
# every other product stay as they are.
edition_fingerprint() {
  jq -cS '{url, last_modified: .upstream.last_modified, size_bytes: .upstream.size_bytes}
    + (if .artifact_format then {artifact_format} else {} end)
    + (if .correction then {correction: .correction.number} else {} end)'
}

# The upstream SHA-256 digests a manifest records (`upstream_sha256_hex`, or `sha256_hex` of an
# `upstream_*` object), sorted and comma-joined; empty when it records none.
upstream_inputs() {
  jq -r '[.upstream_sha256_hex // empty,
    (to_entries[] | select(.key | startswith("upstream_")) | .value | objects | .sha256_hex // empty)]
    | sort | join(",")' "$1" 2>/dev/null || true
}

# The number of the correction a manifest records, 0 when it records none.
manifest_correction() { jq -r '.correction.number // 0' "$1" 2>/dev/null || echo 0; }

# Decides whether the edition just built in `out` may replace the published one: yes when the
# Release holds none, when it carries a higher correction, or when the upstream input changed
# (the last two loudly: the CID changes). A lower correction never replaces a higher one, since
# consumers would refuse it. While the published manifest cannot be read, neither is known, so
# the published bytes stay and the next run tries again. From the same input and correction it
# refreshes only the posting marker and returns 1, so the published bytes stay.
# Arguments: <product> <date> <slot> <out> <fingerprint> <asset list>; uses the caller's `$GH`,
# `$WORK`, `has_line`, `log`, `warn`, `problem` and `gh_write`.
may_replace_published() {
  local product="$1" date="$2" slot="$3" out="$4" fingerprint="$5" assets="$6"
  local tag="airac-$2" artifact manifest marker published="$WORK/published/$2" before after
  local corrected_before corrected_after
  artifact="$(product_artifact "$product")"
  manifest="$(product_manifest "$product")"
  marker="$(product_marker "$product")"
  has_line "$assets" "$artifact" && has_line "$assets" "$manifest" || return 0
  mkdir -p "$published"
  if ! "$GH" release download "$tag" -p "$manifest" -D "$published" --clobber >/dev/null 2>&1 \
    || ! jq -e 'type == "object"' "$published/$manifest" >/dev/null 2>&1; then
    problem "$slot" "$product $date: the published $manifest cannot be read; keeping the published $artifact"
    return 1
  fi
  before="$(upstream_inputs "$published/$manifest")"
  after="$(upstream_inputs "$out/$manifest")"
  corrected_before="$(manifest_correction "$published/$manifest")"
  corrected_after="$(manifest_correction "$out/$manifest")"
  if [ "$corrected_after" -gt "$corrected_before" ]; then
    warn "$product $date ($slot): correction $corrected_after replaces the published $artifact, its CID changes: $(jq -r '.correction.reason' "$out/$manifest")"
    return 0
  fi
  if [ "$corrected_after" -lt "$corrected_before" ]; then
    problem "$slot" "$product $date: the published $artifact carries correction $corrected_before and this build only $corrected_after; keeping the published one"
    return 1
  fi
  if [ -z "$before" ]; then
    # A manifest without its upstream input cannot be listed, so nothing consumes those bytes.
    warn "$product $date ($slot): the published $manifest records no upstream input; replacing $artifact"
    return 0
  fi
  if [ -n "$after" ] && [ "$before" != "$after" ]; then
    warn "$product $date ($slot): upstream input changed ($before -> $after); replacing the published $artifact, its CID changes"
    return 0
  fi
  if [ -z "$after" ]; then
    warn "$product $date ($slot): the build records no upstream input; keeping the published $artifact"
  else
    log "$product $date ($slot): upstream input unchanged; keeping the published $artifact"
  fi
  printf '%s\n' "$fingerprint" >"$out/$marker"
  gh_write release upload "$tag" "$out/$marker" --clobber \
    || problem "$slot" "$product $date: uploading $marker failed"
  return 1
}

# Lists Release tags with retries so a transient GitHub API error does not read as zero releases.
gh_release_list() {
  local attempt=1 out
  while true; do
    if out="$("$GH" release list --limit 200 --json tagName --jq '.[].tagName')"; then
      printf '%s\n' "$out"
      return 0
    fi
    if [ "$attempt" -ge 3 ]; then
      echo "::error::gh release list failed after $attempt attempts" >&2
      return 1
    fi
    warn "gh release list failed (attempt $attempt); retrying"
    sleep "${GH_RETRY_DELAY_SECS:-2}"
    attempt=$((attempt + 1))
  done
}
