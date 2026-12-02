#!/usr/bin/env bash
# Guards the keyed IPNS path against real Kubo nodes with throwaway keys and no network peers:
# `ipns-import-keys.sh` accepts keys that sign for their listed names and rejects a missing,
# malformed or swapped key; `ipns-publish.sh` exports a record and product manifest that a node
# without the key pins and resolves; and a newer sequence replaces an older record there.
#
# Needs Kubo on PATH (`scripts/install-kubo.sh` installs the reviewed release).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
scratch="$(mktemp -d)"
pids=()
cleanup() {
    for pid in ${pids[@]+"${pids[@]}"}; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$scratch"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# Every listed name is signed by the publisher, so its key must reach the signing step: a name
# without its secret fails every run at the key import, and a secret no name lists is a key the
# job holds for nothing. Each fold target is a listed name, or its authorities go unpublished.
signing="$(sed -n '/^  ipns:/,/^  [a-z-]*:$/p' "$root/.github/workflows/airac-pages.yml")"
while IFS= read -r authority; do
    var="IPNS_KEY_$(tr '[:lower:]' '[:upper:]' <<<"$authority")"
    grep -qxF "          $var: \${{ secrets.$var }}" <<<"$signing" \
        || fail "$authority is in ipns-names.json, so the ipns job's signing step needs $var from its secret"
done < <(jq -r 'keys[]' "$root/ipns-names.json")
while IFS= read -r var; do
    jq -e --arg a "$(tr '[:upper:]' '[:lower:]' <<<"${var#IPNS_KEY_}")" 'has($a)' "$root/ipns-names.json" >/dev/null \
        || fail "$var reaches a workflow, but ipns-names.json lists no such name"
done < <(grep -ohE 'IPNS_KEY_[A-Z0-9_]+' "$root"/.github/workflows/*.y*ml | sort -u)
fold="$(sed -n "s/^DEFAULT_FOLD='\(.*\)'$/\1/p" "$root/scripts/ipns-publish.sh")"
[ -n "$fold" ] || fail "ipns-publish.sh must declare DEFAULT_FOLD on one line"
jq -e --slurpfile names "$root/ipns-names.json" 'to_entries | all(.value as $t | $names[0] | has($t))' <<<"$fold" >/dev/null \
    || fail "every authority in DEFAULT_FOLD must fold into a name ipns-names.json lists"
jq -e '.world_terrain_dem_region == "world_terrain_dem"' <<<"$fold" >/dev/null \
    || fail "the terrain regions follow the world terrain name"

command -v ipfs >/dev/null 2>&1 || fail "Kubo (ipfs) is not on PATH; run scripts/install-kubo.sh"

# Starts an isolated node and sets node_url to its RPC URL once the API answers. Not run in a
# subshell, so that cleanup sees the daemon's PID.
start_node() {
    local repo="$scratch/$1" api="" waited=0
    IPFS_PATH="$repo" ipfs init --empty-repo -p test >/dev/null
    IPFS_PATH="$repo" ipfs daemon >"$repo.log" 2>&1 &
    pids+=($!)
    while [ "$waited" -lt 300 ]; do
        api="$(sed -n 's|^/ip4/\([0-9.]*\)/tcp/\([0-9]*\).*|http://\1:\2|p' "$repo/api" 2>/dev/null || true)"
        [ -z "$api" ] || ! curl -fsS -X POST "$api/api/v0/id" >/dev/null 2>&1 || { node_url="$api"; return 0; }
        sleep 0.2
        waited=$((waited + 1))
    done
    fail "Kubo node $1 did not start: $(tail -n 3 "$repo.log")"
}
on() { IPFS_PATH="$scratch/$1" ipfs "${@:2}"; }

start_node signer && signer="$node_url"
start_node mirror && mirror="$node_url"
start_node keystore
for authority in x_one x_two; do
    on keystore key gen "flightbag-$authority" >/dev/null
    on keystore key export "flightbag-$authority" -o "$scratch/$authority.key"
done
on keystore key list -l | awk '$2 ~ /^flightbag-/ {sub("flightbag-", "", $2); print $2 "\t" $1}' \
    | jq -Rn '[inputs | split("\t") | {(.[0]): .[1]}] | add' >"$scratch/names.json"
key_env=(IPNS_KEY_X_ONE="$(base64 <"$scratch/x_one.key" | tr -d '\n')" IPNS_KEY_X_TWO="$(base64 <"$scratch/x_two.key" | tr -d '\n')")
import() { env IPFS_KUBO_RPC_URL="$signer" IPNS_NAMES_FILE="$scratch/names.json" "$@" "$root/scripts/ipns-import-keys.sh" 2>"$scratch/import.log"; }
forget_keys() { for authority in x_one x_two; do on signer key rm "flightbag-$authority" >/dev/null 2>&1 || true; done; }

# --- Key import ------------------------------------------------------------------------------
import "${key_env[@]}" IPNS_KEY_X_TWO= && fail "a missing key must fail the import"
grep -q "IPNS_KEY_X_TWO is not set" "$scratch/import.log" || fail "a missing key is named"
forget_keys
import "${key_env[@]}" IPNS_KEY_X_ONE='not base64!' && fail "a malformed key must fail the import"
forget_keys
swapped=(IPNS_KEY_X_ONE="${key_env[1]#*=}" IPNS_KEY_X_TWO="${key_env[0]#*=}")
import "${swapped[@]}" && fail "a key that signs for another product's name must fail the import"
grep -q "IPNS_KEY_X_ONE signs for" "$scratch/import.log" || fail "a swapped key is named"
forget_keys
import "${key_env[@]}" || { cat "$scratch/import.log" >&2; fail "matching keys must import"; }

# --- Signing, export, and a keyless mirror -----------------------------------------------------
jq -n '{schema_version: 2, disclaimer: "test", ipfs: null,
  entries: [{authority: "x_one", file: "a.bin", sha256_hex: "1"}, {authority: "x_two", file: "b.bin", sha256_hex: "2"}]}' \
    >"$scratch/manifest.json"
publish() {
    env IPFS_KUBO_RPC_URL="$signer" IPNS_STATE_DIR="$scratch/state-$1" IPNS_EXPORT_DIR="$scratch/export-$1" \
        IPNS_SEQUENCE="$1" "$root/scripts/ipns-publish.sh" "$scratch/manifest.json" >"$scratch/published.json" 2>"$scratch/publish.log" \
        || { cat "$scratch/publish.log" >&2; fail "ipns-publish.sh exited non-zero"; }
}
publish 1000
cmp -s <(jq -S . "$scratch/published.json") <(jq -S . "$scratch/names.json") || fail "every name is published under its key"
name="$(jq -r .x_one "$scratch/names.json")"
mirror_put() { curl -fsS -X POST -F "file=@$scratch/export-$1/x_one.ipns-record" "$mirror/api/v0/name/put?arg=$name&allow-offline=true" >/dev/null; }
curl -fsS -X POST -F "file=@$scratch/export-1000/x_one.car" "$mirror/api/v0/dag/import?pin-roots=true" >/dev/null \
    || fail "the exported product manifest imports on a node without the key"
mirror_put 1000 || fail "the exported record is accepted by a node without the key"
resolved="$(on mirror name resolve --offline "$name")"
on mirror cat "$resolved" | jq -e '[.entries[].file] == ["a.bin"]' >/dev/null \
    || fail "the mirror resolves the name to the product manifest"

jq '.entries[0].file = "a2.bin"' "$scratch/manifest.json" >"$scratch/next.json" && mv "$scratch/next.json" "$scratch/manifest.json"
publish 2000
curl -fsS -X POST -F "file=@$scratch/export-2000/x_one.car" "$mirror/api/v0/dag/import?pin-roots=true" >/dev/null
mirror_put 2000 || fail "a newer record replaces the mirror's copy"
on mirror name resolve --offline "$name" | xargs -I{} env IPFS_PATH="$scratch/mirror" ipfs cat {} \
    | jq -e '[.entries[].file] == ["a2.bin"]' >/dev/null || fail "the mirror follows the newer sequence"

echo "ipns-keys checks passed"
