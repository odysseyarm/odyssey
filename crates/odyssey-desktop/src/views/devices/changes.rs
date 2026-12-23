//! Changes to the group or exposure of one or more trackers. Each applies right away and can be
//! undone from the message that says what changed.

use futures::StreamExt as _;
use gpui::{Context, Div, IntoElement as _, ParentElement as _, Styled as _, div, px};
use odyssey_hub_client::client::{Client, DeviceClient};
use odyssey_hub_server_interface::ExposureMode;

use super::DevicesView;
use super::entry::exposure_name;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::theme::Palette;
use crate::views::{device_label_in, name_some};

/// How many trackers change at once.
const AT_ONCE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// Always use this group, or the same as everyone. The tracker keeps where it takes its
    /// exposure from.
    Group(Option<u32>),
    Exposure(ExposureMode),
}

impl Change {
    async fn apply(
        self,
        uuid: [u8; 6],
        client: &Client,
        device: &DeviceClient,
    ) -> Result<(), String> {
        match self {
            Self::Group(id) => client.set_tracker_group(uuid, id).await,
            Self::Exposure(mode) => device.set_exposure_mode(mode).await,
        }
        .map_err(|error| error.to_string())
    }
}

/// What the last change did, until the next one.
pub(super) struct Notice {
    /// The tracker whose settings the change came from. `None` for the list.
    pub(super) from: Option<[u8; 6]>,
    text: String,
    problem: Option<String>,
    undo: Vec<([u8; 6], Change)>,
}

fn trackers(count: usize) -> String {
    format!("{count} tracker{}", if count == 1 { "" } else { "s" })
}

fn summary(change: Change, group: Option<&str>, changed: usize) -> String {
    if changed == 0 {
        return "Nothing changed.".to_owned();
    }
    let who = trackers(changed);
    let verb = |one: &'static str, more: &'static str| if changed == 1 { one } else { more };
    match change {
        Change::Group(None) => {
            format!(
                "{who} now {} the same group as everyone.",
                verb("uses", "use")
            )
        }
        Change::Group(Some(_)) => format!(
            "{who} now always {} {}.",
            verb("uses", "use"),
            group.unwrap_or("that group")
        ),
        Change::Exposure(mode) => format!("Switched {who} to {}.", exposure_name(mode)),
    }
}

impl DevicesView {
    /// Makes `change` on `uuids`, except on the trackers it changes nothing for.
    pub(super) fn change(
        &mut self,
        change: Change,
        uuids: impl IntoIterator<Item = [u8; 6]>,
        from: Option<[u8; 6]>,
        cx: &mut Context<'_, Self>,
    ) {
        let groups = self.groups.read(cx);
        let mut steps = Vec::new();
        let mut undo = Vec::new();
        for uuid in uuids {
            let Some(reply) = groups.view(uuid) else {
                continue;
            };
            let before = match change {
                // Choosing the group again is how to retry one that failed to apply.
                Change::Group(id) if reply.own_group == id && reply.apply_error.is_none() => {
                    continue;
                }
                Change::Group(_) => Some(Change::Group(reply.own_group)),
                Change::Exposure(mode) if reply.exposure_mode == mode as i32 => continue,
                Change::Exposure(_) => ExposureMode::try_from(reply.exposure_mode)
                    .ok()
                    .map(Change::Exposure),
            };
            steps.push((uuid, change));
            undo.extend(before.map(|before| (uuid, before)));
        }
        let group = match change {
            Change::Group(id) => groups
                .groups()
                .iter()
                .find(|group| Some(group.id) == id)
                .map(|group| group.name.clone()),
            Change::Exposure(_) => None,
        };
        self.run(steps, cx, move |failed, asked| Notice {
            from,
            text: summary(change, group.as_deref(), asked - failed.len()),
            problem: None,
            undo: undo
                .into_iter()
                .filter(|(uuid, _)| !failed.contains(uuid))
                .collect(),
        });
    }

    fn undo_change(&mut self, cx: &mut Context<'_, Self>) {
        let Some(notice) = self.notice.take() else {
            return;
        };
        let from = notice.from;
        self.run(notice.undo, cx, move |failed, asked| Notice {
            from,
            text: format!("Put {} back.", trackers(asked - failed.len())),
            problem: None,
            undo: Vec::new(),
        });
    }

    /// Sends `steps` and then shows what `notice` makes of the trackers that failed.
    fn run(
        &mut self,
        steps: Vec<([u8; 6], Change)>,
        cx: &mut Context<'_, Self>,
        notice: impl FnOnce(&[[u8; 6]], usize) -> Notice + 'static,
    ) {
        if self.changing {
            return;
        }
        let hub = self.hub.read(cx);
        let Some(client) = hub.client() else {
            return;
        };
        let calls: Vec<_> = steps
            .into_iter()
            .filter_map(|(uuid, change)| {
                let device = hub.devices.iter().find(|device| device.uuid == uuid)?;
                Some((uuid, change, client.device(device.clone())))
            })
            .collect();
        let uuids: Vec<[u8; 6]> = calls.iter().map(|(uuid, ..)| *uuid).collect();
        self.changing = true;
        self.notice = None;
        cx.notify();
        let done = runtime::spawn(async move {
            futures::stream::iter(calls)
                .map(|(uuid, change, device)| {
                    let client = client.clone();
                    async move { (uuid, change.apply(uuid, &client, &device).await) }
                })
                .buffer_unordered(AT_ONCE)
                .filter_map(|(uuid, result)| async move { Some((uuid, result.err()?)) })
                .collect::<Vec<_>>()
                .await
        });
        cx.spawn(async move |this, cx| {
            let failures = done.await.unwrap_or_else(|error| {
                tracing::error!("Changing the trackers failed: {error}");
                uuids
                    .iter()
                    .map(|uuid| (*uuid, "Something went wrong. Try again.".to_owned()))
                    .collect()
            });
            let _ = this.update(cx, |this, cx| {
                this.changing = false;
                let failed: Vec<[u8; 6]> = failures.iter().map(|(uuid, _)| *uuid).collect();
                let mut notice = notice(&failed, uuids.len());
                notice.problem = this.failure_text(&failures, cx);
                this.notice = Some(notice);
                for row in this.rows.values() {
                    row.read(cx).reread_exposure(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Names the trackers that didn't change, with the reasons once each.
    fn failure_text(
        &self,
        failures: &[([u8; 6], String)],
        cx: &Context<'_, Self>,
    ) -> Option<String> {
        if failures.is_empty() {
            return None;
        }
        let devices = &self.hub.read(cx).devices;
        let names: Vec<String> = failures
            .iter()
            .filter_map(|(uuid, _)| devices.iter().find(|device| device.uuid == *uuid))
            .map(|device| device_label_in(device, devices))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut reasons: Vec<&str> = failures.iter().map(|(_, reason)| reason.as_str()).collect();
        reasons.sort_unstable();
        reasons.dedup();
        Some(format!(
            "{} didn't change. {}",
            name_some(&names),
            reasons.join(" ")
        ))
    }

    /// The last change that came from `from`, with its Undo.
    pub(super) fn change_notice(
        &self,
        from: Option<[u8; 6]>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        let notice = self.notice.as_ref().filter(|notice| notice.from == from)?;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    notice.problem.clone().map(|problem| {
                        ui::alert(AlertKind::Warning, p, problem).into_any_element()
                    }),
                )
                .child(
                    // As tall as with its button, so what is below stays where it is.
                    div()
                        .min_h(px(28.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(div().min_w_0().child(notice.text.clone()))
                        .children((!notice.undo.is_empty()).then(|| {
                            button("undo-tracker-change", "Undo", ButtonKind::Secondary, p)
                                .small()
                                .disabled(self.changing)
                                .on_click(cx.listener(|this, _, _, cx| this.undo_change(cx)))
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::ExposureMode;

    use super::{Change, summary};

    #[test]
    fn the_message_says_how_many_trackers_changed() {
        assert_eq!(
            summary(Change::Group(Some(2)), Some("Bay 2"), 12),
            "12 trackers now always use Bay 2."
        );
        assert_eq!(
            summary(Change::Group(None), None, 1),
            "1 tracker now uses the same group as everyone."
        );
        assert_eq!(
            summary(Change::Exposure(ExposureMode::Auto), None, 1),
            "Switched 1 tracker to Auto."
        );
        assert_eq!(
            summary(Change::Group(Some(2)), Some("Bay 2"), 0),
            "Nothing changed."
        );
    }
}
