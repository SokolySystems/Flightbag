#!/usr/bin/env bash
# Imports the product IPNS keys into a Kubo node and proves each one signs for the name that
# clients follow:
#
#   IPFS_KUBO_RPC_URL=http://127.0.0.1:5001 IPNS_KEY_FAA_NASR=<base64> … scripts/ipns-import-keys.sh
#
# Every authority in the names file needs IPNS_KEY_<AUTHORITY> (upper case): the base64 of
# `ipfs key export` for the key `flightbag-<authority>`, imported under that key name. A key
# that is missing, unreadable, or signs for a name other than the one listed fails the run
# before anything is signed, so a mistyped secret can never publish under a name no client
# follows. Key bytes exist on disk only inside a private directory removed on exit.
#
# Environment:
#   IPFS_KUBO_RPC_URL    Kubo RPC API to import into (required)
#   IPFS_KUBO_RPC_TOKEN  bearer token of that API
#   IPNS_NAMES_FILE      authority -> IPNS name map (default ipns-names.json)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

: "${IPFS_KUBO_RPC_URL:?set IPFS_KUBO_RPC_URL to the Kubo RPC API to import into}"
NAMES="${IPNS_NAMES_FILE:-$ROOT/ipns-names.json}"

work="$(umask 077 && mktemp -d)"
trap 'rm -rf "$work"' EXIT

failed=0
while IFS=$'\t' read -r authority expected; do
  var="IPNS_KEY_$(tr '[:lower:]' '[:upper:]' <<<"$authority")"
  if [ -z "${!var:-}" ]; then
    echo "error: $var is not set; $authority cannot be signed" >&2
    failed=1
    continue
  fi
  if ! base64 -d <<<"${!var}" >"$work/key" 2>/dev/null || [ ! -s "$work/key" ]; then
    echo "error: $var is not a base64 key export" >&2
    failed=1
    continue
  fi
  id="$(kubo "key/import?arg=flightbag-$authority&ipns-base=base36" --max-time 60 \
    -F "file=@$work/key" 2>/dev/null | jq -r '.Id // empty' || true)"
  rm -f "$work/key"
  if [ -z "$id" ]; then
    echo "error: the node rejected $var" >&2
    failed=1
  elif [ "$id" != "$expected" ]; then
    echo "error: $var signs for $id, but $(basename "$NAMES") lists $expected for $authority" >&2
    failed=1
  fi
done < <(jq -r 'to_entries[] | [.key, .value] | @tsv' "$NAMES")
[ "$failed" = 0 ] || exit 1
echo "==> every key signs for its listed name" >&2
