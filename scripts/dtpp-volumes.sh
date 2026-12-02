# shellcheck shell=bash
# The complete d-TPP edition, one `FBDTPP01` pack per FAA volume (`dtpp-<slug>.bin`, authority
# `faa_dtpp_volume`); sourced by `publish-editions.sh` and `publish-dtpp-volumes.sh`, never
# executed. `publish-dtpp-volumes.sh` builds and uploads an edition as soon as the FAA posts it,
# each pack as a Release asset beside its `.sha256`, `.cid.json` and `dtpp_volume.<slug>.json`,
# and the marker last; the edition publisher lists the packs the marker names.

DTPP_VOLUME_AUTHORITY="faa_dtpp_volume"
DTPP_VOLUME_GRID="faa_nasr_28_day"
DTPP_VOLUME_MARKER="dtpp_volumes.upstream.json"

# AERONAV_URL replaces the host so the guards can serve an edition from disk.
dtpp_metafile_url() { echo "${AERONAV_URL:-https://aeronav.faa.gov}/d-tpp/$1/xml_data/d-TPP_Metafile.xml"; }

# NASR 28-day subscription effective on `date` (YYYY-MM-DD), whose airport positions give each
# volume manifest its `coverage`; NFDC_URL replaces the host as AERONAV_URL does.
nasr_zip_url() { echo "${NFDC_URL:-https://nfdc.faa.gov}/webContent/28DaySub/28DaySubscription_Effective_$1.zip"; }

# Bulk archive `letter` of the edition effective on `date` (YYYY-MM-DD): the FAA names them
# after the effective date as YYMMDD and letters them from A.
dtpp_bulk_zip_url() {
  local letter="$1" date="$2"
  echo "${AERONAV_URL:-https://aeronav.faa.gov}/upload_313-d/terminal/DDTPP${letter}_${date:2:2}${date:5:2}${date:8:2}.zip"
}

# Lists the volume packs of Release `tag` in `dir`: every pack companion is fetched (the cycle
# directory links them all), and the volume manifests only when the marker shows the upload
# completed and the edition can still be effective. A manifest the marker does not name (left
# from an earlier upload), or whose companion describes other bytes, is not listed.
collect_dtpp_volumes() {
  local plan="$1" tag="$2" dir="$3" assets="$4" date="${2#airac-}" name file named
  if grep -q '^dtpp-.*\.cid\.json$' <<<"$assets"; then
    "$GH" release download "$tag" -p 'dtpp-*.cid.json' -D "$dir" --clobber >/dev/null
  fi
  [[ "$date" < "$(jq -r --arg g "$DTPP_VOLUME_GRID" '.[$g].current.effective_date' <<<"$plan")" ]] && return 0
  has_line "$assets" "$DTPP_VOLUME_MARKER" || return 0
  mkdir -p "$dir/.dtpp-volumes"
  "$GH" release download "$tag" -p "$DTPP_VOLUME_MARKER" -D "$dir/.dtpp-volumes" --clobber >/dev/null || return 0
  named="$(jq -r '.files[].file' "$dir/.dtpp-volumes/$DTPP_VOLUME_MARKER")"
  rm -rf "$dir/.dtpp-volumes"
  "$GH" release download "$tag" -p 'dtpp_volume.*.json' -D "$dir" --clobber >/dev/null || return 0
  for name in "$dir"/dtpp_volume.*.json; do
    [ -f "$name" ] || continue
    file="$(basename "$name" .json)"
    file="dtpp-${file#dtpp_volume.}.bin"
    if ! has_line "$named" "$file" || [ "$(jq -r '.dtpp_binary.file' "$name")" != "$file" ]; then
      rm -f "$name"
    elif [ "$(jq -r '.sha256_hex' "$dir/$file.cid.json" 2>/dev/null || true)" \
      != "$(jq -r '.dtpp_binary.sha256_hex' "$name")" ]; then
      warn "d-TPP volumes $date: $file.cid.json does not describe the pack of $(basename "$name"); not listed"
      rm -f "$name"
    fi
  done
}
