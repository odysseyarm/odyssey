//! Images for the ranges: the ones drawn here, and the photographs in `assets/`.

use bevy::asset::RenderAssetUsages;
use bevy::image::{
    CompressedImageFormats, ImageAddressMode, ImageFilterMode, ImageSampler,
    ImageSamplerDescriptor, ImageType,
};
use bevy::math::{Vec2, Vec3};
use bevy::prelude::Image;
use bevy::render::render_resource::{
    Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension,
};

use super::rules::{PAPER, RINGS, RINGS_AT, from_figure, from_ring};

const INCHES: f32 = 1.0 / 0.0254;
/// Pixels along each edge of a face of the sky. It must be a power of two.
const SKY_FACE: u32 = 512;
/// The sun in the photograph is far brighter than this. The sun of the scene lights it instead,
/// so its light is not counted twice.
const SKY_BRIGHTEST: f32 = 12.0;

fn sampler(address: ImageAddressMode) -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: address,
        address_mode_v: address,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..ImageSamplerDescriptor::default()
    })
}

/// Halves an 8-bit RGBA image until it is one pixel. Without the smaller copies, the ground and
/// the lines on the paper would shimmer in the distance.
fn with_mips(mut image: Image) -> Image {
    let Some(mut data) = image.data.take() else {
        return image;
    };
    let size = image.texture_descriptor.size;
    let (mut width, mut height) = (size.width as usize, size.height as usize);
    let mut level = data.clone();
    let mut levels = 1;
    while width > 1 || height > 1 {
        let (w, h) = ((width / 2).max(1), (height / 2).max(1));
        let mut next = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let (x1, y1) = ((x * 2 + 1).min(width - 1), (y * 2 + 1).min(height - 1));
                for channel in 0..4 {
                    let at = |x: usize, y: usize| u16::from(level[(y * width + x) * 4 + channel]);
                    let sum = at(x * 2, y * 2) + at(x1, y * 2) + at(x * 2, y1) + at(x1, y1);
                    next.push((sum / 4) as u8);
                }
            }
        }
        data.extend_from_slice(&next);
        (width, height, level) = (w, h, next);
        levels += 1;
    }
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    image
}

/// Draws an 8-bit RGBA image. `pixel` gets the position from 0 to 1, with y down.
fn drawn(size: [u32; 2], address: ImageAddressMode, pixel: impl Fn(Vec2) -> [f32; 4]) -> Image {
    let [width, height] = size;
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let at = Vec2::new(
                (x as f32 + 0.5) / width as f32,
                (y as f32 + 0.5) / height as f32,
            );
            data.extend(pixel(at).map(|value| (value.clamp(0.0, 1.0) * 255.0) as u8));
        }
    }
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = sampler(address);
    with_mips(image)
}

/// A photograph that repeats. `color` is false for a normal map.
pub(super) fn photograph(jpeg: &[u8], color: bool) -> Image {
    let image = Image::from_buffer(
        jpeg,
        ImageType::Extension("jpg"),
        CompressedImageFormats::NONE,
        color,
        sampler(ImageAddressMode::Repeat),
        RenderAssetUsages::RENDER_WORLD,
    )
    .expect("the photograph is built into the game");
    with_mips(image)
}

/// Distance from the lines of a digit in inches. `at` is from its center, and it is 1 inch tall.
fn from_glyph(glyph: char, at: Vec2) -> f32 {
    let line = |a: Vec2, b: Vec2| {
        let along = ((at - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
        at.distance(a + (b - a) * along)
    };
    let circle = |center: Vec2, radius: f32| (at.distance(center) - radius).abs();
    let v = Vec2::new;
    match glyph {
        '7' => line(v(-0.28, 0.46), v(0.28, 0.46)).min(line(v(0.28, 0.46), v(-0.08, -0.46))),
        '8' => circle(v(0.0, 0.24), 0.2).min(circle(v(0.0, -0.22), 0.25)),
        '9' => circle(v(0.0, 0.2), 0.25).min(line(v(0.25, 0.2), v(0.04, -0.46))),
        _ => line(v(-0.26, -0.4), v(0.26, 0.4)).min(line(v(-0.26, 0.4), v(0.26, -0.4))),
    }
}

/// The scoring paper: a figure with rings, their values, and nothing else to read.
pub(super) fn paper() -> Image {
    const PIXELS_PER_INCH: f32 = 40.0;
    const LINE: f32 = 0.045;
    let size = PAPER * INCHES;
    let covered = |distance: f32| (0.5 - distance * PIXELS_PER_INCH).clamp(0.0, 1.0);
    let cream = Vec3::new(0.95, 0.92, 0.84);
    let ink = Vec3::new(0.055, 0.12, 0.19);
    drawn(
        (size * PIXELS_PER_INCH).to_array().map(|side| side as u32),
        ImageAddressMode::ClampToEdge,
        |at| {
            let from_center = Vec2::new(at.x - 0.5, 0.5 - at.y) * size;
            let at = from_center - RINGS_AT * INCHES;
            let figure = covered(from_figure(at));
            let mut lines = 0.0_f32;
            for (half, _) in RINGS {
                lines = lines.max(covered(from_ring(at, half).abs() - LINE));
            }
            lines = lines.max(covered(from_glyph('X', at * 1.4) / 1.4 - LINE));
            for (glyph, across, up) in [('9', 3.0, 4.5), ('8', 5.0, 7.5), ('7', 7.0, 10.5)] {
                for side in [-1.0, 1.0] {
                    let across = from_glyph(glyph, at - Vec2::new(across * side, 0.0));
                    let up = from_glyph(glyph, at - Vec2::new(0.0, up * side));
                    lines = lines.max(covered(across.min(up) - LINE * 1.3));
                }
            }
            let color = cream.lerp(ink, figure * (1.0 - lines));
            [color.x, color.y, color.z, 1.0]
        },
    )
}

/// A bullet hole with a ring that takes the color of the shooter from the material.
pub(super) fn hole() -> Image {
    drawn([64, 64], ImageAddressMode::ClampToEdge, |at| {
        let at = (at - 0.5) * 2.0;
        let torn = 0.03 * (at.y.atan2(at.x) * 7.0).sin();
        let out = at.length() + torn;
        let shade = ((out - 0.5) / 0.08).clamp(0.0, 1.0);
        let cover = ((0.92 - out) / 0.08).clamp(0.0, 1.0);
        [shade, shade, shade, cover]
    })
}

/// Value noise that repeats every `cells` cells, from 0 to 1.
fn noise(at: Vec2, cells: u32) -> f32 {
    let at = at * cells as f32;
    let (cell, inside) = (at.floor(), at.fract());
    let smooth = inside * inside * (3.0 - 2.0 * inside);
    let corner = |x: f32, y: f32| {
        let x = (cell.x + x) as u32 % cells;
        let y = (cell.y + y) as u32 % cells;
        let mut hash = x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77) ^ cells;
        hash = (hash ^ (hash >> 15)).wrapping_mul(0x2c1b_3c6d);
        ((hash ^ (hash >> 13)) & 0xffff) as f32 / 65535.0
    };
    let low = corner(0.0, 0.0) + (corner(1.0, 0.0) - corner(0.0, 0.0)) * smooth.x;
    let high = corner(0.0, 1.0) + (corner(1.0, 1.0) - corner(0.0, 1.0)) * smooth.x;
    low + (high - low) * smooth.y
}

/// Poured concrete, gray enough to take the color of a material.
pub(super) fn concrete() -> Image {
    drawn([512, 512], ImageAddressMode::Repeat, |at| {
        let clouds = noise(at, 5) * 0.5 + noise(at, 11) * 0.3 + noise(at, 29) * 0.2;
        let grain = noise(at, 190);
        let pores = (noise(at, 97) - 0.86).max(0.0) * 2.2;
        let shade = 0.74 + 0.18 * clouds + 0.07 * grain - pores;
        [shade, shade, shade * 0.985, 1.0]
    })
}

/// The sky as a cube, and the direction to the sun in it. The sky is turned so that the sun is at
/// `sun_heading` radians from straight ahead, counterclockwise from above.
pub(super) fn sky(sun_heading: f32) -> (Image, Vec3) {
    let photograph = Image::from_buffer(
        include_bytes!("../../assets/sky.hdr"),
        ImageType::Extension("hdr"),
        CompressedImageFormats::NONE,
        false,
        ImageSampler::Default,
        RenderAssetUsages::MAIN_WORLD,
    )
    .expect("the sky is built into the game");
    let size = photograph.texture_descriptor.size;
    let (width, height) = (size.width as usize, size.height as usize);
    let pixels: Vec<[f32; 4]> = photograph
        .data
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel.map(f32::from_le_bytes))
        .collect();
    let brightest = pixels
        .iter()
        .enumerate()
        .max_by(|a, b| a.1[1].total_cmp(&b.1[1]))
        .map_or(0, |(index, _)| index);
    let across = |column: f32| column / width as f32 * std::f32::consts::TAU;
    let sun_column = (brightest % width) as f32 + 0.5;
    let sun_height =
        (0.5 - ((brightest / width) as f32 + 0.5) / height as f32) * std::f32::consts::PI;
    let sun = Vec3::new(
        -sun_heading.sin() * sun_height.cos(),
        sun_height.sin(),
        -sun_heading.cos() * sun_height.cos(),
    );
    let sample = |dir: Vec3| {
        let heading = (-dir.x).atan2(-dir.z);
        // Columns run clockwise.
        let turned = across(sun_column) - (heading - sun_heading);
        let x =
            turned.rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU * width as f32 - 0.5;
        let y = (0.5 - dir.y.clamp(-1.0, 1.0).asin() / std::f32::consts::PI) * height as f32 - 0.5;
        let (left, top) = (x.floor(), y.floor());
        let pixel = |dx: f32, dy: f32| {
            let column = (left + dx).rem_euclid(width as f32) as usize % width;
            let row = (top + dy).clamp(0.0, height as f32 - 1.0) as usize;
            Vec3::from_slice(&pixels[row * width + column]).min(Vec3::splat(SKY_BRIGHTEST))
        };
        let upper = pixel(0.0, 0.0).lerp(pixel(1.0, 0.0), x - left);
        let lower = pixel(0.0, 1.0).lerp(pixel(1.0, 1.0), x - left);
        upper.lerp(lower, y - top)
    };
    let mut data = Vec::with_capacity((SKY_FACE * SKY_FACE * 6 * 4) as usize);
    for face in 0..6 {
        for row in 0..SKY_FACE {
            for column in 0..SKY_FACE {
                let u = (column as f32 + 0.5) / SKY_FACE as f32 * 2.0 - 1.0;
                let v = (row as f32 + 0.5) / SKY_FACE as f32 * 2.0 - 1.0;
                // Cube maps are left-handed, so z is the other way around in the world.
                let dir = match face {
                    0 => Vec3::new(1.0, -v, u),
                    1 => Vec3::new(-1.0, -v, -u),
                    2 => Vec3::new(u, 1.0, -v),
                    3 => Vec3::new(u, -1.0, v),
                    4 => Vec3::new(u, -v, -1.0),
                    _ => Vec3::new(-u, -v, 1.0),
                };
                data.extend(shared_exponent(sample(dir.normalize())).to_le_bytes());
            }
        }
    }
    let mut cube = Image::new(
        Extent3d {
            width: SKY_FACE,
            height: SKY_FACE,
            depth_or_array_layers: 6,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgb9e5Ufloat,
        RenderAssetUsages::RENDER_WORLD,
    );
    cube.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..TextureViewDescriptor::default()
    });
    (cube, sun)
}

/// Packs a color into three 9-bit fractions that share a 5-bit exponent.
fn shared_exponent(color: Vec3) -> u32 {
    let largest = color.max_element().max(1e-6);
    let exponent = (largest.log2().floor() as i32 + 1).clamp(-15, 16);
    let scale = f32::from(2_i16.pow(9)) / 2.0_f32.powi(exponent);
    let [r, g, b] = color
        .to_array()
        .map(|value| ((value.max(0.0) * scale + 0.5) as u32).min(511));
    r | g << 9 | b << 18 | ((exponent + 15) as u32) << 27
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_colors_unpack_to_about_the_same_color() {
        for color in [
            Vec3::new(0.2, 0.5, 0.9),
            Vec3::new(12.0, 3.0, 0.01),
            Vec3::ONE,
            Vec3::ZERO,
        ] {
            let packed = shared_exponent(color);
            let scale = 2.0_f32.powi((packed >> 27).cast_signed() - 15 - 9);
            let unpacked = Vec3::new(
                (packed & 511) as f32,
                (packed >> 9 & 511) as f32,
                (packed >> 18 & 511) as f32,
            ) * scale;
            let error = unpacked.distance(color);
            assert!(
                error < 0.004 * color.max_element().max(0.1),
                "{color} {unpacked}"
            );
        }
    }

    #[test]
    fn the_sun_is_where_the_sky_was_turned_to() {
        let (_, sun) = sky(2.6);
        assert!(sun.is_normalized() && sun.y > 0.4, "{sun}");
        assert!(
            sun.z > 0.0 && sun.x < 0.0,
            "behind the player on the left: {sun}"
        );
    }
}
