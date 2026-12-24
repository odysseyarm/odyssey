//! A tracker's sight offset and shot delay. They show with its settings, and Zero tracker changes
//! them, because a new sight offset needs a new zero.

use gpui::{Context, Div, Entity, ParentElement as _, Styled as _, Subscription, Task, div};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;
use odyssey_hub_common::device::Device;

use crate::components::sight_offset::position;
use crate::components::ui::Button;
use crate::hub::Hub;
use crate::runtime;
use crate::theme::Palette;
use crate::workspace::WorkspaceHandle;

/// `sight` is `None` while the hub assumes a mount.
#[derive(Clone, Copy)]
struct Values {
    sight: Option<[f32; 2]>,
    delay_ms: u16,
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
        let client = self.hub.read(cx).client();
        let Some(client) = client.filter(|_| self.device.events_connected) else {
            return;
        };
        let tracker = client.device(self.device.clone());
        let read = runtime::spawn(async move {
            let (sight, delay_ms) = tokio::join!(tracker.sight_offset(), tracker.get_shot_delay());
            Ok::<_, String>(Values {
                sight: sight.map_err(|error| error.to_string())?,
                delay_ms: delay_ms.map_err(|error| error.to_string())?,
            })
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let values = read
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
                .map_err(|error| {
                    tracing::warn!("Couldn't read the sight offset and shot delay: {error}");
                });
            let _ = this.update(cx, |this, cx| {
                this.values = Some(values);
                cx.notify();
            });
        }));
    }

    /// `change` opens Zero tracker.
    pub(super) fn show(&self, change: Button, p: &Palette) -> Option<Div> {
        let line = |label: &'static str, value: String| {
            div()
                .w_full()
                .flex()
                .gap_2()
                .child(div().flex_shrink_0().text_color(p.fg_muted).child(label))
                .child(div().flex_1().min_w_0().text_color(p.fg).child(value))
        };
        if !self.device.events_connected {
            return None;
        }
        let lines = match self.values? {
            Ok(Values { sight, delay_ms }) => {
                let default: [f32; 2] = DEFAULT_SIGHT_ORIGIN.xy().into();
                let (across, height) = position(sight.unwrap_or(default));
                let assumed = if sight.is_none() {
                    " (assumed, not measured yet)"
                } else {
                    ""
                };
                vec![
                    line("Sight offset:", format!("{across}, {height}{assumed}")),
                    line("Shot delay:", format!("{delay_ms} milliseconds")),
                ]
            }
            Err(()) => vec![
                div()
                    .text_color(p.fg_muted)
                    .child("Couldn't read the sight offset and shot delay."),
            ],
        };
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .text_sm()
                .children(lines)
                .child(change),
        )
    }
}
