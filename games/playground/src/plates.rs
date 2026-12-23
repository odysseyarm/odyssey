//! The plates of Steady: their owners, places and sizes. Size follows the angle a
//! plate covers from where the farthest player stands, so a monitor and a projected wall are
//! equally hard.

use bevy::math::Vec3;

use crate::players::Shooter;
use crate::window::WIDTH;

/// The smallest fair plate covers 80 MOA, so each of its ten rings is 4 MOA wide (tentative).
/// "Players" in `docs/design/games.md` has the rules for target sizes.
const FAIR: f32 = 80.0 / 60.0 * std::f32::consts::PI / 180.0;
const COMFORTABLE: f32 = 2.0 * FAIR;
/// Smallest and preferred diameters in world units, whatever the distance. The crosshair and the
/// marks have a fixed size on the screen and would hide a smaller plate.
const SMALLEST: f32 = 0.16;
const PREFERRED: f32 = 0.3;
/// Without a calibrated screen nobody knows how large a plate looks.
const MOST_UNCALIBRATED: usize = 6;

/// The rest is in percent of the screen height, like text.
const TOP: f32 = 7.0;
const BOTTOM: f32 = 2.0;
const SIDE: f32 = 3.0;
const GAP: f32 = 1.6;
/// Between a plate and its label.
pub(crate) const LABEL_GAP: f32 = 0.8;
pub(crate) const LABEL_WIDTH: f32 = 42.0;
const LABEL_HEADING: f32 = 4.5;
const LABEL_LINE: f32 = 3.6;

/// Just behind the glass, so its size on the screen is its real size, and nothing in the scene
/// is in front of it.
const DEPTH: f32 = -0.01;

/// Screen width and farthest player, in meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sight {
    /// Width of the picture on the real screen.
    pub(crate) width: f32,
    /// From the screen to the player who stands farthest from it.
    pub(crate) farthest: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plate {
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
    pub(crate) owners: Vec<Shooter>,
}

#[derive(Debug, Clone, Copy)]
struct Grid {
    plates: usize,
    columns: usize,
    rows: usize,
    diameter: f32,
}

fn label_height(owners: usize) -> f32 {
    LABEL_GAP + LABEL_HEADING + LABEL_LINE * owners as f32
}

/// The grid that leaves the most room for `plates` plates.
fn grid(plates: usize, players: usize, aspect: f32) -> Option<Grid> {
    let unit = WIDTH / aspect / 100.0;
    let label = label_height(players.div_ceil(plates));
    (1..=plates.min(3))
        .filter_map(|rows| {
            let columns = plates.div_ceil(rows);
            let wide = (100.0 * aspect - 2.0 * SIDE) / columns as f32;
            let high = (100.0 - TOP - BOTTOM) / rows as f32;
            let diameter = (wide - GAP).min(high - label - GAP) * unit;
            (columns == 1 || wide >= LABEL_WIDTH).then_some(Grid {
                plates,
                columns,
                rows,
                diameter,
            })
        })
        .max_by(|a, b| a.diameter.total_cmp(&b.diameter))
}

/// Gives everyone their own plate if those are large enough, and otherwise the most plates that
/// are. Players next to each other in the list share.
pub(crate) fn arrange(players: &[Shooter], aspect: f32, sight: Option<Sight>) -> Vec<Plate> {
    let angle = |angle: f32| sight.map_or(0.0, |s| angle * s.farthest * WIDTH / s.width);
    let fair = angle(FAIR).max(SMALLEST);
    let most = if sight.is_some() {
        players.len()
    } else {
        players.len().min(MOST_UNCALIBRATED)
    };
    let grids: Vec<Grid> = (1..=most)
        .rev()
        .filter_map(|plates| grid(plates, players.len(), aspect))
        .collect();
    let largest = || {
        grids
            .iter()
            .max_by(|a, b| a.diameter.total_cmp(&b.diameter))
    };
    let Some(grid) = grids
        .iter()
        .find(|grid| grid.diameter >= fair)
        .or_else(largest)
    else {
        return Vec::new();
    };
    let diameter = grid
        .diameter
        .min(angle(COMFORTABLE).max(PREFERRED))
        .max(SMALLEST / 2.0);
    let unit = WIDTH / aspect / 100.0;
    let label = label_height(players.len().div_ceil(grid.plates)) * unit;
    let wide = (WIDTH - 2.0 * SIDE * unit) / grid.columns as f32;
    let high = (100.0 - TOP - BOTTOM) * unit / grid.rows as f32;
    let top = (50.0 - TOP) * unit;
    (0..grid.plates)
        .map(|index| {
            let (row, column) = (index / grid.columns, index % grid.columns);
            let in_row = (grid.plates - row * grid.columns).min(grid.columns);
            let x = (column as f32 - (in_row as f32 - 1.0) / 2.0) * wide;
            let middle = top - (row as f32 + 0.5) * high;
            Plate {
                center: Vec3::new(x, middle + label / 2.0, DEPTH),
                radius: diameter / 2.0,
                owners: players
                    .iter()
                    .enumerate()
                    .filter(|(seat, _)| seat * grid.plates / players.len() == index)
                    .map(|(_, player)| *player)
                    .collect(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f32 = 16.0 / 9.0;

    fn players(count: u8) -> Vec<Shooter> {
        (0..count).map(|id| Shooter::Tracker([id; 6])).collect()
    }

    #[expect(clippy::unnecessary_wraps, reason = "every caller passes an Option")]
    fn sight(width: f32, farthest: f32) -> Option<Sight> {
        Some(Sight { width, farthest })
    }

    #[test]
    fn players_share_only_when_their_own_plate_would_be_too_small() {
        for (count, sight, plates) in [
            (1, sight(0.6, 3.0), 1),
            (4, sight(0.6, 3.0), 4),
            (6, sight(0.6, 5.0), 6),
            (6, sight(0.6, 7.0), 3),
            (8, sight(2.5, 4.0), 8),
            (6, None, 6),
            (9, None, 6),
        ] {
            let arranged = arrange(&players(count), WIDE, sight);
            assert_eq!(arranged.len(), plates, "{count} players, {sight:?}");
        }
    }

    #[test]
    fn a_plate_covers_the_same_angle_on_every_calibrated_screen() {
        for (width, farthest) in [(0.6, 2.5), (1.2, 5.0)] {
            let plate = &arrange(&players(1), WIDE, sight(width, farthest))[0];
            let meters = plate.radius * 2.0 * width / WIDTH;
            let moa = (meters / farthest).to_degrees() * 60.0;
            assert!((moa - 160.0).abs() < 0.1, "{moa}");
        }
    }

    #[test]
    fn everyone_has_one_plate_and_no_plate_or_label_overlaps_or_leaves_the_screen() {
        for aspect in [WIDE, 4.0 / 3.0, 21.0 / 9.0] {
            let unit = WIDTH / aspect / 100.0;
            for (count, sight) in (1..=12).flat_map(|n| {
                [None, sight(0.6, 2.0), sight(0.6, 4.0), sight(2.5, 4.0)].map(|s| (n, s))
            }) {
                let everyone = players(count);
                let plates = arrange(&everyone, aspect, sight);
                let seated: Vec<_> = plates.iter().flat_map(|p| p.owners.clone()).collect();
                assert_eq!(seated, everyone);
                assert!(plates.iter().all(|plate| !plate.owners.is_empty()));
                let bounds: Vec<_> = plates
                    .iter()
                    .map(|p| {
                        let half = p.radius.max(LABEL_WIDTH / 2.0 * unit);
                        let below = p.radius + label_height(p.owners.len()) * unit;
                        let (x, y) = (p.center.x, p.center.y);
                        [x - half, x + half, y - below, y + p.radius]
                    })
                    .collect();
                for (index, a) in bounds.iter().enumerate() {
                    let case = format!("{count} players, {sight:?}, aspect {aspect}: {a:?}");
                    assert!(a[0] >= -WIDTH / 2.0 && a[1] <= WIDTH / 2.0, "{case}");
                    assert!(a[2] >= -50.0 * unit && a[3] <= 50.0 * unit, "{case}");
                    for b in &bounds[index + 1..] {
                        let apart = a[1] <= b[0] || b[1] <= a[0] || a[3] <= b[2] || b[3] <= a[2];
                        assert!(apart, "{case} and {b:?}");
                    }
                }
            }
        }
    }
}
