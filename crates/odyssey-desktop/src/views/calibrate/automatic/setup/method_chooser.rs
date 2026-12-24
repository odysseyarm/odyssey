//! "How do you want to calibrate?": with a phone or a depth camera, and for a phone, on which
//! network.

use gpui::{
    AnyElement, App, Div, Entity, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, px,
};

use crate::components::ui::badge;
use crate::components::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_LG};
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::ui::{act_boxed, amber_alert, segmented};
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

/// What the phone needs: this computer on a network, and which one if there are several.
pub(super) fn network_choice(p: &Palette, wizard: &Entity<Wizard>, cx: &App) -> AnyElement {
    let state = wizard.read(cx);
    let Some(chosen) = state.network() else {
        return amber_alert(
            p,
            "Connect this computer to a network first. Any router or phone hotspot works, with or without internet.",
        );
    };
    let hint = div()
        .text_base()
        .text_color(p.fg_muted)
        .child("Your phone has to be on the same network as this computer. No internet is needed.");
    if state.networks.len() == 1 {
        return hint.into_any_element();
    }
    let options = state
        .networks
        .iter()
        .map(|network| {
            let ip = network.ip;
            (
                format!("{} · {ip}", network.name).into(),
                network == chosen,
                act_boxed(wizard, move |w, cx| w.set_network(ip, cx)),
            )
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(hint)
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg)
                .child("Which network is your phone on?"),
        )
        .child(div().flex().child(segmented(p, "network", options, 16.0)))
        .into_any_element()
}
