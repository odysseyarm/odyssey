<!-- order: 0 -->
<!-- sidebar-label: Overview -->
<!-- description: Read where Odyssey devices aim, where they are, and when they fire, from your own game, simulator, or training app. -->

# Build with Odyssey

The Odyssey client SDK provides live access to Odyssey devices from your game,
simulator, or training app.

![Odyssey devices connect to Odyssey Desktop over USB, Bluetooth, or the dongle. Odyssey Desktop runs the Odyssey hub service, which does the tracking. Your app connects to it on the same computer with the client SDK.](./images/data-flow.svg)

Your app never talks to a device directly. Odyssey Desktop runs the
**Odyssey hub service**, or **hub** for short. It talks to the devices, holds
the screen calibration, does the tracking, and applies each device's zero. Your
app connects to the hub on the same computer and subscribes to its events.

> [!IMPORTANT]
> Your app receives tracking data only while Odyssey Desktop is running, the
> device is connected, and the screen is calibrated in Odyssey Desktop.

## What you get

For each device, your app gets:

- Its aimpoint: where it is aimed, as a fraction of the screen.
- Its pose: where it is in front of the screen and which way it points, in
  meters.
- A shot event each time it fires, with the device's timestamp.

Your app can also zero each device, so that its aimpoint lines up with where its
shots land.

## Languages

The SDK is written in Rust, with bindings for C#, Python, C, and C++. Every
language has the same events and fields. Only the naming style changes: for
example, `screen_id` in Rust, Python, and C is `ScreenId` in C#.

| Language | Typical use |
|---|---|
| C# | Unity, Godot (.NET), other .NET apps |
| C++ | Unreal Engine, native apps |
| Python | Tools, prototypes, recording data |
| Rust | Bevy, native apps |

## Start here

<!-- cards -->
- [Installation](./install.md): add the SDK to your project.
- [Quickstart](./quickstart.md): connect and print where each device is aimed.
- [Coordinate system](./coordinate-systems.md): what aimpoints and poses mean, and how they map to Unity, Unreal, Godot, and Bevy.
- [Tracking events](./tracking.md): every event the hub sends, field by field.
- [Scoring shots](./shots.md): find where a device was aimed at the moment it fired.
- [Zeroing](./zeroing.md): make each device's aimpoint land where its shots do.
- [Errors](./errors.md): find out why a call failed, and what to do about it.
<!-- /cards -->
