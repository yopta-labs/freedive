//! Shared screen downsampling for observation, MCP, and model inputs.
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
};
use image::{RgbaImage, imageops};

fn accelerated(frame: &RgbaImage, width: u32, height: u32) -> Option<RgbaImage> {
    let src = ImageRef::new(
        frame.width(),
        frame.height(),
        frame.as_raw(),
        PixelType::U8x4,
    )
    .ok()?;
    let mut dst = Image::new(width, height, PixelType::U8x4);
    // Keep the same independent channel sampling as imageops::Triangle.
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
        .use_alpha(false);
    Resizer::new().resize(&src, &mut dst, &options).ok()?;
    RgbaImage::from_raw(width, height, dst.into_vec())
}

pub(crate) fn screen(frame: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if width > 0
        && height > 0
        && width <= frame.width()
        && height <= frame.height()
        && let Some(resized) = accelerated(frame, width, height)
    {
        return resized;
    }
    imageops::resize(frame, width, height, imageops::FilterType::Triangle)
}

pub(crate) fn fit(frame: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let scale =
        (f64::from(w) / f64::from(frame.width())).min(f64::from(h) / f64::from(frame.height()));
    let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    screen(frame, scaled(frame.width()), scaled(frame.height()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn accelerated_downsample_retains_triangle_precision_and_alignment() {
        for (w, h, x, y) in [
            (240, 160, 120, 80),
            (311, 397, 135, 170),
            (1, 500, 1, 100),
            (45, 1, 19, 1),
            (33, 35, 1, 1),
        ] {
            let src = RgbaImage::from_fn(w, h, |i, j| {
                Rgba([
                    ((i * 17) ^ (j * 31)) as u8,
                    ((i + j) * 13) as u8,
                    (j * 7) as u8,
                    (i * 11) as u8,
                ])
            });
            let actual = accelerated(&src, x, y).unwrap();
            let expected = imageops::resize(&src, x, y, imageops::FilterType::Triangle);
            assert_eq!(actual.dimensions(), expected.dimensions());
            let max_diff = actual
                .as_raw()
                .iter()
                .zip(expected.as_raw())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(max_diff <= 2, "{w}x{h} maximum error {max_diff}");
        }
    }

    #[test]
    fn aspect_ratio_survives_odd_width_and_portrait_crops() {
        assert_eq!(
            fit(&RgbaImage::new(301, 480), 200, 200).dimensions(),
            (125, 200)
        );
        assert_eq!(
            fit(&RgbaImage::new(481, 299), 160, 100).dimensions(),
            (160, 99)
        );
    }
}
