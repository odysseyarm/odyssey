//! Changes to the screen or exposure of one or more trackers. Each applies right away and can be
//! undone from the message that says what changed.

use futures::StreamExt as _;
use gpui::{Context, Div, IntoElement as _, ParentElement as _, Styled as _, div, px};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::config::screens_label;
use odyssey_hub_server_interface::ExposureMode;
use odyssey_hub_server_interface::tracker_screens_reply::Uses;

use super::DevicesView;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::theme::Palette;
use crate::views::moves::keeps_custom;
use crate::views::{device_label_in, name_some};

/// How many trackers change at once.
const AT_ONCE: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// Puts them on this screen or group. Each keeps where it takes its exposure from.
    Move(u32),
    Exposure(ExposureMode),
    /// Has them use only these screens. With none, they use every screen of their group again.
    Screens(Vec<u8>),
}

/// What the last change did, until the next one.
pub(super) struct Notice {
    /// The tracker whose settings the change came from. `None` for the list.
    pub(super) from: Option<[u8; 6]>,
    /// It chose the screens to use, so it shows there.
    pub(super) chose: bool,
    text: String,
    problem: Option<String>,
    undo: Option<Undo>,
}

enum Undo {
    /// The hub's number for a move or a choice of screens.
    Move(u64),
    /// Where each tracker took its exposure from.
    Exposure(Vec<([u8; 6], ExposureMode)>),
}

fn trackers(count: usize) -> String {
    format!("{count} tracker{}", if count == 1 { "" } else { "s" })
}

fn summary(change: &Change, place: Option<&str>, changed: usize) -> String {
    if changed == 0 {
        return "Nothing changed.".to_owned();
    }
    let who = trackers(changed);
    match change {
        Change::Move(_) => format!("Moved {who} to {}.", place.unwrap_or("that screen")),
        Change::Exposure(mode) => format!("Switched {who} to {} exposure.", exposure_word(*mode)),
        Change::Screens(screens) if screens.is_empty() => {
            format!("Switched {who} to automatic screens.")
        }
        Change::Screens(screens) => {
            format!("Switched {who} to {} only.", screens_label(screens))
        }
    }
}

const fn exposure_word(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Group => "shared",
        ExposureMode::Fixed => "custom",
        ExposureMode::Auto => "auto",
    }
}

const UNKNOWN_ERROR: &str = "Something went wrong. Try again.";

impl Notice {
    const fn failed(from: Option<[u8; 6]>, error: String) -> Self {
        Self {
            from,
            chose: false,
            text: String::new(),
            problem: Some(error),
            undo: None,
        }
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
        if !matches!(change, Change::Exposure(_)) {
            self.draft = None;
        }
        match change {
            Change::Move(group) => self.move_to(group, uuids, from, cx),
            Change::Exposure(mode) => self.change_exposure(mode, uuids, from, cx),
            Change::Screens(screens) => self.choose_screens(screens, uuids, from, cx),
        }
    }

    fn move_to(
        &mut self,
        group: u32,
        uuids: impl IntoIterator<Item = [u8; 6]>,
        from: Option<[u8; 6]>,
        cx: &mut Context<'_, Self>,
    ) {
        let groups = self.groups.read(cx);
        let moved: Vec<[u8; 6]> = uuids
            .into_iter()
            .filter(|uuid| {
                // Choosing the same one again is how to retry an exposure that failed to apply.
                groups.view(*uuid).is_some_and(|reply| {
                    reply.uses != Some(Uses::Group(group)) || reply.apply_error.is_some()
                })
            })
            .collect();
        let place = groups.group(group).map(|group| group.name.clone());
        let custom: Vec<[u8; 6]> = moved
            .iter()
            .copied()
            .filter(|uuid| groups.exposure_override(*uuid) == Some(ExposureMode::Fixed))
            .collect();
        let mut text = summary(&Change::Move(group), place.as_deref(), moved.len());
        if !custom.is_empty() {
            let names = self.names(custom.iter().copied(), cx);
            text = format!("{text} {}", keeps_custom(custom.len(), &names));
        }
        if moved.is_empty() {
            self.notice = Some(Notice {
                from,
                chose: false,
                text,
                problem: None,
                undo: None,
            });
            cx.notify();
            return;
        }
        let Some(client) = self.start_change(cx) else {
            return;
        };
        let call = async move { client.move_trackers(&moved, group).await };
        Self::finish_change(call, cx, move |_, result, _| match result {
            Ok(reply) => Notice {
                from,
                chose: false,
                text,
                problem: reply.problem,
                undo: Some(Undo::Move(reply.change)),
            },
            Err(error) => Notice::failed(from, error),
        });
    }

    fn choose_screens(
        &mut self,
        screens: Vec<u8>,
        uuids: impl IntoIterator<Item = [u8; 6]>,
        from: Option<[u8; 6]>,
        cx: &mut Context<'_, Self>,
    ) {
        let groups = self.groups.read(cx);
        let changed: Vec<[u8; 6]> = uuids
            .into_iter()
            .filter(|uuid| groups.chosen(*uuid) != screens)
            .collect();
        if changed.is_empty() {
            return;
        }
        let Some(client) = self.start_change(cx) else {
            return;
        };
        let change = Change::Screens(screens.clone());
        let text = summary(&change, None, changed.len());
        let call = async move { client.choose_screens(&changed, &screens).await };
        Self::finish_change(call, cx, move |_, result, _| match result {
            Ok(reply) => Notice {
                from,
                chose: true,
                text,
                problem: reply.problem,
                undo: Some(Undo::Move(reply.change)),
            },
            Err(error) => Notice {
                chose: true,
                ..Notice::failed(from, error)
            },
        });
    }

    fn change_exposure(
        &mut self,
        mode: ExposureMode,
        uuids: impl IntoIterator<Item = [u8; 6]>,
        from: Option<[u8; 6]>,
        cx: &mut Context<'_, Self>,
    ) {
        let groups = self.groups.read(cx);
        let before: Vec<([u8; 6], Option<ExposureMode>)> = uuids
            .into_iter()
            .filter_map(|uuid| Some((uuid, groups.view(uuid)?)))
            .filter(|(_, reply)| reply.exposure_mode != mode as i32)
            .map(|(uuid, reply)| (uuid, ExposureMode::try_from(reply.exposure_mode).ok()))
            .collect();
        let steps = before.iter().map(|(uuid, _)| (*uuid, mode)).collect();
        self.set_exposures(steps, from, cx, move |failed, asked| {
            let undo = before
                .into_iter()
                .filter(|(uuid, _)| !failed.contains(uuid))
                .filter_map(|(uuid, before)| Some((uuid, before?)))
                .collect::<Vec<_>>();
            let text = summary(&Change::Exposure(mode), None, asked - failed.len());
            (text, (!undo.is_empty()).then_some(Undo::Exposure(undo)))
        });
    }

    fn undo_change(&mut self, cx: &mut Context<'_, Self>) {
        let Some(notice) = self.notice.take() else {
            return;
        };
        let (from, chose) = (notice.from, notice.chose);
        match notice.undo {
            None => {}
            Some(Undo::Exposure(before)) => {
                self.set_exposures(before, from, cx, |failed, asked| {
                    let back = trackers(asked - failed.len());
                    (format!("Put {back} back."), None)
                });
            }
            Some(Undo::Move(change)) => {
                let Some(client) = self.start_change(cx) else {
                    return;
                };
                let call = async move { client.undo_screen_group_change(change).await };
                Self::finish_change(call, cx, move |_, result, _| match result {
                    Ok(()) => Notice {
                        from,
                        chose,
                        text: "Undid the change.".to_owned(),
                        problem: None,
                        undo: None,
                    },
                    Err(error) => Notice {
                        chose,
                        ..Notice::failed(from, error)
                    },
                });
            }
        }
    }

    /// Sets where each tracker takes its exposure from. `said` makes the message and its Undo from
    /// the trackers that failed and how many there were.
    fn set_exposures(
        &mut self,
        steps: Vec<([u8; 6], ExposureMode)>,
        from: Option<[u8; 6]>,
        cx: &mut Context<'_, Self>,
        said: impl FnOnce(&[[u8; 6]], usize) -> (String, Option<Undo>) + 'static,
    ) {
        let Some(client) = self.start_change(cx) else {
            return;
        };
        let hub = self.hub.read(cx);
        let calls: Vec<_> = steps
            .into_iter()
            .filter_map(|(uuid, mode)| {
                let device = hub.devices.iter().find(|device| device.uuid == uuid)?;
                Some((uuid, mode, client.device(device.clone())))
            })
            .collect();
        let asked = calls.len();
        let call = async move {
            let failures =
                futures::stream::iter(calls)
                    .map(|(uuid, mode, device)| async move {
                        (uuid, device.set_exposure_mode(mode).await)
                    })
                    .buffer_unordered(AT_ONCE)
                    .filter_map(
                        |(uuid, result)| async move { Some((uuid, result.err()?.to_string())) },
                    )
                    .collect::<Vec<_>>()
                    .await;
            Ok::<_, std::convert::Infallible>(failures)
        };
        Self::finish_change(call, cx, move |this, result, cx| match result {
            Ok(failures) => {
                let failed: Vec<[u8; 6]> = failures.iter().map(|(uuid, _)| *uuid).collect();
                let (text, undo) = said(&failed, asked);
                Notice {
                    from,
                    chose: false,
                    text,
                    problem: this.failure_text(&failures, cx),
                    undo,
                }
            }
            Err(error) => Notice::failed(from, error),
        });
    }

    /// The hub's client, unless another change is still running.
    fn start_change(&mut self, cx: &mut Context<'_, Self>) -> Option<Client> {
        if self.changing {
            return None;
        }
        let client = self.hub.read(cx).client()?;
        self.changing = true;
        self.notice = None;
        cx.notify();
        Some(client)
    }

    /// Runs what [`Self::start_change`] began, and shows what `notice` makes of the answer.
    fn finish_change<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
        call: impl Future<Output = Result<T, E>> + Send + 'static,
        cx: &Context<'_, Self>,
        notice: impl FnOnce(&Self, Result<T, String>, &Context<'_, Self>) -> Notice + 'static,
    ) {
        let done = runtime::spawn(call);
        cx.spawn(async move |this, cx| {
            let result = match done.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => {
                    tracing::error!("Changing the trackers failed: {error}");
                    Err(UNKNOWN_ERROR.to_owned())
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.changing = false;
                this.notice = Some(notice(this, result, cx));
                for row in this.rows.values() {
                    row.read(cx).reread_exposure(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn names(&self, uuids: impl IntoIterator<Item = [u8; 6]>, cx: &Context<'_, Self>) -> String {
        let devices = &self.hub.read(cx).devices;
        let names: Vec<String> = uuids
            .into_iter()
            .filter_map(|uuid| devices.iter().find(|device| device.uuid == uuid))
            .map(|device| device_label_in(device, devices))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        name_some(&names)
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
        let names = self.names(failures.iter().map(|(uuid, _)| *uuid), cx);
        let mut reasons: Vec<&str> = failures.iter().map(|(_, reason)| reason.as_str()).collect();
        reasons.sort_unstable();
        reasons.dedup();
        Some(format!("{names} didn't change. {}", reasons.join(" ")))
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
                        .children(notice.undo.is_some().then(|| {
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
            summary(&Change::Move(2), Some("Bay 2"), 12),
            "Moved 12 trackers to Bay 2."
        );
        assert_eq!(
            summary(&Change::Exposure(ExposureMode::Auto), None, 1),
            "Switched 1 tracker to auto exposure."
        );
        assert_eq!(
            summary(&Change::Move(2), Some("Bay 2"), 0),
            "Nothing changed."
        );
        assert_eq!(
            summary(&Change::Screens(vec![1, 2]), None, 2),
            "Switched 2 trackers to Screens 2 and 3 only."
        );
        assert_eq!(
            summary(&Change::Screens(Vec::new()), None, 1),
            "Switched 1 tracker to automatic screens."
        );
    }
}
