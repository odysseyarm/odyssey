#!/usr/bin/env bash
set -euo pipefail
set -f

cache_action_path=$(dirname "$(realpath "$0")")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
selection=$(PUBLIC_SELECTION="$tmp/public-installables" PRIVATE_SELECTION="$tmp/private-paths" PRIVATE_INSTALLABLE_SELECTION="$tmp/private-installables" bash "$cache_action_path/paths.sh")
if [ -s "$tmp/private-paths" ]; then
  private_key=${PRIVATE_SIGNING_KEY_FILE:-}
  if [ -z "$private_key" ]; then
    : "${PRIVATE_SIGNING_KEY:?Set PRIVATE_SIGNING_KEY_FILE or PRIVATE_SIGNING_KEY for private uploads}"
    private_key=$tmp/private-key
    printf '%s' "$PRIVATE_SIGNING_KEY" >"$private_key"
  fi
  if [ -z "${PRIVATE_CACHE_AWS_PROFILE:-}" ]; then
    : "${PRIVATE_ACCESS_KEY_ID:?Set PRIVATE_ACCESS_KEY_ID for private uploads}"
    : "${PRIVATE_SECRET_ACCESS_KEY:?Set PRIVATE_SECRET_ACCESS_KEY for private uploads}"
  fi
fi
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
if [ -s "$tmp/private-paths" ]; then
  nix store sign -k "$private_key" --stdin <"$tmp/private-paths"
  (
    if [ -n "${PRIVATE_CACHE_AWS_PROFILE:-}" ]; then
      unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN
      export AWS_PROFILE=$PRIVATE_CACHE_AWS_PROFILE
    else
      unset AWS_SESSION_TOKEN
      export AWS_ACCESS_KEY_ID=$PRIVATE_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY=$PRIVATE_SECRET_ACCESS_KEY
    fi
    destination='s3://odyssey-cache-private?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true'
    nix copy --no-recursive --to "$destination" --stdin <"$tmp/private-paths"
    if [ -s "$tmp/private-installables" ]; then
      nix copy --no-recursive --to "$destination" --stdin <"$tmp/private-installables"
    fi
  )
fi
