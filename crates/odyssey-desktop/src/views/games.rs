//! The Games page: the games made for Odyssey trackers, and adding one from a zip file.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, TestSupportExt as _,
    Window, div, px,
};
use odyssey_common::ScreenId;

use crate::components::ui::{
    self, AlertKind, Button, ButtonKind, alert, button, card, card_title, page, progress_bar,
};
use crate::games::{Action, Catalog, FileStep, Games, Installed, Job, Listed, Pending, Reason};
use crate::hub::HubHandle;
use crate::screen_groups::ScreenGroups;
use crate::theme::{PALETTE, Palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::moves::{done_notice, names};
use crate::workspace::WorkspaceHandle;

/// The address shown to a computer that can't download games.
const GAMES_PAGE: &str = "https://github.com/odysseyarm";

/// The page asks the shell to open Home, where a display is given its screen.
pub(crate) struct OpenHome;

pub(crate) struct GamesView {
    games: Entity<Games>,
    groups: Entity<ScreenGroups>,
    /// What the last Play did about trackers on another screen.
    trackers: Trackers,
}

/// Trackers that can't aim at a game's screen where they are.
enum Trackers {
    /// Nothing to say.
    Fine,
    /// This game waits for an answer whether to move them.
    Ask(String),
    /// They were moved for this game.
    Moved(String),
}

impl EventEmitter<OpenHome> for GamesView {}

impl GamesView {
    pub(crate) fn new(cx: &mut Context<'_, Self>) -> Self {
        let games = Games::global(cx);
        cx.observe(&games, |_, _, cx| cx.notify()).detach();
        games.update(cx, Games::load_list);
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let hub = cx.global::<HubHandle>().0.clone();
        let groups = cx.new(|cx| ScreenGroups::new(hub, workspace, cx));
        cx.observe(&groups, |_, _, cx| cx.notify()).detach();
        Self {
            games,
            groups,
            trackers: Trackers::Fine,
        }
    }

    /// The screen that `id` plays on, and the connected trackers that can't aim at it.
    fn elsewhere(&self, id: &str, cx: &App) -> Option<(ScreenId, Vec<[u8; 6]>)> {
        let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
        let games = self.games.read(cx);
        let screen = games.screen_for(id, &workspace.saved_calibration_ids)?;
        let groups = self.groups.read(cx);
        groups.group_with(screen)?;
        let trackers = groups.elsewhere(screen);
        (!trackers.is_empty()).then_some((screen, trackers))
    }

    /// Starts a game. A tracker that can't aim at its screen comes along. With several trackers
    /// connected, someone else may be using them, so the page asks first.
    fn play(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        self.trackers = Trackers::Fine;
        if self.elsewhere(id, cx).is_none() {
            self.start(id, cx);
        } else if self.groups.read(cx).views().count() > 1 {
            self.trackers = Trackers::Ask(id.to_owned());
        } else {
            self.move_and_play(id, cx);
        }
        cx.notify();
    }

    fn move_and_play(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        self.trackers = Trackers::Moved(id.to_owned());
        if let Some((screen, trackers)) = self.elsewhere(id, cx) {
            self.groups.update(cx, |groups, cx| {
                if let Some(group) = groups.group_with(screen).map(|group| group.id) {
                    groups.move_trackers(trackers, group, cx);
                }
            });
        }
        self.start(id, cx);
    }

    fn start(&self, id: &str, cx: &mut Context<'_, Self>) {
        self.games.update(cx, |games, cx| games.play(id, cx));
    }

    /// The question about trackers on another screen, or what moving them did.
    fn trackers_step(&self, id: &str, p: &Palette, cx: &Context<'_, Self>) -> Option<AnyElement> {
        match &self.trackers {
            Trackers::Ask(asking) if asking == id => {
                let (screen, trackers) = self.elsewhere(id, cx)?;
                Some(Self::question(id, screen, &trackers, p, cx))
            }
            Trackers::Moved(moved) if moved == id => {
                let groups = self.groups.read(cx);
                if groups.pending() {
                    return None;
                }
                match groups.error() {
                    Some(error) => {
                        Some(alert(AlertKind::Danger, p, error.to_owned()).into_any_element())
                    }
                    None => done_notice(&self.groups, p, cx).map(IntoElement::into_any_element),
                }
            }
            _ => None,
        }
    }

    fn question(
        id: &str,
        screen: ScreenId,
        trackers: &[[u8; 6]],
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let (verb, them) = if trackers.len() == 1 {
            ("is", "it")
        } else {
            ("are", "them")
        };
        let (with, without) = (id.to_owned(), id.to_owned());
        let answers = div().flex().flex_wrap().gap_3();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(div().child(format!(
                "{} {verb} on another screen and can't aim at {}.",
                names(trackers, cx),
                screen_label(screen)
            )))
            .child(
                answers
                    .child(
                        button(
                            key("move-play", id),
                            format!("Move {them} and play"),
                            ButtonKind::Primary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| this.move_and_play(&with, cx))),
                    )
                    .child(
                        button(
                            key("just-play", id),
                            "Play without moving",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trackers = Trackers::Fine;
                            this.start(&without, cx);
                            cx.notify();
                        })),
                    ),
            )
            .into_any_element()
    }

    fn on_click(
        &self,
        button: Button,
        run: impl Fn(&mut Games, &mut Context<'_, Games>) + 'static,
    ) -> Button {
        let games = self.games.clone();
        button.on_click(move |_, _, cx| games.update(cx, |games, cx| run(games, cx)))
    }

    fn add_button(&self, games: &Games, kind: ButtonKind, p: &Palette) -> Button {
        self.on_click(
            button("add-from-file", "Add from file", kind, p).disabled(!games.can_add_file()),
            Games::add_from_file,
        )
    }

    fn file_step(&self, games: &Games, p: &Palette) -> Option<AnyElement> {
        match &games.file {
            FileStep::Idle => None,
            FileStep::Checking => Some(muted(p, "Checking the file…").into_any_element()),
            FileStep::Confirm(pending) => Some(self.confirmation(pending, p)),
            FileStep::Failed { file_name, failure } => Some(
                alert(
                    AlertKind::Danger,
                    p,
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(format!("Couldn't add {file_name}. {}", failure.advice()))
                        .child(div().text_xs().child(failure.detail.clone()))
                        .child(self.on_click(
                            button("close-file-error", "Close", ButtonKind::Secondary, p).small(),
                            Games::dismiss_file,
                        )),
                )
                .into_any_element(),
            ),
        }
    }

    fn confirmation(&self, pending: &Pending, p: &Palette) -> AnyElement {
        let manifest = &pending.manifest;
        let mut body = card(p)
            .id("confirm-game")
            .test_support()
            .gap_2()
            .child(card_title(p, "Add this game?"));
        if !pending.verified {
            body = body.child(div().text_sm().child(format!(
                "Odyssey couldn't verify {}. It says it is {} {}. Add it only if you trust where \
                 it came from.",
                pending.file_name, manifest.name, manifest.version
            )));
        }
        if let Some(installed) = &pending.older_than {
            body = body.child(div().text_sm().text_color(p.warning_ink).child(format!(
                "This file has version {}, which is older than the installed version {installed}.",
                manifest.version
            )));
        }
        body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(self.on_click(
                    button("confirm-add", "Add game", ButtonKind::Primary, p),
                    Games::confirm_file,
                ))
                .child(self.on_click(
                    button("cancel-add", "Cancel", ButtonKind::Secondary, p),
                    Games::dismiss_file,
                )),
        )
        .into_any_element()
    }

    /// How to add a game when the list can't be used. It is the main action until there is a game
    /// to play.
    fn file_card(&self, games: &Games, p: &Palette) -> Option<AnyElement> {
        let (reason, failure) = match &games.catalog {
            Catalog::Offline => ("Offline mode is on.", None),
            Catalog::NoDownload => ("This copy of Odyssey doesn't download games.", None),
            Catalog::Failed(failure) => ("Couldn't load the list of games.", Some(failure)),
            Catalog::Loading | Catalog::Loaded(_) => return None,
        };
        let kind = if games
            .installed
            .as_ref()
            .is_some_and(|games| !games.is_empty())
        {
            ButtonKind::Secondary
        } else {
            ButtonKind::Primary
        };
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .child(self.add_button(games, kind, p));
        if failure.is_some() {
            buttons = buttons.child(self.on_click(
                button("reload-games", "Try again", ButtonKind::Secondary, p),
                Games::load_list,
            ));
        }
        let mut body = card(p)
            .gap_2()
            .child(card_title(p, "Add a game from a file"))
            .child(div().text_sm().child(reason));
        if let Some(failure) = failure {
            body = body.child(muted(p, failure.detail.clone()).text_xs());
        }
        Some(
            body.child(div().text_sm().child(format!(
                "Download the game's zip file from {GAMES_PAGE} on a computer with internet \
                 access, copy it to this computer, then select Add from file."
            )))
            .child(buttons)
            .into_any_element(),
        )
    }

    /// The buttons that pick a game's screen, when more than one screen is calibrated.
    fn screen_choice(&self, games: &Games, id: &str, p: &Palette, cx: &App) -> Option<gpui::Div> {
        let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
        let calibrated = &workspace.saved_calibration_ids;
        if calibrated.len() < 2 {
            return None;
        }
        let chosen = games.screen_for(id, calibrated);
        let buttons = calibrated.iter().map(|&screen| {
            let kind = ButtonKind::choice(chosen == Some(screen));
            let game = id.to_owned();
            let label = workspace.screen_name(screen, cx);
            self.on_click(
                button(key(&format!("screen-{}", screen.get()), id), label, kind, p),
                move |games, cx| games.choose_screen(&game, screen, cx),
            )
        });
        let choice = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(muted(p, "Play on"))
            .child(ui::choices(p, buttons));
        Some(choice)
    }

    /// Says that the screen `id` is set to play on has no display.
    fn missing_display(
        games: &Games,
        id: &str,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
        if workspace.calibration_loading || workspace.calibration_error.is_some() {
            return None;
        }
        let screen = games.screen_for(id, &workspace.saved_calibration_ids)?;
        if workspace.display_of_screen(screen, cx).is_some() {
            return None;
        }
        let line = format!(
            "{} has no display. Choose it on Home.",
            screen_label(screen)
        );
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(muted(p, line))
                .child(
                    button(key("home", id), "Go to Home", ButtonKind::Ghost, p)
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenHome))),
                ),
        )
    }

    fn row(&self, games: &Games, id: &str, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let listed = games.listed().iter().find(|game| game.id == id);
        let installed = games.installed_game(id);
        let running = games.jobs.get(id);
        let failed = games.failures.get(id);
        let name = listed
            .map(|game| &game.name)
            .or(installed.map(|game| &game.name))
            .or(running.map(|running| &running.name))
            .cloned()
            .unwrap_or_default();

        let mut heading = div()
            .flex_1()
            .min_w(px(260.0))
            .child(card_title(p, name.clone()));
        if let Some(game) = listed {
            heading = heading.child(muted(p, game.summary.clone()));
        }
        let mut actions = div().flex_none().flex().flex_wrap().gap_3();
        let mut more = Vec::new();
        match running.map(|running| &running.job) {
            Some(Job::Downloading {
                received, total, ..
            }) => {
                let percent = received.saturating_mul(100) / (*total).max(1);
                let game = id.to_owned();
                heading = heading.child(muted(
                    p,
                    format!(
                        "Downloading… {} of {}",
                        received / BYTES_PER_MB,
                        megabytes(*total)
                    ),
                ));
                let percent = usize::try_from(percent).unwrap_or(100);
                more.push(progress_bar(p, percent).into_any_element());
                actions = actions.child(self.on_click(
                    button(key("cancel", id), "Cancel", ButtonKind::Secondary, p),
                    move |games, _| games.cancel(&game),
                ));
            }
            Some(Job::Installing) => heading = heading.child(muted(p, "Installing…")),
            Some(Job::Removing) => heading = heading.child(muted(p, "Removing…")),
            None => {
                heading = heading.child(muted(p, status(listed, installed)));
                if installed.is_some() {
                    let choice = self.screen_choice(games, id, p, cx);
                    more.extend(choice.map(IntoElement::into_any_element));
                    let missing = Self::missing_display(games, id, p, cx);
                    more.extend(missing.map(IntoElement::into_any_element));
                }
                actions = actions.children(self.actions(games, id, listed, installed, p, cx));
                more.extend(self.trackers_step(id, p, cx));
            }
        }
        if let Some((action, failure)) = failed {
            let verb = match action {
                Action::Install => "install",
                Action::Update => "update",
                Action::Remove => "remove",
                Action::Play => "start",
            };
            let message = match failure.reason {
                Reason::Crashed => format!("{name} closed unexpectedly."),
                _ => format!("Couldn't {verb} {name}. {}", failure.advice()),
            };
            more.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .text_color(p.danger_ink)
                    .child(message)
                    .child(div().text_xs().child(failure.detail.clone()))
                    .into_any_element(),
            );
        }
        card(p)
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(heading.flex().flex_col().gap_1())
                    .child(actions),
            )
            .children(more)
            .into_any_element()
    }

    fn actions(
        &self,
        games: &Games,
        id: &str,
        listed: Option<&Listed>,
        installed: Option<&Installed>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Vec<Button> {
        let failed = games.failures.get(id).map(|(action, _)| *action);
        let install = |action: Action, label: &'static str, kind: ButtonKind| {
            let label = if failed == Some(action) {
                "Try again"
            } else {
                label
            };
            let game = id.to_owned();
            self.on_click(
                button(key("install", id), label, kind, p),
                move |games, cx| games.install(&game, cx),
            )
        };
        let downloadable = listed.filter(|game| game.build.is_some());
        let Some(installed) = installed else {
            let offer =
                downloadable.map(|_| install(Action::Install, "Install", ButtonKind::Primary));
            return offer.into_iter().collect();
        };
        let game = id.to_owned();
        let play = button(key("play", id), "Play", ButtonKind::Primary, p)
            .on_click(cx.listener(move |this, _, _, cx| this.play(&game, cx)));
        let update = downloadable
            .filter(|game| newer(game, installed))
            .map(|_| install(Action::Update, "Update", ButtonKind::Secondary));
        let game = id.to_owned();
        let remove = self.on_click(
            button(key("remove", id), "Remove", ButtonKind::Secondary, p),
            move |games, cx| games.remove(&game, cx),
        );
        std::iter::once(play)
            .chain(update)
            .chain([remove])
            .collect()
    }
}

const BYTES_PER_MB: u64 = 1_000_000;

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(BYTES_PER_MB))
}

fn newer(listed: &Listed, installed: &Installed) -> bool {
    listed.version.cmp_precedence(&installed.version).is_gt()
}

/// The line under a game's name while nothing is running for it.
fn status(listed: Option<&Listed>, installed: Option<&Installed>) -> String {
    let build = listed.and_then(|game| game.build.as_ref());
    match installed {
        Some(installed) => match listed.filter(|game| newer(game, installed)).zip(build) {
            Some((game, build)) => format!(
                "Version {} installed. Version {} is available ({} download).",
                installed.version,
                game.version,
                megabytes(build.size)
            ),
            None => format!("Version {} installed", installed.version),
        },
        None => build.map_or_else(
            || "Not available for this computer".to_owned(),
            |build| format!("Download size: {}", megabytes(build.size)),
        ),
    }
}

fn key(action: &str, id: &str) -> SharedString {
    format!("{action}-{id}").into()
}

fn muted(p: &Palette, text: impl Into<SharedString>) -> gpui::Div {
    div().text_sm().text_color(p.fg_muted).child(text.into())
}

/// Listed games in the list's order, then any other game that is installed or being installed.
fn row_ids(games: &Games) -> Vec<&str> {
    let Some(installed) = &games.installed else {
        return Vec::new();
    };
    let mut ids: Vec<&str> = games.listed().iter().map(|game| game.id.as_str()).collect();
    let others = installed
        .iter()
        .map(|game| game.id.as_str())
        .chain(games.jobs.keys().map(String::as_str));
    for id in others {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

impl Render for GamesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &PALETTE;
        let games = self.games.read(cx);
        let mut children: Vec<AnyElement> = Vec::new();
        children.extend(self.file_step(games, p));
        children.extend(self.file_card(games, p));
        let ids = row_ids(games);
        children.extend(ids.iter().map(|id| self.row(games, id, p, cx)));
        match &games.catalog {
            Catalog::Loading => {
                children.push(muted(p, "Checking for games…").into_any_element());
            }
            Catalog::Loaded(_) if ids.is_empty() => {
                children.push(muted(p, "No games are available yet.").into_any_element());
            }
            _ => {}
        }
        if matches!(games.catalog, Catalog::Loading | Catalog::Loaded(_)) {
            children.push(
                div()
                    .flex()
                    .child(self.add_button(games, ButtonKind::Ghost, p).small())
                    .into_any_element(),
            );
        }
        page(
            p,
            "Games",
            Some("Games made for Odyssey trackers.".into()),
            children,
        )
        .id("games")
        .test_support()
    }
}
