//! The main window: sidebar, current page, and the app-wide services that live
//! as long as it does (hub server, hub connection, tray, UI-state writer).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use futures::FutureExt as _;
use futures::future::Shared;
use gpui::base::FocusTrapElement as _;
use gpui::component::scroll::ScrollbarMode;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Image, ImageFormat,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    WindowOptions, div, img, px, size,
};
use odyssey_hub_common::config::{self, ConfigCorruptionEvent, ConfigFileType};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::components::scroll::scroll_area;
use crate::components::status_strip::{self, Open};
use crate::components::ui::{self, ButtonKind, button};
use crate::config_corruption::ConfigCorruptionModal;
use crate::hub::{Hub, HubHandle};
use crate::server_status::{ServerExit, ShellMessage, handle_server_status};
use crate::theme::{self, ActivePalette, Palette, RADIUS};
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::CalibrateAutomaticView;
use crate::views::calibrate::automatic::wizard::{Stage, Wizard};
use crate::views::calibrate::manual::ManualView;
use crate::workspace::{Workspace, WorkspaceHandle};
use crate::{cli, runtime, tray, views, window_visibility};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Home,
    Screens,
    Accessories,
    Devices,
    Games,
    Settings,
}

impl Page {
    /// Every page in the sidebar, in order.
    const ALL: [(&'static str, Self); 6] = [
        ("Setup", Self::Home),
        ("Screens", Self::Screens),
        ("Devices", Self::Devices),
        ("Accessories", Self::Accessories),
        ("Games", Self::Games),
        ("Settings", Self::Settings),
    ];
}

/// A part of a page that another page links to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Devices(views::DevicesLink),
    /// USB diagnostics in Settings.
    UsbDiagnostics,
}

struct Shell {
    page: Page,
    logo: Arc<Image>,
    view: AnyView,
    corruption: Entity<ConfigCorruptionModal>,
    wizard: Option<Entity<Wizard>>,
    manual: Option<Entity<ManualView>>,
    calibration: Option<AnyView>,
    /// The page to open once leaving the calibration is confirmed, while the prompt shows.
    pending_page: Option<Page>,
    /// Keeps the keyboard in the leave prompt, away from the calibration behind it.
    leave_focus: FocusHandle,
    /// What had the keyboard before the leave prompt.
    focus_before: Option<FocusHandle>,
    /// What the next page opens with.
    link: Option<Link>,
    /// The window close waits on the leave prompt, or on the calibration still saving.
    close_requested: bool,
    /// Another Odyssey is open and doesn't respond, so this one can only close.
    already_open: bool,
    _appearance: Subscription,
    /// Width the context bar leaves the status strip, as the strip last measured it.
    strip_width: Rc<Cell<f32>>,
    _context: Vec<Subscription>,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = Self::build(Page::Home, None, window, cx);
        Self::around(view, window, cx)
    }

    fn around(view: AnyView, window: &mut Window, cx: &mut Context<Self>) -> Self {
        apply_appearance(window, cx);
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let monitors = workspace.read(cx).monitors.clone();
        let hub = cx.global::<HubHandle>().0.clone();
        let context = vec![
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.observe(&monitors, |_, _, cx| cx.notify()),
            cx.observe(&hub, |_, _, cx| cx.notify()),
        ];
        Self {
            page: Page::Home,
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, tray::LOGO_PNG.to_vec())),
            view,
            corruption: cx.global::<CorruptionModal>().0.clone(),
            wizard: None,
            manual: None,
            calibration: None,
            pending_page: None,
            leave_focus: cx.focus_handle(),
            focus_before: None,
            link: None,
            close_requested: false,
            already_open: false,
            strip_width: Rc::default(),
            _context: context,
            _appearance: window.observe_window_appearance(apply_appearance),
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
                            views::DevicesEvent::Accessories => Page::Accessories,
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
                            views::screens::ScreensEvent::Setup => Page::Home,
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
            Page::Accessories => cx.new(|cx| views::AccessoriesView::new(window, cx)).into(),
            Page::Games => {
                let games = cx.new(views::GamesView::new);
                cx.subscribe_in(
                    &games,
                    window,
                    |this, _, _: &views::games::OpenSetup, window, cx| {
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
            || self
                .manual
                .as_ref()
                .is_some_and(|manual| manual.read(cx).in_progress())
    }

    fn saving_calibration(&self, cx: &App) -> bool {
        self.wizard
            .as_ref()
            .is_some_and(|wizard| wizard.read(cx).saving)
            || self
                .manual
                .as_ref()
                .is_some_and(|manual| manual.read(cx).saving())
    }

    /// Shows the leave prompt, which goes to `page` when it is confirmed.
    fn ask_to_leave(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_page.is_none() {
            self.focus_before = window.focused(cx);
            window.focus(&self.leave_focus, cx);
        }
        self.pending_page = Some(page);
        cx.notify();
    }

    /// Closes the leave prompt and goes on with the calibration.
    fn stay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_page = None;
        self.close_requested = false;
        if let Some(focus) = self.focus_before.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Leaves as asked before, once the calibration has nothing left to lose.
    fn leave_when_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.needs_leave_prompt(cx) {
            return;
        }
        if std::mem::take(&mut self.close_requested) {
            self.finish_calibration(cx);
            window.remove_window();
        } else if let Some(page) = self.pending_page {
            self.navigate(page, window, cx);
        }
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.needs_leave_prompt(cx) {
            self.ask_to_leave(page, window, cx);
            return;
        }
        self.finish_calibration(cx);
        self.pending_page = None;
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
        self.manual = None;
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

    fn begin_manual_calibration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.calibration.is_some() {
            return;
        }
        self.wizard = None;
        let manual = cx.new(|cx| ManualView::new(window, cx));
        cx.observe_in(&manual, window, |this, _, window, cx| {
            this.leave_when_done(window, cx);
            cx.notify();
        })
        .detach();
        self.calibration = Some(manual.clone().into());
        self.manual = Some(manual);
        cx.notify();
    }

    fn already_open_alert(p: &Palette) -> gpui::Div {
        let detail = if cfg!(windows) {
            "Quit it from its icon in the system tray, or end it in Task Manager. Then open Odyssey again."
        } else {
            "Quit it from its icon in the system tray, or force it to quit. Then open Odyssey again."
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

    fn leave_prompt(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let saving = self.saving_calibration(cx);
        let detail = if saving {
            "Wait while Odyssey saves your calibration."
        } else if self.wizard.is_some() {
            "If you leave, Odyssey stops the camera and discards this calibration. Calibrations you already saved are kept."
        } else {
            "If you leave, Odyssey discards this calibration. Calibrations you already saved are kept."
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
                    this.stay(window, cx);
                }
            }))
            .child(
                ui::card(p)
                    .w_full()
                    .max_w(px(480.0))
                    .m_6()
                    .gap_4()
                    .child(ui::card_title(
                        p,
                        if saving {
                            "Saving calibration…"
                        } else {
                            "Leave calibration?"
                        },
                    ))
                    .child(div().text_sm().child(detail))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                button("keep-calibrating", "Cancel", ButtonKind::Primary, p)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.stay(window, cx)),
                                    ),
                            )
                            .child(
                                button(
                                    "leave-calibration",
                                    "Leave without saving",
                                    ButtonKind::Danger,
                                    p,
                                )
                                .disabled(saving)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        let page = this.pending_page.take();
                                        this.finish_calibration(cx);
                                        if std::mem::take(&mut this.close_requested) {
                                            window.remove_window();
                                        } else if let Some(page) = page {
                                            this.navigate(page, window, cx);
                                        }
                                    },
                                )),
                            ),
                    ),
            )
            .focus_trap("leave-calibration-prompt", &self.leave_focus)
    }
}

/// Points the app palette and the gpui-component widgets at the window's
/// appearance. Other windows read the same globals, so this runs from the main
/// window's observer rather than from any one render.
fn apply_appearance(window: &mut Window, cx: &mut App) {
    cx.set_global(ActivePalette(Palette::for_appearance(window.appearance())));
    gpui::component::Theme::sync_system_appearance(Some(window), cx);
    let input_border = theme::palette(cx).fg_muted.into();
    gpui::component::Theme::update(cx, |theme| {
        theme.colors.input = input_border;
        // The rest of the time, or where the system hides scrollbars until something
        // scrolls, pointing at the right edge shows the scrollbar.
        if theme.scrollbar_mode == ScrollbarMode::Scrolling {
            theme.scrollbar_mode = ScrollbarMode::Hover;
        }
    });
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The wizard takes the keyboard when a step gets ready, also behind the prompt.
        if self.pending_page.is_some() && !self.leave_focus.contains_focused(window, cx) {
            window.focus(&self.leave_focus, cx);
        }
        let palette = &theme::palette(cx);
        let hub = cx.global::<HubHandle>().0.read(cx);
        let look_alikes = hub
            .screens
            .as_ref()
            .is_some_and(|screens| !screens.look_alikes.is_empty());
        let links = Page::ALL.into_iter().fold(
            div().flex().flex_col().gap_1().text_sm(),
            |links, (label, page)| {
                let active = self.page == page;
                let attention = page == Page::Screens && look_alikes;
                links.child(
                    div()
                        .id(label)
                        .test_support()
                        .role(gpui::Role::Button)
                        .aria_label(if attention {
                            format!("{label}, needs attention")
                        } else {
                            label.to_owned()
                        })
                        .aria_selected(active)
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .rounded(px(RADIUS))
                        .cursor_pointer()
                        .font_weight(if active {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .when(active, |link| {
                            link.bg(palette.accent_soft).text_color(palette.accent_ink)
                        })
                        .when(!active, |link| {
                            link.text_color(palette.fg_muted).hover(|link| {
                                link.bg(palette.surface_hover).text_color(palette.fg_strong)
                            })
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.navigate(page, window, cx);
                        }))
                        .child(label)
                        .when(attention, |link| {
                            link.child(views::look_alikes::warning_mark(
                                "screens-attention",
                                "Two screens look the same to your trackers. Open Screens to see which marker to move.",
                                palette,
                            ))
                        }),
                )
            },
        );
        let content = self.calibration.as_ref().unwrap_or(&self.view).clone();
        let leave_prompt = self.pending_page.map(|_| self.leave_prompt(palette, cx));
        let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
        let monitors = workspace.monitors.read(cx);
        let display_label = monitors.selected().map_or_else(
            || "No display selected".to_owned(),
            |index| format!("Display {}", index + 1),
        );
        let hub = cx.global::<HubHandle>().0.read(cx);
        let tracker_label = workspace.selected_device.map_or_else(
            || "No tracker selected".to_owned(),
            |uuid| {
                hub.devices
                    .iter()
                    .find(|device| device.uuid == uuid)
                    .map_or_else(
                        || "Tracker offline".to_owned(),
                        |device| views::device_label_in(device, &hub.devices),
                    )
            },
        );
        let shell = cx.entity().downgrade();
        let open: Open = Rc::new(move |kind, window, cx| {
            let page = if kind.on_accessories_page() {
                Page::Accessories
            } else {
                Page::Devices
            };
            let _ = shell.update(cx, |this, cx| this.navigate(page, window, cx));
        });
        let strip =
            status_strip::render(status_strip::items(hub), &self.strip_width, palette, &open);
        let context_bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .border_b_1()
            .border_color(palette.line)
            .bg(palette.surface)
            .px_6()
            .py_3()
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(palette.fg_muted)
                    .child(format!("{display_label} · {tracker_label}")),
            )
            .child(strip)
            // Setup already shows both choices.
            .children(
                (self.page != Page::Home || self.calibration.is_some()).then(|| {
                    button(
                        "change-context",
                        "Change display or tracker",
                        ButtonKind::Ghost,
                        palette,
                    )
                    .small()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.navigate(Page::Home, window, cx)),
                    )
                }),
            );

        let frame = div().flex_1().min_h_0().h_0();
        let body = div().id("page").size_full().child(content);
        div()
            .relative()
            .size_full()
            .flex()
            .bg(palette.canvas)
            .text_color(palette.fg)
            .child(
                div()
                    .w(px(144.0))
                    .h_full()
                    .flex_none()
                    .bg(palette.surface_alt)
                    .border_r_1()
                    .border_color(palette.line)
                    .px_3()
                    .py_4()
                    .child(
                        div()
                            .px_3()
                            .pb_4()
                            .child(img(Arc::clone(&self.logo)).size(px(40.0))),
                    )
                    .child(links),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(context_bar)
                    .child(if self.calibration.is_some() {
                        // Calibration scrolls itself.
                        frame.child(body.overflow_hidden()).into_any_element()
                    } else {
                        scroll_area("page-scroll", frame, body).into_any_element()
                    }),
            )
            .child(self.corruption.clone())
            .children(leave_prompt)
            .children(self.already_open.then(|| Self::already_open_alert(palette)))
    }
}

type Main = (gpui::AnyWindowHandle, Entity<Shell>);

/// The main window while it is open. On Linux and macOS closing it drops the shell, which
/// stops the background work its pages own.
struct MainWindow {
    open: Option<Main>,
    opening: Option<Shared<Task<Option<Main>>>>,
}

impl gpui::Global for MainWindow {}

/// The config corruption dialog outlives any one main window, so a report that arrives while
/// the window is closed shows when it opens again.
struct CorruptionModal(Entity<ConfigCorruptionModal>);

impl gpui::Global for CorruptionModal {}

fn open_main_window(cx: &App) -> Option<Main> {
    cx.try_global::<MainWindow>()?.open.clone()
}

/// Runs `f` on the main window and brings it forward, opening a new window on Setup when the
/// last one was closed. Requests that arrive while it opens share that one window.
fn with_main(cx: &mut App, f: impl FnOnce(&Entity<Shell>, &mut Window, &mut App) + 'static) {
    let Some(main) = cx.try_global::<MainWindow>() else {
        return;
    };
    let ready = match (main.open.clone(), main.opening.clone()) {
        (Some(open), _) => Task::ready(Some(open)).shared(),
        (None, Some(opening)) => opening,
        (None, None) => {
            let opening = open_main(cx);
            let task = cx
                .spawn(async move |cx| {
                    let opened = opening.await;
                    cx.update(|cx| {
                        let main = cx.global_mut::<MainWindow>();
                        main.opening = None;
                        match opened {
                            Ok(opened) => {
                                main.open = Some(opened.clone());
                                Some(opened)
                            }
                            Err(error) => {
                                tracing::error!("Could not reopen the main window: {error:#}");
                                None
                            }
                        }
                    })
                })
                .shared();
            cx.global_mut::<MainWindow>().opening = Some(task.clone());
            task
        }
    };
    cx.activate(true);
    // Deferred effects can flush inside an X11 platform borrow, so this waits for the next
    // executor turn.
    cx.spawn(async move |cx| {
        let Some((window, shell)) = ready.await else {
            return;
        };
        let _ = window.update(cx, |_, window, cx| {
            f(&shell, window, cx);
            window_visibility::raise(window);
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
    open_main_window(cx).is_some_and(|(_, shell)| shell.read(cx).calibration.is_some())
}

/// Shows the main window, opening it again if it was closed. For requests the user makes.
pub(crate) fn activate_main(cx: &mut App) {
    with_main(cx, |_, _, _| {});
}

/// Brings the main window forward only if it is open, such as after Zero closes.
pub(crate) fn raise_main(cx: &mut App) {
    if let Some((window, _)) = open_main_window(cx) {
        cx.activate(true);
        let _ = window.update(cx, |_, window, _| window_visibility::raise(window));
    }
}

pub(crate) fn show_calibration(args: Option<cli::CalibrateArgs>, cx: &mut App) {
    with_main(cx, |shell, window, cx| {
        shell.update(cx, |shell, cx| shell.begin_calibration(args, window, cx));
    });
}
/// Opens manual calibration: the screen and one tracker.
pub(crate) fn show_manual_calibration(cx: &mut App) {
    with_main(cx, move |shell, window, cx| {
        shell.update(cx, |shell, cx| {
            shell.begin_manual_calibration(window, cx);
        });
    });
}

pub(crate) fn finish_calibration(cx: &mut App) {
    if let Some((window, shell)) = open_main_window(cx) {
        let _ = window.update(cx, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.navigate(shell.page, window, cx));
            window_visibility::raise(window);
        });
    }
}

fn open_main(cx: &mut App) -> Task<gpui::Result<Main>> {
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
        cx.new(|cx| Shell::new(window, cx))
    })
}

/// Closing keeps the app running in the tray. Windows hides the window; elsewhere the window
/// closes, since GPUI cannot hide it and tiling compositors ignore minimize.
fn should_close(window: &mut Window, cx: &mut App) -> bool {
    if open_main_window(cx).is_some_and(|(_, shell)| shell.read(cx).already_open) {
        cx.quit();
        return true;
    }
    #[cfg(windows)]
    {
        tray::hide_to_tray(window, cx);
        false
    }
    #[cfg(not(windows))]
    {
        let Some((_, shell)) = open_main_window(cx) else {
            return true;
        };
        shell.update(cx, |shell, cx| {
            if shell.needs_leave_prompt(cx) {
                shell.ask_to_leave(shell.page, window, cx);
                shell.close_requested = true;
                false
            } else {
                shell.finish_calibration(cx);
                true
            }
        })
    }
}

/// Opens the main window and starts the services behind it.
pub(crate) fn launch(cx: &mut App) {
    gpui::init(cx);
    theme::load_ui_font(cx);
    cx.set_global(ActivePalette(Palette::for_appearance(
        cx.window_appearance(),
    )));
    cx.set_global(UiStateWriter::start());
    let corruption = cx.new(|_| ConfigCorruptionModal::new());
    cx.set_global(CorruptionModal(corruption.clone()));
    cx.spawn(async move |cx| {
        let Ok(state) = runtime::spawn(config::ui_state_async()).await else {
            return;
        };
        // No choice can be saved while the file is damaged, so the dialog offers to delete it.
        if let Some((path, error_message)) = state.corruption_info() {
            let damaged = ConfigCorruptionEvent {
                file_type: ConfigFileType::UiState,
                file_path: path.display().to_string(),
                error_message,
                using_default: true,
            };
            show_corruptions(&corruption, vec![damaged], cx);
        }
        if let Some(preference) = state.into_value().reduce_motion {
            cx.update(|cx| cx.set_reduce_motion(preference));
        }
    })
    .detach();

    let (server_ready_tx, server_ready) = watch::channel(false);
    let hub = cx.new(|cx| Hub::new(server_ready, cx));
    cx.set_global(HubHandle(hub));
    let workspace = cx.new(Workspace::new);
    cx.set_global(WorkspaceHandle(workspace));
    #[cfg(not(windows))]
    cx.set_quit_mode(gpui::QuitMode::Explicit);
    let opening = open_main(cx);
    cx.spawn(async move |cx| match opening.await {
        Ok((window, shell)) => cx.update(|cx| start_services(window, shell, server_ready_tx, cx)),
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
    server_ready_tx: watch::Sender<bool>,
    cx: &mut App,
) {
    #[cfg(feature = "ui-automation")]
    if let Err(error) = gpui_goo::gpui_adapter::attach(window, cx) {
        tracing::error!("Could not start UI automation: {error}");
        cx.quit();
        return;
    }

    cx.set_global(MainWindow {
        open: Some((window, shell)),
        opening: None,
    });
    #[cfg(not(windows))]
    cx.on_window_closed(|cx, id| {
        let main = cx.global_mut::<MainWindow>();
        if main
            .open
            .as_ref()
            .is_some_and(|(window, _)| window.window_id() == id)
        {
            main.open = None;
            // Without a tray icon nothing could bring the window back.
            if !tray::shown() {
                cx.quit();
            }
        }
    })
    .detach();
    let corruption = cx.global::<CorruptionModal>().0.clone();
    crate::remote::init(cx);
    let cancel = CancellationToken::new();
    tray::start(cancel.clone(), cx);
    start_server(corruption, &cancel, server_ready_tx, cx);

    if cli::has_pending_calibrate() {
        views::calibrate::automatic::open(cli::take_pending_calibrate(), cx);
    }
}

/// Runs the hub server for the life of the app and applies its status to the
/// window. Another instance owning the hub closes this one.
fn start_server(
    corruption: Entity<ConfigCorruptionModal>,
    cancel: &CancellationToken,
    server_ready: watch::Sender<bool>,
    cx: &mut App,
) {
    let (status_tx, status_rx) = mpsc::unbounded_channel();
    let (shell_tx, mut shell_rx) = mpsc::unbounded_channel::<ShellMessage>();

    // Cancelling must not detach a live hub server: the guard stops it when
    // the status task ends for any reason.
    let server_cancel = cancel.child_token();
    runtime::spawn(async move {
        let _stop_server = server_cancel.clone().drop_guard();
        let server = tokio::spawn(odyssey_hub_server::run_server(
            status_tx,
            server_cancel,
            cli::server_options(),
        ));
        let exit = handle_server_status(status_rx, shell_tx.clone(), server_ready).await;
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
                ShellMessage::ConfigCorruptions(corruptions) => {
                    show_corruptions(&corruption, corruptions, cx);
                }
                ShellMessage::BringToFront => cx.update(activate_main),
                ShellMessage::Exit(ServerExit::AnotherInstanceRunning) => {
                    tracing::info!("Closing app due to another instance running");
                    cx.update(|cx| cx.quit());
                    return;
                }
                ShellMessage::Exit(ServerExit::AnotherInstanceStuck) => {
                    cx.update(|cx| match open_main_window(cx) {
                        Some((_, shell)) => shell.update(cx, |shell, cx| {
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
}

fn show_corruptions(
    corruption: &Entity<ConfigCorruptionModal>,
    corruptions: Vec<ConfigCorruptionEvent>,
    cx: &mut gpui::AsyncApp,
) {
    corruption.update(cx, |modal, cx| modal.report(corruptions, cx));
}

#[cfg(all(test, feature = "ui-automation", not(windows)))]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::cli::CalibrateArgs;

    /// The main window with `page` in it.
    fn open_shell(
        cx: &mut TestAppContext,
        page: impl FnOnce(&mut Context<Shell>) -> AnyView,
    ) -> (gpui::AnyWindowHandle, Entity<Shell>) {
        crate::test_app::start(cx);
        cx.update(|cx| {
            let corruption = cx.new(|_| ConfigCorruptionModal::new());
            cx.set_global(CorruptionModal(corruption));
        });
        let window = cx.add_window(|window, cx| {
            let page = page(cx);
            Shell::around(page, window, cx)
        });
        let shell = window
            .update(cx, |_, _, cx| cx.entity())
            .expect("test window open");
        cx.update(|cx| {
            cx.set_global(MainWindow {
                open: Some((window.into(), shell.clone())),
                opening: None,
            });
        });
        (window.into(), shell)
    }

    fn empty_page(cx: &mut Context<Shell>) -> AnyView {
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
            assert!(shell.read(cx).close_requested);
            assert!(
                shell.read(cx).pending_page.is_some(),
                "the leave prompt shows"
            );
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
    fn leaving_during_a_save_goes_there_once_it_is_saved(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        cx.update_window(window, |_, window, cx| {
            let wizard = calibrate(&shell, Stage::Review, window, cx);
            set_saving(&wizard, true, cx);
            shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
            assert!(shell.read(cx).pending_page.is_some());
            set_saving(&wizard, false, cx);
        })
        .expect("test window open");
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(shell.pending_page.is_none(), "nothing is left to ask");
            assert!(shell.calibration.is_none(), "the calibration is closed");
        });
    }

    #[gpui::test]
    fn escape_closes_the_leave_prompt_and_keeps_the_calibration(cx: &mut TestAppContext) {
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
        assert!(shell.read_with(cx, |shell, _| shell.pending_page.is_none()));
        assert_eq!(
            wizard.read_with(cx, |wizard, _| wizard.stage),
            Stage::Review
        );
    }

    #[gpui::test]
    fn leaving_a_manual_calibration_that_is_saving_asks_first(cx: &mut TestAppContext) {
        let (window, shell) = open_shell(cx, empty_page);
        cx.update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.begin_manual_calibration(window, cx));
            let manual = shell.read(cx).manual.clone().expect("calibration started");
            manual.update(cx, |manual, cx| manual.set_saving(true, cx));
            shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
            assert!(shell.read(cx).pending_page.is_some());
            assert!(shell.read(cx).calibration.is_some());
            manual.update(cx, |manual, cx| manual.set_saving(false, cx));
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
    fn the_leave_prompt_keeps_clicks_from_the_page(cx: &mut TestAppContext) {
        let clicks = Rc::new(Cell::new(0));
        let counted = Rc::clone(&clicks);
        let (window, shell) = open_shell(cx, |cx| cx.new(|_| Clicks(counted)).into());
        let mut cx = gpui::VisualTestContext::from_window(window, cx);
        let size = cx.update(|window, _| window.viewport_size());
        let below_the_prompt = gpui::point(size.width * 0.6, size.height - px(40.0));

        cx.run_until_parked();
        cx.simulate_click(below_the_prompt, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the page takes clicks");

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.ask_to_leave(Page::Home, window, cx));
        });
        cx.run_until_parked();
        cx.simulate_click(below_the_prompt, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the prompt covers the page");
    }
}
