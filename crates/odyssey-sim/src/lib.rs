//! Opt-in host model of the Odyssey device protocols. It does not run firmware.
//!
//! Simulated units and dongles speak wire protocol 0.10.0 as firmware does: every `Vec<u8>` on
//! an endpoint is one transfer of length-prefixed postcard messages, `Hello` is the first
//! message on every link, and a unit reached through a dongle is addressed with `Relay`
//! messages the dongle never decodes. Each simulated USB device carries the
//! `bInterfaceProtocol` its descriptor reports, which [`Command::UnitInterfaceProtocol`] and
//! [`Command::DongleInterfaceProtocol`] set. At 0 the device models fielded firmware: it reads
//! and sends nothing, and the host sees `Session::UpdateRequired` without a byte exchanged.
//!
//! Build the hub and desktop with `--features sim`, then launch with `--sim`
//! or `ODYSSEY_SIM=1`. Simulated units and dongles appear next to physical ones
//! and use the hub's own screen calibrations as their world. `--no-discovery`
//! leaves physical devices out, and `--temp-config` runs on a process-isolated
//! configuration seeded with synthetic screen 0. Together they make a run that
//! depends on nothing outside the process.
//! `--sim-legacy` selects the PAJ7025 image/reboot lifecycle in either application.
//! Library consumers select it with [`Simulator::with_sensor_model`].
//!
//! A simulator starts with one unit, one dongle, and a marker board, a `DryFireMag` and a
//! `MantisX` in range of it. [`Command::AddUnit`], [`Command::AddDongle`] and
//! [`Command::AddAccessory`] add more. A [`Target`] says which a command is for.
//! Units report the markers of the [`Command::Screens`] they are given, seen
//! from their [`Command::Pose`], with motion readings that follow the poses.
//!
//! `odyssey-sim-control --sim` opens manual controls. `--snapshot` prints live
//! state and `--scenario FILE` executes a JSON array of [`ScenarioStep`] values.
//! Delays advance virtual time, not wall time. Separate IPC calls when a scenario
//! needs to wait for an asynchronous hub consumer to observe a connection change.
//! The control endpoint is a user-private local socket, never a network listener.
//!
//! `cargo run -p odyssey-sim --example smoke` exercises real USB/mux clients.
//! Image capture renders a synthetic 8×6-inner-corner checkerboard through the
//! real bounded transfer client, honoring 1 to 15 requested FPS subject to backpressure.
//! Both profiles produce pixels without object samples. Modern capture is 320×240
//! NF: tracking pauses during capture and resumes on Stop without reboot. Legacy
//! capture is 98×98 NF/WF. Stop leaves tracking blocked until reboot creates a new
//! USB endpoint. Board pose changes across frames for calibration.
//! This covers host capture and recovery only, with no physical sensor behavior.
//! Firmware flashing and OTA stay unsupported: the unit claims no OTA capability and answers
//! `Error::Unsupported` instead of a fabricated acknowledgement. The marker board reports that
//! it takes no image. Every device reports a fixed Stable version.

pub mod dataset;
pub mod scene_asset;
pub mod surface;

mod simulator;

/// Simulator commands, handles and state snapshots.
pub use simulator::{
    AccessoryKind, AccessoryState, ClockMode, Command, DONGLE_UUID, DongleState, MAX_DONGLES,
    ScenarioStep, SensorModel, SimError, Simulator, SimulatorHandle, Snapshot, Target, Transport,
    UNIT_UUID, UnitState, Uuid, accessory_uuid, dongle_uuid, is_simulated,
    synthetic_screen_calibration, unit_uuid, uuid_text,
};
