//! "How many spots do you want to measure from?": three, or one for a quick result.

use gpui::{App, Div, Entity, FocusHandle};

use super::choice_cards::{Choice, choice_cards};
use crate::components::wizard::Icon;
use crate::theme::Palette;
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::wizard::Wizard;

pub(super) fn spots_chooser(
    p: &Palette,
    wizard: &Entity<Wizard>,
    focus: &[FocusHandle; 2],
    cx: &App,
) -> Div {
    let (three, one) = match wizard.read(cx).kind() {
        DisplayKind::Flat => (
            "From the middle, the left and the right. Works with any markers, also when they are in front of the picture or behind it, such as on a deep frame or on the wall behind the TV.",
            "Quicker but less accurate. Only for markers that are level with the picture, such as on a thin, flat bezel.",
        ),
        DisplayKind::Projector => (
            "From the middle, the left and the right. For a screen that isn't near perfectly flat, such as a pull-down or hanging one with waves or wrinkles, or if the markers are in front of it or behind it.",
            "Quicker but less accurate. Only for a near perfectly flat screen, such as a tensioned or fixed-frame one, with the markers level with it.",
        ),
    };
    let choices = [
        Choice {
            id: "spots-three",
            title: "Three spots",
            blurb: three,
            icon: Icon::Viewfinder,
            recommended: true,
        },
        Choice {
            id: "spots-one",
            title: "One spot",
            blurb: one,
            icon: Icon::Camera,
            recommended: false,
        },
    ];
    let chosen = usize::from(wizard.read(cx).one_spot());
    let wizard = wizard.clone();
    choice_cards(p, choices, chosen, focus, move |i, cx| {
        wizard.update(cx, |w, cx| w.set_one_spot(i == 1, cx));
    })
}
