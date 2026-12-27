//! Grayscale pictures from a tracker's camera.

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::imageops::{FilterType, resize};
use image::{ExtendedColorType, GrayImage, ImageEncoder as _, ImageReader};
use nalgebra::Vector2;

use crate::{CalibrationError, Camera};

/// Pictures up to this size are enlarged before the search. The legacy ATS Lite's cameras have
/// only 98 pixels a side.
const SMALL: u32 = 160;
const ENLARGE: u32 = 4;

/// A checked grayscale picture.
pub(crate) struct Picture {
    image: GrayImage,
}

impl Picture {
    pub(crate) fn new(
        pixels: &[u8],
        (width, height): (u16, u16),
    ) -> Result<Self, CalibrationError> {
        if width < 2 || height < 2 {
            return Err(CalibrationError::InvalidImageBuffer);
        }
        let image = GrayImage::from_raw(width.into(), height.into(), pixels.to_vec())
            .filter(|image| image.as_raw().len() == usize::from(width) * usize::from(height))
            .ok_or(CalibrationError::InvalidImageBuffer)?;
        Ok(Self { image })
    }

    pub(crate) fn image(&self) -> &GrayImage {
        &self.image
    }

    /// The brightness at a place between pixels, or `None` outside of the picture.
    pub(crate) fn at(&self, place: &Vector2<f64>) -> Option<f64> {
        let (left, top) = (place.x.floor(), place.y.floor());
        if left < 0.0
            || top < 0.0
            || left + 1.0 >= f64::from(self.image.width())
            || top + 1.0 >= f64::from(self.image.height())
        {
            return None;
        }
        let (right, down) = (place.x - left, place.y - top);
        let (left, top) = (left as u32, top as u32);
        let pixel = |x, y| f64::from(self.image.get_pixel(left + x, top + y).0[0]);
        let above = pixel(0, 0) * (1.0 - right) + pixel(1, 0) * right;
        let below = pixel(0, 1) * (1.0 - right) + pixel(1, 1) * right;
        Some(above * (1.0 - down) + below * down)
    }

    /// A picture large enough for corner detection, and how many times larger it is.
    pub(crate) fn enlarged(&self) -> (GrayImage, u32) {
        let (width, height) = self.image.dimensions();
        if width.max(height) > SMALL {
            return (self.image.clone(), 1);
        }
        let large = resize(
            &self.image,
            width * ENLARGE,
            height * ENLARGE,
            FilterType::CatmullRom,
        );
        (large, ENLARGE)
    }
}

/// What `camera` would have seen without its lens distortion. Black where it saw nothing.
///
/// # Errors
///
/// Returns an error if the size does not match.
pub fn straighten(
    pixels: &[u8],
    resolution: (u16, u16),
    camera: &Camera,
) -> Result<Vec<u8>, CalibrationError> {
    let picture = Picture::new(pixels, resolution)?;
    Ok((0..resolution.1)
        .flat_map(|y| (0..resolution.0).map(move |x| Vector2::new(f64::from(x), f64::from(y))))
        .map(|pixel| {
            let flat = (pixel - camera.center).component_div(&camera.focal);
            let seen = picture.at(&camera.pixel(&camera.distort(&flat)));
            seen.unwrap_or(0.0).round() as u8
        })
        .collect())
}

/// Reads a picture file as grayscale: width, height and pixels.
///
/// # Errors
///
/// Returns an error if the file cannot be read, is not a PNG or is too large for a camera picture.
pub fn load_image(path: &Path) -> Result<(u16, u16, Vec<u8>), CalibrationError> {
    let image = ImageReader::open(path)?.decode()?.into_luma8();
    let side = |length: u32| u16::try_from(length).ok().filter(|length| *length >= 2);
    match (side(image.width()), side(image.height())) {
        (Some(width), Some(height)) => Ok((width, height, image.into_raw())),
        _ => Err(CalibrationError::InvalidImageBuffer),
    }
}

/// Saves a grayscale picture as a new PNG file, for reproducible calibration datasets.
///
/// # Errors
///
/// Returns an error if the size does not match, the file exists already or it cannot be written.
pub fn save_image(
    path: &Path,
    width: u16,
    height: u16,
    pixels: &[u8],
) -> Result<(), CalibrationError> {
    if pixels.len() != usize::from(width) * usize::from(height) {
        return Err(CalibrationError::InvalidImageBuffer);
    }
    let mut file = BufWriter::new(File::create_new(path)?);
    PngEncoder::new(&mut file).write_image(
        pixels,
        width.into(),
        height.into(),
        ExtendedColorType::L8,
    )?;
    file.flush()?;
    Ok(())
}
