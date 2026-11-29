#!/usr/bin/env bash
# shellcheck disable=SC2086
set -euo pipefail
set -f

private_closure=
if [ -n "${PRIVATE_BUILDS:-}" ]; then
  private_derivations=$(nix path-info --derivation $PRIVATE_BUILDS)
  private_paths=$(xargs nix-store --query --requisites --include-outputs <<<"$private_derivations")
  private_closure=$(nix path-info -r --stdin <<<"$private_paths")
fi
paths=${PATHS:-}
public_closure=
if [ -n "${PUBLIC_BUILDS:-}" ]; then
  # Only public workspaces: private builds must use approved output paths instead.
  derivations=$(nix path-info --derivation $PUBLIC_BUILDS)
  public_paths=$(xargs nix-store --query --requisites --include-outputs <<<"$derivations")
  public_closure=$(nix path-info -r --stdin <<<"$public_paths")
  paths="$paths $public_paths"
fi
if [ -z "$paths" ] && [ -z "$private_closure" ]; then
  echo "No cache paths supplied" >&2
  exit 1
fi
closure=
if [ -n "$paths" ]; then closure=$(nix path-info -r --stdin <<<"$paths"); fi
if [ -n "$closure" ] && [ -n "${PRIVATE_BUILDS:-}" ]; then
  private_outputs=$(xargs nix-store --query --outputs <<<"$private_derivations")
  if grep -qxF -f <(printf '%s\n' "$private_outputs" "$private_derivations") <<<"$closure"; then
    echo "Explicit private build also selected for public upload" >&2
    exit 1
  fi
fi

# The explicit source set is persisted with queued immutable revisions. CI without
# it falls back to its checked-out lock file.
private_sources=${PRIVATE_SOURCES:-}
if [ -z "$private_sources" ]; then
  private_hash=$(jq -er '.nodes[.nodes[.root].inputs["odyssey-cv"]].locked.narHash' flake.lock)
  private_sources=$(nix-store --print-fixed-path --recursive sha256 "$private_hash" source)
fi
derivations=
output_paths=
for path in $paths; do
  case "$path" in
  *.drv) derivations="$derivations $path" ;;
  *) output_paths="$output_paths $path" ;;
  esac
done
if [ -n "$output_paths" ]; then
  derivations="$derivations $(xargs nix-store --query --valid-derivers <<<"$output_paths")"
fi
provenance=
if [ -n "$derivations" ]; then
  provenance=$(xargs nix-store --query --requisites --include-outputs <<<"$derivations")
fi
cache_action_path=$(dirname "$(realpath "$0")")
if [ -n "$closure" ]; then
  printf '%s\0' "$closure" "$provenance" "$private_sources" "$public_closure" | python3 "$cache_action_path/safety.py"
fi
# Microsoft inputs and their runtime dependents cannot enter the public cache.
# shortcut: matched by store name, extend when a new Microsoft input is added.
excluded=$(grep -E -- '-(xwin-msvc-sysroot-[^/]*|microsoft-fxc-[^/]*|VisualStudio\.[^/]*\.chman|[0-9a-f]{32}\.cab)$' <<<"$closure" || true)
if [ -n "$excluded" ]; then
  dependents=$(xargs nix-store --query --referrers-closure <<<"$excluded")
  withheld=$(grep -xF -f <(printf '%s\n' "$dependents") <<<"$closure")
  private_closure="$private_closure
$(nix path-info -r --stdin <<<"$withheld")"
  closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$closure" || true)
fi
if [ -n "${PRIVATE_SELECTION:-}" ]; then
  printf '%s\n' "$private_closure" | grep . | sort -u >"$PRIVATE_SELECTION" || [ -z "$private_closure" ]
fi
if [ -n "$closure" ]; then printf '%s\n' "$closure"; fi
