#!/usr/bin/env bash
# Keeps a remote pinning service holding everything the product IPNS names point at: each
# product manifest and every file it lists, pinned by CID under names that start with
# `flightbag-ipns/`. A service may require names unique per bucket, and a product lists the
# same file name for each edition, so a file's pin name carries its effective date:
#
#   IPFS_KUBO_RPC_URL=… IPFS_PIN_SERVICE_URL=… IPFS_PIN_SERVICE_TOKEN=… \
#     scripts/ipns-pin-service.sh <names.json> <state-dir>
#
# <names.json> maps every product authority to its IPNS name (`ipns-names.json`). <state-dir>
# holds <authority>.cid, the product manifest CID, of each authority this run signed
# (`ipns-publish.sh`). Any other name is signed elsewhere, such as the operator's node for charts
# not on Releases, and is resolved on the network instead, so that what every listed name
# points at stays pinned whoever signs it. When a name does not resolve, or its manifest cannot
# be fetched, that product's pins are kept as they are for this run. Pins are requested, not
# awaited. The service fetches from any provider (the
# operator's node keeps every file), and a later run finds the request still open instead of
# adding another. A failed request is replaced. A pin under the prefix whose CID no product
# lists any more is removed, so the service holds the current and upcoming editions only.
# A token the service refuses fails the run; every other failure is a warning, retried next run.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

: "${IPFS_KUBO_RPC_URL:?set IPFS_KUBO_RPC_URL to the node holding the product manifests}"
: "${IPFS_PIN_SERVICE_URL:?set IPFS_PIN_SERVICE_URL}"
: "${IPFS_PIN_SERVICE_TOKEN:?set IPFS_PIN_SERVICE_TOKEN}"
[ "$#" -eq 2 ] || { echo "usage: ipns-pin-service.sh <names.json> <state-dir>" >&2; exit 2; }
NAMES="$1"
STATE="$2"
PREFIX="flightbag-ipns/"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if ! psa GET "/pins?limit=1" >/dev/null 2>"$work/auth"; then
  echo "error: the pinning service refused the request: $(cat "$work/auth")" >&2
  exit 1
fi

# CID, pin name: one line per product manifest and per listed file, first name kept.
: >"$work/listed"
: >"$work/kept" # authorities whose pins this run leaves alone
while IFS=$'\t' read -r authority name; do
  if [ -s "$STATE/$authority.cid" ]; then
    cid="$(cat "$STATE/$authority.cid")"
  elif ! cid="$(kubo "name/resolve?arg=$name&nocache=true" --max-time 120 2>/dev/null | jq -er '.Path | ltrimstr("/ipfs/")')"; then
    warn "$authority ($name) does not resolve; its pins are kept as they are"
    echo "$authority" >>"$work/kept"
    continue
  fi
  if ! kubo "cat?arg=$cid" --max-time 120 >"$work/product.json" 2>/dev/null \
    || ! jq -e '.entries | type == "array"' "$work/product.json" >/dev/null 2>&1; then
    warn "the $authority product manifest $cid could not be read; its pins are kept as they are"
    echo "$authority" >>"$work/kept"
    continue
  fi
  printf '%s\t%s\n' "$cid" "$PREFIX$authority" >>"$work/listed"
  jq -r --arg p "$PREFIX$authority/" \
    '.entries[] | select(.ipfs_cid) | [.ipfs_cid, $p + (.effective_date // "undated") + "/" + .file] | @tsv' \
    "$work/product.json" >>"$work/listed"
done < <(jq -r 'to_entries[] | [.key, .value] | @tsv' "$NAMES")
sort -t $'\t' -k1,1 -u "$work/listed" >"$work/wanted"

psa GET "/pins?name=$PREFIX&match=partial&status=queued,pinning,pinned,failed&limit=1000" \
  | jq -r '.results[] | [.pin.cid, .requestid, .status, .pin.name] | @tsv' >"$work/held"
origins="$(kubo id --max-time 30 | jq -c '[.Addresses[]? | select(test("/(127\\.0\\.0\\.1|::1)/") | not)] | .[:20]')"
# Request IDs this run already deleted or replaced; the first line keeps the file non-empty, so
# that awk can tell it from the held list.
echo "-" >"$work/settled"

# `request status` of the first held pin whose column $1 equals $2 and that this run has not
# settled yet.
held_by() {
  awk -F'\t' -v col="$1" -v want="$2" 'NR == FNR { settled[$1]; next }
    $col == want && !($2 in settled) { print $2, $3; exit }' "$work/settled" "$work/held"
}
pin_body() { jq -cn --arg cid "$1" --arg name "$2" --argjson origins "$origins" '{cid: $cid, name: $name, origins: $origins}'; }

held=0 requested=0 replaced=0 removed=0 failed=0
while IFS=$'\t' read -r cid name; do
  request="" status=""
  read -r request status < <(held_by 1 "$cid") || true
  case "$status" in
    queued | pinning | pinned)
      held=$((held + 1))
      continue
      ;;
    failed)
      psa DELETE "/pins/$request" >/dev/null || true
      echo "$request" >>"$work/settled"
      ;;
  esac
  # A name the service already holds for another CID (the previous edition of this file, or
  # of the product manifest) is moved to the new CID: a second pin under it is refused.
  request="" status=""
  read -r request status < <(held_by 4 "$name") || true
  if [ -n "$request" ]; then
    if pin_body "$cid" "$name" | psa POST "/pins/$request" --data-binary @- >/dev/null; then
      echo "$request" >>"$work/settled"
      replaced=$((replaced + 1))
      continue
    fi
  elif pin_body "$cid" "$name" | psa POST /pins --data-binary @- >/dev/null; then
    requested=$((requested + 1))
    continue
  fi
  warn "pinning $name ($cid) was not accepted; the next run asks again"
  failed=$((failed + 1))
done <"$work/wanted"

while IFS=$'\t' read -r cid request _ name; do
  grep -q "^$cid"$'\t' "$work/wanted" && continue
  grep -qx "$request" "$work/settled" && continue
  authority="${name#"$PREFIX"}"
  grep -qx "${authority%%/*}" "$work/kept" && continue
  if psa DELETE "/pins/$request" >/dev/null; then
    removed=$((removed + 1))
  else
    warn "removing the pin of $cid failed; the next run tries again"
  fi
done <"$work/held"
log "pinning service: $held already held, $requested requested, $replaced replaced, $removed removed, $failed not accepted"
