//! 全局热键、剪贴板图片/路径捕获、回收站与 OLE 源文件拖出（M4-T3）。
//!
//! - **全局热键**：[`GlobalHotkey`] 与 [`hotkey_bindings`] 给出平台无关的键位表，
//!   [`register_hotkeys`] / [`unregister_hotkeys`] 负责 `RegisterHotKey` 注册与注销；
//! - **剪贴板**：[`parse_dib`] 是纯函数（24/32 位 `BI_RGB`，含顶/底朝上与行对齐填充），
//!   [`read_clipboard_image`] / [`read_clipboard_files`] 走 Win32 剪贴板；
//! - **回收站**：[`move_to_trash`] 统一走 `trash` crate，严禁物理永久删除；
//! - **OLE 拖出**：[`drag_files_out`] 用 `IDataObject`（`CF_HDROP`）+ `IDropSource` 调
//!   `DoDragDrop`，把白板里的参考图以真实磁盘路径拖进 Blender / PS / 资源管理器。
//!
//! 本 crate 不依赖 `refcanvas-core`（见执行计划书 3.2 节），路径用标准库类型传递。

use std::fmt;
use std::path::{Path, PathBuf};

/// `MOD_ALT`。
pub const MOD_ALT: u32 = 0x0001;
/// `MOD_CONTROL`。
pub const MOD_CONTROL: u32 = 0x0002;
/// `MOD_SHIFT`。
pub const MOD_SHIFT: u32 = 0x0004;
/// `MOD_NOREPEAT`（长按不重复触发）。
pub const MOD_NOREPEAT: u32 = 0x4000;

/// `WM_HOTKEY` 消息号。
pub const WM_HOTKEY: u32 = 0x0312;

/// 全局热键功能。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalHotkey {
    /// 全局呼出 / 隐藏白板（`Ctrl+Alt+B`）。
    ToggleBoard,
    /// 区域截图到画布（`Ctrl+Alt+S`）。
    RegionScreenshot,
    /// 粘贴剪贴板图片到画布（`Ctrl+Alt+V`）。
    PasteClipboard,
    /// 新建独立白板窗口（`Ctrl+Alt+N`）。
    NewWindow,
}

impl GlobalHotkey {
    /// 全部热键（顺序与 [`hotkey_bindings`] 一致）。
    pub const ALL: [Self; 4] = [
        Self::ToggleBoard,
        Self::RegionScreenshot,
        Self::PasteClipboard,
        Self::NewWindow,
    ];

    /// `RegisterHotKey` 使用的整数 id。
    pub fn id(self) -> i32 {
        match self {
            Self::ToggleBoard => 1,
            Self::RegionScreenshot => 2,
            Self::PasteClipboard => 3,
            Self::NewWindow => 4,
        }
    }

    /// 由 `WM_HOTKEY` 的 `wParam` 反查热键。
    pub fn from_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|hotkey| hotkey.id() == id)
    }

    /// 中文说明（状态栏提示用）。
    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleBoard => "呼出/隐藏白板",
            Self::RegionScreenshot => "区域截图",
            Self::PasteClipboard => "粘贴剪贴板图片",
            Self::NewWindow => "新建白板窗口",
        }
    }
}

/// 热键组合（修饰键位值 + 虚拟键码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyCombo {
    /// `MOD_*` 位或。
    pub modifiers: u32,
    /// 虚拟键码（`VK_*`）。
    pub vk: u32,
}

/// 平台无关的热键绑定表。
pub fn hotkey_bindings() -> [(GlobalHotkey, HotkeyCombo); 4] {
    let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    [
        (
            GlobalHotkey::ToggleBoard,
            HotkeyCombo {
                modifiers: base,
                vk: b'B' as u32,
            },
        ),
        (
            GlobalHotkey::RegionScreenshot,
            HotkeyCombo {
                modifiers: base,
                vk: b'S' as u32,
            },
        ),
        (
            GlobalHotkey::PasteClipboard,
            HotkeyCombo {
                modifiers: base,
                vk: b'V' as u32,
            },
        ),
        (
            GlobalHotkey::NewWindow,
            HotkeyCombo {
                modifiers: base,
                vk: b'N' as u32,
            },
        ),
    ]
}

/// 由 `WM_HOTKEY` 的 `wParam` 解析触发的热键。
pub fn hotkey_from_wparam(wparam: usize) -> Option<GlobalHotkey> {
    i32::try_from(wparam).ok().and_then(GlobalHotkey::from_id)
}

/// 剪贴板里的图像（RGBA8，未预乘）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    /// 宽度（像素）。
    pub width: u32,
    /// 高度（像素）。
    pub height: u32,
    /// RGBA8 像素缓冲（`width * height * 4` 字节）。
    pub rgba: Vec<u8>,
}

/// Shell 能力错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellError {
    /// Win32 / OLE 调用失败。
    Win32(String),
    /// 剪贴板读取失败。
    Clipboard(String),
    /// DIB 数据非法。
    InvalidDib(String),
    /// 回收站操作失败。
    Trash(String),
    /// 没有可拖出的路径。
    EmptyPaths,
    /// 当前平台不支持。
    Unsupported,
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Win32(message) => write!(f, "win32 shell call failed: {message}"),
            Self::Clipboard(message) => write!(f, "clipboard read failed: {message}"),
            Self::InvalidDib(message) => write!(f, "invalid clipboard DIB: {message}"),
            Self::Trash(message) => write!(f, "recycle bin operation failed: {message}"),
            Self::EmptyPaths => write!(f, "no file path to drag out"),
            Self::Unsupported => write!(f, "shell capability is only available on Windows"),
        }
    }
}

impl std::error::Error for ShellError {}

/// 解析剪贴板 `CF_DIB` 位图数据为 RGBA8。
///
/// 支持 `BITMAPINFOHEADER`（含 V4/V5 头）的 24 位与 32 位 `BI_RGB`，
/// 处理底朝上 / 顶朝下（`biHeight < 0`）与 4 字节行对齐填充。
pub fn parse_dib(data: &[u8]) -> Result<ClipboardImage, ShellError> {
    if data.len() < 40 {
        return Err(ShellError::InvalidDib(format!(
            "header too small: {} bytes",
            data.len()
        )));
    }
    let header_size = read_u32(data, 0) as usize;
    if header_size < 40 || header_size > data.len() {
        return Err(ShellError::InvalidDib(format!(
            "unsupported header size {header_size}"
        )));
    }
    let width = read_i32(data, 4);
    let height_raw = read_i32(data, 8);
    let bit_count = read_u16(data, 14) as usize;
    let compression = read_u32(data, 16);
    let top_down = height_raw < 0;
    let width_u = u32::try_from(width)
        .ok()
        .filter(|w| *w > 0)
        .ok_or_else(|| ShellError::InvalidDib(format!("invalid width {width}")))?;
    let height_u = height_raw
        .checked_abs()
        .and_then(|h| u32::try_from(h).ok())
        .filter(|h| *h > 0)
        .ok_or_else(|| ShellError::InvalidDib(format!("invalid height {height_raw}")))?;
    if compression != 0 {
        return Err(ShellError::InvalidDib(format!(
            "unsupported compression {compression} (only BI_RGB)"
        )));
    }
    if bit_count != 24 && bit_count != 32 {
        return Err(ShellError::InvalidDib(format!(
            "unsupported bit depth {bit_count}"
        )));
    }

    // BI_BITFIELDS 之外的 BI_RGB 在 40 字节头后直接是像素数据。
    let mut offset = header_size;
    if header_size == 40 && compression == 3 {
        offset += 12;
    }
    let stride = (width_u as usize * bit_count).div_ceil(32) * 4;
    let needed = stride
        .checked_mul(height_u as usize)
        .ok_or_else(|| ShellError::InvalidDib("image too large".to_string()))?;
    if data.len() < offset + needed {
        return Err(ShellError::InvalidDib(format!(
            "pixel data truncated: need {} bytes, have {}",
            offset + needed,
            data.len()
        )));
    }

    let bytes_per_pixel = bit_count / 8;
    let mut rgba = vec![0_u8; width_u as usize * height_u as usize * 4];
    let mut any_alpha = false;
    for row in 0..height_u as usize {
        let src_row = if top_down {
            row
        } else {
            height_u as usize - 1 - row
        };
        let src_start = offset + src_row * stride;
        let dst_start = row * width_u as usize * 4;
        for col in 0..width_u as usize {
            let s = src_start + col * bytes_per_pixel;
            let d = dst_start + col * 4;
            rgba[d] = data[s + 2];
            rgba[d + 1] = data[s + 1];
            rgba[d + 2] = data[s];
            if bit_count == 32 {
                let alpha = data[s + 3];
                if alpha != 0 {
                    any_alpha = true;
                }
                rgba[d + 3] = alpha;
            } else {
                rgba[d + 3] = 255;
            }
        }
    }
    // 32 位 DIB 的 alpha 常常全为 0（未填写），此时按完全不透明处理。
    if bit_count == 32 && !any_alpha {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Ok(ClipboardImage {
        width: width_u,
        height: height_u,
        rgba,
    })
}

fn read_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_i32(data: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

/// 把文件移入系统回收站（严禁物理永久删除）。
pub fn move_to_trash(path: &Path) -> Result<(), ShellError> {
    if !path.exists() {
        return Err(ShellError::Trash(format!(
            "path does not exist: {}",
            path.display()
        )));
    }
    trash::delete(path).map_err(|err| ShellError::Trash(err.to_string()))
}

/// 把多个文件移入系统回收站。
pub fn move_many_to_trash(paths: &[PathBuf]) -> Result<usize, ShellError> {
    let mut moved = 0_usize;
    for path in paths {
        move_to_trash(path)?;
        moved += 1;
    }
    Ok(moved)
}

/// 构造 `CF_HDROP` 全局内存块内容（`DROPFILES` 头 + UTF-16 双零结尾路径列表）。
///
/// 纯函数，便于单元测试；返回值可直接写入 `HGLOBAL`。
pub fn build_hdrop_payload(paths: &[PathBuf]) -> Result<Vec<u8>, ShellError> {
    if paths.is_empty() {
        return Err(ShellError::EmptyPaths);
    }
    // DROPFILES: pFiles(u32) + pt(x:i32, y:i32) + fNC(u32) + fWide(u32) = 20 字节
    const HEADER: usize = 20;
    let mut payload = Vec::new();
    payload.extend_from_slice(&(HEADER as u32).to_le_bytes());
    payload.extend_from_slice(&0_i32.to_le_bytes());
    payload.extend_from_slice(&0_i32.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    for path in paths {
        let text = path.to_string_lossy();
        for unit in text.encode_utf16() {
            payload.extend_from_slice(&unit.to_le_bytes());
        }
        payload.extend_from_slice(&0_u16.to_le_bytes());
    }
    payload.extend_from_slice(&0_u16.to_le_bytes());
    Ok(payload)
}

/// 规范化 Windows 路径：对已存在路径优先解析真实路径，剥离 `\\?\` 与 `\\?\UNC\` 前缀，
/// 并将正斜杠统一为反斜杠。
pub fn normalize_windows_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy().replace('/', "\\");
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    }
}

/// 解析要交给系统文件管理器定位的真实目标路径：文件不存在时回退到其已存在的父目录。
fn resolve_reveal_target(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        Ok(path.to_path_buf())
    } else if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && parent.exists())
    {
        Ok(parent.to_path_buf())
    } else {
        Err(format!("文件不存在: {}", path.display()))
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        ClipboardImage, GlobalHotkey, HotkeyCombo, ShellError, build_hdrop_payload,
        hotkey_bindings, normalize_windows_path, parse_dib, resolve_reveal_target,
    };
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, S_OK};
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, FORMATETC, IAdviseSink,
        IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
        TYMED_HGLOBAL,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::{
        CF_DIB, CF_DIBV5, CF_HDROP, DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize,
        OleUninitialize,
    };
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey, VK_LBUTTON,
    };
    use windows::Win32::UI::Shell::{
        DragQueryFileW, HDROP, ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems,
    };
    use windows::core::{BOOL, HRESULT, PCWSTR, Ref, implement};

    /// `DRAGDROP_S_DROP`：拖放完成。
    const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100_u32 as i32);
    /// `DRAGDROP_S_CANCEL`：拖放取消。
    const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0101_u32 as i32);
    /// `DRAGDROP_S_USEDEFAULTCURSORS`：使用系统默认拖放光标。
    const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102_u32 as i32);
    /// `DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK`。
    const ALLOWED_EFFECTS: u32 = 1 | 2 | 4;

    fn hwnd_of(hwnd: isize) -> HWND {
        HWND(hwnd as *mut core::ffi::c_void)
    }

    /// 注册全部全局热键；返回注册成功的热键列表（已存在的组合会被跳过）。
    pub fn register_hotkeys(hwnd: isize) -> Result<Vec<GlobalHotkey>, ShellError> {
        let owner = if hwnd == 0 { None } else { Some(hwnd_of(hwnd)) };
        let mut registered = Vec::new();
        for (hotkey, combo) in hotkey_bindings() {
            let HotkeyCombo { modifiers, vk } = combo;
            let result =
                unsafe { RegisterHotKey(owner, hotkey.id(), HOT_KEY_MODIFIERS(modifiers), vk) };
            if result.is_ok() {
                registered.push(hotkey);
            }
        }
        Ok(registered)
    }

    /// 注销全部全局热键。
    pub fn unregister_hotkeys(hwnd: isize) {
        let owner = if hwnd == 0 { None } else { Some(hwnd_of(hwnd)) };
        for (hotkey, _) in hotkey_bindings() {
            unsafe {
                let _ = UnregisterHotKey(owner, hotkey.id());
            }
        }
    }

    /// 复制一块全局内存并返回其 `HGLOBAL` 句柄。
    fn hglobal_from_bytes(bytes: &[u8]) -> Result<HGLOBAL, ShellError> {
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())
                .map_err(|err| ShellError::Win32(err.to_string()))?;
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                return Err(ShellError::Win32("GlobalLock returned null".to_string()));
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(handle);
            Ok(handle)
        }
    }

    /// 读取 `CF_DIB` / `CF_DIBV5` 剪贴板图片；没有图片时返回 `Ok(None)`。
    pub fn read_clipboard_image() -> Result<Option<ClipboardImage>, ShellError> {
        let format = if unsafe { IsClipboardFormatAvailable(CF_DIBV5.0 as u32) }.is_ok() {
            CF_DIBV5.0 as u32
        } else if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok() {
            CF_DIB.0 as u32
        } else {
            return Ok(None);
        };
        unsafe {
            OpenClipboard(None).map_err(|err| ShellError::Clipboard(err.to_string()))?;
        }
        let result = (|| -> Result<Option<ClipboardImage>, ShellError> {
            let handle = unsafe { GetClipboardData(format) }
                .map_err(|err| ShellError::Clipboard(err.to_string()))?;
            let bytes = hglobal_bytes(handle)?;
            parse_dib(&bytes).map(Some)
        })();
        unsafe {
            let _ = CloseClipboard();
        }
        result
    }

    /// 读取 `CF_HDROP` 剪贴板文件路径列表。
    pub fn read_clipboard_files() -> Result<Vec<PathBuf>, ShellError> {
        if unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_err() {
            return Ok(Vec::new());
        }
        unsafe {
            OpenClipboard(None).map_err(|err| ShellError::Clipboard(err.to_string()))?;
        }
        let result = (|| -> Result<Vec<PathBuf>, ShellError> {
            let handle = unsafe { GetClipboardData(CF_HDROP.0 as u32) }
                .map_err(|err| ShellError::Clipboard(err.to_string()))?;
            let hdrop = HDROP(handle.0);
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
            let mut paths = Vec::with_capacity(count as usize);
            for index in 0..count {
                let len = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
                if len == 0 {
                    continue;
                }
                let mut buffer = vec![0_u16; len + 1];
                let written = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
                buffer.truncate(written);
                paths.push(PathBuf::from(String::from_utf16_lossy(&buffer)));
            }
            Ok(paths)
        })();
        unsafe {
            let _ = CloseClipboard();
        }
        result
    }

    /// 把 `HGLOBAL` 句柄内容复制成 `Vec<u8>`。
    fn hglobal_bytes(handle: HANDLE) -> Result<Vec<u8>, ShellError> {
        unsafe {
            let hglobal = HGLOBAL(handle.0);
            let size = GlobalSize(hglobal);
            if size == 0 {
                return Err(ShellError::Clipboard("empty clipboard data".to_string()));
            }
            let ptr = GlobalLock(hglobal);
            if ptr.is_null() {
                return Err(ShellError::Clipboard(
                    "GlobalLock returned null".to_string(),
                ));
            }
            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
            let _ = GlobalUnlock(hglobal);
            Ok(bytes)
        }
    }

    /// 同时实现 `IDataObject`（`CF_HDROP`）与 `IDropSource` 的源文件拖出对象。
    #[implement(IDataObject, IDropSource)]
    struct FileDropSource {
        payload: Vec<u8>,
    }

    impl IDataObject_Impl for FileDropSource_Impl {
        fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            let format = unsafe { *pformatetcin };
            if format.cfFormat != CF_HDROP.0 {
                return Err(windows::core::Error::from(HRESULT(0x8004_0064_u32 as i32)));
            }
            let handle = hglobal_from_bytes(&self.payload)
                .map_err(|_| windows::core::Error::from(HRESULT(0x8000_4005_u32 as i32)))?;
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: handle },
                pUnkForRelease: core::mem::ManuallyDrop::new(None),
            })
        }

        fn GetDataHere(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *mut STGMEDIUM,
        ) -> windows::core::Result<()> {
            Err(windows::core::Error::from(HRESULT(0x8000_4001_u32 as i32)))
        }

        fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
            let format = unsafe { *pformatetc };
            if format.cfFormat == CF_HDROP.0 && (format.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
                HRESULT(0)
            } else {
                HRESULT(0x8004_0064_u32 as i32)
            }
        }

        fn GetCanonicalFormatEtc(
            &self,
            _pformatectin: *const FORMATETC,
            pformatetcout: *mut FORMATETC,
        ) -> HRESULT {
            unsafe {
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
            HRESULT(0x0004_0030_u32 as i32) // DATA_S_SAMEFORMATETC
        }

        fn SetData(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *const STGMEDIUM,
            _frelease: BOOL,
        ) -> windows::core::Result<()> {
            Err(windows::core::Error::from(HRESULT(0x8000_4001_u32 as i32)))
        }

        fn EnumFormatEtc(&self, _dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
            Err(windows::core::Error::from(HRESULT(0x8000_4001_u32 as i32)))
        }

        fn DAdvise(
            &self,
            _pformatetc: *const FORMATETC,
            _advf: u32,
            _padvsink: Ref<IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(windows::core::Error::from(HRESULT(0x8004_0102_u32 as i32)))
        }

        fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
            Err(windows::core::Error::from(HRESULT(0x8004_0102_u32 as i32)))
        }

        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(windows::core::Error::from(HRESULT(0x8004_0102_u32 as i32)))
        }
    }

    impl IDropSource_Impl for FileDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            if fescapepressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            // 左键松开即落点；`grfkeystate` 只用于判断修饰键，不影响落点判定。
            let _ = grfkeystate;
            let left_down = unsafe { GetKeyState(VK_LBUTTON.0 as i32) } < 0;
            if !left_down {
                return DRAGDROP_S_DROP;
            }
            HRESULT(0)
        }

        fn GiveFeedback(&self, _dweffect: windows::Win32::System::Ole::DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// 以真实磁盘路径把文件拖出到外部软件（资源管理器 / 画图 / PS / Blender）。
    pub fn drag_files_out(paths: &[PathBuf]) -> Result<(), ShellError> {
        let payload = build_hdrop_payload(paths)?;
        let initialized = unsafe { OleInitialize(None) };
        let data: IDataObject = FileDropSource {
            payload: payload.clone(),
        }
        .into();
        let source: IDropSource = FileDropSource { payload }.into();
        let mut effect = windows::Win32::System::Ole::DROPEFFECT(ALLOWED_EFFECTS);
        let _ = unsafe {
            DoDragDrop(
                &data,
                &source,
                windows::Win32::System::Ole::DROPEFFECT(ALLOWED_EFFECTS),
                &mut effect,
            )
        };
        if initialized.is_ok() {
            unsafe {
                OleUninitialize();
            }
        }
        Ok(())
    }

    /// 在 Windows 资源管理器中打开并高亮选中指定文件（不存在时回退定位其父目录）。
    ///
    /// 主路径走原生 Shell API（`ILCreateFromPathW` + `SHOpenFolderAndSelectItems`），
    /// 彻底避免路径含空格、逗号、`&`、`#`、中文或括号时的命令行转义问题；
    /// 若 Shell API 返回错误，则兜底调用 `explorer.exe /select,"<path>"`（使用 `raw_arg`）。
    pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
        let target = resolve_reveal_target(path)?;
        let clean_path = normalize_windows_path(&target);
        let wide: Vec<u16> = clean_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let shell_result = unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let need_uninit = com_hr == S_OK;
            let result = (|| -> Result<(), String> {
                let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
                if pidl.is_null() {
                    return Err(format!("ILCreateFromPathW failed for {clean_path}"));
                }
                let open_res = SHOpenFolderAndSelectItems(pidl.cast_const(), None, 0);
                ILFree(Some(pidl.cast_const()));
                open_res.map_err(|err| err.to_string())
            })();
            if need_uninit {
                CoUninitialize();
            }
            result
        };

        if shell_result.is_ok() {
            return Ok(());
        }

        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{clean_path}\""))
            .spawn()
            .map(|_| ())
            .map_err(|err| {
                let shell_err = shell_result.err().unwrap_or_default();
                format!("Shell API 失败 ({shell_err})；兜底启动 explorer.exe 失败 ({err})")
            })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{ClipboardImage, GlobalHotkey, ShellError};
    use std::path::{Path, PathBuf};

    /// 非 Windows 平台无法注册全局热键。
    pub fn register_hotkeys(_hwnd: isize) -> Result<Vec<GlobalHotkey>, ShellError> {
        Err(ShellError::Unsupported)
    }

    /// 非 Windows 平台无需注销。
    pub fn unregister_hotkeys(_hwnd: isize) {}

    /// 非 Windows 平台没有剪贴板图片捕获。
    pub fn read_clipboard_image() -> Result<Option<ClipboardImage>, ShellError> {
        Err(ShellError::Unsupported)
    }

    /// 非 Windows 平台没有 `CF_HDROP`。
    pub fn read_clipboard_files() -> Result<Vec<PathBuf>, ShellError> {
        Err(ShellError::Unsupported)
    }

    /// 非 Windows 平台不支持 OLE 拖出。
    pub fn drag_files_out(_paths: &[PathBuf]) -> Result<(), ShellError> {
        Err(ShellError::Unsupported)
    }

    /// 非 Windows 平台不支持资源管理器定位。
    pub fn reveal_in_explorer(_path: &Path) -> Result<(), String> {
        Err("仅支持 Windows 资源管理器定位".to_string())
    }
}

pub use imp::{
    drag_files_out, read_clipboard_files, read_clipboard_image, register_hotkeys,
    reveal_in_explorer, unregister_hotkeys,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn dib_header(width: i32, height: i32, bit_count: u16) -> Vec<u8> {
        let mut header = Vec::new();
        header.extend_from_slice(&40_u32.to_le_bytes()); // biSize
        header.extend_from_slice(&width.to_le_bytes());
        header.extend_from_slice(&height.to_le_bytes());
        header.extend_from_slice(&1_u16.to_le_bytes()); // biPlanes
        header.extend_from_slice(&bit_count.to_le_bytes());
        header.extend_from_slice(&0_u32.to_le_bytes()); // BI_RGB
        header.extend_from_slice(&0_u32.to_le_bytes()); // biSizeImage
        header.extend_from_slice(&[0_u8; 16]); // 其余字段
        header
    }

    #[test]
    fn hotkey_bindings_are_unique_and_classifiable() {
        let bindings = hotkey_bindings();
        assert_eq!(bindings.len(), 4);
        let mut ids: Vec<i32> = bindings.iter().map(|(h, _)| h.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4, "热键 id 必须唯一");
        for (hotkey, combo) in bindings {
            assert_eq!(GlobalHotkey::from_id(hotkey.id()), Some(hotkey));
            assert_eq!(hotkey_from_wparam(hotkey.id() as usize), Some(hotkey));
            assert_ne!(combo.modifiers & MOD_NOREPEAT, 0, "长按不重复触发");
            assert!(!hotkey.label().is_empty());
        }
        assert_eq!(hotkey_from_wparam(999), None);
    }

    #[test]
    fn parse_dib_reads_bottom_up_32bpp() {
        let mut data = dib_header(2, 2, 32);
        // 底朝上：第一行是图像的最下一行。
        // 像素布局为 BGRA。
        data.extend_from_slice(&[0, 0, 255, 255]); // 左下：红
        data.extend_from_slice(&[0, 255, 0, 255]); // 右下：绿
        data.extend_from_slice(&[255, 0, 0, 255]); // 左上：蓝
        data.extend_from_slice(&[255, 255, 255, 255]); // 右上：白
        let image = parse_dib(&data).expect("parse dib");
        assert_eq!(image.width, 2);
        assert_eq!(image.height, 2);
        // 第一行（图像顶部）：蓝、白。
        assert_eq!(&image.rgba[0..4], &[0, 0, 255, 255]);
        assert_eq!(&image.rgba[4..8], &[255, 255, 255, 255]);
        // 第二行（图像底部）：红、绿。
        assert_eq!(&image.rgba[8..12], &[255, 0, 0, 255]);
        assert_eq!(&image.rgba[12..16], &[0, 255, 0, 255]);
    }

    #[test]
    fn parse_dib_reads_top_down_24bpp_with_row_padding() {
        let mut data = dib_header(2, -2, 24);
        // 顶朝下，宽度 2 → 每行 6 字节，按 4 字节对齐补 2 字节。
        data.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]); // 顶部：红、绿
        data.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]); // 底部：蓝、白
        let image = parse_dib(&data).expect("parse dib");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(&image.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&image.rgba[4..8], &[0, 255, 0, 255]);
        assert_eq!(&image.rgba[8..12], &[0, 0, 255, 255]);
        assert_eq!(&image.rgba[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn parse_dib_treats_zero_alpha_as_opaque() {
        let mut data = dib_header(1, 1, 32);
        data.extend_from_slice(&[10, 20, 30, 0]);
        let image = parse_dib(&data).expect("parse dib");
        assert_eq!(image.rgba, vec![30, 20, 10, 255]);
    }

    #[test]
    fn parse_dib_rejects_invalid_input() {
        assert!(parse_dib(&[]).is_err());
        let mut compressed = dib_header(1, 1, 32);
        compressed[16..20].copy_from_slice(&3_u32.to_le_bytes());
        assert!(parse_dib(&compressed).is_err(), "BI_BITFIELDS 不支持");
        let truncated = dib_header(4, 4, 32);
        assert!(parse_dib(&truncated).is_err(), "像素数据缺失必须报错");
        let bad_depth = dib_header(1, 1, 16);
        assert!(parse_dib(&bad_depth).is_err(), "16 位不支持");
    }

    #[test]
    fn hdrop_payload_is_wide_and_double_terminated() {
        let payload = build_hdrop_payload(&[PathBuf::from("C:\\a.png")]).expect("payload");
        assert_eq!(payload.len() % 2, 0);
        let header_size = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        assert_eq!(header_size, 20);
        let wide_flag = u32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
        assert_eq!(wide_flag, 1, "fWide 必须为 1");
        let utf16: Vec<u16> = payload[20..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        // 路径 + 单零结尾 + 列表双零结尾。
        assert_eq!(utf16.len(), "C:\\a.png".len() + 2);
        assert_eq!(utf16[utf16.len() - 1], 0);
        assert_eq!(utf16[utf16.len() - 2], 0);
        assert_eq!(
            String::from_utf16_lossy(&utf16[..utf16.len() - 2]),
            "C:\\a.png"
        );
        assert_eq!(build_hdrop_payload(&[]), Err(ShellError::EmptyPaths));
    }

    #[test]
    fn normalize_windows_path_strips_prefixes_and_normalizes_slashes() {
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\C:\foo\bar.png")),
            r"C:\foo\bar.png"
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\UNC\server\share\dir\file.png")),
            r"\\server\share\dir\file.png"
        );
        assert_eq!(
            normalize_windows_path(Path::new("G:/AIwork/中文 文件夹/a,b (1) & #2.png")),
            r"G:\AIwork\中文 文件夹\a,b (1) & #2.png"
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\G:/AIwork/图 片,01.png")),
            r"G:\AIwork\图 片,01.png"
        );
    }

    #[test]
    fn resolve_reveal_target_errors_when_path_and_parent_missing() {
        let missing =
            std::env::temp_dir().join("refcanvas-missing-parent-9f3c/definitely-absent.png");
        let err = resolve_reveal_target(&missing).expect_err("should error when missing");
        assert!(err.contains("文件不存在"), "unexpected error: {err}");
    }

    #[test]
    fn move_to_trash_rejects_missing_path() {
        let missing = std::env::temp_dir().join("refcanvas-win-not-exist-9f3c.png");
        let _ = std::fs::remove_file(&missing);
        assert!(matches!(move_to_trash(&missing), Err(ShellError::Trash(_))));
    }

    #[cfg(windows)]
    #[test]
    fn move_to_trash_moves_file_into_recycle_bin() {
        let dir = std::env::temp_dir().join("refcanvas-win-trash-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("recycle-me.txt");
        std::fs::write(&file, b"refcanvas").expect("write temp file");
        move_to_trash(&file).expect("move to recycle bin");
        assert!(!file.exists(), "文件应已从原路径消失（进回收站）");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(windows))]
    #[test]
    fn shell_capabilities_report_unsupported_off_windows() {
        assert_eq!(register_hotkeys(0), Err(ShellError::Unsupported));
        assert_eq!(read_clipboard_image(), Err(ShellError::Unsupported));
        assert_eq!(
            drag_files_out(&[PathBuf::from("a")]),
            Err(ShellError::Unsupported)
        );
    }
}
