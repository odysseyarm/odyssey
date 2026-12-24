"""Print the notes of an Odyssey Desktop release: what changed since the last Stable.

Usage: desktop-release-notes.py VERSION [--nightly]

Desktop installs the firmware built from its commit, so the notes cover the app and every
device's firmware. A changelog section is new when the last Stable's copy of the file lacks its
heading, so a version that was skipped or never shipped is still listed. A Nightly also lists the
pending "Unreleased" section. The bootloader and net core changelogs are for developers and stay
out: describe anything a user notices in the application's changelog.
"""

import re
import subprocess
import sys
from pathlib import Path

APP = "crates/odyssey-desktop"
FIRMWARE = {
    "firmware/lite1": "ATS Lite1 firmware",
    "firmware/legacy-atslite": "ATS Lite (legacy) firmware",
    "firmware/dongle-fw": "Dongle firmware",
    "firmware/marker-control-board": "Marker board firmware",
}
UNRELEASED = "Unreleased"


def sections(changelog: str) -> dict[str, str]:
    """Map each version, newest first, to its text."""
    parts = re.split(r"^## (.+)$", changelog, flags=re.MULTILINE)
    return {
        heading.split(" - ")[0].strip(): body.strip()
        for heading, body in zip(parts[1::2], parts[2::2], strict=True)
    }


def merge(bodies: list[str]) -> str:
    """Join sections, collecting the entries under each "### Changed"-style heading."""
    groups: dict[str, list[str]] = {}
    for body in bodies:
        parts = re.split(r"^### (.+)$", body, flags=re.MULTILINE)
        for heading, text in zip(["", *parts[1::2]], parts[::2], strict=True):
            if text.strip():
                groups.setdefault(heading.strip(), []).append(text.strip())
    return "\n\n".join(
        (f"### {heading}\n\n" if heading else "") + "\n".join(texts)
        for heading, texts in groups.items()
    )


def new_entries(current: str, stable: str, nightly: bool) -> str:
    known = sections(stable)
    return merge(
        [
            body
            for version, body in sections(current).items()
            if (nightly if version == UNRELEASED else version not in known)
        ]
    )


def last_stable(tags: list[str], version: str) -> str | None:
    """The newest Stable tag older than `version`, whose own tag may already exist."""
    limit = tuple(int(part) for part in version.split("-")[0].split("."))
    stable = {}
    for tag in tags:
        if match := re.fullmatch(r"odyssey-desktop-v(\d+)\.(\d+)\.(\d+)", tag):
            found = tuple(int(part) for part in match.groups())
            if found < limit:
                stable[found] = tag
    return stable[max(stable)] if stable else None


def git(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["git", *args], capture_output=True, text=True, check=False)


def package_version(directory: str) -> str:
    manifest = Path(directory, "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "(.+)"$', manifest, flags=re.MULTILINE)
    if not match:
        raise SystemExit(f"{directory}/Cargo.toml has no version")
    return match[1]


def notes(version: str, nightly: bool) -> str:
    tag = last_stable(
        git("tag", "--list", "odyssey-desktop-v*").stdout.split(), version
    )
    if tag is None:
        raise SystemExit("no earlier Stable tag: fetch tags first")

    def entries(directory: str) -> str:
        path = f"{directory}/CHANGELOG.md"
        # The file may be newer than the tag; everything in it is new then.
        stable = git("show", f"{tag}:{path}").stdout
        return new_entries(Path(path).read_text(encoding="utf-8"), stable, nightly)

    app = entries(APP)
    if not nightly and not sections(
        Path(APP, "CHANGELOG.md").read_text(encoding="utf-8")
    ).get(version):
        raise SystemExit(f"{APP}/CHANGELOG.md has no entries for {version}")
    since = tag.removeprefix("odyssey-desktop-v")
    out = [f"## Changes since {since}", app or "No changes to the app."]
    for directory, name in FIRMWARE.items():
        if text := entries(directory):
            # A Nightly's firmware carries the Nightly stamp, not the package version.
            title = name if nightly else f"{name} {package_version(directory)}"
            out += [f"## {title}", text]
    return "\n\n".join(out)


if __name__ == "__main__":
    print(notes(sys.argv[1], "--nightly" in sys.argv[2:]))
