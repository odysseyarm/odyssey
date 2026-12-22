//! Low or high marker power, saved with a screen, and how to tell which one a screen has.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px,
};
use odyssey_common::MarkerPower;

use crate::components::ui::{ButtonKind, button};
use crate::theme::{Palette, RADIUS};

const HOW_TO_TELL: &str = "Look at the wires connected to the markers. With two wires connected, they use low power. With the third wire connected too, they use high power.";

fn title(power: MarkerPower) -> &'static str {
    match power {
        MarkerPower::Low => "Low power",
        MarkerPower::High => "High power",
    }
}

/// The markers with this power.
pub(crate) fn name(power: MarkerPower) -> &'static str {
    match power {
        MarkerPower::Low => "Low-power markers",
        MarkerPower::High => "High-power markers",
    }
}

type OnPick = Rc<dyn Fn(MarkerPower, &mut App)>;

/// The two choices with a question mark beside them, which shows how to tell them apart.
#[derive(IntoElement)]
pub(crate) struct MarkerPowerChoice {
    chosen: MarkerPower,
    palette: Palette,
    on_pick: OnPick,
}

/// `on_pick` runs when one is selected.
pub(crate) fn marker_power_choice(
    p: &Palette,
    chosen: MarkerPower,
    on_pick: impl Fn(MarkerPower, &mut App) + 'static,
) -> MarkerPowerChoice {
    MarkerPowerChoice {
        chosen,
        palette: *p,
        on_pick: Rc::new(on_pick),
    }
}

impl RenderOnce for MarkerPowerChoice {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = &self.palette;
        let help = window.use_keyed_state("marker-power-help", cx, |_, _| false);
        let open = *help.read(cx);
        let choices = [MarkerPower::Low, MarkerPower::High].map(|power| {
            let on_pick = Rc::clone(&self.on_pick);
            button(
                match power {
                    MarkerPower::Low => "marker-power-low",
                    MarkerPower::High => "marker-power-high",
                },
                title(power),
                if power == self.chosen {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                p,
            )
            .on_click(move |_, _, cx| on_pick(power, cx))
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(choices)
                    .child(question_mark(p, open, move |_, _, cx| {
                        help.update(cx, |open, cx| {
                            *open = !*open;
                            cx.notify();
                        });
                    })),
            )
            .children(open.then(|| {
                div()
                    .rounded(px(RADIUS))
                    .bg(p.info_soft)
                    .text_color(p.info_ink)
                    .px_3()
                    .py_2()
                    .text_sm()
                    .child(HOW_TO_TELL)
            }))
    }
}

fn question_mark(
    p: &Palette,
    open: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover = p.surface_hover;
    div()
        .id("marker-power-how-to-tell")
        .test_support()
        .role(gpui::Role::Button)
        .aria_label("How to tell low power from high power")
        .size(px(26.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(p.line_strong)
        .bg(if open { p.info_soft } else { p.surface })
        .text_color(if open { p.info_ink } else { p.fg_muted })
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .cursor_pointer()
        .tab_index(0)
        .hover(move |style| style.bg(hover))
        .child("?")
        .on_click(on_click)
}
