//! Smaller copies of textures. Image files do not hold them.

use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::Image;

/// Reads a texture sharply at a flat angle.
pub(crate) fn sampler(address: ImageAddressMode) -> ImageSampler {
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

/// Halves an 8-bit RGBA image until it is one pixel. Without the smaller copies, a texture
/// shimmers in the distance.
pub(crate) fn with_mips(mut image: Image) -> Image {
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
