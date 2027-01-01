//! When to zero: three tiles that show it as pictures, and the words under the target that say what
//! to do from where the shooter stands.

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, TestSupportExt as _, div, px, relative,
};

use super::device_state::{DeviceState, Operation, ZeroingShots};
use super::readiness::Readiness;
use super::{SIDEBAR_WIDTH, ZeroView, target};
use crate::components::ui::focus_ring;
use crate::components::wizard::{Icon, icon};
use crate::theme::{PALETTE, Palette, RADIUS, RADIUS_LG};

/// Where the shots in the pictures hit, as parts of the target's radius.
const ONE_SHOT: &[[f32; 2]] = &[[0.0, 0.0]];
const MANY_SHOTS: &[[f32; 2]] = &[[0.0, 0.0], [-0.6, -0.3], [0.5, -0.5], [0.3, 0.6]];

impl ZeroView {
    /// Zero now, on the next shot, or on every shot. `now`: whether the tracker can zero.
    pub(super) fn when_to_zero(
        &self,
        now: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chosen = self.zeroing_shots(cx);
        let mut key = tile("zero-capture", "Zero now", "Now", key_picture(p), p)
            .role(gpui::Role::Button)
            .border_color(p.control);
        key = if now {
            key.cursor_pointer()
                .tab_index(0)
                .hover(|tile| tile.border_color(PALETTE.accent_ink))
                .on_click(cx.listener(|zero, _, window, cx| {
                    zero.focus.focus(window, cx);
                    zero.capture_selected(None, cx);
                }))
        } else {
            key.opacity(0.5)
        };
        let shots = [
            (
                "zero-next-shot",
                "Zero on the next shot",
                "Next shot",
                ONE_SHOT,
                ZeroingShots::Next,
            ),
            (
                "zero-every-shot",
                "Zero on every shot",
                "Every shot",
                MANY_SHOTS,
                ZeroingShots::Every,
            ),
        ]
        .map(|(id, name, label, holes, shots)| {
            let on = chosen == shots;
            let tile = tile(id, name, label, target::picture(holes), p)
                .role(gpui::Role::CheckBox)
                .aria_toggled(if on {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .cursor_pointer()
                .tab_index(0)
                .on_click(cx.listener(move |zero, _, window, cx| {
                    zero.focus.focus(window, cx);
                    zero.choose_zeroing_shots(if on { ZeroingShots::None } else { shots }, cx);
                }));
            if on {
                tile.border_color(p.accent)
            } else {
                tile.border_color(p.control)
                    .hover(|tile| tile.border_color(PALETTE.accent_ink))
            }
        });
        let question = div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.fg_strong)
            .child("When should it zero?");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(question)
            .child(div().grid().grid_cols(3).gap_2().child(key).children(shots))
    }

    pub(super) fn choose_zeroing_shots(&self, shots: ZeroingShots, cx: &mut Context<Self>) {
        if let Some(controls) = self.selected_device.and_then(|id| self.controls.get(&id)) {
            controls.update(cx, |controls, cx| {
                controls.state.zeroing_shots = shots;
                cx.notify();
            });
        }
    }
}

fn tile(
    id: &'static str,
    name: &'static str,
    label: &'static str,
    picture: AnyElement,
    p: &Palette,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .aria_label(name)
        .focus_visible(|tile| focus_ring(tile, p.surface_alt, p))
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .py_3()
        .rounded(px(RADIUS_LG))
        .border_2()
        .bg(p.control)
        .child(picture)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child(label),
        )
}

/// The Z key, as large as the pictures beside it.
fn key_picture(p: &Palette) -> AnyElement {
    div()
        .size(px(target::PICTURE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .border_2()
        .border_b_4()
        .border_color(p.fg_muted)
        .text_xl()
        .font_weight(FontWeight::BOLD)
        .text_color(p.fg_strong)
        .child("Z")
        .into_any_element()
}

/// What to say under the target, and whether it is good news. Someone who shoots stands too far
/// away to read the panel.
fn prompt(state: &DeviceState, readiness: Readiness) -> Option<(bool, &'static str)> {
    match (state.zeroing_shots, state.done) {
        (ZeroingShots::None | ZeroingShots::Every, Some(Operation::Apply)) => {
            Some((true, "Zeroed"))
        }
        (ZeroingShots::None, Some(Operation::Save)) => Some((true, "Saved")),
        (ZeroingShots::None, _) => None,
        (ZeroingShots::Next | ZeroingShots::Every, _) => Some((
            false,
            if readiness.is_ready() {
                "Shoot the center"
            } else {
                readiness.message(state.zeroing_shots).0
            },
        )),
    }
}

/// The words under a target of this diameter in the middle of a window of this width. On a small
/// display the panel covers a part of the target, so they stay under the part that shows.
pub(super) fn words(
    width: f32,
    diameter: f32,
    state: &DeviceState,
    readiness: Readiness,
) -> Option<AnyElement> {
    let (good, text) = prompt(state, readiness)?;
    let p = &PALETTE;
    let size = diameter * 0.055;
    let [left, right] = [width - diameter, width + diameter].map(|twice| twice / 2.0);
    let left = left.max(SIDEBAR_WIDTH + size);
    let words = div()
        .id("zero-words")
        .test_support()
        .absolute()
        .left(px(left))
        .w(px(right - left))
        .top(relative(0.5))
        .mt(px(diameter / 2.0 + size * 0.6))
        .flex()
        .items_center()
        .justify_center()
        .gap_3()
        .text_size(px(size))
        .line_height(relative(1.25))
        .font_weight(FontWeight::SEMIBOLD)
        .text_center()
        .text_color(p.fg_strong)
        .children(good.then(|| icon(Icon::Check, size * 1.2, p.success_ink)))
        .child(div().min_w_0().child(text));
    Some(words.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Alignment;

    fn said(shots: ZeroingShots, done: Option<Operation>, readiness: Readiness) -> &'static str {
        let mut state = DeviceState::new(Alignment::NotVerified);
        state.zeroing_shots = shots;
        state.done = done;
        prompt(&state, readiness).map_or("", |(_, text)| text)
    }

    #[test]
    fn the_words_say_what_to_do_now() {
        let ready = Readiness::Ready;
        let zeroed = Some(Operation::Apply);
        assert_eq!(said(ZeroingShots::None, None, ready), "");
        assert_eq!(said(ZeroingShots::Next, None, ready), "Shoot the center");
        // The next shot went off, so it is off again.
        assert_eq!(said(ZeroingShots::None, zeroed, ready), "Zeroed");
        // Chosen once more, for another try.
        assert_eq!(said(ZeroingShots::Next, zeroed, ready), "Shoot the center");
        assert_eq!(said(ZeroingShots::Every, None, ready), "Shoot the center");
        assert_eq!(said(ZeroingShots::Every, zeroed, ready), "Zeroed");
        assert_eq!(
            said(ZeroingShots::None, Some(Operation::Save), ready),
            "Saved"
        );
    }

    #[test]
    fn a_shot_that_would_not_count_is_never_asked_for() {
        for readiness in Readiness::ALL {
            for shots in [ZeroingShots::Next, ZeroingShots::Every] {
                let asked = said(shots, None, readiness) == "Shoot the center";
                assert_eq!(asked, readiness.is_ready(), "{readiness:?}");
            }
        }
    }
}
