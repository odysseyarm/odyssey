#!/usr/bin/env python3
"""Exercise exact-revision build and upload selection with a local jj remote."""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent


def check(shell: str, private: str) -> None:
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        repo = root / "repo"
        remote = root / "remote"
        scripts = root / "scripts"
        scripts.mkdir()
        push = scripts / "push.sh"
        push.write_bytes((SCRIPTS / "push.sh").read_bytes())
        uploads = root / "uploads"
        (scripts / "upload.sh").write_text(
            'printf "%s|%s|%s\\n" "$PATHS" "$PUBLIC_BUILDS" "$PRIVATE_BUILDS" >>"$UPLOAD_LOG"\n'
            'exit "${UPLOAD_STATUS:-0}"\n'
        )
        jj_config = root / "jj.toml"
        jj_config.write_text(
            '[user]\nname = "Cache Test"\nemail = "cache-test@example.invalid"\n'
            "[aliases]\npush = "
            + json.dumps(["util", "exec", "--", "bash", str(push)])
            + '\n[remotes.origin]\nauto-track-bookmarks = "*"\n'
        )
        env = os.environ | {
            "JJ_CONFIG": str(jj_config),
            "UPLOAD_LOG": str(uploads),
            "PUBLIC_BUILDS": "unrelated-public-build",
            "PATHS": "unrelated-public-output",
        }

        def run(
            *args: str, check: bool = True, cwd: Path = repo
        ) -> subprocess.CompletedProcess[str]:
            result = subprocess.run(
                args,
                cwd=cwd,
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            if check and result.returncode:
                raise RuntimeError(f"{args}: {result.stdout}\n{result.stderr}")
            return result

        subprocess.run(
            ["jj", "git", "init", "--colocate", str(remote)], env=env, check=True
        )
        subprocess.run(
            ["jj", "git", "init", "--colocate", str(repo)], env=env, check=True
        )
        run("jj", "git", "remote", "add", "origin", str(remote))
        system = run(
            "nix", "eval", "--impure", "--raw", "--expr", "builtins.currentSystem"
        ).stdout

        def write_flake(name: str, cwd: Path = repo) -> None:
            name = f"{name}-{root.name}"
            (cwd / "flake.nix").write_text(f'''{{
  inputs.odyssey-cv = {{ url = "path:{private}"; flake = false; }};
  outputs = inputs: let
    builder = builtins.appendContext "{shell}" {{ "{Path(shell).parent.parent}" = {{ path = true; }}; }};
    drv = builtins.derivation {{
      name = "{name}"; system = "{system}"; inherit builder;
      outputs = [ "out" ];
      args = [ "-c" "printf fixture > $out" ];
    }};
    tracking = builtins.derivation {{
      name = "{name}-tracking"; system = "{system}"; inherit builder;
      outputs = [ "out" ];
      args = [ "-c" "printf dependency > $out" ];
    }};
    format = builtins.derivation {{
      name = "{name}-format"; system = "{system}"; inherit builder;
      outputs = [ "out" ];
      args = [ "-c" "printf format > $out" ];
    }};
    lint = builtins.derivation {{
      name = "{name}-lint"; system = "{system}"; inherit builder;
      outputs = [ "out" ];
      args = [ "-c" "printf lint > $out" ];
    }};
  in {{
    packages.{system}.xtask = drv;
    packages.{system}.host = drv;
    packages.{system}.tracking = tracking;
    checks.{system}.host-lint = lint;
    checks.{system}.format = format;
    checks.{system}.host-tests = drv;
    checks.{system}.tracking-tests = tracking;
  }};
}}''')

        write_flake("cache-revision-first")
        run("jj", "status")
        run("nix", "flake", "lock", "--offline")
        run("jj", "describe", "-m", "test: First cache revision")
        first = run("jj", "log", "--no-graph", "-r", "@", "-T", "commit_id").stdout
        run(
            "nix",
            "build",
            "--impure",
            "--no-link",
            f"git+file://{repo}?rev={first}#xtask",
        )
        run("jj", "new", "-m", "test: Second cache revision")
        write_flake("cache-revision-second")
        run("jj", "describe", "-m", "test: Second cache revision")
        second = run("jj", "log", "--no-graph", "-r", "@", "-T", "commit_id").stdout
        run("jj", "bookmark", "create", "cache-test")
        for label, command in (
            ("dependency", "printf dependency > $out"),
            ("lint", "printf lint > $out"),
            ("format", "printf format > $out"),
        ):
            run("jj", "new", "-r", second, "-m", f"test: Failing {label} revision")
            write_flake(f"cache-revision-{label}-failure")
            flake = repo / "flake.nix"
            flake.write_text(flake.read_text().replace(command, "exit 17"))
            run("jj", "bookmark", "create", "build-failure")
            rejected = run(
                "jj",
                "push",
                "--bookmark",
                "build-failure",
                check=False,
            )
            assert rejected.returncode != 0, rejected.stdout + rejected.stderr
            assert not uploads.exists(), rejected.stdout + rejected.stderr
            assert not run(
                "jj", "log", "--no-graph", "-r", "remote_bookmarks()", "-T", "commit_id"
            ).stdout
            run("jj", "bookmark", "delete", "build-failure")
        run("jj", "new", "-r", second, "-m", "test: Push checked revision")

        dry = run("jj", "push", "--bookmark", "cache-test", "--dry-run")
        assert not uploads.exists(), dry.stdout + dry.stderr
        env["UPLOAD_STATUS"] = "17"
        pushed = run("jj", "push", "--bookmark", "cache-test")
        del env["UPLOAD_STATUS"]
        assert (
            run(
                "jj", "log", "--no-graph", "-r", "remote_bookmarks()", "-T", "commit_id"
            ).stdout
            == second
        ), pushed.stdout + pushed.stderr
        assert "Private cache upload failed" in pushed.stderr, pushed.stderr
        uri = f"git+file://{run('jj', 'git', 'root').stdout.strip()}?rev={second}"
        expected = [
            f"{uri}#host",
            f"{uri}#tracking",
            f"{uri}#xtask",
            f"{uri}#checks.{system}.host-lint",
            f"{uri}#checks.{system}.host-tests",
            f"{uri}#checks.{system}.tracking-tests",
        ]
        assert uploads.read_text() == "||" + " ".join(expected) + "\n"
        uploads.unlink()
        run("jj", "push", "--bookmark", "cache-test")
        assert not uploads.exists()
        run("jj", "bookmark", "delete", "cache-test")
        deleted = run("jj", "push", "--deleted")
        assert not uploads.exists()
        assert not run(
            "jj", "log", "--no-graph", "-r", "remote_bookmarks()", "-T", "commit_id"
        ).stdout, deleted.stdout + deleted.stderr
        linked = root / "linked"
        default_revision = run(
            "jj", "log", "--no-graph", "-r", "@", "-T", "commit_id"
        ).stdout
        run("jj", "workspace", "list")
        run(
            "jj",
            "workspace",
            "add",
            "--sparse-patterns",
            "empty",
            "--name",
            "linked",
            "-r",
            second,
            str(linked),
        )
        run(
            "jj",
            "sparse",
            "set",
            "--clear",
            "--add",
            "flake.nix",
            "--add",
            "flake.lock",
            cwd=linked,
        )
        write_flake("cache-revision-linked", cwd=linked)
        run("jj", "describe", "-m", "test: Push linked workspace", cwd=linked)
        run("jj", "bookmark", "create", "linked-cache", cwd=linked)
        linked_revision = run(
            "jj", "log", "--no-graph", "-r", "@", "-T", "commit_id", cwd=linked
        ).stdout
        assert not (linked / ".git").exists()
        preview = run("jj", "push", "--revisions", "@", "--dry-run", cwd=linked)
        assert "bookmark: linked-cache" in preview.stdout + preview.stderr, (
            preview.stdout + preview.stderr
        )
        run("jj", "push", "--revisions", "@", cwd=linked)
        assert uploads.read_text() == (
            "||"
            + " ".join(
                target.replace(f"?rev={second}", f"?rev={linked_revision}")
                for target in expected
            )
            + "\n"
        )
        assert (
            run(
                "jj",
                "log",
                "--no-graph",
                "-r",
                "linked-cache@origin",
                "-T",
                "commit_id",
            ).stdout
            == linked_revision
        )
        assert (
            run("jj", "log", "--no-graph", "-r", "@", "-T", "commit_id").stdout
            == default_revision
        )
    print("Revision gate self-check passed")


if __name__ == "__main__":
    check(*sys.argv[1:])
