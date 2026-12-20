//! 实时曝光（EV）/ Gamma / 色调映射：与 `refcanvas-color` 共用同一套数学定义。
//!
//! WGSL 侧的 `apply_tonemap` / `apply_gamma` 与这里的 [`ExposureSettings::apply`]
//! 逐式对应（见 `shaders.rs`）。

pub use refcanvas_color::tonemap::{
    ExposureSettings, ToneMapMode, aces_filmic, apply_gamma, reinhard,
};
