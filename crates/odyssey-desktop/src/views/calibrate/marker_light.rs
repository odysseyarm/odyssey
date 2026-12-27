//! Keeping the markers of a screen lit while it is calibrated.

use odyssey_hub_client::client::Client;
use tokio_util::task::AbortOnDropHandle;

use crate::runtime;

/// Asks the hub to light the markers of `screen` until the handle drops. The task also finishes
/// when the hub refuses or stops lighting them, and then the caller has to ask again.
pub(super) fn hold_markers_lit(client: Client, screen: u8) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(runtime::spawn(async move {
        match client.hold_markers(screen).await {
            Ok(mut hold) => {
                hold.ended().await;
                tracing::warn!(screen, "The hub stopped lighting the markers");
            }
            Err(error) => {
                tracing::warn!(screen, %error, "Could not ask the hub to light the markers");
            }
        }
    }))
}
