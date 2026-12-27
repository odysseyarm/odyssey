"""Starts `ble-sim` processes as Bluetooth hosts in a BSWorld test."""

from __future__ import annotations

import os
from pathlib import Path

import pytest
from bsworld.devices import AppSlot, ProcessInstance
from bsworld.topology import BluetoothTopology
from tests.integration.applications import create_application

_LOG_SUBDIR = Path("odyssey")
_DEFAULT_BINARY = Path(__file__).resolve().parent / "target" / "debug" / "ble-sim"


def create_host(topo: BluetoothTopology, role: str) -> ProcessInstance:
    binary = Path(os.environ.get("ODYSSEY_BLE_SIM_BIN", _DEFAULT_BINARY))
    if not binary.is_file():
        pytest.fail(
            f"ble-sim binary missing: {binary}; run `cargo build` in firmware/ble-sim"
        )

    def argv(executable: Path, slot: AppSlot) -> list[str | Path]:
        return [
            executable,
            role,
            slot.hci_sock.parent,
            slot.phy_id,
            str(slot.dev_id),
            slot.hci_sock,
        ]

    host = create_application(
        topo, binary=binary, argv=argv, label=role, log_subdir=_LOG_SUBDIR / role
    )
    host.attach(topo.add_controller(log_subdir=_LOG_SUBDIR / role))
    return host
