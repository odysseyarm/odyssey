//! Two cards to choose from, with an icon and a sentence each.

use std::rc::Rc;

use gpui::{
    App, Div, FocusHandle, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

use crate::components::ui::badge;
use crate::components::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_LG};

pub(super) struct Choice {
    pub id: &'static str,
    pub title: &'static str,
    pub blurb: &'static str,
    pub icon: Icon,
    pub recommended: bool,
}

/// Two cards behind one radio group, like the kind chooser's. `on_pick` gets the index of the
/// new choice.
pub(super) fn choice_cards(
    p: &Palette,
    choices: [Choice; 2],
    chosen: usize,
    focus: &[FocusHandle; 2],
    on_pick: impl Fn(usize, &mut App) + 'static,
) -> Div {
    let on_pick = Rc::new(on_pick);
    let mut row = div().grid().grid_cols(2).gap_3();
    for (i, choice) in choices.into_iter().enumerate() {
        let selected = i == chosen;
        let (border, bg) = if selected {
            (p.accent_ink, p.accent_soft)
        } else {
            (p.line, p.surface)
        };
        let (on_key, on_click) = (Rc::clone(&on_pick), Rc::clone(&on_pick));
        let handles = focus.clone();
        let mut card = div()
            .id(choice.id)
            .test_support()
            .role(gpui::Role::RadioButton)
            .aria_label(choice.title)
            .track_focus(&focus[i])
            .tab_stop(selected)
            .relative()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .p_4()
            .rounded(px(RADIUS_LG))
            .border_2()
            .border_color(border)
            .bg(bg)
            .cursor_pointer()
            .on_key_down(move |event, window, cx| {
                if !matches!(
                    event.keystroke.key.as_str(),
                    "right" | "down" | "left" | "up"
                ) {
                    return;
                }
                cx.stop_propagation();
                let other = 1 - i;
                on_key(other, cx);
                handles[other].focus(window, cx);
            })
            .on_click(move |_, _, cx| on_click(i, cx))
            .child(icon(choice.icon, 32.0, p.accent_ink))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child(choice.title),
                    )
                    .children(choice.recommended.then(|| badge(p, "Recommended"))),
            )
            .child(div().text_base().text_color(p.fg_muted).child(choice.blurb));
        if selected {
            card = card.child(div().absolute().right_3().top_3().child(icon(
                Icon::Check,
                28.0,
                p.accent_ink,
            )));
        } else {
            card = card.hover(move |s| s.border_color(p.accent_ink));
        }
        row = row.child(card);
    }
    row
}
