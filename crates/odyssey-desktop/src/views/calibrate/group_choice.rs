//! The screen group a finished calibration goes to.
//!
//! One group is always chosen, so nobody has to answer. Nothing changes until the calibration is
//! saved, and a new group is added only then.

use gpui::component::input::{Input, InputState};
use gpui::{
    App, AppContext as _, Context, Div, Entity, FontWeight, ParentElement as _, Styled as _,
    Subscription, Window, div, px,
};
use odyssey_common::MarkerPower;
use odyssey_hub_common::config::check_group_name;
use odyssey_hub_server_interface::ScreenGroup;
use odyssey_hub_server_interface::place_screen_request::To;

use crate::components::ui::{ButtonKind, button};
use crate::hub::HubHandle;
use crate::screen_groups::{Placement, ScreenGroups, fitting, group_for, has_screen};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::workspace::WorkspaceHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Group(u32),
    New,
}

pub(crate) struct GroupChoice {
    groups: Entity<ScreenGroups>,
    /// What someone chose. Until then, and once that group doesn't fit, a group is chosen for them.
    picked: Option<Pick>,
    name: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl GroupChoice {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let groups = cx.new(|cx| ScreenGroups::new(hub, workspace, cx));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Living room"));
        Self {
            _subscriptions: [
                cx.observe(&groups, |_, _, cx| cx.notify()),
                cx.observe(&name, |_, _, cx| cx.notify()),
            ],
            groups,
            picked: None,
            name,
        }
    }

    /// Lets the next calibration start on its own group.
    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.picked = None;
        cx.notify();
    }

    fn state<'a>(&'a self, screen: u8, power: MarkerPower, cx: &'a App) -> Option<State<'a>> {
        let groups = self.groups.read(cx);
        groups.screens()?;
        Some(State {
            groups: groups.groups(),
            active: groups.tracker().and_then(|reply| reply.active_group),
            picked: self.picked,
            name: self.name.read(cx).value().to_string(),
            screen,
            power,
        })
    }

    /// The existing group that is chosen. `None` for a new one, or before the groups are known.
    pub(crate) fn existing(&self, screen: u8, power: MarkerPower, cx: &App) -> Option<u32> {
        match self.state(screen, power, cx)?.pick() {
            Pick::Group(id) => Some(id),
            Pick::New => None,
        }
    }

    /// The name of the group the screen will be in.
    pub(crate) fn name(&self, screen: u8, power: MarkerPower, cx: &App) -> Option<String> {
        let state = self.state(screen, power, cx)?;
        let name = match state.pick() {
            Pick::Group(id) => state.group(id)?.name.clone(),
            Pick::New => state.name.trim().to_owned(),
        };
        (!name.is_empty()).then_some(name)
    }

    /// What to fix before calibrating.
    pub(crate) fn problem(&self, screen: u8, power: MarkerPower, cx: &App) -> Option<String> {
        self.state(screen, power, cx)?.problem()
    }

    /// What to change once the calibration is saved. `None` when the hub puts the screen in the
    /// right group by itself.
    pub(crate) fn placement(
        &self,
        screen: u8,
        power: MarkerPower,
        cx: &App,
    ) -> Option<(Placement, String)> {
        self.state(screen, power, cx)?.placement()
    }

    /// Every group that has the screen now, whatever its marker power.
    pub(crate) fn groups_with(&self, screen: u8, cx: &App) -> Vec<u32> {
        let groups = self.groups.read(cx).groups().iter();
        groups
            .filter(|group| has_screen(group, screen))
            .map(|group| group.id)
            .collect()
    }

    fn pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        if pick == Pick::New && self.picked != Some(Pick::New) {
            self.name.update(cx, |name, cx| {
                name.set_value("", window, cx);
                name.focus(window, cx);
            });
        }
        self.picked = Some(pick);
        cx.notify();
    }
}

/// The choice for one screen, apart from where it is shown.
struct State<'a> {
    groups: &'a [ScreenGroup],
    /// The group the tracker chosen in Setup follows.
    active: Option<u32>,
    picked: Option<Pick>,
    name: String,
    screen: u8,
    power: MarkerPower,
}

impl State<'_> {
    fn group(&self, id: u32) -> Option<&ScreenGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    fn pick(&self) -> Pick {
        let fits = |id| fitting(self.groups, self.power).any(|group| group.id == id);
        match self.picked {
            Some(Pick::New) => Pick::New,
            Some(Pick::Group(id)) if fits(id) => Pick::Group(id),
            _ => group_for(self.groups, self.active, self.screen, self.power)
                .map_or(Pick::New, |group| Pick::Group(group.id)),
        }
    }

    /// The group the screen leaves when it goes to another one.
    fn home(&self) -> Option<&ScreenGroup> {
        group_for(self.groups, self.active, self.screen, self.power)
            .filter(|group| has_screen(group, self.screen))
    }

    /// Nobody asked for a new group, but none fits. The hub then adds one and names it.
    fn named_by_hub(&self) -> bool {
        self.picked != Some(Pick::New) && self.name.trim().is_empty()
    }

    fn problem(&self) -> Option<String> {
        if self.pick() != Pick::New || self.named_by_hub() {
            return None;
        }
        let names = self.groups.iter().map(|group| group.name.as_str());
        check_group_name(&self.name, names)
            .err()
            .map(|error| error.to_string())
    }

    fn placement(&self) -> Option<(Placement, String)> {
        let (to, name) = match self.pick() {
            Pick::New if self.named_by_hub() => return None,
            Pick::New => {
                let name = self.name.trim().to_owned();
                (To::NewGroup(name.clone()), name)
            }
            Pick::Group(id) => {
                let group = self.group(id)?;
                if has_screen(group, self.screen) {
                    return None;
                }
                (To::Group(id), group.name.clone())
            }
        };
        let placement = Placement {
            screen: self.screen,
            power: self.power,
            from: self.home().map(|group| group.id),
            to: Some(to),
        };
        Some((placement, name))
    }

    /// What saving does to the groups, and whether the tracker then uses the screen.
    fn note(&self) -> String {
        let screen = screen_label(self.screen);
        let pick = self.pick();
        let home = self.home().map(|group| &group.name);
        let mut note = match pick {
            Pick::New if self.named_by_hub() => format!(
                "No group has this marker power yet. Saving adds one for {screen}. You can leave the name empty."
            ),
            Pick::New => match home {
                Some(home) => {
                    format!("Saving adds this group and moves {screen} there from {home}.")
                }
                None => format!("Saving adds this group and puts {screen} in it."),
            },
            Pick::Group(id) => {
                let Some(group) = self.group(id) else {
                    return String::new();
                };
                match home {
                    _ if has_screen(group, self.screen) => {
                        format!("{screen} is in {} now.", group.name)
                    }
                    Some(home) => format!("Saving moves {screen} from {home} to {}.", group.name),
                    None => format!("Saving puts {screen} in {}.", group.name),
                }
            }
        };
        if let Some(follows) = self.active.and_then(|id| self.group(id))
            && pick != Pick::Group(follows.id)
            // Without a screen left in its group, a tracker goes to another group by itself.
            && follows.screen_ids.iter().any(|id| *id != u32::from(self.screen))
        {
            note = format!(
                "{note} The tracker chosen in Setup follows {}, so it uses {screen} only after you switch its group.",
                follows.name
            );
        }
        note
    }
}

/// The groups with this marker power and **New group**, with a note on what saving does.
pub(crate) fn group_choice(
    choice: &Entity<GroupChoice>,
    screen: u8,
    power: MarkerPower,
    p: &Palette,
    cx: &App,
) -> Div {
    let title = div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg_strong)
        .child("Screen group");
    let muted = |text: String| div().text_sm().text_color(p.fg_muted).child(text);
    let body = div().flex().flex_col().gap_2().child(title);
    let Some(state) = choice.read(cx).state(screen, power, cx) else {
        return body.child(muted("Loading groups…".into()));
    };
    let pick = state.pick();
    let pill = |which: Pick, label: String| {
        let (id, choice) = (
            match which {
                Pick::Group(id) => ("calibration-group", id as usize),
                Pick::New => ("calibration-group-new", 0),
            },
            choice.clone(),
        );
        let kind = if which == pick {
            ButtonKind::Selected
        } else {
            ButtonKind::Secondary
        };
        button(id, label, kind, p)
            .small()
            .on_click(move |_, window, cx| {
                choice.update(cx, |choice, cx| choice.pick(which, window, cx));
            })
    };
    let groups = fitting(state.groups, power)
        .map(|group| pill(Pick::Group(group.id), group.name.clone()))
        .chain([pill(Pick::New, "New group".into())]);
    let message = match state.problem() {
        // Nothing is wrong yet while the name is still to be typed.
        Some(problem) if state.name.trim().is_empty() => muted(problem),
        Some(problem) => div().text_sm().text_color(p.danger_ink).child(problem),
        None => muted(state.note()),
    };
    body.child(div().flex().flex_wrap().gap_2().children(groups))
        .children((pick == Pick::New).then(|| {
            div()
                .w_full()
                .max_w(px(320.))
                .child(Input::new(&choice.read(cx).name))
        }))
        .child(message)
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::MarkerPower as Wire;

    use super::*;

    fn group(id: u32, name: &str, power: Wire, screens: &[u32]) -> ScreenGroup {
        ScreenGroup {
            id,
            name: name.into(),
            power: power.into(),
            screen_ids: screens.to_vec(),
            ..ScreenGroup::default()
        }
    }

    fn state(groups: &[ScreenGroup], screen: u8, picked: Option<Pick>) -> State<'_> {
        State {
            groups,
            active: Some(4),
            picked,
            name: String::new(),
            screen,
            power: MarkerPower::Low,
        }
    }

    #[test]
    fn a_calibration_changes_groups_only_when_another_one_is_chosen() {
        let groups = [
            group(3, "Bay 1", Wire::Low, &[0]),
            group(4, "Bay 2", Wire::Low, &[1]),
            group(5, "Range", Wire::High, &[2]),
        ];
        let placed = |state: &State<'_>| {
            state
                .placement()
                .map(|(placement, name)| (placement.from, placement.to.unwrap(), name))
        };

        // Recalibrating leaves the screen where it is.
        let same = state(&groups, 0, None);
        assert_eq!((same.pick(), placed(&same)), (Pick::Group(3), None));
        assert_eq!(
            same.note(),
            "Screen 1 is in Bay 1 now. The tracker chosen in Setup follows Bay 2, so it uses Screen 1 only after you switch its group."
        );

        // A new screen goes where the tracker looks.
        let new = state(&groups, 7, None);
        assert_eq!(placed(&new), Some((None, To::Group(4), "Bay 2".into())));
        assert_eq!(new.note(), "Saving puts Screen 8 in Bay 2.");

        let moved = state(&groups, 0, Some(Pick::Group(4)));
        assert_eq!(
            placed(&moved),
            Some((Some(3), To::Group(4), "Bay 2".into()))
        );
        assert_eq!(moved.note(), "Saving moves Screen 1 from Bay 1 to Bay 2.");

        // Its group loses its only screen, so the tracker doesn't stay there.
        let last = state(&groups, 1, Some(Pick::Group(3)));
        assert_eq!(last.note(), "Saving moves Screen 2 from Bay 2 to Bay 1.");

        // A group with other markers doesn't fit any more.
        let other = state(&groups, 7, Some(Pick::Group(5)));
        assert_eq!(other.pick(), Pick::Group(4));
    }

    #[test]
    fn a_new_group_needs_a_free_name_only_when_someone_asks_for_it() {
        let groups = [group(3, "Bay 1", Wire::High, &[0])];
        let mut none_fits = state(&groups, 0, None);
        assert_eq!(none_fits.pick(), Pick::New);
        assert_eq!((none_fits.problem(), none_fits.placement()), (None, None));
        none_fits.name = "Bay 2".into();
        assert!(none_fits.placement().is_some());

        let mut asked = state(&groups, 0, Some(Pick::New));
        assert!(asked.problem().is_some());
        asked.name = "BAY 1".into();
        assert!(asked.problem().is_some());
        asked.name = " Bay 2 ".into();
        assert_eq!(asked.problem(), None);
        let (placement, name) = asked.placement().unwrap();
        assert_eq!(placement.to, Some(To::NewGroup("Bay 2".into())));
        assert_eq!((placement.from, name.as_str()), (None, "Bay 2"));
    }
}
