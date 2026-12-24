//! Shared screen downsampling for observation, MCP, and model inputs.
use fast_image_resize::{
    FilterType, IntoImageView, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{CroppedImage, Image, ImageRef},
};
use image::{RgbaImage, imageops};

fn view(frame: &RgbaImage) -> Option<ImageRef<'_>> {
    ImageRef::new(
        frame.width(),
        frame.height(),
        frame.as_raw(),
        PixelType::U8x4,
    )
    .ok()
}

fn accelerated(src: &impl IntoImageView, width: u32, height: u32) -> Option<RgbaImage> {
    let mut dst = Image::new(width, height, PixelType::U8x4);
    // Keep the same independent channel sampling as imageops::Triangle.
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
        .use_alpha(false);
    Resizer::new().resize(src, &mut dst, &options).ok()?;
    RgbaImage::from_raw(width, height, dst.into_vec())
}

pub(crate) fn screen(frame: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if width > 0
        && height > 0
        && width <= frame.width()
        && height <= frame.height()
        && let Some(src) = view(frame)
        && let Some(resized) = accelerated(&src, width, height)
    {
        return resized;
    }
    imageops::resize(frame, width, height, imageops::FilterType::Triangle)
}

fn fit_dimensions(width: u32, height: u32, w: u32, h: u32) -> (u32, u32) {
    let scale = (f64::from(w) / f64::from(width)).min(f64::from(h) / f64::from(height));
    let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    (scaled(width), scaled(height))
}

pub(crate) fn fit(frame: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let (width, height) = fit_dimensions(frame.width(), frame.height(), w, h);
    screen(frame, width, height)
}

pub(crate) fn fit_region(
    frame: &RgbaImage,
    (x, y, width, height): (u32, u32, u32, u32),
    w: u32,
    h: u32,
) -> RgbaImage {
    if (x, y, width, height) == (0, 0, frame.width(), frame.height()) {
        return fit(frame, w, h);
    }
    let (dst_w, dst_h) = fit_dimensions(width, height, w, h);
    // Restrict the source view itself so the filter cannot sample outside the selected region.
    if let Some(src) = view(frame)
        && let Ok(region) = CroppedImage::new(&src, x, y, width, height)
        && let Some(resized) = accelerated(&region, dst_w, dst_h)
    {
        return resized;
    }
    let cropped = imageops::crop_imm(frame, x, y, width, height).to_image();
    fit(&cropped, w, h)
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
            let actual = accelerated(&view(&src).unwrap(), x, y).unwrap();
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
    fn bounded_views_match_isolated_crops_at_every_edge() {
        for region @ (x, y, w, h) in [
            (3, 5, 127, 95),
            (0, 0, 100, 101),
            (4, 6, 129, 101),
            (5, 2, 1, 89),
            (9, 8, 111, 1),
        ] {
            let inner = RgbaImage::from_fn(w, h, |i, j| {
                Rgba([(11 * i) as u8, (19 * j) as u8, (i ^ j) as u8, (i + j) as u8])
            });
            let expected = fit(&inner, 41, 33);
            for outer in [0, 255] {
                let mut frame = RgbaImage::from_pixel(133, 107, Rgba([outer; 4]));
                imageops::replace(&mut frame, &inner, x.into(), y.into());
                let actual = fit_region(&frame, region, 41, 33);
                assert_eq!(actual.dimensions(), expected.dimensions());
                assert!(
                    actual.as_raw() == expected.as_raw(),
                    "edge bleed for {region:?}"
                );
            }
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
