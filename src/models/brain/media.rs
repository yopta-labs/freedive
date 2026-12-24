use std::{io::ErrorKind, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageError, RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use serde_json::Value;

use crate::{control::ResultMsg, models::ModelError};

/// HTTP Brain image settings. Aggregate and Realtime set their own limits.
#[derive(Clone, Debug)]
pub struct Vision {
    pub vision_max_edge: u32,
    pub image_detail: String,
}

impl Default for Vision {
    fn default() -> Self {
        Self {
            vision_max_edge: 1280,
            image_detail: "auto".into(),
        }
    }
}

impl From<&crate::config::ProviderConfig> for Vision {
    fn from(provider: &crate::config::ProviderConfig) -> Self {
        let defaults = Self::default();
        Self {
            vision_max_edge: provider.vision_max_edge.unwrap_or(defaults.vision_max_edge),
            image_detail: provider
                .vision_detail
                .clone()
                .unwrap_or(defaults.image_detail),
        }
    }
}

impl Vision {
    pub(in crate::models) fn validate(self) -> Result<Self, ModelError> {
        if self.vision_max_edge == 0
            || !matches!(
                self.image_detail.as_str(),
                "auto" | "high" | "low" | "original"
            )
        {
            return Err(ModelError::Config(
                "Invalid brain viewport size or image detail".into(),
            ));
        }
        Ok(self)
    }
}

/// Encode off the async executor, preserving aspect ratio without upscaling.
pub async fn jpeg(frame: Arc<RgbaImage>, limit: u32) -> Result<String, ModelError> {
    encode(frame, limit, None).await
}

pub(in crate::models) async fn realtime_jpeg(
    frame: Arc<RgbaImage>,
    limit: u32,
) -> Result<String, ModelError> {
    encode(frame, limit, Some(256 * 1024)).await
}

async fn encode(
    frame: Arc<RgbaImage>,
    limit: u32,
    max_base64: Option<usize>,
) -> Result<String, ModelError> {
    tokio::task::spawn_blocking(move || {
        let (width, height) = frame.dimensions();
        if width == 0 || height == 0 {
            return Err(ModelError::Protocol("Empty screen capture".into()));
        }
        let resized = (width.max(height) > limit).then(|| crate::resize::fit(&frame, limit, limit));
        let pixels = resized.as_ref().unwrap_or(&frame);
        if let Some(max_bytes) = max_base64 {
            bounded_jpeg(pixels, max_bytes)
        } else {
            let mut bytes = Vec::with_capacity(64 * 1024);
            JpegEncoder::new_with_quality(&mut bytes, 85)
                .encode_image(pixels)
                .map_err(|_| ModelError::Protocol("Cannot encode screen capture".into()))?;
            Ok(STANDARD.encode(bytes))
        }
    })
    .await
    .map_err(|_| ModelError::Unavailable("Image encoder".into()))?
}

fn bounded_jpeg(frame: &RgbaImage, max_base64: usize) -> Result<String, ModelError> {
    // Stop an oversized attempt as soon as the next JPEG byte would exceed the Base64 budget.
    let capacity = max_base64 / 4 * 3;
    let mut bytes = vec![0; capacity];
    let mut pixels = frame;
    let mut reduced;
    loop {
        let mut remaining = bytes.as_mut_slice();
        match JpegEncoder::new_with_quality(&mut remaining, 85).encode_image(pixels) {
            Ok(()) => {
                let written = capacity - remaining.len();
                return Ok(STANDARD.encode(&bytes[..written]));
            }
            Err(ImageError::IoError(err))
                if err.kind() == ErrorKind::WriteZero
                    && remaining.is_empty()
                    && pixels.dimensions() != (1, 1) => {}
            Err(_) => return Err(ModelError::Protocol("Cannot encode screen capture".into())),
        }
        reduced = image::imageops::resize(
            pixels,
            (pixels.width() * 3 / 4).max(1),
            (pixels.height() * 3 / 4).max(1),
            FilterType::Triangle,
        );
        pixels = &reduced;
    }
}

pub fn tool_result(result: ResultMsg) -> Value {
    result.wire_payload()
}

pub(in crate::models) fn pcm(encoded: &str) -> Result<crate::models::Pcm, ModelError> {
    use super::transport::invalid_response;
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid_response())?;
    if !bytes.len().is_multiple_of(2) {
        return Err(invalid_response());
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| i16::from_le_bytes(*s))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;

    #[tokio::test]
    async fn realtime_retries_match_full_rgb_encodes_at_the_same_resolution() {
        let mut seed = 73u32;
        let raw = RgbaImage::from_fn(527, 413, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            image::Rgba(seed.to_be_bytes())
        });
        let mut rgb = DynamicImage::ImageRgba8(raw.clone()).into_rgb8();
        let mut attempts = 0;
        let expected = loop {
            attempts += 1;
            let mut full = Vec::new();
            JpegEncoder::new_with_quality(&mut full, 85)
                .encode_image(&rgb)
                .unwrap();
            if full.len().div_ceil(3) * 4 <= 256 * 1024 {
                break STANDARD.encode(full);
            }
            rgb = image::imageops::resize(
                &rgb,
                rgb.width() * 3 / 4,
                rgb.height() * 3 / 4,
                FilterType::Triangle,
            );
        };
        assert!(attempts > 1);
        let actual = realtime_jpeg(Arc::new(raw), 1024).await.unwrap();
        assert!(actual == expected, "retry changed the JPEG");
    }

    #[test]
    fn bounded_jpeg_accepts_an_exact_fit_and_rejects_an_impossible_budget() {
        let pixels = RgbaImage::from_pixel(1, 1, image::Rgba([7, 55, 133, 0]));
        let mut full = Vec::new();
        JpegEncoder::new_with_quality(&mut full, 85)
            .encode_image(&pixels)
            .unwrap();
        let expected = STANDARD.encode(full);
        assert_eq!(bounded_jpeg(&pixels, expected.len()).unwrap(), expected);
        assert!(bounded_jpeg(&pixels, expected.len() - 1).is_err());
    }

    #[tokio::test]
    async fn jpeg_encoding_preserves_resized_shared_frames() {
        for ((w, h), limit) in [
            ((1920, 1080), 1024),
            ((1080, 1920), 1024),
            ((1366, 768), 1024),
            ((640, 480), 1024),
            ((1, 500), 100),
        ] {
            let raw = RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([
                    ((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 0xff) as u8,
                    ((x.wrapping_add(y).wrapping_mul(13)) & 0xff) as u8,
                    ((y.wrapping_mul(7)) & 0xff) as u8,
                    x.wrapping_add(y) as u8,
                ])
            });
            let shared = Arc::new(raw);
            let _keep_shared = Arc::clone(&shared);

            let actual = jpeg(Arc::clone(&shared), limit).await.unwrap();

            let raw = if w.max(h) > limit {
                let resized = crate::resize::fit(&shared, limit, limit);
                let reference = image::imageops::resize(
                    shared.as_ref(),
                    resized.width(),
                    resized.height(),
                    FilterType::Triangle,
                );
                assert!(
                    resized
                        .as_raw()
                        .iter()
                        .zip(reference.as_raw())
                        .all(|(a, b)| a.abs_diff(*b) <= 2)
                );
                resized
            } else {
                Arc::unwrap_or_clone(shared)
            };
            let rgb = DynamicImage::ImageRgba8(raw).into_rgb8();
            let mut ref_bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut ref_bytes, 85)
                .encode_image(&rgb)
                .unwrap();
            let expected = STANDARD.encode(ref_bytes);

            assert_eq!(actual, expected, "JPEG mismatch for {w}x{h} limit={limit}");
        }
    }
}
