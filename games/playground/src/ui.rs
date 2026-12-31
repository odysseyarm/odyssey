//! Menus, the connection screen and the HUD. A screen is rebuilt when what it lists changes, and
//! `Live` texts are refreshed every frame in between.

use std::borrow::Cow;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use odyssey_common::ScreenId;
use odyssey_hub_client::session::Desktop;
use odyssey_hub_common::device::DeviceGate;

use crate::dungeon::{
    ROOMS, Run, Shade, Site, Strength, THREATS, ThreatMark, ThreatRing, Trough, Wound,
};
use crate::game::{Action, Screen};
use crate::plates::{LABEL_GAP, LABEL_WIDTH, Plate};
use crate::players::{Hub, Mouse, ReadInput, Shooter, Shot, Target, Tracker, Zero, aims};
use crate::range::{Command, Hits, Place, Range, Targets};
use crate::roster::Roster;
use crate::rules::{Mode, ROUND_SECONDS, Round, STEADY_SHOTS, Score};
use crate::settings::{Setting, Settings};
use crate::shotgun::{self, CLAYS, Clays, Load, STAGES, Shells};
use crate::theme::{self, Fonts};
use crate::trace::Supported;
use crate::window::{Pane, aspect, screen_point};

/// A button that was shot, clicked or chosen with the keyboard.
#[derive(Message, Debug, Clone, Copy)]
pub(crate) struct Press(pub(crate) Action);

/// The button the keyboard is on.
#[derive(Resource, Debug, Default)]
pub(crate) struct Focus(pub(crate) Option<usize>);

#[derive(Component)]
struct Root;

#[derive(Component)]
pub(crate) struct Choice {
    index: usize,
    primary: bool,
    /// Shows that this choice is in effect.
    on: bool,
}

#[derive(Component, Clone, Copy)]
enum Live {
    Clock,
    /// The seconds until the start, and later that the time is up.
    Countdown,
    Score(Shooter),
    /// Shots left in Steady, or how it ended.
    Left(Shooter),
    Number(Shooter),
    Closing,
    Tracker(Shooter),
    /// The state of a tracker in a range.
    Aiming(Shooter),
    /// The hits of a player in a range.
    Hits(Shooter),
    /// The load and target of a shotgun round, or the stand of a clays round.
    Stage,
    /// Distance of the shotgun target, or how the clays fly.
    Yards,
    Shells(Shooter),
    /// The number of the room in the dungeon.
    Room,
    /// What to do now in the dungeon.
    Goal,
    Hearts,
}

#[derive(Component)]
struct Crosshair {
    shooter: Shooter,
    color: Color,
}

/// A dot that travels along a link of the connection picture.
#[derive(Component)]
struct Packet {
    offset: f32,
    link: Hop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hop {
    TrackerToDesktop,
    DesktopToGame,
}

#[derive(Component)]
struct Pulse;

#[derive(Component)]
pub(crate) struct Popup {
    age: f32,
}

impl Popup {
    pub(crate) fn bundle(aim: Vec2, points: u32, skips: u32, color: Color) -> impl Bundle {
        let skip = if skips > 0 { " skip shot" } else { "" };
        Self::note(aim, format!("+{points}{skip}"), color)
    }

    pub(crate) fn note(aim: Vec2, text: String, color: Color) -> impl Bundle {
        (
            Self { age: 0.0 },
            Text::new(text),
            TextFont {
                font_size: FontSize::Vh(theme::BODY * 1.4),
                ..default()
            },
            TextColor(color),
            TextShadow::default(),
            Node {
                position_type: PositionType::Absolute,
                left: percent(aim.x * 100.0 + 1.5),
                top: percent(aim.y * 100.0 - 5.0),
                ..default()
            },
        )
    }
}

/// A sign in the scene. Its middle is at the point that `left` and `top` give.
pub(crate) fn tag(text: &str) -> impl Bundle {
    const WIDTH: f32 = 50.0;
    (
        Visibility::Hidden,
        Node {
            position_type: PositionType::Absolute,
            width: vh(WIDTH),
            margin: UiRect::left(vh(-WIDTH / 2.0)),
            justify_content: JustifyContent::Center,
            ..default()
        },
        children![(
            label(Node::default()),
            children![(
                Text::new(text),
                TextFont {
                    font_size: FontSize::Vh(theme::BODY),
                    ..default()
                },
                TextColor(theme::FG_STRONG),
            )],
        )],
    )
}

/// Shows where a shot met a plate. The plates are at the glass and the view is still, so a point
/// on the screen stays on the plate. Several players' marks have numbers, because color alone
/// would not tell them apart.
pub(crate) fn mark(aim: Vec2, number: Option<usize>, color: Color) -> impl Bundle {
    const SIZE: f32 = 2.8;
    (
        Node {
            position_type: PositionType::Absolute,
            left: percent(aim.x * 100.0),
            top: percent(aim.y * 100.0),
            margin: UiRect::new(vh(-SIZE / 2.0), Val::ZERO, vh(-SIZE / 2.0), Val::ZERO),
            width: vh(SIZE),
            height: vh(SIZE),
            border: vh(0.3).all(),
            border_radius: BorderRadius::MAX,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        BackgroundColor(color),
        BorderColor::from(theme::ON_ACCENT),
        children![(
            Text::new(number.map_or_else(String::new, |number| number.to_string())),
            TextFont {
                font_size: FontSize::Vh(1.8),
                ..default()
            },
            TextColor(theme::ON_ACCENT),
        )],
    )
}

pub(crate) struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Focus>()
            .init_resource::<Fonts>()
            .add_message::<Press>()
            .add_systems(PreUpdate, press.after(ReadInput))
            .add_systems(
                PostUpdate,
                (
                    rebuild,
                    // It fills the texts that `rebuild` left empty, so they never show like that.
                    refresh,
                    (
                        paint_buttons,
                        place_crosshairs,
                        animate_link,
                        animate_popups,
                    ),
                )
                    .chain()
                    .before(bevy::ui::UiSystems::Prepare),
            );
    }
}

/// Whether an aim or a shot is on a button.
pub(crate) fn on_button(
    window: &Window,
    aim: Vec2,
    (node, at): (&ComputedNode, &UiGlobalTransform),
) -> bool {
    node.contains_point(*at, aim * window.physical_size().as_vec2())
}

fn press(
    screen: Res<State<Screen>>,
    window: Single<&Window>,
    keys: Res<ButtonInput<KeyCode>>,
    mut shots: MessageReader<Shot>,
    mut focus: ResMut<Focus>,
    buttons: Query<(&Choice, &Action, &ComputedNode, &UiGlobalTransform)>,
    mut presses: MessageWriter<Press>,
) {
    if !screen.traits().buttons {
        shots.clear();
        return;
    }
    for shot in shots.read() {
        let hit = buttons
            .iter()
            .find(|(_, _, node, at)| on_button(&window, shot.aim, (node, at)));
        if let Some((_, action, ..)) = hit {
            presses.write(Press(*action));
        }
    }
    let count = buttons.iter().len();
    if count == 0 {
        return;
    }
    let forward = [KeyCode::ArrowDown, KeyCode::ArrowRight, KeyCode::Tab];
    let back = [KeyCode::ArrowUp, KeyCode::ArrowLeft];
    if keys.any_just_pressed(forward) {
        focus.0 = Some(focus.0.map_or(0, |index| (index + 1) % count));
    } else if keys.any_just_pressed(back) {
        focus.0 = Some(
            focus
                .0
                .map_or(count - 1, |index| (index + count - 1) % count),
        );
    } else if keys.any_just_pressed([KeyCode::Enter, KeyCode::Space]) {
        let chosen = buttons.iter().find(|(choice, ..)| {
            focus
                .0
                .map_or(choice.primary, |index| choice.index == index)
        });
        if let Some((_, action, ..)) = chosen {
            presses.write(Press(*action));
        }
    }
}

/// The inputs of a screen's nodes. The nodes are rebuilt when one changes.
#[derive(PartialEq, Clone)]
struct Layout {
    screen: Screen,
    settings: Settings,
    desktop: Desktop,
    target: Target,
    /// The game knows where its window is.
    placed: bool,
    /// Why nobody plays the game.
    nobody: Option<Notice>,
    screens: [bool; ScreenId::COUNT],
    trackers: Vec<(String, bool, DeviceGate)>,
    /// The players of the game that runs, with their numbers.
    players: Vec<(Shooter, Option<usize>)>,
    /// Everyone on the range. Its controls stay in place while a tracker is not aimed.
    invited: Vec<Shooter>,
    /// Empty outside a round of Steady.
    plates: Vec<Plate>,
    range: Range,
    zeroing: bool,
    standing: bool,
    /// The last enemy is in the room.
    boss: bool,
    winners: Vec<Shooter>,
    closing: bool,
    aspect: f32,
}

struct Builder<'a> {
    fonts: &'a Fonts,
    buttons: usize,
}

impl Builder<'_> {
    fn text(&self, value: impl Into<String>, size: f32, color: Color, bold: bool) -> impl Bundle {
        let font = match (bold, size >= theme::TITLE) {
            (true, true) => &self.fonts.bold,
            (true, false) => &self.fonts.semibold,
            _ => &self.fonts.regular,
        };
        (
            Text::new(value),
            TextFont {
                font: font.clone().into(),
                font_size: FontSize::Vh(size),
                ..default()
            },
            TextColor(color),
        )
    }

    fn button(
        &mut self,
        parent: &mut ChildSpawnerCommands,
        label: &str,
        action: Action,
        primary: bool,
    ) {
        self.sized_button(
            parent,
            label,
            action,
            primary,
            vh(theme::BUTTON_HEIGHT),
            vh(4.5),
        );
    }

    /// What every button has. The keys step through the buttons by index, so each needs its own.
    fn choice(&mut self, action: Action, primary: bool, on: bool) -> impl Bundle + use<> {
        let index = self.buttons;
        self.buttons += 1;
        (
            Choice { index, primary, on },
            action,
            BackgroundColor(theme::MENU),
            BorderColor::from(theme::LINE_STRONG),
            Outline {
                width: vh(0.4),
                offset: vh(0.4),
                color: Color::NONE,
            },
        )
    }

    fn sized_button(
        &mut self,
        parent: &mut ChildSpawnerCommands,
        label: &str,
        action: Action,
        primary: bool,
        height: Val,
        padding: Val,
    ) {
        let color = if primary {
            theme::ON_ACCENT
        } else {
            theme::FG_STRONG
        };
        parent
            .spawn((
                self.choice(action, primary, false),
                Node {
                    height,
                    min_width: height,
                    padding: UiRect::horizontal(padding),
                    border: vh(0.3).all(),
                    border_radius: BorderRadius::MAX,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    ..default()
                },
            ))
            .with_child(self.text(label, theme::BODY, color, true));
    }

    /// Opens one of the pages that belong together.
    fn tab(&mut self, parent: &mut ChildSpawnerCommands, label: &str, page: Screen, open: bool) {
        let color = if open {
            theme::ON_ACCENT
        } else {
            theme::FG_STRONG
        };
        parent
            .spawn((
                self.choice(Action::Open(page), false, open),
                Node {
                    height: vh(theme::STEPPER),
                    padding: UiRect::horizontal(vh(3.0)),
                    border: vh(0.3).all(),
                    border_radius: BorderRadius::MAX,
                    align_items: AlignItems::Center,
                    ..default()
                },
            ))
            .with_child(self.text(label, theme::BODY, color, true));
    }

    /// A small button for the controls of a range, with its key.
    fn control(
        &mut self,
        parent: &mut ChildSpawnerCommands,
        label: &str,
        key: &str,
        action: Action,
        on: bool,
    ) {
        let (color, key_color) = if on {
            (theme::ON_ACCENT, theme::ON_ACCENT)
        } else {
            (theme::FG_STRONG, theme::FG_MUTED)
        };
        parent
            .spawn((
                self.choice(action, false, on),
                Node {
                    height: vh(5.6),
                    padding: UiRect::horizontal(vh(1.8)),
                    border: vh(0.25).all(),
                    border_radius: BorderRadius::MAX,
                    justify_content: JustifyContent::Center,
                    ..row(1.0)
                },
            ))
            .with_children(|button| {
                button.spawn(self.text(label, theme::CAPTION, color, true));
                if !key.is_empty() {
                    button.spawn(self.text(key, theme::CAPTION * 0.8, key_color, false));
                }
            });
    }

    fn card(
        &mut self,
        parent: &mut ChildSpawnerCommands,
        action: Action,
        [name, summary, length]: [&str; 3],
    ) {
        parent
            .spawn((
                self.choice(action, false, false),
                Node {
                    min_height: vh(26.0),
                    padding: vh(2.2).all(),
                    border: vh(0.3).all(),
                    border_radius: BorderRadius::all(vh(1.6)),
                    ..column(1.0)
                },
            ))
            .with_children(|card| {
                card.spawn(self.text(name, theme::TITLE, theme::FG_STRONG, true));
                card.spawn(self.text(summary, theme::BODY, theme::FG, false));
                card.spawn(self.text(length, theme::CAPTION, theme::ACCENT, true));
            });
    }
}

fn column(gap: f32) -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        row_gap: vh(gap),
        ..default()
    }
}

fn row(gap: f32) -> Node {
    Node {
        column_gap: vh(gap),
        align_items: AlignItems::Center,
        ..default()
    }
}

fn backed(node: Node, color: Color) -> impl Bundle {
    (
        Node {
            padding: vh(3.0).all(),
            border_radius: BorderRadius::all(vh(1.6)),
            ..node
        },
        BackgroundColor(color),
    )
}

/// Holds a menu. Almost solid, so the scene does not compete with the text.
fn panel(node: Node) -> impl Bundle {
    backed(node, theme::MENU)
}

/// Holds a label over the scene, which shows through.
fn label(node: Node) -> impl Bundle {
    backed(node, theme::BACKING)
}

/// The game that is played, or whose results show. Starting one removes the last.
#[derive(SystemParam)]
struct Played<'w> {
    round: Option<Res<'w, Round>>,
    run: Option<Res<'w, Run>>,
    paper: Option<Res<'w, shotgun::Round>>,
    clays: Option<Res<'w, Clays>>,
}

impl Played<'_> {
    fn current(&self) -> Option<Game<'_>> {
        let round = self.round.as_deref().map(Game::Round);
        let run = self.run.as_deref().map(Game::Run);
        let paper = self.paper.as_deref().map(Game::Paper);
        round
            .or(run)
            .or(paper)
            .or(self.clays.as_deref().map(Game::Clays))
    }
}

#[derive(Clone, Copy)]
enum Game<'a> {
    Round(&'a Round),
    Run(&'a Run),
    Paper(&'a shotgun::Round),
    Clays(&'a Clays),
}

impl<'a> Game<'a> {
    fn roster(self) -> &'a Roster {
        match self {
            Self::Round(round) => &round.roster,
            Self::Run(run) => &run.group.roster,
            Self::Paper(round) => &round.roster,
            Self::Clays(clays) => &clays.roster,
        }
    }

    fn shells(self) -> Option<&'a Shells> {
        match self {
            Self::Paper(round) => Some(&round.shells),
            Self::Clays(clays) => Some(&clays.shells),
            Self::Round(_) | Self::Run(_) => None,
        }
    }

    fn points(self, shooter: Shooter) -> String {
        let score = self.roster().score_of(shooter);
        let points = score.map_or(0, |score| score.points);
        match (self, score.map_or(1, Score::multiplier)) {
            (Self::Round(_), times) if times > 1 => format!("{points} ×{times}"),
            _ => points.to_string(),
        }
    }

    /// A warning before the game goes on without the players.
    fn closing(self) -> Option<String> {
        let (left, what) = match self {
            Self::Round(round) => (round.closing()?, "Ending"),
            Self::Paper(round) => (round.closing()?, "Moving on"),
            Self::Run(_) | Self::Clays(_) => return None,
        };
        Some(format!("Nobody is shooting. {what} in {:.0}", left.ceil()))
    }
}

fn rebuild(
    mut commands: Commands,
    screen: Res<State<Screen>>,
    settings: Res<Settings>,
    hub: Res<Hub>,
    played: Played,
    fonts: Res<Fonts>,
    supported: Res<Supported>,
    range: Res<Range>,
    window: Single<&Window>,
    roots: Query<Entity, With<Root>>,
    mut built: Local<Option<Layout>>,
) {
    let game = played.current();
    let steady = played
        .round
        .as_deref()
        .filter(|round| *screen.get() == Screen::Playing && round.mode() == Mode::Steady);
    let layout = Layout {
        plates: steady.map_or_else(Vec::new, Round::plates),
        range: range.clone(),
        zeroing: hub.trackers.iter().any(Tracker::counting),
        standing: hub.standing().is_some(),
        boss: played
            .run
            .as_ref()
            .is_some_and(|run| run.room.number == ROOMS),
        winners: steady.map_or_else(Vec::new, Round::winners),
        closing: steady.is_some_and(|round| round.closing().is_some()),
        aspect: aspect(&window),
        screen: *screen.get(),
        settings: settings.clone(),
        desktop: hub.desktop,
        target: hub.target,
        placed: hub.pane != Pane::Unknown,
        nobody: nobody(&hub, &settings).filter(|_| screen.traits().game),
        screens: hub.calibrated(),
        trackers: hub
            .trackers
            .iter()
            .map(|t| (hub.name(Shooter::Tracker(t.uuid)), t.wireless, t.gate))
            .collect(),
        players: match game.filter(|_| screen.traits().game).map(Game::roster) {
            Some(roster) => roster
                .players()
                .map(|player| (player, roster.number(player)))
                .collect(),
            None => Vec::new(),
        },
        invited: hub.invited(&settings),
    };
    if built.as_ref() == Some(&layout) {
        return;
    }
    for root in &roots {
        commands.entity(root).despawn();
    }
    let mut ui = Builder {
        fonts: &fonts,
        buttons: 0,
    };
    commands
        .spawn((
            Root,
            Node {
                width: percent(100),
                height: percent(100),
                padding: UiRect::axes(vw(5.0), vh(5.0)),
                justify_content: JustifyContent::SpaceBetween,
                ..default()
            },
        ))
        .with_children(|root| match layout.screen {
            Screen::Title => title(root, &mut ui, &hub, &settings),
            Screen::Games => games(root, &mut ui, problem(&hub, &settings)),
            Screen::Connection => connection(root, &mut ui, &hub, &settings),
            Screen::Settings => options(root, &mut ui, &settings, &Setting::GAME, supported.0),
            Screen::Graphics => {
                options(root, &mut ui, &settings, &Setting::GRAPHICS, supported.0);
            }
            Screen::Playing if steady.is_some() => plates(root, &ui, &hub, &layout),
            Screen::Playing => hud(root, &ui, &hub, &layout.players),
            Screen::Range => range_controls(root, &mut ui, &hub, &layout),
            Screen::Loads => loads(root, &mut ui),
            Screen::Shotgun => {
                let shared = if played.clays.is_some() {
                    "Everyone shoots at the same clays"
                } else {
                    "Everyone shares this target"
                };
                shotgun_hud(root, &ui, &hub, &layout.players, shared);
            }
            Screen::Dungeon => dungeon(root, &ui, &hub, &layout),
            Screen::Results => {
                if let Some(game) = game {
                    results(root, &mut ui, &hub, game);
                }
            }
            Screen::Quit => quit(root, &mut ui),
            Screen::Choose => choose(root, &mut ui, &hub),
        })
        .with_children(|root| {
            // The range has both beside its controls.
            if !layout.screen.traits().game {
                return;
            }
            way_out(root, &ui);
            if let Some(notice) = layout.nobody.clone() {
                notice.show_over_game(root, &ui);
            }
        });
    *built = Some(layout);
}

/// Says how to leave a game, which has no button for it that a stray shot could hit. The line fits
/// above the scores, where no game draws anything.
fn way_out(root: &mut ChildSpawnerCommands, ui: &Builder) {
    root.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: vw(5.0),
            top: vh(0.8),
            padding: UiRect::axes(vh(1.2), vh(0.3)),
            border_radius: BorderRadius::all(vh(1.0)),
            ..default()
        },
        BackgroundColor(theme::BACKING),
    ))
    .with_child(ui.text(
        "Press Esc to leave the game",
        theme::CAPTION,
        theme::FG_MUTED,
        false,
    ));
}

/// The name Odyssey Desktop gives a screen id.
fn screen_label(id: ScreenId) -> String {
    format!("Screen {}", u32::from(id) + 1)
}

/// What keeps the trackers from playing, or `None` when one can. The screen comes before the
/// tracker, as on Odyssey Desktop's Home page.
fn problem(hub: &Hub, settings: &Settings) -> Option<Notice> {
    let (heading, step): (Cow<'static, str>, Cow<'static, str>) = match hub.desktop {
        Desktop::NotRunning => (
            "Looking for Odyssey Desktop…".into(),
            "Open Odyssey Desktop on this computer. The game connects by itself.".into(),
        ),
        Desktop::TooOld => (
            "Odyssey Desktop is too old".into(),
            "Update Odyssey Desktop to use a tracker.".into(),
        ),
        Desktop::Connected if hub.glass.is_none() => not_calibrated(hub),
        Desktop::Connected => {
            let (heading, step) = no_tracker(hub)?;
            (heading.into(), step.into())
        }
    };
    let mouse = if settings.mouse_player {
        "Until then, play with the mouse.".to_owned()
    } else {
        let setting = Setting::MousePlayer.label();
        format!("Or turn on {setting} in the settings.")
    };
    Some(Notice {
        heading,
        step: format!("{step} {mouse}").into(),
    })
}

/// Why nobody can play the game that runs, or `None` while someone can.
fn nobody(hub: &Hub, settings: &Settings) -> Option<Notice> {
    if !hub.present(settings).is_empty() {
        return None;
    }
    let heading = if hub.invited(settings).is_empty() {
        "Aiming at another screen"
    } else {
        "Not aimed at the screen"
    };
    let aim = || Notice {
        heading: heading.into(),
        step: "Aim at this screen to play.".into(),
    };
    let Notice { heading, step } = problem(hub, settings).unwrap_or_else(aim);
    Some(Notice {
        heading,
        step: format!("{step} The game waits for you.").into(),
    })
}

/// A heading, and what to do about it.
#[derive(PartialEq, Clone)]
struct Notice {
    heading: Cow<'static, str>,
    step: Cow<'static, str>,
}

impl Notice {
    fn show(self, parent: &mut ChildSpawnerCommands, ui: &Builder, size: f32) {
        parent.spawn(ui.text(self.heading, size, theme::FG_STRONG, true));
        parent.spawn(ui.text(self.step, size, theme::FG_MUTED, false));
    }

    /// Shows it over a game, under the countdown.
    fn show_over_game(self, root: &mut ChildSpawnerCommands, ui: &Builder) {
        root.spawn(Node {
            position_type: PositionType::Absolute,
            left: percent(0),
            width: percent(100),
            top: percent(56),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|middle| {
            let card = Node {
                max_width: vh(90.0),
                ..column(1.0)
            };
            middle
                .spawn(panel(card))
                .with_children(|card| self.show(card, ui, theme::BODY));
        });
    }
}

/// What keeps every tracker from playing, or `None` when one can. A heading and a step.
fn no_tracker(hub: &Hub) -> Option<(&'static str, &'static str)> {
    if hub.trackers.is_empty() {
        Some(("No trackers connected", "Turn on a tracker, or plug it in."))
    } else if !hub.trackers.iter().any(Tracker::ready) {
        Some((
            "Tracker needs attention",
            "Open Odyssey Desktop to see what to do.",
        ))
    } else if hub.pane == Pane::Unknown {
        Some((
            "Trackers need full screen",
            "Turn on Full screen in the settings.",
        ))
    } else {
        None
    }
}

/// The heading and the step for a screen without a calibration. It names a screen that the launch
/// argument asked for.
fn not_calibrated(hub: &Hub) -> (Cow<'static, str>, Cow<'static, str>) {
    let Target::Uncalibrated(Some(id)) = hub.target else {
        return (
            "Screen not calibrated".into(),
            "Calibrate this screen in Odyssey Desktop.".into(),
        );
    };
    let name = screen_label(id);
    (
        format!("{name} not calibrated").into(),
        format!("Calibrate {name} in Odyssey Desktop.").into(),
    )
}

fn dot(color: Color) -> impl Bundle {
    (
        Node {
            width: vh(1.6),
            height: vh(1.6),
            border_radius: BorderRadius::MAX,
            ..default()
        },
        BackgroundColor(color),
    )
}

fn title(root: &mut ChildSpawnerCommands, ui: &mut Builder, hub: &Hub, settings: &Settings) {
    root.spawn(Node {
        justify_content: JustifyContent::Center,
        ..column(2.4)
    })
    .with_children(|left| {
        left.spawn(panel(column(1.0))).with_children(|head| {
            head.spawn(ui.text("Odyssey", theme::BODY, theme::ACCENT, true));
            head.spawn(ui.text("Playground", theme::HERO, theme::FG_STRONG, true));
            head.spawn(ui.text(
                "Small games for your Odyssey tracker.",
                theme::BODY,
                theme::FG,
                false,
            ));
        });
        ui.button(left, "Play", Action::Open(Screen::Games), true);
        ui.button(left, "Connection", Action::Open(Screen::Connection), false);
        ui.button(left, "Settings", Action::Open(Screen::Settings), false);
        ui.button(left, "Quit", Action::Open(Screen::Quit), false);
    });
    let (label, color) = problem(hub, settings).map_or_else(
        || ("Connected".into(), theme::SUCCESS_INK),
        |problem| (problem.heading, theme::WARNING_INK),
    );
    root.spawn(self::label(Node {
        align_self: AlignSelf::FlexStart,
        ..row(1.4)
    }))
    .with_children(|chip| {
        chip.spawn(dot(color));
        chip.spawn(ui.text(label, theme::CAPTION, theme::FG, false));
    });
}

/// Every game as a card. The whole card is the button, so it is easy to hit from a distance.
fn games(root: &mut ChildSpawnerCommands, ui: &mut Builder, problem: Option<Notice>) {
    root.spawn(panel(Node {
        width: percent(100),
        justify_content: JustifyContent::SpaceBetween,
        ..column(2.0)
    }))
    .with_children(|page| {
        page.spawn(Node {
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            ..row(3.0)
        })
        .with_children(|top| {
            top.spawn((
                ui.text("Choose a game", theme::TITLE, theme::FG_STRONG, true),
                TextLayout::no_wrap(),
            ));
            // Beside the title, because the cards take the rest of the height.
            if let Some(problem) = problem {
                let beside = Node {
                    max_width: vh(80.0),
                    ..column(0.2)
                };
                top.spawn(beside)
                    .with_children(|side| problem.show(side, ui, theme::CAPTION));
            }
        });
        page.spawn(Node {
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::flex(3, 1.0),
            column_gap: vh(3.0),
            row_gap: vh(2.0),
            flex_grow: 1.0,
            align_content: AlignContent::Start,
            ..default()
        })
        .with_children(|grid| {
            for mode in Mode::ALL {
                let length = mode.length();
                ui.card(
                    grid,
                    Action::Play(mode),
                    [mode.name(), mode.summary(), &length],
                );
            }
            ui.card(
                grid,
                Action::Explore(Site::Dungeon),
                [
                    "Dungeon",
                    "Clear dark rooms with your gun light, and beat the jailer together.",
                    &format!("{} rooms", ROOMS + 1),
                ],
            );
            ui.card(
                grid,
                Action::Explore(Site::Sewer),
                [
                    "Sewer",
                    "Clear dark tunnels of rats, roaches, and worms, and beat the giant worm.",
                    &format!("{} tunnels", ROOMS + 1),
                ],
            );
            ui.card(
                grid,
                Action::Open(Screen::Range),
                [
                    "Range",
                    "Shoot paper or steel at real distances, indoors or outdoors, by day or night.",
                    "No time limit",
                ],
            );
            ui.card(
                grid,
                Action::Open(Screen::Loads),
                [
                    "Shotgun",
                    "Learn how shot spreads and drops on paper, or lead flying clays.",
                    &format!("{STAGES} targets or {CLAYS} clays"),
                ],
            );
        });
        page.spawn(row(0.0)).with_children(|bar| {
            ui.button(bar, "Main menu", Action::Open(Screen::Title), false);
        });
    });
}

/// The shells for the paper targets, and the clays, each a card.
fn loads(root: &mut ChildSpawnerCommands, ui: &mut Builder) {
    root.spawn(panel(Node {
        width: percent(100),
        justify_content: JustifyContent::SpaceBetween,
        ..column(2.0)
    }))
    .with_children(|page| {
        page.spawn(ui.text(
            "Choose paper or clays",
            theme::TITLE,
            theme::FG_STRONG,
            true,
        ));
        page.spawn(Node {
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::flex(3, 1.0),
            column_gap: vh(3.0),
            row_gap: vh(2.0),
            flex_grow: 1.0,
            align_content: AlignContent::Start,
            ..default()
        })
        .with_children(|grid| {
            for load in Load::ALL {
                let (near, far) = load.yards();
                ui.card(
                    grid,
                    Action::Shotgun(load),
                    [load.name(), load.summary(), &format!("{near} to {far} yd")],
                );
            }
            ui.card(
                grid,
                Action::Clays,
                [
                    "Clays",
                    "Break flying clays. Shot takes time to arrive, so aim ahead.",
                    &format!("{CLAYS} clays"),
                ],
            );
        });
        page.spawn(row(2.0)).with_children(|bar| {
            ui.button(bar, "Choose a game", Action::Open(Screen::Games), false);
        });
    });
}

fn shotgun_hud(
    root: &mut ChildSpawnerCommands,
    ui: &Builder,
    hub: &Hub,
    players: &[(Shooter, Option<usize>)],
    shared: &str,
) {
    scores(root, ui, hub, players, percent(32), true);
    root.spawn(Node {
        position_type: PositionType::Absolute,
        left: percent(0),
        width: percent(100),
        top: vh(2.0),
        justify_content: JustifyContent::Center,
        ..default()
    })
    .with_children(|middle| {
        let card = Node {
            align_items: AlignItems::Center,
            padding: UiRect::axes(vh(2.5), vh(1.0)),
            border_radius: BorderRadius::all(vh(1.6)),
            ..column(0.2)
        };
        middle
            .spawn((card, BackgroundColor(theme::BACKING)))
            .with_children(|card| {
                card.spawn((
                    ui.text("", theme::CAPTION, theme::FG_MUTED, true),
                    Live::Stage,
                ));
                card.spawn((
                    ui.text("", theme::TITLE, theme::FG_STRONG, true),
                    Live::Yards,
                ));
                if players.len() > 1 {
                    card.spawn(ui.text(shared, theme::CAPTION, theme::FG, false));
                }
                card.spawn((
                    ui.text("", theme::CAPTION, theme::WARNING_INK, true),
                    Live::Closing,
                ));
            });
    });
}

fn connection(root: &mut ChildSpawnerCommands, ui: &mut Builder, hub: &Hub, settings: &Settings) {
    root.spawn(Node {
        width: percent(100),
        justify_content: JustifyContent::SpaceBetween,
        ..column(2.0)
    })
    .with_children(|page| {
        page.spawn(panel(Node {
            width: percent(100),
            ..column(3.0)
        }))
        .with_children(|card| {
            card.spawn(ui.text("Connection", theme::TITLE, theme::FG_STRONG, true));
            picture(card, ui, hub);
            problem(hub, settings)
                .unwrap_or_else(|| Notice {
                    heading: "Ready to play".into(),
                    step: "Aim at the screen. Your tracker in the water turns with it.".into(),
                })
                .show(card, ui, theme::BODY);
        });
        page.spawn(Node {
            flex_wrap: FlexWrap::Wrap,
            row_gap: vh(1.5),
            ..row(1.5)
        })
        .with_children(|list| {
            for tracker in &hub.trackers {
                let shooter = Shooter::Tracker(tracker.uuid);
                list.spawn(panel(column(0.8))).with_children(|card| {
                    card.spawn(ui.text(hub.name(shooter), theme::BODY, hub.color(shooter), true));
                    card.spawn((
                        ui.text("", theme::CAPTION, theme::FG, false),
                        Live::Tracker(shooter),
                    ));
                });
            }
        });
        page.spawn(row(2.0)).with_children(|bar| {
            ui.button(bar, "Done", Action::Open(Screen::Title), true);
            if hub.several_screens() {
                ui.button(bar, "Change screen", Action::Open(Screen::Choose), false);
            }
        });
    });
}

/// Tracker, Odyssey Desktop and the game, with dots moving along the links that carry data.
fn picture(card: &mut ChildSpawnerCommands, ui: &Builder, hub: &Hub) {
    let tracked = no_tracker(hub).is_none();
    let node = |parent: &mut ChildSpawnerCommands, label: &str, on: bool| {
        parent
            .spawn(Node {
                align_items: AlignItems::Center,
                width: vh(24.0),
                ..column(1.2)
            })
            .with_children(|stop| {
                let color = if on {
                    theme::SUCCESS_INK
                } else {
                    theme::FG_FAINT
                };
                let mut ring = stop.spawn((
                    Node {
                        width: vh(10.0),
                        height: vh(10.0),
                        border: vh(0.6).all(),
                        border_radius: BorderRadius::MAX,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        ..default()
                    },
                    BorderColor::from(color),
                    BackgroundColor(theme::SURFACE_ALT),
                ));
                ring.with_child(dot(color));
                if !on {
                    ring.insert(Pulse);
                }
                stop.spawn(ui.text(label, theme::CAPTION, theme::FG, true));
                let state = if on { "Connected" } else { "Not connected" };
                stop.spawn(ui.text(state, theme::CAPTION, color, false));
            });
    };
    let link = |parent: &mut ChildSpawnerCommands, on: bool, hop: Hop| {
        parent
            .spawn((
                Node {
                    flex_grow: 1.0,
                    height: vh(0.5),
                    margin: UiRect::bottom(vh(8.0)),
                    ..default()
                },
                BackgroundColor(if on {
                    theme::SUCCESS_INK
                } else {
                    theme::LINE_STRONG
                }),
            ))
            .with_children(|line| {
                for i in 0..4 {
                    line.spawn((
                        Packet {
                            offset: i as f32 / 4.0,
                            link: hop,
                        },
                        Node {
                            position_type: PositionType::Absolute,
                            top: vh(-0.55),
                            width: vh(1.6),
                            height: vh(1.6),
                            border_radius: BorderRadius::MAX,
                            ..default()
                        },
                        BackgroundColor(theme::ACCENT),
                        Visibility::Hidden,
                    ));
                }
            });
    };
    card.spawn(Node {
        width: percent(100),
        ..row(0.0)
    })
    .with_children(|line| {
        node(line, "Tracker", tracked);
        link(line, tracked, Hop::TrackerToDesktop);
        node(line, "Odyssey Desktop", hub.online());
        link(line, hub.online(), Hop::DesktopToGame);
        node(line, "This game", hub.online());
    });
}

fn choose(root: &mut ChildSpawnerCommands, ui: &mut Builder, hub: &Hub) {
    root.spawn(Node {
        width: percent(100),
        align_items: AlignItems::Center,
        justify_content: JustifyContent::Center,
        ..default()
    })
    .with_children(|page| {
        page.spawn(panel(column(3.0))).with_children(|card| {
            card.spawn(ui.text(
                "Which screen is this game on?",
                theme::TITLE,
                theme::FG_STRONG,
                true,
            ));
            let step = "Choose with the mouse or the keyboard.";
            card.spawn(ui.text(step, theme::BODY, theme::FG_MUTED, false));
            card.spawn(Node {
                flex_wrap: FlexWrap::Wrap,
                row_gap: vh(1.5),
                ..row(2.0)
            })
            .with_children(|bar| {
                for (id, calibrated) in ScreenId::all().zip(hub.calibrated()) {
                    if calibrated {
                        let current = hub.target == Target::Screen(id);
                        ui.button(bar, &screen_label(id), Action::Choose(id), current);
                    }
                }
            });
        });
    });
}

fn options(
    root: &mut ChildSpawnerCommands,
    ui: &mut Builder,
    settings: &Settings,
    list: &[Setting],
    supported: bool,
) {
    root.spawn(panel(Node {
        width: percent(100),
        justify_content: JustifyContent::SpaceBetween,
        ..column(2.0)
    }))
    .with_children(|page| {
        page.spawn(Node {
            justify_content: JustifyContent::SpaceBetween,
            ..row(2.0)
        })
        .with_children(|top| {
            top.spawn(ui.text("Settings", theme::TITLE, theme::FG_STRONG, true));
            top.spawn(row(1.5)).with_children(|pages| {
                let graphics = *list == Setting::GRAPHICS;
                ui.tab(pages, "Game", Screen::Settings, !graphics);
                ui.tab(pages, "Graphics", Screen::Graphics, graphics);
            });
        });
        page.spawn(Node {
            column_gap: vw(6.0),
            flex_grow: 1.0,
            margin: UiRect::top(vh(2.0)),
            ..default()
        })
        .with_children(|columns| {
            for half in list.chunks(list.len().div_ceil(2)) {
                columns
                    .spawn(Node {
                        flex_grow: 1.0,
                        flex_basis: percent(0),
                        ..column(3.0)
                    })
                    .with_children(|list| {
                        for setting in half {
                            option(list, ui, settings, *setting, supported);
                        }
                    });
            }
        });
        page.spawn(row(0.0)).with_children(|bar| {
            ui.button(bar, "Done", Action::Open(Screen::Title), true);
        });
    });
}

fn option(
    list: &mut ChildSpawnerCommands,
    ui: &mut Builder,
    settings: &Settings,
    setting: Setting,
    supported: bool,
) {
    list.spawn(Node {
        justify_content: JustifyContent::SpaceBetween,
        min_height: vh(theme::STEPPER),
        ..row(2.0)
    })
    .with_children(|line| {
        line.spawn(ui.text(setting.label(), theme::BODY, theme::FG, false));
        if setting == Setting::RayTracing && !supported {
            let note = "This graphics card can't trace rays";
            line.spawn(ui.text(note, theme::CAPTION, theme::FG_MUTED, false));
            return;
        }
        line.spawn(row(1.0)).with_children(|step| {
            let size = vh(theme::STEPPER);
            let (down, up) = (Action::Step(setting, false), Action::Step(setting, true));
            ui.sized_button(step, "-", down, false, size, vh(0.0));
            step.spawn(Node {
                width: vh(14.0),
                justify_content: JustifyContent::Center,
                ..default()
            })
            .with_child(ui.text(
                settings.value(setting),
                theme::BODY,
                theme::FG_STRONG,
                true,
            ));
            ui.sized_button(step, "+", up, false, size, vh(0.0));
        });
    });
}

/// The score of every player, and the shells they have left. They continue in the next row at
/// `width`.
fn scores(
    root: &mut ChildSpawnerCommands,
    ui: &Builder,
    hub: &Hub,
    players: &[(Shooter, Option<usize>)],
    width: Val,
    shells: bool,
) {
    root.spawn(Node {
        align_self: AlignSelf::FlexStart,
        flex_wrap: FlexWrap::Wrap,
        max_width: width,
        row_gap: vh(1.0),
        ..row(1.0)
    })
    .with_children(|list| {
        for (shooter, number) in players {
            // Small, because several rows of them must not reach the drawings below.
            let chip = Node {
                padding: UiRect::axes(vh(1.8), vh(1.0)),
                border_radius: BorderRadius::all(vh(1.6)),
                ..column(0.2)
            };
            list.spawn((chip, BackgroundColor(theme::BACKING)))
                .with_children(|chip| {
                    let color = hub.color(*shooter);
                    chip.spawn(row(0.8)).with_children(|line| {
                        let mut write = |text: String| {
                            line.spawn(ui.text(text, theme::CAPTION, color, true));
                        };
                        if let Some(number) = number {
                            write(number.to_string());
                        }
                        write(hub.name(*shooter));
                    });
                    chip.spawn((
                        ui.text("0", theme::BODY * 1.5, theme::FG_STRONG, true),
                        Live::Score(*shooter),
                    ));
                    if shells {
                        chip.spawn((
                            ui.text("", theme::CAPTION, theme::FG, false),
                            Live::Shells(*shooter),
                        ));
                    }
                });
        }
    });
}

fn hud(
    root: &mut ChildSpawnerCommands,
    ui: &Builder,
    hub: &Hub,
    players: &[(Shooter, Option<usize>)],
) {
    scores(root, ui, hub, players, Val::Auto, false);
    root.spawn(label(Node {
        align_self: AlignSelf::FlexStart,
        ..default()
    }))
    .with_child((
        ui.text("", theme::BODY * 1.5, theme::FG_STRONG, true),
        Live::Clock,
    ));
    countdown(root, ui);
}

/// What to do is written at the top, because creatures attack from the floor. The jailer's head is
/// near the top, so it moves to the bottom there.
fn dungeon(root: &mut ChildSpawnerCommands, ui: &Builder, hub: &Hub, layout: &Layout) {
    const BAR: f32 = 44.0;
    let (top, bottom) = if layout.boss {
        (Val::Auto, vh(4.0))
    } else {
        (vh(2.5), Val::Auto)
    };
    root.spawn((
        Shade,
        // Below the curtain, which can say that the game is loading.
        GlobalZIndex(-2),
        Node {
            position_type: PositionType::Absolute,
            left: percent(0),
            top: percent(0),
            width: percent(100),
            height: percent(100),
            ..default()
        },
        BackgroundColor(Color::BLACK),
    ));
    // The goal is written beside them.
    scores(root, ui, hub, &layout.players, percent(24), false);
    // Small enough to stay beside the goal on a 4:3 screen.
    let hearts = Node {
        align_self: AlignSelf::FlexStart,
        padding: UiRect::axes(vh(1.8), vh(1.0)),
        border_radius: BorderRadius::all(vh(1.6)),
        ..default()
    };
    root.spawn((hearts, BackgroundColor(theme::BACKING)))
        .with_child((
            ui.text("", theme::BODY * 1.9, theme::DANGER_INK, true),
            Live::Hearts,
        ));
    root.spawn(Node {
        position_type: PositionType::Absolute,
        left: percent(0),
        width: percent(100),
        top,
        bottom,
        justify_content: JustifyContent::Center,
        ..default()
    })
    .with_children(|middle| {
        let card = Node {
            align_items: AlignItems::Center,
            padding: UiRect::axes(vh(2.5), vh(1.4)),
            border_radius: BorderRadius::all(vh(1.6)),
            ..column(0.6)
        };
        let card = (card, BackgroundColor(theme::BACKING));
        middle.spawn(card).with_children(|card| {
            card.spawn((
                ui.text("", theme::CAPTION, theme::FG_MUTED, true),
                Live::Room,
            ));
            card.spawn((
                ui.text("", theme::BODY * 1.2, theme::FG_STRONG, true),
                Live::Goal,
            ));
            card.spawn((
                Trough,
                Node {
                    width: vh(BAR),
                    height: vh(1.4),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(theme::LINE_STRONG),
            ))
            .with_child((
                Strength,
                Node {
                    height: percent(100),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(theme::DANGER_INK),
            ));
        });
    });
    for threat in 0..THREATS {
        root.spawn((
            ThreatMark(threat),
            Visibility::Hidden,
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
        ))
        .with_child((
            ThreatRing(threat),
            Node {
                position_type: PositionType::Absolute,
                border: vh(0.7).all(),
                border_radius: BorderRadius::MAX,
                ..default()
            },
            BorderColor::from(theme::WARNING_INK),
        ));
    }
    root.spawn((
        Wound,
        Node {
            position_type: PositionType::Absolute,
            left: percent(0),
            top: percent(0),
            width: percent(100),
            height: percent(100),
            border: vh(2.5).all(),
            ..default()
        },
        BorderColor::from(Color::NONE),
    ));
}

fn countdown(root: &mut ChildSpawnerCommands, ui: &Builder) {
    root.spawn(Node {
        position_type: PositionType::Absolute,
        left: percent(0),
        width: percent(100),
        top: percent(32),
        justify_content: JustifyContent::Center,
        ..default()
    })
    .with_child((
        ui.text("", theme::HERO * 1.6, theme::FG_STRONG, true),
        TextShadow::default(),
        Live::Countdown,
    ));
}

/// Labels every plate with the people who shoot at it. `plates.rs` leaves the room for them.
fn plates(root: &mut ChildSpawnerCommands, ui: &Builder, hub: &Hub, layout: &Layout) {
    for plate in &layout.plates {
        let below = plate.center - Vec3::Y * plate.radius;
        let at = screen_point(below, layout.aspect);
        let won = plate
            .owners
            .iter()
            .find(|owner| layout.winners.contains(owner));
        root.spawn(Node {
            position_type: PositionType::Absolute,
            left: percent(at.x * 100.0),
            top: percent(at.y * 100.0),
            margin: UiRect::new(vh(-LABEL_WIDTH / 2.0), Val::ZERO, vh(LABEL_GAP), Val::ZERO),
            width: vh(LABEL_WIDTH),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|place| {
            place
                .spawn((
                    Node {
                        padding: UiRect::axes(vh(1.6), vh(0.5)),
                        border: vh(0.3).all(),
                        border_radius: BorderRadius::all(vh(1.2)),
                        align_items: AlignItems::Center,
                        max_width: percent(100),
                        ..column(0.0)
                    },
                    BackgroundColor(theme::BACKING),
                    BorderColor::from(won.map_or(Color::NONE, |owner| hub.color(*owner))),
                ))
                .with_children(|label| {
                    let shared = plate.owners.len() > 1;
                    if shared {
                        let heading = format!("Shared by {}", plate.owners.len());
                        label.spawn(ui.text(heading, theme::CAPTION, theme::FG, true));
                    }
                    for owner in &plate.owners {
                        let name = |parent: &mut ChildSpawnerCommands| {
                            // A long name is cut off, so that the score always fits.
                            let cut = Node {
                                min_width: Val::ZERO,
                                max_width: percent(100),
                                overflow: Overflow::clip(),
                                ..row(0.8)
                            };
                            parent.spawn(cut).with_children(|line| {
                                let color = hub.color(*owner);
                                line.spawn((
                                    ui.text("", theme::CAPTION, color, true),
                                    Live::Number(*owner),
                                ));
                                line.spawn((
                                    ui.text(hub.name(*owner), theme::CAPTION, color, true),
                                    TextLayout::no_wrap(),
                                ));
                            });
                        };
                        if !shared {
                            name(label);
                        }
                        let line = Node {
                            max_width: percent(100),
                            ..row(1.0)
                        };
                        label.spawn(line).with_children(|line| {
                            if shared {
                                name(line);
                            }
                            line.spawn((
                                ui.text("0", theme::BODY, theme::FG_STRONG, true),
                                Live::Score(*owner),
                            ));
                            line.spawn((
                                ui.text("", theme::CAPTION, theme::FG, false),
                                TextLayout::no_wrap(),
                                Live::Left(*owner),
                            ));
                        });
                    }
                });
        });
    }
    if layout.closing {
        root.spawn(Node {
            position_type: PositionType::Absolute,
            left: percent(0),
            width: percent(100),
            top: vh(1.0),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|bar| {
            bar.spawn((
                Node {
                    padding: UiRect::axes(vh(1.6), vh(0.6)),
                    border_radius: BorderRadius::all(vh(1.2)),
                    ..default()
                },
                BackgroundColor(theme::BACKING),
            ))
            .with_child((
                ui.text("", theme::BODY, theme::WARNING_INK, true),
                Live::Closing,
            ));
        });
    }
    countdown(root, ui);
}

fn quit(root: &mut ChildSpawnerCommands, ui: &mut Builder) {
    root.spawn(Node {
        width: percent(100),
        align_items: AlignItems::Center,
        justify_content: JustifyContent::Center,
        ..default()
    })
    .with_children(|page| {
        page.spawn(panel(column(3.0))).with_children(|card| {
            card.spawn(ui.text(
                "Quit Odyssey Playground?",
                theme::TITLE,
                theme::FG_STRONG,
                true,
            ));
            card.spawn(row(2.0)).with_children(|bar| {
                ui.button(bar, "Cancel", Action::Open(Screen::Title), true);
                ui.button(bar, "Quit", Action::Quit, false);
            });
        });
    });
}

fn results(root: &mut ChildSpawnerCommands, ui: &mut Builder, hub: &Hub, game: Game) {
    let mut ranked = game.roster().scores().to_vec();
    ranked.sort_by_key(|score| std::cmp::Reverse(score.points));
    root.spawn(panel(Node {
        width: percent(100),
        justify_content: JustifyContent::Center,
        ..column(2.0)
    }))
    .with_children(|page| {
        let (heading, again) = match game {
            Game::Round(round) => {
                let mode = round.mode();
                (format!("{} results", mode.name()), Action::Play(mode))
            }
            Game::Run(run) => (run.outcome(), Action::Explore(run.site)),
            Game::Paper(round) => {
                let load = round.load;
                (format!("{} results", load.name()), Action::Shotgun(load))
            }
            Game::Clays(_) => ("Clays results".into(), Action::Clays),
        };
        page.spawn(ui.text(heading, theme::TITLE, theme::FG_STRONG, true));
        if ranked.is_empty() {
            page.spawn(ui.text("No shots fired", theme::BODY, theme::FG_MUTED, false));
        }
        for score in &ranked {
            page.spawn(row(3.0)).with_children(|line| {
                let color = hub.color(score.shooter);
                let mut cell = |text: String, width: f32, color: Color, bold: bool| {
                    line.spawn(Node {
                        width: vh(width),
                        ..default()
                    })
                    .with_child(ui.text(text, theme::BODY, color, bold));
                };
                cell(hub.name(score.shooter), 32.0, color, true);
                let steady = matches!(game, Game::Round(round) if round.mode() == Mode::Steady);
                if let Game::Paper(round) = game {
                    let load = round.load;
                    let thing = if load == Load::Slug { "slug" } else { "pellet" };
                    let on = format!("{} on target", count(score.points, thing));
                    cell(on, 36.0, theme::FG_STRONG, true);
                    let fired = score.shots * load.shell().pellets;
                    let share = (score.points * 100).checked_div(fired).unwrap_or(0);
                    cell(format!("{share}% of {thing}s"), 24.0, theme::FG, false);
                    cell(count(score.shots, "shell"), 18.0, theme::FG, false);
                    return;
                }
                if let Game::Clays(_) = game {
                    let broken = format!("{} of {CLAYS} clays", score.points);
                    cell(broken, 26.0, theme::FG_STRONG, true);
                } else {
                    cell(score.points.to_string(), 14.0, theme::FG_STRONG, true);
                }
                if steady {
                    let average = score.points as f32 / score.shots.max(1) as f32;
                    cell(format!("{average:.1} a shot"), 24.0, theme::FG, false);
                    cell(count(score.bullseyes, "bullseye"), 24.0, theme::FG, false);
                    return;
                }
                cell(
                    format!("{}% accuracy", score.accuracy()),
                    24.0,
                    theme::FG,
                    false,
                );
                cell(
                    format!("{} in a row", score.best_streak),
                    20.0,
                    theme::FG,
                    false,
                );
                if let Game::Round(_) = game {
                    cell(count(score.skip_hits, "skip shot"), 24.0, theme::FG, false);
                }
            });
        }
        page.spawn(row(2.0)).with_children(|bar| {
            ui.button(bar, "Play again", again, true);
            ui.button(bar, "Choose a game", Action::Open(Screen::Games), false);
            ui.button(bar, "Main menu", Action::Open(Screen::Title), false);
        });
    });
}

/// The controls of a range. Every button has a key, and every button can be shot.
fn range_controls(root: &mut ChildSpawnerCommands, ui: &mut Builder, hub: &Hub, layout: &Layout) {
    let range = &layout.range;
    if range.zero_target || layout.zeroing {
        zero_target(root);
    }
    let at_bottom = |align| Node {
        position_type: PositionType::Absolute,
        left: percent(0),
        width: percent(100),
        bottom: vh(2.5),
        align_items: align,
        ..column(1.0)
    };
    if !range.controls {
        root.spawn(Node {
            padding: UiRect::horizontal(vh(2.5)),
            ..at_bottom(AlignItems::End)
        })
        .with_children(|corner| {
            let show = Action::Range(Command::Controls);
            ui.control(corner, "Controls", "F1", show, false);
        });
        return;
    }
    root.spawn(label(Node {
        align_self: AlignSelf::FlexStart,
        width: vh(44.0),
        padding: vh(1.8).all(),
        ..column(1.6)
    }))
    .with_children(|panel| {
        if let Some(problem) = problem(hub, &layout.settings) {
            problem.show(panel, ui, theme::CAPTION);
        }
        for shooter in &layout.invited {
            panel.spawn(column(0.6)).with_children(|card| {
                let name = hub.name(*shooter);
                card.spawn(ui.text(name, theme::CAPTION, hub.color(*shooter), true));
                card.spawn((
                    ui.text("", theme::CAPTION, theme::FG_STRONG, true),
                    Live::Hits(*shooter),
                ));
                let Shooter::Tracker(uuid) = *shooter else {
                    return;
                };
                card.spawn((
                    ui.text("", theme::CAPTION, theme::FG, false),
                    Live::Aiming(*shooter),
                ));
                card.spawn(row(1.0)).with_children(|bar| {
                    let zero = Action::Range(Command::Zero(uuid));
                    let reset = Action::Range(Command::ResetZero(uuid));
                    ui.control(bar, "Zero", "", zero, false);
                    ui.control(bar, "Undo zero", "", reset, false);
                });
            });
        }
    });
    root.spawn(at_bottom(AlignItems::Center))
        .with_children(|page| {
            let bar = || {
                backed(
                    Node {
                        padding: UiRect::axes(vh(1.2), vh(1.0)),
                        column_gap: vh(0.8),
                        ..row(0.0)
                    },
                    theme::BACKING,
                )
            };
            let paper = range.targets == Targets::Paper;
            page.spawn(bar()).with_children(|bar| {
                let targets = |targets| Action::Range(Command::Targets(targets));
                ui.control(bar, "Paper", "X", targets(Targets::Paper), paper);
                ui.control(bar, "Steel", "X", targets(Targets::Steel), !paper);
                if !paper {
                    return;
                }
                gap(bar);
                for (yards, key) in Range::YARDS.into_iter().zip(["1", "2", "3"]) {
                    let action = Action::Range(Command::Yards(yards));
                    let on = range.yards == yards;
                    ui.control(bar, &format!("{yards} yd"), key, action, on);
                }
                if !range.true_size && layout.standing {
                    gap(bar);
                    let action = Action::Range(Command::MatchDistance);
                    let on = range.matched_from.is_some();
                    ui.control(bar, "Match my distance", "R", action, on);
                }
            });
            page.spawn(bar()).with_children(|bar| {
                let indoor = range.place == Place::Indoor;
                let place = |place| Action::Range(Command::Place(place));
                let night = |night| Action::Range(Command::Night(night));
                ui.control(bar, "Indoor", "F5", place(Place::Indoor), indoor);
                ui.control(bar, "Outdoor", "F5", place(Place::Outdoor), !indoor);
                gap(bar);
                ui.control(bar, "Day", "F6", night(false), !range.night);
                ui.control(bar, "Night", "F6", night(true), range.night);
                gap(bar);
                for (label, key, command, on) in [
                    ("True size", "T", Command::TrueSize, range.true_size),
                    (
                        "Crosshairs",
                        "F3",
                        Command::Crosshairs,
                        layout.settings.crosshairs,
                    ),
                    ("Zero target", "F4", Command::ZeroTarget, range.zero_target),
                ] {
                    ui.control(bar, label, key, Action::Range(command), on);
                }
                gap(bar);
                ui.control(bar, "Clear", "F2", Action::Range(Command::Clear), false);
                ui.control(bar, "Hide", "F1", Action::Range(Command::Controls), false);
                ui.control(bar, "Leave", "Esc", Action::Open(Screen::Games), false);
            });
        });
}

fn gap(bar: &mut ChildSpawnerCommands) {
    bar.spawn((
        Node {
            width: vh(0.2),
            height: vh(3.4),
            margin: UiRect::horizontal(vh(0.6)),
            ..default()
        },
        BackgroundColor(theme::LINE_STRONG),
    ));
}

/// Rings at the center of the window, where a zero expects the aim.
fn zero_target(root: &mut ChildSpawnerCommands) {
    for (size, fill) in [
        (26.0, theme::FG_STRONG),
        (18.0, theme::ON_ACCENT),
        (10.0, theme::FG_STRONG),
        (3.0, theme::ACCENT),
    ] {
        root.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: percent(50),
                top: percent(50),
                margin: UiRect::new(vh(-size / 2.0), Val::ZERO, vh(-size / 2.0), Val::ZERO),
                width: vh(size),
                height: vh(size),
                border_radius: BorderRadius::MAX,
                ..default()
            },
            BackgroundColor(fill),
        ));
    }
}

fn count(number: u32, thing: &str) -> String {
    format!("{number} {thing}{}", if number == 1 { "" } else { "s" })
}

fn refresh(
    hub: Res<Hub>,
    screen: Res<State<Screen>>,
    played: Played,
    hits: Res<Hits>,
    mut texts: Query<(&Live, &mut Text)>,
) {
    let game = played.current();
    let (round, run) = (played.round.as_deref(), played.run.as_deref());
    for (live, mut text) in &mut texts {
        let value = match *live {
            Live::Clock => round.map(|round| {
                let left = (ROUND_SECONDS - round.clock.max(0.0)).ceil() as u32;
                format!("{}:{:02}", left / 60, left % 60)
            }),
            Live::Countdown => round.and_then(|round| {
                if round.time_up() {
                    return Some("Time's up".into());
                }
                (round.clock < 0.0).then(|| format!("{:.0}", (-round.clock).ceil()))
            }),
            Live::Score(shooter) => game.map(|game| game.points(shooter)),
            Live::Left(shooter) => round.map(|round| {
                let winners = round.winners();
                match STEADY_SHOTS - round.shots(shooter) {
                    _ if winners.contains(&shooter) => {
                        if winners.len() > 1 { "Tie" } else { "Winner" }.into()
                    }
                    0 => "Done".into(),
                    left => format!("{left} left"),
                }
            }),
            // The crosshairs stay in the menus and on the range, where the last game does not matter.
            Live::Number(shooter) => game
                .filter(|_| screen.traits().game)
                .and_then(|game| game.roster().number(shooter))
                .map(|number| number.to_string()),
            Live::Closing => game.and_then(Game::closing),
            Live::Tracker(shooter) => hub
                .trackers
                .iter()
                .find(|tracker| Shooter::Tracker(tracker.uuid) == shooter)
                .map(|tracker| {
                    let link = if tracker.wireless { "Bluetooth" } else { "USB" };
                    match (tracker.gate, tracker.aimed()) {
                        (DeviceGate::None, Some(latest)) => format!(
                            "{link}, {:.1} m away, {:.0} updates/s, {}",
                            latest.distance,
                            tracker.rate,
                            count(tracker.shots, "shot")
                        ),
                        (DeviceGate::None, None) => format!("{link}, not aimed at the screen"),
                        _ => "Needs attention in Odyssey Desktop".into(),
                    }
                }),
            Live::Aiming(shooter) => hub
                .trackers
                .iter()
                .find(|tracker| Shooter::Tracker(tracker.uuid) == shooter)
                .map(|tracker| match tracker.zero {
                    Some(Zero::Counting(left)) => {
                        format!("Aim at the center. Zeroing in {:.0}", left.ceil())
                    }
                    Some(Zero::Ended { worked, since }) if since < 5.0 => if worked {
                        "Zero updated"
                    } else {
                        "Zero failed. Aim at the screen and try again."
                    }
                    .into(),
                    _ if hub.aim(tracker).is_some() => "Tracking".into(),
                    _ => "Not aimed at the screen".into(),
                }),
            Live::Hits(shooter) => Some(hits.text(shooter)),
            Live::Stage => match game {
                Some(Game::Paper(round)) => {
                    let target = round.stage + 1;
                    Some(format!(
                        "{}, target {target} of {STAGES}",
                        round.load.name()
                    ))
                }
                Some(Game::Clays(clays)) => Some(clays.place()),
                Some(Game::Round(_) | Game::Run(_)) | None => None,
            },
            Live::Yards => match game {
                Some(Game::Paper(round)) => Some(format!("{} yd", round.yards())),
                Some(Game::Clays(clays)) => Some(clays.flight().name().into()),
                Some(Game::Round(_) | Game::Run(_)) | None => None,
            },
            Live::Shells(shooter) => game.and_then(Game::shells).map(|shells| {
                let left = shells.left(shooter);
                format!("{} left", count(u32::from(left), "shell"))
            }),
            Live::Room => run.map(Run::place),
            Live::Goal => run.map(Run::goal),
            Live::Hearts => run.map(|run| {
                let (left, most) = (run.group.hearts as usize, run.group.most as usize);
                // A longer row would cover the goal.
                let hearts: Vec<_> = (0..most)
                    .map(|heart| if heart < left { '♥' } else { '♡' })
                    .collect();
                let rows: Vec<String> = hearts.chunks(5).map(|row| row.iter().collect()).collect();
                rows.join("\n")
            }),
        }
        .unwrap_or_default();
        if text.0 != value {
            text.0 = value;
        }
    }
}

fn paint_buttons(
    hub: Res<Hub>,
    mouse: Res<Mouse>,
    focus: Res<Focus>,
    window: Single<&Window>,
    mut buttons: Query<(
        &Choice,
        &ComputedNode,
        &UiGlobalTransform,
        &mut BackgroundColor,
        &mut BorderColor,
        &mut Outline,
    )>,
) {
    let aims = aims(&hub, &mouse, false);
    for (choice, node, at, mut fill, mut border, mut outline) in &mut buttons {
        let aimed = aims
            .iter()
            .find(|(_, aim)| on_button(&window, *aim, (node, at)));
        let lit = choice.primary || choice.on;
        fill.0 = match (lit, aimed.is_some()) {
            (true, true) => theme::ACCENT_STRONG,
            (true, false) => theme::ACCENT,
            (false, _) => theme::MENU,
        };
        let edge = aimed.map_or(theme::LINE_STRONG, |(shooter, _)| hub.color(*shooter));
        *border = BorderColor::from(if lit { fill.0 } else { edge });
        let focused = focus.0 == Some(choice.index);
        outline.color = if focused { theme::ACCENT } else { Color::NONE };
    }
}

fn place_crosshairs(
    mut commands: Commands,
    hub: Res<Hub>,
    mouse: Res<Mouse>,
    settings: Res<Settings>,
    screen: Res<State<Screen>>,
    mut crosshairs: Query<(Entity, &Crosshair, &mut Node)>,
) {
    let playing = screen.traits().plays;
    let mouse_plays = settings.mouse_player;
    let mut aims = aims(&hub, &mouse, playing && mouse_plays);
    aims.retain(|(shooter, _)| {
        (settings.crosshairs || !playing) && (*shooter != Shooter::Mouse || !playing || mouse_plays)
    });
    for (entity, crosshair, mut node) in &mut crosshairs {
        let index = aims
            .iter()
            .position(|(shooter, _)| *shooter == crosshair.shooter);
        // A player's color can change, and then the crosshair is made again.
        let same = crosshair.color == hub.color(crosshair.shooter);
        let Some(index) = index.filter(|_| same) else {
            commands.entity(entity).despawn();
            continue;
        };
        let (_, aim) = aims.swap_remove(index);
        (node.left, node.top) = (percent(aim.x * 100.0), percent(aim.y * 100.0));
    }
    for (shooter, aim) in aims {
        let color = hub.color(shooter);
        commands
            .spawn((
                Crosshair { shooter, color },
                GlobalZIndex(10),
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(aim.x * 100.0),
                    top: percent(aim.y * 100.0),
                    ..default()
                },
            ))
            .with_children(|center| {
                for (size, border, color) in
                    [(4.2, 1.1, Color::BLACK.with_alpha(0.6)), (3.8, 0.45, color)]
                {
                    center.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: vh(-size / 2.0),
                            top: vh(-size / 2.0),
                            width: vh(size),
                            height: vh(size),
                            border: vh(border).all(),
                            border_radius: BorderRadius::MAX,
                            ..default()
                        },
                        BorderColor::from(color),
                    ));
                }
                center.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: vh(2.2),
                        top: vh(-4.2),
                        ..default()
                    },
                    Text::default(),
                    TextFont {
                        font_size: FontSize::Vh(theme::CAPTION),
                        ..default()
                    },
                    TextColor(color),
                    TextShadow {
                        offset: Vec2::ONE,
                        ..default()
                    },
                    Live::Number(shooter),
                ));
            });
    }
}

fn animate_link(
    hub: Res<Hub>,
    settings: Res<Settings>,
    time: Res<Time>,
    mut packets: Query<(&Packet, &mut Node, &mut Visibility)>,
    mut pulses: Query<&mut BorderColor, With<Pulse>>,
) {
    let flowing = hub.trackers.iter().any(|tracker| tracker.aimed().is_some());
    for (packet, mut node, mut visibility) in &mut packets {
        let on = flowing && (packet.link == Hop::TrackerToDesktop || hub.online());
        *visibility = if on {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let moved = if settings.reduced_motion {
            0.0
        } else {
            time.elapsed_secs() * 0.55
        };
        node.left = percent((packet.offset + moved).fract() * 97.0);
    }
    let level = if settings.reduced_motion {
        1.0
    } else {
        0.65 + 0.35 * (time.elapsed_secs() * std::f32::consts::PI).sin()
    };
    for mut border in &mut pulses {
        *border = BorderColor::from(theme::FG_FAINT.with_alpha(level));
    }
}

fn animate_popups(
    mut commands: Commands,
    time: Res<Time>,
    settings: Res<Settings>,
    mut popups: Query<(Entity, &mut Popup, &mut Node, &mut TextColor)>,
) {
    for (entity, mut popup, mut node, mut color) in &mut popups {
        popup.age += time.delta_secs();
        if !settings.reduced_motion {
            node.margin.top = vh(-6.0 * popup.age);
        }
        color.0.set_alpha((2.0 - 2.0 * popup.age).clamp(0.0, 1.0));
        if popup.age > 1.0 {
            commands.entity(entity).despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce as _;
    use bevy::state::app::StatesPlugin;
    use expect_test::expect;

    use super::*;
    use crate::players::Glass;
    use crate::roster::tests::players;
    use crate::rules::Rules;

    const RULES: Rules = Rules {
        reflections: false,
        leaning: false,
    };

    /// The UI on `screen`, without a tracker and without Odyssey Desktop.
    fn app(screen: Screen) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin))
            .init_asset::<Font>()
            .add_plugins(UiPlugin)
            .insert_state(screen)
            .insert_resource(Settings::default())
            .insert_resource(Supported(false))
            .init_resource::<Hub>()
            .init_resource::<Mouse>()
            .init_resource::<Range>()
            .init_resource::<Hits>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_message::<Shot>();
        app.world_mut().spawn(Window::default());
        app
    }

    /// The texts of the page after a frame, from its start to its end.
    fn texts(app: &mut App) -> Vec<String> {
        let read =
            |page: Single<Entity, With<Root>>, children: Query<&Children>, texts: Query<&Text>| {
                let nodes = children.iter_descendants_depth_first(*page);
                let texts = nodes.filter_map(|node| texts.get(node).ok());
                texts.map(|text| text.0.clone()).collect::<Vec<_>>()
            };
        app.update();
        let texts = app.world_mut().run_system_once(read);
        texts.expect("one page is open")
    }

    #[test]
    fn every_game_shows_its_own_texts() {
        fn shown(screen: Screen, game: impl Resource) -> String {
            let mut app = app(screen);
            app.world_mut().resource_mut::<Settings>().mouse_player = true;
            app.insert_resource(game);
            let mut texts = texts(&mut app);
            texts.retain(|text| !text.is_empty());
            texts.join(" | ")
        }

        let mouse = [Shooter::Mouse];
        let mut skim = Round::new(Mode::Skim, 1, RULES);
        skim.roster.join(&mouse);
        let score = skim.roster.score(Shooter::Mouse);
        (score.points, score.shots, score.hits, score.streak) = (700, 5, 5, 5);
        let mut late = skim.clone();
        late.advance(64.0);
        let mut steady = Round::new(Mode::Steady, 1, RULES);
        steady.seat(&[Shooter::Mouse, Shooter::Tracker([1; 6])], 1.0, None);
        let mut slow = steady.clone();
        slow.advance(28.0);
        let mut run = Run::new(Site::Sewer, 1, &mouse);
        run.advance(2.0, &mouse);
        let mut paper = shotgun::Round::new(Load::Slug, 1);
        paper.advance(2.0, &mouse);
        let mut clays = Clays::new(1);
        clays.roster.join(&mouse);
        let shown = [
            shown(Screen::Playing, skim.clone()),
            shown(Screen::Playing, late),
            shown(Screen::Results, skim),
            shown(Screen::Playing, steady.clone()),
            shown(Screen::Playing, slow),
            shown(Screen::Results, steady),
            shown(Screen::Dungeon, run.clone()),
            shown(Screen::Results, run),
            shown(Screen::Shotgun, paper.clone()),
            shown(Screen::Results, paper),
            shown(Screen::Shotgun, clays.clone()),
            shown(Screen::Results, clays),
        ];
        expect![[r#"
            Mouse | 700 ×2 | 1:00 | 3 | Press Esc to leave the game
            Mouse | 700 ×2 | 0:00 | Time's up | Press Esc to leave the game
            Skim results | Mouse | 700 | 100% accuracy | 0 in a row | 0 skip shots | Play again | Choose a game | Main menu
            1 | Mouse | 0 | 10 left | 2 | Player 1 | 0 | 10 left | 3 | Press Esc to leave the game
            1 | Mouse | 0 | 10 left | 2 | Player 1 | 0 | 10 left | Nobody is shooting. Ending in 5 | Press Esc to leave the game
            Steady results | No shots fired | Play again | Choose a game | Main menu
            Mouse | 0 | ♥♥♥♥♥ | Tunnel 1 of 5 | Shoot every creature | Press Esc to leave the game
            You reached tunnel 1 of 5 | No shots fired | Play again | Choose a game | Main menu
            Mouse | 0 | 2 shells left | Slug, target 1 of 4 | 64 yd | Press Esc to leave the game
            Slug results | No shots fired | Play again | Choose a game | Main menu
            Mouse | 0 | 2 shells left | Stand 1 of 5, one clay | Crosser | Press Esc to leave the game
            Clays results | No shots fired | Play again | Choose a game | Main menu"#]].assert_eq(&shown.join("\n"));
    }

    #[test]
    fn a_new_page_shows_its_texts_at_once() {
        let mut steady = Round::new(Mode::Steady, 1, RULES);
        steady.seat(&[Shooter::Mouse], 1.0, None);
        let mut app = app(Screen::Playing);
        app.insert_resource(steady);
        let texts = texts(&mut app);
        assert!(texts.contains(&"10 left".to_owned()), "{texts:?}");
    }

    #[test]
    fn every_page_names_the_same_problem() {
        let glass = Glass {
            center: Vec3::ZERO,
            size: Vec2::ONE,
        };
        for (desktop, glass, heading) in [
            (Desktop::NotRunning, None, "Looking for Odyssey Desktop…"),
            (Desktop::TooOld, None, "Odyssey Desktop is too old"),
            (Desktop::Connected, None, "Screen not calibrated"),
            (Desktop::Connected, Some(glass), "No trackers connected"),
        ] {
            for screen in [
                Screen::Title,
                Screen::Games,
                Screen::Connection,
                Screen::Range,
                Screen::Shotgun,
            ] {
                let mut app = app(screen);
                let mut hub = app.world_mut().resource_mut::<Hub>();
                (hub.desktop, hub.glass) = (desktop, glass);
                let texts = texts(&mut app);
                assert!(texts.contains(&heading.to_owned()), "{screen:?}: {texts:?}");
            }
        }
    }

    #[test]
    fn a_game_says_why_nobody_can_play_until_the_mouse_is_a_player() {
        for mouse_player in [false, true] {
            let mut app = app(Screen::Shotgun);
            app.world_mut().resource_mut::<Settings>().mouse_player = mouse_player;
            app.insert_resource(Clays::new(1));
            let texts = texts(&mut app);
            let looking = texts.contains(&"Looking for Odyssey Desktop…".to_owned());
            assert_eq!(looking, !mouse_player, "{texts:?}");
        }
    }

    #[test]
    fn everyone_keeps_their_number_and_their_place_in_every_game() {
        /// The start of the HUD, and the numbers of the crosshairs.
        fn shown(screen: Screen, game: impl Resource) -> [String; 2] {
            let mut app = app(screen);
            let crosshair = |player| (Text::default(), Live::Number(player));
            app.world_mut()
                .spawn_batch(players(5).into_iter().map(crosshair));
            app.insert_resource(game);
            let hud = texts(&mut app)[..5 * 3].join(" ");
            let mut numbers = app.world_mut().query_filtered::<&Text, Without<ChildOf>>();
            let numbers: Vec<_> = numbers.iter(app.world()).map(|text| &*text.0).collect();
            [hud, numbers.join(" ")]
        }

        let everyone = players(5);
        // The first player has a score and is away. The second was away and comes back.
        let play = |roster: &mut Roster| {
            roster.join(&everyone);
            roster.score(everyone[0]).count(100);
            roster.join(&everyone[2..]);
            roster.join(&[&everyone[2..], &everyone[1..2]].concat());
        };
        let mut skim = Round::new(Mode::Skim, 1, RULES);
        play(&mut skim.roster);
        let mut run = Run::new(Site::Dungeon, 1, &everyone);
        play(&mut run.group.roster);
        // The hub does not know these trackers, so they have the same name.
        let hud = "1 Player 1 100 2 Player 1 0 3 Player 1 0 4 Player 1 0 5 Player 1 0";
        assert_eq!(shown(Screen::Playing, skim.clone()), [hud, "1 2 3 4 5"]);
        assert_eq!(shown(Screen::Dungeon, run), [hud, "1 2 3 4 5"]);
        // The numbers of the last game mean nothing on the range.
        assert_eq!(shown(Screen::Range, skim)[1].trim(), "");
    }

    #[test]
    fn the_range_lists_only_who_is_there() {
        let gone = Shooter::Tracker([1; 6]);
        let mut round = Round::new(Mode::Skim, 1, RULES);
        round.roster.score(gone);
        round.roster.join(&[Shooter::Mouse]);
        for (screen, listed) in [(Screen::Playing, true), (Screen::Range, false)] {
            let mut app = app(screen);
            app.world_mut().resource_mut::<Settings>().mouse_player = true;
            app.insert_resource(round.clone());
            let texts = texts(&mut app);
            assert!(texts.contains(&"Mouse".to_owned()), "{texts:?}");
            assert_eq!(texts.contains(&"Player 1".to_owned()), listed, "{texts:?}");
        }
    }
}
