//! Which screens a tracker uses: all that Odyssey puts together, or only the ones someone chose.

use gpui::component::Disableable as _;
use gpui::component::checkbox::Checkbox;
use gpui::{Context, Div, ParentElement as _, SharedString, Styled as _, div};
use odyssey_common::ScreenId;
use odyssey_hub_common::config::screens_label;

use super::DevicesView;
use super::changes::Change;
use crate::components::ui::{Button, ButtonKind, button};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

/// Screens that are ticked but not in use yet.
pub(super) struct Draft {
    /// The tracker they are for. `None` for the ticked trackers.
    from: Option<[u8; 6]>,
    screens: Vec<ScreenId>,
}

impl DevicesView {
    /// **Automatic** or **Choose**, with a line for each screen to choose from. `one` is the tracker
    /// it is for, or `None` for the ticked trackers. `places` are the groups to move to, and take
    /// the place of **Automatic**. With one screen, there is nothing to choose.
    pub(super) fn screen_choice(
        &self,
        one: Option<[u8; 6]>,
        places: Vec<Button>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        let groups = self.groups.read(cx);
        let screens: Vec<ScreenId> = groups.screens()?.into_iter().map(|(id, _)| id).collect();
        if screens.len() < 2 {
            return None;
        }
        let uuids = self.targets(one);
        let mut saved = uuids.iter().map(|uuid| groups.chosen(*uuid));
        // What several trackers have only shows when it is the same.
        let first = saved.next()?;
        let saved = saved.all(|other| other == first).then_some(first);
        let current = one.and_then(|uuid| groups.place(uuid));
        let draft = self.draft.as_ref().filter(|draft| draft.from == one);
        let picked = draft
            .map(|draft| &*draft.screens)
            .or(saved.filter(|saved| !saved.is_empty()));
        // Choosing starts with what one tracker uses now.
        let start: Vec<ScreenId> = saved
            .filter(|saved| !saved.is_empty())
            .or_else(|| current.map(|group| &*group.screens))
            .unwrap_or_default()
            .to_vec();
        let kind = |selected| {
            if selected {
                ButtonKind::Selected
            } else {
                ButtonKind::Secondary
            }
        };
        let automatic = places.is_empty().then(|| {
            button(
                "screens-automatic",
                "Automatic",
                kind(picked.is_none() && saved.is_some()),
                p,
            )
            .small()
            .disabled(self.changing)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft = None;
                let uuids = this.targets(one);
                this.change(Change::Screens(Vec::new()), uuids, one, cx);
                cx.notify();
            }))
        });
        let choose = button("screens-choose", "Choose", kind(picked.is_some()), p)
            .small()
            .disabled(self.changing)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft = Some(Draft {
                    from: one,
                    screens: start.clone(),
                });
                cx.notify();
            }));
        let modes = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(places)
            .children(automatic)
            .child(choose);
        let Some(picked) = picked else {
            let now = current.map(|group| format!("Uses {}.", group.name));
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(modes)
                    .children(now.map(|now| div().text_xs().text_color(p.fg_muted).child(now))),
            );
        };
        let rows: Vec<Div> = screens
            .iter()
            .map(|id| {
                let ticked = picked.contains(id);
                let refusal = (!ticked).then(|| groups.refusal(*id, picked)).flatten();
                self.screen_tick(*id, one, picked, refusal, p, cx)
            })
            .collect();
        let unsaved = draft.is_some() && saved != Some(picked);
        let apply = unsaved.then(|| {
            let label = if picked.is_empty() {
                "Choose at least one screen".to_owned()
            } else {
                format!("Use {}", screens_label(picked))
            };
            let chosen = picked.to_vec();
            div().flex().child(
                button("screens-use", label, ButtonKind::Primary, p)
                    .small()
                    .disabled(self.changing || picked.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft = None;
                        let uuids = this.targets(one);
                        this.change(Change::Screens(chosen.clone()), uuids, one, cx);
                    })),
            )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(modes)
                .child(div().flex().flex_col().gap_1().children(rows))
                .children(apply),
        )
    }

    /// About how tall the ticks for several trackers are.
    pub(super) fn bulk_ticks_height(&self, cx: &Context<'_, Self>) -> f32 {
        let screens = self.groups.read(cx).screens().map_or(0, |all| all.len());
        let choosing = self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.from.is_none());
        if choosing {
            28. * screens as f32 + 36.
        } else {
            0.
        }
    }

    fn targets(&self, one: Option<[u8; 6]>) -> Vec<[u8; 6]> {
        one.map_or_else(|| self.ticked.iter().copied().collect(), |uuid| vec![uuid])
    }

    /// A screen to tick, or why it can't be used with the ticked ones.
    fn screen_tick(
        &self,
        id: ScreenId,
        one: Option<[u8; 6]>,
        picked: &[ScreenId],
        refusal: Option<String>,
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> Div {
        let picked = picked.to_vec();
        let tick = Checkbox::new(SharedString::from(format!("use-screen-{}", id.get())))
            .label(screen_label(id))
            .checked(picked.contains(&id))
            .disabled(self.changing || refusal.is_some())
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                let mut screens = picked.clone();
                screens.retain(|screen| *screen != id);
                if *checked {
                    screens.push(id);
                    screens.sort_unstable();
                }
                this.draft = Some(Draft { from: one, screens });
                cx.notify();
            }));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_sm()
            .child(tick)
            .children(refusal.map(|why| div().text_xs().text_color(p.fg_muted).child(why)))
    }
}
