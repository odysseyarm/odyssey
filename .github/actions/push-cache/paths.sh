#!/usr/bin/env bash
# shellcheck disable=SC2086
set -euo pipefail
set -f

paths=${PATHS:-}
public_closure=
if [ -n "${PUBLIC_BUILDS:-}" ]; then
  # Only public workspaces: private builds must use approved output paths instead.
  derivations=$(nix path-info --derivation $PUBLIC_BUILDS)
  public_paths=$(xargs nix-store --query --requisites --include-outputs <<<"$derivations")
  public_closure=$(nix path-info -r --stdin <<<"$public_paths")
  paths="$paths $public_paths"
fi
if [ -z "$paths" ]; then
  echo "No cache paths supplied" >&2
  exit 1
fi
closure=$(nix path-info -r --stdin <<<"$paths")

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
printf '%s\0' "$closure" "$provenance" "$private_sources" "$public_closure" | python3 "$cache_action_path/safety.py"
# The Windows SDK licence forbids publishing the SDK, CRT, fxc or their download
# inputs. A binary cache refuses paths with missing references, so anything that
# depends on them stays build-local too.
# shortcut: matched by store name, extend when a new Microsoft input is added.
excluded=$(grep -E -- '-(xwin-msvc-sysroot-[^/]*|microsoft-fxc-[^/]*|VisualStudio\.[^/]*\.chman|[0-9a-f]{32}\.cab)$' <<<"$closure" || true)
if [ -n "$excluded" ]; then
  dependents=$(xargs nix-store --query --referrers-closure <<<"$excluded")
  if [ -n "${PRIVATE_SELECTION:-}" ]; then
    grep -xF -f <(printf '%s\n' "$dependents") <<<"$closure" >"$PRIVATE_SELECTION" || true
  fi
  closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$closure" || true)
fi
printf '%s\n' "$closure"
