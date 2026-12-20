//! HDR 图像解码：纯 Rust OpenEXR（`exr`）与 Radiance `.hdr`。
//!
//! 输出统一为 **RGBA f32 线性像素**（永不夹紧到 `[0, 1]`），并提供
//! [`HdrImage::to_rgba16f_bytes`] 转成与冻结契约 `DecodedImageReady::pixels`
//! 一致的 RGBA16F 线性字节流（半精度小端，4 通道）。

use std::path::Path;

use exr::prelude::{ReadChannels as _, ReadLayers as _};
use image::ImageFormat;
use thiserror::Error;

use crate::decode::DecodedImage;

/// HDR 解码错误。
#[derive(Debug, Error)]
pub enum HdrDecodeError {
    /// 读取文件失败。
    #[error("failed to read `{path}`: {source}")]
    Io {
        /// 文件路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// OpenEXR 解码失败。
    #[error("failed to decode OpenEXR: {0}")]
    Exr(String),
    /// Radiance HDR 解码失败。
    #[error("failed to decode Radiance HDR: {0}")]
    Radiance(String),
    /// 图像尺寸非法。
    #[error("invalid HDR image dimensions {0}x{1}")]
    InvalidDimensions(u32, u32),
    /// 像素缓冲区长度与尺寸不符。
    #[error("pixel buffer holds {actual} floats but {width}x{height} RGBA needs {expected}")]
    BufferSize {
        /// 宽。
        width: u32,
        /// 高。
        height: u32,
        /// 期望 float 数。
        expected: usize,
        /// 实际 float 数。
        actual: usize,
    },
}

/// 线性 HDR 图像（RGBA f32，行主序）。
#[derive(Debug, Clone, PartialEq)]
pub struct HdrImage {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// `width * height * 4` 个 f32 线性分量。
    pub pixels: Vec<f32>,
}

impl HdrImage {
    /// 构造并校验长度。
    pub fn new(width: u32, height: u32, pixels: Vec<f32>) -> Result<Self, HdrDecodeError> {
        if width == 0 || height == 0 {
            return Err(HdrDecodeError::InvalidDimensions(width, height));
        }
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(HdrDecodeError::BufferSize {
                width,
                height,
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// 像素总数。
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// RGB 通道最大值（用于判断是否含 `> 1.0` 的高光）。
    pub fn max_rgb(&self) -> f32 {
        self.pixels
            .chunks_exact(4)
            .map(|px| px[0].max(px[1]).max(px[2]))
            .fold(0.0_f32, f32::max)
    }

    /// 是否包含超出 SDR 白点（`> 1.0`）的高光。
    pub fn has_overbright(&self) -> bool {
        self.max_rgb() > 1.0
    }

    /// 转成 RGBA16F 线性字节流（8 字节/像素，小端 f16 × 4）。
    pub fn to_rgba16f_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 2);
        for value in &self.pixels {
            out.extend_from_slice(&f32_to_f16_bits(*value).to_le_bytes());
        }
        out
    }

    /// 曝光 + 简单 ACES 色调映射后转 RGBA8（供缩略图 / 抽屉卡片使用）。
    pub fn to_rgba8_tonemapped(&self, exposure_ev: f32) -> DecodedImage {
        let scale = 2.0_f32.powf(exposure_ev);
        let mut pixels = Vec::with_capacity(self.pixel_count() * 4);
        for px in self.pixels.chunks_exact(4) {
            for value in &px[..3] {
                let x = (*value * scale).max(0.0);
                let mapped = (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14);
                let encoded = crate::hdr_decode::linear_to_srgb8(mapped.clamp(0.0, 1.0));
                pixels.push(encoded);
            }
            pixels.push((px[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
        DecodedImage {
            width: self.width,
            height: self.height,
            pixels,
        }
    }
}

fn linear_to_srgb8(value: f32) -> u8 {
    let encoded = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// f32 -> IEEE-754 半精度位模式（溢出为 Inf，下溢为 0，截断尾数）。
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x007F_FFFF;
    if exponent == 0xFF {
        // Inf / NaN
        let payload = if mantissa != 0 { 0x0200 } else { 0 };
        return sign | 0x7C00 | payload;
    }
    let half_exp = exponent - 127 + 15;
    if half_exp >= 0x1F {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let mantissa = mantissa | 0x0080_0000;
        let shift = (14 - half_exp) as u32;
        return sign | ((mantissa >> shift) as u16);
    }
    sign | ((half_exp as u16) << 10) | ((mantissa >> 13) as u16)
}

/// IEEE-754 半精度位模式 -> f32。
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits as u32) & 0x8000) << 16;
    let exponent = ((bits >> 10) & 0x1F) as u32;
    let mantissa = (bits & 0x03FF) as u32;
    let out = match exponent {
        0 => {
            if mantissa == 0 {
                sign
            } else {
                // 次正规数：把最高位规整到 2^-14。
                let mut e = 127 - 15 + 1;
                let mut m = mantissa;
                while m & 0x0400 == 0 {
                    m <<= 1;
                    e -= 1;
                }
                sign | (e << 23) | ((m & 0x03FF) << 13)
            }
        }
        0x1F => sign | 0x7F80_0000 | (mantissa << 13),
        _ => sign | ((exponent + 127 - 15) << 23) | (mantissa << 13),
    };
    f32::from_bits(out)
}

/// 是否为 HDR 扩展名（`.exr` / `.hdr`）。
pub fn is_hdr_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            lower == "exr" || lower == "hdr" || lower == "pic"
        })
        .unwrap_or(false)
}

/// 只读取 EXR 头部得到原始尺寸。
pub fn exr_dimensions(path: &Path) -> Result<[u32; 2], HdrDecodeError> {
    let file = std::fs::File::open(path).map_err(|source| HdrDecodeError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let meta = exr::meta::MetaData::read_from_buffered(std::io::BufReader::new(file), false)
        .map_err(|err| HdrDecodeError::Exr(err.to_string()))?;
    let size = meta
        .headers
        .first()
        .map(|header| header.layer_size)
        .ok_or_else(|| HdrDecodeError::Exr("EXR file has no header".to_string()))?;
    Ok([size.width() as u32, size.height() as u32])
}

/// 解码 OpenEXR 文件（提取第一个 RGBA 图层，缺通道自动补 0 / alpha=1）。
pub fn decode_exr_file(path: &Path) -> Result<HdrImage, HdrDecodeError> {
    let image = exr::prelude::read_first_rgba_layer_from_file::<f32, f32, f32, f32, _, _, _>(
        path,
        |resolution, _channels| {
            (
                vec![0.0_f32; resolution.width() * resolution.height() * 4],
                resolution,
            )
        },
        set_exr_pixel,
    )
    .map_err(|err| HdrDecodeError::Exr(err.to_string()))?;
    let (pixels, resolution) = image.layer_data.channel_data.pixels;
    HdrImage::new(
        resolution.width() as u32,
        resolution.height() as u32,
        pixels,
    )
}

/// 从内存字节解码 OpenEXR。
pub fn decode_exr_bytes(bytes: &[u8]) -> Result<HdrImage, HdrDecodeError> {
    let image = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels::<f32, f32, f32, f32, _, _, _>(
            |resolution, _channels| {
                (
                    vec![0.0_f32; resolution.width() * resolution.height() * 4],
                    resolution,
                )
            },
            set_exr_pixel,
        )
        .first_valid_layer()
        .all_attributes()
        .from_buffered(std::io::Cursor::new(bytes))
        .map_err(|err| HdrDecodeError::Exr(err.to_string()))?;
    let (pixels, resolution) = image.layer_data.channel_data.pixels;
    HdrImage::new(
        resolution.width() as u32,
        resolution.height() as u32,
        pixels,
    )
}

fn set_exr_pixel(
    (pixels, resolution): &mut (Vec<f32>, exr::math::Vec2<usize>),
    position: exr::math::Vec2<usize>,
    (r, g, b, a): (f32, f32, f32, f32),
) {
    let index = (position.y() * resolution.width() + position.x()) * 4;
    if index + 3 < pixels.len() {
        pixels[index] = r;
        pixels[index + 1] = g;
        pixels[index + 2] = b;
        pixels[index + 3] = a;
    }
}

/// 解码 Radiance `.hdr` 文件（`image` crate 的 HDR 解码器）。
pub fn decode_radiance_hdr_file(path: &Path) -> Result<HdrImage, HdrDecodeError> {
    let bytes = std::fs::read(path).map_err(|source| HdrDecodeError::Io {
        path: path.display().to_string(),
        source,
    })?;
    decode_radiance_hdr_bytes(&bytes)
}

/// 从内存字节解码 Radiance `.hdr`。
pub fn decode_radiance_hdr_bytes(bytes: &[u8]) -> Result<HdrImage, HdrDecodeError> {
    let dynamic = image::load_from_memory_with_format(bytes, ImageFormat::Hdr)
        .map_err(|err| HdrDecodeError::Radiance(err.to_string()))?;
    let rgba = dynamic.to_rgba32f();
    let (width, height) = rgba.dimensions();
    HdrImage::new(width, height, rgba.into_raw())
}

/// 按扩展名分派解码（`.exr` -> OpenEXR，`.hdr`/`.pic` -> Radiance，其余按内容嗅探）。
pub fn decode_hdr_file(path: &Path) -> Result<HdrImage, HdrDecodeError> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "exr" => decode_exr_file(path),
        "hdr" | "pic" => decode_radiance_hdr_file(path),
        _ => {
            let bytes = std::fs::read(path).map_err(|source| HdrDecodeError::Io {
                path: path.display().to_string(),
                source,
            })?;
            decode_exr_bytes(&bytes).or_else(|_| decode_radiance_hdr_bytes(&bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("refcanvas-media-hdr-tests");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(name)
    }

    #[test]
    fn f16_roundtrip_keeps_representable_values() {
        for value in [0.0_f32, 0.5, 1.0, 2.0, 4.0, 10.0, 0.25, -3.5, 1024.0] {
            let bits = f32_to_f16_bits(value);
            let back = f16_bits_to_f32(bits);
            assert!(
                (back - value).abs() <= value.abs() * 1.0e-3 + 1.0e-6,
                "{value} -> {bits:#06x} -> {back}"
            );
        }
        assert_eq!(f32_to_f16_bits(1.0), 0x3C00);
        assert_eq!(f32_to_f16_bits(4.0), 0x4400);
        assert_eq!(f16_bits_to_f32(0x3C00), 1.0);
        // 溢出为 Inf，极小数下溢为 0。
        assert_eq!(f32_to_f16_bits(1.0e6), 0x7C00);
        assert_eq!(f32_to_f16_bits(1.0e-9), 0x0000);
        // 次正规数（最小半精度 = 2^-24）。
        assert!((f16_bits_to_f32(0x0001) - 5.960_464_5e-8).abs() < 1.0e-12);
    }

    #[test]
    fn hdr_image_validates_and_reports_overbright() {
        let image = HdrImage::new(2, 1, vec![4.0, 0.5, 0.25, 1.0, 0.1, 0.2, 0.3, 1.0])
            .expect("valid hdr image");
        assert_eq!(image.pixel_count(), 2);
        assert!((image.max_rgb() - 4.0).abs() < f32::EPSILON);
        assert!(image.has_overbright());

        let bytes = image.to_rgba16f_bytes();
        assert_eq!(bytes.len(), 2 * 8);
        let first = u16::from_le_bytes([bytes[0], bytes[1]]);
        assert_eq!(f16_bits_to_f32(first), 4.0);

        assert!(matches!(
            HdrImage::new(2, 1, vec![0.0; 4]),
            Err(HdrDecodeError::BufferSize { expected: 8, .. })
        ));
        assert!(matches!(
            HdrImage::new(0, 1, vec![]),
            Err(HdrDecodeError::InvalidDimensions(0, 1))
        ));
    }

    #[test]
    fn tonemapped_rgba8_clamps_and_encodes() {
        let image = HdrImage::new(1, 2, vec![0.0, 0.0, 0.0, 1.0, 64.0, 64.0, 64.0, 1.0])
            .expect("hdr image");
        let decoded = image.to_rgba8_tonemapped(0.0);
        assert_eq!([decoded.width, decoded.height], [1, 2]);
        assert_eq!(&decoded.pixels[0..4], &[0, 0, 0, 255]);
        assert!(decoded.pixels[4] > 240, "高光应映射到接近白色");
    }

    #[test]
    fn exr_roundtrip_keeps_values_above_one() {
        let path = temp_path("overbright.exr");
        let width = 4_usize;
        let height = 3_usize;
        // 写入一张含 4.0 / 12.0 高光的 EXR（f32 通道）。
        let write = exr::image::write::write_rgba_file(&path, width, height, |x, y| {
            let r = 4.0_f32 + x as f32;
            let g = 0.5_f32 + y as f32 * 0.25;
            let b = 12.0_f32;
            (r, g, b, 1.0_f32)
        });
        write.expect("write exr sample");

        let image = decode_exr_file(&path).expect("decode exr");
        assert_eq!([image.width, image.height], [4, 3]);
        assert_eq!(image.pixels.len(), 4 * 3 * 4);
        assert!(
            image.max_rgb() > 1.0 && image.max_rgb() >= 12.0 - 1.0e-3,
            "max = {}",
            image.max_rgb()
        );
        assert!(
            (image.pixels[0] - 4.0).abs() < 1.0e-3,
            "pixel0 = {}",
            image.pixels[0]
        );
        assert!(
            (image.pixels[2] - 12.0).abs() < 1.0e-3,
            "pixel2 = {}",
            image.pixels[2]
        );
        assert!((image.pixels[3] - 1.0).abs() < 1.0e-3);

        // 同一文件走内存字节解码结果一致。
        let bytes = std::fs::read(&path).expect("read exr");
        let from_bytes = decode_exr_bytes(&bytes).expect("decode exr bytes");
        assert_eq!(from_bytes.width, image.width);
        assert_eq!(from_bytes.height, image.height);
        assert!((from_bytes.pixels[2] - 12.0).abs() < 1.0e-3);

        // 头部探测尺寸与解码一致。
        assert_eq!(exr_dimensions(&path).expect("exr dimensions"), [4, 3]);
        assert!(is_hdr_extension(&path));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn radiance_hdr_roundtrip_keeps_overbright_values() {
        let path = temp_path("sample.hdr");
        let width = 2_usize;
        let height = 2_usize;
        let pixels: Vec<image::Rgb<f32>> = vec![
            image::Rgb([4.0, 0.5, 0.25]),
            image::Rgb([0.125, 2.0, 1.0]),
            image::Rgb([0.0, 0.0, 0.0]),
            image::Rgb([8.0, 8.0, 8.0]),
        ];
        let mut encoded = Vec::new();
        let encoder = image::codecs::hdr::HdrEncoder::new(&mut encoded);
        encoder.encode(&pixels, width, height).expect("encode hdr");
        std::fs::write(&path, &encoded).expect("write hdr");

        let image = decode_hdr_file(&path).expect("decode hdr");
        assert_eq!([image.width, image.height], [2, 2]);
        assert!(image.has_overbright());
        // RGBE 只有 8 位尾数，允许 ~1% 相对误差。
        assert!((image.pixels[0] - 4.0).abs() < 0.1, "{}", image.pixels[0]);
        assert!(
            (image.pixels[4] - 0.125).abs() < 0.01,
            "{}",
            image.pixels[4]
        );
        assert!((image.pixels[12] - 8.0).abs() < 0.2, "{}", image.pixels[12]);
        assert!((image.pixels[3] - 1.0).abs() < 1.0e-6);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn radiance_decode_rejects_garbage() {
        let err = decode_radiance_hdr_bytes(b"definitely not a radiance file")
            .expect_err("garbage must fail");
        assert!(matches!(err, HdrDecodeError::Radiance(_)));
    }
}
