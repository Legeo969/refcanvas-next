# RefCanvas Next（纯 Rust 重构）架构与模块化执行计划书

> **文档定位**：本计划书专为「架构师拆解 + 力工编码模型按单执行」工作流设计。所有模块边界、跨线程契约、架构红线与验收命令均已写死，力工模型必须严格按 `M0 -> M5` 的任务单（Ticket）顺序推进，禁止擅自跨模块改架构或跳过验收。

## 1. 项目目标与技术基线

- **源仓库参考**：`Legeo969/ref-canvas`（当前 Electron v0.41.0，Windows 优先、纯本地、磁盘原生、不复制源文件）。
- **重构目标**：使用全栈纯 Rust 原生方案重写为 **RefCanvas Next**，彻底告别 Electron/WebView，攻克五大痛点：
  1. 极低内存占用与轻量级安装包体积。
  2. 超多高分辨率参考图下的 120fps+ 丝滑缩放与拖拽（LOD + LRU 显存池 + 大图 Tiling）。
  3. 大目录/NAS 多线程扫描索引、缩略图生成与参考图仿色提速。
  4. Windows 原生 scRGB 10-bit HDR 色彩管理管线与 GPU 3D LUT 实时预览。
  5. 「Eagle 抽屉浏览 + PureRef 无模式手势 + Figma 磁吸排版」原生交互手感。
- **核心技术栈**：`winit` + `wgpu`（Windows DX12 后端）自控渲染主循环 + `egui` / `egui-wgpu` / `egui-winit` 面板叠加层。

---

## 2. 给力工模型的全局铁律（System Guardrails）

力工模型在执行任何一张任务单前，必须遵守以下硬性红线，违者直接回滚重写：

1. **禁止全局 `Arc<Mutex<AppState>>` 共享**：渲染线程独占轻量 UI/视图状态；后台扫描、解码、仿色与 Win32 任务**一律通过 `crossbeam-channel` 通信**（主线程发 `BackendCommand`，后台发不可变 `BackendEvent`，渲染线程每帧 `try_recv()` 批量非阻塞消费）。
2. **M0–M4 禁止引入 `tokio`**：磁盘遍历、SQLite、图像解码与仿色均为同步阻塞或 CPU 密集型任务，统一使用 `std::thread` + `rayon` 线程池。仅在 M5 浏览器扩展本地 HTTP 桥接时，在独立后台线程中使用轻量 `tiny_http`（或严格隔离的单线程 runtime）。
3. **严格遵守 Crate 单向依赖（DAG）**：禁止任何循环依赖；`refcanvas-core`、`refcanvas-color`、`refcanvas-win` 之间严禁互相依赖；`refcanvas-render` 与 `refcanvas-ui` 不得直接调用 SQLite 或文件 IO。
4. **禁止静态链接 FFmpeg**：视频缩略图与序列导出必须通过独立 `std::process::Command` 调用外部 `ffmpeg.exe` / `ffprobe.exe`，并强制带超时终止与错误捕获。
5. **HDR 管线零截断原则**：在 HDR 模式下，画布纹理与合成通道保持 `Rgba16Float` 线性空间，严禁对 HDR/EXR 素材执行 `[0, 1]` clamp；`egui` UI 与普通 SDR 图必须统一乘以当前屏幕的 `sdr_white_level` 倍率。
6. **中文字体与 IME 强制兜底**：`egui` 初始化阶段必须加载 Windows 系统字体（优先 `C:\Windows\Fonts\msyh.ttc` / `msyhbd.ttc`，缺失时回退内置开源字体），禁止只用默认英文字体导致方块乱码。
7. **增量验证纪律**：每次只执行**一张**任务单，只修改该任务单允许触碰的目录；提交前必须跑通该任务单的 `cargo` 验收命令，禁止留存未处理 `unwrap()`（测试代码除外）与 `clippy` 警告。

---

## 3. Cargo Workspace 拓扑与依赖契约

### 3.1 目录结构

```text
refcanvas-rs/
├── Cargo.toml                      # Workspace 根配置，统一锁定 [workspace.dependencies]
├── rust-toolchain.toml             # 固定 stable 工具链与 clippy/rustfmt 组件
├── scripts/
│   └── verify.ps1                  # 一键运行 fmt + clippy + nextest 门禁脚本
└── crates/
    ├── refcanvas-core/             # 领域模型、消息契约、SQLite 索引、目录扫描、序列折叠、Blake3 重连
    ├── refcanvas-media/            # 图像/EXR/HDR 解码、Mipmap 缩略图、FFmpeg 封装、3D/PDF 预览提取
    ├── refcanvas-color/            # 参考图仿色拟合、33/65 点 .cube LUT 解析与导出、示波器直方图统计
    ├── refcanvas-win/              # Win32 原生能力：DXGI HDR/白点、透明穿透、热键、OLE 拖出、Job Object
    ├── refcanvas-render/           # wgpu DX12 引擎：scRGB 交换链、无限画布、LOD+LRU 池、3D LUT 着色器
    ├── refcanvas-ui/               # egui 界面：Eagle 抽屉、PureRef 手势、径向菜单、Figma 磁吸、便签
    └── refcanvas-app/              # 入口二进制：winit 事件循环、多窗口调度、线程池装配、扩展 HTTP 桥接
```

### 3.2 单向依赖矩阵（DAG）

| Crate | 允许依赖的内部 Crate | 核心职责边界 | 严禁包含的内容 |
| :--- | :--- | :--- | :--- |
| `refcanvas-core` | 无 | 数据模型、通道契约、SQLite、`jwalk`/`notify`、序列折叠、`blake3` | 任何 GPU、`winit`、`egui`、`windows-rs` 代码 |
| `refcanvas-color` | 无 | 仿色算法、`.cube` LUT 读写、直方图/示波器统计（`rayon`） | 任何磁盘扫描、SQLite、GPU 或 UI 代码 |
| `refcanvas-win` | 无（`#[cfg(windows)]`） | DXGI HDR、透明穿透、热键、回收站、OLE 拖出、Job Object | 任何 `wgpu`、`egui` 或业务状态管理 |
| `refcanvas-media` | `refcanvas-core` | 图像/EXR/HDR 解码、缩略图/Tile 切分、FFmpeg 子进程、3D/PDF | 直接写 SQLite 或操作 GPU 纹理 |
| `refcanvas-render` | `refcanvas-core`, `refcanvas-color` | `wgpu` 渲染器、HDR 交换链、相机、LOD+LRU 显存池、3D LUT Shader | 磁盘 IO、业务按钮逻辑、SQLite 查询 |
| `refcanvas-ui` | `refcanvas-core`, `refcanvas-color` | `egui` 面板、交互状态机、手势识别、磁吸计算、命令产出 | 直接操作 `wgpu` Device 或阻塞文件 IO |
| `refcanvas-app` | 全部 6 个内部 Crate | 唯一胶水层：启动组装、事件循环、多窗口路由、本地扩展服务 | 堆积具体算法、SQL 语句或 Shader 细节 |

### 3.3 Workspace 关键第三方 Crate 锁定清单

| 领域 | 推荐 Crate | 关键 Feature / 备注 |
| :--- | :--- | :--- |
| 窗口与 GPU | `winit`, `wgpu` | Windows 强制优先 `Backends::DX12` |
| 即时模式 UI | `egui`, `egui-wgpu`, `egui-winit` | 与 `wgpu` / `winit` 大版本严格对齐 |
| 数据与磁盘 | `rusqlite`（`bundled`, `fts5`）, `jwalk`, `notify`, `blake3` | 内嵌 SQLite，零外部 DLL 依赖 |
| 图像与 HDR | `image`, `zune-jpeg`, `exr`, `rayon` | `exr` 为纯 Rust 实现，解码与仿色统一走 `rayon` |
| 3D 与文档 | `gltf`, `tobj`, `stl_io`, `ufbx`（可选）, `pdfium-render`, `zip` | 优先保障 glTF/OBJ/STL，FBX 与 PDF 按模块开关接入 |
| Windows 原生 | `windows`（官方 `windows-rs`）, `trash` | 按需开启 DXGI / Win32_UI_WindowsAndMessaging / OLE / JobObjects |
| 并发与基础 | `crossbeam-channel`, `serde`, `serde_json`, `thiserror`, `tracing`, `glam`, `lru` | 数学向量统一用 `glam`，错误类型统一用 `thiserror` |

---

## 4. 核心跨模块接口契约（冻结规范）

力工模型在 `M0-T2` 中必须优先落盘以下核心契约（位于 `crates/refcanvas-core/src/contract.rs`），后续所有 crate 仅围绕此契约对接：

```rust
// 1. 强类型标识，禁止裸传 u64 混淆
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AssetId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct BoardItemId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

// 2. 主线程 -> 后台 Worker 指令
pub enum BackendCommand {
    ScanDirectory { root: std::path::PathBuf, recursive: bool },
    RequestThumbnail { req_id: RequestId, asset_id: AssetId, target_edge: u32 },
    RequestFullOrTile { req_id: RequestId, asset_id: AssetId, tile_rect: Option<[u32; 4]> },
    CancelRequests { req_ids: Vec<RequestId> },
    ComputeColorMatch { req_id: RequestId, source: AssetId, reference: AssetId, lut_size: u32 },
    ExportCubeLut { path: std::path::PathBuf, lut_size: u32, data: Vec<[f32; 3]> },
    RunLocalScript { script_path: std::path::PathBuf, expected_sha256: String, timeout_ms: u64 },
}

// 3. 后台 Worker -> 主线程不可变事件（渲染线程每帧 try_recv 消费）
pub enum BackendEvent {
    ScanProgress { scanned: usize, indexed: usize },
    DirectoryUpdated { root: std::path::PathBuf },
    DecodedImageReady {
        req_id: RequestId,
        asset_id: AssetId,
        width: u32,
        height: u32,
        is_hdr: bool,
        /// SDR 为 RGBA8，HDR 为 RGBA16F 线性字节流
        pixels: std::sync::Arc<[u8]>,
        tile_rect: Option<[u32; 4]>,
    },
    ColorMatchReady { req_id: RequestId, lut_size: u32, lut_rgb: std::sync::Arc<[[f32; 3]]> },
    DisplayHdrChanged { is_hdr: bool, sdr_white_level_multiplier: f32, max_luminance_nits: f32 },
    BackendError { context: String, message: String },
}
```

- **渲染快照契约（`CanvasFrameSnapshot`）**：每帧由 `refcanvas-ui` + 应用状态生成只读结构体传给 `refcanvas-render`，包含相机变换（`pan`, `zoom`, `viewport`）、当前视口可见 `BoardItemRenderDesc`（位置、旋转、缩放、裁切 UV `[u0, v0, u1, v1]`、透明度、是否启用仿色 LUT 与分屏位置 `split_x`）、Figma 磁吸辅助线数组、选中框与像素吸色放大镜采样坐标。

---

## 5. 分里程碑原子任务单（M0 – M5）

### M0：工程脚手架、接口冻结与门禁（第 1–2 天）

#### `M0-T1`：初始化 Cargo Workspace 与依赖锁定
- **允许范围**：根目录 `Cargo.toml`、`rust-toolchain.toml`、7 个 crate 的 `Cargo.toml` 与空 `src/lib.rs` / `src/main.rs`。
- **实现要点**：
  - 建立第 3 节定义的 7 个 crate，严格配置单向依赖，严禁多余依赖。
  - 在根 `Cargo.toml` 统一配置 `[workspace.dependencies]` 与 `[workspace.lints.clippy]`（开启 `all = "warn"`）。
- **验收命令**：`cargo check --workspace` 零错误零警告通过。

#### `M0-T2`：冻结跨模块契约与领域基础类型
- **允许范围**：`crates/refcanvas-core/src/`。
- **实现要点**：
  - 实现 `contract.rs`（`AssetId`、`BoardItemId`、`BackendCommand`、`BackendEvent`、`CanvasFrameSnapshot`、`CameraDampingMode`）。
  - 定义 `AssetKind`（Image / ExrHdr / Video / Sequence / Model3D / Pdf / Note）与 `ColorSpaceTag`（Srgb / LinearScRgb / Rec2020Pq）。
  - 编写序列化往返单元测试。
- **验收命令**：`cargo test -p refcanvas-core`。

#### `M0-T3`：建立本地一键门禁脚本
- **允许范围**：`scripts/verify.ps1`、`.github/workflows/ci.yml`（可选）。
- **实现要点**：封装 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- **验收命令**：执行 `pwsh -File scripts/verify.ps1` 全绿退出码 0。

---

### M1：120fps 无限画布、LOD+LRU 显存池与中文字体（第 1–2 周）

#### `M1-T1`：`winit` + `wgpu`（DX12）渲染壳与 `egui-wgpu` 中文叠加层
- **允许范围**：`crates/refcanvas-render/`、`crates/refcanvas-ui/`、`crates/refcanvas-app/`。
- **实现要点**：
  - 使用 `winit`（v0.30 `ApplicationHandler`）创建主窗口，初始化 `wgpu` DX12 Device/Queue/Surface。
  - 集成 `egui-winit` 与 `egui-wgpu`，渲染通道分为两步：先执行画布 Pass，再叠加 `egui` UI Pass。
  - 实现 Windows 中文字体加载器：读取 `C:\Windows\Fonts\msyh.ttc` 注册到 `egui::FontDefinitions` 的 `Proportional` 族首位。
  - 顶部渲染简易状态栏（显示 FPS、当前后端 DX12、中文测试文案）。
- **验收标准**：`cargo run -p refcanvas-app` 启动窗口不闪退，窗口缩放不崩溃，中文清晰无方块，空载稳定达到显示器刷新率。

#### `M1-T2`：无限画布相机双模式手感与 2D 实例化 Quad 渲染
- **允许范围**：`crates/refcanvas-render/`、`crates/refcanvas-ui/`。
- **实现要点**：
  - 实现屏幕坐标 <-> 世界坐标精准映射，支持**光标锚定缩放**（缩放前后鼠标指向的世界点不动）。
  - 实现两种可切换相机阻尼模式：`SpringSmooth`（丝滑弹簧插值）与 `InstantZeroDamping`（零阻尼瞬时响应），顶部栏可一键切换对比。
  - 实现 `Space` 键弹簧聚焦选中项或全画布自适应居中。
  - 在 `refcanvas-render` 中编写实例化 2D Textured Quad WGSL 着色器，支持位置、旋转、缩放、裁切 UV 与棋盘格背景。
- **验收标准**：单元测试覆盖屏幕/世界坐标互转误差 `< 1e-4`；手动测试连续滚轮缩放光标锚点不漂移。

#### `M1-T3`：多线程异步图像解码与 LOD + LRU 显存纹理池
- **允许范围**：`crates/refcanvas-media/`、`crates/refcanvas-render/`、`crates/refcanvas-app/`。
- **实现要点**：
  - `refcanvas-media` 启动后台解码工作池（`rayon`），用 `zune-jpeg` 加速 JPEG，其余走 `image` crate，产出 256px/512px 缩略图与原图像素。
  - `refcanvas-render` 实现 `TexturePool`：维护 `lru::LruCache<TextureKey, GpuTextureEntry>` 与当前已用显存字节计数（默认预算 `1024 MB`，可配置）。
  - 视口裁剪 + LOD 选择：屏幕投影边长 `<= 384px` 绑定缩略图，放大进入视口时异步请求高清图；超出预算按 LRU 自动淘汰离屏纹理并释放 `wgpu::Texture`。
- **验收标准**：单元测试验证 `TexturePool` 超出预算时正确淘汰最久未用纹理且显存计数精确回收；拖拽本地图片进窗口可异步无卡顿上屏。

#### `M1-T4`：超大图 512×512 分块 Tiling 与百图性能压测
- **允许范围**：`crates/refcanvas-media/`、`crates/refcanvas-render/`、`crates/refcanvas-app/examples/`。
- **实现要点**：
  - 对宽或高 `> 4096px` 的超大图按 `512×512` 逻辑切块，仅对与当前视口相交的 Tile 发起解码与上传。
  - 编写压测示例 `bench_canvas_200`：在画布上铺设 200 张 4K 测试图，模拟连续缩放与平移，输出平均帧耗时、P99 帧耗时与显存峰值。
- **验收标准**：`cargo test --workspace` 通过；200 张测试图缩放平移期间主线程无阻塞，显存占用稳定受控在预算上限内。

---

### M2：磁盘原生索引、旧 SQLite 兼容与 Eagle 资产抽屉（第 3–4 周）

#### `M2-T1`：SQLite 数据层与旧版 `ref-canvas` 数据库兼容
- **允许范围**：`crates/refcanvas-core/src/db/`。
- **实现要点**：
  - 使用 `rusqlite`（开启 `WAL`、`foreign_keys = ON`、`synchronous = NORMAL`）与 `FTS5` 全文检索表。
  - 兼容旧仓库 `Legeo969/ref-canvas` 的核心表结构与字段语义（开始编码前从旧仓库导出真实 schema DDL 放进 `tests/fixtures/legacy_schema.sql` 作为兼容测试样本），提供无损升级迁移脚本（`PRAGMA user_version`）。
  - 严格遵守「只存路径与元数据、绝不复制用户源文件」原则。
- **验收标准**：`cargo test -p refcanvas-core -- db` 通过，旧 schema 样本库可无报错打开并完成查询。

#### `M2-T2`：大目录/NAS 并行扫描、增量监听、序列折叠与 Blake3 重连
- **允许范围**：`crates/refcanvas-core/src/scanner/`。
- **实现要点**：
  - 使用 `jwalk` 多线程扫描目录，支持 NAS/网络路径的温和并发上限配置与可取消令牌（`AtomicBool`）。
  - 实现图片序列折叠引擎：识别 `shot_0001.exr ~ shot_0120.exr` 等连续编号帧，在逻辑视图合并为单条 `Sequence` 资产并记录帧范围。
  - 使用 `blake3` 计算快速头部+尾部+文件大小指纹（大文件不全量读盘），当文件移动/改名导致路径断链时，在新扫描目录中按指纹自动重连元数据与白板引用。
  - 接入 `notify` 监听已挂载目录的新增/修改/删除事件并节流（debounce 300ms）入库。
- **验收标准**：单元测试覆盖序列折叠正则边界（补零位数、缺帧、混合目录）与文件改名移动后的指纹自动重连。

#### `M2-T3`：本地磁盘缩略图缓存与视口优先级调度器
- **允许范围**：`crates/refcanvas-media/src/cache/`、`crates/refcanvas-app/`。
- **实现要点**：
  - 在应用数据目录建立分级缩略图磁盘缓存（以 `blake3` 指纹 + `mtime` 为键，避免污染用户素材目录）。
  - 后台任务队列支持 LIFO / 视口优先调度：快速滚动列表时自动取消已滚出视口的旧 `RequestId`，杜绝队列堆积。
- **验收标准**：二次打开同目录缩略图命中磁盘缓存，不再重复解码原图；快速滚动时队列取消日志可验证。

#### `M2-T4`：Eagle 风格可折叠资产抽屉与悬停序列搓帧
- **允许范围**：`crates/refcanvas-ui/src/drawer/`、`crates/refcanvas-app/`。
- **实现要点**：
  - 按 `Tab` 键平滑展开/收起左侧 Eagle 资产抽屉（支持目录树、搜索框、标签/格式过滤）。
  - 实现虚拟滚动瀑布流/等高网格，仅渲染可见行以支撑万级素材目录。
  - 序列卡片支持鼠标左右悬停搓帧（Scrubbing），按指针相对卡片宽度映射目标帧号并请求预览。
  - 支持直接从抽屉拖拽资产甩入无限画布生成 `BoardItem`。
- **验收标准**：挂载含 5,000+ 文件的测试目录，抽屉滚动流畅无掉帧，序列悬停搓帧与拖拽入画布闭环跑通。

---

### M3：原生 scRGB 10-bit HDR 管线、EXR 解码与实时 3D LUT 仿色（第 5–6 周）

#### `M3-T1`：DXGI / DisplayConfig 显示器 HDR 与 SDR 白点倍率探测
- **允许范围**：`crates/refcanvas-win/src/display.rs`。
- **实现要点**：
  - 通过 `windows-rs` 调用 `IDXGIOutput6::GetDesc1` 获取当前窗口所在显示器的色彩空间（是否处于 HDR / ST2084）与最大亮度。
  - 调用 `DisplayConfigGetDeviceInfo`（`DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`）获取用户 Windows「SDR 内容亮度」滑块对应的精确白点倍率（`sdr_white_nits / 80.0`）。
  - 监听窗口跨屏移动与 `WM_DISPLAYCHANGE`，实时向主线程派发 `BackendEvent::DisplayHdrChanged`。
- **验收标准**：在 HDR 与非 HDR 环境下均可正确返回结构体而不 panic；调整 Windows SDR 亮度滑块时倍率读数随之变化。

#### `M3-T2`：scRGB `Rgba16Float` 交换链与 SDR/HDR 混排合成管线
- **允许范围**：`crates/refcanvas-render/src/hdr/`。
- **实现要点**：
  - 检测到显示器开启 HDR 且 DX12 Surface 支持时，自动配置 `TextureFormat::Rgba16Float` + `SurfaceColorSpace::ExtendedSrgbLinear`；否则回退标准 sRGB 交换链。
  - 在画布着色器与 `egui` 合成 Uniform 中注入 `sdr_white_level_multiplier`：普通 SDR 图片与 `egui` UI 乘以该倍率（先转线性再缩放），HDR/EXR 纹理保持线性高亮直通，禁用 `[0, 1]` 截断。
- **验收标准**：开启 Windows HDR 时，UI 亮度与系统原生软件一致（不发灰不刺眼），同时 EXR 高光区域突破 1.0 真实呈现高亮细节；关闭 HDR 自动无缝回退。

#### `M3-T3`：纯 Rust OpenEXR（`exr`）与 HDR 解码及曝光查看控制
- **允许范围**：`crates/refcanvas-media/src/hdr_decode.rs`、`crates/refcanvas-render/`、`crates/refcanvas-ui/`。
- **实现要点**：
  - 使用纯 Rust `exr` crate 解码半精度/单精度多通道 OpenEXR（默认提取 RGBA，支持跳过异常通道安全降级），以及 Radiance `.hdr` 解码，输出 `RGBA16F` 线性像素流。
  - 在画布着色器中增加实时曝光（EV 滑块）、Gamma 与色调映射模式切换（Linear 直通 / ACES / Reinhard）。
- **验收标准**：单元测试加载标准 EXR 样本验证线性像素值范围 `> 1.0` 保留完整；画布内拖动 EV 滑块 0 延迟响应。

#### `M3-T4`：参考图仿色拟合、`.cube` LUT 导出与示波器统计
- **允许范围**：`crates/refcanvas-color/src/`。
- **实现要点**：
  - 实现基于统计/直方图与色彩空间（Lab / OKLab）转换的参考图仿色拟合算法，使用 `rayon` 多核并行计算。
  - 支持生成并导出符合 DaVinci Resolve 规范的 33×33×33 与 65×65×65 `.cube` 3D LUT 文件，同时支持解析外部 `.cube` 文件。
  - 实现直方图、RGB 波形与矢量示波器采样统计函数，供 UI/GPU 绘制。
- **验收标准**：`cargo test -p refcanvas-color` 验证 `.cube` 导出->解析往返误差 `< 1e-5`，且导出文件格式严格符合 Adobe/Resolve `.cube` 规范头（`LUT_3D_SIZE`、`DOMAIN_MIN/MAX`）。

#### `M3-T5`：GPU 3D LUT 硬件三线性插值与按 `M` 原地仿色分屏
- **允许范围**：`crates/refcanvas-render/`、`crates/refcanvas-ui/`。
- **实现要点**：
  - 在 `refcanvas-render` 中将 33³/65³ LUT 上传为 `wgpu::TextureDimension::D3`（`Rgba16Float`）并启用硬件 `FilterMode::Linear` 三线性采样。
  - 在画布着色器中支持 `lut_strength`（0.0–1.0）与 `split_x` 分屏线：左侧原图、右侧 LUT 实时效果。
  - 在 `refcanvas-ui` 中绑定快捷键 `M`：原地弹出仿色对比浮层、拖动分屏杆与一键导出 `.cube` 按钮。
- **验收标准**：拖动仿色强度与分屏滑块时全程满帧无重算卡顿，导出 `.cube` 可直接被外部工具加载。

---

### M4：PureRef + Figma 手感闭环、Win32 原生能力与多窗口（第 7–8 周）

#### `M4-T1`：PureRef 无模式手势、径向菜单、Figma 磁吸与 Markdown 便签
- **允许范围**：`crates/refcanvas-ui/src/interaction/`。
- **实现要点**：
  - **右键 8 方向径向菜单**：按住右键拖动超过死区立即扇形展开常用操作，松开即触发，减少面板遮挡。
  - **无模式裁切（按住 `C` 拖拽）**：直接更新 `BoardItem` 裁切 UV，支持无损还原。
  - **像素放大镜吸色（按住 `S`）**：在光标旁渲染局部像素网格放大镜，实时显示 sRGB/Hex/线性浮点值，单击复制色值。
  - **Figma 磁吸排版**：拖动/缩放参考图时计算邻近图层的边/中心对齐与等间距吸附，向渲染快照输出洋红色/青色磁吸辅助线。
  - **轻量 Markdown 便签**：白板内可新建便签卡片，默认渲染 Markdown 预览，双击切纯文本编辑（避开 `egui` 复杂富文本坑）。
- **验收标准**：磁吸对齐与无损裁切 UV 算法具备完整单元测试；所有手势均不互相冲突且无需切换繁琐工具栏模式。

#### `M4-T2`：透明鼠标穿透、置顶防抢焦点与多独立白板窗口
- **允许范围**：`crates/refcanvas-win/src/window.rs`、`crates/refcanvas-app/`。
- **实现要点**：
  - 通过 `windows-rs` 动态切换 `WS_EX_LAYERED | WS_EX_TRANSPARENT` 与置顶标志（`HWND_TOPMOST`），实现真正穿透到底层 Blender/PS 的悬浮参考窗。
  - 实现「按住 `Alt` 临时接管交互、松开恢复直通穿透」的状态机，并避免窗口置顶切换时粗暴抢占底层软件焦点。
  - 在 `refcanvas-app` 中支持创建多个独立 `winit` 白板窗口，共享同一 `wgpu::Device`、`TexturePool` 与后台 Worker 线程池。
- **验收标准**：开启透明穿透后鼠标点击可直达底层桌面/软件，按住 `Alt` 可拖动/缩放白板，多窗口同开显存不翻倍。

#### `M4-T3`：全局热键、截图/剪贴板捕获、回收站与 OLE 源文件拖出
- **允许范围**：`crates/refcanvas-win/src/shell.rs`、`crates/refcanvas-app/`。
- **实现要点**：
  - 注册 Windows 全局热键（`RegisterHotKey`），支持全局呼出/隐藏白板、区域截图与一键粘贴剪贴板图片到画布。
  - 文件删除操作统一走 `trash` crate 移入 Windows 回收站，严禁默认物理永久删除。
  - 实现 Win32 OLE `IDropSource` + `IDataObject`（`CF_HDROP`），允许把白板或抽屉中的参考图直接以真实磁盘路径拖出到 Blender、Photoshop、DaVinci Resolve 等外部软件。
- **验收标准**：从 RefCanvas 拖出图片到 Windows 资源管理器或画图/PS 可直接打开源文件；删除测试文件后可在系统回收站找回。

#### `M4-T4`：FFmpeg 子进程封装与 Job Object 本地脚本安全沙箱
- **允许范围**：`crates/refcanvas-media/src/ffmpeg.rs`、`crates/refcanvas-win/src/sandbox.rs`。
- **实现要点**：
  - 封装 `ffprobe` 元数据解析（时长、帧率、分辨率、色彩空间）与 `ffmpeg` 首帧/抽帧缩略图及图片序列转 MP4 导出。
  - `refcanvas-win` 实现本地 Python/PowerShell 脚本运行器：运行前强制校验脚本 `sha256`，将子进程绑定到 Windows Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），超时自动销毁整个进程树。
- **验收标准**：模拟死循环子脚本触发超时后，父进程与所有衍生子进程均被 Job Object 彻底清理无残留。

---

### M5：3D/文档预览、浏览器扩展桥接与发布打包（第 9–10 周）

#### `M5-T1`：3D 模型（glTF/OBJ/STL）与 PDF/压缩包预览
- **允许范围**：`crates/refcanvas-media/src/preview_3d_doc.rs`、`crates/refcanvas-render/src/viewer_3d.rs`。
- **实现要点**：
  - 使用 `gltf`、`tobj`、`stl_io` 加载网格数据，在 `refcanvas-render` 中提供基础 PBR/MatCap 离屏缩略图渲染与画布内双击旋转查看器（FBX 通过 feature flag 可选对接 `ufbx`）。
  - 使用 `pdfium-render` 渲染 PDF 首页缩略图与多页翻页预览，使用 `zip` 读取压缩包内嵌预览图。
- **验收标准**：加载标准 `.glb` / `.obj` / `.pdf` 样本可正常生成缩略图并交互预览。

#### `M5-T2`：对接 Chrome/Edge 网页捕获扩展（本地 HTTP Loopback）
- **允许范围**：`crates/refcanvas-app/src/bridge_http.rs`。
- **实现要点**：
  - 在独立后台线程启动仅绑定 `127.0.0.1` 的轻量 HTTP 服务（`tiny_http`），复用旧仓库 `extensions/browser-capture` MV3 扩展的通信协议，将网页捕获的图片/来源 URL 直接落盘至用户指定目录并推送到当前画布。
  - 增加固定本地 Token 校验与 CORS 白名单，防止任意网页 CSRF 调用。
- **验收标准**：使用 `curl` / 现有浏览器扩展发送捕获请求，画布实时收到新参考图且附带来源 URL 元数据。

#### `M5-T3`：Release 瘦身优化与 Windows 安装包/便携包构建
- **允许范围**：根目录 `Cargo.toml`（`[profile.release]`）、打包脚本 `scripts/package.ps1`。
- **实现要点**：
  - 配置 `lto = "thin"`、`codegen-units = 1`、`strip = true`、`panic = "abort"` 压低二进制体积。
  - 编写打包脚本生成便携 ZIP 与 NSIS/WiX 安装包，附带 `SHA256SUMS.txt` 校验清单。
- **验收标准**：Release 二进制体积与冷启动耗时记录归档，便携包在干净 Windows 环境下双击即用。

---

## 6. 给力工模型的标准派单 Prompt 模板（复制即用）

每次让力工模型执行下一张任务单时，只需把下面模板中的占位符替换为当前任务编号即可：

```text
你正在执行 RefCanvas Next（纯 Rust 原生重构）项目，请严格遵守《RefCanvas-Next-Rust-Execution-Plan.md》第 2 节的【全局铁律】、第 3 节的【单向依赖矩阵】和第 4 节的【核心接口契约】。

本次仅执行任务单：【例如：M1-T2 无限画布相机双模式手感与 2D 实例化 Quad 渲染】

硬性约束：
1. 只允许修改本任务单声明的 Crate 范围，严禁顺手重构其他模块或擅自修改冻结契约。
2. 严禁引入 tokio 或全局 Arc<Mutex<AppState>>。
3. 实现完成后，必须运行该任务单指定的 cargo 验收命令以及 `cargo clippy --workspace --all-targets -- -D warnings`，确保 0 错误 0 警告。
4. 完成后只需汇报：修改/新增的文件清单、关键实现决策、以及验收命令的实际运行结果。
```
