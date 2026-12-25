//! The size question, which depends on what is being calibrated.

use gpui::{AnyElement, App, Entity, IntoElement as _, ParentElement as _};

use super::flat_size::flat_size;
use super::projector_size::projector_size;
use super::size_box::SizeBox;
use crate::theme::Palette;
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::ui::amber_alert;
use crate::views::calibrate::automatic::wizard::Wizard;

pub(super) fn size_section(
    p: &Palette,
    wizard: &Entity<Wizard>,
    size_box: &Entity<SizeBox>,
    details_open: &Entity<bool>,
    cx: &App,
) -> AnyElement {
    let state = wizard.read(cx);
    let section = match state.kind() {
        DisplayKind::Flat => flat_size(p, wizard, size_box, details_open, cx),
        DisplayKind::Projector => projector_size(p, wizard, size_box, cx),
    };
    // A depth camera reports this itself, once it has seen the screen.
    let wrong_shape = state.method() == Method::Phone && state.picture_size().is_err();
    section
        .children(wrong_shape.then(|| {
            amber_alert(
                p,
                "The size doesn't have the same shape as the picture. Set the display to its own resolution, or enter the size of the picture.",
            )
        }))
        .into_any_element()
}
