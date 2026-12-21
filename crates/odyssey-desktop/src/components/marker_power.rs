//! "How are the markers powered?": the low-power or high-power choice saved with a screen.

use std::rc::Rc;

use gpui::{App, Div, ParentElement as _, Styled as _, div};
use odyssey_common::MarkerPower;

use crate::components::ui::{ButtonKind, button};
use crate::theme::Palette;

/// Why the answer matters, shown under the choice.
pub(crate) const EXPLANATION: &str = "Match this choice to your actual wiring. Two wires use low power; connecting the third wire switches the markers to high power. In Setup, this screen will be grouped with other screens that use the same marker power.";

fn title(power: MarkerPower) -> &'static str {
    match power {
        MarkerPower::Low => "Two wires connected",
        MarkerPower::High => "Third wire connected",
    }
}

/// Two buttons, the chosen one highlighted. `on_pick` runs when one is selected.
pub(crate) fn marker_power_choice(
    p: &Palette,
    chosen: MarkerPower,
    on_pick: impl Fn(MarkerPower, &mut App) + 'static,
) -> Div {
    let on_pick = Rc::new(on_pick);
    let mut row = div().flex().flex_wrap().gap_2();
    for power in [MarkerPower::Low, MarkerPower::High] {
        let on_pick = Rc::clone(&on_pick);
        row = row.child(
            button(
                match power {
                    MarkerPower::Low => "marker-power-low",
                    MarkerPower::High => "marker-power-high",
                },
                title(power),
                if power == chosen {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                p,
            )
            .on_click(move |_, _, cx| on_pick(power, cx)),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(row)
        .child(EXPLANATION)
}
