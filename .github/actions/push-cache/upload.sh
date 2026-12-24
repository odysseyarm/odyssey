#!/usr/bin/env bash
set -euo pipefail
set -f

cache_action_path=$(dirname "$(realpath "$0")")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# Everything a job copied from a cache is still there, and jobs that read the private cache read
# the public ones too. So a job that built nothing has nothing to add to the private cache.
# setup-nix lists what the runner had built before the job's own steps.
if [ -n "${PRIVATE_BUILDS:-}" ] && [ -f "${BUILT_BEFORE:-}" ]; then
  bash "$cache_action_path/built-here.sh" >"$tmp/built-here"
  LC_ALL=C comm -13 "$BUILT_BEFORE" "$tmp/built-here" >"$tmp/built-by-job"
  if [ ! -s "$tmp/built-by-job" ]; then
    echo 'This job built nothing, so there is nothing to add to the private cache.'
    PRIVATE_BUILDS=
    [ -n "${PATHS:-}${PUBLIC_BUILDS:-}" ] || exit 0
  fi
fi
phase() { printf '%(%T)T %s\n' -1 "$1"; }
phase 'Selecting store paths'
selection=$(PUBLIC_SELECTION="$tmp/public-installables" PRIVATE_SELECTION="$tmp/private-paths" PRIVATE_INSTALLABLE_SELECTION="$tmp/private-installables" bash "$cache_action_path/paths.sh")
if [ -n "${PRIVATE_BUILDS:-}" ] && [ ! -s "$tmp/private-paths" ]; then
  echo 'No eligible paths for requested private upload' >&2
  exit 1
fi
# The workstation passes a key file and a credentials profile so the secrets stay out of the
# environment of the builds and checks that run before an upload.
private_key=${PRIVATE_SIGNING_KEY_FILE:-}
if [ -z "$private_key" ] && [ -n "${PRIVATE_SIGNING_KEY:-}" ]; then
  private_key=$tmp/private-key
  printf '%s' "$PRIVATE_SIGNING_KEY" >"$private_key"
fi
if [ -n "${PRIVATE_BUILDS:-}" ] && [ -s "$tmp/private-paths" ] && [ -z "$private_key" ]; then
  echo 'Set PRIVATE_SIGNING_KEY_FILE or PRIVATE_SIGNING_KEY for private uploads' >&2
  exit 1
fi
if [ -n "$private_key" ] && [ -s "$tmp/private-paths" ] && [ -z "${PRIVATE_AWS_PROFILE:-}" ]; then
  : "${PRIVATE_ACCESS_KEY_ID:?Set PRIVATE_AWS_PROFILE or PRIVATE_ACCESS_KEY_ID for private uploads}"
  : "${PRIVATE_SECRET_ACCESS_KEY:?Set PRIVATE_SECRET_ACCESS_KEY for private uploads}"
fi
private_copy() {
  local to='s3://odyssey-cache-private?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true'
  if [ -n "${PRIVATE_AWS_PROFILE:-}" ]; then
    AWS_PROFILE=$PRIVATE_AWS_PROFILE nix copy --no-recursive --to "$to" --stdin
  else
    AWS_ACCESS_KEY_ID=$PRIVATE_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY=$PRIVATE_SECRET_ACCESS_KEY \
      nix copy --no-recursive --to "$to" --stdin
  fi
}
if [ -n "$selection" ]; then
  key=${NIX_SIGNING_KEY_FILE:-}
  if [ -z "$key" ]; then
    : "${NIX_SIGNING_KEY:?Set NIX_SIGNING_KEY_FILE or NIX_SIGNING_KEY for public uploads}"
    key=$tmp/key
    printf '%s' "$NIX_SIGNING_KEY" >"$key"
  fi
  # paths.sh returns the full public closure; recursion would reintroduce withheld paths.
  nix store sign -k "$key" --stdin <<<"$selection"
  nix copy --no-recursive --to 's3://odyssey-cache?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true' --stdin <<<"$selection"
  if [ -s "$tmp/public-installables" ]; then
    nix copy --no-recursive --to 's3://odyssey-cache?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true' --stdin <"$tmp/public-installables"
  fi
fi
if [ -n "$private_key" ] && [ -s "$tmp/private-paths" ]; then
  phase "Signing $(wc -l <"$tmp/private-paths") private paths"
  nix store sign -k "$private_key" --stdin <"$tmp/private-paths"
  phase 'Uploading the private paths that are new'
  private_copy <"$tmp/private-paths"
  if [ -s "$tmp/private-installables" ]; then
    phase "Uploading build records for $(wc -l <"$tmp/private-installables") installables"
    private_copy <"$tmp/private-installables"
  fi
fi
