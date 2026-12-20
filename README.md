# RefCanvas Next

纯 Rust 原生打造的**无限参考图画布与本地多媒体资产管理工作站**，基于 `winit` + `wgpu`（Windows DX12 后端）+ `egui`，彻底告别 Electron 与 WebView。

> 磁盘原生 · 零源文件复制 · 低内存高帧率 · Windows 原生 10-bit HDR 色彩管线

---

## 核心特性

### 1. 120fps 无限参考板画布
- **LOD + LRU 显存纹理池**：视口裁剪 + 分级缩略图按需升清，离屏纹理按 LRU 预算自动淘汰。
- **超大图分块 Tiling**：超过 4096px 的高清原图按 `512×512` 逻辑切块，仅解码并上传视口相交区域。
- **双模式相机手感**：支持 `SpringSmooth`（弹簧丝滑）与 `InstantZeroDamping`（零阻尼瞬时）一键切换，光标锚定缩放不漂移。
- **PureRef × Figma 交互体验**：径向菜单、无模式裁切、像素放大镜吸色、Figma 磁吸辅助线、Markdown 便签。
- **多参考板与多窗口**：支持多独立参考板与多窗口并行工作（共享同一 `wgpu::Device` 与解码线程池），支持**透明穿透悬浮**与置顶。

### 2. 瞬时本地资产浏览器
- **磁盘原生索引**：基于 `rusqlite`（WAL + FTS5 全文检索）与 `jwalk` / `notify` 多线程扫描监听，兼容旧版数据库结构，不复制用户源文件。
- **多标签与多维度排序**：高效检索、筛选与快速浏览大规模本地素材库与 NAS 目录。
- **音视频原生预览**：支持播放控制、倍速调节、快进/快退、24 频段真实频谱可视化与歌单连播。
- **3D 与文档预览**：DX12 3D MatCap / 完整线框视图（支持 glTF、OBJ、STL 及 FBX 高模解析），以及 PDF 翻页预览（放置 `pdfium.dll` 可启用渲染）。
- **外部工作流联动**：支持 Windows OLE 源文件拖出至 Photoshop / Blender / Explorer 等外部软件，以及浏览器扩展本地 HTTP Loopback 桥接（默认 `127.0.0.1:47821`）。

### 3. 影院级沉浸式全屏预览
- `Space` 或 `F11` 一键进入真无边框全屏预览。
- 鼠标静止自动隐藏 HUD，专注画面本身。
- 支持高清原图自由缩放与平移、`←` / `→` 快速切换素材。

### 4. Windows 原生 HDR 色彩管线与 3D LUT 仿色
- **scRGB 10-bit HDR 交换链**：HDR 模式下保持 `Rgba16Float` 线性空间，避免对 HDR/EXR 素材做 `[0, 1]` 截断，并自动跟随屏幕 `sdr_white_level`。
- **EXR 曝光查看**：纯 Rust `exr` 解码与线性曝光预览。
- **GPU 3D LUT 参考图仿色**：多线程拟合生成 33/65 点 3D LUT，支持分屏实时对比与标准 `.cube` 文件导出。

---

## 7-Crate Workspace 架构

工程采用严格的单向依赖（DAG）分层，渲染线程独占轻量化视图状态，后台任务全部通过 `crossbeam-channel` 以不可变事件通信：

| Crate | 允许依赖的内部 Crate | 核心职责边界 | 严禁包含的内容 |
| :--- | :--- | :--- | :--- |
| `refcanvas-core` | 无 | 数据模型、通道契约、SQLite、`jwalk`/`notify`、序列折叠、`blake3` | 任何 GPU、`winit`、`egui`、`windows-rs` 代码 |
| `refcanvas-color` | 无 | 仿色算法、`.cube` LUT 读写、直方图/示波器统计（`rayon`） | 任何磁盘扫描、SQLite、GPU 或 UI 代码 |
| `refcanvas-win` | 无（`#[cfg(windows)]`） | DXGI HDR、透明穿透、热键、回收站、OLE 拖出、Job Object | 任何 `wgpu`、`egui` 或业务状态管理 |
| `refcanvas-media` | `refcanvas-core` | 图像/EXR/HDR 解码、缩略图/Tile 切分、FFmpeg 子进程、3D/PDF | 直接写 SQLite 或操作 GPU 纹理 |
| `refcanvas-render` | `refcanvas-core`, `refcanvas-color` | `wgpu` 渲染器、HDR 交换链、相机、LOD+LRU 显存池、3D LUT Shader | 磁盘 IO、业务按钮逻辑、SQLite 查询 |
| `refcanvas-ui` | `refcanvas-core`, `refcanvas-color` | `egui` 面板、交互状态机、手势识别、磁吸计算、命令产出 | 直接操作 `wgpu` Device 或阻塞文件 IO |
| `refcanvas-app` | 全部 6 个内部 Crate | 唯一胶水层：启动组装、事件循环、多窗口路由、本地扩展服务 | 堆积具体算法、SQL 语句或 Shader 细节 |

> 注：内置纯 Rust 品牌图标渲染（`app_icon.rs` 窗口图标 + `build.rs` MSVC `.res` 资源嵌入），零外部工具链依赖。

---

## 常用快捷键速查

| 快捷键 | 功能说明 |
| :--- | :--- |
| `Tab` | 展开 / 收起资产抽屉（参考板模式） |
| `Space` | 聚焦选中项 / 全画布自适应居中（浏览模式进入沉浸预览） |
| `F11` | 切换真无边框全屏预览 |
| `Esc` | 退出全屏 / 关闭当前弹层或模式 |
| `M` | 切换参考图仿色与 HDR 面板 |
| `C` | 进入 / 退出无模式裁切 |
| `S` | 切换 / 触发像素吸色放大镜或对齐操作 |
| `R` | 打开径向菜单 / 重置当前视图 |
| `Ctrl+V` | 从剪贴板粘贴截图至画布 |
| `Ctrl+S` | 保存当前参考板 / 工作区状态 |
| `Ctrl+N` | 新建独立参考板窗口 |
| `Delete` | 删除选中项（移至回收站或从画布移除） |
| `←` / `→` | 上一张 / 下一张素材（浏览与全屏预览） |
| `Alt` | 透明穿透悬浮态下临时接管交互 |

---

## 开发、验证与打包

### 环境要求
- Windows 10/11 x64（推荐支持 DX12 与可选 HDR 的显卡）
- Rust `stable` 工具链（edition 2024，MSRV 1.85+，含 `rustfmt` 与 `clippy`）
- （可选）外部 `ffmpeg.exe` / `ffprobe.exe` 用于视频缩略图与序列导出
- （可选）`pdfium.dll` 置于可执行文件同目录或通过 `REFCANVAS_PDFIUM_PATH` 指定，用于 PDF 渲染预览

### 常用命令

```powershell
# 运行应用
cargo run -p refcanvas-app

# 启动时直接加载图片或扫描指定目录
cargo run -p refcanvas-app -- --open "C:\path\to\image.png" --scan "C:\path\to\assets" --drawer

# 一键门禁（cargo fmt --check + cargo clippy -D warnings + cargo test --workspace）
pwsh -File scripts/verify.ps1

# Release 构建并生成 Windows x64 便携包、SHA256SUMS.txt 与 BUILD-INFO.txt
pwsh -File scripts/package.ps1
```

---

## 许可证

本项目基于 [MIT License](LICENSE) 开源。
