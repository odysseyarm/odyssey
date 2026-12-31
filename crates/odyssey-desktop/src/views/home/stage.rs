//! The next step in large: what it is, why, and one button.

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Styled as _, div, linear_color_stop, linear_gradient, px, relative,
};
use nalgebra::Vector2;
use odyssey_common::ScreenId;
use odyssey_hub_common::device::{Availability, Device};
use odyssey_hub_common::screens::CalibratedScreen;

use super::next_step::{Calibration, Now, Step, TrackerStatus, next_step};
use super::tiles::TILE_HEIGHT;
use super::{Changing, HomeEvent, HomeView};
use crate::components::art::{self, picture};
use crate::components::screen_picker::{MonitorInfo, display_diagram};
use crate::components::screen_picture::{Markers, screen_picture};
use crate::components::ui::{self, AlertKind, Button, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::moves::{is_elsewhere, move_card};
use crate::workspace::{Alignment, Unlinked};

/// The window height that the rest of the page takes: its title, the tiles and the space between.
const REST: f32 = 128.0 + TILE_HEIGHT;
const MIN_HEIGHT: f32 = 330.0;
const MAX_HEIGHT: f32 = 600.0;
/// The widest and tallest the drawing of several displays gets.
const DISPLAYS_SIZE: [f64; 2] = [500.0, 300.0];

/// A television with a marker above and below its middle and near each corner.
fn example_screen() -> CalibratedScreen {
    CalibratedScreen {
        markers: [0.0, 1.0]
            .into_iter()
            .flat_map(|y| [0.17, 0.5, 0.83].map(|x| Vector2::new(x, y)))
            .collect(),
        width_m: 1.6,
        height_m: 0.9,
        ..CalibratedScreen::default()
    }
}

impl HomeView {
    /// The screen that the chosen display is linked to.
    pub(super) fn screen(&self, cx: &Context<Self>) -> Option<ScreenId> {
        let display = self.selection.read(cx).selected_display()?;
        self.workspace.read(cx).calibrations.get(&display).copied()
    }

    /// The chosen tracker, while it is connected.
    pub(super) fn tracker<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Device> {
        let uuid = self.workspace.read(cx).selected_device?;
        let hub = self.hub.read(cx);
        hub.devices.iter().find(|device| device.uuid == uuid)
    }

    pub(super) fn tracker_status(&self, cx: &Context<Self>) -> Option<TrackerStatus> {
        self.workspace.read(cx).selected_device?;
        let hub_connected = self.hub.read(cx).service.is_some();
        Some(TrackerStatus::of(self.tracker(cx), hub_connected))
    }

    fn calibration(&self, cx: &Context<Self>) -> Option<Calibration> {
        let monitor = self.selection.read(cx).selected_monitor()?;
        let workspace = self.workspace.read(cx);
        Some(if workspace.calibration_loading {
            Calibration::Loading
        } else if workspace.calibration_error.is_some() {
            Calibration::NeedsAnswer
        } else if workspace.calibrations.contains_key(&monitor.id) {
            Calibration::Done
        } else if matches!(workspace.unlinked(monitor, cx), Unlinked::New) {
            Calibration::Missing
        } else {
            Calibration::NeedsAnswer
        })
    }

    pub(super) fn next_step(&self, cx: &Context<Self>) -> Step {
        let groups = self.screen_groups.read(cx);
        next_step(Now {
            calibration: self.calibration(cx),
            tracker: self.tracker_status(cx),
            any_tracker: !self.hub.read(cx).devices.is_empty(),
            cannot_zero: self
                .tracker(cx)
                .is_some_and(|device| device.availability.alignment == Availability::Unavailable),
            elsewhere: self
                .screen(cx)
                .is_some_and(|screen| is_elsewhere(groups, screen)),
        })
    }

    /// What fills most of the page: the next step, or the card of what someone is changing.
    pub(super) fn stage(
        &self,
        step: Step,
        window: Pixels,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let done = |cx: &mut Context<Self>| {
            div().flex().child(
                button("change-done", "Done", ButtonKind::Secondary, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.changing = None;
                        cx.notify();
                    },
                )),
            )
        };
        let card = match (self.changing, step) {
            (Some(Changing::Display) | None, Step::ChooseDisplay) => self.display_card(p, cx),
            (Some(Changing::Tracker) | None, Step::ChooseTracker) => self.tracker_card(p, cx),
            (Some(Changing::Display), _) => self.display_card(p, cx).child(done(cx)),
            (Some(Changing::Tracker), _) => self.tracker_card(p, cx).child(done(cx)),
            (None, step) => {
                let step = self.step(step, window, p, cx);
                let notices = self.notices(p, cx);
                return div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(notices)
                    .child(step)
                    .into_any_element();
            }
        };
        card.into_any_element()
    }

    /// What a change did, and a zero that would get lost.
    fn notices(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<Div> {
        let mut notices = Vec::new();
        let groups = self.screen_groups.read(cx);
        if let Some(screen) = self.screen(cx)
            && !is_elsewhere(groups, screen)
        {
            let here = format!("this display ({})", screen_label(screen));
            notices.extend(move_card(
                "Your tracker's screen",
                &self.screen_groups,
                screen,
                &here,
                p,
                cx,
            ));
        }
        if let Some(uuid) = crate::views::zero::left_unsaved(cx) {
            let label = self.hub.read(cx).name_of(uuid);
            let display = self.selection.read(cx).selected_display();
            notices.push(
                ui::card(p)
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(div().flex_1().min_w(px(260.0)).child(ui::alert(
                        AlertKind::Warning,
                        p,
                        format!(
                            "The zero of {label} isn't saved. Odyssey forgets the change when you close the app."
                        ),
                    )))
                    .child(
                        button("zero-return", "Go back", ButtonKind::Secondary, p)
                            .disabled(display.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.workspace
                                    .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                                this.zero(cx);
                            })),
                    ),
            );
        }
        notices
    }

    /// Opens Zero tracker on the chosen display.
    fn zero(&self, cx: &mut Context<Self>) {
        if let Some(monitor) = self.selection.read(cx).selected_display() {
            crate::views::zero::open(monitor, cx);
        }
    }

    fn step(&self, step: Step, window: Pixels, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let main = |id: &'static str, label: &'static str| {
            button(id, label, ButtonKind::Primary, p).large()
        };
        let tracker = self.workspace.read(cx).selected_device;
        let screen = self.screen(cx);
        let (title, text, buttons): (String, String, Vec<Button>) = match step {
            Step::ChooseDisplay | Step::ChooseTracker => return div().into_any_element(),
            Step::Wait => ("Starting Odyssey…".into(), String::new(), Vec::new()),
            Step::Calibrate => (
                "Calibrate your screen".into(),
                "Odyssey measures where the markers are, so your trackers know where they aim. Use your phone or a depth camera.".into(),
                vec![
                    main("open-automatic-calibration", "Calibrate").on_click(|_, _, cx| {
                        crate::views::calibrate::automatic::open(None, cx);
                    }),
                ],
            ),
            Step::ConnectTracker => (
                "Connect a tracker".into(),
                "Plug it into this computer with its USB cable, or pair it with a dongle to use it without one.".into(),
                self.pairing_offer
                    .read(cx)
                    .card()
                    .is_none()
                    .then(|| {
                        main("pair-tracker", "Pair tracker")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Pairing)))
                    })
                    .into_iter()
                    .collect(),
            ),
            Step::FixTracker(status) => {
                let name = tracker.map_or_default(|uuid| self.hub.read(cx).name_of(uuid));
                let (title, text) = match status {
                    TrackerStatus::Offline => (
                        format!("Turn on {}", name.replacen("Your", "your", 1)),
                        "It's offline. Turn it on or plug it in, or choose another tracker.",
                    ),
                    TrackerStatus::NoEvents => (
                        format!("{name} sends no aim data"),
                        "Turn it off, then turn it on again. If that doesn't help, open its settings.",
                    ),
                    TrackerStatus::DongleOutdated => (
                        "Update the dongle".into(),
                        "Your tracker connects through it, and its firmware is too old for this version of Odyssey.",
                    ),
                    TrackerStatus::Refused => (
                        format!("Odyssey can't connect to {name}"),
                        "Its settings say what to do.",
                    ),
                    _ => (
                        format!("Update {name}"),
                        "This version of Odyssey can't aim with its firmware.",
                    ),
                };
                let open = match status {
                    TrackerStatus::Offline => None,
                    TrackerStatus::DongleOutdated => Some(
                        main("open-devices", "Open Devices")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Devices))),
                    ),
                    _ => tracker.map(|uuid| {
                        main("open-tracker", "Open tracker").on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Tracker(uuid))),
                        )
                    }),
                };
                (title, text.into(), open.into_iter().collect())
            }
            Step::MoveTracker => {
                let Some(screen) = screen else {
                    return div().into_any_element();
                };
                let here = format!("this display ({})", screen_label(screen));
                let displays = self.displays(cx).map(|displays| {
                    ui::card(p).items_center().child(displays)
                });
                return div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(move_card("Move your tracker", &self.screen_groups, screen, &here, p, cx))
                    .children(displays)
                    .into_any_element();
            }
            Step::Ready => {
                let workspace = self.workspace.read(cx);
                let saved = tracker.is_some_and(|uuid| workspace.alignment(uuid) == Alignment::Saved);
                let text = if saved {
                    "The zero is saved. Zero again whenever the tracker was moved or your shots land off target."
                } else {
                    "Aim at the target and shoot, so the point on the screen matches your sights. Do this whenever the tracker was moved or your shots land off target."
                };
                (
                    "Zero your tracker".into(),
                    text.into(),
                    vec![
                        main("zero", "Zero tracker")
                            .on_click(cx.listener(|this, _, _, cx| this.zero(cx))),
                        button("open-games", "Open Games", ButtonKind::Secondary, p)
                            .large()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Games))),
                    ],
                )
            }
        };
        let drawing = match step {
            Step::ConnectTracker | Step::FixTracker(_) => {
                let off = step == Step::FixTracker(TrackerStatus::Offline);
                picture(art::Device::Tracker, 380.0)
                    .dimmed(off)
                    .into_any_element()
            }
            _ if let Some(displays) = self.displays(cx) => displays.into_any_element(),
            _ => {
                let aim = step == Step::Ready;
                let reticle = div().children(aim.then(|| icon(Icon::Aim, 88.0, p.accent)));
                let screen = self.drawn_screen(screen, cx);
                div()
                    .w_full()
                    .max_w(px(500.0))
                    .child(screen_picture(&screen, reticle, &Markers::Seen(true), p))
                    .into_any_element()
            }
        };
        let height = (f32::from(window) - REST).clamp(MIN_HEIGHT, MAX_HEIGHT);
        ui::card(p)
            .p_0()
            .flex_row()
            .items_center()
            .min_h(px(height))
            // The light behind the picture, so black devices stand out.
            .bg(linear_gradient(
                90.0,
                linear_color_stop(p.surface, 0.35),
                linear_color_stop(p.control, 1.0),
            ))
            .child(words(title.into(), text.into(), buttons, p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_8()
                    .flex()
                    .justify_center()
                    .child(drawing),
            )
            .into_any_element()
    }

    /// The displays to choose from, or `None` when there is only one.
    fn displays(&self, cx: &Context<Self>) -> Option<Div> {
        if self.selection.read(cx).monitors().len() < 2 {
            return None;
        }
        let calibrations = &self.workspace.read(cx).calibrations;
        let note = |monitor: &MonitorInfo| {
            let screen = calibrations.get(&monitor.id);
            screen.map_or_else(
                || "Not calibrated".to_owned(),
                |screen| screen_label(*screen),
            )
        };
        display_diagram(&self.selection, DISPLAYS_SIZE, Some(&note), cx)
    }

    /// The screen as it was calibrated, or an example of one.
    pub(super) fn drawn_screen(
        &self,
        screen: Option<ScreenId>,
        cx: &Context<Self>,
    ) -> CalibratedScreen {
        let list = self.hub.read(cx).screens.as_ref();
        let known = list
            .into_iter()
            .flat_map(|list| &list.screens)
            .find(|known| Some(known.id) == screen);
        known.cloned().unwrap_or_else(example_screen)
    }
}

fn words(title: SharedString, text: SharedString, buttons: Vec<Button>, p: &Palette) -> Div {
    div()
        .w(px(400.0))
        .flex_none()
        .pl_9()
        .pr_4()
        .py_6()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_size(px(34.0))
                .line_height(relative(1.15))
                .font_weight(FontWeight::BOLD)
                .text_color(p.fg_strong)
                .child(title),
        )
        .child(div().text_base().text_color(p.fg_muted).child(text))
        .child(div().flex().flex_wrap().gap_3().pt_3().children(buttons))
}
