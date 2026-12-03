#!/usr/bin/env bash
# Guards the CI path filter (`scripts/ci-affects-rust.sh`): a change that can reach a crate's
# inputs always runs the Rust gates, and the workflow wires the filter to the Rust job only.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
affects() { printf '%s\n' "$@" | "$root/scripts/ci-affects-rust.sh"; }

for path in crates/flightbag/src/lib.rs Cargo.toml Cargo.lock clippy.toml styles/airspace_vfr.json \
  scripts/testing/terrain-tiles/l1.webp scripts/testing/terrain-tiles/make.py .github/workflows/ci.yml some/new/file; do
  affects "$path" || fail "$path must run the Rust gates"
done
for path in scripts/publish-terrain.sh scripts/testing/fake_ipfs.py scripts/testing/publisher-fakes.sh \
  .github/workflows/terrain.yml README.md docs/src/intro.md ipns-names.json; do
  ! affects "$path" || fail "$path cannot change what the Rust gates see"
done
affects scripts/publish-terrain.sh crates/flightbag/src/lib.rs || fail "one Rust path among others runs the Rust gates"
! affects || fail "no changed path runs no Rust gates"

workflow="$root/.github/workflows/ci.yml"
grep -q 'scripts/ci-affects-rust.sh' "$workflow" || fail "ci.yml must decide the Rust job with scripts/ci-affects-rust.sh"
sed -n '/^  rust:/,/^  [a-z-]*:$/p' "$workflow" | grep -q "needs.changes.outputs.rust == 'true'" \
  || fail "only the Rust job may be skipped by the path filter"
if sed -n '/^  guards:/,/^  [a-z-]*:$/p' "$workflow" | grep -q 'needs.changes'; then
  fail "the guards run on every change"
fi
grep -q 'github.event_name' "$workflow" || fail "a push to main must run every gate"
echo "ci-paths checks passed"
