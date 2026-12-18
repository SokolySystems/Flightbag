#!/usr/bin/env bash
# Guards that `flightbag-aircraft` has zero external runtime dependencies (`#![no_std]` + `alloc` only)
# and that JO 7360.1 source pins + compiled ACTYP01 pack are present in the repository.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

python3 - <<'PY'
import json
import subprocess
import sys

meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1"], text=True))
pkgs = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

aircraft_pkgs = [p for p in meta["packages"] if p["name"] == "flightbag-aircraft"]
if len(aircraft_pkgs) != 1:
    sys.exit(f"FAIL: expected exactly one flightbag-aircraft package, found {len(aircraft_pkgs)}")

node = nodes[aircraft_pkgs[0]["id"]]
runtime_deps = [
    pkgs[d["pkg"]]["name"]
    for d in node.get("deps", [])
    if not (d.get("dep_kinds") and all(k.get("kind") == "dev" for k in d["dep_kinds"]))
]
if runtime_deps:
    sys.exit(f"FAIL: flightbag-aircraft must have zero runtime dependencies, found: {runtime_deps}")

print("check-aircraft-isolation: flightbag-aircraft runtime_deps=[]")
PY

cargo check --offline --no-default-features -p flightbag-aircraft

for required in \
    "data/jo7360_sources.toml" \
    "data/jo7360_notices.toml" \
    "crates/flightbag-aircraft/data/aircraft_types.bin"
do
    if [ ! -f "$required" ]; then
        echo "FAIL: missing required JO 7360.1 artifact: $required" >&2
        exit 1
    fi
done

echo "aircraft isolation checks passed"
