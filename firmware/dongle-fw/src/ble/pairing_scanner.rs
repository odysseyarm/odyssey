//! The always-on background scan, which finds trackers to pair, accessories and names.

use defmt::{error, info};
use dongle_link::airtime::TURN;
use nrf_sdc::vendor::{
    NordicCentralAclEventSpacingSet, NordicConnEventExtend, NordicEventLengthSet,
};
use trouble_host::scan::Scanner;
use trouble_host::{BleHostError, Stack};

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

    // Every connect waits for this task to lend the radio, so the turns are set before the first.
    if let Err(e) = set_turns(stack).await {
        error!(
            "Setting the radio turns failed: {:?}",
            defmt::Debug2Format(&e)
        );
    }

    let mut central = stack.central();
    let mut scanner = Scanner::new(&mut central);
    loop {
        if let Err(e) = marker_link::scan_between_connects(&mut scanner, &RADIO).await {
            error!("Background scan error: {:?}", defmt::Debug2Format(&e));
        }
    }
}

/// Keeps [`TURN`] free for each connection, one after the other. A turn runs on while a side has
/// more to send and no other connection is due.
async fn set_turns(
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
) -> Result<(), BleHostError<nrf_sdc::Error>> {
    stack.command(NordicEventLengthSet::new(TURN)).await?;
    stack
        .command(NordicCentralAclEventSpacingSet::new(TURN))
        .await?;
    stack.command(NordicConnEventExtend::new(true)).await
}
