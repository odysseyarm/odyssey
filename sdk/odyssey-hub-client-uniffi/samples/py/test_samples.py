"""Runs the Python samples and the quickstart programs against a hub with one device.

Usage: test_samples.py <quickstart.md>, with ohc_uniffi installed.
"""

import asyncio
import contextlib
import io
import re
import runpy
import sys
import typing
import unittest
from pathlib import Path
from unittest import mock

import ohc_uniffi as ohc

SAMPLE = Path(__file__).parent / "odyhubclient" / "main.py"
SESSION_SAMPLE = Path(__file__).parent / "odyhubclient" / "session.py"
QUICKSTART = Path(sys.argv.pop(1))
UUID = bytes.fromhex("0a0b0c0d0e0f")


def device() -> ohc.Device:
    return ohc.Device(
        uuid=UUID,
        transport=ohc.Transport.USB,
        control=True,
        dfu=ohc.DfuMode.NONE,
        auto_transport=False,
        firmware_version=None,
        firmware_version_string=None,
        events_transport=ohc.EventsTransport.WIRED,
        events_connected=True,
        product_id=None,
        name="Left",
        netcore_known=False,
        netcore_version=None,
        bootloader_version=None,
        gate=ohc.DeviceGate.NONE,
    )


def pose() -> ohc.Pose:
    return ohc.Pose(
        rotation=ohc.Matrix3f32(
            m11=1.0,
            m12=0.0,
            m13=0.0,
            m21=0.0,
            m22=1.0,
            m23=0.0,
            m31=0.0,
            m32=0.0,
            m33=1.0,
        ),
        translation=ohc.Matrix3x1f32(x=0.0, y=0.0, z=0.0),
    )


def event(kind: typing.Any) -> typing.Any:
    return ohc.Event.DEVICE_EVENT(ohc.DeviceEvent(device=device(), kind=kind))


def aim(timestamp: int, x: float) -> ohc.TrackingEvent:
    return ohc.TrackingEvent(
        timestamp=timestamp,
        aimpoint=ohc.Vector2f32(x=x, y=0.5),
        pose=pose(),
        aim_pose=pose(),
        distance=2.0,
        screen_id=0,
    )


def tracking(timestamp: int, x: float) -> typing.Any:
    return event(ohc.DeviceEventKind.TRACKING_EVENT(aim(timestamp, x)))


def impact(timestamp: int) -> typing.Any:
    return event(ohc.DeviceEventKind.IMPACT_EVENT(ohc.ImpactEvent(timestamp=timestamp)))


class Stream:
    """Gives the other tasks time to run before each item. Ends after the last one, or stays open."""

    def __init__(self, items: list[typing.Any], ends: bool) -> None:
        self.items = iter(items)
        self.ends = ends

    async def next(self) -> typing.Any:
        await asyncio.sleep(0.01)
        for item in self.items:
            return item
        if not self.ends:
            await asyncio.Event().wait()
        raise ohc.ClientError.STREAM_END()


class Hub:
    """Stands in for ohc.Client."""

    def __init__(self, events: list[typing.Any]) -> None:
        self.events = events

    async def connect(self) -> None:
        pass

    async def subscribe_events(self) -> Stream:
        return Stream(self.events, ends=True)

    async def subscribe_device_list(self) -> Stream:
        return Stream([[device()]], ends=False)

    async def subscribe_shot_delay(self, _device: ohc.Device) -> Stream:
        return Stream([10], ends=False)


class Session:
    """Stands in for ohc.Session. Connects in the second frame, and is stopped in the third."""

    def __init__(self) -> None:
        self.frame = 0
        self.events = [
            ohc.SessionEvent.SHOT(device=UUID, aim=aim(1, 0.75)),
            ohc.SessionEvent.SHOT(device=UUID, aim=None),
            ohc.SessionEvent.ZEROED(device=UUID, worked=True),
        ]

    def update(self) -> None:
        self.frame += 1
        if self.frame == 3:
            raise KeyboardInterrupt

    def desktop(self) -> ohc.Desktop:
        return ohc.Desktop.CONNECTED if self.frame == 2 else ohc.Desktop.NOT_RUNNING

    def devices(self) -> list[ohc.Device]:
        return [device()] if self.frame == 2 else []

    def aim(self, uuid: bytes) -> ohc.TrackingEvent | None:
        return aim(1, 0.25) if uuid == UUID else None

    def next_event(self) -> typing.Any:
        return self.events.pop(0) if self.frame == 2 and self.events else None


def quickstart(number: int) -> typing.Any:
    programs = re.findall(r"```python\n(.*?)```", QUICKSTART.read_text(), re.DOTALL)
    return compile(programs[number], "quickstart.md", "exec")


class Samples(unittest.TestCase):
    def output(
        self,
        run: typing.Callable[[], None],
        ends_with: type[BaseException] = ohc.ClientError.STREAM_END,
    ) -> str:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), self.assertRaises(ends_with):
            run()
        return out.getvalue()

    def test_quickstart_prints_aims_and_shots(self) -> None:
        with mock.patch.object(ohc, "Session", Session):
            out = self.output(lambda: exec(quickstart(0), {}), KeyboardInterrupt)
        self.assertEqual(
            out.splitlines(),
            [
                "Waiting for Odyssey Desktop",
                "Left: aimpoint (0.250, 0.500)",
                "shot at (0.750, 0.500)",
            ],
        )

    def test_quickstart_without_a_loop_prints_the_aimpoint(self) -> None:
        with mock.patch.object(ohc, "Client", lambda: Hub([tracking(1, 0.25)])):
            out = self.output(lambda: exec(quickstart(1), {}))
        self.assertEqual(out, "0a0b0c0d0e0f: aimpoint (0.250, 0.500)\n")

    def test_session_sample_prints_aims_and_shots(self) -> None:
        main = runpy.run_path(str(SESSION_SAMPLE))["main"]
        with mock.patch.object(ohc, "Session", Session):
            out = self.output(main, KeyboardInterrupt)
        self.assertEqual(
            out.splitlines(),
            [
                "Start Odyssey Desktop",
                "Connected to Odyssey Desktop",
                "Left aims at (0.250, 0.500) on screen 0",
                "Shot at (0.750, 0.500)",
                "Shot past every screen",
            ],
        )

    def test_a_session_works_before_it_connects(self) -> None:
        session = ohc.Session()
        self.assertEqual(session.devices(), [])
        self.assertIsNone(session.aim(UUID))
        self.assertIsNone(session.next_event())
        with self.assertRaises(ohc.ClientError.INVALID_ARGUMENT):
            session.aim(b"short")

    def test_sample_scores_a_shot_where_the_trigger_broke(self) -> None:
        # The shot delay is 10 ms, so the impact at 60 ms belongs to the event at 50 ms. The
        # event without a timestamp must not be the one found for the impact at 10 ms.
        events = [
            tracking(20_000, 0.1),
            tracking(50_000, 0.25),
            tracking(60_000, 0.75),
            tracking(0, 0.9),
            impact(60_000),
            impact(10_000),
        ]
        run = runpy.run_path(str(SAMPLE))["run"]
        out = self.output(lambda: asyncio.run(run(Hub(events))))
        shots = [line for line in out.splitlines() if line.startswith("Impact")]
        self.assertEqual(
            [re.sub(r".*x=([0-9.]{1,4}).*", r"\1", shot) for shot in shots],
            ["0.25", "0.10"],
        )


if __name__ == "__main__":
    unittest.main()
