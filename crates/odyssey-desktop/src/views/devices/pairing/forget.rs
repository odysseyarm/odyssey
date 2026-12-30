//! Forgetting every pairing of a dongle or a tracker, from the settings of what forgets.

use gpui::{Context, Div, Entity, EventEmitter, ParentElement as _, Styled as _, div};
use odyssey_hub_common::device::Device;
use odyssey_hub_server::{HubError, HubService};

use super::{NOT_CONNECTED, on_runtime};
use crate::components::ui::{ButtonKind, button};
use crate::hub::Hub;
use crate::theme::Palette;

/// What forgets its pairings.
#[derive(Clone)]
pub(in crate::views::devices) enum Paired {
    /// A dongle, by its id. It is paired with one tracker.
    Dongle(String),
    Tracker(Device),
}

impl Paired {
    fn label(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "Forget tracker",
            Self::Tracker(_) => "Forget all pairings",
        }
    }

    /// The question the button asks before it acts.
    fn prompt(&self) -> &'static str {
        match self {
            Self::Dongle(_) => {
                "Forget the tracker paired with this dongle? After this, you'll need to pair it again to use it with this dongle."
            }
            Self::Tracker(_) => {
                "Forget all computers and dongles paired with this tracker? After this, you'll need to pair the tracker again to use it with any of them."
            }
        }
    }

    fn done(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "Tracker forgotten",
            Self::Tracker(_) => "All pairings forgotten",
        }
    }

    async fn forget(self, service: HubService) -> Result<(), HubError> {
        match self {
            Self::Dongle(id) => service.clear_dongle_bonds(&id).await,
            Self::Tracker(device) => service.device(device.uuid).clear_bonds().await,
        }
    }
}

pub(in crate::views::devices) struct PairingsForgotten;

impl EventEmitter<PairingsForgotten> for Forget {}

pub(in crate::views::devices) struct Forget {
    hub: Entity<Hub>,
    paired: Paired,
    /// Pairing again takes a trip to each device, so the first click only asks.
    confirming: bool,
    running: bool,
    /// The last thing that happened, empty before the first.
    status: String,
}

impl Forget {
    pub(in crate::views::devices) const fn new(hub: Entity<Hub>, paired: Paired) -> Self {
        Self {
            hub,
            paired,
            confirming: false,
            running: false,
            status: String::new(),
        }
    }

    /// Points the button at the latest view of the same tracker.
    pub(in crate::views::devices) fn set_device(&mut self, device: Device) {
        self.paired = Paired::Tracker(device);
    }

    pub(in crate::views::devices) fn status(&self) -> &str {
        &self.status
    }

    fn forget(&mut self, cx: &mut Context<'_, Self>) {
        cx.notify();
        let Some(service) = self.hub.read(cx).service() else {
            self.status = NOT_CONNECTED.into();
            return;
        };
        self.running = true;
        self.status = "Forgetting pairings…".into();
        let paired = self.paired.clone();
        cx.spawn(async move |this, cx| {
            let done = paired.done();
            let outcome = on_runtime(paired.forget(service)).await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                this.status = match outcome {
                    Ok(()) => {
                        cx.emit(PairingsForgotten);
                        done.into()
                    }
                    Err(error) => {
                        tracing::error!("Failed to forget pairings: {error}");
                        format!("Couldn't forget the pairings. Try again. ({error})")
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::views::devices) fn button(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Div {
        let id = cx.entity_id();
        let label = self.paired.label();
        let row = div().flex().flex_wrap().items_center().gap_2();
        if !self.confirming {
            return row.child(
                button(("clear-bonds", id), label, ButtonKind::Secondary, p)
                    .small()
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirming = true;
                        cx.notify();
                    })),
            );
        }
        row.child(
            div()
                .w_full()
                .text_xs()
                .text_color(p.fg)
                .child(self.paired.prompt()),
        )
        .child(
            button(("confirm-clear", id), label, ButtonKind::Danger, p)
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.confirming = false;
                    this.forget(cx);
                })),
        )
        .child(
            button(("keep-bond", id), "Cancel", ButtonKind::Secondary, p)
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.confirming = false;
                    cx.notify();
                })),
        )
    }
}
