#!/usr/bin/env bash
# Fails when a workflow uses an action that runs on Node.js 20 or older, or one this guard does
# not know: GitHub forces such actions onto Node.js 24 with a deprecation annotation on every
# run, and will stop running them. Also fails when a job holding a secret runs an action from
# outside the `actions/` org.
#
# The minimum major of each action is the first that runs on Node.js 24 by default, read from
# its `action.yml` (`runs.using`) and release notes. An action whose `action.yml` is composite
# with no JavaScript step of its own needs no minimum, only a known name.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# `<action> <minimum major>`; `-` for a ref that is not a major tag (a composite action).
known() {
  case "$1" in
    actions/checkout) echo 5 ;;
    actions/upload-artifact) echo 6 ;;        # v5 still defaulted to Node.js 20
    actions/download-artifact) echo 7 ;;      # v6 still defaulted to Node.js 20
    actions/configure-pages) echo 6 ;;
    actions/deploy-pages) echo 5 ;;
    actions/upload-pages-artifact) echo 5 ;;  # v4 wraps upload-artifact v4.6.2 (Node.js 20)
    Swatinem/rust-cache) echo 2 ;;            # the v2 tag follows v2.9.0+, Node.js 24
    dtolnay/rust-toolchain) echo - ;;         # composite: rustup in bash
    *) return 1 ;;
  esac
}

# `<file> <action> <ref>` for every `uses:` of an action (local `./` actions are skipped).
uses() {
  grep -HnE '^[[:space:]]*(-[[:space:]]+)?uses:[[:space:]]*[^.[:space:]]' .github/workflows/*.y*ml \
    | sed -E 's/^([^:]+):([0-9]+):.*uses:[[:space:]]*([^@[:space:]]+)@([^[:space:]#]+).*/\1:\2 \3 \4/'
}

checked=0
while read -r where action ref; do
  checked=$((checked + 1))
  minimum="$(known "$action")" || fail "$where: $action is not a known action; add it to $0 with the first major that runs on Node.js 24"
  [ "$minimum" = - ] && continue
  [[ "$ref" =~ ^v([0-9]+)$ ]] || fail "$where: $action@$ref is not a major tag (vN), so its runtime cannot be checked"
  [ "${BASH_REMATCH[1]}" -ge "$minimum" ] \
    || fail "$where: $action@$ref runs on Node.js 20 or older; use v$minimum or later"
done < <(uses)
[ "$checked" -gt 0 ] || fail "no action found in .github/workflows; the pattern above no longer matches"

# A job holding a secret runs only GitHub's own actions: an action can rewrite the runner's
# files and PATH, so it reaches every later step's environment, not only its own. A secret is
# any `secrets.*` other than the job's own `GITHUB_TOKEN`, or the `ipns-publish` environment
# (the IPNS keys and the Filebase token).
guarded=0
environments=0
for workflow in .github/workflows/*.y*ml; do
  found="$(awk -v file="$workflow" '
    /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { job = $1 }
    /^    environment:[[:space:]]*ipns-publish[[:space:]]*$/ { holds[job] = 1; env[job] = 1 }
    /^    environment:[[:space:]]*$/ { pending = 1; next }
    pending && /^      name:[[:space:]]*ipns-publish[[:space:]]*$/ { holds[job] = 1; env[job] = 1 }
    { pending = 0 }
    {
      rest = $0
      while (match(rest, /secrets\.[A-Za-z0-9_]+/)) {
        name = substr(rest, RSTART + 8, RLENGTH - 8)
        if (name != "GITHUB_TOKEN") holds[job] = 1
        rest = substr(rest, RSTART + RLENGTH)
      }
    }
    /uses:[[:space:]]*[^.[:space:]]/ { line[job] = line[job] FNR " " $0 "\n" }
    END {
      for (j in holds) {
        jobs++
        n = split(line[j], steps, "\n")
        for (i = 1; i <= n; i++) {
          if (steps[i] ~ /uses:/ && steps[i] !~ /uses:[[:space:]]*actions\//) {
            printf "%s: job %s holds a secret but runs %s\n", file, j, steps[i] > "/dev/stderr"
            bad = 1
          }
        }
      }
      for (j in env) envs++
      print jobs + 0, envs + 0
      exit bad
    }' "$workflow")" || fail "a job holding a secret may run only actions/* actions"
  guarded=$((guarded + ${found% *}))
  environments=$((environments + ${found#* }))
done
[ "$environments" -eq "$(grep -cE '^ +(environment|name):[[:space:]]*ipns-publish[[:space:]]*$' .github/workflows/*.y*ml | awk -F: '{n += $2} END {print n}')" ] \
  || fail "found $environments ipns-publish jobs, not every environment line; the job parser no longer matches"
[ "$guarded" -gt "$environments" ] || fail "found no job holding a repository secret; the secrets pattern no longer matches"

echo "workflow action checks passed ($checked uses, $guarded secret-holding jobs)"
