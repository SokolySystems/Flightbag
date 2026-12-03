#!/usr/bin/env bash
# The keyed step of the scheduled publisher. It starts a throwaway Kubo node, imports the product
# IPNS keys (`scripts/ipns-import-keys.sh` checks each against `ipns-names.json`) and, with
# IPNS_CI_PUBLISH=true, signs every product name listed in the published rolling manifest
# (`scripts/ipns-publish.sh`). The signed records and product manifests then go to the
# `flightbag-ipns` Release as <authority>.ipns-record and <authority>.car, so that a node
# without the keys can pin the manifests (`ipfs dag import`) and keep serving the records
# (`ipfs name put`) between runs.
#
# A runner keeps no state, so every run signs every name again. That costs one record per name
# and keeps each record's validity a full lifetime away from expiry while the schedule runs.
#
# Environment:
#   IPNS_KEY_<AUTHORITY>  the keys (see `scripts/ipns-import-keys.sh`)
#   IPNS_CI_PUBLISH       true signs and broadcasts; anything else only checks the keys
#   IPFS_PIN_SERVICE_URL, IPFS_PIN_SERVICE_TOKEN  when the token is set, every signed product
#                         manifest is pushed to the pinning service (`scripts/ipns-push-manifests.sh`),
#                         and it is kept holding what the names point at (`scripts/ipns-pin-service.sh`)
#   IPFS_RPC_IMPORT_URL   the service's RPC root for those pushes (`scripts/ipfs-car.sh`)
#   GH_TOKEN, GITHUB_REPOSITORY  Release upload
#   MANIFEST_URL          rolling manifest (default: this repository's flightbag-manifest)
#   IPFS_BIN              Kubo binary (default ipfs)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"

: "${GITHUB_REPOSITORY:?set GITHUB_REPOSITORY to owner/name}"
MANIFEST_URL="${MANIFEST_URL:-https://github.com/$GITHUB_REPOSITORY/releases/download/flightbag-manifest/manifest.json}"
RELEASE_TAG="flightbag-ipns"
# A fresh node needs peers before a DHT put can land; publishing proceeds after this wait
# either way, because delegated HTTP publishers receive the record without any.
PEER_WAIT_S="${IPNS_PEER_WAIT_S:-60}"

IPFS_KUBO_RPC_URL=""
IPFS_SCRATCH="$(umask 077 && mktemp -d)"
trap ipfs_teardown EXIT
ipfs_start_ephemeral_node || { echo "error: the throwaway Kubo node did not start" >&2; exit 1; }
export IPFS_KUBO_RPC_URL

"$ROOT/scripts/ipns-import-keys.sh"
if [ "${IPNS_CI_PUBLISH:-}" != "true" ]; then
  log "IPNS_CI_PUBLISH is not true: keys checked, nothing signed"
  exit 0
fi

waited=0
while [ "$waited" -lt "$PEER_WAIT_S" ]; do
  peers="$(kubo "swarm/peers" --max-time 10 | jq '.Peers // [] | length' || echo 0)"
  [ "$peers" -lt 20 ] || break
  sleep 5
  waited=$((waited + 5))
done
log "IPNS: publishing with ${peers:-0} peers connected"

export IPNS_STATE_DIR="$IPFS_SCRATCH/state" IPNS_EXPORT_DIR="$IPFS_SCRATCH/export"
mkdir -p "$IPNS_EXPORT_DIR"
"$ROOT/scripts/ipns-publish.sh" "$MANIFEST_URL" >"$IPNS_EXPORT_DIR/names.json"
jq -e --slurpfile listed "${IPNS_NAMES_FILE:-$ROOT/ipns-names.json}" \
  'to_entries | all(.value == $listed[0][.key])' "$IPNS_EXPORT_DIR/names.json" >/dev/null \
  || { echo "error: a published name differs from ipns-names.json" >&2; exit 1; }

if ! gh release view "$RELEASE_TAG" -R "$GITHUB_REPOSITORY" >/dev/null 2>&1; then
  gh release create "$RELEASE_TAG" -R "$GITHUB_REPOSITORY" --latest=false --title "Product IPNS records" \
    --notes "Signed IPNS record and product manifest (CAR) of every product name, replaced on each scheduled run."
fi
gh release upload "$RELEASE_TAG" -R "$GITHUB_REPOSITORY" --clobber "$IPNS_EXPORT_DIR"/*
log "IPNS: signed $(jq 'length' "$IPNS_EXPORT_DIR/names.json") names; records on Release $RELEASE_TAG"

if [ -n "${IPFS_PIN_SERVICE_TOKEN:-}" ]; then
  # Before the pin requests: those name only this node as a source, which the service cannot
  # reach, so without the CARs a new manifest would wait for another node to serve it.
  pushed=0
  "$ROOT/scripts/ipns-push-manifests.sh" "$IPNS_EXPORT_DIR" "$IPNS_STATE_DIR" || pushed=$?
  "$ROOT/scripts/ipns-pin-service.sh" "${IPNS_NAMES_FILE:-$ROOT/ipns-names.json}" "$IPNS_STATE_DIR"
  [ "$pushed" -eq 0 ] || { echo "error: a signed product manifest is not held by the pinning service" >&2; exit 1; }
fi
