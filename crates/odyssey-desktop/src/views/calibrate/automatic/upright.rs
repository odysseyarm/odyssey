//! The part of a phone's photo that is shown, turned so that the screen in it is upright.
//!
//! A phone that is held sideways can take a photo that is turned by a quarter, for example with
//! its rotation lock on. The dots show where the screen's top left corner is, so the photo itself
//! says how to turn it.

use std::f64::consts::FRAC_PI_2;

use image::{RgbImage, imageops};

pub(super) struct Upright {
    pub image: RgbImage,
    /// Left, top, width and height of the part in the photo.
    area: [u32; 4],
    /// How many quarters the part is turned to the right.
    turns: u8,
}

impl Upright {
    /// The part of `photo` around `points`, which leaves out most of the room and makes the
    /// markers easier to see. `screen` has the screen's corners from its own top left, clockwise.
    /// `margin` is the room around the points as a share of the photo's longer side.
    pub(super) fn new<'a>(
        photo: &RgbImage,
        screen: &[[f64; 2]; 4],
        points: impl Iterator<Item = &'a [f64; 2]>,
        margin: f64,
    ) -> Self {
        let area = area_of(photo.dimensions(), points, margin);
        let [x, y, width, height] = area;
        let part = imageops::crop_imm(photo, x, y, width, height);
        let turns = turns_to_upright(screen);
        let image = match turns {
            1 => imageops::rotate90(&*part),
            2 => imageops::rotate180(&*part),
            3 => imageops::rotate270(&*part),
            _ => part.to_image(),
        };
        Self { image, area, turns }
    }

    /// Where `point` of the photo is in the image, in pixels.
    pub(super) fn at(&self, point: &[f64; 2]) -> [f32; 2] {
        let [x, y, width, height] = self.area.map(f64::from);
        let (left, top) = (point[0] - x, point[1] - y);
        // The first pixel's middle is at 0.
        let (right, bottom) = (width - 1.0 - left, height - 1.0 - top);
        let turned = match self.turns {
            1 => [bottom, left],
            2 => [right, bottom],
            3 => [top, right],
            _ => [left, top],
        };
        turned.map(|v| v as f32)
    }
}

/// How many quarters to the right bring the screen's top edge up, or as close to it as quarters
/// can.
fn turns_to_upright([top_left, top_right, bottom_right, bottom_left]: &[[f64; 2]; 4]) -> u8 {
    let along =
        |axis: usize| top_right[axis] - top_left[axis] + bottom_right[axis] - bottom_left[axis];
    let turned = along(1).atan2(along(0)) / FRAC_PI_2;
    (-turned.round()).rem_euclid(4.0) as u8
}

/// Left, top, width and height of the part of a photo of `size` around `points`.
fn area_of<'a>(
    size: (u32, u32),
    points: impl Iterator<Item = &'a [f64; 2]>,
    margin: f64,
) -> [u32; 4] {
    let margin = margin * f64::from(size.0.max(size.1));
    let mut low = [f64::INFINITY; 2];
    let mut high = [0.0_f64; 2];
    for point in points {
        for axis in 0..2 {
            low[axis] = low[axis].min(point[axis] - margin);
            high[axis] = high[axis].max(point[axis] + margin);
        }
    }
    let [left, top] = low.map(|v| v.max(0.0) as u32);
    let (left, top) = (left.min(size.0 - 1), top.min(size.1 - 1));
    let right = (high[0] as u32).clamp(left + 1, size.0);
    let bottom = (high[1] as u32).clamp(top + 1, size.1);
    [left, top, right - left, bottom - top]
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;

    #[test]
    fn shows_the_screen_upright_however_the_phone_was_held() {
        const WHITE: Rgb<u8> = Rgb([255; 3]);
        // Seen from the right and a little crooked, with a marker above the left corner.
        let screen = [[30.0, 32.0], [90.0, 24.0], [92.0, 70.0], [31.0, 60.0]];
        let marker = [41.0, 20.0];
        let mut photo = RgbImage::new(120, 90);
        photo.put_pixel(41, 20, WHITE);
        for quarters in 0..4 {
            // What the phone saves when it is turned to the left by so many quarters.
            let (mut saved, mut screen, mut marker) = (photo.clone(), screen, marker);
            for _ in 0..quarters {
                let edge = f64::from(saved.height()) - 1.0;
                saved = imageops::rotate90(&saved);
                for point in screen.iter_mut().chain([&mut marker]) {
                    *point = [edge - point[1], point[0]];
                }
            }
            let shown = Upright::new(&saved, &screen, screen.iter().chain([&marker]), 0.05);
            let (width, height) = shown.image.dimensions();
            assert!(width > height, "{quarters}: {width} x {height}");
            let [x, y] = shown.at(&marker);
            assert_eq!(*shown.image.get_pixel(x as u32, y as u32), WHITE);
            let corners = screen.each_ref().map(|corner| shown.at(corner));
            assert!(corners[0][0] < corners[1][0] && corners[0][1] < corners[3][1]);
            assert!(x < corners[1][0] && y < corners[0][1]);
        }
    }

    #[test]
    fn shows_the_screen_and_stays_inside_the_photo() {
        let screen = [[300.0, 200.0], [700.0, 500.0]];
        assert_eq!(
            area_of((1000, 800), screen.iter(), 0.04),
            [260, 160, 480, 380]
        );
        let edge = [[5.0, 10.0], [995.0, 790.0]];
        assert_eq!(area_of((1000, 800), edge.iter(), 0.04), [0, 0, 1000, 800]);
    }
}
