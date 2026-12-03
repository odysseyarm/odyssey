#!/usr/bin/env bash
# shellcheck disable=SC2086
set -euo pipefail
set -f

public_installables=
private_installables=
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
# --include-outputs stops at dynamic producers (`*.drv.drv`): add each generated
# derivation's own build closure.
build_closure() {
  local paths producer generated
  paths=$(xargs nix-store --query --requisites --include-outputs <<<"$1")
  for producer in $(grep -E '\.drv\.drv$' <<<"$paths" || true); do
    generated=$(nix path-info "$producer^out" 2>/dev/null) || continue
    paths="$paths
$(nix-store --query --requisites --include-outputs "$generated")"
  done
  printf '%s\n' "$paths"
}
private_closure=
private_derivations=
private_outputs=
if [ -n "${PRIVATE_BUILDS:-}" ]; then
  private_derivations=$(resolve_derivations "$PRIVATE_BUILDS")
  private_outputs=$(resolve_outputs "$PRIVATE_BUILDS")
  private_paths=$(build_closure "$private_derivations")
  private_paths="$private_paths
$private_outputs"
  private_closure=$(nix path-info -r --stdin <<<"$private_paths")
  for installable in $PRIVATE_BUILDS; do
    outputs=$(resolve_outputs "$installable")
    if grep -vxF -f <(printf '%s\n' "$private_closure") <<<"$outputs"; then
      echo "Private installable output missing from private closure: $installable" >&2
      exit 1
    fi
    copy_installable=$installable
    case "$copy_installable" in *.drv) copy_installable="${copy_installable}^*" ;; esac
    private_installables="$private_installables
$copy_installable"
  done
fi
paths=${PATHS:-}
public_derivations=
public_outputs=
if [ -n "${PUBLIC_BUILDS:-}" ]; then
  # Only public workspaces: private builds must use approved output paths instead.
  public_derivations=$(resolve_derivations "$PUBLIC_BUILDS")
  public_outputs=$(resolve_outputs "$PUBLIC_BUILDS")
  public_paths=$(build_closure "$public_derivations")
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
if [ -n "${PUBLIC_BUILDS:-}" ]; then
  for installable in $PUBLIC_BUILDS; do
    outputs=$(resolve_outputs "$installable")
    if grep -vxF -f <(printf '%s\n' "$closure") <<<"$outputs"; then
      continue
    fi
    copy_installable=$installable
    case "$copy_installable" in *.drv) copy_installable="${copy_installable}^*" ;; esac
    public_installables="$public_installables
$copy_installable"
  done
fi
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
  printf '%s\n' "$public_installables" "$(closure_installables "$closure")" | grep . | sort -u >"$PUBLIC_SELECTION" || :
fi
if [ -n "${PRIVATE_INSTALLABLE_SELECTION:-}" ]; then
  printf '%s\n' "$private_installables" "$(closure_installables "$private_closure")" | grep . | sort -u >"$PRIVATE_INSTALLABLE_SELECTION" || :
fi
if [ -n "${PRIVATE_SELECTION:-}" ]; then
  printf '%s\n' "$private_closure" | grep . | sort -u >"$PRIVATE_SELECTION" || [ -z "$private_closure" ]
fi
if [ -n "$closure" ]; then printf '%s\n' "$closure"; fi
