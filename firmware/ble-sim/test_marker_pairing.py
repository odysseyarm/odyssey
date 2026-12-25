"""Marker board pairing, reconnects, control and update on BSWorld's simulated radio.

Both hosts are `ble-sim` processes. The board runs the firmware's BLE peripheral
(`marker_control_board::link`) and the dongle runs the firmware's handshake (`marker_link`).
`src/dongle.rs` describes the timeline. The `dongle-rpa` variant connects from resolvable
private addresses. `firmware/README.md` says how to run this file.
"""

from __future__ import annotations

import os
from pathlib import Path

import pytest
from bsworld.devices import AppSlot, ProcessInstance
from bsworld.topology import BluetoothTopology
from tests.integration.applications import create_application

_LOG_SUBDIR = Path("odyssey")
_DEFAULT_BINARY = Path(__file__).resolve().parent / "target" / "debug" / "ble-sim"
# Simulated seconds. The longest silent step waits for the bond clear at 150 s.
_STEP_TIMEOUT = 180.0


def _create_host(topo: BluetoothTopology, role: str) -> ProcessInstance:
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


@pytest.mark.parametrize(
    ("role", "peer_irk"), [("dongle", "None"), ("dongle-rpa", "Some")]
)
async def test_marker_board_lifecycle(
    topo: BluetoothTopology, role: str, peer_irk: str
) -> None:
    marker = _create_host(topo, "marker")
    dongle = _create_host(topo, role)
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    for step in (
        "enrolled",
        "reconnected with bond",
        "stranger refused",
        "owner kept",
        "unpowered board timed out",
        "reconnected after marker reboot",
        "reconnected after dongle reboot",
        "mode On",
        "mode Auto",
        "demand lapsed",
        "update staged and committed",
        "update confirmed",
        "cleared bond refused",
        "enrolled again",
        "PASS",
    ):
        await dongle.wait_log(rf"\[dongle\] {step}", timeout=_STEP_TIMEOUT)
    for step in (
        "power cut",
        "outputs on",
        "outputs off",
        "update marked",
        "update confirmed",
        "bond cleared",
    ):
        await marker.wait_log(rf"\[marker\] {step}")
    # The board re-encrypted with the dongle's identity, IRK included when it uses privacy.
    await marker.wait_log(rf"Encrypted using bond Identity .*irk: {peer_irk}")


async def test_two_boards_are_secured_at_once(topo: BluetoothTopology) -> None:
    for role in ("marker", "second-marker"):
        _create_host(topo, role)
    dongle = _create_host(topo, "dongle-two")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    for step in (
        "both enrolled",
        "both reconnected with bonds",
        "second reconnected after the first was abandoned",
        "PASS",
    ):
        await dongle.wait_log(rf"\[dongle\] {step}", timeout=30.0)


async def test_board_is_found_while_trackers_are_off(topo: BluetoothTopology) -> None:
    _create_host(topo, "marker")
    dongle = _create_host(topo, "dongle-busy")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    for step in ("found and enrolled", "found and reconnected", "PASS"):
        await dongle.wait_log(rf"\[dongle\] {step}", timeout=30.0)
