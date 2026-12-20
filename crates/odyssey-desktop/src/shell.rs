//! The main window: sidebar, current page, and the app-wide services that live
//! as long as it does (hub server, hub connection, tray, UI-state writer).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, Image, ImageFormat, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled, Subscription,
    TestSupportExt as _, Window, WindowOptions, div, img, px, size,
};
use odyssey_hub_common::config::ConfigCorruptionEvent;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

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
    Pairing,
    Accessories,
    Devices,
    Settings,
}

impl Page {
    /// Every page in the sidebar, in order.
    const ALL: [(&'static str, Self); 4] = [
        ("Setup", Self::Home),
        ("Devices", Self::Devices),
        ("Accessories", Self::Accessories),
        ("Settings", Self::Settings),
    ];
}

struct Shell {
    page: Page,
    logo: Arc<Image>,
    view: AnyView,
    corruption: Entity<ConfigCorruptionModal>,
    wizard: Option<Entity<Wizard>>,
    calibration: Option<AnyView>,
    pending_page: Option<Page>,
    _appearance: Subscription,
    /// Width the context bar leaves the status strip, as the strip last measured it.
    strip_width: Rc<Cell<f32>>,
    _context: Vec<Subscription>,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            view: Self::build(Page::Home, window, cx),
            corruption: cx.new(|_| ConfigCorruptionModal::new()),
            wizard: None,
            calibration: None,
            pending_page: None,
            strip_width: Rc::default(),
            _context: context,
            _appearance: window.observe_window_appearance(apply_appearance),
        }
    }

    /// Builds the page fresh on every visit: pages own background work (BLE
    /// scans, device streams) that has to stop when the user leaves.
    fn build(page: Page, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        match page {
            Page::Home | Page::Devices => {
                let home = cx.new(|cx| {
                    if page == Page::Devices {
                        views::HomeView::devices(window, cx)
                    } else {
                        views::HomeView::new(window, cx)
                    }
                });
                cx.subscribe_in(
                    &home,
                    window,
                    |this, _, event: &views::HomeEvent, window, cx| {
                        let page = match event {
                            views::HomeEvent::OpenPairing => Page::Pairing,
                            views::HomeEvent::OpenDevices => Page::Devices,
                            views::HomeEvent::OpenAccessories => Page::Accessories,
                            views::HomeEvent::BackToSetup => Page::Home,
                        };
                        this.navigate(page, window, cx);
                    },
                )
                .detach();
                home.into()
            }
            Page::Pairing => {
                let pairing = cx.new(|cx| views::PairingView::new(window, cx));
                cx.subscribe_in(
                    &pairing,
                    window,
                    |this, _, _: &views::pairing::PairingEvent, window, cx| {
                        this.navigate(Page::Home, window, cx);
                    },
                )
                .detach();
                pairing.into()
            }
            Page::Accessories => cx.new(|cx| views::AccessoriesView::new(window, cx)).into(),
            Page::Settings => cx.new(|cx| views::SettingsView::new(window, cx)).into(),
        }
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(wizard) = &self.wizard {
            let wizard = wizard.read(cx);
            if wizard.saving || !matches!(wizard.stage, Stage::Setup | Stage::Saved) {
                self.pending_page = Some(page);
                cx.notify();
                return;
            }
        }
        self.finish_calibration(cx);
        self.pending_page = None;
        if self.page == page {
            cx.notify();
            return;
        }
        self.page = page;
        self.view = Self::build(page, window, cx);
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
        cx.observe(&wizard, |_, _, cx| cx.notify()).detach();
        self.calibration = Some(
            cx.new(|cx| CalibrateAutomaticView::new(wizard.clone(), window, cx))
                .into(),
        );
        self.wizard = Some(wizard);
        cx.notify();
    }

    fn begin_manual_calibration(
        &mut self,
        sight_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.calibration.is_some() {
            return;
        }
        self.wizard = None;
        let manual = cx.new(|cx| ManualView::new(sight_only, window, cx));
        self.calibration = Some(manual.into());
        cx.notify();
    }

    fn leave_prompt(&self, p: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let saving = self
            .wizard
            .as_ref()
            .is_some_and(|wizard| wizard.read(cx).saving);
        div().absolute().size_full().flex().items_center().justify_center().bg(gpui::black().opacity(0.6))
            .child(ui::card(p).w_full().max_w(px(480.0)).m_6().gap_4()
                .child(ui::card_title(p, if saving { "Saving calibration…" } else { "Leave calibration?" }))
                .child(div().text_sm().child(if saving { "Wait while Odyssey saves your calibration." } else { "If you leave, Odyssey stops the camera and discards this calibration. Calibrations you already saved are kept." }))
                .child(div().flex().flex_wrap().gap_3()
                    .child(button("keep-calibrating", "Cancel", ButtonKind::Primary, p)
                        .on_click(cx.listener(|this, _, _, cx| { this.pending_page = None; cx.notify(); })))
                    .child(button("leave-calibration", "Leave without saving", ButtonKind::Danger, p).disabled(saving)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let page = this.pending_page.take();
                            this.finish_calibration(cx);
                            if let Some(page) = page { this.navigate(page, window, cx); }
                        })))))
    }
}

/// Points the app palette and the gpui-component widgets at the window's
/// appearance. Other windows read the same globals, so this runs from the main
/// window's observer rather than from any one render.
fn apply_appearance(window: &mut Window, cx: &mut App) {
    cx.set_global(ActivePalette(Palette::for_appearance(window.appearance())));
    gpui::component::Theme::sync_system_appearance(Some(window), cx);
    let input_border = theme::palette(cx).fg_muted.into();
    gpui::component::Theme::update(cx, |theme| theme.colors.input = input_border);
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &theme::palette(cx);
        let links = Page::ALL.into_iter().fold(
            div().flex().flex_col().gap_1().text_sm(),
            |links, (label, page)| {
                let active = self.page == page;
                links.child(
                    div()
                        .id(label)
                        .test_support()
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .aria_selected(active)
                        .flex()
                        .items_center()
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
                        .child(label),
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
            .child(
                button(
                    "change-context",
                    "Change display or tracker",
                    ButtonKind::Ghost,
                    palette,
                )
                .small()
                .on_click(cx.listener(|this, _, window, cx| this.navigate(Page::Home, window, cx))),
            );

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
                    .child(
                        div()
                            .id("page")
                            .flex_1()
                            .min_h_0()
                            .h_0()
                            .overflow_y_scroll()
                            .when(self.calibration.is_some(), Styled::overflow_hidden)
                            .child(content),
                    ),
            )
            .child(self.corruption.clone())
            .children(leave_prompt)
    }
}

struct MainWindow {
    window: gpui::AnyWindowHandle,
    shell: Entity<Shell>,
}

impl gpui::Global for MainWindow {}

/// Brings the main window forward on Home, where Zero lives.
pub(crate) fn show_home(cx: &mut App) {
    let main = cx.global::<MainWindow>();
    let (window, shell) = (main.window, main.shell.clone());
    cx.activate(true);
    let _ = window.update(cx, |_, window, cx| {
        shell.update(cx, |shell, cx| shell.navigate(Page::Home, window, cx));
        window_visibility::raise(window);
    });
}

pub(crate) fn calibrating(cx: &App) -> bool {
    cx.global::<MainWindow>()
        .shell
        .read(cx)
        .calibration
        .is_some()
}

pub(crate) fn activate_main(cx: &mut App) {
    let window = cx.global::<MainWindow>().window;
    cx.activate(true);
    let _ = window.update(cx, |_, window, _| window_visibility::raise(window));
}

pub(crate) fn show_calibration(args: Option<cli::CalibrateArgs>, cx: &mut App) {
    let main = cx.global::<MainWindow>();
    let (window, shell) = (main.window, main.shell.clone());
    // Deferred effects can flush inside an X11 platform borrow, so this waits for the next
    // executor turn.
    cx.spawn(async move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.begin_calibration(args, window, cx));
            window_visibility::raise(window);
        });
    })
    .detach();
}
/// Opens manual calibration: the screen and one tracker, or with `sight_only` just the tracker's
/// sight offset on a display that is already calibrated.
pub(crate) fn show_manual_calibration(sight_only: bool, cx: &mut App) {
    let main = cx.global::<MainWindow>();
    let (window, shell) = (main.window, main.shell.clone());
    cx.spawn(async move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.begin_manual_calibration(sight_only, window, cx);
            });
            window_visibility::raise(window);
        });
    })
    .detach();
}

pub(crate) fn finish_calibration(cx: &mut App) {
    let main = cx.global::<MainWindow>();
    let (window, shell) = (main.window, main.shell.clone());
    let _ = window.update(cx, |_, window, cx| {
        shell.update(cx, |shell, cx| shell.navigate(shell.page, window, cx));
        window_visibility::raise(window);
    });
}

/// Opens the main window and starts the services behind it.
pub(crate) fn launch(cx: &mut App) {
    gpui::init(cx);
    theme::load_ui_font(cx);
    cx.set_global(ActivePalette(Palette::for_appearance(
        cx.window_appearance(),
    )));
    cx.set_global(UiStateWriter::start());
    cx.spawn(async |cx| {
        let preference = runtime::spawn(async {
            odyssey_hub_common::config::ui_state_async()
                .await
                .into_value()
                .reduce_motion
        })
        .await;
        if let Ok(Some(preference)) = preference {
            cx.update(|cx| cx.set_reduce_motion(preference));
        }
    })
    .detach();

    let (server_ready_tx, server_ready) = watch::channel(false);
    let hub = cx.new(|cx| Hub::new(server_ready, cx));
    cx.set_global(HubHandle(hub));
    let workspace = cx.new(Workspace::new);
    cx.set_global(WorkspaceHandle(workspace));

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
    let opening = gpui::open_window(options, cx, |window, cx| {
        window.on_window_should_close(cx, |window, _cx| {
            #[cfg(windows)]
            tray::hide_to_tray(window, _cx);
            #[cfg(not(windows))]
            window.minimize_window();
            false
        });
        cx.new(|cx| Shell::new(window, cx))
    });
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

    let corruption = shell.read(cx).corruption.clone();
    cx.set_global(MainWindow { window, shell });
    crate::remote::init(cx);
    let cancel = CancellationToken::new();
    tray::start(cancel.clone(), window, cx);
    start_server(window, corruption, &cancel, server_ready_tx, cx);

    if cli::has_pending_calibrate() {
        views::calibrate::automatic::open(cli::take_pending_calibrate(), cx);
    }
}

/// Runs the hub server for the life of the app and applies its status to the
/// window. Another instance owning the hub closes this one.
fn start_server(
    window: gpui::AnyWindowHandle,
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
                ShellMessage::BringToFront => {
                    cx.update(|cx| {
                        cx.activate(true);
                        let _ = window.update(cx, |_, window, _| window_visibility::raise(window));
                    });
                }
                ShellMessage::Exit(ServerExit::AnotherInstanceRunning) => {
                    tracing::info!("Closing app due to another instance running");
                    cx.update(|cx| cx.quit());
                    return;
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
    corruption.update(cx, |modal, cx| modal.show(corruptions, cx));
}
