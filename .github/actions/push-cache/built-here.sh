#!/usr/bin/env bash
# Print the store paths this machine built, as opposed to the ones it copied from a cache.
set -euo pipefail
nix path-info --all --json --json-format 1 |
  jq -r 'to_entries[] | select(.value.ultimate) | .key' | LC_ALL=C sort
