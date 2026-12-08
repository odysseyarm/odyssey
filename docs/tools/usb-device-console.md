# USB device console

This console is tailored to my own Odyssey hardware bench. Contributions to
support other setups are welcome.

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices
```

The console shows the physical ports of one selected hub. Details for the
selected port include colored Unicode illustrations for supported Odyssey
products, bootloaders, and Nordic DKs/J-Link probes. Inventory refreshes every
two seconds. USB descriptors that only say `J-Link` cannot identify the attached
board; those stay generic rather than guessing a DK model. Enumeration does
not attach a debugger. Reading Yepkit YKUSH3 power status briefly claims its
dedicated HID controller interface.

After a product enumerates once, its label and USB location are remembered in
`$XDG_STATE_HOME/odyssey-cli/device-positions.json`, defaulting to
`~/.local/state/odyssey-cli/device-positions.json`. No state is saved in the repo.
Missing devices are labeled “Last seen” on their corresponding controllable
ports: off and unplugged are indistinguishable.
A different enumerated device at that location replaces the old label; moving a
device with a reported serial moves its remembered position. Recheck physical
connections after moving hubs or rebooting; remembered positions are not proof
that the same device is still attached. Removing the file clears remembered labels.

YKUSH3 labels use its physical socket numbers. Its USB hub numbers those
sockets in reverse order: physical sockets 1, 2 and 3 enumerate as hub ports
3, 2 and 1. The console translates device locations before labeling or
powering off a socket.

Use Up/Down to select a physical port. Use `[` or Left for the previous hub,
and `]`, Right, or Tab for the next hub. Hub selection wraps between individual
hubs; there is no aggregate view or shared port numbering. Press `r` to refresh
or `q` to quit. If the selected hub disconnects, selection does not silently
move to another hub. Choose another hub explicitly before controlling it.

The right pane shows every connected YKUSH3, labeled with its serial and USB
location. The selected board's label is bold and underlined. The diagrams
follow the [vendor's top view](https://www.yepkit.com/uploads/images/cce26_YKUSH3_top.png):
the host connector is at the lower left, and the sockets on the right are numbered
3, 2 and 1 from top to bottom. The selected socket has a `>` marker and reversed
styling. Socket labels show `ON`, `OFF`, or `?` for an unknown state. Stale
inventories are marked and show unknown states. Compact diagrams accommodate
short terminals; a resize notice appears if all boards cannot fit.

Linux power controls use the
[Yepkit YKUSH3 HID protocol](https://github.com/Yepkit/ykush/tree/b402f5a8a54ecc7c1dc44b8970610d4b3c03b36d/src/ykush3)
directly through the existing USB library, or `uhubctl` on PATH for other hubs.
Each YKUSH3 is identified by its USB serial, including when several are attached.
Only its three downstream ports are exposed; internal controller ports are not
power targets. Missing or duplicate serials and unreadable power states do not
grant control.

Both backends require USB permissions for their controllers. Configure these
through the host's declarative configuration; the console never invokes sudo or
changes permissions. For YKUSH3, grant the existing `usbpower` group access to USB
devices with VID `04d8` and PID `f11b`, not to every HID or USB device.
For `uhubctl`, grant access to the selected hub's USB node and its sysfs
`disable` files. USB2 and USB3 companions may have different product IDs and
both need rules. Scope those rules to the intended hubs rather than every
USB device. The [upstream permission guide](https://github.com/mvp/uhubctl#linux-usb-permissions)
describes both interfaces.

After applying rules, reapply them to already-connected hardware:

```sh
sudo udevadm trigger --action=change --subsystem-match=usb
sudo udevadm settle
```

A session refresh is needed only when group membership changes. Check `id`;
if it does not include `usbpower`, start a fresh login or a `newgrp usbpower`
shell. Installing a rule does not update an existing device node by itself.

Only independently switchable ports reported by the hub are offered, including
empty and powered-off ports. Select a port and press `o` for on or `f` for off,
then confirm its controller identity and physical port
with `y`. YKUSH3 commands target that exact serial and physical port. Press `q`
to quit; other keys cancel. Controls require the physical port to be currently
discovered as independently switchable; cached positions alone never grant
control. Historical labels receive an extra confirmation warning.

Before an Off action cuts USB power, the console asks each connected ATS Lite
below the selected port to reset into its charging-only state. It waits for
the USB device to disappear before switching the port off, so removing VBUS
lets the tracker enter ship mode instead of running on its battery.
All Off applies the same sequence to each board. If a tracker rejects the
request or does not reset, that board keeps USB power connected. Trackers
need firmware with the `PowerOff` request; older firmware reports an error
instead of having its power cut. Other USB devices do not receive this request.
ATS VM has no ship-mode implementation, so its presence blocks the Off action.
An ATS USB interface claimed by another process also blocks the action.
This request uses the ATS USB protocol, not an SWD probe. Firmware that the
host cannot communicate with must be updated over USB before TUI Off can work.

Press `O` for All On or `F` for All Off on the selected YKUSH3 board. It receives
one native all-port command, followed by status readback for all three physical
ports. These controls do not offer software bulk switching on other hub types.
Empty lists and stale or unknown target states block the request. The
confirmation lists every targeted controller identity and its physical ports.
Use Up/Down to review the targets, `y` to confirm, `q` to quit, or another key
to cancel. The complete target set is revalidated before the change. A failure
may already have changed all three ports; changes are not automatically rolled
back. The result reports verified switch states. This controls downstream
ports, not power to the hub controller itself.

Press `A` to turn all connected YKUSH3 hubs on, or `X` to turn them all off.
These global actions ignore the selected hub but use the same confirmation
and preflight checks. Each board receives one native command. Changes across
boards are sequential, not atomic. A failure stops the remaining boards and
does not roll back earlier changes. An unknown state on any targeted board
blocks the entire request.

A script can switch one YKUSH3 port without the console:

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices power --ykush <serial> --port <1-3> on|off
```

The command scans the USB devices, finds the board by serial, and uses the same
topology recheck and state readback as the console. It does not ask for
confirmation, and it exits with an error if the board or port is not found or
the state read back differs from the request. It switches the YKUSH3 directly
and works without `uhubctl` installed.
Unlike the TUI Off action, this raw power command does not request ATS ship mode.

`uhubctl` also switches the matching USB2/USB3 companion for that physical port;
switching only one logical hub can leave USB power on
([upstream explanation](https://github.com/mvp/uhubctl#usb-30-duality-note)).
Topology is rechecked before changing power. Never cut power during writes or
flashing: downstream hubs can disconnect several devices, and externally
powered or battery-powered devices may remain on. Reported USB power state is
not a voltage measurement. The `devices` console runs on Linux only; on other
platforms it exits with an error.
