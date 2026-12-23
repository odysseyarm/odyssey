"""Check the games list before Odyssey Desktop reads it.

Usage: check-games.py [games/games.json]
Downloads every build in the list, checks its size and SHA-256, and checks the zip
file and the odyssey-game.json inside it. The rules match the ones Desktop enforces
(crates/odyssey-desktop/src/games). The format is in docs/development/releases.md.
"""

import hashlib
import io
import json
import re
import sys
import tempfile
import unicodedata
import urllib.request
import zipfile
from collections.abc import Callable
from typing import IO, Any

URL_PREFIX = "https://github.com/odysseyarm/"
MAX_ARCHIVE_BYTES = 4 * 1024**3
MAX_UNPACKED_BYTES = 8 * 1024**3
MAX_FILES = 50_000
MAX_LIST_BYTES = 1024**2
MAX_MANIFEST_BYTES = 64 * 1024
ID = re.compile(r"[a-z0-9-]{1,64}")
PLATFORM = re.compile(r"(windows|linux|macos)-(x86_64|aarch64)")
SHA256 = re.compile(r"[0-9a-fA-F]{64}")
# The pattern from https://semver.org.
SEMVER = re.compile(
    r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(-((0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(\.(0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?"
    r"(\+([0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*))?",
    re.ASCII,
)
Fetch = Callable[[str, int, IO[bytes]], str]


class Invalid(Exception):
    pass


def require(condition: object, message: str) -> None:
    if not condition:
        raise Invalid(message)


def text(value: object) -> bool:
    return isinstance(value, str) and value.strip() != ""


def safe_path(path: str) -> bool:
    return all(
        part
        and not part.endswith((".", " "))
        and "\\" not in part
        and ":" not in part
        and not any(unicodedata.category(c) == "Cc" for c in part)
        for part in path.split("/")
    )


def check_zip(file: IO[bytes], game_id: str, version: str, platform: str) -> None:
    with zipfile.ZipFile(file) as archive:
        entries = archive.infolist()
        require(len(entries) <= MAX_FILES, f"more than {MAX_FILES} files")
        require(
            sum(entry.file_size for entry in entries) <= MAX_UNPACKED_BYTES,
            "unpacks to more than Desktop accepts",
        )
        files = {}
        seen = set()
        for entry in entries:
            name = entry.orig_filename.replace("\\", "/")
            path = name.removesuffix("/")
            require(safe_path(path), f"unsafe path {name!r}")
            # Windows treats names that differ only in case as the same file.
            require(path.lower() not in seen, f"{name} appears twice")
            seen.add(path.lower())
            mode = entry.external_attr >> 16 if entry.create_system == 3 else 0
            require(mode & 0o170000 != 0o120000, f"{name} is a symbolic link")
            require(not entry.flag_bits & 1, f"{name} is encrypted")
            require(
                entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED),
                f"{name} is not stored or deflated",
            )
            if not name.endswith("/"):
                files[path] = (entry, mode)
        require(archive.testzip() is None, "a file fails its CRC check")

        require("odyssey-game.json" in files, "no odyssey-game.json at the root")
        entry = files["odyssey-game.json"][0]
        require(entry.file_size <= MAX_MANIFEST_BYTES, "odyssey-game.json is too large")
        manifest = json.loads(archive.read(entry))
    require(manifest.get("schema") == 1, "odyssey-game.json: schema must be 1")
    for key, expected in (
        ("id", game_id),
        ("version", version),
        ("platform", platform),
    ):
        require(
            manifest.get(key) == expected,
            f"odyssey-game.json: {key} is {manifest.get(key)!r}, not {expected!r}",
        )
    require(text(manifest.get("name")), "odyssey-game.json: name is missing")
    program = manifest.get("program")
    require(text(program) and safe_path(program), "odyssey-game.json: unsafe program")
    require(program in files, f"odyssey-game.json: {program} is not in the zip file")
    require(
        platform.startswith("windows") or files[program][1] & 0o111,
        f"{program} is not executable",
    )


def download(url: str, size: int, file: IO[bytes]) -> str:
    """Writes `url` to `file`, which must hold `size` bytes, and returns the SHA-256."""
    digest = hashlib.sha256()
    received = 0
    with urllib.request.urlopen(url, timeout=60) as response:
        while received <= size and (chunk := response.read(1024**2)):
            received += len(chunk)
            digest.update(chunk)
            file.write(chunk)
    require(received == size, f"the download is not {size} bytes")
    return digest.hexdigest()


def check_build(
    game: dict[str, Any], platform: str, build: dict[str, Any], fetch: Fetch
) -> None:
    require(PLATFORM.fullmatch(platform), "unknown platform")
    url: Any = build.get("url")
    size: Any = build.get("size")
    sha256: Any = build.get("sha256")
    require(
        isinstance(url, str)
        and url.startswith(URL_PREFIX)
        and ".." not in url
        and "\\" not in url
        and "%2e" not in url.lower()
        and not any(c.isspace() or unicodedata.category(c) == "Cc" for c in url),
        f"url must start with {URL_PREFIX}",
    )
    require(type(size) is int and 0 < size <= MAX_ARCHIVE_BYTES, "bad size")
    require(isinstance(sha256, str) and SHA256.fullmatch(sha256), "bad sha256")
    with tempfile.TemporaryFile() as file:
        actual = fetch(url, size, file)
        require(actual == sha256.lower(), f"sha256 is {actual}")
        file.seek(0)
        check_zip(file, game["id"], game["version"], platform)


def check_list(body: bytes, fetch: Fetch = download) -> list[str]:
    """Returns one message for each problem in the list."""
    if len(body) > MAX_LIST_BYTES:
        return ["the list is larger than Desktop accepts"]
    try:
        listed = json.loads(body)
    except ValueError as error:
        return [f"not JSON: {error}"]
    if not (
        isinstance(listed, dict)
        and listed.get("schema") == 1
        and isinstance(listed.get("games"), list)
    ):
        return ['the list must be {"schema": 1, "games": [...]}']

    problems = []
    ids = set()
    for index, game in enumerate(listed["games"]):
        where = f"games[{index}]"
        try:
            require(isinstance(game, dict), "not an object")
            game_id = game.get("id")
            require(isinstance(game_id, str) and ID.fullmatch(game_id), "bad id")
            where = game_id
            require(game_id not in ids, "listed twice")
            ids.add(game_id)
            require(text(game.get("name")), "name is missing")
            require(isinstance(game.get("summary"), str), "summary is missing")
            page = game.get("page")
            require(isinstance(page, str) and page.startswith(URL_PREFIX), "bad page")
            version = game.get("version")
            require(
                isinstance(version, str) and SEMVER.fullmatch(version), "bad version"
            )
            require(isinstance(game.get("builds"), dict), "builds is missing")
        except Invalid as error:
            problems.append(f"{where}: {error}")
            continue
        for platform, build in game["builds"].items():
            try:
                require(isinstance(build, dict), "not an object")
                check_build(game, platform, build, fetch)
            except (Invalid, OSError, ValueError, zipfile.BadZipFile) as error:
                problems.append(f"{where} {platform}: {error}")
    return problems


def self_test() -> None:
    def zip_bytes(program_mode: int) -> bytes:
        out = io.BytesIO()
        with zipfile.ZipFile(out, "w") as archive:
            manifest = {
                "schema": 1,
                "id": "demo",
                "name": "Demo",
                "version": "1.0.0",
                "platform": "linux-x86_64",
                "program": "bin/demo",
            }
            archive.writestr("odyssey-game.json", json.dumps(manifest))
            info = zipfile.ZipInfo("bin/demo")
            info.create_system = 3
            info.external_attr = (0o100000 | program_mode) << 16
            archive.writestr(info, "#!/bin/sh\n")
        return out.getvalue()

    def problems(data: bytes, **changes: str) -> list[str]:
        build = {
            "url": URL_PREFIX + "demo.zip",
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        } | changes

        def fetch(_url: str, _size: int, file: IO[bytes]) -> str:
            file.write(data)
            return hashlib.sha256(data).hexdigest()

        game = {
            "id": "demo",
            "name": "Demo",
            "summary": "",
            "page": URL_PREFIX,
            "version": "1.0.0",
            "builds": {"linux-x86_64": build},
        }
        return check_list(json.dumps({"schema": 1, "games": [game]}).encode(), fetch)

    good = zip_bytes(0o755)
    assert problems(good) == [], problems(good)
    assert problems(good, sha256="0" * 64)
    assert problems(good, url="https://example.com/demo.zip")
    assert problems(zip_bytes(0o644))
    assert problems(b"not a zip")


def main() -> int:
    path = sys.argv[1] if len(sys.argv) > 1 else "games/games.json"
    with open(path, "rb") as file:
        problems = check_list(file.read())
    for problem in problems:
        print(f"::error file={path}::{problem}")
    if not problems:
        print(f"{path} is valid")
    return 1 if problems else 0


if __name__ == "__main__":
    self_test()
    sys.exit(main())
