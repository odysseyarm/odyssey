//! The scenes of the two ranges. Lengths are in meters, and the origin is the center of the
//! player's screen, with +Z toward the player.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::light::{CascadeShadowConfigBuilder, EnvironmentMapLight, NotShadowCaster, Skybox};
use bevy::math::Affine2;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use super::paint;
use super::rules::{PAPER, Place, YARD};
use crate::curtain::Curtain;
use crate::game::Screen;

/// The lagoon stays loaded, so the ranges are drawn on a layer of their own.
pub(crate) const LAYER: usize = 1;
/// The floor, below the center of the screen.
pub(crate) const FLOOR: f32 = -1.35;
const NIGHT: f32 = 0.025;
/// Distance between two marks on the way to the targets.
const MARKS: f32 = 5.0 * YARD;
const SUN: Color = Color::srgb(1.0, 0.95, 0.87);
const MOON: Color = Color::srgb(0.42, 0.58, 1.0);
/// Heading of the sun, behind the player's left shoulder, so that the targets are lit.
const SUN_HEADING: f32 = 2.5;
const FOG: Color = Color::srgb(0.66, 0.74, 0.84);

/// Belongs to one range, and goes when the range changes.
#[derive(Component)]
pub(super) struct Built;

/// Stops shots, and keeps their marks.
#[derive(Component)]
pub(super) struct Solid;

/// The scoring sheet itself. Its parent is the target it hangs on.
#[derive(Component)]
pub(super) struct Sheet;

/// The target that moves to the chosen distance.
#[derive(Component)]
pub(super) struct Lane;

/// Shown only with one kind of target.
#[derive(Component)]
pub(super) struct Only(pub(super) super::rules::Targets);

/// The part of a steel target that falls. `up` is 1 while it stands.
#[derive(Component)]
pub(super) struct Hinge {
    pub(super) stand: usize,
    pub(super) up: f32,
}

#[derive(Component)]
pub(super) struct Plate(pub(super) usize);

/// A light, with the brightness it has by day.
#[derive(Component)]
pub(crate) struct Lit(f32);

/// The scene to build: a range with its targets, or the open field behind the outdoor one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grounds {
    Range(Place),
    /// Flat far enough for long shots, with no targets and no berm.
    Field,
}

/// Materials that change while the range is used.
#[derive(Resource)]
pub(crate) struct Look {
    pub(super) steel: Handle<StandardMaterial>,
    pub(super) enemy: Handle<StandardMaterial>,
    pub(super) friendly: Handle<StandardMaterial>,
    pub(super) hole: Handle<Image>,
    pub(super) quad: Handle<Mesh>,
    /// The glowing tubes, and how bright they are by day.
    tubes: Option<(Handle<StandardMaterial>, LinearRgba)>,
    sky: Option<Handle<Image>>,
}

/// Places of the steel targets: across, and away from the screen.
pub(super) const fn steel_spots(place: Place) -> &'static [(f32, f32)] {
    match place {
        Place::Outdoor => &[
            (2.1, 8.6),
            (-4.9, 9.9),
            (10.1, 12.1),
            (-2.2, 13.4),
            (9.1, 18.3),
            (-6.3, 18.7),
            (-13.9, 21.5),
            (1.2, 22.0),
        ],
        Place::Indoor => &[
            (0.8, 6.5),
            (-1.7, 8.0),
            (2.8, 9.5),
            (-3.2, 11.5),
            (0.0, 13.0),
            (2.0, 15.5),
            (-1.6, 17.0),
            (3.3, 18.0),
        ],
    }
}

struct Builder<'a, 'w, 's> {
    /// The screen the scene is left with.
    screen: Screen,
    commands: &'a mut Commands<'w, 's>,
    meshes: &'a mut Assets<Mesh>,
    materials: &'a mut Assets<StandardMaterial>,
    images: &'a mut Assets<Image>,
    block: Handle<Mesh>,
}

type Skin = Handle<StandardMaterial>;

fn matte(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        perceptual_roughness: 0.85,
        ..default()
    }
}

impl Builder<'_, '_, '_> {
    fn part(&mut self, mesh: Handle<Mesh>, skin: &Skin, at: Transform) -> EntityCommands<'_> {
        self.commands.spawn((
            Built,
            Solid,
            DespawnOnExit(self.screen),
            RenderLayers::layer(LAYER),
            Mesh3d(mesh),
            MeshMaterial3d(skin.clone()),
            at,
        ))
    }

    /// A box, given its center and full size.
    fn block(&mut self, skin: &Skin, center: Vec3, size: Vec3) -> EntityCommands<'_> {
        let at = Transform::from_translation(center).with_scale(size);
        self.part(self.block.clone(), skin, at)
    }

    fn empty(&mut self, at: Transform) -> Entity {
        self.commands
            .spawn((
                Built,
                DespawnOnExit(self.screen),
                RenderLayers::layer(LAYER),
                at,
                Visibility::default(),
            ))
            .id()
    }

    fn skin(&mut self, material: StandardMaterial) -> Skin {
        self.materials.add(material)
    }

    fn photographed(&mut self, [color, normal]: [Image; 2], tint: Color) -> StandardMaterial {
        StandardMaterial {
            base_color_texture: Some(self.images.add(color)),
            normal_map_texture: Some(self.images.add(normal)),
            ..matte(tint)
        }
    }

    /// A paper target hanging from its top edge, 45 inches above `at`. Returns the whole target.
    fn paper(&mut self, sheet: &Skin, at: Vec3) -> Entity {
        let whole = self.empty(Transform::from_translation(at));
        let mesh = self.meshes.add(Cuboid::new(PAPER.x, PAPER.y, 0.003));
        let backing = self.skin(matte(Color::srgb(0.55, 0.42, 0.28)));
        let face = self.meshes.add(Rectangle::from_size(PAPER));
        let front = Transform::from_xyz(0.0, 0.0, 0.003);
        let face = self.part(face, sheet, front).insert(Sheet).id();
        let back = self
            .part(mesh, &backing, Transform::from_xyz(0.0, 0.0, -0.002))
            .id();
        self.commands.entity(whole).add_children(&[face, back]);
        whole
    }

    /// Steel targets lie flat until they stand up.
    fn steel(&mut self, place: Place, look: &Look) {
        let outline = self.meshes.add(slab(&figure(), 0.012));
        let base = self.skin(StandardMaterial {
            metallic: 0.8,
            perceptual_roughness: 0.5,
            ..matte(Color::srgb(0.16, 0.16, 0.17))
        });
        for (stand, (across, away)) in steel_spots(place).iter().enumerate() {
            let facing = (across / away).atan() * 0.8;
            let at = Transform::from_xyz(*across, FLOOR, -away)
                .with_rotation(Quat::from_rotation_y(-facing));
            let whole = self.empty(at);
            self.commands
                .entity(whole)
                .insert(Only(super::rules::Targets::Steel));
            let hinge = self.empty(Transform::from_xyz(0.0, 0.1, 0.0));
            self.commands.entity(hinge).insert(Hinge { stand, up: 0.0 });
            let standing = self
                .part(outline.clone(), &look.steel, Transform::default())
                .insert(Plate(stand))
                .id();
            self.commands.entity(hinge).add_child(standing);
            let parts = [
                (Vec3::new(0.0, 0.03, -0.35), Vec3::new(0.7, 0.05, 0.08)),
                (Vec3::new(0.0, 0.03, 0.12), Vec3::new(0.7, 0.05, 0.08)),
                (Vec3::new(-0.28, 0.05, -0.1), Vec3::new(0.05, 0.08, 0.5)),
                (Vec3::new(0.28, 0.05, -0.1), Vec3::new(0.05, 0.08, 0.5)),
            ];
            let mut children = vec![hinge];
            for (center, size) in parts {
                children.push(self.block(&base, center, size).id());
            }
            self.commands.entity(whole).add_children(&children);
        }
    }
}

/// Half of a person's outline from the bottom up, mirrored.
fn figure() -> Vec<Vec2> {
    let mut right: Vec<Vec2> = vec![
        Vec2::new(0.14, 0.0),
        Vec2::new(0.19, 0.35),
        Vec2::new(0.23, 0.72),
        Vec2::new(0.225, 0.8),
        Vec2::new(0.19, 0.86),
        Vec2::new(0.1, 0.9),
        Vec2::new(0.06, 0.93),
    ];
    right.extend((0..=8).map(|step| {
        let turn = -0.95 + f32::from(step as u8) / 8.0 * (std::f32::consts::FRAC_PI_2 + 0.95);
        Vec2::new(turn.cos() * 0.095, 1.03 + turn.sin() * 0.115)
    }));
    let left = right.iter().rev().skip(1).map(|p| Vec2::new(-p.x, p.y));
    let left: Vec<Vec2> = left.collect();
    right.extend(left);
    right
}

/// The neck of the figure, from which every corner of the outline is visible.
fn core(outline: &[Vec2]) -> Vec2 {
    let top = outline.iter().map(|p| p.y).fold(0.0, f32::max);
    Vec2::new(0.0, top * 0.786)
}

/// A plate cut along an outline, which must be visible as a whole from its [`core`].
/// The outline runs counterclockwise.
fn slab(outline: &[Vec2], thickness: f32) -> Mesh {
    let middle = core(outline);
    let half = thickness / 2.0;
    let mut corners: Vec<[f32; 3]> = Vec::new();
    for (index, a) in outline.iter().enumerate() {
        let b = outline[(index + 1) % outline.len()];
        let at = |p: Vec2, z: f32| [p.x, p.y, z];
        corners.extend([at(middle, half), at(*a, half), at(b, half)]);
        corners.extend([at(middle, -half), at(b, -half), at(*a, -half)]);
        corners.extend([at(*a, half), at(*a, -half), at(b, half)]);
        corners.extend([at(b, half), at(*a, -half), at(b, -half)]);
    }
    let uvs: Vec<[f32; 2]> = corners.iter().map(|[x, y, _]| [*x, *y]).collect();
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, corners)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_computed_flat_normals()
}

fn smooth(from: f32, to: f32, at: f32) -> f32 {
    let t = ((at - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Rolling ground from waves that do not line up, about -1 to 1.
fn rolling(x: f32, z: f32) -> f32 {
    0.5 * (x * 0.031 + 1.3).sin() * (z * 0.027).cos()
        + 0.3 * (x * 0.067 - z * 0.041).sin()
        + 0.2 * (x * 0.13 + z * 0.11 + 0.7).sin()
}

/// Height of the outdoor ground. The range is flat, with a berm behind the targets and lower ones
/// at the sides, and hills beyond. The field has no berms, and its hills start farther away.
fn ground(x: f32, z: f32, field: bool) -> f32 {
    let away = -z;
    let back = smooth(25.5, 31.0, away) * (1.0 - 0.8 * smooth(33.0, 46.0, away)) * 4.6;
    let side = smooth(17.0, 21.5, x.abs()) * (1.0 - 0.7 * smooth(23.0, 34.0, x.abs())) * 2.6;
    let berms = if field { 0.0 } else { back.max(side) };
    let (near, far) = if field { (170.0, 320.0) } else { (38.0, 190.0) };
    let hills = smooth(near, far, x.hypot(z)) * (15.0 + 13.0 * rolling(x, z));
    // Higher bumps in the field would hide the clays that roll on it.
    let rough = if field {
        0.0
    } else {
        0.3 * smooth(17.0, 30.0, x.abs().max(away)) * rolling(x * 9.0, z * 9.0)
    };
    let bumps = 0.02 * (x * 2.1).sin() * (z * 1.7).cos() + rough;
    FLOOR + berms + hills + bumps
}

/// A sheet that follows the ground, raised by `lift`. `at` maps a grid from -1 to 1 to a place on
/// the ground, and `cover` gives a tint there. A cell with these corners is left out if it does not
/// `show`.
fn terrain(
    field: bool,
    cells: u32,
    lift: impl Fn(Vec2) -> f32,
    at: impl Fn(Vec2) -> Vec2,
    cover: impl Fn(Vec2) -> [f32; 4],
    show: impl Fn([Vec2; 4]) -> bool,
) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut colors = Vec::new();
    let corner =
        |row: u32, column: u32| at(Vec2::new(column as f32, row as f32) / cells as f32 * 2.0 - 1.0);
    for row in 0..=cells {
        for column in 0..=cells {
            let spot = corner(row, column);
            let height = |x: f32, z: f32| ground(spot.x + x, spot.y + z, field);
            positions.push([spot.x, height(0.0, 0.0) + lift(spot), spot.y]);
            let slope = Vec3::new(
                height(-0.2, 0.0) - height(0.2, 0.0),
                0.4,
                height(0.0, -0.2) - height(0.0, 0.2),
            );
            normals.push(slope.normalize().to_array());
            uvs.push([spot.x / 2.4, spot.y / 2.4]);
            colors.push(cover(spot));
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corners = [(0, 0), (0, 1), (1, 0), (1, 1)];
            if !show(corners.map(|(down, right)| corner(row + down, column + right))) {
                continue;
            }
            let a = row * (cells + 1) + column;
            let (b, c) = (a + 1, a + cells + 1);
            indices.extend([a, c, b, b, c, c + 1]);
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
    .with_inserted_indices(Indices::U32(indices))
    .with_generated_tangents()
    .expect("the ground has normals and texture coordinates")
}

/// A tuft of grass: thin blades that lean out from the middle.
fn tuft() -> Mesh {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    for blade in 0..9 {
        let turn = blade as f32 * 2.4;
        let out = Vec3::new(turn.cos(), 0.0, turn.sin());
        let side = Vec3::new(-out.z, 0.0, out.x) * 0.006;
        let root = out * 0.03;
        let tall = 0.16 + 0.1 * (turn * 3.0).sin().abs();
        let bend = root + out * 0.03 + Vec3::Y * tall * 0.6;
        let tip = root + out * 0.1 + Vec3::Y * tall;
        for corner in [root - side, root + side, bend, bend, root + side, tip] {
            positions.push(corner.to_array());
            let light = 0.35 + 0.65 * corner.y / 0.26;
            colors.push([light, light, light, 1.0]);
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
}

/// Repeatable scatter from 0 to 1.
fn scatter(index: u32, lane: u32) -> f32 {
    let mut hash = index.wrapping_mul(0x9e37_79b1) ^ lane.wrapping_mul(0x85eb_ca77);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0x2c1b_3c6d);
    hash = (hash ^ (hash >> 12)).wrapping_mul(0x297a_2d39);
    (hash >> 8) as f32 / 16_777_216.0
}

pub(crate) fn build(
    grounds: Grounds,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
) -> Look {
    let painted = |color: Color| StandardMaterial {
        metallic: 0.35,
        perceptual_roughness: 0.42,
        ..matte(color)
    };
    let mut look = Look {
        steel: materials.add(StandardMaterial {
            metallic: 0.9,
            perceptual_roughness: 0.45,
            ..matte(Color::srgb(0.32, 0.33, 0.35))
        }),
        enemy: materials.add(painted(Color::srgb(0.78, 0.1, 0.07))),
        friendly: materials.add(painted(Color::srgb(0.08, 0.3, 0.8))),
        hole: images.add(paint::hole()),
        quad: meshes.add(Rectangle::from_length(1.0)),
        tubes: None,
        sky: None,
    };
    let mut builder = Builder {
        screen: match grounds {
            Grounds::Range(_) => Screen::Range,
            Grounds::Field => Screen::Shotgun,
        },
        block: meshes.add(Cuboid::from_length(1.0)),
        commands,
        meshes,
        materials,
        images,
    };
    match grounds {
        Grounds::Field => outdoor(&mut builder, None, &mut look),
        Grounds::Range(place) => {
            let sheet = StandardMaterial {
                base_color_texture: Some(builder.images.add(paint::paper())),
                ..matte(Color::WHITE)
            };
            let sheet = builder.skin(sheet);
            match place {
                Place::Outdoor => outdoor(&mut builder, Some(&sheet), &mut look),
                Place::Indoor => indoor(&mut builder, &sheet, &mut look),
            }
            builder.steel(place, &look);
        }
    }
    look
}

/// The outdoor range, or without a `sheet` for its paper, the open field.
fn outdoor(b: &mut Builder, sheet: Option<&Skin>, look: &mut Look) {
    let field = sheet.is_none();
    // Fine cells near the player, coarse ones in the distance.
    let spread = |v: f32| v * 34.0 + v.powi(3) * 330.0;
    // The worn lane in front of the player, and the face of the berm that catches bullets.
    let worn = |spot: Vec2| {
        let ragged = 1.1 * rolling(spot.x * 11.0, spot.y * 11.0);
        let lane = 1.0 - smooth(3.2, 5.0, spot.x.abs() + ragged);
        let away = -spot.y;
        let face = smooth(24.6, 26.4, away + ragged) * (1.0 - smooth(29.6, 31.2, away + ragged));
        let face = face * (1.0 - smooth(13.0, 16.5, spot.x.abs() + ragged));
        let face = if field { 0.0 } else { face };
        [1.0, 1.0, 1.0, lane.max(face).min(1.0)]
    };
    // One after another, these would hold up the game for half a second.
    let ((sky, sun), grass, dirt, meadow, patch) = std::thread::scope(|scope| {
        let meadow = scope.spawn(|| {
            terrain(
                field,
                300,
                |_| 0.0,
                |grid| Vec2::new(spread(grid.x), spread(grid.y)),
                |spot| {
                    let shade = 0.86 + 0.16 * rolling(spot.x * 2.3, spot.y * 2.3);
                    [shade, shade, shade * 0.94, 1.0]
                },
                |_| true,
            )
        });
        let patch = scope.spawn(|| {
            terrain(
                field,
                150,
                // The coarse field cuts the corners of the berm, so the patch needs more room there.
                |spot| {
                    let berm = if field {
                        0.0
                    } else {
                        smooth(23.5, 27.0, -spot.y)
                    };
                    0.012 + 0.3 * berm
                },
                |grid| Vec2::new(grid.x * 17.5, -13.5 + grid.y * 18.5),
                worn,
                |corners| corners.into_iter().any(|corner| worn(corner)[3] > 0.0),
            )
        });
        let read = |jpeg: &'static [u8], color| scope.spawn(move || paint::photograph(jpeg, color));
        let grass = [
            read(include_bytes!("../../assets/grass.jpg"), true),
            read(include_bytes!("../../assets/grass_normal.jpg"), false),
        ];
        let dirt = [
            read(include_bytes!("../../assets/dirt.jpg"), true),
            read(include_bytes!("../../assets/dirt_normal.jpg"), false),
        ];
        let done = |photo: std::thread::ScopedJoinHandle<Image>| {
            photo
                .join()
                .expect("the photographs are built into the game")
        };
        let sky = paint::sky(SUN_HEADING);
        let [meadow, patch] =
            [meadow, patch].map(|mesh| mesh.join().expect("the ground is plain math"));
        (sky, grass.map(done), dirt.map(done), meadow, patch)
    });
    look.sky = Some(b.images.add(sky));
    b.commands.spawn((
        Built,
        DespawnOnExit(b.screen),
        RenderLayers::layer(LAYER),
        DirectionalLight {
            illuminance: 9_500.0,
            color: SUN,
            shadow_maps_enabled: true,
            ..default()
        },
        CascadeShadowConfigBuilder {
            maximum_distance: 70.0,
            first_cascade_far_bound: 7.0,
            ..default()
        }
        .build(),
        Lit(9_500.0),
        Transform::from_translation(sun).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let grass = b.photographed(grass, Color::srgb(0.86, 0.95, 0.72));
    let grass = b.skin(grass);
    let meadow = b.meshes.add(meadow);
    b.part(meadow, &grass, Transform::default())
        .insert(NotShadowCaster);

    let dirt = b.photographed(dirt, Color::srgb(1.0, 0.93, 0.82));
    let dirt = b.skin(StandardMaterial {
        alpha_mode: AlphaMode::Blend,
        ..dirt
    });
    let patch = b.meshes.add(patch);
    b.part(patch, &dirt, Transform::default())
        .insert(NotShadowCaster);

    let blades = b.skin(StandardMaterial {
        double_sided: true,
        cull_mode: None,
        ..matte(Color::srgb(0.42, 0.55, 0.2))
    });
    let blades_mesh = b.meshes.add(tuft());
    for index in 0..5200 {
        let near = index % 3 != 0;
        let reach = if near { 11.0 } else { 27.0 };
        let x = (scatter(index, 1) - 0.5) * 2.0 * if near { 12.0 } else { 26.0 };
        let z = 2.0 - scatter(index, 2) * (reach + 2.0) * 1.15;
        if worn(Vec2::new(x, z))[3] > 0.15 {
            continue;
        }
        let size = 0.55 + 0.75 * scatter(index, 3);
        let at = Transform::from_xyz(x, ground(x, z, field) - 0.01, z)
            .with_rotation(Quat::from_rotation_y(scatter(index, 4) * 6.3))
            .with_scale(Vec3::new(size, size, size));
        b.part(blades_mesh.clone(), &blades, at)
            .remove::<Solid>()
            .insert(NotShadowCaster);
    }

    let needles = [
        Color::srgb(0.10, 0.22, 0.13),
        Color::srgb(0.14, 0.27, 0.14),
        Color::srgb(0.09, 0.19, 0.14),
    ]
    .map(|color| b.skin(matte(color)));
    let bark = b.skin(matte(Color::srgb(0.25, 0.17, 0.11)));
    let cone = b.meshes.add(Cone::new(1.0, 1.0).mesh().resolution(11));
    let trunk = b.meshes.add(Cylinder::new(0.5, 1.0));
    for index in 0..230 {
        let heading = (scatter(index, 5) - 0.5) * 3.4;
        // The field's trees stand behind its longest shot.
        let nearest = if field { 180.0 } else { 44.0 };
        let away = nearest + 120.0 * scatter(index, 6).powi(2);
        let (x, z) = (heading.sin() * away, -heading.cos() * away);
        let tall = 6.0 + 7.0 * scatter(index, 7);
        let foot = Vec3::new(x, ground(x, z, field) - 0.3, z);
        b.part(
            trunk.clone(),
            &bark,
            Transform::from_translation(foot + Vec3::Y * tall * 0.12).with_scale(Vec3::new(
                0.36,
                tall * 0.24,
                0.36,
            )),
        );
        for tier in 0..7_u8 {
            let up = f32::from(tier) / 7.0;
            let ragged = 0.88 + 0.24 * scatter(index * 7 + u32::from(tier), 8);
            let wide = tall * 0.23 * (1.0 - up * 0.85) * ragged;
            let at = Transform::from_translation(foot + Vec3::Y * tall * (0.24 + up * 0.76))
                .with_rotation(Quat::from_euler(
                    EulerRot::XZY,
                    0.16 * (scatter(index, 9) - 0.5),
                    0.16 * (scatter(index, 10) - 0.5),
                    f32::from(tier) * 0.9,
                ))
                .with_scale(Vec3::new(wide, tall * 0.24, wide));
            b.part(cone.clone(), &needles[index as usize % 3], at);
        }
    }

    let timber = b.skin(matte(Color::srgb(0.44, 0.33, 0.22)));
    let band = b.skin(matte(Color::srgb(0.93, 0.92, 0.88)));
    for step in 1..=5_u8 {
        for side in [-1.0, 1.0] {
            let z = -f32::from(step) * MARKS;
            let foot = Vec3::new(side * 6.2, ground(side * 6.2, z, field), z);
            b.block(&timber, foot + Vec3::Y * 0.42, Vec3::new(0.1, 0.9, 0.1));
            for mark in 0..step {
                let up = 0.78 - f32::from(mark) * 0.09;
                b.block(&band, foot + Vec3::Y * up, Vec3::new(0.106, 0.045, 0.106));
            }
        }
    }
    let Some(sheet) = sheet else { return };
    for column in -4..=4_i8 {
        for row in 0..2_i8 {
            let stagger = f32::from(row) * 0.6;
            let center = Vec3::new(
                f32::from(column) * 3.1 + stagger,
                FLOOR + 0.13 + f32::from(row) * 0.25,
                -25.2,
            );
            b.block(&timber, center, Vec3::new(3.04, 0.24, 0.24));
        }
    }

    let target = b.paper(sheet, Vec3::new(0.0, 0.0, -5.0));
    b.commands
        .entity(target)
        .insert((Lane, Only(super::rules::Targets::Paper)));
    let half = PAPER / 2.0;
    let floor = FLOOR - 0.02;
    let mut frame = vec![
        (
            Vec3::new(0.0, half.y - 0.05, -0.03),
            Vec3::new(0.74, 0.07, 0.035),
        ),
        (
            Vec3::new(0.0, -half.y + 0.05, -0.03),
            Vec3::new(0.74, 0.07, 0.035),
        ),
    ];
    for side in [-1.0, 1.0] {
        let x = side * (half.x + 0.03);
        frame.push((
            Vec3::new(x, f32::midpoint(half.y, floor), -0.03),
            Vec3::new(0.045, half.y - floor, 0.045),
        ));
        frame.push((Vec3::new(x, floor + 0.05, 0.0), Vec3::new(0.05, 0.08, 0.8)));
    }
    for (center, size) in frame {
        let piece = b.block(&timber, center, size).id();
        b.commands.entity(target).add_child(piece);
    }
}

fn indoor(b: &mut Builder, sheet: &Skin, look: &mut Look) {
    const WIDE: f32 = 9.6;
    const TALL: f32 = 3.1;
    const DEEP: f32 = 24.0;
    const NEAR: f32 = 5.0;
    let top = FLOOR + TALL;
    let middle = f32::midpoint(NEAR, -DEEP);
    let long = NEAR + DEEP;

    let concrete = b.images.add(paint::concrete());
    let poured = |tint: Color, roughness: f32, repeat: Vec2| StandardMaterial {
        base_color_texture: Some(concrete.clone()),
        perceptual_roughness: roughness,
        uv_transform: Affine2::from_scale(repeat),
        ..matte(tint)
    };
    let floor = b.skin(poured(
        Color::srgb(0.5, 0.51, 0.53),
        0.36,
        Vec2::new(4.0, 12.0),
    ));
    let wall = b.skin(poured(
        Color::srgb(0.62, 0.62, 0.63),
        0.8,
        Vec2::new(12.0, 1.5),
    ));
    let slab = b
        .meshes
        .add(Plane3d::new(Vec3::Y, Vec2::new(WIDE, long) / 2.0));
    b.part(
        slab.clone(),
        &floor,
        Transform::from_xyz(0.0, FLOOR, middle),
    );
    let dark = b.skin(matte(Color::srgb(0.07, 0.075, 0.085)));
    b.block(
        &dark,
        Vec3::new(0.0, top + 0.1, middle),
        Vec3::new(WIDE, 0.2, long),
    );
    // No wall closes the room here. A player who stands farther from the screen would see only its
    // back, and every shot would hit it.

    let foam = [
        Color::srgb(0.105, 0.115, 0.135),
        Color::srgb(0.13, 0.14, 0.165),
    ]
    .map(|color| b.skin(matte(color)));
    let rib = b.meshes.add(Cylinder::new(0.5, 1.0).mesh().resolution(3));
    for side in [-1.0, 1.0] {
        let x = side * WIDE / 2.0;
        b.block(
            &wall,
            Vec3::new(x, FLOOR + TALL / 2.0, middle),
            Vec3::new(0.2, TALL, long),
        );
        for panel in 0..19_u8 {
            let z = 3.4 - f32::from(panel) * 1.42;
            for row in 0..2_u8 {
                let skin = &foam[usize::from((panel + row) % 2)];
                let center = Vec3::new(x - side * 0.12, FLOOR + 1.12 + f32::from(row) * 1.22, z);
                b.block(skin, center, Vec3::new(0.05, 1.16, 1.36));
                for index in 0..7_u8 {
                    let along = (f32::from(index) - 3.0) * 0.19;
                    let at =
                        Transform::from_translation(center + Vec3::new(-side * 0.045, 0.0, along))
                            .with_rotation(Quat::from_rotation_y(
                                side * std::f32::consts::FRAC_PI_2,
                            ))
                            .with_scale(Vec3::new(0.18, 1.16, 0.12));
                    b.part(rib.clone(), skin, at);
                }
            }
        }
    }

    // Plates hang across the ceiling and hide the lights from the player, as on a real range.
    let glow = LinearRgba::rgb(5200.0, 5600.0, 6100.0);
    let tube = b.skin(StandardMaterial {
        base_color: Color::WHITE,
        emissive: glow,
        ..default()
    });
    look.tubes = Some((tube.clone(), glow));
    let baffle = b.skin(matte(Color::srgb(0.2, 0.205, 0.22)));
    for row in 0..6_u8 {
        let z = 0.6 - f32::from(row) * 4.0;
        b.block(
            &baffle,
            Vec3::new(0.0, top - 0.24, z),
            Vec3::new(WIDE - 0.3, 0.5, 0.06),
        )
        .insert(Transform {
            translation: Vec3::new(0.0, top - 0.24, z),
            rotation: Quat::from_rotation_x(0.45),
            scale: Vec3::new(WIDE - 0.3, 0.55, 0.06),
        });
        for side in [-1.0, 0.0, 1.0] {
            let center = Vec3::new(side * 3.0, top - 0.06, z - 1.1);
            b.block(&tube, center, Vec3::new(2.2, 0.035, 0.09))
                .insert(NotShadowCaster);
        }
        b.commands.spawn((
            Built,
            DespawnOnExit(Screen::Range),
            RenderLayers::layer(LAYER),
            SpotLight {
                intensity: 420_000.0,
                color: Color::srgb(0.94, 0.97, 1.0),
                range: 14.0,
                radius: 0.4,
                inner_angle: 0.7,
                outer_angle: 1.35,
                shadow_maps_enabled: true,
                ..default()
            },
            Lit(420_000.0),
            Transform::from_xyz(0.0, top - 0.12, z - 1.1)
                .looking_to(Vec3::new(0.0, -1.0, -0.35), Vec3::Z),
        ));
    }

    let steel = b.skin(StandardMaterial {
        metallic: 0.75,
        perceptual_roughness: 0.4,
        ..matte(Color::srgb(0.3, 0.31, 0.33))
    });
    let rubber = b.skin(matte(Color::srgb(0.2, 0.09, 0.07)));
    b.block(
        &dark,
        Vec3::new(0.0, FLOOR + TALL / 2.0, -DEEP),
        Vec3::new(WIDE, TALL, 0.2),
    );
    for row in 0..5_u8 {
        let center = Vec3::new(0.0, FLOOR + 1.15 + f32::from(row) * 0.42, -DEEP + 0.65);
        b.block(&steel, center, Vec3::ONE).insert(Transform {
            translation: center,
            rotation: Quat::from_rotation_x(-0.7),
            scale: Vec3::new(WIDE - 0.2, 0.5, 0.02),
        });
    }
    let bed = Vec3::new(0.0, FLOOR + 0.28, -DEEP + 1.1);
    b.block(&rubber, bed, Vec3::ONE).insert(Transform {
        translation: bed,
        rotation: Quat::from_rotation_x(0.42),
        scale: Vec3::new(WIDE - 0.2, 0.5, 2.4),
    });

    let line = b.skin(StandardMaterial {
        perceptual_roughness: 0.5,
        ..matte(Color::srgb(0.85, 0.55, 0.16))
    });
    for x in [-1.5, 1.5] {
        let center = Vec3::new(x, FLOOR + 0.002, -10.0);
        b.block(&line, center, Vec3::new(0.05, 0.004, 24.0));
    }
    for step in 1..=4_u8 {
        let center = Vec3::new(0.0, FLOOR + 0.002, -f32::from(step) * MARKS);
        b.block(&line, center, Vec3::new(2.95, 0.004, 0.04));
    }

    let carrier = b.skin(StandardMaterial {
        metallic: 0.6,
        perceptual_roughness: 0.35,
        ..matte(Color::srgb(0.12, 0.12, 0.13))
    });
    for (x, away) in [(-3.0, 12.0), (0.0, 7.0), (3.0, 17.5)] {
        b.block(
            &steel,
            Vec3::new(x, top - 0.62, -10.0),
            Vec3::new(0.05, 0.05, 23.0),
        )
        .insert(NotShadowCaster);
        let target = b.paper(sheet, Vec3::new(x, 0.0, -away));
        if x == 0.0 {
            b.commands.entity(target).insert(Lane);
        }
        b.commands
            .entity(target)
            .insert(Only(super::rules::Targets::Paper));
        let edge = PAPER.y / 2.0;
        let rail = top - 0.62;
        let mut hanger = vec![
            (Vec3::new(0.0, rail - 0.05, 0.0), Vec3::new(0.12, 0.1, 0.22)),
            (
                Vec3::new(0.0, edge + 0.02, 0.0),
                Vec3::new(0.66, 0.03, 0.03),
            ),
        ];
        for side in [-1.0, 1.0] {
            hanger.push((
                Vec3::new(side * 0.05, f32::midpoint(edge, rail), 0.0),
                Vec3::new(0.015, rail - edge, 0.015),
            ));
            hanger.push((
                Vec3::new(side * 0.24, edge, 0.004),
                Vec3::new(0.04, 0.06, 0.02),
            ));
        }
        for (center, size) in hanger {
            let piece = b.block(&carrier, center, size).insert(NotShadowCaster).id();
            b.commands.entity(target).add_child(piece);
        }
    }
}

/// Lights the range for day or night. At night only the flashlights are bright.
pub(crate) fn light(
    night: bool,
    place: Place,
    look: &Look,
    commands: &mut Commands,
    camera: Entity,
    ambient: &mut GlobalAmbientLight,
    materials: &mut Assets<StandardMaterial>,
    lights: &mut Query<(&Lit, Option<&mut DirectionalLight>, Option<&mut SpotLight>)>,
) {
    let dim = if night { NIGHT } else { 1.0 };
    for (lit, sun, lamp) in lights {
        if let Some(mut sun) = sun {
            sun.illuminance = lit.0 * dim * if night { 0.8 } else { 1.0 };
            sun.color = if night { MOON } else { SUN };
        }
        if let Some(mut lamp) = lamp {
            lamp.intensity = lit.0 * dim * if night { 0.2 } else { 1.0 };
        }
    }
    if let Some((tubes, glow)) = &look.tubes
        && let Some(mut tubes) = materials.get_mut(tubes)
    {
        tubes.emissive = *glow * if night { 0.0 } else { 1.0 };
    }
    ambient.brightness = match (place, night) {
        (Place::Indoor, false) => 480.0,
        (Place::Indoor, true) => 22.0,
        (Place::Outdoor, _) => 0.0,
    };
    ambient.color = Color::srgb(0.86, 0.92, 1.0);
    let mut camera = commands.entity(camera);
    // Bevy reads the intensity only when it creates the generated light.
    camera.remove::<EnvironmentMapLight>();
    let Some(sky) = &look.sky else {
        camera.remove::<(Skybox, GeneratedEnvironmentMapLight, DistanceFog)>();
        return;
    };
    camera.insert((
        Skybox {
            image: Some(sky.clone()),
            brightness: 1_000.0 * dim,
            ..default()
        },
        GeneratedEnvironmentMapLight {
            environment_map: sky.clone(),
            intensity: 900.0 * dim,
            ..default()
        },
        DistanceFog {
            color: Color::LinearRgba((FOG.to_linear() * dim).with_alpha(1.0)),
            falloff: FogFalloff::ExponentialSquared { density: 0.0032 },
            ..default()
        },
    ));
}

/// Stops working out the light of the sky once it is known. Bevy does it again for every frame, for
/// skies that change, and it takes longer than drawing the range.
pub(super) fn keep_light_of_sky(
    mut commands: Commands,
    curtain: Res<Curtain>,
    camera: Single<
        Entity,
        (
            With<GeneratedEnvironmentMapLight>,
            With<EnvironmentMapLight>,
        ),
    >,
) {
    if curtain.is_settled() {
        let mut camera = commands.entity(*camera);
        camera.remove::<GeneratedEnvironmentMapLight>();
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce as _;

    use super::*;

    #[test]
    fn the_light_of_the_sky_stays_when_it_is_no_longer_worked_out() {
        let mut world = World::new();
        world.init_resource::<Curtain>();
        let camera = world.spawn((
            GeneratedEnvironmentMapLight::default(),
            EnvironmentMapLight::default(),
        ));
        let camera = camera.id();
        let works = |world: &World| {
            world
                .entity(camera)
                .contains::<GeneratedEnvironmentMapLight>()
        };
        world.run_system_once(keep_light_of_sky).unwrap();
        assert!(works(&world), "nothing has been drawn yet");
        world.insert_resource(Curtain::settled());
        world.run_system_once(keep_light_of_sky).unwrap();
        assert!(!works(&world));
        assert!(world.entity(camera).contains::<EnvironmentMapLight>());
    }

    #[test]
    fn steel_targets_stand_on_flat_ground_in_front_of_the_backstop() {
        for (x, away) in steel_spots(Place::Outdoor) {
            let height = ground(*x, -away, false) - FLOOR;
            assert!(height.abs() < 0.12, "({x}, {away}): {height}");
        }
        for (x, away) in steel_spots(Place::Indoor) {
            assert!(x.abs() < 4.0 && *away < 21.0, "({x}, {away})");
        }
    }

    #[test]
    fn the_figure_is_visible_as_a_whole_from_its_middle() {
        let outline = figure();
        let middle = core(&outline);
        for (index, a) in outline.iter().enumerate() {
            let b = outline[(index + 1) % outline.len()];
            assert!((*a - middle).perp_dot(b - middle) > 0.0, "corner {index}");
        }
    }
}
