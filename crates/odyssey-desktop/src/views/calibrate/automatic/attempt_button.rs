//! "Save details for support": saves the latest calibration attempt, on the failure
//! screen and the review, as one zip a person can send (see `attempt_bundle`).

use gpui::{Div, Entity, ParentElement as _, Styled as _, div};

use super::ui::act;
use super::wizard::{AttemptFile, Wizard};
use crate::components::ui::{ButtonKind, button};
use crate::theme::Palette;

/// A size for people: "46.3 MB".
fn megabytes(bytes: u64) -> String {
    format!("{:.1} megabytes", bytes as f64 / 1_000_000.0)
}

pub(super) fn save_attempt(p: &Palette, wizard: &Entity<Wizard>, state: &Wizard) -> Div {
    let saving = matches!(state.attempt_file, AttemptFile::Saving);
    let label = if saving {
        "Saving\u{2026}"
    } else {
        "Save details for support\u{2026}"
    };
    let status = match &state.attempt_file {
        AttemptFile::Done(Ok(saved)) => Some(div().text_sm().text_color(p.fg).child(format!(
            "Saved to {} ({}).",
            saved.path.display(),
            megabytes(saved.bytes)
        ))),
        AttemptFile::Done(Err(error)) => Some(
            div()
                .text_sm()
                .text_color(p.danger_ink)
                .child(format!("Couldn't save the file. Select Save details for support and choose another folder. ({error})")),
        ),
        AttemptFile::NotSaved | AttemptFile::Saving => None,
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div().flex().flex_wrap().items_center().gap_3().child(
                button("save-attempt", label, ButtonKind::Secondary, p)
                    .disabled(saving)
                    .on_click(act(wizard, Wizard::save_attempt)),
            ),
        )
        .child(
            div().text_sm().text_color(p.fg_muted).child(
                "If you need help with calibration, save this file and send it to Odyssey support. It contains camera pictures of the room, the camera's serial number, and calibration settings and logs, and is usually tens of megabytes. Odyssey doesn't send it anywhere.",
            ),
        )
        .children(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_in_megabytes() {
        assert_eq!(megabytes(46_300_000), "46.3 megabytes");
        assert_eq!(megabytes(0), "0.0 megabytes");
    }
}
