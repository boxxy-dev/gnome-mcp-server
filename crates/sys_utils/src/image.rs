//! Bounded screenshot decoding, two-stage downscaling, and inline MCP image encoding.
//!
//! Synchronous and CPU-bound by design; async callers must wrap entry points in
//! `tokio::task::spawn_blocking`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, Limits};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

/// Maximum input file size accepted for screenshot decoding (64 MiB — accommodates 8K raw PNGs).
pub const MAX_SCREENSHOT_INPUT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum per-axis header dimension accepted before pixel allocation (16,384 px).
pub const MAX_SCREENSHOT_DIMENSION: u32 = 16_384;
/// Maximum total pixel count accepted before pixel allocation (64 MP).
pub const MAX_SCREENSHOT_PIXELS: u64 = 64_000_000;

/// Supported output formats for inline multimodal MCP `Content::image` blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InlineImageFormat {
    #[default]
    Webp,
    Png,
}

impl InlineImageFormat {
    #[must_use]
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Webp => "image/webp",
            Self::Png => "image/png",
        }
    }
}

/// Encoded inline screenshot ready for multimodal MCP responses.
#[derive(Debug, Clone)]
pub struct InlineScreenshotOutput {
    pub bytes: Vec<u8>,
    pub base64: String,
    pub mime_type: &'static str,
    pub original_width: u32,
    pub original_height: u32,
    pub output_width: u32,
    pub output_height: u32,
}

/// Errors produced during bounded screenshot decoding or encoding.
#[derive(Debug, thiserror::Error)]
pub enum SysImageError {
    #[error("screenshot exceeds byte limit ({actual} bytes > {max} bytes)")]
    FileTooLarge { actual: usize, max: usize },
    #[error("unsupported screenshot format: {0}")]
    UnsupportedFormat(String),
    #[error("invalid screenshot dimensions ({width}x{height})")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("screenshot pixel count ({pixels}) exceeds limit ({max_pixels})")]
    TooManyPixels { pixels: u64, max_pixels: u64 },
    #[error("image decode error: {0}")]
    Decode(#[from] image::ImageError),
    #[error("image encode error: {0}")]
    Encode(String),
}

/// Validates header bounds, decodes `PNG`/`JPEG`/`WebP` bytes, downscales to `max_dimension`
/// (without upscaling smaller captures), and encodes to base64 + raw bytes.
///
/// # Errors
/// Returns [`SysImageError`] if size/header limits are exceeded or codec operations fail.
pub fn encode_inline_screenshot(
    input: &[u8],
    max_dimension: u32,
    format: InlineImageFormat,
) -> Result<InlineScreenshotOutput, SysImageError> {
    if input.len() > MAX_SCREENSHOT_INPUT_BYTES {
        return Err(SysImageError::FileTooLarge {
            actual: input.len(),
            max: MAX_SCREENSHOT_INPUT_BYTES,
        });
    }

    let guessed =
        image::guess_format(input).map_err(|e| SysImageError::UnsupportedFormat(e.to_string()))?;
    if !matches!(
        guessed,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err(SysImageError::UnsupportedFormat(format!("{guessed:?}")));
    }

    let mut reader = image::ImageReader::new(Cursor::new(input));
    reader.set_format(guessed);

    // Inspect header metadata before allocating full-frame pixel buffers.
    let mut decoder = reader.into_decoder()?;
    let (raw_w, raw_h) = decoder.dimensions();
    if raw_w == 0
        || raw_h == 0
        || raw_w > MAX_SCREENSHOT_DIMENSION
        || raw_h > MAX_SCREENSHOT_DIMENSION
    {
        return Err(SysImageError::InvalidDimensions {
            width: raw_w,
            height: raw_h,
        });
    }
    let pixels = u64::from(raw_w) * u64::from(raw_h);
    if pixels > MAX_SCREENSHOT_PIXELS {
        return Err(SysImageError::TooManyPixels {
            pixels,
            max_pixels: MAX_SCREENSHOT_PIXELS,
        });
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SCREENSHOT_DIMENSION);
    limits.max_image_height = Some(MAX_SCREENSHOT_DIMENSION);
    limits.max_alloc = Some(MAX_SCREENSHOT_PIXELS.saturating_mul(8));
    decoder.set_limits(limits)?;

    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)?;
    if orientation != Orientation::NoTransforms {
        img.apply_orientation(orientation);
    }

    let orig_w = img.width();
    let orig_h = img.height();
    let clamped_max = max_dimension.clamp(64, MAX_SCREENSHOT_DIMENSION);
    let resized = downscale_two_stage(img, clamped_max);
    let rgba = resized.to_rgba8();
    encode_rgba_with_origin(
        rgba.as_raw(),
        orig_w,
        orig_h,
        rgba.width(),
        rgba.height(),
        format,
    )
}

/// Encodes a raw RGBA8 buffer directly into an [`InlineScreenshotOutput`].
///
/// # Errors
/// Returns [`SysImageError`] if dimensions are zero, buffer length mismatches, or encoding fails.
pub fn encode_rgba_inline(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_dimension: u32,
    format: InlineImageFormat,
) -> Result<InlineScreenshotOutput, SysImageError> {
    if width == 0
        || height == 0
        || width > MAX_SCREENSHOT_DIMENSION
        || height > MAX_SCREENSHOT_DIMENSION
    {
        return Err(SysImageError::InvalidDimensions { width, height });
    }
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| SysImageError::InvalidDimensions { width, height })?;
    if rgba.len() != expected {
        return Err(SysImageError::Encode(format!(
            "RGBA length mismatch: got {}, expected {expected}",
            rgba.len()
        )));
    }
    let buf = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or(SysImageError::InvalidDimensions { width, height })?;
    let resized = downscale_two_stage(DynamicImage::ImageRgba8(buf), max_dimension.max(64));
    let out_rgba = resized.to_rgba8();
    encode_rgba_with_origin(
        out_rgba.as_raw(),
        width,
        height,
        out_rgba.width(),
        out_rgba.height(),
        format,
    )
}

fn downscale_two_stage(img: DynamicImage, max_dim: u32) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    let longest = w.max(h);
    if longest <= max_dim {
        return img;
    }
    let scale = f64::from(max_dim) / f64::from(longest);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target_w = ((f64::from(w) * scale).round() as u32).max(1);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target_h = ((f64::from(h) * scale).round() as u32).max(1);

    // Pre-shrink 4K/5K/8K captures with fast Triangle filtering to 2x target before Lanczos3.
    let stage = if w > target_w.saturating_mul(2) && h > target_h.saturating_mul(2) {
        img.resize_exact(target_w * 2, target_h * 2, FilterType::Triangle)
    } else {
        img
    };
    stage.resize_exact(target_w, target_h, FilterType::Lanczos3)
}

fn encode_rgba_with_origin(
    rgba: &[u8],
    original_width: u32,
    original_height: u32,
    output_width: u32,
    output_height: u32,
    format: InlineImageFormat,
) -> Result<InlineScreenshotOutput, SysImageError> {
    let mut bytes = Vec::with_capacity(rgba.len() / 4);
    match format {
        InlineImageFormat::Png => {
            let encoder = PngEncoder::new(&mut bytes);
            encoder
                .write_image(rgba, output_width, output_height, ExtendedColorType::Rgba8)
                .map_err(|e| SysImageError::Encode(e.to_string()))?;
        }
        InlineImageFormat::Webp => {
            let encoder = WebPEncoder::new_lossless(&mut bytes);
            encoder
                .write_image(rgba, output_width, output_height, ExtendedColorType::Rgba8)
                .map_err(|e| SysImageError::Encode(e.to_string()))?;
        }
    }
    let base64 = BASE64_STANDARD.encode(&bytes);
    Ok(InlineScreenshotOutput {
        bytes,
        base64,
        mime_type: format.mime_type(),
        original_width,
        original_height,
        output_width,
        output_height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_and_downscale_synthetic_screenshot() {
        // Synthetic 800x400 RGBA gradient image — zero local files used.
        let mut img = image::RgbaImage::new(800, 400);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([(x % 255) as u8, (y % 255) as u8, 128, 255]);
        }
        let png_src = encode_rgba_inline(img.as_raw(), 800, 400, 800, InlineImageFormat::Png)
            .expect("initial png encode");
        assert_eq!(png_src.output_width, 800);
        assert_eq!(png_src.output_height, 400);

        let webp_downscaled =
            encode_inline_screenshot(&png_src.bytes, 200, InlineImageFormat::Webp)
                .expect("downscale to 200px webp");
        assert_eq!(webp_downscaled.original_width, 800);
        assert_eq!(webp_downscaled.original_height, 400);
        assert_eq!(webp_downscaled.output_width, 200);
        assert_eq!(webp_downscaled.output_height, 100);
        assert_eq!(webp_downscaled.mime_type, "image/webp");
        assert_ne!(webp_downscaled.base64, "");
    }

    #[test]
    fn test_rejects_non_image_magic_bytes() {
        let err = encode_inline_screenshot(b"not an image payload", 512, InlineImageFormat::Png)
            .expect_err("must reject invalid magic bytes");
        assert!(matches!(err, SysImageError::UnsupportedFormat(_)));
    }
}
