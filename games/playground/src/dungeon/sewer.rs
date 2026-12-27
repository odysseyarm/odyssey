//! The tunnels of the sewer: the pieces they are made of, and the places of its creatures. `run` has
//! the rules, which are the same as in the dungeon.

use std::f32::consts::PI;

use bevy::math::Affine2;
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;

use super::rooms::{aim_at_doors, hinge, kindle};
use super::run::{Kind, Path, Run, Theme};
use super::{Pieces, props};
use crate::dice::Dice;
use crate::settings::Settings;

/// Distance of the far wall from the glass.
pub(super) const BACK: f32 = 13.0;
/// The surface of the water, below the walkways.
pub(super) const WATER: f32 = -0.22;
/// Half the width of the water.
const CHANNEL: f32 = 1.15;
/// The middle of each outlet in the far wall, when there are two.
pub(super) const OUTLET: f32 = 1.2;

/// Half the width of the tunnel, the height at which its arch starts, and the rise of the arch.
const ARCH: Vec3 = Vec3::new(2.4, 1.1, 1.9);
/// Rats run here. Furniture stands closer to the walls.
const LEDGE: f32 = 1.42;
/// Starts of the two pieces that differ from tunnel to tunnel, as distances from the glass.
const STARTS: [f32; 2] = [5.0, 9.0];
/// Distances at which rats sleep on the walkways.
const BEDS: [f32; 2] = [9.7, 11.2];
/// Angles on the arch at which roaches crawl, from the end of the wall upward. They pass above the
/// lips of the pipes, and below the hearts and the scores.
const TRACKS: [f32; 2] = [0.21, 0.48];
const CRACKS: [f32; 4] = [6.4, 7.9, 9.4, 10.9];
/// Places in the channel where a worm can rise.
const POOLS: [(f32, f32); 6] = [
    (-0.6, 5.6),
    (0.6, 6.8),
    (-0.6, 8.0),
    (0.6, 9.2),
    (-0.6, 10.4),
    (0.6, 11.6),
];
/// The same for the giant one, which fills the channel.
const DEEPS: [(f32, f32); 3] = [(0.0, 6.4), (0.0, 8.6), (0.0, 10.8)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Piece {
    Straight,
    Pipes,
    /// Has a side passage on the right.
    Passage,
}

impl Piece {
    const fn name(self) -> &'static str {
        match self {
            Self::Straight => "straight",
            Self::Pipes => "pipes",
            Self::Passage => "passage",
        }
    }
}

/// The two pieces of a tunnel that differ. A passage shows its inside only in the nearer one.
pub(super) fn dig(theme: Theme, dice: &mut Dice) -> [Piece; 2] {
    let near = [Piece::Pipes, Piece::Passage, Piece::Straight];
    let far = [Piece::Pipes, Piece::Straight];
    match theme {
        Theme::Warren => [near[dice.roll(2) as usize], Piece::Pipes],
        _ => [near[dice.roll(3) as usize], far[dice.roll(2) as usize]],
    }
}

/// Places for rats: in the pipes, in the passage, and on the walkways.
pub(super) fn beds(tunnel: [Piece; 2]) -> Vec<(Path, f32)> {
    let on_ledge = |x: f32, den: Option<Vec3>| Path::Ledge { x, den };
    let mut beds = Vec::new();
    for (piece, start) in tunnel.into_iter().zip(STARTS) {
        match piece {
            Piece::Straight => {}
            // The places `spawn_0` to `spawn_2` of the piece.
            Piece::Pipes => {
                for (side, along) in [(-1.0, 1.3), (-1.0, 2.9), (1.0, 2.1)] {
                    let away = start + along;
                    let den = Vec3::new(side * 3.0, 0.33, -away);
                    beds.push((on_ledge(side * LEDGE, Some(den)), away));
                }
            }
            // The passage runs back 1.8 m for every meter to the side.
            Piece::Passage => {
                let den = Vec3::new(4.0, 0.0, -start - 5.73);
                let away = start + 5.73 - 1.8 * (4.0 - LEDGE);
                beds.push((on_ledge(LEDGE, Some(den)), away));
            }
        }
    }
    for side in [-1.0, 1.0] {
        beds.extend(BEDS.map(|away| (on_ledge(side * LEDGE, None), away)));
    }
    beds
}

/// Places for roaches.
pub(super) fn cracks(tunnel: [Piece; 2]) -> Vec<(Path, f32)> {
    let mut cracks = Vec::new();
    for angle in TRACKS {
        cracks.extend(CRACKS.map(|away| (Path::Arch(PI - angle), away)));
        if tunnel[0] != Piece::Passage {
            cracks.extend(CRACKS.map(|away| (Path::Arch(angle), away)));
        }
    }
    cracks
}

/// Places for worms of this kind.
pub(super) fn pools(kind: Kind) -> Vec<(Path, f32)> {
    let pools: &[(f32, f32)] = if kind == Kind::Giant { &DEEPS } else { &POOLS };
    let pools = pools.iter();
    pools.map(|(x, away)| (Path::Water(*x), *away)).collect()
}

/// A point on the bricks of the arch. The angle goes from the right wall over the top to the left.
pub(super) fn on_arch(angle: f32, away: f32) -> Vec3 {
    // Stone ribs stand out where two pieces meet, every 4 m from 1 m on.
    const RIB: f32 = 0.16;
    let from_rib = ((away + 1.0).rem_euclid(4.0) - 2.0).abs();
    let climb = RIB * (1.0 - (from_rib - 0.15) / 0.25).clamp(0.0, 1.0);
    let (sin, cos) = angle.sin_cos();
    let bricks = Vec3::new(ARCH.x * cos, ARCH.y + ARCH.z * sin, -away);
    bricks + (inward(angle) * climb).extend(0.0)
}

/// The direction from the bricks into the tunnel.
fn inward(angle: f32) -> Vec2 {
    let (sin, cos) = angle.sin_cos();
    -Vec2::new(cos / ARCH.x, sin / ARCH.z).normalize()
}

/// The angle that turns the feet of a creature to the bricks.
pub(super) fn roll(angle: f32) -> f32 {
    let up = inward(angle);
    f32::atan2(-up.x, up.y)
}

/// Whether a shot that ends here meets the water.
pub(super) fn wets(at: Vec3) -> bool {
    at.y < WATER + 0.05 && at.x.abs() < CHANNEL
}

/// A sheet of water that flows toward the player.
#[derive(Component)]
pub(super) struct Stream;

/// Loose things on the walkways: the piece, its place, and its turn in quarters.
pub(super) fn furniture(run: &Run) -> Vec<(&'static str, Vec3, f32)> {
    const PLAIN: [(&str, Vec3, f32); 4] = [
        ("pipe_run", Vec3::new(-2.4, 0.5, 0.0), 0.0),
        ("crate", Vec3::new(2.02, 0.0, -1.4), 0.1),
        ("barrel", Vec3::new(2.03, 0.0, -2.3), 0.0),
        ("rubble", Vec3::new(-2.25, 0.0, -2.2), 0.0),
    ];
    let pieces = run.room.tunnel.into_iter().zip(STARTS);
    let plain = pieces.filter(|(piece, _)| *piece == Piece::Straight);
    plain
        .flat_map(|(_, start)| {
            PLAIN.map(|(name, at, quarters)| (name, at - Vec3::Z * start, quarters))
        })
        .collect()
}

pub(super) fn fill(pieces: &mut Pieces, place: Entity, run: &Run) {
    const HALF_TURN: f32 = 2.0;
    let front = [(Piece::Straight, -3.0), (Piece::Straight, 1.0)];
    let behind = run.room.tunnel.into_iter().zip(STARTS);
    for (piece, start) in front.into_iter().chain(behind) {
        pieces
            .put(place, piece.name(), Vec3::Z * -start, 0.0)
            .observe(wet);
    }
    let wall = if run.room.doors.len() == 2 {
        "fork"
    } else {
        "end"
    };
    pieces
        .put(place, wall, Vec3::Z * -BACK, 0.0)
        .observe(wet)
        .observe(hinge);
    aim_at_doors(pieces.commands, place, run);
    for (x, away) in [(2.1, 5.6), (-2.1, 8.75), (2.1, 12.65), (-2.1, 12.7)] {
        let at = Vec3::new(x, 0.0, -away);
        pieces.put(place, "fungus", at, x).observe(kindle);
    }
    props::arrange(pieces, place, run);
    if matches!(run.room.theme, Theme::Swarm | Theme::Lair) {
        pieces.put(place, "nest", Vec3::new(-1.95, 2.0, -12.0), 0.0);
        pieces.put(place, "nest", Vec3::new(1.95, 2.0, -12.0), HALF_TURN);
    }
}

fn wet(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    children: Query<&Children>,
    sheets: Query<&Name, With<MeshMaterial3d<StandardMaterial>>>,
) {
    for part in children.iter_descendants(ready.entity) {
        if sheets.get(part).is_ok_and(|name| name.contains(".water")) {
            commands.entity(part).insert(Stream);
        }
    }
}

pub(super) fn flow(
    time: Res<Time>,
    settings: Res<Settings>,
    streams: Query<&MeshMaterial3d<StandardMaterial>, With<Stream>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if settings.reduced_motion {
        return;
    }
    // Every sheet has the same material.
    let water = streams.iter().next();
    if let Some(mut water) = water.and_then(|water| materials.get_mut(water)) {
        let along = (time.elapsed_secs() * 0.06).fract();
        water.uv_transform = Affine2::from_translation(Vec2::Y * along);
    }
}

#[cfg(test)]
mod tests {
    use super::super::sounds::tests::json;
    use super::*;

    #[test]
    fn rats_come_out_of_the_holes_in_the_models() {
        let model = json("sewer");
        let nodes = model["nodes"].as_array().unwrap();
        for piece in [Piece::Pipes, Piece::Passage] {
            let hole = format!("{}.spawn_", piece.name());
            let holes = nodes.iter().filter_map(|node| {
                node["name"].as_str()?.starts_with(&hole).then_some(())?;
                let at: [f32; 3] = serde_json::from_value(node["translation"].clone()).ok()?;
                Some(Vec3::from(at))
            });
            let holes: Vec<_> = holes.collect();
            let beds = beds([piece, Piece::Straight]).into_iter();
            let dens = beds.filter_map(|(path, _)| match path {
                Path::Ledge { den, .. } => Some(den? + Vec3::Z * STARTS[0]),
                _ => None,
            });
            let dens: Vec<_> = dens.collect();
            assert_eq!(dens.len(), holes.len(), "{piece:?}");
            for den in dens {
                let near = holes.iter().any(|hole| hole.distance(den) < 0.001);
                assert!(near, "{piece:?}: {den} is not in {holes:?}");
            }
        }
    }
}
