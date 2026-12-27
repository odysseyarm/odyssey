//! Changes to the hub's accessory list.
//!
//! Only one whole-map replacement may be in flight at a time, so rapid edits
//! cannot overwrite each other's snapshots. Changes are shown only once the
//! hub accepts them.

use std::num::NonZeroU64;

use gpui::Context;
use odyssey_hub_common::accessory::{
    AccessoryInfo, AccessoryInfoMap, AccessoryRadio, AccessoryType,
};

use super::{AccessoriesView, PairingWindow, pairing_expiry, pairing_window, unix_time_ms};
use crate::runtime;

impl AccessoriesView {
    pub(super) fn add(
        &mut self,
        id: [u8; 6],
        name: String,
        ty: AccessoryType,
        radio: AccessoryRadio,
        cx: &mut Context<'_, Self>,
    ) {
        let mut info = AccessoryInfo::with_defaults(name, ty);
        info.radio = radio;
        self.enroll(id, info, cx);
    }

    pub(super) fn enroll(&mut self, id: [u8; 6], info: AccessoryInfo, cx: &mut Context<'_, Self>) {
        if self.edit_pending {
            return;
        }
        if info.ty == AccessoryType::MarkerControlBoard
            && pairing_window(
                pairing_expiry(&self.hub.read(cx).accessory_radios, &info.radio, id),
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
        self.edit_pending = true;
        self.enrolling = Some(id);
        self.edit_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = info.clone();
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
                        this.infos.entry(id).or_insert(info);
                        this.radio_drafts.remove(&id);
                    }
                    Err(error) => {
                        let hint = if info.ty == AccessoryType::MarkerControlBoard {
                            let radios = &this.hub.read(cx).accessory_radios;
                            let expiry = pairing_expiry(radios, &info.radio, id);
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
                this.edit_pending = false;
                this.enrolling = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reset_marker_mode(&mut self, id: [u8; 6], cx: &mut Context<'_, Self>) {
        if self.edit_pending {
            return;
        }
        let Some(client) = self.hub.read(cx).client() else {
            self.edit_error = Some("Couldn't reset automatic mode. Odyssey isn't ready yet. Wait a moment and try again.".into());
            cx.notify();
            return;
        };
        self.edit_pending = true;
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
                this.edit_pending = false;
                this.resetting = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn update_marker_ota(&mut self, id: [u8; 6], cx: &mut Context<'_, Self>) {
        if self.marker_ota_busy.is_some() {
            return;
        }
        let Some(client) = self.hub.read(cx).client() else {
            self.marker_ota_result = Some((
                id,
                Err("Odyssey isn't ready yet. Wait a moment and try again.".into()),
            ));
            cx.notify();
            return;
        };
        self.marker_ota_busy = Some(id);
        self.marker_ota_result = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = runtime::spawn(async move {
                client
                    .update_marker_ota(id, env!("ODYSSEY_BUILD_VERSION"))
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(std::convert::identity);
            let _ = this.update(cx, |this, cx| {
                this.marker_ota_result = Some((id, outcome));
                this.marker_ota_busy = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove(&mut self, id: [u8; 6], cx: &mut Context<'_, Self>) {
        self.commit("remove", cx, |infos| {
            infos.remove(&id);
        });
    }

    /// Hands the accessory to the device with this uuid, or to none.
    pub(super) fn assign(
        &mut self,
        id: [u8; 6],
        device_uuid: Option<NonZeroU64>,
        cx: &mut Context<'_, Self>,
    ) {
        self.commit("assign", cx, |infos| {
            if let Some(info) = infos.get_mut(&id) {
                info.assignment = device_uuid;
            }
        });
    }

    pub(super) fn assign_screen(
        &mut self,
        id: [u8; 6],
        screen_id: Option<u8>,
        cx: &mut Context<'_, Self>,
    ) {
        self.commit("assign screen", cx, |infos| {
            if let Some(info) = infos.get_mut(&id) {
                info.screen_id = screen_id;
            }
        });
    }

    fn commit(
        &mut self,
        action: &'static str,
        cx: &mut Context<'_, Self>,
        edit: impl FnOnce(&mut AccessoryInfoMap),
    ) {
        if self.edit_pending {
            return;
        }
        self.edit_pending = true;
        self.edit_error = None;
        let mut next = self.infos.clone();
        edit(&mut next);

        let Some(client) = self.hub.read(cx).client() else {
            tracing::warn!("Failed to {action} accessory: not connected to the hub");
            self.edit_pending = false;
            self.edit_error = Some("Couldn't save the accessory change. Odyssey isn't ready yet. Wait a moment and try again.".into());
            self.forget_shown_assignments();
            cx.notify();
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = next.clone();
            let outcome = runtime::spawn(async move {
                client
                    .update_accessory_info_map(sent)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(std::convert::identity);
            // The hub publishes the canonical map for an accepted write, so applying
            // `next` here would drop accessories it added while the call was in flight.
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = outcome {
                    tracing::error!("Failed to {action} accessory: {error}");
                    this.edit_error = Some(format!(
                        "Couldn't save the accessory change. Try again. ({error})"
                    ));
                    this.forget_shown_assignments();
                }
                this.edit_pending = false;
                cx.notify();
            });
        })
        .detach();
    }
}
