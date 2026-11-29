#!/usr/bin/env python3
"""Update one Odyssey desktop binary channel in a channels.json file."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
from typing import Any


def update(path: Path, channel: str, version: str, url: str, appimage: Path) -> None:
    with appimage.open("rb") as source:
        digest = base64.b64encode(
            hashlib.file_digest(source, "sha256").digest()
        ).decode()
    try:
        channels: dict[str, Any] = json.loads(path.read_text())
    except FileNotFoundError:
        channels = {}
    if not isinstance(channels, dict):
        raise ValueError("channels.json must contain a JSON object")
    channels[channel] = {"version": version, "url": url, "hash": f"sha256-{digest}"}
    path.write_text(json.dumps(channels, indent=2, sort_keys=True) + "\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("channels_json", type=Path)
    parser.add_argument("channel", choices=("stable", "nightly"))
    parser.add_argument("version")
    parser.add_argument("url", help="immutable URL for AppImage")
    parser.add_argument("appimage", type=Path)
    args = parser.parse_args()
    update(args.channels_json, args.channel, args.version, args.url, args.appimage)


if __name__ == "__main__":
    main()
