#!/usr/bin/env python3
"""Exercise queue recovery with the real store fixtures created by test.sh."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

import local


def check(
    drv: str,
    output: str,
    dependency: str,
    unbuilt_drv: str,
    unbuilt_output: str,
    dynamic_drv: str,
    dynamic_output: str,
    dynamic_dependency: str,
) -> None:
    with tempfile.TemporaryDirectory() as work:
        state = Path(work) / "state"
        events = Path(work) / "events"
        events.mkdir()
        (events / Path(drv).name).write_text(f"{drv}\n{output}\n")
        db = local.open_queue(state)
        local.record_completed(db, events)
        assert db.execute(
            "SELECT outputs FROM completed WHERE drv=?", (drv,)
        ).fetchone() == (json.dumps([output]),)
        local.register(db, f"closures old-revision {drv} {output}")
        db.close()

        db = local.open_queue(state)
        local.register(db, f"outputs current-revision {unbuilt_drv} {unbuilt_output}")
        local.discover(db, state)
        rows, selection = local.pending_selection(db)
        assert [row[2] for row in rows] == [drv]
        assert selection["PUBLIC_BUILDS"] == drv
        root = state / "roots" / rows[0][0]
        references = subprocess.check_output(
            ["nix-store", "--query", "--requisites", str(root.resolve())], text=True
        ).split()
        assert output in references and dependency in references
        assert (
            subprocess.run(
                ["nix-store", "--check-validity", unbuilt_output],
                stderr=subprocess.DEVNULL,
                check=False,
            ).returncode
            != 0
        )

        def offline(_selection: dict[str, str]) -> None:
            raise OSError("Connection unavailable")

        try:
            local.flush(db, state, offline)
        except OSError:
            pass
        else:
            raise AssertionError("Upload failure was ignored")
        db.close()
        db = local.open_queue(state)
        assert root.exists() and local.pending_selection(db)[0]

        def copy(_selection: dict[str, str]) -> None:
            subprocess.run(
                ["nix", "copy", "--to", f"file://{work}/cache", output, dependency],
                check=True,
            )

        local.flush(db, state, copy)
        assert not root.is_symlink() and not local.pending_selection(db)[0]
        db.close()
        db = local.open_queue(state)
        local.register(db, f"closures same-revision {drv} {output}")
        local.discover(db, state)
        assert not local.pending_selection(db)[0]
        assert db.execute(
            "SELECT status FROM approvals WHERE drv=?", (unbuilt_drv,)
        ).fetchone() == ("waiting",)
        (events / Path(unbuilt_drv).name).write_text(
            f"{unbuilt_drv}\n{unbuilt_output}\n"
        )
        local.record_completed(db, events)
        try:
            local.discover(db, state)
        except ValueError as error:
            assert "collected before upload" in str(error)
        else:
            raise AssertionError(
                "Previously completed but missing output was silently skipped"
            )
        db.close()
    with tempfile.TemporaryDirectory() as work:
        state = Path(work)
        db = local.open_queue(state)
        local.register(db, f"private-closures tracking {drv} {output}")
        local.discover(db, state)
        rows, selection = local.pending_selection(db)
        assert rows
        assert selection["PRIVATE_BUILDS"] == drv
        assert not selection["PUBLIC_BUILDS"] and not selection["PATHS"]
        root = state / "roots" / rows[0][0]
        references = subprocess.check_output(
            ["nix-store", "--query", "--requisites", str(root.resolve())], text=True
        ).split()
        assert {drv, output, dependency} <= set(references)
        local.register(db, f"outputs public-output {drv} {output}")
        local.discover(db, state)

        def copy_public(selected: dict[str, str]) -> None:
            subprocess.run(
                [
                    "nix",
                    "copy",
                    "--to",
                    f"file://{work}/cache",
                    *selected["PATHS"].split(),
                ],
                check=True,
            )

        local.flush(db, state, copy_public, upload_private=False)
        rows, selection = local.pending_selection(db)
        assert len(rows) == 1 and rows[0][1] == "private-closures"
        assert selection["PRIVATE_BUILDS"] == drv and root.exists()
        assert db.execute(
            "SELECT status FROM approvals WHERE policy='outputs'"
        ).fetchone() == ("uploaded",)
        db.close()
        db = local.open_queue(state)

        def copy_private(selected: dict[str, str]) -> None:
            paths = subprocess.check_output(
                [
                    "nix-store",
                    "--query",
                    "--requisites",
                    "--include-outputs",
                    *selected["PRIVATE_BUILDS"].split(),
                ],
                text=True,
            ).split()
            subprocess.run(
                [
                    "nix",
                    "copy",
                    "--to",
                    f"file://{work}/private-cache",
                    *paths,
                ],
                check=True,
            )

        local.flush(db, state, copy_private)
        assert not local.pending_selection(db)[0] and not root.is_symlink()
        for path in (drv, output, dependency):
            store_hash = Path(path).name.split("-", 1)[0]
            assert (state / "private-cache" / f"{store_hash}.narinfo").is_file()
        db.close()
    with tempfile.TemporaryDirectory() as work:
        state = Path(work) / "state"
        events = Path(work) / "events"
        events.mkdir()
        actual_drv = subprocess.check_output(
            ["nix", "path-info", "--derivation", dynamic_output], text=True
        ).strip()
        assert actual_drv != dynamic_drv
        (events / Path(actual_drv).name).write_text(f"{actual_drv}\n{dynamic_output}\n")
        db = local.open_queue(state)
        local.record_completed(db, events)
        local.register(db, f"closures dynamic {dynamic_drv} {dynamic_output}")
        local.discover(db, state)
        rows, selection = local.pending_selection(db)
        assert len(rows) == 1 and rows[0][2] == dynamic_drv
        assert selection["PUBLIC_BUILDS"] == dynamic_drv
        assert db.execute(
            "SELECT outputs FROM approvals WHERE drv=?", (dynamic_drv,)
        ).fetchone() == (json.dumps([dynamic_output]),)
        root = state / "roots" / rows[0][0]
        references = subprocess.check_output(
            ["nix-store", "--query", "--requisites", str(root.resolve())], text=True
        ).split()
        assert dynamic_output in references and dynamic_dependency in references
        db.close()
    print(
        "Queue self-check passed: revision changes, reboot recovery, retry retention, build-closure GC roots, and successful acknowledgement"
    )


if __name__ == "__main__":
    check(*sys.argv[1:])
