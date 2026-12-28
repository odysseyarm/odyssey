"""What a game does with the SDK: one update per frame, then it reads where every tracker aims and
takes the shots. It connects by itself, also when Odyssey Desktop starts later or restarts."""

import contextlib
import time
import typing

import ohc_uniffi as ohc  # pyright: ignore[reportMissingTypeStubs]

MESSAGES = {
    ohc.Desktop.NOT_RUNNING: "Start Odyssey Desktop",
    ohc.Desktop.TOO_OLD: "Update Odyssey Desktop",
    ohc.Desktop.CONNECTED: "Connected to Odyssey Desktop",
}


def play_frame(session: ohc.Session) -> None:
    for device in session.devices():
        aim = session.aim(device.uuid)
        if aim is not None:
            print(
                f"{device.name} aims at ({aim.aimpoint.x:.3f}, {aim.aimpoint.y:.3f})"
                f" on screen {aim.screen_id}"
            )

    while (event := session.next_event()) is not None:
        if not event.is_shot():
            continue
        shot = typing.cast(ohc.SessionEvent.SHOT, event)
        if shot.aim is None:
            print("Shot past every screen")
        else:
            print(f"Shot at ({shot.aim.aimpoint.x:.3f}, {shot.aim.aimpoint.y:.3f})")


def main() -> None:
    session = ohc.Session()
    desktop = session.desktop()
    print(MESSAGES[desktop])
    while True:
        session.update()
        if session.desktop() != desktop:
            desktop = session.desktop()
            print(MESSAGES[desktop])
        play_frame(session)
        time.sleep(1 / 60)


if __name__ == "__main__":
    with contextlib.suppress(KeyboardInterrupt):
        main()
