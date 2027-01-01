//! What the page of a tracker shows.

use gpui::{AnyElement, Context, DisplayId, Entity, IntoElement as _, ParentElement as _};

use super::DevicesView;
use super::device_row::ConnectedDeviceRow;
use super::sheet::{Sheet, fact};
use crate::components::ui::{self, Button, ButtonKind, button};
use crate::components::wizard::Icon;
use crate::theme::Palette;
use crate::workspace::WorkspaceHandle;

impl DevicesView {
    pub(super) fn tracker_sheet(
        &self,
        uuid: [u8; 6],
        row: &Entity<ConnectedDeviceRow>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Sheet {
        // The result of a change shows with the buttons that made it.
        let chose = self.notice.as_ref().is_some_and(|notice| notice.chose);
        let notice = self
            .change_notice(Some(uuid), p, cx)
            .map(gpui::IntoElement::into_any_element);
        let (chosen_notice, notice) = if chose {
            (notice, None)
        } else {
            (None, notice)
        };
        let screens = self
            .screen_choice(Some(uuid), Vec::new(), p, cx)
            .map(|choice| {
                ui::card(p)
                    .child(ui::card_title(p, "Screens this tracker uses"))
                    .child(choice)
                    .children(chosen_notice)
            });
        let mut rows: Vec<AnyElement> = self.screen_row(uuid, notice, p, cx).into_iter().collect();

        let changes = ["change-sight-offset", "change-shot-lookback"].map(|id| {
            let change = button(id, "Change", ButtonKind::Secondary, p).small();
            self.zeroes(change, uuid, cx)
        });
        let place = self
            .groups
            .read(cx)
            .place(uuid)
            .map(|group| group.name.clone());
        let zero = button("tracker-zero", "Zero", ButtonKind::Primary, p).icon(Icon::Aim);
        let zero = self.zeroes(zero, uuid, cx);
        row.update(cx, |row, cx| {
            let mut facts = row.facts(p, cx);
            facts.extend(place.map(|place| ("Aiming at", fact(place))));
            if row.has_settings() {
                rows.insert(0, row.name_row(p, cx));
            }
            rows.extend(row.settings(changes, p, cx));
            Sheet {
                facts,
                notices: row.notices(p, cx),
                action: Some(zero),
                below: row.details(screens, p, cx),
                rows,
            }
        })
    }

    /// Which screen or group the tracker aims at. With one, there is nothing to choose.
    fn screen_row(
        &self,
        uuid: [u8; 6],
        notice: Option<AnyElement>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let now = self.groups.read(cx).place(uuid).map(|group| group.id);
        let places = self.screen_buttons("tracker-screen", Some((uuid, now)), p, cx);
        let groups = self.groups.read(cx);
        let error = groups.view(uuid)?.apply_error.clone();
        if places.len() < 2 && error.is_none() {
            return None;
        }
        let only = groups
            .place(uuid)
            .filter(|_| !groups.chosen(uuid).is_empty())
            .map(|place| format!("Uses only {}, chosen in Details.", place.name).into());
        let row = ui::row(p, "Screen", only, ui::choices(p, places));
        let more: Vec<AnyElement> = error
            .map(|error| ui::alert(ui::AlertKind::Warning, p, error).into_any_element())
            .into_iter()
            .chain(notice)
            .collect();
        Some(ui::row_with(row, more).into_any_element())
    }

    /// Lets a button open Zero tracker for one tracker, on a display that it can aim at: the
    /// chosen one if possible.
    pub(super) fn zeroes(&self, button: Button, uuid: [u8; 6], cx: &gpui::App) -> Button {
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let places = workspace.read(cx);
        let aims_at: Vec<DisplayId> = self
            .groups
            .read(cx)
            .place(uuid)
            .into_iter()
            .flat_map(|group| &group.screens)
            .filter_map(|id| places.display_of_screen(*id, cx))
            .map(|(_, display)| display.id)
            .collect();
        let chosen = places.monitors.read(cx).selected_display();
        let display = chosen
            .filter(|chosen| aims_at.contains(chosen))
            .or_else(|| aims_at.first().copied())
            .or(chosen);
        button
            .disabled(display.is_none())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(display) = display {
                    workspace.update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                    crate::views::zero::open(display, cx);
                }
            })
    }
}
