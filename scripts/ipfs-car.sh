# Pushes artifacts to a pinning service as CAR files, so the service needs no route back to the
# machine that built them: a CI runner accepts no inbound connection, and a service told to
# fetch from one waits forever. Sourced after `scripts/ipfs-pin.sh` (for `psa`, `log`, `warn`):
#
#   ipfs_car_export <file> <cid> <car>   writes the CAR of `file`, refusing a root other than `cid`
#   ipfs_car_push <file> <cid>           has the service hold `file` as `cid`
#
# Environment:
#   IPFS_BIN                 Kubo, used offline to build the CAR       (default ipfs)
#   IPFS_RPC_IMPORT_URL      the service's Kubo-style RPC root          (default https://rpc.filebase.io)
#   IPFS_PIN_SERVICE_URL     its Pinning Service API root, as for `scripts/ipfs-pin.sh`
#   IPFS_PIN_SERVICE_TOKEN   bearer token of both; Filebase issues one per bucket for both APIs
#   IPFS_PIN_TIMEOUT_S, IPFS_PIN_POLL_S   as for `scripts/ipfs-pin.sh`

IPFS_RPC_IMPORT_URL="${IPFS_RPC_IMPORT_URL:-https://rpc.filebase.io}"
IPFS_RPC_IMPORT_URL="${IPFS_RPC_IMPORT_URL%/}"

# The import parameters are the published ones (`flightbag ipfs-cid`), so the CAR's root is the
# CID the manifests list; any other root is refused before anything is sent.
ipfs_car_export() {
  local file="$1" cid="$2" car="$3" repo added ipfs="${IPFS_BIN:-ipfs}"
  repo="$(mktemp -d)"
  IPFS_PATH="$repo" "$ipfs" init --empty-repo >/dev/null 2>&1 || { rm -rf "$repo"; return 1; }
  added="$(IPFS_PATH="$repo" "$ipfs" --offline add -Q --pin=false --cid-version=1 --raw-leaves \
    --chunker=size-1048576 --trickle=false --hash=sha2-256 "$file")" || { rm -rf "$repo"; return 1; }
  if [ "$added" != "$cid" ]; then
    warn "IPFS: $(basename "$file") imports as $added, not $cid"
    rm -rf "$repo"
    return 1
  fi
  IPFS_PATH="$repo" "$ipfs" --offline dag export "$cid" >"$car" || { rm -rf "$repo"; return 1; }
  rm -rf "$repo"
}

# Uploads `car` and pins its root: Filebase refuses `pin-roots=false` ("only imports CARs whose
# roots it can retain"), so the import itself is the pin.
ipfs_car_import() {
  local car="$1" status
  status="$(curl -sS -o "$car.response" -w '%{http_code}' -X POST \
    -H "Authorization: Bearer $IPFS_PIN_SERVICE_TOKEN" --max-time "$IPFS_PIN_TIMEOUT_S" \
    -F "file=@$car;type=application/vnd.ipld.car" \
    "$IPFS_RPC_IMPORT_URL/api/v0/dag/import?pin-roots=true")" || status=000
  case "$status" in
    2??) return 0 ;;
    401 | 403)
      warn "IPFS: $IPFS_RPC_IMPORT_URL refused the token ($status); it needs the bucket's IPFS RPC API token"
      return 3
      ;;
  esac
  warn "IPFS: importing $(basename "$car") failed with HTTP $status: $(head -c 300 "$car.response" 2>/dev/null || true)"
  return 1
}

# Waits until the service lists `cid` as `pinned`, then logs the pin it shows, whose name decides
# whether name-based retention can ever remove it.
ipfs_car_await_pinned() {
  local cid="$1" deadline pin
  deadline=$((SECONDS + IPFS_PIN_TIMEOUT_S))
  until psa_holds "$cid"; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      warn "IPFS: $cid was imported but the pinning service does not list it as pinned"
      return 1
    fi
    sleep "$IPFS_PIN_POLL_S"
  done
  pin="$(psa GET "/pins?cid=$cid&status=pinned&limit=1" | jq -c '.results[0] | {requestid, name: .pin.name}')" || pin="?"
  log "IPFS: pinned $cid as $pin"
}

# Returns 0 once the service holds `file` as `cid`, 3 when it refuses the token (no later file
# can fare better), 1 on any other failure.
ipfs_car_push() {
  local file="$1" cid="$2" car outcome=0
  if psa_holds "$cid"; then
    log "IPFS: the pinning service already holds $(basename "$file") ($cid)"
    return 0
  fi
  car="$(mktemp)"
  ipfs_car_export "$file" "$cid" "$car" || { rm -f "$car"; return 1; }
  log "IPFS: importing $(basename "$file") ($(wc -c <"$car" | tr -d ' ') bytes as CAR)"
  ipfs_car_import "$car" || outcome=$?
  rm -f "$car" "$car.response"
  [ "$outcome" -eq 0 ] || return "$outcome"
  ipfs_car_await_pinned "$cid"
}
