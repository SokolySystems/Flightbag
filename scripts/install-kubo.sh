#!/usr/bin/env bash
# Installs the Kubo release the publisher starts as a throwaway node when a pinning service is
# configured without a node of its own (see `scripts/ipfs-pin.sh`), and prints the directory
# holding `ipfs`. The archive is pinned by version and SHA-512: the node is handed the
# pinning-service token's counterpart, the published bytes, so it must be the reviewed binary.
#
#   scripts/install-kubo.sh <directory>
set -euo pipefail

version="v0.43.2"
archive="kubo_${version}_linux-amd64.tar.gz"
sha512="ff9c6ad1220d1eab0eb77b891c02ef986199a730f4ee0b801fc71713c47a799fa98f25d591f628d79427abc26cf7391d78e38ac5424df031b58833436c7eae94"

dest="${1:?usage: install-kubo.sh <directory>}"
mkdir -p "$dest"
curl -fsSL --retry 3 --max-time 600 -o "$dest/$archive" \
  "https://github.com/ipfs/kubo/releases/download/$version/$archive"
if command -v sha512sum >/dev/null 2>&1; then
  actual="$(sha512sum "$dest/$archive" | cut -d' ' -f1)"
else
  actual="$(shasum -a 512 "$dest/$archive" | cut -d' ' -f1)"
fi
if [ "$actual" != "$sha512" ]; then
  echo "error: $archive has SHA-512 $actual, expected $sha512" >&2
  exit 1
fi
tar -xzf "$dest/$archive" -C "$dest" kubo/ipfs
echo "$dest/kubo"
