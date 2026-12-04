# Pushes artifacts to a pinning service as CAR files, so the service needs no route back to the
# machine that built them: a CI runner accepts no inbound connection, and a service told to
# fetch from one waits forever. Sourced after `scripts/ipfs-pin.sh` (for `psa`, `log`, `warn`):
#
#   ipfs_car_export <file> <cid> <car>   writes the CAR of `file`, refusing a root other than `cid`
#   ipfs_car_push <file> <cid> [<name>]  has the service hold `file` as `cid`, under pin `name` if
#                                        given, else under the name Filebase picks (the bare CID)
#   ipfs_car_push_car <car> <cid> [<name>]  the same for a CAR already exported, rooted at `cid`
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
    2??)
      log "IPFS: imported $(jq -c '.Root' "$car.response" 2>/dev/null || head -c 300 "$car.response")"
      return 0
      ;;
    401 | 403)
      warn "IPFS: $IPFS_RPC_IMPORT_URL refused the token ($status); it needs the bucket's IPFS RPC API token"
      return 3
      ;;
  esac
  warn "IPFS: importing $(basename "$car") failed with HTTP $status: $(head -c 300 "$car.response" 2>/dev/null || true)"
  return 1
}

# Request ids of every pin of `cid` the service lists, one per line.
ipfs_car_pin_ids() {
  psa GET "/pins?cid=$1&status=queued,pinning,pinned,failed&limit=1000" | jq -r '.results[]?.requestid'
}

# Gives the pin the import made the name `name` (none: it keeps the service's), so name-based retention (`ipfs_unpin_expired`)
# removes it once its edition expires, and waits until the service lists it as `pinned`. The
# import's pin is the one whose request id was not listed before the import (`before`): pins
# others hold on the same CID keep their names. A service that lists no new pin gets a named pin
# request instead, and the import's unlisted pin is reported, since only its owner can remove it.
ipfs_car_name_pin() {
  local cid="$1" name="$2" before="$3" deadline ids id current renamed=""
  deadline=$((SECONDS + IPFS_PIN_TIMEOUT_S))
  while :; do
    ids="$(ipfs_car_pin_ids "$cid")" || ids=""
    while IFS= read -r id; do
      [ -n "$id" ] && ! grep -qxF -- "$id" <<<"$before" || continue
      current="$(psa GET "/pins/$id" | jq -r '.pin.name // ""')" || return 1
      if [ -z "$name" ] || [ "$current" = "$name" ]; then
        renamed="$id"
      else
        renamed="$(jq -cn --arg cid "$cid" --arg name "$name" '{cid: $cid, name: $name}' \
          | psa POST "/pins/$id" --data-binary @- | jq -r '.requestid')" || return 1
        log "IPFS: renamed the import's pin of $cid from \"$current\" to $name"
      fi
    done <<<"$ids"
    [ -z "$renamed" ] || break
    if [ "$SECONDS" -ge "$deadline" ]; then
      warn "IPFS: the pinning service lists no pin for the import of $cid; retention cannot remove that pin, so remove it in the Filebase bucket once ${name:-its edition} expires"
      renamed="$(jq -cn --arg cid "$cid" --arg name "${name:-$cid}" '{cid: $cid, name: $name}' \
        | psa POST /pins --data-binary @- | jq -r '.requestid')" || return 1
      deadline=$((SECONDS + IPFS_PIN_TIMEOUT_S))
      break
    fi
    sleep "$IPFS_PIN_POLL_S"
  done
  until [ "$(psa GET "/pins/$renamed" | jq -r '.status')" = pinned ]; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      warn "IPFS: ${name:-$cid} is still not pinned"
      return 1
    fi
    sleep "$IPFS_PIN_POLL_S"
  done
  log "IPFS: pinned ${name:-$cid} ($cid)"
}

# Returns 0 once the service holds `file` as `cid` (under pin `name`, when given), 3 when it
# refuses the token (no later file can fare better), 1 on any other failure. Without `name` the
# import's pin keeps the name Filebase gives it, the bare CID, for a caller whose retention
# matches pins by CID.
ipfs_car_push() {
  local file="$1" cid="$2" name="${3:-}" car outcome=0
  ipfs_car_held "$file" "$cid" && return 0
  car="$(mktemp)"
  ipfs_car_export "$file" "$cid" "$car" || { rm -f "$car"; return 1; }
  ipfs_car_send "$car" "$cid" "$name" "$(basename "$file")" || outcome=$?
  rm -f "$car" "$car.response"
  return "$outcome"
}

# As `ipfs_car_push`, for a CAR whose root is `cid`; the CAR is left in place.
ipfs_car_push_car() {
  local car="$1" cid="$2" name="${3:-}" outcome=0
  ipfs_car_held "$car" "$cid" && return 0
  ipfs_car_send "$car" "$cid" "$name" "$(basename "$car")" || outcome=$?
  rm -f "$car.response"
  return "$outcome"
}

# Whether the service already holds `cid`; the names it logs show whose pins hold it, and so
# whether this caller's retention ever drops them.
ipfs_car_held() {
  psa_holds "$2" || return 1
  log "IPFS: the pinning service already holds $(basename "$1") ($2) as $(psa GET "/pins?cid=$2&status=pinned&limit=1000" | jq -c '[.results[].pin.name]' || echo '?')"
}

# Imports `car` (shown as `label`) and names and awaits the import's pin.
ipfs_car_send() {
  local car="$1" cid="$2" name="$3" label="$4" before stale
  # A pin under `name` left queued or failed by an earlier run would block the rename (Filebase
  # refuses a second pin of one name), and the import supersedes it.
  [ -z "$name" ] || while IFS= read -r stale; do
    [ -n "$stale" ] || continue
    log "IPFS: dropping the unfinished pin $name ($stale)"
    psa DELETE "/pins/$stale" >/dev/null || return 1
  done < <(psa GET "/pins?cid=$cid&status=queued,pinning,failed&limit=1000" \
    | jq -r --arg n "$name" '.results[]? | select(.pin.name == $n) | .requestid')
  before="$(ipfs_car_pin_ids "$cid")" || return 1
  log "IPFS: importing $label ($(wc -c <"$car" | tr -d ' ') bytes as CAR)"
  ipfs_car_import "$car" || return $?
  ipfs_car_name_pin "$cid" "$name" "$before"
}
