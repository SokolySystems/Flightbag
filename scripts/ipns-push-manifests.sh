#!/usr/bin/env bash
# Pushes every product manifest `ipns-publish.sh` signed this run to the pinning service as a
# CAR, so the name resolves from the service at once: the runner that signed it accepts no
# inbound connection, so no one else could serve the manifest's block until a node that keeps
# them (the operator's) imports it on its own schedule.
#
#   IPFS_PIN_SERVICE_URL=… IPFS_PIN_SERVICE_TOKEN=… \
#     scripts/ipns-push-manifests.sh <export-dir> <state-dir>
#
# <export-dir> holds <authority>.car for each authority signed this run (IPNS_EXPORT_DIR), and
# <state-dir> its manifest CID as <authority>.cid (IPNS_STATE_DIR). Each import's pin is named
# `flightbag-ipns/<authority>/manifest-<cid>`: under the prefix whose pins
# `ipns-pin-service.sh` keeps while a name points at them and removes after, and unique per CID,
# since a service may refuse a second pin of one name while the previous manifest's is held.
# Fails when any signed manifest is not held at the end, or a manifest has a CID but no CAR;
# a token the service refuses stops at once.
#
# Environment: IPFS_PIN_SERVICE_URL, IPFS_PIN_SERVICE_TOKEN, IPFS_RPC_IMPORT_URL and the rest as
# for `scripts/ipfs-car.sh`.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
log() { echo "==> $*" >&2; }
warn() { echo "warning: $*" >&2; }
# shellcheck source=scripts/ipfs-pin.sh
source "$ROOT/scripts/ipfs-pin.sh"
# shellcheck source=scripts/ipfs-car.sh
source "$ROOT/scripts/ipfs-car.sh"

: "${IPFS_PIN_SERVICE_URL:?set IPFS_PIN_SERVICE_URL}"
: "${IPFS_PIN_SERVICE_TOKEN:?set IPFS_PIN_SERVICE_TOKEN}"
[ "$#" -eq 2 ] || { echo "usage: ipns-push-manifests.sh <export-dir> <state-dir>" >&2; exit 2; }
EXPORT="$1"
STATE="$2"
PREFIX="flightbag-ipns/"

pushed=0 failed=0
for state in "$STATE"/*.cid; do
  [ -e "$state" ] || continue
  authority="$(basename "$state" .cid)"
  cid="$(cat "$state")"
  car="$EXPORT/$authority.car"
  if [ ! -s "$car" ]; then
    echo "error: the $authority manifest $cid was signed without its CAR; nothing serves it" >&2
    failed=$((failed + 1))
    continue
  fi
  outcome=0
  ipfs_car_push_car "$car" "$cid" "$PREFIX$authority/manifest-$cid" || outcome=$?
  if [ "$outcome" -eq 3 ]; then
    echo "error: the pinning service refused the token; no manifest is pushed" >&2
    exit 1
  fi
  if [ "$outcome" -eq 0 ]; then
    pushed=$((pushed + 1))
  else
    echo "error: the pinning service does not hold the $authority manifest $cid" >&2
    failed=$((failed + 1))
  fi
done
log "IPNS: the pinning service holds $pushed signed product manifests, $failed missing"
[ "$failed" -eq 0 ]
