//! The drawings of the last shell: the pattern as the target saw it, the flight from the side, and
//! the lead on a clay.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use super::clays::{DISC, Lead};
use super::rules::{Load, Pattern, TARGET};
use crate::game::Screen;
use crate::range::{FLOOR, YARD};
use crate::theme::{self, Fonts};

/// Pixels of the pattern drawing, a square.
const FACE: u32 = 360;
/// Pixels of the side view.
const SIDE: [u32; 2] = [660, 250];
/// Heights of the drawings, in percent of the screen height.
const FACE_VH: f32 = 28.0;
const SIDE_VH: f32 = 57.0;

#[derive(Component)]
pub(super) struct Panel;

struct Canvas {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Canvas {
    fn new([width, height]: [u32; 2]) -> Self {
        let data = [31, 29, 29, 255].repeat((width * height) as usize);
        Self {
            width,
            height,
            data,
        }
    }

    /// Paints where `distance` from a shape is below `radius`, within `from` to `to`.
    fn paint(
        &mut self,
        from: Vec2,
        to: Vec2,
        radius: f32,
        color: Color,
        distance: impl Fn(Vec2) -> f32,
    ) {
        let color = color.to_srgba();
        let rgb = [color.red, color.green, color.blue].map(|part| part * 255.0);
        let limit = |v: f32, most: u32| (v.max(0.0) as u32).min(most);
        for y in limit(from.y, self.height)..limit(to.y + 2.0, self.height) {
            for x in limit(from.x, self.width)..limit(to.x + 2.0, self.width) {
                let at = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let cover = (radius + 0.5 - distance(at)).clamp(0.0, 1.0) * color.alpha;
                if cover <= 0.0 {
                    continue;
                }
                let start = ((y * self.width + x) * 4) as usize;
                for (old, new) in self.data[start..start + 3].iter_mut().zip(rgb) {
                    *old = (f32::from(*old) * (1.0 - cover) + new * cover) as u8;
                }
            }
        }
    }

    /// A line with round ends. With `a` equal to `b` it is a dot.
    fn line(&mut self, a: Vec2, b: Vec2, radius: f32, color: Color) {
        let along = b - a;
        let length = along.length_squared().max(1e-6);
        let (from, to) = (a.min(b) - radius, a.max(b) + radius);
        self.paint(from, to, radius, color, |at| {
            let part = ((at - a).dot(along) / length).clamp(0.0, 1.0);
            at.distance(a + along * part)
        });
    }

    fn ring(&mut self, center: Vec2, radius: f32, width: f32, color: Color) {
        let reach = radius + width;
        self.paint(center - reach, center + reach, width, color, |at| {
            (at.distance(center) - radius).abs()
        });
    }

    fn image(self) -> Image {
        Image::new(
            Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            self.data,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        )
    }
}

/// The target plane around the center of the board.
fn face(load: Load, pattern: &Pattern, color: Color) -> Image {
    let reach = pattern
        .holes
        .iter()
        .chain([&pattern.aim])
        .map(|at| at.abs().max_element())
        .fold(TARGET * 1.15, f32::max);
    // A stray pellet far away would shrink the rest of the drawing.
    let reach = (reach * 1.08).min(1.5);
    let mut canvas = Canvas::new([FACE, FACE]);
    let scale = FACE as f32 / 2.0 / reach;
    let place = |at: Vec2| Vec2::splat(FACE as f32 / 2.0) + Vec2::new(at.x, -at.y) * scale;
    canvas.ring(place(Vec2::ZERO), TARGET * scale, 1.5, theme::FG_MUTED);
    let aim = place(pattern.aim);
    let landed = pattern
        .drop
        .map(|drop| place(pattern.aim - Vec2::Y * drop * crate::range::INCH));
    if let Some(landed) = landed {
        canvas.line(aim, landed, 1.0, theme::WARNING_INK);
    }
    let dot = if load == Load::Birdshot { 2.0 } else { 6.0 };
    for hole in &pattern.holes {
        canvas.line(place(*hole), place(*hole), dot, color);
    }
    if let Some(landed) = landed {
        canvas.ring(landed, 9.0, 1.5, theme::WARNING_INK);
    }
    for arm in [Vec2::X, Vec2::Y] {
        canvas.line(aim - arm * 13.0, aim + arm * 13.0, 1.5, theme::FG_STRONG);
    }
    canvas.image()
}

/// The flight, muzzle at the left and target at the right, and how many times taller than
/// scale it is drawn, and whether the ground shows.
fn side(pattern: &Pattern, color: Color) -> (Image, f32, bool) {
    const EDGE: f32 = 8.0;
    let from = pattern.from;
    let downrange = f32::from(pattern.yards) * YARD;
    let aimed = pattern.aim.y - from.y;
    let target = [-TARGET - from.y, TARGET - from.y];
    let heights = pattern.paths.iter().flatten().map(|at| at.y - from.y);
    let (low, high) = heights
        .chain(target)
        .chain([aimed, 0.0])
        .fold((0.0_f32, 0.0_f32), |(low, high), y| {
            (low.min(y), high.max(y))
        });
    let pad = (high - low) * 0.06;
    let (low, high) = (low - pad, high + pad);
    let [width, height] = SIDE.map(|pixels| pixels as f32 - 2.0 * EDGE);
    let place = |along: f32, up: f32| {
        Vec2::new(
            EDGE + width * along / downrange,
            EDGE + height * (high - up) / (high - low),
        )
    };
    let mut canvas = Canvas::new(SIDE);
    let ground = FLOOR - from.y;
    let grounded = ground > low;
    if grounded {
        let (a, b) = (place(0.0, ground), place(downrange, ground));
        canvas.line(a, b, 1.5, theme::SUCCESS_INK);
    }
    let (thin, faint) = if pattern.paths.len() > 20 {
        (0.5, 0.3)
    } else {
        (1.0, 0.9)
    };
    let mut trace = |path: &[Vec3], radius: f32, color: Color| {
        for leg in path.windows(2) {
            let [a, b] = [leg[0], leg[1]].map(|at| place(from.z - at.z, at.y - from.y));
            canvas.line(a, b, radius, color);
        }
    };
    for path in &pattern.paths {
        trace(path, thin, color.with_alpha(faint));
    }
    trace(&pattern.straight, 1.5, theme::WARNING_INK);
    // The line of sight, dashed.
    for dash in 0..30_u8 {
        let [a, b] = [0.0, 0.55].map(|part| {
            let part = (f32::from(dash) + part) / 30.0;
            place(downrange * part, aimed * part)
        });
        canvas.line(a, b, 1.0, theme::FG_STRONG);
    }
    let [bottom, top] = target.map(|y| place(downrange, y));
    canvas.line(bottom, top, 3.0, theme::WARNING_INK);
    let exaggeration = height / (high - low) / (width / downrange);
    (canvas.image(), exaggeration, grounded)
}

fn text(fonts: &Fonts, value: String, size: f32, ink: Color) -> impl Bundle + use<> {
    (
        Text::new(value),
        TextFont {
            font: fonts.bold.clone().into(),
            font_size: FontSize::Vh(size),
            ..default()
        },
        TextColor(ink),
    )
}

fn corner(left: Val, right: Val) -> impl Bundle {
    (
        Panel,
        DespawnOnExit(Screen::Shotgun),
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            bottom: vh(2.0),
            flex_direction: FlexDirection::Column,
            row_gap: vh(0.4),
            padding: vh(1.2).all(),
            border_radius: BorderRadius::all(vh(1.6)),
            ..default()
        },
        BackgroundColor(theme::BACKING),
    )
}

fn drawing(image: Handle<Image>, width: f32, height: f32) -> impl Bundle {
    (
        ImageNode::new(image),
        Node {
            width: vh(width),
            height: vh(height),
            ..default()
        },
    )
}

/// The clay in the middle as the shot arrived, the way it came since the trigger broke, and where
/// the pellets passed.
fn lead_face(lead: &Lead, color: Color) -> Image {
    let shot = lead.middle.abs().max_element() + TARGET;
    let reach = shot.max(lead.moved.abs().max_element() + 0.15);
    let mut canvas = Canvas::new([FACE, FACE]);
    let scale = FACE as f32 / 2.0 / reach.min(4.0);
    let place = |at: Vec2| Vec2::splat(FACE as f32 / 2.0) + Vec2::new(at.x, -at.y) * scale;
    for pellet in &lead.passed {
        canvas.line(place(*pellet), place(*pellet), 2.0, color);
    }
    let (fired, met) = (place(-lead.moved), place(Vec2::ZERO));
    canvas.line(fired, met, 1.5, theme::WARNING_INK);
    canvas.ring(fired, 7.0, 1.5, theme::WARNING_INK);
    canvas.line(met, met, (DISC * scale).max(6.0), theme::FG_STRONG);
    let middle = place(lead.middle);
    for arm in [Vec2::X, Vec2::Y] {
        canvas.line(
            middle - arm * 13.0,
            middle + arm * 13.0,
            1.5,
            theme::FG_STRONG,
        );
    }
    canvas.image()
}

/// Shows how far the shot led the clay.
pub(super) fn show_lead(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    fonts: &Fonts,
    lead: &Lead,
    name: String,
    color: Color,
) {
    let face = images.add(lead_face(lead, color));
    let (needed, given) = lead.feet();
    let away = lead.distance / YARD;
    let result = match lead.pellets {
        0 => lead.verdict(),
        1 => "Broken by 1 pellet".into(),
        pellets => format!("Broken by {pellets} pellets"),
    };
    commands
        .spawn(corner(vh(2.0), Val::Auto))
        .with_children(|panel| {
            // Beside the drawing, because a taller panel would cover a trap.
            let row = Node {
                column_gap: vh(1.6),
                ..default()
            };
            panel.spawn(row).with_children(|row| {
                row.spawn(drawing(face, FACE_VH, FACE_VH));
                row.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: vh(0.6),
                    ..default()
                })
                .with_children(|lines| {
                    lines.spawn(text(fonts, name, theme::CAPTION, color));
                    lines.spawn(text(fonts, result, theme::BODY, theme::FG_STRONG));
                    for line in [
                        format!("Needed a lead of {needed:.1} ft"),
                        format!("Your lead was {given:.1} ft"),
                        format!("{away:.0} yd away, {:.2} s of flight", lead.seconds),
                    ] {
                        lines.spawn(text(fonts, line, theme::CAPTION, theme::FG_STRONG));
                    }
                    let small = theme::CAPTION * 0.85;
                    for key in [
                        "White dot: the clay",
                        "Yellow: its path since you fired",
                        "White cross: your shot",
                    ] {
                        lines.spawn(text(fonts, key.into(), small, theme::FG_MUTED));
                    }
                });
            });
        });
}

/// Replaces the drawings with those of `pattern`.
pub(super) fn show(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    fonts: &Fonts,
    load: Load,
    pattern: &Pattern,
    name: String,
    color: Color,
) {
    let text = |value, size, ink| text(fonts, value, size, ink);
    let arrived = pattern.holes.len();
    let on = pattern.on_target;
    let count = if load == Load::Slug {
        String::from(if on == 1 {
            "Slug on target"
        } else {
            "Slug off target"
        })
    } else {
        let pellets = load.shell().pellets;
        format!("{on} of {pellets} pellets on target")
    };
    let width = pattern
        .width
        .map(|width| format!("Pattern {width:.0} in wide"));
    let drop = pattern
        .drop
        .map(|drop| format!("Drop {drop:.1} in below aim"));
    let short = (pattern.short > 0).then(|| {
        if arrived == 0 {
            "Fell short of the target".into()
        } else {
            format!("{} fell short", pattern.short)
        }
    });
    let face = images.add(face(load, pattern, color));
    commands
        .spawn(corner(vh(2.0), Val::Auto))
        .with_children(|panel| {
            panel.spawn(text(name, theme::CAPTION, color));
            panel.spawn(drawing(face, FACE_VH, FACE_VH));
            for line in [Some(count), width, drop, short].into_iter().flatten() {
                panel.spawn(text(line, theme::CAPTION, theme::FG_STRONG));
            }
            let key = "+ aim   o drop   ring 30 in";
            panel.spawn(text(key.into(), theme::CAPTION * 0.85, theme::FG_MUTED));
        });

    let (side, exaggeration, grounded) = side(pattern, color);
    let side = images.add(side);
    let height = SIDE_VH * SIDE[1] as f32 / SIDE[0] as f32;
    commands
        .spawn(corner(Val::Auto, vh(2.0)))
        .with_children(|panel| {
            let speed = pattern.speed;
            let end = if pattern.drop.is_some() {
                "target"
            } else {
                "ground"
            };
            let heading = format!("From the side, {speed:.0} ft/s at the {end}");
            panel.spawn(text(heading, theme::CAPTION, theme::FG_STRONG));
            panel.spawn(drawing(side, SIDE_VH, height));
            panel
                .spawn(Node {
                    width: vh(SIDE_VH),
                    justify_content: JustifyContent::SpaceBetween,
                    ..default()
                })
                .with_children(|ends| {
                    let small = theme::CAPTION * 0.85;
                    let yards = format!("{} yd, target", pattern.yards);
                    let scale = format!("Height drawn {exaggeration:.0}x");
                    ends.spawn(text("Muzzle".into(), small, theme::FG_MUTED));
                    ends.spawn(text(scale, small, theme::WARNING_INK));
                    ends.spawn(text(yards, small, theme::FG_MUTED));
                });
            let mut key = "- - line of sight   yellow: middle of the shot".to_owned();
            if grounded {
                key += "   green: ground";
            }
            panel.spawn(text(key, theme::CAPTION * 0.85, theme::FG_MUTED));
        });
}
