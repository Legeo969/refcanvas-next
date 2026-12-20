//! `refcanvas-win`：Win32 原生能力（DXGI HDR/白点、透明穿透、热键、OLE 拖出、Job Object）。
//!
//! 本 crate 严禁包含 `wgpu`、`egui` 或业务状态管理（见执行计划书 3.2 节）。
//! - M3-T1：[`display`] 显示器 HDR / SDR 白点倍率探测与变化监视；
//! - M4-T2：[`window`] 透明鼠标穿透、置顶防抢焦点与 `Alt` 临时接管状态机；
//! - M4-T3：[`shell`] 全局热键、剪贴板捕获、回收站与 OLE 源文件拖出；
//! - M4-T4：[`sandbox`] 本地脚本 SHA-256 校验与 Job Object 超时清理。

pub mod display;
pub mod sandbox;
pub mod shell;
pub mod window;

pub use display::{
    DisplayHdrState, DisplayHdrWatcher, DisplayProbeError, WM_DISPLAYCHANGE,
    is_display_change_message, query_display_hdr, query_display_hdr_checked,
    sdr_white_multiplier_from_raw,
};
pub use sandbox::{
    MAX_SCRIPT_TIMEOUT_MS, ScriptError, ScriptKind, ScriptOutcome, ScriptSpec, clamp_timeout_ms,
    run_script, sha256_bytes, sha256_file, verify_script,
};
pub use shell::{
    ClipboardImage, GlobalHotkey, HotkeyCombo, ShellError, build_hdrop_payload, drag_files_out,
    hotkey_bindings, hotkey_from_wparam, move_many_to_trash, move_to_trash, parse_dib,
    read_clipboard_files, read_clipboard_image, register_hotkeys, unregister_hotkeys,
};
pub use window::{
    EX_APPWINDOW, EX_LAYERED, EX_NOACTIVATE, EX_TOOLWINDOW, EX_TRANSPARENT, WindowChromeState,
    WindowError, apply_chrome,
};
