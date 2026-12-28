#!/usr/bin/env bash
# Runs every `scripts/check-*.sh` guard at once, each with its own log, and fails when any one
# fails, printing that guard's log. The guards are independent (each works in its own scratch
# directory, on its own loopback ports), so they need not wait for one another; the slowest sets
# the wall time.
#
#   scripts/run-guards.sh [<guard>...]   the named guards (default: every scripts/check-*.sh)
#
# Environment:
#   GUARD_JOBS   guards run at once (default: the number of CPUs)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if [ "$#" -gt 0 ]; then
  guards=("$@")
else
  guards=(scripts/check-*.sh)
fi
jobs="${GUARD_JOBS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)}"
logs="$(mktemp -d)"
trap 'rm -rf "$logs"' EXIT

# Every guard that drives the CLI builds it first; one build here makes theirs no-ops instead of
# several builds queuing on Cargo's lock.
cargo build --quiet --locked -p flightbag-cli

started="$SECONDS"
running=0
for guard in "${guards[@]}"; do
  if [ "$running" -ge "$jobs" ]; then
    wait -n || true
    running=$((running - 1))
  fi
  name="$(basename "$guard" .sh)"
  (
    begun="$SECONDS"
    if "$guard" >"$logs/$name.log" 2>&1; then
      echo "ok   $name $((SECONDS - begun))s" >"$logs/$name.result"
    else
      echo "FAIL $name $((SECONDS - begun))s" >"$logs/$name.result"
    fi
  ) &
  running=$((running + 1))
done
wait

failed=0
for guard in "${guards[@]}"; do
  name="$(basename "$guard" .sh)"
  result="$(cat "$logs/$name.result" 2>/dev/null || echo "FAIL $name (no result)")"
  echo "$result"
  if [[ "$result" != ok* ]]; then
    failed=1
    echo "--- $name log ---"
    cat "$logs/$name.log" 2>/dev/null || true
  fi
done
echo "==> guards finished in $((SECONDS - started))s"
exit "$failed"
