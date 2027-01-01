//! The earlier calibrations of a screen, with the way back to each.

use chrono::{DateTime, Local};
use gpui::{
    Context, Div, ElementId, FontWeight, InteractiveElement as _, ParentElement as _, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use odyssey_autocalib::session::Correction;
use odyssey_common::ScreenId;

use super::{Part, ScreensView};
use crate::components::ui::{ButtonKind, button};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::{
    correction_diagram, correction_note, screen_label,
};
use crate::workspace::Workspace;

impl ScreensView {
    /// The earlier calibrations of a screen while they are open, and what restoring one did.
    pub(super) fn past(
        &self,
        id: ScreenId,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let open = self.open_histories.contains(&id);
        let notice = self.restore_notice(id, p, cx);
        if !open && notice.is_none() {
            return None;
        }
        let title = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(screen_label(id)),
            )
            .children(open.then(|| {
                button(
                    ("calibration-history", id.index()),
                    "Hide history",
                    ButtonKind::Ghost,
                    p,
                )
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_histories.remove(&id);
                    cx.notify();
                }))
            }));
        Some(
            div()
                .id(("calibrated-screen", id.index()))
                .anchor_scroll(self.anchor(Part::History(id)))
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(p.line)
                .pt_3()
                .text_sm()
                .child(title)
                .children(notice)
                .children(open.then(|| self.history(id, p, cx))),
        )
    }

    /// Says which earlier calibration was put back, and offers to undo it.
    fn restore_notice(&self, id: ScreenId, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let workspace = self.workspace.read(cx);
        let restored = workspace
            .restored
            .as_ref()
            .filter(|restored| restored.screen_id() == id)?;
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(div().min_w_0().child("Restored the earlier calibration."))
                .children(restored.can_undo().then(|| {
                    button("undo-restore", "Undo", ButtonKind::Secondary, p)
                        .small()
                        .disabled(workspace.calibration_loading)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.update(cx, Workspace::undo_restore);
                        }))
                })),
        )
    }

    fn history(&self, id: ScreenId, p: &Palette, cx: &Context<Self>) -> Div {
        match self.workspace.read(cx).corrections.get(&id) {
            Some(history) if !history.is_empty() => self.correction_details(history, p, cx),
            _ => div().text_sm().text_color(p.fg_muted).child(
                "Odyssey keeps earlier versions here when you recalibrate this screen or it moves a marker automatically. This screen has none now.",
            ),
        }
    }

    /// The newest automatic correction in words and a picture, and the versions it replaced.
    fn correction_details(&self, history: &[Correction], p: &Palette, cx: &Context<Self>) -> Div {
        let mut details = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child(correction_note(&history[0], &Local)),
        );
        details = details.child(
            div()
                .max_w(px(320.0))
                .child(correction_diagram(p, &history[0])),
        );
        details = details
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg)
                    .child("Earlier calibrations"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("Restoring one keeps the current calibration in this list, so you can go back to it."),
            );
        for correction in history.iter().take(5) {
            let key = (correction.screen_id, correction.at_unix_ms);
            let Some(at) = i64::try_from(key.1)
                .ok()
                .and_then(DateTime::from_timestamp_millis)
            else {
                continue;
            };
            let before = at
                .with_timezone(&Local)
                .format("%b %-d, %Y at %H:%M:%S")
                .to_string();
            let (id, at_unix_ms) = key;
            details = details.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_sm()
                    .text_color(p.fg)
                    .child(format!("Before {before}"))
                    .child(
                        button(
                            (
                                ElementId::from(("restore-version", id.index())),
                                at_unix_ms.to_string(),
                            ),
                            "Restore",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(self.workspace.read(cx).calibration_loading)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace.update(cx, |workspace, cx| {
                                workspace.restore_correction(id, at_unix_ms, cx);
                            });
                        })),
                    ),
            );
        }
        details
    }
}
