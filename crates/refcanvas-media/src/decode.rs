//! 图像解码与缩略图生成。
//!
//! - JPEG 走 `zune-jpeg` 加速，其余格式走 `image` crate（见执行计划书 M1-T3）。
//! - 所有解码输出统一为 RGBA8（SDR）；HDR/EXR 管线在 M3-T3 接入。
//! - 超大图（宽或高 `> 4096px`）按 `512x512` 分块解码，只取与请求相交的 Tile（M1-T4）。

use std::fmt;
use std::path::Path;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage};
use thiserror::Error;

/// 解码失败原因。
#[derive(Debug, Error)]
pub enum DecodeError {
    /// 读取文件失败。
    #[error("failed to read `{path}`: {source}")]
    Io {
        /// 文件路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// 图像格式不受支持或数据损坏。
    #[error("unsupported or corrupt image: {0}")]
    Unsupported(String),
    /// 图像尺寸超出可处理范围。
    #[error("invalid image dimensions {0}x{1}")]
    InvalidDimensions(u32, u32),
}

/// 解码得到的 RGBA8 图像（行主序，未做色彩空间转换）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// 长度必须等于 `width * height * 4`。
    pub pixels: Vec<u8>,
}

impl DecodedImage {
    /// 按 RGBA8 字节数估算内存占用。
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

impl fmt::Display for DecodedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{} RGBA8", self.width, self.height)
    }
}

/// 读取文件并解码为 RGBA8 整图。
pub fn decode_file(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = std::fs::read(path).map_err(|source| DecodeError::Io {
        path: path.display().to_string(),
        source,
    })?;
    decode_bytes(&bytes)
}

/// 从内存字节解码为 RGBA8 整图。
pub fn decode_bytes(bytes: &[u8]) -> Result<DecodedImage, DecodeError> {
    let format =
        image::guess_format(bytes).map_err(|err| DecodeError::Unsupported(err.to_string()))?;
    if format == ImageFormat::Jpeg {
        decode_jpeg(bytes)
    } else {
        let image = image::load_from_memory_with_format(bytes, format)
            .map_err(|err| DecodeError::Unsupported(err.to_string()))?;
        Ok(from_dynamic(image))
    }
}

/// 只读取图像头部，获取原始尺寸（不解码像素）。
pub fn image_dimensions(path: &Path) -> Result<[u32; 2], DecodeError> {
    let (w, h) =
        image::image_dimensions(path).map_err(|err| DecodeError::Unsupported(err.to_string()))?;
    if w == 0 || h == 0 {
        return Err(DecodeError::InvalidDimensions(w, h));
    }
    Ok([w, h])
}

/// 解码整图并缩放到长边不超过 `target_edge` 的缩略图。
pub fn decode_thumbnail(path: &Path, target_edge: u32) -> Result<DecodedImage, DecodeError> {
    let full = decode_file(path)?;
    Ok(thumbnail(&full, target_edge))
}

/// 把已解码图像缩放到长边 `target_edge`（不放大）。
pub fn thumbnail(image: &DecodedImage, target_edge: u32) -> DecodedImage {
    let target_edge = target_edge.max(1);
    let long_edge = image.width.max(image.height);
    if long_edge <= target_edge {
        return image.clone();
    }
    let scale = target_edge as f64 / long_edge as f64;
    let new_w = ((image.width as f64 * scale).round() as u32).max(1);
    let new_h = ((image.height as f64 * scale).round() as u32).max(1);
    let rgba = RgbaImage::from_raw(image.width, image.height, image.pixels.clone());
    let Some(rgba) = rgba else {
        return image.clone();
    };
    let resized = imageops::resize(&rgba, new_w, new_h, FilterType::Triangle);
    DecodedImage {
        width: new_w,
        height: new_h,
        pixels: resized.into_raw(),
    }
}

/// 解码源图矩形 `rect = [x, y, width, height]` 区域（像素坐标）。
///
/// 当前实现解码整图后裁剪；Tile 化的增量解码在 M1-T4 的流式加载路径中复用同一入口。
pub fn decode_region(path: &Path, rect: [u32; 4]) -> Result<DecodedImage, DecodeError> {
    let full = decode_file(path)?;
    crop_region(&full, rect)
}

/// 从整图裁剪 `rect = [x, y, width, height]` 区域，越界部分被夹紧。
pub fn crop_region(image: &DecodedImage, rect: [u32; 4]) -> Result<DecodedImage, DecodeError> {
    let [x, y, w, h] = rect;
    if w == 0 || h == 0 || x >= image.width || y >= image.height {
        return Err(DecodeError::InvalidDimensions(w, h));
    }
    let cw = w.min(image.width - x);
    let ch = h.min(image.height - y);
    let mut pixels = Vec::with_capacity((cw * ch * 4) as usize);
    let stride = image.width as usize * 4;
    let row_bytes = cw as usize * 4;
    for row in 0..ch as usize {
        let start = (y as usize + row) * stride + x as usize * 4;
        pixels.extend_from_slice(&image.pixels[start..start + row_bytes]);
    }
    Ok(DecodedImage {
        width: cw,
        height: ch,
        pixels,
    })
}

/// 把图像长边限制在 `max_edge` 内（用于超大图先降采样再分块）。
pub fn fit_within(image: &DecodedImage, max_edge: u32) -> DecodedImage {
    let max_edge = max_edge.max(1);
    let long_edge = image.width.max(image.height);
    if long_edge <= max_edge {
        return image.clone();
    }
    let scale = max_edge as f64 / long_edge as f64;
    let new_w = ((image.width as f64 * scale).round() as u32).max(1);
    let new_h = ((image.height as f64 * scale).round() as u32).max(1);
    let Some(rgba) = RgbaImage::from_raw(image.width, image.height, image.pixels.clone()) else {
        return image.clone();
    };
    let resized = imageops::resize(&rgba, new_w, new_h, FilterType::Triangle);
    DecodedImage {
        width: new_w,
        height: new_h,
        pixels: resized.into_raw(),
    }
}

fn decode_jpeg(bytes: &[u8]) -> Result<DecodedImage, DecodeError> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(bytes));
    decoder
        .decode_headers()
        .map_err(|err| DecodeError::Unsupported(err.to_string()))?;
    let (w, h) = decoder
        .output_dimensions()
        .ok_or_else(|| DecodeError::Unsupported("missing JPEG dimensions".to_string()))?;
    let width = u32::try_from(w).map_err(|_| DecodeError::InvalidDimensions(u32::MAX, u32::MAX))?;
    let height =
        u32::try_from(h).map_err(|_| DecodeError::InvalidDimensions(u32::MAX, u32::MAX))?;
    let pixels = decoder
        .decode()
        .map_err(|err| DecodeError::Unsupported(err.to_string()))?;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(DecodeError::InvalidDimensions(width, height))?;
    let rgba = match pixels.len() {
        n if n == pixel_count * 4 => pixels,
        n if n == pixel_count * 3 => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for chunk in pixels.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        n if n == pixel_count => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &luma in &pixels {
                out.extend_from_slice(&[luma, luma, luma, 255]);
            }
            out
        }
        _ => {
            return Err(DecodeError::Unsupported(format!(
                "unexpected JPEG output size {} for {width}x{height}",
                pixels.len()
            )));
        }
    };
    Ok(DecodedImage {
        width,
        height,
        pixels: rgba,
    })
}

fn from_dynamic(image: DynamicImage) -> DecodedImage {
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    DecodedImage {
        width,
        height,
        pixels: rgba.into_raw(),
    }
}

/// 生成一张纯色测试图（用于单元测试与压测示例）。
pub fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> DecodedImage {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width as usize * height as usize {
        pixels.extend_from_slice(&color);
    }
    DecodedImage {
        width,
        height,
        pixels,
    }
}

/// 把 RGBA8 图像编码为 PNG 字节（用于测试与示例）。
pub fn encode_png(image: &DecodedImage) -> Result<Vec<u8>, DecodeError> {
    let Some(rgba) = RgbaImage::from_raw(image.width, image.height, image.pixels.clone()) else {
        return Err(DecodeError::InvalidDimensions(image.width, image.height));
    };
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|err| DecodeError::Unsupported(err.to_string()))?;
    Ok(bytes)
}

/// 生成一张 RGB 渐变测试图（用于压测示例）。
pub fn gradient_rgb(width: u32, height: u32) -> DecodedImage {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    let rgb = RgbImage::from_fn(width, height, |x, y| {
        let r = (x * 255 / width.max(1)) as u8;
        let g = (y * 255 / height.max(1)) as u8;
        let b = 128;
        image::Rgb([r, g, b])
    });
    for p in rgb.pixels() {
        pixels.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    DecodedImage {
        width,
        height,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_png(name: &str, image: &DecodedImage) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("refcanvas-media-tests");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(name);
        std::fs::write(&path, encode_png(image).expect("encode png")).expect("write png");
        path
    }

    #[test]
    fn decode_png_roundtrip_preserves_pixels() {
        let source = gradient_rgb(64, 32);
        let path = temp_png("roundtrip.png", &source);
        let decoded = decode_file(&path).expect("decode png");
        assert_eq!([decoded.width, decoded.height], [64, 32]);
        assert_eq!(decoded.pixels.len(), 64 * 32 * 4);
        assert_eq!(decoded.pixels[0..4], [0, 0, 128, 255]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn image_dimensions_reads_header_only() {
        let path = temp_png("dimensions.png", &solid_rgba(40, 25, [10, 20, 30, 255]));
        assert_eq!(image_dimensions(&path).expect("dimensions"), [40, 25]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn thumbnail_keeps_aspect_and_fits_target_edge() {
        let source = solid_rgba(1000, 500, [200, 100, 50, 255]);
        let thumb = thumbnail(&source, 256);
        assert_eq!(thumb.width, 256);
        assert_eq!(thumb.height, 128);
        assert_eq!(thumb.pixels.len(), 256 * 128 * 4);
        assert_eq!(&thumb.pixels[0..4], &[200, 100, 50, 255]);
    }

    #[test]
    fn thumbnail_never_upscales_small_images() {
        let source = solid_rgba(32, 16, [1, 2, 3, 255]);
        let thumb = thumbnail(&source, 512);
        assert_eq!([thumb.width, thumb.height], [32, 16]);
        assert_eq!(thumb, source);
    }

    #[test]
    fn decode_thumbnail_from_file_matches_thumbnail_of_full_decode() {
        let source = gradient_rgb(300, 150);
        let path = temp_png("thumb.png", &source);
        let from_file = decode_thumbnail(&path, 128).expect("thumbnail from file");
        let expected = thumbnail(&source, 128);
        assert_eq!(from_file.width, 128);
        assert_eq!(from_file.height, 64);
        assert_eq!(from_file.pixels.len(), expected.pixels.len());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn crop_region_extracts_exact_tile_pixels() {
        // 4x2 图像：每个像素的 R 通道编码 x 坐标，G 通道编码 y 坐标。
        let mut pixels = Vec::new();
        for y in 0..2u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x, y, 0, 255]);
            }
        }
        let image = DecodedImage {
            width: 4,
            height: 2,
            pixels,
        };
        let tile = crop_region(&image, [2, 1, 2, 1]).expect("crop");
        assert_eq!([tile.width, tile.height], [2, 1]);
        assert_eq!(tile.pixels, vec![2, 1, 0, 255, 3, 1, 0, 255]);
    }

    #[test]
    fn crop_region_clamps_to_image_bounds() {
        let image = solid_rgba(10, 10, [7, 7, 7, 255]);
        let tile = crop_region(&image, [8, 8, 512, 512]).expect("crop clamped");
        assert_eq!([tile.width, tile.height], [2, 2]);
    }

    #[test]
    fn crop_region_rejects_empty_or_out_of_bounds_rects() {
        let image = solid_rgba(10, 10, [7, 7, 7, 255]);
        assert!(crop_region(&image, [0, 0, 0, 10]).is_err());
        assert!(crop_region(&image, [10, 0, 5, 5]).is_err());
    }

    #[test]
    fn fit_within_limits_long_edge() {
        let image = solid_rgba(1000, 250, [0, 0, 0, 255]);
        let fitted = fit_within(&image, 200);
        assert_eq!([fitted.width, fitted.height], [200, 50]);
        assert_eq!(fit_within(&image, 4096), image);
    }

    #[test]
    fn decode_rejects_garbage_bytes() {
        let err = decode_bytes(b"not an image at all").expect_err("garbage must fail");
        assert!(matches!(err, DecodeError::Unsupported(_)));
    }

    #[test]
    fn decode_jpeg_uses_zune_and_returns_rgba() {
        // 1x1 的最小合法 JPEG 数据由 image crate 编码，确保 zune-jpeg 路径可解码。
        let rgb = RgbImage::from_pixel(8, 8, image::Rgb([220, 30, 30]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(rgb)
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Jpeg)
            .expect("encode jpeg");
        let decoded = decode_bytes(&bytes).expect("decode jpeg");
        assert_eq!([decoded.width, decoded.height], [8, 8]);
        assert_eq!(decoded.pixels.len(), 8 * 8 * 4);
        let px = &decoded.pixels[0..4];
        assert!(
            px[0] > 180 && px[1] < 80 && px[2] < 80,
            "unexpected pixel {px:?}"
        );
        assert_eq!(px[3], 255);
    }
}
