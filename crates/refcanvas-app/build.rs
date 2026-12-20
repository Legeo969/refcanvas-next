//! RefCanvas Next 构建脚本（零外部工具、零外部依赖）。
//!
//! 在 Windows MSVC 目标下，用纯 Rust 渲染 `16×16` / `32×32` / `48×48` / `256×256`
//! 四档品牌图标，编码为 PNG 并打包成标准 32-bit Win32 `.res` 资源文件，
//! 仅通过 `cargo:rustc-link-arg-bin=refcanvas-next=...` 链接到主可执行文件。

use std::env;
use std::fs;
use std::path::PathBuf;

const ICON_SIZES: [u32; 4] = [16, 32, 48, 256];
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let out_dir = match env::var_os("OUT_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => panic!("OUT_DIR environment variable is missing"),
    };

    let frames: Vec<(u32, Vec<u8>)> = ICON_SIZES
        .iter()
        .map(|&size| {
            let rgba = render_brand_icon_rgba(size);
            let png = encode_png_rgba(size, size, &rgba);
            (size, png)
        })
        .collect();

    let res_bytes = build_icon_res(&frames);
    let res_path = out_dir.join("refcanvas-icon.res");
    fs::write(&res_path, res_bytes).expect("failed to write refcanvas-icon.res");

    println!(
        "cargo:rustc-link-arg-bin=refcanvas-next={}",
        res_path.display()
    );
}

// -----------------------------------------------------------------------------
// Win32 32-bit `.res` 打包（RT_ICON + RT_GROUP_ICON，PNG-in-RT_ICON）
// -----------------------------------------------------------------------------

fn build_icon_res(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(frames.iter().map(|(_, p)| p.len() + 64).sum::<usize>() + 160);

    // 1) 标准 32 字节空资源头（RES magic header）
    push_res_header(&mut out, 0, 0, 0, 0, 0);

    // 2) 四档 RT_ICON（ID 1..=4）
    for (idx, (_, png)) in frames.iter().enumerate() {
        let id = (idx + 1) as u16;
        push_res_header(&mut out, png.len() as u32, RT_ICON, id, 0x1030, 0);
        out.extend_from_slice(png);
        align_to_4(&mut out);
    }

    // 3) RT_GROUP_ICON（ID 1）
    let mut group = Vec::with_capacity(6 + frames.len() * 14);
    group.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (Icon)
    group.extend_from_slice(&(frames.len() as u16).to_le_bytes()); // idCount
    for (idx, (size, png)) in frames.iter().enumerate() {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        group.push(dim); // bWidth
        group.push(dim); // bHeight
        group.push(0); // bColorCount
        group.push(0); // bReserved
        group.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group.extend_from_slice(&(png.len() as u32).to_le_bytes()); // dwBytesInRes
        group.extend_from_slice(&((idx + 1) as u16).to_le_bytes()); // nId
    }

    push_res_header(&mut out, group.len() as u32, RT_GROUP_ICON, 1, 0x1030, 0);
    out.extend_from_slice(&group);
    align_to_4(&mut out);

    out
}

fn push_res_header(
    out: &mut Vec<u8>,
    data_size: u32,
    res_type: u16,
    res_name: u16,
    memory_flags: u16,
    language_id: u16,
) {
    out.extend_from_slice(&data_size.to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // TYPE ordinal marker
    out.extend_from_slice(&res_type.to_le_bytes()); // TYPE
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // NAME ordinal marker
    out.extend_from_slice(&res_name.to_le_bytes()); // NAME
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&memory_flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&language_id.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
}

#[inline]
fn align_to_4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

// -----------------------------------------------------------------------------
// 极简纯 Rust PNG 编码器（store-block zlib/DEFLATE + CRC32 + Adler32）
// -----------------------------------------------------------------------------

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * (height as usize));
    for row in 0..(height as usize) {
        raw.push(0); // filter type 0 (None)
        let start = row * stride;
        raw.extend_from_slice(&rgba[start..start + stride]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let is_last = i + 1 == chunks.len();
        zlib.push(if is_last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 96);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // RGBA8, deflate, filter 0, no interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, chunk_type);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

// -----------------------------------------------------------------------------
// 与 `src/app_icon.rs` 保持 100% 一致的 SDF 品牌图标渲染器
// -----------------------------------------------------------------------------

fn render_brand_icon_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size as usize) * (size as usize) * 4];
    let samples: u32 = if size <= 64 { 4 } else { 2 };
    let inv_samples = 1.0 / (samples as f32);
    let inv_sample_count = 1.0 / ((samples * samples) as f32);
    let inv_size = 1.0 / (size as f32);
    let px_norm = 2.0 * inv_size;

    for y in 0..size {
        for x in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..samples {
                let ny = (y as f32 + (sy as f32 + 0.5) * inv_samples) * inv_size * 2.0 - 1.0;
                for sx in 0..samples {
                    let nx = (x as f32 + (sx as f32 + 0.5) * inv_samples) * inv_size * 2.0 - 1.0;
                    let [r, g, b, a] = shade_sample(nx, ny, px_norm);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let out_a = (acc_a * inv_sample_count).clamp(0.0, 1.0);
            let idx = ((y as usize) * (size as usize) + (x as usize)) * 4;
            if out_a > 1e-5 {
                let inv_a = 1.0 / acc_a;
                rgba[idx] = to_u8(acc_r * inv_a);
                rgba[idx + 1] = to_u8(acc_g * inv_a);
                rgba[idx + 2] = to_u8(acc_b * inv_a);
                rgba[idx + 3] = to_u8(out_a);
            }
        }
    }

    rgba
}

fn shade_sample(x: f32, y: f32, px: f32) -> [f32; 4] {
    let d_outer = sd_rounded_box(x, y, 0.88, 0.42);
    let aa = (px * 0.52).max(1e-4);
    let outer_alpha = smooth_cov(d_outer, aa);
    if outer_alpha <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    let border_w = 0.022_f32.max(px * 0.80);
    let d_inner = d_outer + border_w;
    let inner_cov = smooth_cov(d_inner, aa);

    let t = ((y + 0.88) / 1.76).clamp(0.0, 1.0);
    let mut r = lerp(56.0 / 255.0, 26.0 / 255.0, t);
    let mut g = lerp(227.0 / 255.0, 178.0 / 255.0, t);
    let mut b = lerp(143.0 / 255.0, 105.0 / 255.0, t);

    let rad_dx = x * 0.82;
    let rad_dy = (y + 0.42) * 0.90;
    let rad = (1.0 - (rad_dx * rad_dx + rad_dy * rad_dy) / 1.20).clamp(0.0, 1.0);
    let rad_glow = rad * rad * 0.16;
    r = (r + rad_glow * 0.65).min(1.0);
    g = (g + rad_glow * 0.95).min(1.0);
    b = (b + rad_glow * 0.72).min(1.0);

    let bot_shade = ((y - 0.30) / 0.58).clamp(0.0, 1.0);
    let bot_dark = bot_shade * bot_shade * 0.18;
    r *= 1.0 - bot_dark * 1.15;
    g *= 1.0 - bot_dark * 0.85;
    b *= 1.0 - bot_dark * 1.0;

    let spec_w = 0.018_f32.max(px * 0.85);
    let spec_center = -(border_w + spec_w * 0.65);
    let rim_band = (d_outer - spec_center).abs();
    let top_mask = ((-y - 0.55) / 0.30).clamp(0.0, 1.0);
    let x_fade = (1.0 - (x.abs() / 0.80).powf(2.6)).clamp(0.0, 1.0);
    let spec = smooth_cov(rim_band - spec_w * 0.55, aa) * top_mask * x_fade * 0.52;
    r = lerp(r, 1.0, spec);
    g = lerp(g, 1.0, spec);
    b = lerp(b, 1.0, spec);

    r = lerp(12.0 / 255.0, r, inner_cov);
    g = lerp(34.0 / 255.0, g, inner_cov);
    b = lerp(24.0 / 255.0, b, inner_cov);

    let d_r = sd_letter_r(x, y);
    let r_cov = smooth_cov(d_r, aa);
    r = lerp(r, 8.0 / 255.0, r_cov);
    g = lerp(g, 22.0 / 255.0, r_cov);
    b = lerp(b, 15.0 / 255.0, r_cov);

    [r, g, b, outer_alpha]
}

fn sd_rounded_box(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half - radius);
    let qy = y.abs() - (half - radius);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-8 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt() - radius
}

fn sd_right_semicircle(px: f32, py: f32, cx: f32, cy: f32, arc_r: f32, stroke_r: f32) -> f32 {
    let dist = if px >= cx {
        let dx = px - cx;
        let dy = py - cy;
        ((dx * dx + dy * dy).sqrt() - arc_r).abs()
    } else {
        let dx = px - cx;
        let d_top = (dx * dx + (py - (cy - arc_r)).powi(2)).sqrt();
        let d_bot = (dx * dx + (py - (cy + arc_r)).powi(2)).sqrt();
        d_top.min(d_bot)
    };
    dist - stroke_r
}

fn sd_letter_r(x: f32, y: f32) -> f32 {
    let x_left = -0.275_f32;
    let y_top = -0.395_f32;
    let y_mid = 0.025_f32;
    let y_bot = 0.395_f32;
    let cx = 0.065_f32;
    let cy = (y_top + y_mid) * 0.5;
    let arc_r = (y_mid - y_top) * 0.5;
    let stroke_r = 0.090_f32;

    let d_stem = sd_segment(x, y, x_left, y_top, x_left, y_bot, stroke_r);
    let d_top = sd_segment(x, y, x_left, y_top, cx, y_top, stroke_r);
    let d_mid = sd_segment(x, y, x_left, y_mid, cx, y_mid, stroke_r);
    let d_arc = sd_right_semicircle(x, y, cx, cy, arc_r, stroke_r);
    let d_leg = sd_segment(x, y, 0.015, y_mid + 0.010, 0.275, y_bot, stroke_r);

    d_stem.min(d_top).min(d_mid).min(d_arc).min(d_leg)
}

#[inline]
fn smooth_cov(dist: f32, aa: f32) -> f32 {
    let t = (0.5 - dist / (2.0 * aa)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
