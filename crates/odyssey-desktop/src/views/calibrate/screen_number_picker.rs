//! The screen a finished calibration is saved as.

use std::rc::Rc;

use gpui::{
    App, Div, FontWeight, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use odyssey_common::ScreenId;

use crate::theme::{Palette, RADIUS};
use crate::views::calibrate::automatic::screens::screen_label;

/// `saved` says which screens already have a calibration, and `note` what saving over the chosen
/// one means.
pub(super) fn screen_number_picker(
    p: &Palette,
    chosen: ScreenId,
    saved: [bool; ScreenId::COUNT],
    note: Option<SharedString>,
    on_pick: impl Fn(ScreenId, &mut App) + 'static,
) -> Div {
    let on_pick = Rc::new(on_pick);
    let mut grid = div().grid().grid_cols(6).gap_2();
    for (id, taken) in ScreenId::all().zip(saved) {
        let selected = id == chosen;
        let (bg, border) = if selected {
            (p.control, p.accent)
        } else {
            (p.canvas, p.canvas)
        };
        let hover = p.surface_hover;
        let on_pick = Rc::clone(&on_pick);
        let mut cell = div()
            .id(("screen-number", id.index()))
            .flex()
            .flex_col()
            .items_center()
            .px_2()
            .py_2()
            .rounded(px(RADIUS))
            .border_2()
            .border_color(border)
            .bg(bg)
            .text_color(p.fg_strong)
            .cursor_pointer()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(screen_label(id)),
            )
            .child(div().text_xs().text_color(p.fg_muted).child(if taken {
                "Calibrated"
            } else {
                "Empty"
            }))
            .on_click(move |_, _, cx| on_pick(id, cx));
        if !selected {
            cell = cell.hover(move |s| s.bg(hover).border_color(hover));
        }
        grid = grid.child(cell);
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg_muted)
                .child("Save as:"),
        )
        .child(grid)
        .children(note.map(|note| div().text_sm().text_color(p.fg_muted).child(note)))
}
