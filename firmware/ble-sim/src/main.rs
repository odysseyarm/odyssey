//! The Bluetooth code of the marker board, the tracker and the dongle as native Linux hosts on
//! BSWorld's simulated radio. One process runs one role:
//!
//! ```text
//! ble-sim ROLE SIM_DIR PHY_ID DEV_ID HCI_SOCKET
//! ```
//!
//! [`marker`] runs `marker_control_board::link` on RAM flash and [`dongle`] runs `marker_link`,
//! the code the two firmwares use. The processes share only the radio and the simulated clock, so
//! the board's power cut and bond clear happen at the fixed times below, and the dongle waits
//! for them. `test_marker_pairing.py` asserts the logs.
//!
//! [`tracker`] runs `tracker_link` and [`relay`] the dongle's side of it. Both follow the times in
//! [`steps`], and `test_tracker_pairing.py` asserts the logs.
#![expect(unsafe_code, reason = "the copied bsim adapter calls libc")]

mod bsim;
mod dongle;
mod flash;
mod marker;
mod netcore;
mod relay;
mod steps;
mod tracker;

use std::io;
use std::path::Path;

use bsim::Executor;
use bsim::babblesim::BabbleSim;
use bsim::unix::UnixTransport;
use bt_hci::controller::ExternalController;
use bt_hci::transport::{PacketToController, PacketToHost, Transport};

const ROLES: [&str; 8] = [
    "marker",
    "second-marker",
    "dongle",
    "dongle-rpa",
    "dongle-two",
    "dongle-busy",
    "tracker",
    "dongle-tracker",
];

/// HCI command and event queue depth for the external controller.
const HCI_SLOTS: usize = 8;
/// The board advertises the random static address that `ble_address` derives from its serial.
const MARKER_SERIAL: [u8; 6] = [0x01, 0x00, 0x00, 0x4d, 0x48, 0xc0];
/// The board that `dongle-two` uses next to the first.
const SECOND_MARKER_SERIAL: [u8; 6] = [0x02, 0x00, 0x00, 0x4d, 0x48, 0xc0];
/// The tracker advertises an address that comes from its serial in the same way.
const TRACKER_SERIAL: [u8; 6] = [0x03, 0x00, 0x00, 0x4d, 0x48, 0xc0];
/// A random static address: top two bits set (Core v5.4 Vol 6 Part B 1.3.2.1).
const DONGLE_ADDRESS: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0xc0];
/// The board loses power, with no link up.
const POWER_OFF_SECS: u64 = 40;
/// Power returns. The gap holds one whole connect attempt.
const POWER_ON_SECS: u64 = 60;
/// The owner bond is cleared, as a 10 s hold of the board's button does.
const BOND_CLEAR_SECS: u64 = 150;
/// Enrollment opens for a board that has a bond, as a 3 s hold of the button does.
const REENROLL_SECS: u64 = 180;

fn main() -> io::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        // Simulation time is in the PHY trace; wall-clock stamps only add noise.
        .format_timestamp(None)
        .init();
    let args: Vec<String> = std::env::args().collect();
    let [_, role, sim_dir, phy_id, dev_id, hci_socket] = args.as_slice() else {
        return Err(usage());
    };
    let dev_id = dev_id.parse().map_err(|_| usage())?;
    if !ROLES.contains(&role.as_str()) {
        return Err(usage());
    }
    let clock = BabbleSim::connect(Path::new(sim_dir), phy_id, dev_id)?;
    let mut executor = Executor::new(clock)?;
    let transport = executor.connect_hci(hci_socket)?;
    executor.block_on(async {
        match role.as_str() {
            "marker" => marker::run(&transport, MARKER_SERIAL).await,
            "second-marker" => marker::run(&transport, SECOND_MARKER_SERIAL).await,
            "dongle-two" => dongle::run_two(&transport).await,
            "dongle-busy" => dongle::run_busy(&transport).await,
            "tracker" => tracker::run(&transport).await,
            "dongle-tracker" => relay::run(&transport).await,
            role => dongle::run(&transport, role == "dongle-rpa").await,
        }
    })
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "usage: ble-sim {} SIM_DIR PHY_ID DEV_ID HCI_SOCKET",
            ROLES.join("|")
        ),
    )
}

/// Lets each boot build its own host stack on the one HCI socket.
struct Shared<'t, T>(&'t T);

impl<T: Transport> embedded_io::ErrorType for Shared<'_, T> {
    type Error = T::Error;
}

impl<T: Transport> Transport for Shared<'_, T> {
    async fn read<'a, P: PacketToHost<'a>>(&self, rx: &'a mut [u8]) -> Result<P, Self::Error> {
        // The SoftDevice Controller returns a command's result to its caller before the host can
        // read the next event. Over a socket both can arrive at once, and trouble-host then
        // overwrites a cancelled connect's completion and never connects again.
        embassy_futures::yield_now().await;
        self.0.read(rx).await
    }

    async fn write<P: PacketToController>(&self, tx: &P) -> Result<(), Self::Error> {
        self.0.write(tx).await
    }
}

type HostController<'t> = ExternalController<Shared<'t, UnixTransport>, HCI_SLOTS>;

fn controller(transport: &UnixTransport) -> HostController<'_> {
    ExternalController::new(Shared(transport))
}
