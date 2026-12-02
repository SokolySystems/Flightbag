# shellcheck shell=bash
# Chart-set side of the edition publisher; sourced by `publish-editions.sh`, never executed.
# The set table lives in `edition-products.sh`; sets are published with `publish-chart-set.sh`,
# from CI by `publish-chart-set-auto.sh`.

# Lists the sheets of chart set `chart_set` from Release `tag` in `dir`: every sheet companion is
# fetched (the cycle directory links them all), and the sheet manifests only when the set's
# marker shows the upload completed and the set's edition can still be effective. A sheet
# whose companion describes other bytes than its manifest is not listed.
collect_chart_set() {
  local plan="$1" chart_set="$2" tag="$3" dir="$4" assets="$5" date="${3#airac-}"
  local authority prefix name artifact
  authority="$(chart_set_authority "$chart_set")"
  prefix="$(chart_set_prefix "$chart_set")"
  if grep -q "^${prefix}.*\.cid\.json\$" <<<"$assets"; then
    "$GH" release download "$tag" -p "${prefix}*.cid.json" -D "$dir" --clobber >/dev/null
  fi
  [[ "$date" < "$(jq -r --arg g "$(chart_set_cycle_grid "$chart_set")" '.[$g].current.effective_date' <<<"$plan")" ]] && return 0
  has_line "$assets" "$(chart_set_marker "$chart_set")" || return 0
  "$GH" release download "$tag" -p "chart_${authority}.*.json" -D "$dir" --clobber >/dev/null || return 0
  for name in "$dir"/chart_"$authority".*.json; do
    [ -f "$name" ] || continue
    artifact="$(jq -r '.chart_pmtiles.file' "$name")"
    if [ "$(jq -r '.sha256_hex' "$dir/$artifact.cid.json" 2>/dev/null || true)" \
      != "$(jq -r '.chart_pmtiles.sha256_hex' "$name")" ]; then
      warn "$chart_set $date: $artifact.cid.json does not describe the sheet of $(basename "$name"); not listed"
      rm -f "$name"
    fi
  done
}
