#!/usr/bin/env bash
set -euo pipefail
set -f

cache_action_path=$(dirname "$(realpath "$0")")
repo=$(jj root)
cd "$repo"
git_repo=$(jj git root)
for arg in "$@"; do
  if [ "$arg" = --dry-run ]; then
    exec jj --color never git push "$@"
  fi
done
if ! push_plan=$(jj --color never git push --dry-run "$@" 2>&1); then
  printf '%s\n' "$push_plan" >&2
  exit 1
fi
printf '%s\n' "$push_plan"

if [[ $push_plan == *'Nothing changed.'* ]]; then
  exit 0
fi
if [[ $push_plan != *'Changes to push to '* ]]; then
  exit 1
fi

system=$(nix eval --impure --raw --expr builtins.currentSystem)
declare -A checked=()
saw_change=false
while IFS= read -r line; do
  [[ $line == *bookmark:* || $line == *tag:* ]] || continue
  saw_change=true
  [[ $line == *'[delete'* ]] && continue
  if [[ $line =~ to\ ([[:xdigit:]]{8,})\] ]]; then
    prefix=${BASH_REMATCH[1]}
  else
    echo "Could not determine proposed target from jj dry-run: $line" >&2
    exit 1
  fi
  if ! commit=$(jj log --no-graph -r "$prefix" -T 'commit_id ++ "\n"'); then
    echo "Could not resolve proposed target $prefix" >&2
    exit 1
  fi
  if [[ ! $commit =~ ^[[:xdigit:]]{40,64}$ ]]; then
    echo "Unexpected commit id for proposed target $prefix: $commit" >&2
    exit 1
  fi
  if [[ ! ${checked[$commit]+present} ]]; then
    uri="git+file://${git_repo}?rev=${commit}"
    # The SDK crates carry their own Cargo.lock and CI builds them with --locked;
    # `cargo metadata` resolves the graph and fails on a stale lock without compiling.
    src=$(nix flake metadata --json "$uri" | jq -er .path)
    set +f
    sdk_manifests=("$src"/sdk/*/Cargo.toml)
    set -f
    if [ -e "${sdk_manifests[0]}" ]; then
      nix develop "$uri" --command bash -c '
        for manifest; do
          cargo metadata --locked --offline --format-version 1 --manifest-path "$manifest" >/dev/null || exit 1
        done' _ "${sdk_manifests[@]}"
    fi
    nix build -L --no-link "$uri#checks.$system.format"
    nix build -L --no-link "$uri#host" "$uri#tracking" "$uri#xtask"
    lint="$uri#checks.$system.host-lint"
    nix build --no-link --max-jobs 2 --cores 3 "$lint"
    builds="$uri#host $uri#tracking $uri#xtask $lint"
    for check in host-tests tracking-tests; do
      test_build="$uri#checks.$system.$check"
      if nix path-info --offline "$test_build" >/dev/null 2>&1; then
        builds+=" $test_build"
      fi
    done
    PATHS= PUBLIC_BUILDS= PRIVATE_BUILDS="$builds" bash "$cache_action_path/upload.sh" ||
      echo "Private cache upload failed for $commit" >&2
    checked[$commit]=1
  fi
done <<<"$push_plan"
if ! "$saw_change"; then
  echo 'Unrecognized jj push plan; refusing unchecked push.' >&2
  exit 1
fi
confirmed=$(jj --color never git push --dry-run "$@" 2>&1)
if [ "$confirmed" != "$push_plan" ]; then
  echo 'Push targets changed during checks; retry push.' >&2
  exit 1
fi
exec jj git push "$@"
