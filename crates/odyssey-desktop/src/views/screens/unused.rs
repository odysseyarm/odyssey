//! The calibrated screens that no group has.

use gpui::{Context, Div, ParentElement as _, Styled as _, div, px};
use odyssey_common::MarkerPower;

use super::ScreensView;
use crate::components::{marker_power, ui};
use crate::theme::Palette;

impl ScreensView {
    /// Calibrated screens that no group has, so no tracker follows them. They stay here with their
    /// history until someone needs them. Also says which one was just added to a group.
    pub(super) fn unused_card(
        &self,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let unused: Vec<(u8, MarkerPower)> = screens
            .iter()
            .filter(|(id, _)| self.home_group(*id, cx).is_none())
            .copied()
            .collect();
        let placed = self.placed_notice(None, p, cx);
        // The list can change before the answer comes. The card stays, so the page doesn't jump.
        let placing = self.groups.read(cx).placing();
        let leaving = placing.is_some_and(|placing| placing.from.is_none());
        if unused.is_empty() && placed.is_none() && !leaving {
            return None;
        }
        let about = if unused.is_empty() {
            "Every calibrated screen is in a group."
        } else {
            "No tracker follows these screens. They keep their calibration. To use one, add it to a group."
        };
        Some(
            ui::card(p)
                .max_w(px(620.))
                .gap_3()
                .child(ui::card_title(p, "Unused screens"))
                .child(div().text_sm().text_color(p.fg_muted).child(about))
                .children(unused.into_iter().map(|(id, power)| {
                    let markers = div()
                        .text_color(p.fg_muted)
                        .child(marker_power::name(power));
                    let add = self.place_menu(id, power, None, p, cx);
                    self.screen_row(id, Some(markers), add, p, cx)
                }))
                .children(placed),
        )
    }
}
