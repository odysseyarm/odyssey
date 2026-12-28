"""Marker board pairing, reconnects, control and update on BSWorld's simulated radio.

Both hosts are `ble-sim` processes. The board runs the firmware's BLE peripheral
(`marker_control_board::link`) and the dongle runs the firmware's handshake (`marker_link`).
`src/dongle.rs` describes the timeline. The `dongle-rpa` variant connects from resolvable
private addresses. `firmware/README.md` says how to run this file.
"""

from __future__ import annotations

import pytest
from bsworld.topology import BluetoothTopology
from hosts import create_host

# Simulated seconds. The longest silent step waits for the bond clear at 150 s.
_STEP_TIMEOUT = 180.0


@pytest.mark.parametrize(
    ("role", "peer_irk"), [("dongle", "None"), ("dongle-rpa", "Some")]
)
async def test_marker_board_lifecycle(
    topo: BluetoothTopology, role: str, peer_irk: str
) -> None:
    marker = create_host(topo, "marker")
    dongle = create_host(topo, role)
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
        "enrolled while still bonded",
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
        create_host(topo, role)
    dongle = create_host(topo, "dongle-two")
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
    create_host(topo, "marker")
    dongle = create_host(topo, "dongle-busy")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    for step in ("found and enrolled", "found and reconnected", "PASS"):
        await dongle.wait_log(rf"\[dongle\] {step}", timeout=30.0)
