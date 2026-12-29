//! "How do you want to calibrate?": with a phone or a depth camera.

use gpui::{App, Div, Entity, FocusHandle, ParentElement as _, Styled as _, div};
use odyssey_hub_server::policy;

use super::choice_cards::{Choice, choice_cards};
use crate::components::wizard::Icon;
use crate::theme::Palette;
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::wizard::Wizard;

const METHODS: [Method; 2] = [Method::Phone, Method::DepthCamera];

fn choice(method: Method) -> Choice {
    match method {
        Method::Phone => Choice {
            id: "method-phone",
            title: "Phone",
            blurb: "Take three photos of the screen.",
            icon: Icon::Phone,
            recommended: true,
        },
        Method::DepthCamera => Choice {
            id: "method-depth-camera",
            title: "Depth camera",
            blurb: "A special camera, usually operated by a technician.",
            icon: Icon::Camera,
            recommended: false,
        },
    }
}

pub(super) fn method_chooser(
    p: &Palette,
    wizard: &Entity<Wizard>,
    focus: &[FocusHandle; 2],
    cx: &App,
) -> Div {
    let chosen = usize::from(wizard.read(cx).method() == METHODS[1]);
    let wizard = wizard.clone();
    choice_cards(p, METHODS.map(choice), chosen, focus, move |i, cx| {
        wizard.update(cx, |w, cx| w.set_method(METHODS[i], cx));
    })
}

/// Without a network, the result comes over as a code, which is too short for the shape of a
/// projected picture. Offline mode has no code either, because the phone only shows one on the
/// website's page. `None` while there is a network.
pub(super) fn no_network_note(p: &Palette, wizard: &Entity<Wizard>, cx: &App) -> Option<Div> {
    let state = wizard.read(cx);
    let note = match state.kind() {
        _ if policy::offline() => {
            "This computer isn't on a network, so your phone can't send it photos. Connect both to the same network. Or take the photos with your phone's camera app and copy them to this computer."
        }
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
