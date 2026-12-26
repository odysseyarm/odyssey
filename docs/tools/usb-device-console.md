# USB device console

The USB device console is a terminal tool that shows the USB devices on a
hardware bench and turns their ports' power on and off. It is built for one
specific Odyssey bench, and it runs on Linux only. On other platforms it exits
with an error. Contributions that add support for other setups are welcome.

To start the console, run:

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices
```

The Linux tools ZIP of every [release](https://github.com/odysseyarm/odyssey/releases)
has `odyssey-cli` ready to run.

## What the console shows

The console shows the physical ports of one selected hub. The details for the
selected port include colored Unicode illustrations of supported Odyssey
products, bootloaders, and Nordic DKs and J-Link probes. The inventory refreshes
every two seconds. A USB descriptor that only says `J-Link` cannot identify the
attached board, so the console keeps it generic instead of guessing a DK model.
Enumeration does not attach a debugger. Reading the power status of a Yepkit
YKUSH3 briefly claims its dedicated HID controller interface.

The right pane shows every connected YKUSH3, labeled with its serial and USB
location. The selected board's label is bold and underlined. The diagrams
follow the [vendor's top view](https://www.yepkit.com/uploads/images/cce26_YKUSH3_top.png):
the host connector is at the lower left, and the sockets on the right are numbered
3, 2 and 1 from top to bottom. The selected socket has a `>` marker and reversed
styling. Socket labels show `ON`, `OFF`, or `?` for an unknown state. A stale
inventory is marked as stale and shows unknown states. On short terminals the
console uses compact diagrams, and a resize notice appears if all boards cannot
fit.

YKUSH3 labels use the board's physical socket numbers. Its USB hub numbers those
sockets in reverse order: physical sockets 1, 2 and 3 enumerate as hub ports
3, 2 and 1. The console translates device locations before it labels or powers
off a socket.

## Remembered positions

After a product enumerates once, the console remembers its label and USB
location in `$XDG_STATE_HOME/odyssey-cli/device-positions.json`. The default
path is `~/.local/state/odyssey-cli/device-positions.json`. Nothing is saved in
the repository.

A missing device is labeled “Last seen” on its controllable port. The console
cannot tell whether that device is off or unplugged. If a different device
enumerates at that location, it replaces the old label. If a device reports a
serial, moving it moves its remembered position.

Remembered positions do not prove that the same device is still attached.
Recheck the physical connections after you move hubs or reboot. To clear the
remembered labels, delete the file.

## Navigation

| Key | Action |
|---|---|
| Up, Down | Select a physical port |
| `[`, Left | Select the previous hub |
| `]`, Right, Tab | Select the next hub |
| `r` | Refresh |
| `q` | Quit |

Hub selection wraps from one individual hub to the next. There is no combined
view and no port numbering shared across hubs. If the selected hub disconnects,
the selection does not move to another hub on its own. Select another hub
yourself before you control it.

## Set up power control

On Linux, the console switches power in one of two ways:

- For YKUSH3 boards, it uses the
  [Yepkit YKUSH3 HID protocol](https://github.com/Yepkit/ykush/tree/b402f5a8a54ecc7c1dc44b8970610d4b3c03b36d/src/ykush3)
  directly through the existing USB library.
- For other hubs, it uses `uhubctl` on PATH.

Each YKUSH3 is identified by its USB serial, including when several are
attached. Only its three downstream ports are offered. Its internal controller
ports are not power targets. A missing or duplicate serial, or a power state
that cannot be read, does not grant control.

Both backends need USB permissions for their controllers. Set these in the
host's declarative configuration. The console never runs sudo or changes
permissions.

- For YKUSH3, give the existing `usbpower` group access to USB devices with VID
  `04d8` and PID `f11b`, not to every HID or USB device.
- For `uhubctl`, give access to the selected hub's USB node and its sysfs
  `disable` files. The USB2 and USB3 companions of a hub may have different
  product IDs, and both need rules. Limit those rules to the intended hubs
  rather than every USB device.

The [upstream permission guide](https://github.com/mvp/uhubctl#linux-usb-permissions)
describes both interfaces.

Installing a rule does not update an existing device node by itself. After you
apply the rules, reapply them to hardware that is already connected:

```sh
sudo udevadm trigger --action=change --subsystem-match=usb
sudo udevadm settle
```

If you were just added to the `usbpower` group, run `id` to check. If the
output does not include `usbpower`, log out and log back in, or start a shell
with `newgrp usbpower`.

## Switch power

### One port

The console offers only the ports that the hub reports as independently
switchable, including empty and powered-off ports.

1. Select a port.
2. Press `o` to turn it on, or `f` to turn it off.
3. Check the controller identity and physical port in the confirmation, then
   press `y` to confirm. Press `q` to quit, or any other key to cancel.

YKUSH3 commands target that exact serial and physical port. You can control a
port only while it is currently discovered as independently switchable. A
cached position alone never grants control. Historical labels get an extra
warning in the confirmation.

### Off with an ATS Lite attached

Before an Off action cuts USB power, the console asks each connected ATS Lite
below the selected port to reset into its charging-only state. It waits for
the USB device to disappear before it switches the port off, so removing VBUS
lets the tracker enter ship mode instead of running on its battery. All Off
applies the same sequence to each board.

If a tracker rejects the request or does not reset, that board keeps USB power.
Trackers need firmware with the `PowerOff` request. Older firmware reports an
error, and its power is not cut. Other USB devices do not receive this request.

ATS VM has no ship-mode implementation, so its presence blocks the Off action.
An ATS USB interface claimed by another process also blocks the action.

This request uses the ATS USB protocol, not an SWD probe. If the host cannot
communicate with a tracker's firmware, update that firmware over USB before you
use Off in the TUI.

### All ports on one YKUSH3

Press `O` for All On or `F` for All Off on the selected YKUSH3 board. The board
receives one native all-port command, and the console then reads back the
status of all three physical ports. Other hub types have no all-port control.

An empty target list, or a stale or unknown target state, blocks the request.
The confirmation lists every targeted controller identity and its physical
ports. Use Up and Down to review the targets, then press `y` to confirm, `q` to
quit, or any other key to cancel. The console revalidates the complete target
set before the change.

A failure may already have changed all three ports, and changes are not rolled
back automatically. The result reports the verified switch states. These
controls switch downstream ports, not power to the hub controller itself.

### All connected YKUSH3 boards

Press `A` to turn on all connected YKUSH3 hubs, or `X` to turn them all off.
These global actions ignore the selected hub but use the same confirmation and
preflight checks. Each board receives one native command. Boards change one
after another, not atomically. A failure stops the remaining boards and does
not roll back earlier changes. An unknown state on any targeted board blocks
the whole request.

## Switch a port from a script

To switch one YKUSH3 port without the console, run:

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices power --ykush <serial> --port <1-3> on|off
```

The command scans the USB devices, finds the board by serial, and uses the same
topology recheck and state readback as the console. It does not ask for
confirmation. It exits with an error if the board or port is not found, or if
the state read back differs from the request. It switches the YKUSH3 directly,
so `uhubctl` does not need to be installed. Unlike the TUI Off action, this
command does not request ATS ship mode.

## Power safety

`uhubctl` also switches the matching USB2 or USB3 companion of that physical
port, because switching only one logical hub can leave USB power on
([upstream explanation](https://github.com/mvp/uhubctl#usb-30-duality-note)).
Topology is rechecked before power changes.

Do not cut power to a device while it writes to flash or is being flashed.
A downstream hub can disconnect
several devices, and devices with external power or a battery may stay on. The
reported USB power state is not a voltage measurement.
