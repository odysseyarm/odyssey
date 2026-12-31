//! What the graphics card does for each frame. The player chooses it in the settings, and the kind
//! of graphics card chooses it for the first start.

use std::thread::sleep;
use std::time::{Duration, Instant};

use bevy::anti_alias::fxaa::Fxaa;
use bevy::anti_alias::smaa::Smaa;
use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::{DepthPrepass, NormalPrepass};
use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::light::{DirectionalLightShadowMap, ShadowFilteringMethod};
use bevy::pbr::{ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel};
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::renderer::RenderAdapterInfo;
use bevy::time::TimeSystems;
use bevy::window::PresentMode;
use serde::{Deserialize, Serialize};
use wgpu_types::DeviceType;

use crate::game::Screen;
use crate::settings::Settings;
use crate::theme::{self, Fonts};
use crate::trace::{Frame, Supported};

/// How much an effect may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Level {
    Off,
    Low,
    Medium,
    High,
    Ultra,
}

impl Level {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum AntiAliasing {
    Off,
    Fxaa,
    Smaa,
}

/// The most lines of pixels that the scene is drawn with. A display with more of them shows it
/// enlarged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Resolution {
    P540,
    P720,
    P900,
    P1080,
    P1440,
    /// As many as the display has.
    Full,
}

impl Resolution {
    pub(crate) const ALL: [Self; 6] = [
        Self::P540,
        Self::P720,
        Self::P900,
        Self::P1080,
        Self::P1440,
        Self::Full,
    ];

    const fn lines(self) -> u32 {
        match self {
            Self::P540 => 540,
            Self::P720 => 720,
            Self::P900 => 900,
            Self::P1080 => 1080,
            Self::P1440 => 1440,
            Self::Full => u32::MAX,
        }
    }

    pub(crate) fn label(self) -> String {
        match self {
            Self::Full => "Full".to_owned(),
            _ => format!("{}p", self.lines()),
        }
    }

    /// The size of the scene in a window of this size, if it is smaller.
    fn within(self, window: UVec2) -> Option<UVec2> {
        let lines = self.lines();
        (lines < window.y).then(|| {
            let width = window.x as f32 * lines as f32 / window.y as f32;
            UVec2::new((width.round() as u32).max(1), lines)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Graphics {
    pub(crate) resolution: Resolution,
    pub(crate) anti_aliasing: AntiAliasing,
    pub(crate) shadows: Level,
    pub(crate) ambient_occlusion: Level,
    pub(crate) bloom: bool,
    pub(crate) ray_tracing: Level,
}

/// A choice for all of [`Graphics`] at once. Each one has bloom, because creatures that glow in the
/// dark are hard to see without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quality {
    Low,
    Medium,
    High,
    Ultra,
}

impl Quality {
    const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }

    pub(crate) const fn graphics(self) -> Graphics {
        match self {
            Self::Low => Graphics {
                resolution: Resolution::P720,
                anti_aliasing: AntiAliasing::Fxaa,
                shadows: Level::Low,
                ambient_occlusion: Level::Off,
                bloom: true,
                ray_tracing: Level::Off,
            },
            Self::Medium => Graphics {
                resolution: Resolution::P1080,
                anti_aliasing: AntiAliasing::Smaa,
                shadows: Level::Medium,
                ambient_occlusion: Level::Low,
                bloom: true,
                ray_tracing: Level::Off,
            },
            Self::High => Graphics {
                resolution: Resolution::P1440,
                anti_aliasing: AntiAliasing::Smaa,
                shadows: Level::High,
                ambient_occlusion: Level::High,
                bloom: true,
                ray_tracing: Level::Medium,
            },
            Self::Ultra => Graphics {
                resolution: Resolution::Full,
                anti_aliasing: AntiAliasing::Smaa,
                shadows: Level::Ultra,
                ambient_occlusion: Level::Ultra,
                bloom: true,
                ray_tracing: Level::High,
            },
        }
    }

    /// The choice for a graphics card nobody has chosen one for. One that is part of the processor
    /// shares its memory, and is many times slower than a card of its own. A card of its own that
    /// can't trace rays is old.
    const fn first(card: DeviceType, traces: bool) -> Self {
        match card {
            DeviceType::DiscreteGpu if traces => Self::High,
            DeviceType::DiscreteGpu => Self::Medium,
            _ => Self::Low,
        }
    }
}

impl Graphics {
    /// `None` when the player has changed a part of it.
    pub(crate) fn quality(self) -> Option<Quality> {
        Quality::ALL
            .into_iter()
            .find(|quality| quality.graphics() == self)
    }

    /// Whether every part is at least as good as in `other`.
    fn covers(self, other: Self) -> bool {
        self.resolution >= other.resolution
            && self.anti_aliasing >= other.anti_aliasing
            && self.shadows >= other.shadows
            && self.ambient_occlusion >= other.ambient_occlusion
            && self.bloom >= other.bloom
            && self.ray_tracing >= other.ray_tracing
    }

    /// The nearest quality above or below. One that the player has changed lies between two.
    pub(crate) fn stepped(self, up: bool) -> Option<Self> {
        let mut all = Quality::ALL.map(Quality::graphics).into_iter();
        if up {
            all.find(|quality| !self.covers(*quality))
        } else {
            all.rfind(|quality| self.covers(*quality) && *quality != self)
        }
    }
}

pub(crate) struct GraphicsPlugin;

impl Plugin for GraphicsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default())
            .add_systems(First, pace.before(TimeSystems))
            .add_systems(PreStartup, choose)
            .add_systems(Startup, hang_frame_rate)
            .add_systems(Update, (stretch, present, show_frame_rate, cast_shadows))
            .add_systems(
                PostUpdate,
                add_effects.before(bevy::camera::CameraUpdateSystems),
            );
    }
}

fn choose(card: Res<RenderAdapterInfo>, supported: Res<Supported>, mut settings: ResMut<Settings>) {
    if settings.graphics.is_none() {
        let quality = Quality::first(card.device_type, supported.0);
        info!("{} starts with {quality:?} graphics", card.name);
        settings.choose_graphics(quality.graphics());
    }
}

/// When the next frame starts. After a slow one, the rest do not hurry to catch up.
fn due(last: Option<Instant>, now: Instant, every: Duration) -> Instant {
    last.map_or(now, |last| (last + every).max(now))
}

/// Holds the frames to the limit. It waits before the game reads the aims, so that they are not
/// older for it.
fn pace(settings: Res<Settings>, mut last: Local<Option<Instant>>) {
    *last = (settings.frame_limit > 0).then(|| {
        let now = Instant::now();
        let next = due(*last, now, Duration::from_secs(1) / settings.frame_limit);
        sleep(next - now);
        next
    });
}

fn present(settings: Res<Settings>, mut window: Single<&mut Window>) {
    let mode = if settings.vertical_sync {
        PresentMode::AutoVsync
    } else {
        PresentMode::AutoNoVsync
    };
    if window.present_mode != mode {
        window.present_mode = mode;
    }
}

/// Shadows can't be turned off, because they show how far away a target is.
fn cast_shadows(settings: Res<Settings>, mut map: ResMut<DirectionalLightShadowMap>) {
    let size = match settings.graphics().shadows {
        Level::Off | Level::Low => 512,
        Level::Medium => 1024,
        Level::High => 2048,
        Level::Ultra => 4096,
    };
    if map.size != size {
        map.size = size;
    }
}

/// What the camera adds to the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Effects {
    anti_aliasing: AntiAliasing,
    ambient_occlusion: Level,
    bloom: bool,
    soft_shadows: bool,
    /// Draws the depth of everything first, so that only what shows gets its color and light.
    depth_first: bool,
}

impl Effects {
    /// `traced` is true while the ray tracer draws all of the picture.
    fn new(graphics: Graphics, screen: Screen, traced: bool) -> Self {
        let lagoon = screen.traits().lagoon;
        Self {
            // The rays of a pixel already smooth its edges.
            anti_aliasing: if lagoon && traced {
                AntiAliasing::Off
            } else {
                graphics.anti_aliasing
            },
            // The lagoon is bright and has few corners.
            ambient_occlusion: if lagoon {
                Level::Off
            } else {
                graphics.ambient_occlusion
            },
            bloom: graphics.bloom,
            soft_shadows: graphics.shadows > Level::Low,
            // Light is costly in dark places, and much of them is behind something else.
            depth_first: screen == Screen::Dungeon,
        }
    }
}

fn add_effects(
    mut commands: Commands,
    settings: Res<Settings>,
    screen: Res<State<Screen>>,
    frame: Res<Frame>,
    camera: Single<Entity, With<Camera3d>>,
    mut added: Local<Option<Effects>>,
) {
    let effects = Effects::new(settings.graphics(), *screen.get(), frame.wipe >= 1.0);
    if *added == Some(effects) {
        return;
    }
    *added = Some(effects);
    let mut camera = commands.entity(*camera);
    camera.remove::<(
        Fxaa,
        Smaa,
        Bloom,
        ScreenSpaceAmbientOcclusion,
        DepthPrepass,
        NormalPrepass,
    )>();
    match effects.anti_aliasing {
        AntiAliasing::Off => {}
        AntiAliasing::Fxaa => {
            camera.insert(Fxaa::default());
        }
        AntiAliasing::Smaa => {
            camera.insert(Smaa::default());
        }
    }
    if effects.depth_first {
        camera.insert(DepthPrepass);
    }
    if effects.bloom {
        camera.insert(Bloom::NATURAL);
    }
    let quality_level = match effects.ambient_occlusion {
        Level::Off => None,
        Level::Low => Some(ScreenSpaceAmbientOcclusionQualityLevel::Low),
        Level::Medium => Some(ScreenSpaceAmbientOcclusionQualityLevel::Medium),
        Level::High => Some(ScreenSpaceAmbientOcclusionQualityLevel::High),
        Level::Ultra => Some(ScreenSpaceAmbientOcclusionQualityLevel::Ultra),
    };
    if let Some(quality_level) = quality_level {
        camera.insert(ScreenSpaceAmbientOcclusion {
            quality_level,
            ..default()
        });
    }
    camera.insert(if effects.soft_shadows {
        ShadowFilteringMethod::Gaussian
    } else {
        ShadowFilteringMethod::Hardware2x2
    });
}

/// The picture of a scene that is drawn smaller than the window, and the camera that shows it there.
/// Texts, buttons, and crosshairs are drawn on top of it with all pixels of the display.
struct Stretched {
    size: UVec2,
    parts: [Entity; 2],
}

fn stretch(
    mut commands: Commands,
    settings: Res<Settings>,
    window: Single<&Window>,
    camera: Single<Entity, With<Camera3d>>,
    mut images: ResMut<Assets<Image>>,
    mut stretched: Local<Option<Stretched>>,
) {
    let size = settings
        .graphics()
        .resolution
        .within(window.physical_size());
    if stretched.as_ref().map(|stretched| stretched.size) == size {
        return;
    }
    if let Some(old) = stretched.take() {
        for part in old.parts {
            commands.entity(part).despawn();
        }
    }
    let mut scene = commands.entity(*camera);
    let Some(size) = size else {
        scene.insert(RenderTarget::default());
        return;
    };
    let picture = images.add(Image::new_target_texture(
        size.x,
        size.y,
        TextureFormat::Rgba8UnormSrgb,
        None,
    ));
    scene.insert(RenderTarget::Image(picture.clone().into()));
    let shows = commands.spawn((
        Camera2d,
        Camera {
            order: 1,
            ..default()
        },
        Msaa::Off,
    ));
    let shows = shows.id();
    let canvas = commands.spawn((
        ImageNode::new(picture).with_mode(NodeImageMode::Stretch),
        // Behind everything else.
        GlobalZIndex(i32::MIN),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            ..default()
        },
    ));
    *stretched = Some(Stretched {
        size,
        parts: [shows, canvas.id()],
    });
}

#[derive(Component)]
struct FrameRate;

fn hang_frame_rate(mut commands: Commands, fonts: Res<Fonts>) {
    commands
        .spawn((
            FrameRate,
            Visibility::Hidden,
            GlobalZIndex(1),
            Node {
                position_type: PositionType::Absolute,
                right: vw(5.0),
                top: vh(0.8),
                padding: UiRect::axes(vh(1.2), vh(0.3)),
                border_radius: BorderRadius::all(vh(1.0)),
                ..default()
            },
            BackgroundColor(theme::BACKING),
        ))
        .with_child((
            Text::default(),
            TextFont {
                font: fonts.regular.clone().into(),
                font_size: FontSize::Vh(theme::CAPTION),
                ..default()
            },
            TextColor(theme::FG_MUTED),
        ));
}

fn show_frame_rate(
    settings: Res<Settings>,
    time: Res<Time<Real>>,
    diagnostics: Res<DiagnosticsStore>,
    label: Single<(&mut Visibility, &Children), With<FrameRate>>,
    mut texts: Query<&mut Text>,
    mut next: Local<f32>,
) {
    let (mut visibility, children) = label.into_inner();
    visibility.set_if_neq(if settings.frame_rate {
        Visibility::Visible
    } else {
        Visibility::Hidden
    });
    // A number that changes with every frame can't be read.
    *next -= time.delta_secs();
    if *next > 0.0 {
        return;
    }
    *next = 0.5;
    let rate = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(bevy::diagnostic::Diagnostic::average);
    if let (Some(rate), Ok(mut text)) = (rate, texts.get_mut(children[0])) {
        text.0 = format!("{rate:.0} FPS");
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce as _;
    use proptest::prelude::*;

    use super::*;

    const LEVELS: [Level; 5] = [
        Level::Off,
        Level::Low,
        Level::Medium,
        Level::High,
        Level::Ultra,
    ];

    fn any_graphics() -> impl Strategy<Value = Graphics> {
        let smoothing = [AntiAliasing::Off, AntiAliasing::Fxaa, AntiAliasing::Smaa];
        let level = || prop::sample::select(&LEVELS[..]);
        (
            prop::sample::select(&Resolution::ALL[..]),
            prop::sample::select(smoothing.to_vec()),
            (level(), level(), level()),
            any::<bool>(),
        )
            .prop_map(|(resolution, anti_aliasing, levels, bloom)| Graphics {
                resolution,
                anti_aliasing,
                shadows: levels.0,
                ambient_occlusion: levels.1,
                bloom,
                ray_tracing: levels.2,
            })
    }

    #[test]
    fn each_quality_is_better_than_the_one_before() {
        for pair in Quality::ALL.windows(2) {
            let [less, more] = [pair[0], pair[1]].map(Quality::graphics);
            assert!(more.covers(less) && !less.covers(more), "{pair:?}");
            assert_eq!(less.stepped(true), Some(more));
            assert_eq!(more.stepped(false), Some(less));
        }
    }

    proptest! {
        /// Wherever the player has put the parts, a step up never takes the best away, and a step
        /// down never adds work.
        #[test]
        fn a_step_leads_from_any_mix_to_the_nearest_quality(mix in any_graphics()) {
            match mix.stepped(true) {
                Some(up) => prop_assert!(up.quality().is_some() && !mix.covers(up)),
                None => prop_assert!(mix.covers(Quality::Ultra.graphics())),
            }
            match mix.stepped(false) {
                Some(down) => {
                    prop_assert!(down.quality().is_some() && down != mix && mix.covers(down));
                }
                None => prop_assert!(
                    mix == Quality::Low.graphics() || !mix.covers(Quality::Low.graphics())
                ),
            }
        }
    }

    #[test]
    fn a_graphics_card_in_the_processor_starts_with_the_least_work() {
        for (card, traces, quality) in [
            (DeviceType::IntegratedGpu, false, Quality::Low),
            (DeviceType::IntegratedGpu, true, Quality::Low),
            (DeviceType::DiscreteGpu, false, Quality::Medium),
            (DeviceType::DiscreteGpu, true, Quality::High),
            (DeviceType::Cpu, false, Quality::Low),
        ] {
            assert_eq!(Quality::first(card, traces), quality, "{card:?} {traces}");
        }
    }

    #[test]
    fn a_scene_is_never_larger_than_its_window_and_keeps_its_shape() {
        for (resolution, window, scene) in [
            (Resolution::P720, (1920, 1080), Some((1280, 720))),
            (Resolution::P720, (3840, 2160), Some((1280, 720))),
            (Resolution::P1080, (3440, 1440), Some((2580, 1080))),
            (Resolution::P1080, (1920, 1080), None),
            (Resolution::P1440, (1920, 1080), None),
            (Resolution::Full, (7680, 4320), None),
            // A minimized window can have no size.
            (Resolution::P540, (0, 0), None),
            (Resolution::P540, (0, 600), Some((1, 540))),
        ] {
            let size = resolution.within(window.into());
            assert_eq!(size, scene.map(UVec2::from), "{resolution:?} {window:?}");
        }
    }

    #[test]
    fn frames_keep_their_rhythm_and_do_not_catch_up() {
        let start = Instant::now();
        let every = Duration::from_millis(10);
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(due(None, start, every), start);
        // The time that a frame takes is part of its share.
        assert_eq!(due(Some(start), at(4), every), at(10));
        assert_eq!(due(Some(at(10)), at(19), every), at(20));
        // A frame came too late, so the rhythm starts again from it.
        assert_eq!(due(Some(at(20)), at(55), every), at(55));
        assert_eq!(due(Some(at(55)), at(56), every), at(65));
    }

    #[test]
    fn a_place_gets_the_effects_that_show_there() {
        let high = Quality::High.graphics();
        let lagoon = Effects::new(high, Screen::Title, false);
        assert_eq!(lagoon.ambient_occlusion, Level::Off);
        assert_eq!(lagoon.anti_aliasing, AntiAliasing::Smaa);
        let traced = Effects::new(high, Screen::Title, true);
        assert_eq!(traced.anti_aliasing, AntiAliasing::Off);
        for screen in [Screen::Range, Screen::Shotgun, Screen::Dungeon] {
            // The tracer knows only the lagoon, whatever it did there last.
            for traced in [true, false] {
                let effects = Effects::new(high, screen, traced);
                assert_eq!(effects.anti_aliasing, AntiAliasing::Smaa);
                assert_eq!(effects.ambient_occlusion, Level::High);
                assert_eq!(effects.depth_first, screen == Screen::Dungeon);
            }
        }
    }

    /// A world with a camera, on this page and with these settings.
    fn world(screen: Screen, graphics: Graphics) -> (World, Entity) {
        let mut world = World::new();
        world.insert_resource(Settings {
            graphics: Some(graphics),
            ..default()
        });
        world.insert_resource(State::new(screen));
        world.init_resource::<Frame>();
        world.init_resource::<Assets<Image>>();
        world.spawn(Window::default());
        let camera = world.spawn(Camera3d::default()).id();
        (world, camera)
    }

    #[test]
    fn effects_come_and_go_with_the_settings() {
        let (mut world, camera) = world(Screen::Range, Quality::High.graphics());
        world.run_system_once(add_effects).unwrap();
        let has = |world: &World| {
            let camera = world.entity(camera);
            [
                camera.contains::<Fxaa>(),
                camera.contains::<Smaa>(),
                camera.contains::<Bloom>(),
                camera.contains::<ScreenSpaceAmbientOcclusion>(),
                camera.contains::<DepthPrepass>(),
                camera.contains::<NormalPrepass>(),
            ]
        };
        assert_eq!(has(&world), [false, true, true, true, true, true]);
        let low = Quality::Low.graphics();
        world.resource_mut::<Settings>().graphics = Some(Graphics {
            bloom: false,
            ..low
        });
        world.run_system_once(add_effects).unwrap();
        assert_eq!(has(&world), [true, false, false, false, false, false]);
        world.insert_resource(State::new(Screen::Dungeon));
        world.run_system_once(add_effects).unwrap();
        assert_eq!(has(&world), [true, false, false, false, true, false]);
    }

    #[test]
    fn a_smaller_scene_is_shown_by_a_camera_of_its_own() {
        let (mut world, camera) = world(Screen::Title, Quality::Low.graphics());
        world
            .query::<&mut Window>()
            .single_mut(&mut world)
            .unwrap()
            .resolution = (1920, 1080).into();
        let stretch = world.register_system(stretch);
        let shown = |world: &mut World| {
            let target = world.get::<RenderTarget>(camera).unwrap();
            let size = target.as_image().map(|image| {
                let image = world.resource::<Assets<Image>>().get(image);
                image.expect("the scene has a picture").size()
            });
            let cameras = world
                .query_filtered::<(), With<Camera2d>>()
                .iter(world)
                .len();
            let pictures = world.query::<&ImageNode>().iter(world).len();
            (size, cameras, pictures)
        };
        for (resolution, scene) in [
            (Resolution::P720, Some(UVec2::new(1280, 720))),
            (Resolution::P540, Some(UVec2::new(960, 540))),
            (Resolution::Full, None),
            (Resolution::P900, Some(UVec2::new(1600, 900))),
        ] {
            let graphics = Quality::Low.graphics();
            world.resource_mut::<Settings>().graphics = Some(Graphics {
                resolution,
                ..graphics
            });
            // Nothing piles up while the setting stays.
            for _ in 0..2 {
                world.run_system(stretch).unwrap();
            }
            let count = usize::from(scene.is_some());
            assert_eq!(shown(&mut world), (scene, count, count), "{resolution:?}");
        }
    }
}
