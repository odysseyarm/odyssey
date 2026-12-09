#!/usr/bin/env python3
"""Isolated private uploader credential and publication checks."""

import os
import subprocess
import tempfile
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent


def run(script: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(script)], env=env, text=True, capture_output=True
    )


def check() -> None:
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        action = root / "action"
        action.mkdir()
        script = action / "upload.sh"
        script.write_text((SCRIPTS / "upload.sh").read_text())
        (action / "paths.sh").write_text(
            'if [ "${TEST_PRIVATE:-}" = 1 ]; then\n'
            '  printf "/nix/store/private\\n" >"$PRIVATE_SELECTION"\n'
            '  printf ".#tracking\\n" >"$PRIVATE_INSTALLABLE_SELECTION"\n'
            "fi\n"
            'if [ "${TEST_PUBLIC:-}" = 1 ]; then\n'
            '  printf "/nix/store/public\\n"\n'
            '  printf ".#host\\n" >"$PUBLIC_SELECTION"\n'
            "fi\n"
        )
        bindir = root / "bin"
        bindir.mkdir()
        log = root / "calls"
        nix = bindir / "nix"
        nix.write_text(
            '#!/bin/sh\npayload=$(cat); printf "%s|%s|%s|%s\\n" "$*" "${AWS_ACCESS_KEY_ID:-}" "${AWS_PROFILE:-}" "$payload" >>"$CALL_LOG"\n'
        )
        nix.chmod(0o755)
        base = {"PATH": f"{bindir}:{os.environ['PATH']}", "CALL_LOG": str(log)}
        private = {
            "PRIVATE_BUILDS": ".#tracking",
            "PRIVATE_SIGNING_KEY": "private-key",
            "PRIVATE_ACCESS_KEY_ID": "private-id",
            "PRIVATE_SECRET_ACCESS_KEY": "private-secret",
            "TEST_PRIVATE": "1",
        }
        success = run(script, base | private)
        assert success.returncode == 0, success.stderr
        calls = log.read_text()
        assert "store sign -k" in calls and "s3://odyssey-cache-private?" in calls
        assert "s3://odyssey-cache?" not in calls
        assert "|private-id|" in calls
        assert "copy --no-recursive" in calls and ".#tracking" in calls
        for missing_key in (
            "PRIVATE_SIGNING_KEY",
            "PRIVATE_ACCESS_KEY_ID",
            "PRIVATE_SECRET_ACCESS_KEY",
        ):
            log.unlink(missing_ok=True)
            incomplete = {
                key: value for key, value in private.items() if key != missing_key
            }
            missing = run(
                script,
                base | incomplete | {"TEST_PUBLIC": "1", "NIX_SIGNING_KEY": "public"},
            )
            assert missing.returncode != 0 and missing_key in missing.stderr
            assert not log.exists(), (
                "missing private credentials must prevent all publication"
            )
        public = run(script, base | {"TEST_PUBLIC": "1"})
        assert public.returncode != 0 and "NIX_SIGNING_KEY" in public.stderr
        assert not log.exists(), "public selection still requires a signing key"
        public = run(
            script,
            base
            | {
                "TEST_PUBLIC": "1",
                "NIX_SIGNING_KEY": "public-key",
                "AWS_PROFILE": "local",
            },
        )
        assert public.returncode == 0, public.stderr
        calls = log.read_text()
        assert "s3://odyssey-cache?" in calls
        assert "copy --no-recursive" in calls and ".#host" in calls
        log.unlink()
        key_file = root / "private.key"
        key_file.write_text("private-key")
        profiled = run(
            script,
            base
            | {
                "TEST_PUBLIC": "1",
                "TEST_PRIVATE": "1",
                "NIX_SIGNING_KEY": "public-key",
                "AWS_PROFILE": "public-profile",
                "AWS_ACCESS_KEY_ID": "public-id",
                "AWS_SECRET_ACCESS_KEY": "public-secret",
                "AWS_SESSION_TOKEN": "public-session",
                "PRIVATE_BUILDS": ".#tracking",
                "PRIVATE_SIGNING_KEY_FILE": str(key_file),
                "PRIVATE_CACHE_AWS_PROFILE": "private-profile",
            },
        )
        assert profiled.returncode == 0, profiled.stderr
        calls = log.read_text()
        assert f"store sign -k {key_file}" in calls
        private_copies = [
            line for line in calls.splitlines() if "s3://odyssey-cache-private?" in line
        ]
        assert len(private_copies) == 2, calls
        assert all("||private-profile|" in line for line in private_copies), calls
        assert any(
            "s3://odyssey-cache?" in line and "|public-id|public-profile|" in line
            for line in calls.splitlines()
        ), calls


if __name__ == "__main__":
    check()
    print("Uploader private-only self-check passed")
