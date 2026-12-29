"""Pairing an ATS Lite tracker with a dongle on BSWorld's simulated radio.

Both hosts are `ble-sim` processes. The tracker runs the firmware's Bluetooth code
(`tracker_link`), and a stand-in for its network core answers the commands with the firmware's
`hci_commands`. The dongle runs the firmware's search (`dongle_link`) and handshake
(`marker_link`). `src/steps.rs` lists what happens when. `firmware/README.md` says how to run this
file.
"""

from __future__ import annotations

import pytest
from bsworld.topology import BluetoothTopology
from hosts import create_host
from short_intervals import add_short_intervals

# Simulated seconds. The steps are 40 s apart.
_STEP_TIMEOUT = 60.0


async def test_tracker_pairs_again_and_again(topo: BluetoothTopology) -> None:
    tracker = create_host(topo, "tracker")
    dongle = create_host(topo, "dongle-tracker")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    for step, on_dongle in (
        ("first pairing", True),
        ("pairing again on the tracker only", False),
        ("pairing again on both", True),
        ("pairing after the dongle forgot the tracker", True),
        ("pairing after the tracker forgot the dongle", True),
    ):
        await tracker.wait_log(rf"\[tracker\] {step}: done", timeout=_STEP_TIMEOUT)
        if on_dongle:
            await dongle.wait_log(r"\[dongle\] paired", timeout=_STEP_TIMEOUT)
    # The computer gives both the same key, and they connect without pairing.
    await tracker.wait_log(r"\[tracker\] a key from USB: done", timeout=_STEP_TIMEOUT)
    await dongle.wait_log(r"\[dongle\] tracker connected", timeout=_STEP_TIMEOUT)
    await tracker.wait_log(r"\[tracker\] PASS")


async def test_the_link_gets_the_short_interval(
    topo: BluetoothTopology, monkeypatch: pytest.MonkeyPatch
) -> None:
    add_short_intervals(monkeypatch)
    tracker = create_host(topo, "tracker")
    dongle = create_host(topo, "dongle-tracker")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    await dongle.wait_log(r"\[dongle\] interval of 2500 us", timeout=_STEP_TIMEOUT)
    await tracker.wait_log(r"\[peripheral\] interval of 2500 us")
    # The link holds for the half minute until the tracker ends it to pair again.
    gone = await dongle.wait_log(r"\[dongle\] tracker gone", timeout=_STEP_TIMEOUT)
    assert "Remote User Terminated Connection" in gone


async def test_an_older_tracker_keeps_its_interval(
    topo: BluetoothTopology, monkeypatch: pytest.MonkeyPatch
) -> None:
    add_short_intervals(monkeypatch, older="hci0")
    tracker = create_host(topo, "tracker")
    dongle = create_host(topo, "dongle-tracker")
    topo.set_channel_attenuation(default_db=45.0)

    await topo.start()
    await dongle.wait_log(
        r"\[dongle\] keeps the first interval: .*Unsupported Remote Feature",
        timeout=_STEP_TIMEOUT,
    )
    await tracker.wait_log(
        r"\[tracker\] pairing again on the tracker only: done", timeout=_STEP_TIMEOUT
    )
