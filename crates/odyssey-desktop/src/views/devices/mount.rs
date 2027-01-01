//! A tracker's sight offset and shot lookback. They show with its settings, and Zero tracker
//! changes them, because a new sight offset needs a new zero.

use gpui::{AnyElement, Context, Entity, IntoElement as _, Subscription, Task};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;
use odyssey_hub_common::device::Device;
use odyssey_hub_server::HubError;

use crate::components::sight_offset::position;
use crate::components::ui::{self, Button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::Palette;
use crate::workspace::WorkspaceHandle;

/// `sight` is `None` while the hub assumes a mount.
#[derive(Clone, Copy)]
struct Values {
    sight: Option<[f32; 2]>,
    lookback_ms: u16,
}

pub(super) struct Mount {
    hub: Entity<Hub>,
    device: Device,
    /// `None` until the first answer.
    values: Option<Result<Values, ()>>,
    /// Dropped by the next read, so an old answer can't replace a newer one.
    reading: Option<Task<()>>,
    _zero_closed: Subscription,
}

impl Mount {
    pub(super) fn new(hub: Entity<Hub>, device: Device, cx: &mut Context<'_, Self>) -> Self {
        // The workspace also speaks up when Zero tracker closes.
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let mut this = Self {
            hub,
            device,
            values: None,
            reading: None,
            _zero_closed: cx.observe(&workspace, |this, _, cx| this.refresh(cx)),
        };
        this.refresh(cx);
        this
    }

    pub(super) fn set_device(&mut self, device: Device, cx: &mut Context<'_, Self>) {
        let connected = device.events_connected && !self.device.events_connected;
        self.device = device;
        if connected {
            self.refresh(cx);
        }
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<'_, Self>) {
        let service = self.hub.read(cx).service();
        let Some(service) = service.filter(|_| self.device.events_connected) else {
            return;
        };
        let tracker = service.device(self.device.uuid);
        let read = runtime::spawn(async move {
            Ok::<_, HubError>(Values {
                sight: tracker.sight_offset().await?,
                lookback_ms: tracker.shot_lookback().await,
            })
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let values = read
                .await
                .map_err(|error| error.to_string())
                .and_then(|values| values.map_err(|error| error.to_string()))
                .map_err(|error| {
                    tracing::warn!("Couldn't read the sight offset and shot lookback: {error}");
                });
            let _ = this.update(cx, |this, cx| {
                this.values = Some(values);
                cx.notify();
            });
        }));
    }

    /// The sight offset and the shot lookback. `changes` open Zero tracker.
    pub(super) fn rows(&self, changes: [Button; 2], p: &Palette) -> Vec<AnyElement> {
        let Some(values) = self.values.filter(|_| self.device.events_connected) else {
            return Vec::new();
        };
        let notes = match values {
            Ok(Values { sight, lookback_ms }) => {
                let default: [f32; 2] = DEFAULT_SIGHT_ORIGIN.xy().into();
                let (across, height) = position(sight.unwrap_or(default));
                let assumed = if sight.is_none() {
                    " (assumed, not measured yet)"
                } else {
                    ""
                };
                [
                    format!("{across}, {height}{assumed}"),
                    format!("{lookback_ms} ms"),
                ]
            }
            Err(()) => ["Couldn't read it.", "Couldn't read it."].map(Into::into),
        };
        ["Sight offset", "Shot lookback"]
            .into_iter()
            .zip(notes)
            .zip(changes)
            .map(|((label, note), change)| {
                ui::row(p, label, Some(note.into()), change).into_any_element()
            })
            .collect()
    }
}
