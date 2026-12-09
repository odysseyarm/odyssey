#!/usr/bin/env bash
# shellcheck disable=SC2086
set -euo pipefail
set -f

cache_action_path=$(dirname "$(realpath "$0")")

resolve_outputs() {
  local installable
  for installable in $1; do
    case "$installable" in *.drv) installable="${installable}^*" ;; esac
    nix path-info "$installable"
  done
}
resolve_derivations() {
  local installable outputs derivers
  for installable in $1; do
    outputs=$(resolve_outputs "$installable")
    derivers=$(xargs nix-store --query --valid-derivers <<<"$outputs")
    nix path-info --derivation "$installable"
    if [ -n "$derivers" ]; then
      printf '%s\n' "$derivers"
    fi
  done
}
private_closure=
private_derivations=
private_outputs=
if [ -n "${PRIVATE_BUILDS:-}" ]; then
  private_derivations=$(resolve_derivations "$PRIVATE_BUILDS")
  private_outputs=$(resolve_outputs "$PRIVATE_BUILDS")
  private_paths=$(python3 "$cache_action_path/closure.py" <<<"$private_derivations")
  private_paths="$private_paths
$private_outputs"
  private_closure=$(nix path-info -r --stdin <<<"$private_paths")
fi
paths=${PATHS:-}
public_derivations=
public_outputs=
if [ -n "${PUBLIC_BUILDS:-}" ]; then
  # Only public workspaces: private builds must use approved output paths instead.
  public_derivations=$(resolve_derivations "$PUBLIC_BUILDS")
  public_outputs=$(resolve_outputs "$PUBLIC_BUILDS")
  public_paths=$(python3 "$cache_action_path/closure.py" <<<"$public_derivations")
  public_paths="$public_paths
$public_outputs"
  paths="$paths $public_paths"
fi
if [ -z "$paths" ] && [ -z "$private_closure" ]; then
  echo "No cache paths supplied" >&2
  exit 1
fi
closure=
if [ -n "$paths" ]; then closure=$(nix path-info -r --stdin <<<"$paths"); fi
if [ -n "$closure" ] && [ -n "${PRIVATE_BUILDS:-}" ]; then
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
if grep -xF -f <(printf '%s\n' $private_sources) <<<"$closure" >&2; then
  echo 'Private source in public closure; refusing cache upload' >&2
  exit 1
fi
# shortcut: matched by store name, extend when a new Microsoft input is added.
excluded=$(awk '/-(xwin-msvc-sysroot-[^/]*|microsoft-fxc-[^/]*|(VisualStudio\.[^/]*\.chman|[0-9a-f]{32}\.cab)(\.drv)?)$/' <<<"$closure"$'\n'"$private_closure" | sort -u)
if [ -n "$excluded" ]; then
  dependents=$(xargs nix-store --query --referrers-closure <<<"$excluded")
  closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$closure" || :)
  private_closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$private_closure" || :)
fi
selected_installables() {
  local selected=$1 installable outputs
  for installable in $2; do
    outputs=$(resolve_outputs "$installable")
    if grep -qvxF -f <(printf '%s\n' "$selected") <<<"$outputs"; then
      continue
    fi
    case "$installable" in *.drv) installable="${installable}^*" ;; esac
    printf '%s\n' "$installable"
  done
}
closure_installables() {
  local selected=$1 drv outputs output
  for drv in $selected; do
    case "$drv" in *.drv) ;; *) continue ;; esac
    outputs=$(resolve_outputs "$drv" 2>/dev/null) || continue
    for output in $outputs; do
      grep -qxF "$output" <<<"$selected" || continue 2
    done
    printf '%s^*\n' "$drv"
  done
}
if [ -n "${PUBLIC_SELECTION:-}" ]; then
  public_installables=$(selected_installables "$closure" "${PUBLIC_BUILDS:-}")
  printf '%s\n' "$public_installables" "$(closure_installables "$closure")" | grep . | sort -u >"$PUBLIC_SELECTION" || :
fi
if [ -n "${PRIVATE_INSTALLABLE_SELECTION:-}" ]; then
  private_installables=$(selected_installables "$private_closure" "${PRIVATE_BUILDS:-}")
  printf '%s\n' "$private_installables" "$(closure_installables "$private_closure")" | grep . | sort -u >"$PRIVATE_INSTALLABLE_SELECTION" || :
fi
if [ -n "${PRIVATE_SELECTION:-}" ]; then
  printf '%s\n' "$private_closure" | grep . | sort -u >"$PRIVATE_SELECTION" || [ -z "$private_closure" ]
fi
if [ -n "$closure" ]; then printf '%s\n' "$closure"; fi
