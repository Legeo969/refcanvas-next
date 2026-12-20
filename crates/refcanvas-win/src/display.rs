//! DXGI / DisplayConfig 显示器 HDR 与 SDR 白点倍率探测（M3-T1）。
//!
//! - [`query_display_hdr`]：通过 `IDXGIOutput6::GetDesc1` 读取窗口所在显示器的色彩空间
//!   （`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` = HDR10 / `..._G10_NONE_P709` = scRGB）
//!   与峰值亮度，并通过 `DisplayConfigGetDeviceInfo(DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL)`
//!   读取 Windows「SDR 内容亮度」滑块对应的白点倍率（`sdr_white_nits / 80.0`）。
//! - [`DisplayHdrWatcher`]：跨屏移动 / `WM_DISPLAYCHANGE` 时做去重，只在状态变化时
//!   通过回调派发（应用层把它转成 `BackendEvent::DisplayHdrChanged`，本 crate 不依赖
//!   `refcanvas-core`，见执行计划书 3.2 节）。
//!
//! 任何探测失败都退化为 [`DisplayHdrState::default`]（SDR、倍率 1.0），绝不 panic。

use std::fmt;

/// `WM_DISPLAYCHANGE` 消息号（分辨率 / 显示器拓扑 / HDR 状态变化时由系统广播）。
pub const WM_DISPLAYCHANGE: u32 = 0x007E;

/// 显示器 HDR 状态快照（与 `BackendEvent::DisplayHdrChanged` 字段一一对应）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayHdrState {
    /// 显示器是否处于 HDR 模式（ST2084 PQ 或 scRGB 线性输出）。
    pub is_hdr: bool,
    /// Windows「SDR 内容亮度」对应的白点倍率（`sdr_white_nits / 80.0`）。
    pub sdr_white_level_multiplier: f32,
    /// 显示器峰值亮度（nits）。
    pub max_luminance_nits: f32,
}

impl Default for DisplayHdrState {
    fn default() -> Self {
        Self {
            is_hdr: false,
            sdr_white_level_multiplier: 1.0,
            max_luminance_nits: 80.0,
        }
    }
}

impl DisplayHdrState {
    /// 构造并夹紧非法数值（非有限值回退到 SDR 默认值）。
    pub fn new(is_hdr: bool, sdr_white_level_multiplier: f32, max_luminance_nits: f32) -> Self {
        let multiplier = if sdr_white_level_multiplier.is_finite() {
            sdr_white_level_multiplier.clamp(0.5, 20.0)
        } else {
            1.0
        };
        let max_nits = if max_luminance_nits.is_finite() && max_luminance_nits > 0.0 {
            max_luminance_nits
        } else {
            80.0
        };
        Self {
            is_hdr,
            sdr_white_level_multiplier: multiplier,
            max_luminance_nits: max_nits,
        }
    }

    /// SDR 参考白对应的绝对亮度（nits）。
    pub fn sdr_white_nits(&self) -> f32 {
        80.0 * self.sdr_white_level_multiplier
    }
}

/// 把 `DISPLAYCONFIG_SDR_WHITE_LEVEL.SDRWhiteLevel`（单位 1/1000 倍率）换算为倍率。
///
/// Windows 该字段取值 `sdr_white_nits * 1000 / 80`，因此倍率 = `raw / 1000.0`；
/// `0` 表示系统未上报，按 1.0（80 nits）处理。
pub fn sdr_white_multiplier_from_raw(raw: u32) -> f32 {
    if raw == 0 {
        1.0
    } else {
        (raw as f32 / 1000.0).clamp(0.5, 20.0)
    }
}

/// 该窗口消息是否可能改变显示器 HDR / 白点状态。
pub fn is_display_change_message(message: u32) -> bool {
    message == WM_DISPLAYCHANGE
}

/// 显示器探测错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayProbeError {
    /// DXGI 调用失败。
    Dxgi(String),
    /// DisplayConfig 调用失败。
    DisplayConfig(String),
    /// 当前平台不支持。
    Unsupported,
}

impl fmt::Display for DisplayProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dxgi(message) => write!(f, "DXGI probe failed: {message}"),
            Self::DisplayConfig(message) => write!(f, "DisplayConfig probe failed: {message}"),
            Self::Unsupported => write!(f, "display HDR probe is only available on Windows"),
        }
    }
}

impl std::error::Error for DisplayProbeError {}

/// 探测窗口所在显示器的 HDR 状态；失败时返回 SDR 默认值（绝不 panic）。
///
/// `hwnd` 为窗口句柄的整数值，`0` 表示使用主显示器。
pub fn query_display_hdr(hwnd: isize) -> DisplayHdrState {
    query_display_hdr_checked(hwnd).unwrap_or_default()
}

#[cfg(windows)]
mod imp {
    use super::{DisplayHdrState, DisplayProbeError, sdr_white_multiplier_from_raw};

    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_SDR_WHITE_LEVEL,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        DisplayConfigGetDeviceInfo,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6,
    };
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows::core::Interface as _;

    /// 探测窗口所在显示器的 HDR 状态。
    pub fn query_display_hdr_checked(hwnd: isize) -> Result<DisplayHdrState, DisplayProbeError> {
        let monitor = unsafe {
            MonitorFromWindow(
                HWND(hwnd as *mut core::ffi::c_void),
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
            .map_err(|err| DisplayProbeError::Dxgi(err.to_string()))?;

        let mut found: Option<([u16; 32], Option<DXGI_OUTPUT_DESC1>)> = None;
        let mut adapter_index = 0_u32;
        'adapters: loop {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
                break;
            };
            adapter_index += 1;
            let mut output_index = 0_u32;
            loop {
                let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                    break;
                };
                output_index += 1;
                let Ok(desc) = (unsafe { output.GetDesc() }) else {
                    continue;
                };
                if desc.Monitor != monitor {
                    continue;
                }
                let desc1 = output
                    .cast::<IDXGIOutput6>()
                    .ok()
                    .and_then(|output6| unsafe { output6.GetDesc1() }.ok());
                found = Some((desc.DeviceName, desc1));
                break 'adapters;
            }
        }

        let (device_name, desc1) = found.ok_or_else(|| {
            DisplayProbeError::Dxgi("no DXGI output matches the window".to_string())
        })?;
        let desc1 = desc1.ok_or_else(|| {
            DisplayProbeError::Dxgi("IDXGIOutput6::GetDesc1 unavailable".to_string())
        })?;

        let color_space = desc1.ColorSpace;
        let is_hdr = color_space == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            || color_space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;
        let max_nits = desc1.MaxLuminance;
        let multiplier = if is_hdr {
            query_sdr_white_multiplier(&device_name).unwrap_or(1.0)
        } else {
            1.0
        };
        Ok(DisplayHdrState::new(is_hdr, multiplier, max_nits))
    }

    /// 由 GDI 设备名（`\\.\DISPLAY1`）逐级查询 SDR 白点倍率。
    fn query_sdr_white_multiplier(device_name: &[u16; 32]) -> Option<f32> {
        unsafe {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.viewGdiDeviceName = *device_name;
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                return None;
            }

            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = source.header.adapterId;
            target.header.id = source.header.id;
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                return None;
            }

            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            white.header.size = std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
            white.header.adapterId = target.header.adapterId;
            white.header.id = target.header.id;
            if DisplayConfigGetDeviceInfo(&mut white.header) != 0 {
                return None;
            }
            Some(sdr_white_multiplier_from_raw(white.SDRWhiteLevel))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{DisplayHdrState, DisplayProbeError};

    /// 非 Windows 平台不支持 DXGI / DisplayConfig。
    pub fn query_display_hdr_checked(_hwnd: isize) -> Result<DisplayHdrState, DisplayProbeError> {
        Err(DisplayProbeError::Unsupported)
    }
}

pub use imp::query_display_hdr_checked;

/// 显示器 HDR 状态监视器：跨屏移动 / `WM_DISPLAYCHANGE` 时去重并派发变化。
#[derive(Debug, Default)]
pub struct DisplayHdrWatcher {
    last: Option<DisplayHdrState>,
}

impl DisplayHdrWatcher {
    /// 创建监视器（尚未探测过任何显示器）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 上一次已派发的状态。
    pub fn current(&self) -> Option<DisplayHdrState> {
        self.last
    }

    /// 重新探测并在状态变化时返回新值。
    pub fn poll(&mut self, hwnd: isize) -> Option<DisplayHdrState> {
        self.poll_with(hwnd, query_display_hdr)
    }

    /// 用可注入的探测函数刷新状态（便于单元测试）。
    pub fn poll_with(
        &mut self,
        hwnd: isize,
        probe: impl FnOnce(isize) -> DisplayHdrState,
    ) -> Option<DisplayHdrState> {
        let next = probe(hwnd);
        if self.last == Some(next) {
            return None;
        }
        self.last = Some(next);
        Some(next)
    }

    /// 探测并通过回调派发；返回是否真的发生了变化。
    pub fn dispatch(&mut self, hwnd: isize, emit: impl FnMut(DisplayHdrState)) -> bool {
        let Some(state) = self.poll(hwnd) else {
            return false;
        };
        let mut emit = emit;
        emit(state);
        true
    }

    /// 处理窗口消息：仅在 `WM_DISPLAYCHANGE` 时重新探测并去重。
    pub fn handle_window_message(&mut self, message: u32, hwnd: isize) -> Option<DisplayHdrState> {
        if !is_display_change_message(message) {
            return None;
        }
        self.poll(hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdr_white_level_raw_converts_to_multiplier() {
        assert!((sdr_white_multiplier_from_raw(1000) - 1.0).abs() < f32::EPSILON);
        assert!((sdr_white_multiplier_from_raw(2000) - 2.0).abs() < f32::EPSILON);
        assert!((sdr_white_multiplier_from_raw(4800) - 4.8).abs() < 1.0e-5);
        // 0 视为系统未上报，回退 1.0；超大值被夹紧。
        assert_eq!(sdr_white_multiplier_from_raw(0), 1.0);
        assert_eq!(sdr_white_multiplier_from_raw(u32::MAX), 20.0);
    }

    #[test]
    fn state_clamps_invalid_numbers() {
        let state = DisplayHdrState::new(true, f32::NAN, f32::INFINITY);
        assert!(state.is_hdr);
        assert_eq!(state.sdr_white_level_multiplier, 1.0);
        assert_eq!(state.max_luminance_nits, 80.0);
        assert!((state.sdr_white_nits() - 80.0).abs() < 1.0e-4);

        let hdr = DisplayHdrState::new(true, 2.5, 1000.0);
        assert!((hdr.sdr_white_nits() - 200.0).abs() < 1.0e-3);

        let default = DisplayHdrState::default();
        assert!(!default.is_hdr);
        assert_eq!(default.sdr_white_level_multiplier, 1.0);
        assert_eq!(default.max_luminance_nits, 80.0);
    }

    #[test]
    fn watcher_only_reports_changes() {
        let mut watcher = DisplayHdrWatcher::new();
        assert!(watcher.current().is_none());

        let sdr = DisplayHdrState::default();
        let hdr = DisplayHdrState::new(true, 2.5, 1000.0);

        assert_eq!(watcher.poll_with(0, |_| sdr), Some(sdr));
        assert_eq!(watcher.current(), Some(sdr));
        // 相同状态不重复派发。
        assert_eq!(watcher.poll_with(0, |_| sdr), None);
        assert_eq!(watcher.poll_with(0, |_| hdr), Some(hdr));
        assert_eq!(watcher.current(), Some(hdr));
        // 白点倍率变化也算变化（Windows 亮度滑块）。
        let brighter = DisplayHdrState::new(true, 3.5, 1000.0);
        assert_eq!(watcher.poll_with(0, |_| brighter), Some(brighter));
    }

    #[test]
    fn watcher_dispatches_callback_only_on_change() {
        let mut watcher = DisplayHdrWatcher::new();
        let mut seen: Vec<DisplayHdrState> = Vec::new();
        let hdr = DisplayHdrState::new(true, 2.0, 600.0);
        assert_eq!(watcher.poll_with(0, |_| hdr), Some(hdr));
        seen.push(hdr);
        assert_eq!(watcher.poll_with(0, |_| hdr), None);
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn display_change_messages_are_recognized() {
        assert!(is_display_change_message(WM_DISPLAYCHANGE));
        assert!(is_display_change_message(0x007E));
        assert!(!is_display_change_message(0x0001));
        assert!(!is_display_change_message(0));
    }

    #[test]
    fn watcher_ignores_unrelated_window_messages() {
        let mut watcher = DisplayHdrWatcher::new();
        // 非 WM_DISPLAYCHANGE 消息不会触发探测（也不需要真实显示器）。
        assert_eq!(watcher.handle_window_message(0x0001, 0), None);
        assert!(watcher.current().is_none());
    }

    #[test]
    fn query_display_hdr_never_panics_and_returns_finite_values() {
        // 在无显示器 / 无 HDR 的环境下也必须返回结构体而不是 panic。
        let state = query_display_hdr(0);
        assert!(state.sdr_white_level_multiplier.is_finite());
        assert!(state.sdr_white_level_multiplier >= 0.5);
        assert!(state.max_luminance_nits.is_finite());
        assert!(state.max_luminance_nits > 0.0);
        // checked 版本要么成功返回同样的合法状态，要么给出明确错误。
        match query_display_hdr_checked(0) {
            Ok(checked) => assert_eq!(checked, state),
            Err(err) => assert!(!err.to_string().is_empty()),
        }
    }
}
