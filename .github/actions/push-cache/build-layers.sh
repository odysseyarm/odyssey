#!/usr/bin/env bash
# Build the given installables and record the ones this machine built as `built`, for a
# push-cache step to upload. A substituted layer came from a cache with its build closure
# already there, and selecting that closure again takes minutes to upload nothing.
set -euo pipefail

nix build --impure -L --no-link --json "$@" |
  jq -r '.[] | .drvPath as $drv | .outputs[] | "\(.) \($drv)"' >"$RUNNER_TEMP/layer-outputs"
built=
while read -r output drv; do
  # Nix marks a path "ultimate" only when it was built locally.
  if nix path-info --json --json-format 1 "$output" | jq -e 'all(.[]; .ultimate)' >/dev/null; then
    built="$built $drv"
  fi
done <"$RUNNER_TEMP/layer-outputs"
echo "Built here:${built:- nothing}"
echo "built=${built# }" >>"$GITHUB_OUTPUT"
