#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "Usage: $0 CHANNEL VERSION APPIMAGE_PATH STORE_PATH_FILE" >&2
  exit 2
}
[[ $# == 4 ]] || usage
store_path=$(<"$4")
[[ -n $store_path ]] || usage
channel=$1 version=$2 appimage=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
[[ $channel == stable || $channel == nightly ]] || usage
[[ -n $version && -f $appimage ]] || usage
: "${GH_TOKEN:?GH_TOKEN is required}"
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required}"
: "${AWS_ACCESS_KEY_ID:?AWS_ACCESS_KEY_ID is required}"
: "${AWS_SECRET_ACCESS_KEY:?AWS_SECRET_ACCESS_KEY is required}"
NIX_PUBLISH_DIR=$(cd "${NIX_PUBLISH_DIR:?NIX_PUBLISH_DIR is required}" && pwd)

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
helper="$root/tools/desktop-nix-channels.py"
for tool in aws curl gh git jq python3 sha256sum; do command -v "$tool" >/dev/null || {
  echo "Missing required command: $tool" >&2
  exit 1
}; done
[[ -f $helper ]] || {
  echo "Missing desktop flake publisher files" >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
publish() {
  local channel=$1 file=$2 version=$3 digest url
  digest=$(sha256sum "$file" | cut -d ' ' -f1)
  url="https://cache.odysseyarm.com/desktop/$digest/Odyssey.AppImage"
  aws s3 cp "$file" "s3://odyssey-cache/desktop/$digest/Odyssey.AppImage" \
    --endpoint-url https://a3499d8c0c6b0de52bda690ab62c8ded.r2.cloudflarestorage.com \
    --region auto --cache-control 'public, max-age=31536000, immutable'
  curl --fail --silent --show-error "$url" --output "$work/download"
  [[ $(sha256sum "$work/download" | cut -d ' ' -f1) == "$digest" ]] || {
    echo "Published AppImage digest mismatch: $url" >&2
    return 1
  }
  python3 "$helper" "$NIX_PUBLISH_DIR/channels.json" "$channel" "$version" "$url" "$file" "${@:4}"
}

cd "$NIX_PUBLISH_DIR"
[[ -f flake.nix && -f flake.lock && -f channels.json ]] || {
  echo "NIX_PUBLISH_DIR must be a checked-out odyssey-nix repository" >&2
  exit 1
}
git config user.name 'Odyssey Release Bot'
git config user.email 'release-bot@users.noreply.github.com'

if [[ $channel == nightly ]] && ! python3 -c 'import json,sys; sys.exit(0 if "stable" in json.load(open(sys.argv[1])) else 1)' channels.json; then
  release=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq '.[]' |
    jq -s '[.[] | select(.draft == false and .prerelease == false and (.tag_name | test("^odyssey-desktop-v[0-9]+\\.[0-9]+\\.[0-9]+$")))] | sort_by(.published_at) | last')
  tag=$(jq -r '.tag_name' <<<"$release")
  asset=$(jq -r '[.assets[] | select(.name | endswith(".AppImage"))][0].name // empty' <<<"$release")
  [[ -n $tag && -n $asset ]] || {
    echo "Latest stable release has no AppImage asset" >&2
    exit 1
  }
  mkdir -p "$work/stable"
  gh release download "$tag" --repo "$GITHUB_REPOSITORY" --pattern "$asset" --dir "$work/stable"
  stable_file="$work/stable/$asset"
  [[ -f $stable_file ]] || {
    echo "Stable AppImage download missing: $asset" >&2
    exit 1
  }
  publish stable "$stable_file" "${tag#odyssey-desktop-v}"
fi

publish "$channel" "$appimage" "$version" "$store_path"
git add channels.json
if git diff --cached --quiet; then
  echo "Desktop $channel already points at $version"
  exit 0
fi
git commit -m "Update desktop $channel channel to $version"
git push origin HEAD:refs/heads/main
