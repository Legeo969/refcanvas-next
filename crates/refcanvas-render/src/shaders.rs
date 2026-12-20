//! 2D 实例化 Quad 着色器（WGSL）。
//!
//! 每个实例对应一个白板条目（或超大图的一个分块），顶点着色器按
//! 「单位 Quad -> 世界坐标（位置/旋转/缩放）-> 屏幕坐标（相机 pan/zoom）」变换，
//! 片元着色器负责：
//! - SDR 源：sRGB 采样已线性化 -> 3D LUT 仿色（在 gamma 编码域查表）-> 乘 `sdr_white_level`；
//! - HDR 源：线性高亮直通，按 EV 曝光 + 色调映射（Linear / ACES / Reinhard）+ Gamma；
//! - 分屏：`split_x` 左侧显示原图、右侧显示 LUT 效果。
//!
//! **HDR 零截断**：当 `hdr_output > 0.5`（scRGB 交换链）时不对结果做 `[0, 1]` 夹紧。

pub const QUAD_SHADER_WGSL: &str = r#"
struct Globals {
    // 视口尺寸（物理像素）  @0
    viewport: vec2<f32>,
    // 相机缩放倍率（世界 -> 物理像素）  @8
    zoom: f32,
    _pad0: f32, // @12
    // 视口中心对应的世界坐标  @16
    pan: vec2<f32>,
    _pad1: f32, // @24
    _pad2: f32, // @28
    // SDR 内容白点倍率（sdr_white_nits / 80）  @32
    sdr_white_level: f32,
    // 曝光倍率 2^EV  @36
    exposure_scale: f32,
    // 显示 Gamma  @40
    gamma: f32,
    // 色调映射模式：0 线性 / 1 ACES / 2 Reinhard  @44
    tonemap_mode: f32,
    // 1.0 = scRGB 线性输出（不夹紧）  @48
    hdr_output: f32,
    // 3D LUT 边长  @52
    lut_size: f32,
    // > 0.5 时启用画布全局灰度查看（Rec.709 线性亮度）  @56
    grayscale: f32,
    // > 0.5 时显示画布背景世界点阵  @60
    show_grid_dots: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var tex_sampler: sampler;

@group(1) @binding(0) var lut_tex: texture_3d<f32>;
@group(1) @binding(1) var lut_sampler: sampler;

struct QuadInstance {
    @location(0) position: vec2<f32>,
    @location(1) rotation: f32,
    @location(2) scale: vec2<f32>,
    @location(3) crop_uv: vec4<f32>,
    @location(4) tex_size: vec2<f32>,
    @location(5) opacity: f32,
    // 仿色强度 0..1
    @location(6) lut_strength: f32,
    // 分屏线（物理像素 x），< 0 表示不分屏
    @location(7) split_x: f32,
    // 1.0 = 启用 LUT
    @location(8) lut_enabled: f32,
    // 1.0 = 纹理是 RGBA16F 线性 HDR 数据
    @location(9) hdr_source: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) opacity: f32,
    @location(2) @interpolate(flat) lut_strength: f32,
    @location(3) @interpolate(flat) split_x: f32,
    @location(4) @interpolate(flat) lut_enabled: f32,
    @location(5) @interpolate(flat) hdr_source: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: QuadInstance) -> VsOut {
    // 单位 Quad 的两个三角形（左上/右上/左下/右下）
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-0.5, -0.5),
        vec2<f32>(0.5, -0.5),
        vec2<f32>(-0.5, 0.5),
        vec2<f32>(0.5, -0.5),
        vec2<f32>(0.5, 0.5),
        vec2<f32>(-0.5, 0.5),
    );
    let corner = corners[vid];
    // corners 已是 [-0.5, +0.5]，乘以完整世界尺寸即得精确的 [-W/2, +W/2]，与选中框及拾取 100% 像素对齐。
    let full = inst.tex_size * inst.scale;
    let local = vec2<f32>(corner.x * full.x, corner.y * full.y);
    let c = cos(inst.rotation);
    let s = sin(inst.rotation);
    let rotated = vec2<f32>(local.x * c - local.y * s, local.x * s + local.y * c);
    let world = inst.position + rotated;

    let screen = (world - globals.pan) * globals.zoom + globals.viewport * 0.5;
    // 屏幕坐标 y 向下，NDC y 向上
    let ndc = vec2<f32>(screen.x / globals.viewport.x * 2.0 - 1.0, 1.0 - screen.y / globals.viewport.y * 2.0);

    var out: VsOut;
    out.clip = vec4<f32>(ndc, 0.0, 1.0);
    let u = mix(inst.crop_uv.x, inst.crop_uv.z, corner.x + 0.5);
    let v = mix(inst.crop_uv.y, inst.crop_uv.w, corner.y + 0.5);
    out.uv = vec2<f32>(u, v);
    out.opacity = inst.opacity;
    out.lut_strength = inst.lut_strength;
    out.split_x = inst.split_x;
    out.lut_enabled = inst.lut_enabled;
    out.hdr_source = inst.hdr_source;
    return out;
}

// 0-1 linear from 0-1 sRGB gamma
fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

// 0-1 sRGB gamma from 0-1 linear
fn gamma_from_linear_rgb(rgb: vec3<f32>) -> vec3<f32> {
    let cutoff = rgb < vec3<f32>(0.0031308);
    let lower = rgb * vec3<f32>(12.92);
    let higher = vec3<f32>(1.055) * pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(higher, lower, cutoff);
}

fn aces_filmic(rgb: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return max((rgb * (a * rgb + vec3<f32>(b))) / (rgb * (c * rgb + vec3<f32>(d)) + vec3<f32>(e)), vec3<f32>(0.0));
}

fn reinhard(rgb: vec3<f32>) -> vec3<f32> {
    let x = max(rgb, vec3<f32>(0.0));
    return x / (vec3<f32>(1.0) + x);
}

fn apply_tonemap(rgb: vec3<f32>, mode: f32) -> vec3<f32> {
    if (mode < 0.5) {
        return rgb; // 线性直通
    }
    if (mode < 1.5) {
        return aces_filmic(rgb);
    }
    return reinhard(rgb);
}

fn apply_gamma(rgb: vec3<f32>, gamma: f32) -> vec3<f32> {
    if (gamma <= 0.0 || abs(gamma - 1.0) < 0.0001) {
        return rgb;
    }
    return pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / gamma));
}

// 3D LUT 查表：坐标命中体素中心，由硬件三线性插值完成混合。
fn lut_apply(encoded: vec3<f32>) -> vec3<f32> {
    let size = max(globals.lut_size, 2.0);
    let coord = clamp(encoded, vec3<f32>(0.0), vec3<f32>(1.0)) * ((size - 1.0) / size) + vec3<f32>(0.5 / size);
    return textureSampleLevel(lut_tex, lut_sampler, coord, 0.0).rgb;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(tex, tex_sampler, in.uv);
    var rgb = texel.rgb;

    if (in.hdr_source > 0.5) {
        // HDR/EXR 线性直通：曝光 -> 色调映射 -> （SDR 输出时）Gamma。
        rgb = rgb * globals.exposure_scale;
        rgb = apply_tonemap(rgb, globals.tonemap_mode);
        if (globals.hdr_output < 0.5) {
            rgb = clamp(apply_gamma(rgb, globals.gamma), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    } else {
        // SDR 源：在 sRGB 编码域做 LUT 仿色，再转回线性并按白点倍率抬升。
        let encoded = gamma_from_linear_rgb(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
        let graded = lut_apply(encoded);
        // 分屏线左侧保持原图，右侧显示 LUT 效果。
        var strength = in.lut_strength * in.lut_enabled;
        if (in.split_x >= 0.0 && in.clip.x < in.split_x) {
            strength = 0.0;
        }
        let mixed = mix(encoded, graded, clamp(strength, 0.0, 1.0));
        rgb = linear_from_gamma_rgb(mixed) * globals.sdr_white_level;
        if (globals.hdr_output < 0.5) {
            rgb = clamp(apply_gamma(rgb, globals.gamma), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }
    if (globals.grayscale > 0.5) {
        // Rec.709 线性空间感知亮度（严格保持 HDR 零截断原则，绝不 clamp！）
        let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        rgb = vec3<f32>(luma, luma, luma);
    }
    return vec4<f32>(rgb, texel.a * in.opacity);
}
"#;

/// 棋盘格背景着色器（全屏三角形，世界空间棋盘格随相机平移缩放）。
///
/// 棋盘格属于 SDR 内容：HDR 模式下同样乘以 `sdr_white_level`。
pub const CHECKER_SHADER_WGSL: &str = r#"
struct Globals {
    viewport: vec2<f32>,
    zoom: f32,
    _pad0: f32,
    pan: vec2<f32>,
    _pad1: f32,
    _pad2: f32,
    sdr_white_level: f32,
    exposure_scale: f32,
    gamma: f32,
    tonemap_mode: f32,
    hdr_output: f32,
    lut_size: f32,
    grayscale: f32,
    show_grid_dots: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) screen: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[vid];
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.screen = vec2<f32>((p.x * 0.5 + 0.5) * globals.viewport.x, (0.5 - p.y * 0.5) * globals.viewport.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // RefCanvas 纯净深灰画布（#16181B 线性色）+ 随缩放柔和淡出的极细世界点阵，彻底杜绝棋盘格闪烁与负数取模斜线
    let world = (in.screen - globals.viewport * 0.5) / globals.zoom + globals.pan;
    let spacing = 36.0;
    let local = world - floor(world / spacing) * spacing;
    let dist_world = length(local - vec2<f32>(spacing * 0.5, spacing * 0.5));
    let dist_px = dist_world * globals.zoom;
    let dot_fade = smoothstep(0.35, 0.85, globals.zoom);
    let dot_alpha = (1.0 - smoothstep(0.7, 1.4, dist_px))
        * 0.22
        * dot_fade
        * select(0.0, 1.0, globals.show_grid_dots > 0.5);
    let base_col = vec3<f32>(0.0085, 0.0096, 0.0115);
    let dot_col = vec3<f32>(0.045, 0.052, 0.062);
    let color = mix(base_col, dot_col, dot_alpha) * globals.sdr_white_level;
    if (globals.hdr_output < 0.5) {
        return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
    }
    return vec4<f32>(color, 1.0);
}
"#;

/// egui 离屏合成着色器（M3-T2）：把 sRGB 离屏 UI 结果乘 `sdr_white_level` 后叠加到 scRGB 目标。
pub const COMPOSITE_SHADER_WGSL: &str = r#"
struct CompositeGlobals {
    // SDR 白点倍率  @0
    white_level: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var<uniform> globals: CompositeGlobals;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[vid];
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 离屏纹理为 Rgba8UnormSrgb，采样时硬件已解码为线性；egui 输出为预乘 alpha。
    let color = textureSample(src_tex, src_sampler, in.uv);
    return vec4<f32>(color.rgb * globals.white_level, color.a);
}
"#;
