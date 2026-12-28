//! "How do you want to calibrate?": with a phone or a depth camera.

use gpui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

use crate::components::ui::badge;
use crate::components::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_LG};
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::wizard::Wizard;

const METHODS: [Method; 2] = [Method::Phone, Method::DepthCamera];

fn words(method: Method) -> (&'static str, &'static str, &'static str, Icon) {
    match method {
        Method::Phone => (
            "method-phone",
            "Phone",
            "Take three photos of the screen.",
            Icon::Phone,
        ),
        Method::DepthCamera => (
            "method-depth-camera",
            "Depth camera",
            "A special camera, usually operated by a technician.",
            Icon::Camera,
        ),
    }
}

/// Two cards behind one radio group, like the kind chooser's.
pub(super) fn method_chooser(
    p: &Palette,
    wizard: &Entity<Wizard>,
    focus: &[FocusHandle; 2],
    cx: &App,
) -> Div {
    let chosen = wizard.read(cx).method();
    let mut row = div().grid().grid_cols(2).gap_3();
    for (i, method) in METHODS.into_iter().enumerate() {
        let selected = method == chosen;
        let (id, title, blurb, glyph) = words(method);
        let (border, bg) = if selected {
            (p.accent_ink, p.accent_soft)
        } else {
            (p.line, p.surface)
        };
        let key_wizard = wizard.clone();
        let click_wizard = wizard.clone();
        let handles = focus.clone();
        let mut card = div()
            .id(id)
            .test_support()
            .role(gpui::Role::RadioButton)
            .aria_label(title)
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
                key_wizard.update(cx, |w, cx| w.set_method(METHODS[other], cx));
                handles[other].focus(window, cx);
            })
            .on_click(move |_, _, cx| click_wizard.update(cx, |w, cx| w.set_method(method, cx)))
            .child(icon(glyph, 32.0, p.accent_ink))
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
                            .child(title),
                    )
                    .children((method == Method::Phone).then(|| badge(p, "Recommended"))),
            )
            .child(div().text_base().text_color(p.fg_muted).child(blurb));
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

/// Without a network, the result comes over as a code, which is too short for the shape of a
/// projected picture. `None` while there is one.
pub(super) fn no_network_note(p: &Palette, wizard: &Entity<Wizard>, cx: &App) -> Option<Div> {
    let state = wizard.read(cx);
    let note = match state.kind() {
        DisplayKind::Flat => {
            "This computer isn't on a network, so your phone will show a code to type in at the end. To skip that, connect the computer to Wi-Fi or to your phone's hotspot."
        }
        DisplayKind::Projector => {
            "This computer isn't on a network, so your phone can't send it the result. Connect the computer to Wi-Fi or to your phone's hotspot. Or take the photos with your phone's camera app and copy them to this computer."
        }
    };
    let muted = || div().text_base().text_color(p.fg_muted);
    state.networks.is_empty().then(|| muted().child(note))
}
