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
            "From the middle, the left and the right. This also finds markers that aren't level with the picture.",
            "Quicker but less accurate. If your markers aren't level with the picture, your aim is off when you shoot from the side.",
        ),
        DisplayKind::Projector => (
            "From the middle, the left and the right. This also measures how flat the screen is, and finds markers that aren't level with the picture.",
            "Quicker but less accurate. Choose this only if your screen is flat and your markers are level with it. Otherwise your aim is off when you shoot from the side.",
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
