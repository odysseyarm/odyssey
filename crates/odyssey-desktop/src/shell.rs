//! The main window: sidebar, current page, and the app-wide services that live
//! as long as it does (hub server, UI-state writer). Closing it quits Odyssey.

use std::sync::Arc;

use gpui::base::FocusTrapElement as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Image, ImageFormat,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled, Subscription, Task, TestSupportExt as _, Window,
    WindowOptions, div, img, px, size,
};
use odyssey_hub_common::config::{self, ConfigFile, UnreadableConfig};
use odyssey_hub_server::HubService;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::scroll::scroll_area;
use crate::components::ui::{self, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::games::Games;
use crate::hub::{Hub, HubHandle, MarkerUpdate};
use crate::server_status::{ServerExit, ShellMessage, handle_server_status};
use crate::theme::{self, PALETTE, Palette, RADIUS_SM};
use crate::ui_state::UiStateWriter;
use crate::unreadable_settings::UnreadableSettings;
use crate::views::calibrate::automatic::CalibrateAutomaticView;
use crate::views::calibrate::automatic::wizard::{Stage, Wizard};
use crate::workspace::{Workspace, WorkspaceHandle};
use crate::{attention, cli, runtime, title_bar, views};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Home,
    Screens,
    Devices,
    Games,
    Settings,
}

impl Page {
    /// Every page in the menu, in order. The last one is at the bottom.
    const ALL: [(&'static str, Icon, Self); 5] = [
        ("Home", Icon::Home, Self::Home),
        ("Screens", Icon::Screen, Self::Screens),
        ("Devices", Icon::Tracker, Self::Devices),
        ("Games", Icon::Game, Self::Games),
        ("Settings", Icon::Settings, Self::Settings),
    ];
}

const MENU_WIDTH: f32 = 80.0;

const LOGO_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/images/logo.png"
));

/// A part of a page that another page links to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Devices(views::DevicesLink),
    /// USB diagnostics in Settings.
    UsbDiagnostics,
}

/// Where the user wants to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    Page(Page),
    /// Out of Odyssey.
    Quit,
}

/// What the shell asks before it goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Question {
    /// Leave the calibration? It isn't saved, or is being saved right now.
    Leave(Goal),
    /// Quit, although the user loses these things?
    Quit(Vec<String>),
}

/// What the user loses by quitting now.
fn lost_by_quitting(cx: &App) -> Vec<String> {
    let hub = cx.global::<HubHandle>().0.read(cx);
    let mut lost = Vec::new();
    let tracking = hub.devices.iter().any(|device| device.events_connected);
    if tracking
        && hub
            .service
            .as_ref()
            .is_some_and(HubService::is_used_by_apps)
    {
        lost.push(Games::playing(cx).map_or_else(
            || "A game or another app is using your tracker. If you quit, the tracker stops working there.".to_owned(),
            |game| format!("{game} is using your tracker. If you quit, the tracker stops working in the game."),
        ));
    }
    let (trackers, dongle) = FirmwareUpdateManager::running(cx);
    let marker_board = hub.marker_update.as_ref().and_then(MarkerUpdate::running);
    let updating = (trackers.into_iter().map(|uuid| hub.name_of(uuid)))
        .chain(dongle.then(|| "Your dongle".to_owned()))
        .chain(marker_board.map(|_| "Your marker board".to_owned()));
    lost.extend(updating.map(|name| {
        format!("{name} is getting new firmware. If you quit, the update stops, and the device may not work until you update it again.")
    }));
    if let Some(uuid) = views::zero::unsaved(cx) {
        lost.push(format!(
            "The zero of {} isn't saved. If you quit, Odyssey forgets the change.",
            hub.name_of(uuid)
        ));
    }
    lost
}

struct Shell {
    page: Page,
    logo: Arc<Image>,
    view: AnyView,
    unreadable: Entity<UnreadableSettings>,
    wizard: Option<Entity<Wizard>>,
    calibration: Option<AnyView>,
    /// What the user has to answer first.
    question: Option<Question>,
    /// Keeps the keyboard in the question, away from the page behind it.
    question_focus: FocusHandle,
    /// What had the keyboard before the question.
    focus_before: Option<FocusHandle>,
    /// What the next page opens with.
    link: Option<Link>,
    /// Another Odyssey is open and doesn't respond, so this one can only close.
    already_open: bool,
    _title_bar: Subscription,
    _hub: Subscription,
}

impl Shell {
    fn new(
        unreadable: Entity<UnreadableSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = Self::build(Page::Home, None, window, cx);
        Self::around(view, unreadable, window, cx)
    }

    fn around(
        view: AnyView,
        unreadable: Entity<UnreadableSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        Self {
            page: Page::Home,
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_PNG.to_vec())),
            view,
            unreadable,
            wizard: None,
            calibration: None,
            question: None,
            question_focus: cx.focus_handle(),
            focus_before: None,
            link: None,
            already_open: false,
            _hub: cx.observe(&hub, |_, _, cx| cx.notify()),
            _title_bar: title_bar::keep_dark(window),
        }
    }

    /// Builds the page fresh on every visit: pages own background work (BLE
    /// scans, device streams) that has to stop when the user leaves.
    fn build(
        page: Page,
        link: Option<Link>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyView {
        match page {
            Page::Home => {
                let home = cx.new(|cx| views::HomeView::new(window, cx));
                cx.subscribe_in(
                    &home,
                    window,
                    |this, _, event: &views::HomeEvent, window, cx| {
                        let page = match event {
                            views::HomeEvent::Pairing => {
                                this.link = Some(Link::Devices(views::DevicesLink::Pairing));
                                Page::Devices
                            }
                            views::HomeEvent::Devices => Page::Devices,
                            views::HomeEvent::Tracker(uuid) => {
                                this.link = Some(Link::Devices(views::DevicesLink::Tracker(*uuid)));
                                Page::Devices
                            }
                            views::HomeEvent::Games => Page::Games,
                            views::HomeEvent::Screens => Page::Screens,
                        };
                        this.navigate(page, window, cx);
                    },
                )
                .detach();
                home.into()
            }
            Page::Devices => {
                let link = match link {
                    Some(Link::Devices(link)) => Some(link),
                    _ => None,
                };
                let devices = cx.new(|cx| views::DevicesView::new(link, window, cx));
                cx.subscribe_in(
                    &devices,
                    window,
                    |this, _, event: &views::DevicesEvent, window, cx| {
                        let page = match event {
                            views::DevicesEvent::UsbDiagnostics => {
                                this.link = Some(Link::UsbDiagnostics);
                                Page::Settings
                            }
                        };
                        this.navigate(page, window, cx);
                    },
                )
                .detach();
                devices.into()
            }
            Page::Screens => {
                let screens = cx.new(|cx| views::ScreensView::new(window, cx));
                cx.subscribe_in(
                    &screens,
                    window,
                    |this, _, event: &views::screens::ScreensEvent, window, cx| {
                        let page = match event {
                            views::screens::ScreensEvent::Home => Page::Home,
                            views::screens::ScreensEvent::Devices(group) => {
                                this.link = group
                                    .map(|group| Link::Devices(views::DevicesLink::Group(group)));
                                Page::Devices
                            }
                            views::screens::ScreensEvent::Tracker(uuid) => {
                                this.link = Some(Link::Devices(views::DevicesLink::Tracker(*uuid)));
                                Page::Devices
                            }
                        };
                        this.navigate(page, window, cx);
                    },
                )
                .detach();
                screens.into()
            }
            Page::Games => {
                let games = cx.new(views::GamesView::new);
                cx.subscribe_in(
                    &games,
                    window,
                    |this, _, _: &views::games::OpenHome, window, cx| {
                        this.navigate(Page::Home, window, cx);
                    },
                )
                .detach();
                games.into()
            }
            Page::Settings => cx
                .new(|cx| views::SettingsView::new(link == Some(Link::UsbDiagnostics), cx))
                .into(),
        }
    }

    /// A calibration with unsaved progress has to be confirmed before it is discarded.
    fn needs_leave_prompt(&self, cx: &App) -> bool {
        self.saving_calibration(cx)
            || self
                .wizard
                .as_ref()
                .is_some_and(|wizard| !matches!(wizard.read(cx).stage, Stage::Setup | Stage::Saved))
    }

    fn saving_calibration(&self, cx: &App) -> bool {
        self.wizard
            .as_ref()
            .is_some_and(|wizard| wizard.read(cx).saving)
    }

    /// Asks the user first. Another question makes way for this one.
    fn ask(&mut self, question: Question, window: &mut Window, cx: &mut Context<Self>) {
        // The taskbar can close a minimized window, which wouldn't show the question.
        window.activate_window();
        if self.question.is_none() {
            self.focus_before = window.focused(cx);
            window.focus(&self.question_focus, cx);
        }
        self.question = Some(question);
        cx.notify();
    }

    /// Closes the question and leaves everything as it is.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.question = None;
        if let Some(focus) = self.focus_before.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Leaves as asked before, once the calibration has nothing left to lose.
    fn leave_when_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.needs_leave_prompt(cx)
            && let Some(Question::Leave(goal)) = self.question
        {
            self.go(goal, window, cx);
        }
    }

    fn go(&mut self, goal: Goal, window: &mut Window, cx: &mut Context<Self>) {
        match goal {
            Goal::Page(page) => self.navigate(page, window, cx),
            Goal::Quit => {
                if self.can_quit(window, cx) {
                    window.remove_window();
                }
            }
        }
    }

    /// Whether nothing speaks against quitting. Otherwise the user is asked.
    fn can_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.needs_leave_prompt(cx) {
            self.ask(Question::Leave(Goal::Quit), window, cx);
            return false;
        }
        let lost = lost_by_quitting(cx);
        if !lost.is_empty() {
            self.ask(Question::Quit(lost), window, cx);
            return false;
        }
        self.finish_calibration(cx);
        true
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.needs_leave_prompt(cx) {
            self.ask(Question::Leave(Goal::Page(page)), window, cx);
            return;
        }
        self.finish_calibration(cx);
        self.question = None;
        self.focus_before = None;
        if self.page == page {
            cx.notify();
            return;
        }
        self.page = page;
        self.view = Self::build(page, self.link.take(), window, cx);
        cx.notify();
    }

    fn finish_calibration(&mut self, cx: &mut Context<Self>) {
        if let Some(wizard) = self.wizard.take() {
            wizard.update(cx, Wizard::back_to_setup);
        }
        if self.calibration.take().is_some() {
            let workspace = cx.global::<WorkspaceHandle>().0.clone();
            workspace.update(cx, Workspace::refresh_calibrations);
        }
    }

    fn begin_calibration(
        &mut self,
        args: Option<cli::CalibrateArgs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.calibration.is_some() {
            return;
        }
        let wizard = cx.new(|cx| Wizard::new(args, window, cx));
        cx.observe_in(&wizard, window, |this, _, window, cx| {
            this.leave_when_done(window, cx);
            cx.notify();
        })
        .detach();
        self.calibration = Some(
            cx.new(|cx| CalibrateAutomaticView::new(wizard.clone(), window, cx))
                .into(),
        );
        self.wizard = Some(wizard);
        cx.notify();
    }

    fn already_open_alert(p: &Palette) -> gpui::Div {
        let detail = if cfg!(windows) {
            "Close it, or end it in Task Manager. Then open Odyssey again."
        } else {
            "Close it, or force it to quit. Then open Odyssey again."
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.6))
            .occlude()
            .child(
                ui::card(p)
                    .w_full()
                    .max_w(px(480.0))
                    .m_6()
                    .gap_4()
                    .child(ui::card_title(
                        p,
                        "Odyssey is already open but isn't responding",
                    ))
                    .child(div().text_sm().child(detail))
                    .child(
                        div().flex().child(
                            button("close-second-odyssey", "Close", ButtonKind::Primary, p)
                                .on_click(|_, _, cx| cx.quit()),
                        ),
                    ),
            )
    }

    fn question(
        &self,
        question: &Question,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let saving = self.saving_calibration(cx);
        let (title, details, confirm) = match question {
            Question::Leave(_) if saving => (
                "Saving calibration…",
                vec!["Wait while Odyssey saves your calibration.".to_owned()],
                "Leave without saving",
            ),
            Question::Leave(_) => (
                "Leave calibration?",
                vec!["If you leave, Odyssey stops the camera and discards this calibration. Calibrations you already saved are kept.".to_owned()],
                "Leave without saving",
            ),
            Question::Quit(lost) => ("Quit Odyssey?", lost.clone(), "Quit Odyssey"),
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.6))
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel(window, cx);
                }
            }))
            .child(
                ui::card(p)
                    .w_full()
                    .max_w(px(480.0))
                    .m_6()
                    .gap_4()
                    .child(ui::card_title(p, title))
                    .children(details.into_iter().map(|text| div().text_sm().child(text)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                button("question-cancel", "Cancel", ButtonKind::Primary, p)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.cancel(window, cx)),
                                    ),
                            )
                            .child(
                                button("question-confirm", confirm, ButtonKind::Danger, p)
                                    .disabled(saving)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm(window, cx);
                                    })),
                            ),
                    ),
            )
            .focus_trap("question", &self.question_focus)
    }

    /// The user gives up what the question is about.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_calibration(cx);
        match self.question.take() {
            Some(Question::Leave(goal)) => self.go(goal, window, cx),
            Some(Question::Quit(_)) => window.remove_window(),
            None => {}
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The wizard takes the keyboard when a step gets ready, also behind the prompt.
        if self.question.is_some() && !self.question_focus.contains_focused(window, cx) {
            window.focus(&self.question_focus, cx);
        }
        let palette = &PALETTE;
        let menu = self.menu(palette, cx);
        let content = self.calibration.as_ref().unwrap_or(&self.view).clone();
        let question = self.question.clone();
        let question = question.map(|question| self.question(&question, palette, cx));
        let frame = div().flex_1().min_w_0().h_full();
        let body = div().id("page").size_full().child(content);
        div()
            .relative()
            .size_full()
            .flex()
            .bg(palette.canvas)
            .text_color(palette.fg)
            .child(menu)
            .child(if self.calibration.is_some() {
                // Calibration scrolls itself.
                frame.child(body.overflow_hidden()).into_any_element()
            } else {
                scroll_area("page-scroll", frame, body).into_any_element()
            })
            .child(self.unreadable.clone())
            .children(question)
            .children(self.already_open.then(|| Self::already_open_alert(palette)))
    }
}

impl Shell {
    fn menu(&self, p: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let hub = cx.global::<HubHandle>().0.read(cx);
        let look_alikes = hub
            .screens
            .as_ref()
            .is_some_and(|screens| !screens.look_alikes.is_empty());
        let problems = attention::problems(hub).join("\n");
        div()
            .w(px(MENU_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .py_4()
            .bg(p.surface_alt)
            .child(img(Arc::clone(&self.logo)).mb_4().size(px(40.0)))
            .children(Page::ALL.into_iter().map(|(label, glyph, page)| {
                let attention = match page {
                    Page::Screens if look_alikes => Some(
                        "Two screens look the same to your trackers. Open Screens to see which marker to move."
                            .to_owned(),
                    ),
                    Page::Devices if !problems.is_empty() => Some(problems.clone()),
                    _ => None,
                };
                self.menu_item(label, glyph, page, attention, p, cx)
            }))
    }

    fn menu_item(
        &self,
        label: &'static str,
        glyph: Icon,
        page: Page,
        attention: Option<String>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.page == page;
        let ink = if active { p.fg_strong } else { p.fg_muted };
        let (hover, ring) = (p.surface, p.accent_ink);
        div()
            .id(label)
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(if attention.is_some() {
                format!("{label}, needs attention")
            } else {
                label.to_owned()
            })
            .aria_selected(active)
            .tab_index(0)
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .w_full()
            .h(px(60.0))
            .when(page == Page::Settings, Styled::mt_auto)
            .cursor_pointer()
            .text_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(ink)
            .hover(move |item| item.bg(hover))
            .focus_visible(move |item| item.border_2().border_color(ring))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.navigate(page, window, cx);
            }))
            .when(active, |item| {
                item.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(12.0))
                        .bottom(px(12.0))
                        .w(px(3.0))
                        .rounded_r(px(RADIUS_SM))
                        .bg(p.accent),
                )
            })
            .child(icon(glyph, 22.0, ink))
            .child(label)
            .children(attention.map(|reason| {
                div().absolute().top(px(8.0)).right(px(16.0)).child(
                    views::look_alikes::warning_mark(
                        (gpui::ElementId::from(label), "attention"),
                        reason,
                        p,
                    ),
                )
            }))
    }
}

/// The main window. Odyssey runs as long as it is open.
#[derive(Clone)]
struct MainWindow(gpui::AnyWindowHandle, Entity<Shell>);

impl gpui::Global for MainWindow {}

fn main_window(cx: &App) -> Option<MainWindow> {
    cx.try_global::<MainWindow>().cloned()
}

/// Runs `f` on the main window and brings it forward.
fn with_main(cx: &mut App, f: impl FnOnce(&Entity<Shell>, &mut Window, &mut App) + 'static) {
    let Some(MainWindow(window, shell)) = main_window(cx) else {
        return;
    };
    cx.activate(true);
    // Deferred effects can flush inside an X11 platform borrow, so this waits for the next
    // executor turn.
    cx.spawn(async move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            f(&shell, window, cx);
            window.activate_window();
        });
    })
    .detach();
}

/// Brings the main window forward on Home, where Zero lives.
pub(crate) fn show_home(cx: &mut App) {
    with_main(cx, |shell, window, cx| {
        shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
    });
}

pub(crate) fn calibrating(cx: &App) -> bool {
    main_window(cx).is_some_and(|MainWindow(_, shell)| shell.read(cx).calibration.is_some())
}

/// Brings the main window forward.
pub(crate) fn activate_main(cx: &mut App) {
    with_main(cx, |_, _, _| {});
}

pub(crate) fn show_calibration(args: Option<cli::CalibrateArgs>, cx: &mut App) {
    with_main(cx, |shell, window, cx| {
        shell.update(cx, |shell, cx| shell.begin_calibration(args, window, cx));
    });
}

pub(crate) fn finish_calibration(cx: &mut App) {
    with_main(cx, |shell, window, cx| {
        shell.update(cx, |shell, cx| shell.navigate(shell.page, window, cx));
    });
}

fn open_main(
    unreadable: Entity<UnreadableSettings>,
    cx: &mut App,
) -> Task<gpui::Result<(gpui::AnyWindowHandle, Entity<Shell>)>> {
    let options = WindowOptions {
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Odyssey".into()),
            ..Default::default()
        }),
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
            None,
            size(px(1100.0), px(760.0)),
            cx,
        ))),
        app_id: Some("odyssey-desktop".into()),
        ..Default::default()
    };
    gpui::open_window(options, cx, |window, cx| {
        window.on_window_should_close(cx, should_close);
        cx.new(|cx| Shell::new(unreadable, window, cx))
    })
}

/// Whether the window can close, which quits Odyssey. The shell asks first if the user would lose
/// something.
fn should_close(window: &mut Window, cx: &mut App) -> bool {
    let Some(MainWindow(_, shell)) = main_window(cx) else {
        return true;
    };
    shell.update(cx, |shell, cx| {
        shell.already_open || shell.can_quit(window, cx)
    })
}

/// Opens the main window and starts the services behind it.
pub(crate) fn launch(cx: &mut App) {
    gpui::init(cx);
    theme::apply(cx);
    cx.set_global(UiStateWriter::start());
    let unreadable = cx.new(|_| UnreadableSettings::default());
    let dialog = unreadable.clone();
    cx.spawn(async move |cx| {
        let Ok(state) = runtime::spawn(config::ui_state_async()).await else {
            return;
        };
        if let Some(file) = state.unreadable(ConfigFile::UiState) {
            show_unreadable(&dialog, vec![file], cx);
        }
        if let Some(preference) = state.into_value().reduce_motion {
            cx.update(|cx| cx.set_reduce_motion(preference));
        }
    })
    .detach();

    let (started, server) = watch::channel(None);
    let hub = cx.new(|cx| Hub::new(server, cx));
    cx.set_global(HubHandle(hub));
    let workspace = cx.new(Workspace::new);
    cx.set_global(WorkspaceHandle(workspace));
    let opening = open_main(unreadable, cx);
    cx.spawn(async move |cx| match opening.await {
        Ok((window, shell)) => cx.update(|cx| start_services(window, shell, started, cx)),
        Err(error) => {
            tracing::error!("Could not open the main window: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn start_services(
    window: gpui::AnyWindowHandle,
    shell: Entity<Shell>,
    started: watch::Sender<Option<HubService>>,
    cx: &mut App,
) {
    #[cfg(feature = "ui-automation")]
    if let Err(error) = gpui_goo::gpui_adapter::attach(window, cx) {
        tracing::error!("Could not start UI automation: {error}");
        cx.quit();
        return;
    }

    let id = window.window_id();
    cx.on_window_closed(move |cx, closed| {
        if closed == id {
            cx.quit();
        }
    })
    .detach();
    let unreadable = shell.read(cx).unreadable.clone();
    cx.set_global(MainWindow(window, shell));
    crate::remote::init(cx);
    let cancel = CancellationToken::new();
    let mut server = Some(start_server(unreadable, &cancel, started, cx));
    // GPUI waits a moment for this, so that the hub can let go of its devices.
    cx.on_app_quit(move |_| {
        cancel.cancel();
        let stopped = server.take();
        async move {
            if let Some(stopped) = stopped {
                let _ = stopped.await;
            }
        }
    })
    .detach();

    if cli::has_pending_calibrate() {
        views::calibrate::automatic::open(cli::take_pending_calibrate(), cx);
    }
}

/// Runs the hub server for the life of the app and applies its status to the
/// window. Another instance owning the hub closes this one. The result ends with the server.
fn start_server(
    unreadable: Entity<UnreadableSettings>,
    cancel: &CancellationToken,
    started: watch::Sender<Option<HubService>>,
    cx: &mut App,
) -> tokio::task::JoinHandle<()> {
    let (status_tx, status_rx) = mpsc::unbounded_channel();
    let (shell_tx, mut shell_rx) = mpsc::unbounded_channel::<ShellMessage>();

    // Cancelling must not detach a live hub server: the guard stops it when
    // the status task ends for any reason.
    let server_cancel = cancel.child_token();
    let running = runtime::spawn(async move {
        let _stop_server = server_cancel.clone().drop_guard();
        let server = tokio::spawn(odyssey_hub_server::run_server(
            status_tx,
            server_cancel,
            cli::server_options(),
        ));
        let exit = handle_server_status(status_rx, shell_tx.clone(), started).await;
        match server.await {
            Ok(Ok(())) => tracing::info!("Server task ended"),
            Ok(Err(error)) => tracing::error!("Hub server failed: {error}"),
            Err(error) => tracing::error!("Hub server task failed: {error}"),
        }
        let _ = shell_tx.send(ShellMessage::Exit(exit));
    });

    cx.spawn(async move |cx| {
        while let Some(message) = shell_rx.recv().await {
            match message {
                ShellMessage::UnreadableSettings(files) => {
                    show_unreadable(&unreadable, files, cx);
                }
                ShellMessage::BringToFront => cx.update(activate_main),
                ShellMessage::Exit(ServerExit::AnotherInstanceRunning) => {
                    tracing::info!("Closing app due to another instance running");
                    cx.update(|cx| cx.quit());
                    return;
                }
                ShellMessage::Exit(ServerExit::AnotherInstanceStuck) => {
                    cx.update(|cx| match main_window(cx) {
                        Some(MainWindow(_, shell)) => shell.update(cx, |shell, cx| {
                            shell.already_open = true;
                            cx.notify();
                        }),
                        None => cx.quit(),
                    });
                }
                ShellMessage::Exit(ServerExit::Stopped) => {}
            }
        }
    })
    .detach();
    running
}

fn show_unreadable(
    dialog: &Entity<UnreadableSettings>,
    files: Vec<UnreadableConfig>,
    cx: &mut gpui::AsyncApp,
) {
    dialog.update(cx, |dialog, cx| dialog.report(files, cx));
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::test::TestWindowExt as _;
    use gpui::{TestAppContext, VisualTestContext};
    use odyssey_common::ScreenId;
    use odyssey_hub_common::accessory::MarkerUpdateStep;

    use super::*;
    use crate::cli::CalibrateArgs;

    /// The main window with `page` in it.
    fn open_shell(
        cx: &mut TestAppContext,
        page: impl FnOnce(&mut Window, &mut Context<Shell>) -> AnyView,
    ) -> (gpui::AnyWindowHandle, Entity<Shell>) {
        crate::test_app::start(cx);
        let window = cx.add_window(|window, cx| {
            let page = page(window, cx);
            let unreadable = cx.new(|_| UnreadableSettings::default());
            Shell::around(page, unreadable, window, cx)
        });
        let shell = window
            .update(cx, |_, _, cx| cx.entity())
            .expect("test window open");
        cx.update(|cx| cx.set_global(MainWindow(window.into(), shell.clone())));
        (window.into(), shell)
    }

    fn empty_page(_: &mut Window, cx: &mut Context<Shell>) -> AnyView {
        cx.new(|_| gpui::EmptyView).into()
    }

    /// Starts the automatic calibration and puts it in `stage`.
    fn calibrate(
        shell: &Entity<Shell>,
        stage: Stage,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Wizard> {
        shell.update(cx, |shell, cx| {
            let args = CalibrateArgs {
                demo: true,
                ..CalibrateArgs::default()
            };
            shell.begin_calibration(Some(args), window, cx);
        });
        let wizard = shell.read(cx).wizard.clone().expect("calibration started");
        wizard.update(cx, |wizard, cx| {
            wizard.stop_startup_io();
            wizard.stage = stage;
            cx.notify();
        });
        wizard
    }

    fn set_saving(wizard: &Entity<Wizard>, saving: bool, cx: &mut App) {
        wizard.update(cx, |wizard, cx| {
            wizard.saving = saving;
            if !saving {
                wizard.stage = Stage::Saved;
            }
            cx.notify();
        });
    }

    /// Home shows the next step and what is in use at a glance, so its cards have to fit as well.
    /// In a narrower window they are on top of each other, and Home scrolls.
    #[gpui::test]
    fn home_fits_the_window_without_scrolling(cx: &mut TestAppContext) {
        let (window, _) = open_shell(cx, |window, cx| Shell::build(Page::Home, None, window, cx));
        let workspace = cx.update(|cx| cx.global::<WorkspaceHandle>().0.clone());
        let screen = ScreenId::new(1);
        for (step, calibrated, tracker) in [
            ("open-automatic-calibration", None, None),
            ("pair-tracker", Some(screen), None),
            ("change-tracker", Some(screen), Some([7; 6])),
        ] {
            cx.update(|cx| {
                let display = cx.primary_display().expect("the test display").id();
                workspace.update(cx, |workspace, cx| {
                    workspace.have_calibrated(display, screen, cx);
                    workspace.selected_device = tracker;
                    if calibrated.is_none() {
                        workspace.saved_calibration_ids.clear();
                        workspace.calibrations.clear();
                    }
                    cx.notify();
                });
            });
            for width in (920_u16..=1960).step_by(180) {
                for height in (640_u16..=1120).step_by(40) {
                    let area = size(px(width.into()), px(height.into()));
                    let mut cx = VisualTestContext::from_window(window, cx);
                    cx.simulate_resize(area);
                    cx.update(|window, cx| {
                        window.render_frame(cx);
                        assert!(window.try_find(step).is_some(), "Home offers {step}");
                        let card = |window: &Window| window.find("change-display").bounds();
                        let before = card(window);
                        let down = gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-500.0)));
                        window.scroll("home", down, cx);
                        window.render_frame(cx);
                        assert_eq!(card(window), before, "{step} scrolls in {area:?}");
                        assert!(before.bottom() < area.height, "{step} is cut in {area:?}");
                    });
                }
            }
        }
    }

    #[gpui::test]
    fn closing_during_calibration_waits_for_the_save_then_closes(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        cx.update_window(window, |_, window, cx| {
            let wizard = calibrate(&shell, Stage::Review, window, cx);
            set_saving(&wizard, true, cx);
            assert!(
                !should_close(window, cx),
                "a save in progress keeps the window"
            );
            assert_eq!(shell.read(cx).question, Some(Question::Leave(Goal::Quit)));
            set_saving(&wizard, false, cx);
        })
        .expect("test window open");
        cx.run_until_parked();
        assert!(
            cx.update_window(window, |_, _, _| ()).is_err(),
            "the window closes once the save finishes"
        );
    }

    #[gpui::test]
    fn quitting_with_an_unsaved_zero_asks_first(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        let close = |cx: &mut TestAppContext| {
            let closes = cx.update_window(window, |_, window, cx| should_close(window, cx));
            closes.expect("test window open")
        };
        let asks = |cx: &mut TestAppContext| shell.read_with(cx, |shell, _| shell.question.clone());
        assert!(close(cx), "there is nothing to lose");
        assert_eq!(asks(cx), None);

        views::zero::tests::leave_unsaved([7; 6], cx);
        assert!(!close(cx));
        let Some(Question::Quit(lost)) = asks(cx) else {
            panic!("it doesn't ask");
        };
        assert_eq!(lost.len(), 1);
        assert!(lost[0].contains("isn't saved"), "{lost:?}");
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(asks(cx), None, "Escape is Cancel");

        cx.update_window(window, |_, window, cx| {
            let wizard = calibrate(&shell, Stage::Review, window, cx);
            set_saving(&wizard, true, cx);
            assert!(!should_close(window, cx));
            set_saving(&wizard, false, cx);
        })
        .expect("test window open");
        cx.run_until_parked();
        assert_eq!(
            asks(cx),
            Some(Question::Quit(lost)),
            "after the calibration"
        );
        cx.update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.confirm(window, cx));
        })
        .expect("test window open");
        cx.run_until_parked();
        cx.update_window(window, |_, _, _| ())
            .expect_err("the window closes");
    }

    #[gpui::test]
    fn quitting_during_a_firmware_update_asks_first(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        let mut close = |step| {
            cx.update_window(window, |_, window, cx| {
                let hub = cx.global::<HubHandle>().0.clone();
                hub.update(cx, |hub, _| {
                    hub.marker_update = Some(MarkerUpdate {
                        board: [9; 6],
                        step,
                    });
                });
                should_close(window, cx)
            })
            .expect("test window open")
        };
        let sending = MarkerUpdateStep::Sending { sent: 1, total: 2 };
        assert!(!close(None));
        assert!(!close(Some(Ok(sending))));
        assert!(close(Some(Err("The board is out of range.".to_owned()))));
        let question = shell.read_with(cx, |shell, _| shell.question.clone());
        let Some(Question::Quit(lost)) = question else {
            panic!("it doesn't ask");
        };
        assert!(lost[0].contains("Your marker board"), "{lost:?}");
    }

    #[gpui::test]
    fn cancel_keeps_the_calibration_that_was_open(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        views::zero::tests::leave_unsaved([7; 6], cx);
        cx.update_window(window, |_, window, cx| {
            calibrate(&shell, Stage::Setup, window, cx);
            assert!(!should_close(window, cx));
            shell.update(cx, |shell, cx| shell.cancel(window, cx));
            assert!(shell.read(cx).calibration.is_some());
        })
        .expect("test window open");
    }

    /// The taskbar can close a window that is minimized.
    #[gpui::test]
    fn a_question_brings_the_window_to_the_front(cx: &mut TestAppContext) {
        let (window, _) = open_shell(cx, empty_page);
        views::zero::tests::leave_unsaved([7; 6], cx);
        let mut cx = VisualTestContext::from_window(window, cx);
        cx.deactivate_window();
        let closes = cx.update(|window, cx| {
            assert!(!window.is_window_active());
            should_close(window, cx)
        });
        assert!(!closes);
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.is_window_active()));
    }

    #[gpui::test]
    fn leaving_during_a_save_goes_there_once_it_is_saved(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        cx.update_window(window, |_, window, cx| {
            let wizard = calibrate(&shell, Stage::Review, window, cx);
            set_saving(&wizard, true, cx);
            shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
            assert!(shell.read(cx).question.is_some());
            set_saving(&wizard, false, cx);
        })
        .expect("test window open");
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(shell.question.is_none(), "nothing is left to ask");
            assert!(shell.calibration.is_none(), "the calibration is closed");
        });
    }

    #[gpui::test]
    fn escape_closes_the_question_and_keeps_the_calibration(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        let wizard = cx
            .update_window(window, |_, window, cx| {
                calibrate(&shell, Stage::Review, window, cx)
            })
            .expect("test window open");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
        })
        .expect("test window open");
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.question.is_none()));
        assert_eq!(
            wizard.read_with(cx, |wizard, _| wizard.stage),
            Stage::Review
        );
    }

    #[gpui::test]
    fn leaving_a_calibration_that_is_saving_asks_first(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        cx.update_window(window, |_, window, cx| {
            let wizard = calibrate(&shell, Stage::Setup, window, cx);
            wizard.update(cx, |wizard, _| wizard.saving = true);
            shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
            assert!(shell.read(cx).question.is_some());
            assert!(shell.read(cx).calibration.is_some());
            wizard.update(cx, |wizard, cx| {
                wizard.saving = false;
                cx.notify();
            });
        })
        .expect("test window open");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.calibration.is_none()));
    }

    /// Counts the clicks that reach the page.
    struct Clicks(Rc<Cell<usize>>);

    impl Render for Clicks {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = Rc::clone(&self.0);
            div()
                .id("clicks")
                .size_full()
                .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
        }
    }

    #[gpui::test]
    fn a_question_keeps_clicks_from_the_page(cx: &mut TestAppContext) {
        let clicks = Rc::new(Cell::new(0));
        let counted = Rc::clone(&clicks);
        let (window, shell) = open_shell(cx, |_, cx| cx.new(|_| Clicks(counted)).into());
        let mut cx = VisualTestContext::from_window(window, cx);
        let size = cx.update(|window, _| window.viewport_size());
        let below_the_question = gpui::point(size.width * 0.6, size.height - px(40.0));

        cx.run_until_parked();
        cx.simulate_click(below_the_question, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the page takes clicks");

        cx.update(|window, cx| {
            let question = Question::Leave(Goal::Page(Page::Home));
            shell.update(cx, |shell, cx| shell.ask(question, window, cx));
        });
        cx.run_until_parked();
        cx.simulate_click(below_the_question, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the question covers the page");
    }
}
