//! 透明鼠标穿透、置顶防抢焦点（M4-T2）。
//!
//! - [`WindowChromeState`]：平台无关的状态机，负责「穿透 / 置顶 / 不抢焦点」三组标志与
//!   「按住 `Alt` 临时接管交互、松开恢复直通穿透」的仲裁逻辑，可完整单元测试；
//! - [`apply_chrome`]：把状态机算出的标志写进真实窗口（`WS_EX_LAYERED | WS_EX_TRANSPARENT`
//!   与 `HWND_TOPMOST`），切换时一律带 `SWP_NOACTIVATE`，绝不抢底层软件（Blender / PS）焦点。
//!
//! 本模块不依赖 `wgpu` / `egui` / 业务状态（见执行计划书 3.2 节）。

use std::fmt;

/// `WS_EX_LAYERED`（分层窗口，配合 `SetLayeredWindowAttributes` 生效）。
pub const EX_LAYERED: u32 = 0x0008_0000;
/// `WS_EX_TRANSPARENT`（鼠标消息穿透到下层窗口）。
pub const EX_TRANSPARENT: u32 = 0x0000_0020;
/// `WS_EX_NOACTIVATE`（点击不抢焦点）。
pub const EX_NOACTIVATE: u32 = 0x0800_0000;
/// `WS_EX_TOOLWINDOW`（不进入任务栏 / Alt+Tab）。
pub const EX_TOOLWINDOW: u32 = 0x0000_0080;
/// `WS_EX_APPWINDOW`（强制进入任务栏）。
pub const EX_APPWINDOW: u32 = 0x0004_0000;

/// 窗口外观状态机（渲染线程独占，不使用全局共享状态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowChromeState {
    click_through: bool,
    topmost: bool,
    no_activate: bool,
    tool_window: bool,
    alt_override: bool,
}

impl WindowChromeState {
    /// 创建默认状态（普通可交互窗口，不置顶、不穿透）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 用户是否开启了透明穿透模式。
    pub fn is_click_through(&self) -> bool {
        self.click_through
    }

    /// 当前是否真正把鼠标消息放行到底层软件（开启穿透且未按住 `Alt` 临时接管）。
    pub fn effective_click_through(&self) -> bool {
        self.click_through && !self.alt_override
    }

    /// 当前是否处于 `Alt` 临时接管状态。
    pub fn is_alt_override(&self) -> bool {
        self.alt_override
    }

    /// 窗口是否置顶。
    pub fn is_topmost(&self) -> bool {
        self.topmost
    }

    /// 是否要求窗口点击时不激活（防抢焦点）。
    pub fn is_no_activate(&self) -> bool {
        self.no_activate || self.click_through
    }

    /// 是否使用工具窗口样式（不占任务栏）。
    pub fn is_tool_window(&self) -> bool {
        self.tool_window
    }

    /// 切换透明穿透；返回状态是否真的发生变化。
    pub fn set_click_through(&mut self, enabled: bool) -> bool {
        if self.click_through == enabled {
            return false;
        }
        self.click_through = enabled;
        if !enabled {
            // 关闭穿透时一并退出 Alt 临时接管，避免残留状态。
            self.alt_override = false;
        }
        true
    }

    /// 切换置顶；返回状态是否真的发生变化。
    pub fn set_topmost(&mut self, enabled: bool) -> bool {
        if self.topmost == enabled {
            return false;
        }
        self.topmost = enabled;
        true
    }

    /// 切换「点击不抢焦点」；返回状态是否真的发生变化。
    pub fn set_no_activate(&mut self, enabled: bool) -> bool {
        if self.no_activate == enabled {
            return false;
        }
        self.no_activate = enabled;
        true
    }

    /// 切换工具窗口样式；返回状态是否真的发生变化。
    pub fn set_tool_window(&mut self, enabled: bool) -> bool {
        if self.tool_window == enabled {
            return false;
        }
        self.tool_window = enabled;
        true
    }

    /// 同步 `Alt` 按下状态（临时接管交互）；返回「实际穿透效果」是否发生变化。
    ///
    /// 未开启穿透时 `Alt` 不改变任何效果，也不记录接管状态。
    pub fn on_alt(&mut self, held: bool) -> bool {
        let next = held && self.click_through;
        if self.alt_override == next {
            return false;
        }
        self.alt_override = next;
        true
    }

    /// 需要写入 `GWL_EXSTYLE` 的扩展样式位（平台无关位值）。
    pub fn ex_style_bits(&self) -> u32 {
        let mut bits = 0_u32;
        if self.click_through {
            // `WS_EX_LAYERED` 是 `WS_EX_TRANSPARENT` 生效的前提。
            bits |= EX_LAYERED | EX_TRANSPARENT;
        }
        if self.is_no_activate() {
            bits |= EX_NOACTIVATE;
        }
        if self.tool_window || self.topmost || self.click_through {
            // 置顶 / 穿透的悬浮参考窗不进任务栏，避免和底层软件抢切换焦点。
            bits |= EX_TOOLWINDOW;
        }
        bits
    }

    /// 是否应当出现在任务栏（只有普通可交互窗口保留任务栏入口）。
    pub fn wants_taskbar_entry(&self) -> bool {
        !self.tool_window && !self.topmost && !self.click_through
    }

    /// 由当前状态计算 `GWL_EXSTYLE` 目标值（保留调用方传入的其它样式位）。
    pub fn merge_ex_style(&self, current: u32) -> u32 {
        let managed = EX_LAYERED | EX_TRANSPARENT | EX_NOACTIVATE | EX_TOOLWINDOW | EX_APPWINDOW;
        let mut next = current & !managed;
        next |= self.ex_style_bits();
        if self.wants_taskbar_entry() {
            // 普通窗口保留任务栏入口。
            next |= EX_APPWINDOW;
        }
        next
    }

    /// 应用样式时是否允许激活窗口。
    ///
    /// 恒为 `false`：置顶 / 穿透切换一律 `SWP_NOACTIVATE`，避免抢底层软件焦点。
    pub fn activate_on_apply(&self) -> bool {
        false
    }
}

/// 窗口样式操作错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowError {
    /// Win32 调用失败。
    Win32(String),
    /// 当前平台不支持。
    Unsupported,
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Win32(message) => write!(f, "win32 window call failed: {message}"),
            Self::Unsupported => write!(f, "window chrome control is only available on Windows"),
        }
    }
}

impl std::error::Error for WindowError {}

#[cfg(windows)]
mod imp {
    use super::{WindowChromeState, WindowError};

    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowLongPtrW,
        SetWindowPos,
    };

    fn hwnd_of(hwnd: isize) -> HWND {
        HWND(hwnd as *mut core::ffi::c_void)
    }

    /// 把状态机算出的扩展样式与置顶标志写入真实窗口。
    ///
    /// 全程 `SWP_NOACTIVATE`，绝不抢占底层软件焦点。
    pub fn apply_chrome(hwnd: isize, state: &WindowChromeState) -> Result<(), WindowError> {
        if hwnd == 0 {
            return Err(WindowError::Win32("invalid hwnd".to_string()));
        }
        let handle = hwnd_of(hwnd);
        let current = unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) } as u32;
        let next = state.merge_ex_style(current);
        if next != current {
            unsafe {
                SetWindowLongPtrW(handle, GWL_EXSTYLE, next as isize);
            }
        }
        if state.is_click_through() {
            // 分层窗口必须给一次 alpha，否则窗口不可见；alpha=255 表示完全不透明。
            unsafe {
                SetLayeredWindowAttributes(handle, COLORREF(0), 255, LWA_ALPHA)
                    .map_err(|err| WindowError::Win32(err.to_string()))?;
            }
        }
        let insert_after = if state.is_topmost() {
            Some(HWND_TOPMOST)
        } else {
            Some(HWND_NOTOPMOST)
        };
        let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED;
        if !state.activate_on_apply() {
            flags |= SWP_NOACTIVATE;
        }
        unsafe {
            SetWindowPos(handle, insert_after, 0, 0, 0, 0, flags)
                .map_err(|err| WindowError::Win32(err.to_string()))?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{WindowChromeState, WindowError};

    /// 非 Windows 平台不支持 Win32 窗口样式控制。
    pub fn apply_chrome(_hwnd: isize, _state: &WindowChromeState) -> Result<(), WindowError> {
        Err(WindowError::Unsupported)
    }
}

pub use imp::apply_chrome;

/// 全局轮询物理 `Alt` 键是否按下（即使当前窗口没有输入焦点也能生效，用于穿透悬浮临时接管）。
pub fn is_alt_key_down() -> bool {
    #[cfg(windows)]
    {
        const VK_MENU: i32 = 0x12;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }
        (unsafe { GetAsyncKeyState(VK_MENU) } as u16 & 0x8000) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 读取当前全局屏幕鼠标物理像素坐标（穿透状态下窗口收不到 CursorMoved，靠此判断鼠标是否在标题栏安全区）。
pub fn global_cursor_pos() -> Option<[i32; 2]> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct WinPoint {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetCursorPos(point: *mut WinPoint) -> i32;
        }
        let mut pt = WinPoint { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            Some([pt.x, pt.y])
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_state_is_plain_interactive_window() {
        let state = WindowChromeState::new();
        assert!(!state.is_click_through());
        assert!(!state.effective_click_through());
        assert!(!state.is_topmost());
        assert!(!state.is_no_activate());
        assert!(!state.activate_on_apply());
        assert_eq!(state.ex_style_bits(), 0);
        assert_eq!(state.merge_ex_style(EX_APPWINDOW), EX_APPWINDOW);
    }

    #[test]
    fn click_through_sets_layered_and_transparent_bits() {
        let mut state = WindowChromeState::new();
        assert!(state.set_click_through(true));
        // 重复设置不再报变化。
        assert!(!state.set_click_through(true));
        assert!(state.effective_click_through());
        let bits = state.ex_style_bits();
        assert_ne!(bits & EX_LAYERED, 0, "分层窗口位是穿透生效前提");
        assert_ne!(bits & EX_TRANSPARENT, 0);
        assert_ne!(bits & EX_NOACTIVATE, 0, "穿透窗口点击不得抢焦点");
    }

    #[test]
    fn alt_temporarily_takes_over_then_restores_pass_through() {
        let mut state = WindowChromeState::new();
        // 未开启穿透时 Alt 不产生任何效果。
        assert!(!state.on_alt(true));
        assert!(!state.is_alt_override());

        state.set_click_through(true);
        assert!(state.effective_click_through());

        // 按住 Alt：临时接管，穿透关闭但仍保持分层/透明样式位。
        assert!(state.on_alt(true));
        assert!(state.is_alt_override());
        assert!(!state.effective_click_through());
        assert_ne!(state.ex_style_bits() & EX_TRANSPARENT, 0);
        // 重复上报同一状态不再报变化。
        assert!(!state.on_alt(true));

        // 松开 Alt：恢复直通穿透。
        assert!(state.on_alt(false));
        assert!(!state.is_alt_override());
        assert!(state.effective_click_through());
    }

    #[test]
    fn disabling_click_through_clears_alt_override() {
        let mut state = WindowChromeState::new();
        state.set_click_through(true);
        state.on_alt(true);
        assert!(state.is_alt_override());
        assert!(state.set_click_through(false));
        assert!(!state.is_alt_override());
        assert!(!state.effective_click_through());
        assert_eq!(state.ex_style_bits() & (EX_LAYERED | EX_TRANSPARENT), 0);
    }

    #[test]
    fn topmost_window_never_activates_and_hides_from_taskbar() {
        let mut state = WindowChromeState::new();
        assert!(state.set_topmost(true));
        assert!(state.is_topmost());
        assert!(!state.activate_on_apply(), "置顶切换必须 SWP_NOACTIVATE");
        assert_ne!(state.ex_style_bits() & EX_TOOLWINDOW, 0);
        assert_eq!(state.ex_style_bits() & EX_APPWINDOW, 0);
    }

    #[test]
    fn merge_ex_style_preserves_unmanaged_bits() {
        let mut state = WindowChromeState::new();
        state.set_click_through(true);
        // 0x0010_0000 是无关样式位（WS_EX_CONTEXTHELP 之外的自定义位），必须保留。
        let merged = state.merge_ex_style(0x0010_0000 | EX_APPWINDOW);
        assert_ne!(merged & 0x0010_0000, 0);
        assert_ne!(merged & EX_TRANSPARENT, 0);
        assert_ne!(merged & EX_LAYERED, 0);
        assert_eq!(merged & EX_APPWINDOW, 0, "穿透悬浮窗不占任务栏");
    }

    #[test]
    fn apply_chrome_reports_error_without_panicking() {
        let state = WindowChromeState::new();
        // hwnd = 0 在 Windows 上返回错误，在其它平台返回 Unsupported；两者都不得 panic。
        let result = apply_chrome(0, &state);
        match result {
            Ok(()) => panic!("apply_chrome(0) must not succeed"),
            Err(err) => assert!(!err.to_string().is_empty()),
        }
    }
}
