"""Connects to Odyssey Desktop and prints where every device is aimed and where its shots landed."""

import asyncio
import contextlib
import typing

import ohc_uniffi as ohc  # pyright: ignore[reportMissingTypeStubs]

ACCESSORY_TIMESTAMP = 0xFFFFFFFF


def lookup_timestamp(
    hist: ohc.TrackingHistory, impact_ts: int, shot_delay_ms: int
) -> int:
    """Return the device timestamp to look up in the tracking history.

    For real device impacts, subtract shot delay (in µs) from the impact
    timestamp. For accessory impacts (sentinel u32::MAX), anchor to the
    latest tracked event and subtract shot delay from there, giving ~0–10ms
    staleness at 100 Hz.
    """
    shot_delay_us = shot_delay_ms * 1000
    if impact_ts == ACCESSORY_TIMESTAMP:
        latest = hist.latest()
        base_ts = latest.timestamp if latest is not None else ACCESSORY_TIMESTAMP
    else:
        base_ts = impact_ts
    return (base_ts - shot_delay_us) & 0xFFFFFFFF


async def follow_shot_delay(
    client: ohc.Client, device: ohc.Device, shot_delays: dict[bytes, int]
) -> None:
    """Keep one device's shot delay current. The first value arrives right away."""
    device_id = device.uuid.hex()
    try:
        stream = await client.subscribe_shot_delay(device)
        while True:
            shot_delays[device.uuid] = await stream.next()
            print(f"Shot Delay: device_id={device_id}, ms={shot_delays[device.uuid]}")
    except ohc.ClientError as e:
        print(f"Shot delay updates ended: device_id={device_id}: {e}")


async def follow_devices(
    client: ohc.Client,
    shot_delays: dict[bytes, int],
    histories: dict[bytes, ohc.TrackingHistory],
) -> None:
    """Follow the shot delay of every device while it is connected."""
    followers: dict[bytes, asyncio.Task[None]] = {}
    try:
        stream = await client.subscribe_device_list()
        while True:
            devices = {device.uuid: device for device in await stream.next()}
            for uuid in followers.keys() - devices.keys():
                print(f"Disconnected: device_id={uuid.hex()}")
                followers.pop(uuid).cancel()
                shot_delays.pop(uuid, None)
                histories.pop(uuid, None)
            for uuid in devices.keys() - followers.keys():
                print(f"Connected: device_id={uuid.hex()}")
                followers[uuid] = asyncio.create_task(
                    follow_shot_delay(client, devices[uuid], shot_delays)
                )
    except ohc.ClientError as e:
        print(f"Device list ended: {e}")
    finally:
        for follower in followers.values():
            follower.cancel()


async def print_events(
    client: ohc.Client,
    shot_delays: dict[bytes, int],
    histories: dict[bytes, ohc.TrackingHistory],
) -> None:
    """Print tracking events and shots until the stream ends."""
    stream = await client.subscribe_events()
    while True:
        event = await stream.next()
        if not event.is_device_event():
            continue
        device_event: ohc.DeviceEvent = typing.cast(ohc.Event.DEVICE_EVENT, event)[0]
        uuid = device_event.device.uuid
        kind = device_event.kind
        if kind.is_tracking_event():
            tracking: ohc.TrackingEvent = typing.cast(
                ohc.DeviceEventKind.TRACKING_EVENT, kind
            )[0]
            # An event without a timestamp would be found for any lookup near 0.
            if tracking.timestamp != 0:
                if uuid not in histories:
                    histories[uuid] = ohc.TrackingHistory(1000)
                histories[uuid].push(tracking)
            print(
                f"Tracking Event: device_id={uuid.hex()}, x={tracking.aimpoint.x}, y={tracking.aimpoint.y}"
            )
        elif kind.is_impact_event():
            impact: ohc.ImpactEvent = typing.cast(
                ohc.DeviceEventKind.IMPACT_EVENT, kind
            )[0]
            source = (
                "accessory" if impact.timestamp == ACCESSORY_TIMESTAMP else "device"
            )
            shot = None
            if uuid in histories:
                history = histories[uuid]
                shot = history.get_closest(
                    lookup_timestamp(
                        history, impact.timestamp, shot_delays.get(uuid, 0)
                    )
                )
            if shot is None:
                print(
                    f"Impact Event ({source}): device_id={uuid.hex()} (no tracking data)"
                )
            else:
                print(
                    f"Impact Event ({source}): device_id={uuid.hex()}, x={shot.aimpoint.x}, y={shot.aimpoint.y}"
                )


async def run(client: ohc.Client) -> None:
    """Connect and print events until the connection ends."""
    await client.connect()
    print("Connected to Odyssey Hub")
    shot_delays: dict[bytes, int] = {}
    histories: dict[bytes, ohc.TrackingHistory] = {}
    devices = asyncio.create_task(follow_devices(client, shot_delays, histories))
    try:
        await print_events(client, shot_delays, histories)
    finally:
        devices.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await devices


async def main() -> None:
    while True:
        try:
            await run(ohc.Client())
        except ohc.ClientError as e:
            print(f"Not connected: {e!r}")
        await asyncio.sleep(1)


if __name__ == "__main__":
    asyncio.run(main())
