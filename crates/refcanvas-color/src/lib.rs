//! `refcanvas-color`：参考图仿色拟合、33/65 点 `.cube` LUT 读写与示波器直方图统计。
//!
//! 本 crate 严禁包含磁盘扫描、SQLite、GPU 或 UI 代码（见执行计划书 3.2 节）。
//!
//! 模块划分：
//! - [`space`]：sRGB / 线性 RGB / XYZ / CIELAB / OKLab 转换；
//! - [`tonemap`]：实时曝光（EV）、Gamma 与色调映射（Linear / ACES / Reinhard）；
//! - [`lut`]：3D LUT 体数据（R 最慢、B 最快）与三线性插值；
//! - [`cube`]：Adobe / DaVinci Resolve `.cube` 读写（文件顺序 R 最快）；
//! - [`stats`]：直方图、RGB 波形与矢量示波器采样统计；
//! - [`fit`]：基于 OKLab 统计的参考图仿色拟合（`rayon` 并行）。

pub mod cube;
pub mod fit;
pub mod lut;
pub mod space;
pub mod stats;
pub mod tonemap;

pub use cube::{CubeError, CubeLut, format_cube, parse_cube, read_cube_file, write_cube_file};
pub use fit::{FitError, FitOptions, RgbaImageView, fit_color_match, fit_color_match_rgba8};
pub use lut::{DEFAULT_LUT_SIZE, LutError, LutVolume, MAX_LUT_SIZE, MIN_LUT_SIZE};
pub use space::{
    D65_WHITE, lab_to_linear, lab_to_xyz, linear_rgb_to_xyz, linear_to_lab, linear_to_oklab,
    linear_to_srgb, linear_to_srgb8, oklab_to_linear, oklab_to_srgb, srgb_to_linear, srgb_to_oklab,
    srgb8_to_linear, xyz_to_lab, xyz_to_linear_rgb,
};
pub use stats::{
    HISTOGRAM_BINS, RgbHistogram, Vectorscope, WAVEFORM_ROWS, Waveform, histogram_rgba8,
    mean_linear_luma, vectorscope_rgba8, waveform_rgba8,
};
pub use tonemap::{ExposureSettings, ToneMapMode, aces_filmic, apply_gamma, reinhard};
