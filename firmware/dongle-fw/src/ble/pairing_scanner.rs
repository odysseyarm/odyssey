//! The always-on background scan, which finds trackers to pair, accessories and names.

use defmt::{error, info};
use trouble_host::Stack;
use trouble_host::scan::Scanner;

use super::central::RADIO;

/// Runs an active scan whenever no task is connecting.
///
/// The `HostEventHandler` gets the reports. This task only keeps the scan running and lends the
/// radio to connects.
#[embassy_executor::task]
pub async fn background_scanner_task(
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
) -> ! {
    info!("Background scanner task started");

    let mut central = stack.central();
    let mut scanner = Scanner::new(&mut central);
    loop {
        if let Err(e) = marker_link::scan_between_connects(&mut scanner, &RADIO).await {
            error!("Background scan error: {:?}", defmt::Debug2Format(&e));
        }
    }
}
