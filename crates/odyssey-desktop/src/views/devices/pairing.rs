//! Pairing trackers: with a dongle in the card on top of the page, with this computer's Bluetooth
//! in a tracker's settings, and forgetting either.

mod bonds_panel;
mod card;
mod forget;

use odyssey_hub_client::client::ClientError;

pub(super) use self::bonds_panel::BondsPanel;
pub(super) use self::card::{PairingCard, PairingEvent};
pub(super) use self::forget::{Forget, Paired, PairingsForgotten};
use crate::runtime;

/// The UI-facing reason a call could not be made without a hub connection.
const NOT_CONNECTED: &str = "Odyssey isn't ready yet. Wait a moment and try again.";

/// Runs one hub call on the tokio runtime.
async fn on_runtime<T: Send + 'static>(
    call: impl Future<Output = Result<T, ClientError>> + Send + 'static,
) -> Result<T, String> {
    runtime::spawn(async move { call.await.map_err(|error| error.to_string()) })
        .await
        .map_err(|error| error.to_string())
        .and_then(std::convert::identity)
}
