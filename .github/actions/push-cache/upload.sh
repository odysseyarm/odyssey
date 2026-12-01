#!/usr/bin/env bash
set -euo pipefail
set -f

cache_action_path=$(dirname "$(realpath "$0")")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
selection=$(PUBLIC_SELECTION="$tmp/public-installables" PRIVATE_SELECTION="$tmp/private-paths" PRIVATE_INSTALLABLE_SELECTION="$tmp/private-installables" bash "$cache_action_path/paths.sh")
if [ -n "${PRIVATE_BUILDS:-}" ] && [ -s "$tmp/private-paths" ]; then
  : "${PRIVATE_SIGNING_KEY:?Set PRIVATE_SIGNING_KEY for private uploads}"
fi
if [ -n "${PRIVATE_SIGNING_KEY:-}" ] && [ -s "$tmp/private-paths" ]; then
  : "${PRIVATE_ACCESS_KEY_ID:?Set PRIVATE_ACCESS_KEY_ID for private uploads}"
  : "${PRIVATE_SECRET_ACCESS_KEY:?Set PRIVATE_SECRET_ACCESS_KEY for private uploads}"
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
if [ -n "${PRIVATE_SIGNING_KEY:-}" ] && [ -s "$tmp/private-paths" ]; then
  printf '%s' "$PRIVATE_SIGNING_KEY" >"$tmp/private-key"
  nix store sign -r -k "$tmp/private-key" --stdin <"$tmp/private-paths"
  AWS_ACCESS_KEY_ID=$PRIVATE_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY=$PRIVATE_SECRET_ACCESS_KEY \
    nix copy --no-recursive --to 's3://odyssey-cache-private?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true' --stdin <"$tmp/private-paths"
  if [ -s "$tmp/private-installables" ]; then
    AWS_ACCESS_KEY_ID=$PRIVATE_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY=$PRIVATE_SECRET_ACCESS_KEY \
      nix copy --no-recursive --to 's3://odyssey-cache-private?endpoint=a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com&region=auto&compression=zstd&parallel-compression=true' --stdin <"$tmp/private-installables"
  fi
fi
