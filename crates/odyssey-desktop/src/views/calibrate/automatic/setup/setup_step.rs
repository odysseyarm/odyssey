//! The Setup page: the kind chooser, screen, camera and size sections, and the camera SDK rows.

use chrono::Local;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, FontWeight, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div,
};

use super::camera_picker::camera_picker;
use super::kind_chooser::kind_chooser;
use super::method_chooser::{method_chooser, no_network_note};
use super::size_box::SizeBox;
use super::size_section::size_section;
use super::spots_chooser::spots_chooser;
use crate::components::marker_power::marker_power_choice;
use crate::components::screen_picker::ScreenPicker;
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card};
use crate::theme::{Palette, palette};
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::reference_helper::ReferenceHelper;
use crate::views::calibrate::automatic::scale_board_info::ScaleBoardInfo;
use crate::views::calibrate::automatic::screens::{SAVING_REPLACES, date_label, screen_label};
use crate::views::calibrate::automatic::sdk_download::{
    DownloadSdk, DownloadedSdkRow, SdkVersionNote,
};
use crate::views::calibrate::automatic::ui::{act, amber_alert, heading, plain_details, step_page};
use crate::views::calibrate::automatic::wizard::Wizard;
use crate::views::calibrate::screen_number_picker::screen_number_picker;

/// Open/closed state of the collapsible parts of the page.
struct Opens {
    camera: Entity<bool>,
    size: Entity<bool>,
    scale_board: Entity<bool>,
}

pub(in crate::views::calibrate::automatic) struct SetupStep {
    wizard: Entity<Wizard>,
    screen_picker: Entity<ScreenPicker>,
    size_box: Entity<SizeBox>,
    helper: Entity<ReferenceHelper>,
    scale_board: Entity<ScaleBoardInfo>,
    sdk_note: Entity<SdkVersionNote>,
    sdk_row: Entity<DownloadedSdkRow>,
    sdk_download: Entity<DownloadSdk>,
    method_focus: [FocusHandle; 2],
    kind_focus: [FocusHandle; 2],
    spots_focus: [FocusHandle; 2],
    opens: Opens,
    _subscriptions: Vec<Subscription>,
}

impl SetupStep {
    pub(in crate::views::calibrate::automatic) fn new(
        wizard: Entity<Wizard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let monitors = wizard.read(cx).monitors.clone();
        Self {
            screen_picker: cx
                .new(|cx| ScreenPicker::new(monitors, |p| heading(p, "4. Which display?"), cx)),
            size_box: cx.new(|cx| SizeBox::new(wizard.clone(), window, cx)),
            helper: cx.new(|cx| ReferenceHelper::new(wizard.clone(), cx)),
            scale_board: cx.new(ScaleBoardInfo::new),
            sdk_note: cx.new(|cx| SdkVersionNote::new(wizard.clone(), cx)),
            sdk_row: cx.new(|cx| DownloadedSdkRow::new(wizard.clone(), cx)),
            sdk_download: cx.new(|cx| DownloadSdk::new(wizard.clone(), cx)),
            method_focus: [cx.focus_handle(), cx.focus_handle()],
            kind_focus: [cx.focus_handle(), cx.focus_handle()],
            spots_focus: [cx.focus_handle(), cx.focus_handle()],
            opens: Opens {
                camera: cx.new(|_| false),
                size: cx.new(|_| false),
                scale_board: cx.new(|_| false),
            },
            _subscriptions: vec![cx.observe(&wizard, |_, _, cx| cx.notify())],
            wizard,
        }
    }

    fn section(p: &Palette, title: impl Into<gpui::SharedString>, gap: bool) -> gpui::Div {
        let section = card(p);
        let section = if gap {
            section.gap_4()
        } else {
            section.gap_3()
        };
        section.child(heading(p, title))
    }
}

/// What saving over the chosen screen means, when it already has a calibration.
fn replace_note(state: &Wizard, cx: &App) -> Option<String> {
    let id = state.screen_id();
    let label = screen_label(id);
    let history = state.workspace.read(cx).corrections.get(&id);
    let note = if let Some(newest) = history.and_then(|history| history.first()) {
        let how = if newest.is_recalibration() {
            "recalibrated"
        } else {
            "updated automatically"
        };
        format!(
            "{label} was {how} on {}.",
            date_label(newest.at_unix_ms, &Local)
        )
    } else {
        format!("{label} already has a calibration.")
    };
    state
        .replaces(cx)
        .then(|| format!("{note} {SAVING_REPLACES}"))
}

/// Asks whether to go on, because the calibration that is there may be a technician's.
fn already_calibrated(p: &Palette, wizard: &Entity<Wizard>, state: &Wizard) -> AnyElement {
    let screen = screen_label(state.screen_id());
    alert(
        AlertKind::Warning,
        p,
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .text_base()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{screen} is already calibrated")),
            )
            .child("If a technician calibrated it, keep it. Recalibrate only if you're having trouble aiming, or if the screen or a marker has moved.")
            .child(
                button("keep-calibration", "Keep calibration", ButtonKind::Secondary, p)
                    .on_click(act(wizard, |_, cx| Wizard::exit(cx))),
            ),
    )
    .into_any_element()
}

impl Render for SetupStep {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let wizard = self.wizard.clone();
        let state = wizard.read(cx);
        let can_continue = state.can_continue();

        let method = state.method();

        let size_title = match (method, state.kind()) {
            (Method::Phone, DisplayKind::Flat) => "5. How big is the screen?",
            (Method::Phone, DisplayKind::Projector) => "5. How big is the picture?",
            (Method::DepthCamera, DisplayKind::Flat) => "6. How big is the screen?",
            (Method::DepthCamera, DisplayKind::Projector) => {
                "6. How big is the picture? (optional)"
            }
        };

        let mut content: Vec<AnyElement> = state
            .notes
            .iter()
            .map(|note| amber_alert(p, note.clone()))
            .collect();
        if state.replaces(cx) {
            content.push(already_calibrated(p, &wizard, state));
        }
        content.push(
            Self::section(p, "1. How do you want to calibrate?", true)
                .child(method_chooser(p, &wizard, &self.method_focus, cx))
                .children(
                    (method == Method::Phone)
                        .then(|| no_network_note(p, &wizard, cx))
                        .flatten(),
                )
                .into_any_element(),
        );
        content.push(
            Self::section(p, "2. What are you calibrating?", true)
                .child(kind_chooser(p, &wizard, &self.kind_focus, cx))
                .into_any_element(),
        );
        content.push(
            Self::section(p, "3. How are the markers powered?", true)
                .child(marker_power_choice(p, state.marker_power(cx), {
                    let wizard = wizard.clone();
                    move |power, cx| wizard.update(cx, |w, cx| w.set_marker_power(power, cx))
                }))
                .into_any_element(),
        );
        content.push(
            card(p)
                .gap_4()
                .child(self.screen_picker.clone())
                .child(screen_number_picker(
                    p,
                    state.screen_id(),
                    state.workspace.read(cx).existing_screens,
                    replace_note(state, cx).map(Into::into),
                    {
                        let wizard = wizard.clone();
                        move |id, cx| {
                            wizard.update(cx, |w, cx| {
                                w.screen_choice = Some(id);
                                cx.notify();
                            });
                        }
                    },
                ))
                .into_any_element(),
        );
        if method == Method::DepthCamera {
            content.push(
                Self::section(p, "5. Which camera?", false)
                    .child(camera_picker(
                        p,
                        &wizard,
                        &self.sdk_download,
                        &self.opens.camera,
                        cx,
                    ))
                    .child(self.sdk_note.clone())
                    .child(self.sdk_row.clone())
                    .into_any_element(),
            );
        }
        content.push(
            Self::section(p, size_title, false)
                .child(size_section(
                    p,
                    &wizard,
                    &self.size_box,
                    &self.opens.size,
                    cx,
                ))
                .child(self.helper.clone())
                .children((method == Method::DepthCamera).then(|| {
                    plain_details(
                        "scale-board",
                        p,
                        "Scale board (optional)",
                        vec![
                            div()
                                .child("The scale board doesn't change your calibration.")
                                .into_any_element(),
                            self.scale_board.clone().into_any_element(),
                        ],
                        &self.opens.scale_board,
                        cx,
                    )
                }))
                .into_any_element(),
        );
        // A projector always needs three, because one spot can't show the screen's waves.
        if method == Method::DepthCamera && state.kind() == DisplayKind::Flat {
            content.push(
                Self::section(p, "7. How many spots do you want to measure from?", true)
                    .child(spots_chooser(p, &wizard, &self.spots_focus, cx))
                    .into_any_element(),
            );
        }

        step_page(
            p,
            "Calibrate a screen",
            Some("Answer each question, then select Next.".into()),
            content,
            vec![
                div().into_any_element(),
                button("continue", "Next", ButtonKind::Primary, p)
                    .disabled(!can_continue)
                    .on_click(act(&wizard, move |w, cx| match method {
                        Method::Phone => w.begin_phone(cx),
                        Method::DepthCamera => w.begin_position(cx),
                    }))
                    .into_any_element(),
            ],
        )
    }
}
