#!/usr/bin/env bash
# Publishes one IPNS name per manifest authority, so a client can follow a product at a fixed
# address across cycles without a new build:
#
#   IPFS_KUBO_RPC_URL=http://127.0.0.1:5001 scripts/ipns-publish.sh <manifest>...
#
# Each <manifest> (a file or an http(s) URL) is a rolling manifest; for every authority, the
# first manifest that lists it supplies all of its entries. Each authority's entries become a
# product manifest of the same shape (`schema_version`, `disclaimer`, `ipfs`, `entries`) that
# is pinned as `flightbag-ipns/<authority>` and published under the Kubo key
# `flightbag-<authority>`, only when its CID changed since the last run. The product manifest
# it replaces is then unpinned. Prints `{authority: name}` for every published authority.
#
# Keys are never created here: a key that exists nowhere but on the node would be lost with
# it, so each is generated and backed up by an operator first (`ipfs key gen`, then
# `ipfs key export`). An authority without its key is reported and skipped.
#
# Kubo republishes every record while it runs; IPNS_LIFETIME only bounds how long a copy that
# a DHT peer still holds stays valid while the node is down.
#
# Environment:
#   IPFS_KUBO_RPC_URL    Kubo RPC API holding the keys (required)
#   IPFS_KUBO_RPC_TOKEN  bearer token of that API
#   IPNS_STATE_DIR       last published CID per authority (default ~/.flightbag-ipns)
#   IPNS_LIFETIME        record lifetime (default 8760h)
#   IPNS_TTL             how long resolvers may cache a record (default 1h)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

: "${IPFS_KUBO_RPC_URL:?set IPFS_KUBO_RPC_URL to the Kubo RPC API holding the keys}"
STATE="${IPNS_STATE_DIR:-$HOME/.flightbag-ipns}"
LIFETIME="${IPNS_LIFETIME:-8760h}"
TTL="${IPNS_TTL:-1h}"
PIN_PREFIX="flightbag-ipns/"
[ "$#" -gt 0 ] || { echo "usage: ipns-publish.sh <manifest>..." >&2; exit 2; }

log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$STATE"

sources=()
for source in "$@"; do
  local_copy="$work/source-${#sources[@]}.json"
  case "$source" in
    http://* | https://*) curl -fsSL --max-time 60 -o "$local_copy" "$source" ;;
    *) cp "$source" "$local_copy" ;;
  esac
  jq -e '.entries | type == "array"' "$local_copy" >/dev/null || { echo "error: $source is not a rolling manifest" >&2; exit 1; }
  sources+=("$local_copy")
done

# One product manifest per authority, entries kept in the order the source lists them.
jq -s '
  reduce .[] as $m ({}; reduce ($m.entries[] | .authority) as $a (.;
    if has($a) then . else .[$a] = {schema_version: 2, disclaimer: $m.disclaimer,
      ipfs: $m.ipfs, entries: [$m.entries[] | select(.authority == $a)]} end))' \
  "${sources[@]}" >"$work/products.json"

keys="$(kubo "key/list?l=true" --max-time 60 | jq -c '[.Keys[] | {(.Name): .Id}] | add // {}')"
names="{}"
while IFS= read -r authority; do
  key="flightbag-$authority"
  name="$(jq -r --arg k "$key" '.[$k] // empty' <<<"$keys")"
  if [ -z "$name" ]; then
    warn "no key $key on the node; $authority is not published"
    continue
  fi
  product="$work/$authority.json"
  jq --arg a "$authority" '.[$a]' "$work/products.json" >"$product"
  cid="$(kubo_add "$product" "$PIN_PREFIX$authority")"
  [ -n "$cid" ] && [ "$cid" != "null" ] || { echo "error: adding the $authority manifest failed" >&2; exit 1; }
  previous="$(cat "$STATE/$authority.cid" 2>/dev/null || true)"
  if [ "$previous" != "$cid" ]; then
    log "publishing $authority ($cid) as $name"
    kubo "name/publish?arg=/ipfs/$cid&key=$key&lifetime=$LIFETIME&ttl=$TTL&allow-offline=true" \
      --max-time 300 >/dev/null
    printf '%s\n' "$cid" >"$STATE/$authority.cid"
    if [ -n "$previous" ]; then
      kubo "pin/rm?arg=$previous&recursive=true" --max-time 120 >/dev/null \
        || warn "unpinning the previous $authority manifest $previous failed"
    fi
  fi
  names="$(jq --arg a "$authority" --arg n "$name" '. + {($a): $n}' <<<"$names")"
done < <(jq -r 'keys[]' "$work/products.json")
jq -S . <<<"$names"
