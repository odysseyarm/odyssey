//! Keeps a place dark until the graphics card can draw all of it.
//!
//! The programs that draw a surface compile on other threads when the surface first shows. The depth
//! of a surface has a program of its own. When that one is ready first, the surface hides what is
//! behind it, and is black.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bevy::camera::visibility::VisibilitySystems;
use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::{Render, RenderApp, RenderSystems};

use crate::game::Screen;
use crate::theme::{self, Fonts};

/// Frames in a row in which nothing compiles before the place shows. Its models arrive in one of
/// the first frames, and the state of the compiler is known two frames late.
const QUIET: u32 = 8;
/// Seconds after which the place shows in any case.
const LONGEST: f32 = 10.0;
/// Seconds after which a text says why it is dark.
const PATIENCE: f32 = 0.5;

/// Closed from `close` until everything has compiled. What compiles after that does not close it
/// again.
#[derive(Resource, Default)]
pub(crate) struct Curtain {
    closed: bool,
    quiet: u32,
    seconds: f32,
}

impl Curtain {
    pub(crate) fn close(&mut self) {
        *self = Self {
            closed: true,
            ..default()
        };
    }

    pub(crate) const fn is_open(&self) -> bool {
        !self.closed
    }

    /// Whether the graphics card has drawn everything at least once.
    pub(crate) const fn is_settled(&self) -> bool {
        self.quiet >= QUIET
    }

    #[cfg(test)]
    pub(crate) fn settled() -> Self {
        Self {
            quiet: QUIET,
            ..default()
        }
    }

    fn advance(&mut self, compiling: bool, seconds: f32) {
        self.seconds += seconds;
        self.quiet = if compiling { 0 } else { self.quiet + 1 };
        if self.is_settled() || self.seconds >= LONGEST {
            self.closed = false;
        }
    }
}

/// Whether games and shots go on.
pub(crate) fn open(curtain: Res<Curtain>) -> bool {
    curtain.is_open()
}

/// Written by the renderer, which has a world of its own.
#[derive(Resource, Clone, Default)]
struct Compiling(Arc<AtomicBool>);

#[derive(Component)]
struct Cloth;

#[derive(Component)]
struct Note;

pub(crate) struct CurtainPlugin;

impl Plugin for CurtainPlugin {
    fn build(&self, app: &mut App) {
        let compiling = Compiling::default();
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render
                .insert_resource(compiling.clone())
                .add_systems(Render, report.in_set(RenderSystems::Cleanup));
        }
        app.insert_resource(compiling)
            .init_resource::<Curtain>()
            .add_systems(Startup, hang)
            .add_systems(PreUpdate, advance)
            .add_systems(
                PostUpdate,
                draw.before(VisibilitySystems::VisibilityPropagate),
            );
    }
}

fn report(cache: Res<PipelineCache>, compiling: Res<Compiling>) {
    let waits = cache.waiting_pipelines().next().is_some();
    compiling.0.store(waits, Ordering::Relaxed);
}

fn hang(mut commands: Commands, fonts: Res<Fonts>) {
    let cloth = commands.spawn((
        Cloth,
        Visibility::Hidden,
        // Behind the texts and buttons of the game.
        GlobalZIndex(-1),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        BackgroundColor(Color::BLACK),
    ));
    let cloth = cloth.id();
    commands.spawn((
        ChildOf(cloth),
        Note,
        Text::new("Loading"),
        TextFont {
            font: fonts.semibold.clone().into(),
            font_size: FontSize::Vh(theme::BODY * 1.5),
            ..default()
        },
        TextColor(theme::FG_MUTED),
    ));
}

fn advance(time: Res<Time<Real>>, compiling: Res<Compiling>, mut curtain: ResMut<Curtain>) {
    curtain.advance(compiling.0.load(Ordering::Relaxed), time.delta_secs());
}

fn draw(
    curtain: Res<Curtain>,
    screen: Res<State<Screen>>,
    mut cloth: Single<&mut Visibility, (With<Cloth>, Without<Note>)>,
    mut note: Single<&mut Visibility, With<Note>>,
) {
    // A player can go back to the menu in the meantime.
    let covers = !curtain.is_open() && !screen.traits().lagoon;
    cloth.set_if_neq(if covers {
        Visibility::Visible
    } else {
        Visibility::Hidden
    });
    note.set_if_neq(if curtain.seconds > PATIENCE {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    #[test]
    fn a_place_shows_once_nothing_compiles_and_stays() {
        let mut curtain = Curtain::default();
        assert!(curtain.is_open());
        curtain.close();
        // The compiler starts late, so a few quiet frames are not enough.
        for compiling in [false, false, false, true, true] {
            curtain.advance(compiling, FRAME);
            assert!(!curtain.is_open());
        }
        for _ in 1..QUIET {
            curtain.advance(false, FRAME);
            assert!(!curtain.is_open());
        }
        curtain.advance(false, FRAME);
        assert!(curtain.is_open());
        curtain.advance(true, FRAME);
        assert!(curtain.is_open(), "a surface that appears in a fight");
    }

    #[test]
    fn a_program_that_never_compiles_does_not_stop_the_game() {
        let mut curtain = Curtain::default();
        curtain.close();
        let frames = (0..).take_while(|_| {
            curtain.advance(true, FRAME);
            !curtain.is_open()
        });
        let seconds = frames.count() as f32 * FRAME;
        assert!((seconds - LONGEST).abs() < 0.1, "{seconds}");
    }
}
