//! The status line under the settings panel that reports the last load or write.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use odyssey_hub_server::{DeviceFailure, HubError};

use crate::theme::Palette;

/// Outcome of the most recent user-triggered operation in a panel.
///
/// `Failed` keeps the customer-facing sentence separate from the raw error, so
/// the latter can stay collapsed. Support still gets the exact text.
#[derive(Clone, PartialEq, Default)]
pub(super) enum OpStatus {
    #[default]
    Idle,
    Busy(String),
    Done(String),
    Failed {
        summary: String,
        detail: Option<String>,
    },
}

/// The hub inside this program isn't up yet.
#[derive(Debug)]
pub(super) struct NoHub;

impl std::fmt::Display for NoHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not connected to the hub")
    }
}

impl std::error::Error for NoHub {}

/// A failure that the user can do something about.
#[derive(Clone, Copy, Debug)]
enum Reason {
    NoHub,
    Device(DeviceFailure),
}

/// Turns a failure into something a customer can act on.
pub(super) fn hub_failure(context: &str, error: &eros::ErrorUnion) -> OpStatus {
    let reason = if error.is_inner::<NoHub>() {
        Some(Reason::NoHub)
    } else {
        let error = error.downcast_inner_ref::<HubError>();
        error.and_then(HubError::device_failure).map(Reason::Device)
    };
    failure(context, reason, format!("{error:#}"))
}

fn failure(context: &str, reason: Option<Reason>, detail: String) -> OpStatus {
    let summary = match reason {
        Some(Reason::Device(DeviceFailure::SharedExposure)) => {
            return OpStatus::Failed {
                summary: "The frame rate can't change while the exposure is shared. Under Exposure, choose Custom, then try again.".into(),
                detail: None,
            };
        }
        Some(Reason::Device(DeviceFailure::NotConnected)) => {
            "Odyssey can't reach the tracker right now. Check the USB cable or Bluetooth \
             connection, then try again."
                .to_owned()
        }
        Some(Reason::NoHub) => "Odyssey isn't ready yet. Wait a moment and try again.".to_owned(),
        Some(Reason::Device(DeviceFailure::Gone)) => {
            "Odyssey lost its connection to the tracker. Make sure it's turned on, then try again."
                .to_owned()
        }
        None => format!("Couldn't {context}. Try again."),
    };
    OpStatus::Failed {
        summary,
        detail: Some(detail),
    }
}

/// The status of the last operation. `id` must be unique among the status
/// lines in the window. `details_open` and `on_toggle` drive the collapsed
/// technical details of a failure.
pub(super) fn status_line(
    status: &OpStatus,
    id: String,
    details_open: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    palette: &Palette,
) -> AnyElement {
    match status {
        OpStatus::Idle => div().into_any_element(),
        OpStatus::Busy(message) => div()
            .text_xs()
            .italic()
            .text_color(palette.fg_muted)
            .child(message.clone())
            .into_any_element(),
        OpStatus::Done(message) => div()
            .text_xs()
            .text_color(palette.success_ink)
            .child(message.clone())
            .into_any_element(),
        OpStatus::Failed { summary, detail } => {
            let mut failure = div()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs()
                .text_color(palette.danger_ink)
                .child(summary.clone());
            if let Some(detail) = detail {
                failure = failure
                    .child(
                        div()
                            .id(id)
                            .cursor_pointer()
                            .text_color(palette.fg_muted)
                            .on_click(on_toggle)
                            .child(if details_open {
                                "▾ Technical details"
                            } else {
                                "▸ Technical details"
                            }),
                    )
                    .when(details_open, |this| {
                        this.child(
                            div()
                                .mt_1()
                                .font_family("monospace")
                                .text_size(gpui::px(11.0))
                                .text_color(palette.fg_muted)
                                .child(detail.clone()),
                        )
                    });
            }
            failure.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(status: OpStatus) -> String {
        match status {
            OpStatus::Failed { summary, .. } => summary,
            _ => panic!("it is a failure"),
        }
    }

    #[test]
    fn the_reason_decides_what_the_user_reads() {
        for (reason, advice) in [
            (
                Reason::Device(DeviceFailure::SharedExposure),
                "choose Custom",
            ),
            (Reason::Device(DeviceFailure::NotConnected), "USB cable"),
            (Reason::Device(DeviceFailure::Gone), "turned on"),
            (Reason::NoHub, "Wait a moment"),
        ] {
            let read = summary(failure("save", Some(reason), "any text".into()));
            assert!(read.contains(advice), "{reason:?}: {read}");
        }
        let read = summary(failure("save", None, "device not found".into()));
        assert_eq!(read, "Couldn't save. Try again.");
    }

    #[test]
    fn the_reason_is_found_in_every_error_of_a_panel() {
        let dropped = std::io::Error::other("the task ended");
        assert_eq!(
            summary(hub_failure("save", &eros::ErrorUnion::from(dropped))),
            "Couldn't save. Try again."
        );
        let early = summary(hub_failure("save", &eros::ErrorUnion::from(NoHub)));
        assert!(early.contains("isn't ready yet"), "{early}");
    }
}
