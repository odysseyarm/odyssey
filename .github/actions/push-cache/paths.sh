#!/usr/bin/env bash
# shellcheck disable=SC2086
set -euo pipefail
set -f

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

# shortcut: matched by store name, extend when a new Microsoft input is added.
excluded=$(grep -E -- '-(xwin-msvc-sysroot-[^/]*|microsoft-fxc-[^/]*|VisualStudio\.[^/]*\.chman|[0-9a-f]{32}\.cab)(\.drv)?$' <<<"$closure"$'\n'"$private_closure" | sort -u) || test "$?" -eq 1
if [ -n "$excluded" ]; then
  dependents=$(xargs nix-store --query --referrers-closure <<<"$excluded")
  closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$closure" || true)
  private_closure=$(grep -vxF -f <(printf '%s\n' "$dependents") <<<"$private_closure" || true)
fi
if [ -n "$closure" ]; then
  private_hash=$(jq -er '.nodes[.nodes[.root].inputs["odyssey-cv"]].locked.narHash' flake.lock)
  private_source=$(nix-store --print-fixed-path --recursive sha256 "$private_hash" source)
  if grep -xF "$private_source" <<<"$closure" >&2; then
    echo 'Private source in public closure; refusing cache upload' >&2
    exit 1
  fi
fi
selected_installables() {
  local selection=$1 installable outputs
  for installable in $2; do
    outputs=$(resolve_outputs "$installable") || return
    if grep -qvxF -f <(printf '%s\n' "$selection") <<<"$outputs"; then
      continue
    fi
    case "$installable" in *.drv) installable="${installable}^*" ;; esac
    printf '%s\n' "$installable"
  done
}
public_installables=$(selected_installables "$closure" "${PUBLIC_BUILDS:-}")
private_installables=$(selected_installables "$private_closure" "${PRIVATE_BUILDS:-}")
# Prints "drv output..." for each derivation whose outputs are known. Input-addressed outputs
# come from one batched read. Fixed outputs, which are the sources of every crate, come from
# another: nix-store prints the one path each has, built or not. Other content-addressed outputs
# need a realisation each, and a single unbuilt one would fail a batched query. Uploads need only
# local paths, hence --offline.
# shellcheck disable=SC2016
derivation_outputs() {
  local shown known fixed fixed_outputs unknown
  shown=$(nix derivation show --stdin) || return
  known=$(jq -r '.derivations | to_entries[]
    | select([.value.outputs[] | has("path")] | all)
    | ([.key] + [.value.outputs[].path] | map("/nix/store/" + ltrimstr("/nix/store/")) | join(" "))' <<<"$shown") || return
  fixed=$(jq -r '.derivations | to_entries[]
    | select([.value.outputs[] | has("hash")] | all)
    | "/nix/store/" + (.key | ltrimstr("/nix/store/"))' <<<"$shown") || return
  if [ -n "$fixed" ]; then
    fixed_outputs=$(xargs nix-store --query --outputs <<<"$fixed") || return
    paste -d ' ' <(printf '%s\n' "$fixed") <(printf '%s\n' "$fixed_outputs")
  fi
  unknown=$(jq -r '.derivations | to_entries[]
    | select([.value.outputs[] | has("path") or has("hash")] | all | not)
    | "/nix/store/" + (.key | ltrimstr("/nix/store/"))' <<<"$shown") || return
  printf '%s\n' "$known"
  if [ -n "$unknown" ]; then
    xargs -r -P "$(nproc)" -n 1 sh -c 'if outputs=$(nix path-info --offline "$1^*" 2>/dev/null); then echo "$1" $outputs; fi' sh <<<"$unknown"
  fi
}
closure_installables() {
  local selected=$1 drvs drv outputs output path resolved
  local -A member=()
  for path in $selected; do member[$path]=1; done
  drvs=$(grep '\.drv$' <<<"$selected" || true)
  [ -n "$drvs" ] || return 0
  resolved=$(derivation_outputs <<<"$drvs") || return
  while read -r drv outputs; do
    [ -n "$drv" ] || continue
    for output in $outputs; do
      [[ ${member[$output]+present} ]] || continue 2
    done
    printf '%s^*\n' "$drv"
  done <<<"$resolved"
}
if [ -n "${PUBLIC_SELECTION:-}" ]; then
  selected=$(closure_installables "$closure")
  printf '%s\n' "$public_installables" "$selected" | grep . | sort -u >"$PUBLIC_SELECTION" || :
fi
if [ -n "${PRIVATE_INSTALLABLE_SELECTION:-}" ]; then
  selected=$(closure_installables "$private_closure")
  printf '%s\n' "$private_installables" "$selected" | grep . | sort -u >"$PRIVATE_INSTALLABLE_SELECTION" || :
fi
if [ -n "${PRIVATE_SELECTION:-}" ]; then
  printf '%s\n' "$private_closure" | grep . | sort -u >"$PRIVATE_SELECTION" || [ -z "$private_closure" ]
fi
if [ -n "$closure" ]; then printf '%s\n' "$closure"; fi
