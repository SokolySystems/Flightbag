#!/usr/bin/env bash
# The whole CI suite, as one local command: every guard (`scripts/run-guards.sh`, in parallel),
# then the Rust gates (`scripts/ci-rust.sh`). CI runs the two as separate jobs.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
"$root/scripts/run-guards.sh"
"$root/scripts/ci-rust.sh"
echo "==> Flightbag CI passed"
