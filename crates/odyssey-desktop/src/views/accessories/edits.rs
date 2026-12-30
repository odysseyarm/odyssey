//! Changes to the hub's accessory list. The list shows them only once the hub accepts them.

use gpui::Context;
use odyssey_hub_client::client::{Client, ClientError};
use odyssey_hub_common::accessory::{AccessoryAssignment, AccessoryType, NewAccessory};

use super::{AccessoriesView, PairingWindow, pairing_expiry, pairing_window, unix_time_ms};
use crate::runtime;

impl AccessoriesView {
    pub(super) fn enroll(
        &mut self,
        id: [u8; 6],
        accessory: NewAccessory,
        cx: &mut Context<'_, Self>,
    ) {
        if self.is_radio_busy() || self.is_changing(id) {
            return;
        }
        if accessory.ty == AccessoryType::MarkerControlBoard
            && pairing_window(
                pairing_expiry(&self.hub.read(cx).accessory_radios, &accessory.radio, id),
                unix_time_ms(),
            ) != PairingWindow::Open
        {
            self.edit_error = Some(
                "The marker board isn't ready to pair. Press and hold its power button for 3 seconds, until its light turns blue, then try again.".into(),
            );
            cx.notify();
            return;
        }
        let Some(client) = self.hub.read(cx).client() else {
            self.edit_error = Some("Couldn't pair the accessory. Odyssey isn't ready yet. Wait a moment and try again.".into());
            cx.notify();
            return;
        };
        self.enrolling = Some(id);
        self.edit_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = accessory.clone();
            let outcome = runtime::spawn(async move {
                client.enroll_accessory(id, sent).await.map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(std::convert::identity);
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(()) => {
                        // The hub's own copy names the radio it paired on, and can be here first.
                        this.infos.entry(id).or_insert_with(|| accessory.into());
                        this.radio_drafts.remove(&id);
                    }
                    Err(error) => {
                        let hint = if accessory.ty == AccessoryType::MarkerControlBoard {
                            let radios = &this.hub.read(cx).accessory_radios;
                            let expiry = pairing_expiry(radios, &accessory.radio, id);
                            // A board that is still ready to pair failed for another reason,
                            // which follows in the message.
                            match pairing_window(expiry, unix_time_ms()) {
                                PairingWindow::Open => "",
                                _ => " Press and hold the marker board's power button for 3 seconds, until its light turns blue, then try again.",
                            }
                        } else {
                            " Make sure the accessory is turned on and within range, then try again."
                        };
                        this.edit_error = Some(format!(
                            "Couldn't pair the accessory. Its saved Bluetooth connection hasn't changed.{hint} ({error})"
                        ));
                        this.radio_drafts.remove(&id);
                        this.forget_shown_assignments();
                    }
                }
                this.enrolling = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reset_marker_mode(&mut self, id: [u8; 6], cx: &mut Context<'_, Self>) {
        if self.is_radio_busy() || self.is_changing(id) {
            return;
        }
        let Some(client) = self.hub.read(cx).client() else {
            self.edit_error = Some("Couldn't reset automatic mode. Odyssey isn't ready yet. Wait a moment and try again.".into());
            cx.notify();
            return;
        };
        self.resetting = Some(id);
        self.edit_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = runtime::spawn(async move {
                client
                    .reset_marker_mode(id)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(std::convert::identity);
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = outcome {
                    this.edit_error = Some(format!(
                        "Couldn't reset automatic mode. Make sure the marker board is turned on and within range, then select Reset automatic mode again. ({error})"
                    ));
                }
                this.resetting = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn forget(&mut self, id: [u8; 6], cx: &mut Context<'_, Self>) {
        self.commit(id, cx, async move |client| {
            client.forget_accessory(id).await
        });
    }

    /// Has the accessory belong to a device, a screen or nothing.
    pub(super) fn assign(
        &mut self,
        id: [u8; 6],
        assignment: Option<AccessoryAssignment>,
        cx: &mut Context<'_, Self>,
    ) {
        self.commit(id, cx, async move |client| {
            client.assign_accessory(id, assignment).await
        });
    }

    /// Whether a change to this accessory is on its way, so that another one has to wait.
    pub(super) fn is_changing(&self, id: [u8; 6]) -> bool {
        self.saving.contains(&id) || self.enrolling == Some(id) || self.resetting == Some(id)
    }

    /// Whether an accessory is being paired or reset. Both use the radio, one at a time.
    pub(super) fn is_radio_busy(&self) -> bool {
        self.enrolling.is_some() || self.resetting.is_some()
    }

    /// Sends a change of one accessory. The list shows it when the hub has accepted it.
    fn commit<F>(
        &mut self,
        id: [u8; 6],
        cx: &mut Context<'_, Self>,
        change: impl FnOnce(Client) -> F,
    ) where
        F: Future<Output = Result<(), ClientError>> + Send + 'static,
    {
        if self.is_changing(id) {
            return;
        }
        self.edit_error = None;
        cx.notify();
        let Some(client) = self.hub.read(cx).client() else {
            self.edit_error = Some("Couldn't save the accessory change. Odyssey isn't ready yet. Wait a moment and try again.".into());
            self.forget_shown_assignments();
            return;
        };
        self.saving.insert(id);
        let change = runtime::spawn(change(client));
        cx.spawn(async move |this, cx| {
            let outcome = change
                .await
                .map_err(|error| error.to_string())
                .and_then(|outcome| outcome.map_err(|error| error.to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = outcome {
                    tracing::error!("Failed to change an accessory: {error}");
                    this.edit_error = Some(format!(
                        "Couldn't save the accessory change. Try again. ({error})"
                    ));
                    this.forget_shown_assignments();
                }
                this.saving.remove(&id);
                cx.notify();
            });
        })
        .detach();
    }
}
