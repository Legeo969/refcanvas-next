//! 浏览器扩展本地 HTTP Loopback 桥接（对应执行计划书 M5-T2）。
//!
//! 设计要点（严格遵守执行计划书 2.1 / 2.2 条）：
//! - 仅在**独立后台线程**里运行轻量 `tiny_http` 服务，只绑定 `127.0.0.1`，**不引入 tokio**；
//! - 捕获结果通过 `crossbeam-channel` 回传渲染线程（[`BridgeEvent`]），渲染线程每帧
//!   `try_recv()` 非阻塞消费后落进白板与索引库，不使用全局 `Arc<Mutex<AppState>>`；
//! - 固定本地 Token 校验 + CORS 白名单：任意网页无法在用户不知情时把图片塞进画布；
//! - 落盘到用户指定目录（`REFCANVAS_CAPTURE_DIR` 或 `%LOCALAPPDATA%/RefCanvasNext/captures`），
//!   并在图片旁写入 `<文件名>.source.json` 附带来源 URL 元数据。
//!
//! 通信协议（与旧仓库 `extensions/browser-capture` MV3 扩展保持一致）：
//! - `GET  /ping`              → `200 {"ok":true,"app":"refcanvas-next","version":"0.1.0"}`
//! - `POST /capture`           → 捕获一张图片（JSON 或原始二进制两种提交方式）
//! - `OPTIONS *`               → `204` + CORS 预检响应头
//!
//! `POST /capture` 支持的提交方式：
//! 1. `Content-Type: application/json`
//!    `{"token":"…","image_base64":"…","source_url":"https://…","title":"…","filename":"a.png"}`
//!    （`image_base64` 也接受 `data:image/png;base64,…` 形式的 data URL；`token` 可放
//!    请求头 `X-RefCanvas-Token` 或查询串 `?token=…`）
//! 2. 原始二进制：`Content-Type: image/*`，图片字节即请求体，来源 URL 放在
//!    `X-Source-Url` 请求头，标题放在 `X-Title` 请求头（便于 `curl` 直接联调）。

use std::fmt;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::App;

/// 默认回环端口（可用 `REFCANVAS_BRIDGE_PORT` 覆盖）。
pub const DEFAULT_BRIDGE_PORT: u16 = 47821;
/// 桥接只监听 IPv4 回环地址，绝不对外网暴露。
pub const BRIDGE_BIND_ADDR: &str = "127.0.0.1";
/// 扩展携带本地 Token 的请求头字段。
pub const TOKEN_HEADER: &str = "X-RefCanvas-Token";
/// 携带来源 URL 的请求头字段。
pub const SOURCE_URL_HEADER: &str = "X-Source-Url";
/// 携带标题的请求头字段。
pub const TITLE_HEADER: &str = "X-Title";
/// 单次捕获请求体上限（64 MiB）。
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
/// 桥接配置文件（Token / 端口 / 捕获目录）。
pub const BRIDGE_CONFIG_FILE: &str = "bridge.json";
/// 捕获目录环境变量。
pub const CAPTURE_DIR_ENV: &str = "REFCANVAS_CAPTURE_DIR";
/// 端口环境变量。
pub const BRIDGE_PORT_ENV: &str = "REFCANVAS_BRIDGE_PORT";
/// 允许的 Origin 前缀：浏览器扩展页面与本机调试页面。
const ALLOWED_ORIGIN_PREFIXES: [&str; 5] = [
    "chrome-extension://",
    "edge-extension://",
    "moz-extension://",
    "http://127.0.0.1",
    "http://localhost",
];

/// 桥接错误。
#[derive(Debug)]
pub enum BridgeError {
    /// 端口绑定失败。
    Bind(String),
    /// 运行期 HTTP 错误。
    Http(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind(message) => write!(f, "桥接端口绑定失败: {message}"),
            Self::Http(message) => write!(f, "桥接 HTTP 错误: {message}"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// 桥接设置（持久化在 `%LOCALAPPDATA%/RefCanvasNext/bridge.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSettings {
    /// 本地 Token（CSRF 防护）。
    pub token: String,
    /// 回环端口（`0` 表示由系统分配临时端口，仅测试使用）。
    pub port: u16,
    /// 捕获图片落盘目录。
    pub capture_dir: PathBuf,
}

impl BridgeSettings {
    /// 读取配置；缺失或损坏时生成新 Token 并写回磁盘。
    pub fn load_or_create(config_dir: &Path, default_capture_dir: &Path) -> Self {
        let path = config_dir.join(BRIDGE_CONFIG_FILE);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            let token = value
                .get("token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !token.is_empty() {
                let port = std::env::var(BRIDGE_PORT_ENV)
                    .ok()
                    .and_then(|raw| raw.parse::<u16>().ok())
                    .or_else(|| value.get("port").and_then(Value::as_u64).map(|p| p as u16))
                    .unwrap_or(DEFAULT_BRIDGE_PORT);
                let capture_dir = std::env::var_os(CAPTURE_DIR_ENV)
                    .map(PathBuf::from)
                    .or_else(|| {
                        value
                            .get("capture_dir")
                            .and_then(Value::as_str)
                            .map(PathBuf::from)
                    })
                    .unwrap_or_else(|| default_capture_dir.to_path_buf());
                return Self {
                    token,
                    port,
                    capture_dir,
                };
            }
        }
        let settings = Self {
            token: generate_token(),
            port: std::env::var(BRIDGE_PORT_ENV)
                .ok()
                .and_then(|raw| raw.parse::<u16>().ok())
                .unwrap_or(DEFAULT_BRIDGE_PORT),
            capture_dir: std::env::var_os(CAPTURE_DIR_ENV)
                .map(PathBuf::from)
                .unwrap_or_else(|| default_capture_dir.to_path_buf()),
        };
        let _ = std::fs::create_dir_all(config_dir);
        let payload = json!({
            "token": settings.token,
            "port": settings.port,
            "capture_dir": settings.capture_dir.to_string_lossy(),
        });
        let _ = std::fs::write(&path, payload.to_string());
        settings
    }
}

/// 生成 32 位十六进制本地 Token（blake3 混合时间、进程号与计数）。
pub fn generate_token() -> String {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{nanos}-{}-{counter}", std::process::id());
    let hash = blake3::hash(seed.as_bytes()).to_hex().to_string();
    hash[..32].to_string()
}

/// 恒定时间比较 Token（避免计时侧信道）。
pub fn token_matches(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 浏览器捕获事件（后台线程 -> 渲染线程，经 `crossbeam-channel` 传递）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeEvent {
    /// 已落盘的图片路径。
    pub path: PathBuf,
    /// 网页来源 URL（元数据）。
    pub source_url: Option<String>,
    /// 网页标题 / 图片说明。
    pub title: Option<String>,
    /// 图片字节数。
    pub byte_len: usize,
}

/// 本地 HTTP 桥接服务句柄。
pub struct BridgeServer {
    addr: SocketAddr,
    token: Arc<String>,
    capture_dir: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl BridgeServer {
    /// 在独立后台线程启动服务；`events` 用于把捕获结果回传渲染线程。
    ///
    /// `settings.port == 0` 时由系统分配端口（[`BridgeServer::port`] 返回真实端口）。
    pub fn spawn(
        settings: &BridgeSettings,
        events: Sender<BridgeEvent>,
    ) -> Result<Self, BridgeError> {
        let bind = format!("{BRIDGE_BIND_ADDR}:{}", settings.port);
        let server = Server::http(bind.as_str())
            .map_err(|err| BridgeError::Bind(format!("{bind}: {err}")))?;
        let addr = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| BridgeError::Bind("非 IP 监听地址".to_string()))?;
        let token = Arc::new(settings.token.clone());
        let capture_dir = settings.capture_dir.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_token = Arc::clone(&token);
        let thread_dir = capture_dir.clone();
        let handle = std::thread::Builder::new()
            .name("refcanvas-bridge-http".to_string())
            .spawn(move || serve(server, thread_token, thread_dir, events, thread_stop))
            .map_err(|err| BridgeError::Http(format!("启动桥接线程失败: {err}")))?;
        Ok(Self {
            addr,
            token,
            capture_dir,
            stop,
            handle: Some(handle),
        })
    }

    /// 实际监听端口。
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// 基础 URL（`http://127.0.0.1:<port>`）。
    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.addr.ip(), self.port())
    }

    /// 本地 Token（供扩展设置页填写）。
    pub fn token(&self) -> &str {
        self.token.as_str()
    }

    /// 捕获落盘目录。
    pub fn capture_dir(&self) -> &Path {
        &self.capture_dir
    }

    /// 停止服务并等待后台线程退出。
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BridgeServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 后台线程主循环：每 200ms 醒来检查停止标志，避免退出时卡死。
fn serve(
    server: Server,
    token: Arc<String>,
    capture_dir: PathBuf,
    events: Sender<BridgeEvent>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::SeqCst) {
        match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(request)) => handle_request(request, &token, &capture_dir, &events),
            Ok(None) => {}
            Err(_) => break,
        }
    }
}

/// 单个请求的上下文（便于测试与复用）。
struct RequestContext<'a> {
    token: &'a str,
    capture_dir: &'a Path,
    events: &'a Sender<BridgeEvent>,
}

fn handle_request(request: Request, token: &str, capture_dir: &Path, events: &Sender<BridgeEvent>) {
    let ctx = RequestContext {
        token,
        capture_dir,
        events,
    };
    let origin = header_value(&request, "Origin");
    let cors = match origin.as_deref() {
        Some(origin) if !origin_allowed(origin) => {
            let _ = respond_json(request, 403, &error_body("origin not allowed"), None);
            return;
        }
        Some(origin) => Some(origin.to_string()),
        None => None,
    };
    let url = request.url().to_string();
    let (path, query) = split_url(&url);
    let method = request.method().clone();
    match (method, path) {
        (Method::Options, _) => {
            let _ = respond_empty(request, 204, cors.as_deref());
        }
        (Method::Get, "/ping") => {
            let body = json!({
                "ok": true,
                "app": "refcanvas-next",
                "version": env!("CARGO_PKG_VERSION"),
            });
            let _ = respond_json(request, 200, &body, cors.as_deref());
        }
        (Method::Post, "/capture") => {
            handle_capture(request, &ctx, query, cors.as_deref());
        }
        (_, "/capture") | (_, "/ping") => {
            let _ = respond_json(
                request,
                405,
                &error_body("method not allowed"),
                cors.as_deref(),
            );
        }
        _ => {
            let _ = respond_json(request, 404, &error_body("not found"), cors.as_deref());
        }
    }
}

/// 处理 `POST /capture`：鉴权 -> 解析图片 -> 落盘 -> 广播事件。
fn handle_capture(
    mut request: Request,
    ctx: &RequestContext<'_>,
    query: Option<&str>,
    cors: Option<&str>,
) {
    if let Some(length) = request.body_length()
        && length > MAX_CAPTURE_BYTES
    {
        let _ = respond_json(request, 413, &error_body("capture payload too large"), cors);
        return;
    }
    let mut body = Vec::new();
    if let Err(err) = request
        .as_reader()
        .take(MAX_CAPTURE_BYTES as u64 + 1)
        .read_to_end(&mut body)
    {
        let _ = respond_json(
            request,
            400,
            &error_body(&format!("read body failed: {err}")),
            cors,
        );
        return;
    }
    if body.len() > MAX_CAPTURE_BYTES {
        let _ = respond_json(request, 413, &error_body("capture payload too large"), cors);
        return;
    }

    let content_type = header_value(&request, "Content-Type").unwrap_or_default();
    let header_token = header_value(&request, TOKEN_HEADER);
    let query_token = query
        .and_then(|q| query_param(q, "token"))
        .map(percent_decode);
    let header_source = header_value(&request, SOURCE_URL_HEADER);
    let header_title = header_value(&request, TITLE_HEADER);

    // JSON 提交方式：图片以 base64 放在 body 里，Token 也可放在 body 字段。
    let mut parsed: Option<CapturedPayload> = None;
    let mut body_token: Option<String> = None;
    let mut body_error: Option<String> = None;
    if content_type
        .to_ascii_lowercase()
        .contains("application/json")
    {
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) => {
                body_token = value
                    .get("token")
                    .and_then(Value::as_str)
                    .map(|token| token.to_string());
                match parse_json_payload(&value) {
                    Ok(payload) => parsed = Some(payload),
                    Err(message) => body_error = Some(message),
                }
            }
            Err(err) => body_error = Some(format!("invalid json: {err}")),
        }
    }

    // 鉴权：请求头 / 查询串 / JSON body 三选一。
    let provided = header_token
        .or(query_token)
        .or(body_token)
        .unwrap_or_default();
    if !token_matches(ctx.token, &provided) {
        let _ = respond_json(request, 401, &error_body("invalid token"), cors);
        return;
    }
    if let Some(message) = body_error {
        let _ = respond_json(request, 400, &error_body(&message), cors);
        return;
    }

    let payload = match parsed {
        Some(payload) => payload,
        None => CapturedPayload {
            bytes: body,
            source_url: header_source,
            title: header_title,
            filename: None,
        },
    };
    let Some(extension) = image_extension(&payload.bytes) else {
        let _ = respond_json(
            request,
            415,
            &error_body("unsupported or invalid image payload"),
            cors,
        );
        return;
    };
    if let Err(err) = std::fs::create_dir_all(ctx.capture_dir) {
        let _ = respond_json(
            request,
            500,
            &error_body(&format!("create capture dir failed: {err}")),
            cors,
        );
        return;
    }
    let file_name = capture_file_name(
        payload.filename.as_deref(),
        payload.title.as_deref(),
        extension,
    );
    let target = ctx.capture_dir.join(&file_name);
    if let Err(err) = std::fs::write(&target, &payload.bytes) {
        let _ = respond_json(
            request,
            500,
            &error_body(&format!("write capture failed: {err}")),
            cors,
        );
        return;
    }
    // 来源 URL 元数据旁挂落盘（应用重启后仍可追溯）。
    let sidecar = ctx.capture_dir.join(format!("{file_name}.source.json"));
    let meta = json!({
        "source_url": payload.source_url,
        "title": payload.title,
        "captured_at_ms": now_ms(),
        "bytes": payload.bytes.len(),
    });
    let _ = std::fs::write(&sidecar, meta.to_string());

    let event = BridgeEvent {
        path: target.clone(),
        source_url: payload.source_url.clone(),
        title: payload.title.clone(),
        byte_len: payload.bytes.len(),
    };
    let delivered = ctx.events.send(event).is_ok();
    let body = json!({
        "ok": true,
        "path": target.to_string_lossy(),
        "bytes": payload.bytes.len(),
        "source_url": payload.source_url,
        "title": payload.title,
        "delivered": delivered,
    });
    let _ = respond_json(request, 200, &body, cors);
}

/// 解析后的捕获内容。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapturedPayload {
    bytes: Vec<u8>,
    source_url: Option<String>,
    title: Option<String>,
    filename: Option<String>,
}

/// 解析 JSON 形式的捕获请求（图片为 base64 或 data URL）。
fn parse_json_payload(value: &Value) -> Result<CapturedPayload, String> {
    let encoded = value
        .get("image_base64")
        .and_then(Value::as_str)
        .or_else(|| value.get("image_data_url").and_then(Value::as_str))
        .or_else(|| value.get("image").and_then(Value::as_str))
        .ok_or_else(|| "missing image_base64 field".to_string())?;
    let bytes = decode_data_url_or_base64(encoded)?;
    let text_field = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| text.to_string())
    };
    Ok(CapturedPayload {
        bytes,
        source_url: text_field("source_url").or_else(|| text_field("sourceUrl")),
        title: text_field("title"),
        filename: text_field("filename"),
    })
}

/// 解码 data URL（`data:image/png;base64,…`）或裸 base64。
pub fn decode_data_url_or_base64(input: &str) -> Result<Vec<u8>, String> {
    let payload = match input.split_once(";base64,") {
        Some((_, rest)) => rest,
        None => input,
    };
    decode_base64(payload).ok_or_else(|| "invalid base64 image payload".to_string())
}

/// 宽容的 base64 解码：忽略空白与 `=` 填充，兼容 URL-safe 字母表。
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => continue,
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// 按魔数判断图片扩展名（决定落盘文件名）。
pub fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else {
        None
    }
}

/// 校验 Origin 是否在 CORS 白名单内（浏览器扩展页面 / 本机调试页面）。
pub fn origin_allowed(origin: &str) -> bool {
    let lower = origin.trim().to_ascii_lowercase();
    ALLOWED_ORIGIN_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

fn sanitize_stem(input: &str) -> Option<String> {
    let cleaned: String = input
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// 生成不冲突的落盘文件名：`<标题>-<时间戳>.<扩展名>`。
fn capture_file_name(filename: Option<&str>, title: Option<&str>, extension: &str) -> String {
    let stem = filename
        .and_then(|name| {
            let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
            let base = base.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(base);
            sanitize_stem(base)
        })
        .or_else(|| title.and_then(sanitize_stem))
        .unwrap_or_else(|| "capture".to_string());
    format!("{stem}-{}.{extension}", now_ms())
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis())
        .unwrap_or(0)
}

fn split_url(url: &str) -> (&str, Option<&str>) {
    match url.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (url, None),
    }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16)
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header_value(request: &Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| String::from_utf8_lossy(header.value.as_bytes()).into_owned())
}

fn error_body(message: &str) -> Value {
    json!({ "ok": false, "error": message })
}

fn cors_headers(origin: Option<&str>) -> Vec<Header> {
    let Some(origin) = origin else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    for (name, value) in [
        ("Access-Control-Allow-Origin", origin.to_string()),
        ("Vary", "Origin".to_string()),
        (
            "Access-Control-Allow-Headers",
            format!("Content-Type, {TOKEN_HEADER}, {SOURCE_URL_HEADER}, {TITLE_HEADER}"),
        ),
        (
            "Access-Control-Allow-Methods",
            "GET, POST, OPTIONS".to_string(),
        ),
        ("Access-Control-Max-Age", "600".to_string()),
    ] {
        if let Ok(header) = Header::from_bytes(name.as_bytes(), value.as_bytes()) {
            headers.push(header);
        }
    }
    headers
}

fn respond_json(
    request: Request,
    status: u16,
    body: &Value,
    origin: Option<&str>,
) -> Result<(), std::io::Error> {
    let mut response = Response::from_string(body.to_string())
        .with_status_code(status)
        .with_header(
            Header::from_bytes(
                &b"Content-Type"[..],
                &b"application/json; charset=utf-8"[..],
            )
            .unwrap_or_else(|_| Header::from_bytes(&b"X-Pad"[..], &b"1"[..]).expect("static")),
        );
    for header in cors_headers(origin) {
        response.add_header(header);
    }
    request.respond(response)
}

fn respond_empty(
    request: Request,
    status: u16,
    origin: Option<&str>,
) -> Result<(), std::io::Error> {
    let mut response = Response::empty(status);
    for header in cors_headers(origin) {
        response.add_header(header);
    }
    request.respond(response)
}

// ---------------------------------------------------------------------------
// 应用层接线：渲染线程每帧消费捕获事件并放进白板
// ---------------------------------------------------------------------------

impl App {
    /// 启动本地 HTTP 桥接（失败只记录状态栏，不阻塞主流程）。
    pub fn start_bridge(&mut self) {
        let config_dir = crate::library::data_dir();
        let capture_dir = config_dir.join("captures");
        let settings = BridgeSettings::load_or_create(&config_dir, &capture_dir);
        let (tx, rx) = crossbeam_channel::unbounded();
        match BridgeServer::spawn(&settings, tx) {
            Ok(server) => {
                let message = format!(
                    "浏览器桥接已启动：{}（Token {}，捕获目录 {}）",
                    server.base_url(),
                    server.token(),
                    server.capture_dir().display()
                );
                println!("{message}");
                self.bridge = Some(server);
                self.bridge_rx = Some(rx);
                self.set_status(message);
            }
            Err(err) => {
                eprintln!("浏览器桥接启动失败: {err}");
                self.set_status(format!("浏览器桥接启动失败: {err}"));
            }
        }
    }

    /// 非阻塞消费浏览器捕获事件（渲染线程每帧调用）。
    pub fn drain_bridge_events(&mut self) {
        let Some(rx) = self.bridge_rx.as_ref() else {
            return;
        };
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        for event in events {
            self.accept_bridge_capture(event);
        }
    }

    /// 把一张浏览器捕获的图片贴到主窗口画布，并记录来源 URL 元数据。
    fn accept_bridge_capture(&mut self, event: BridgeEvent) {
        let natural = match refcanvas_media::image_dimensions(&event.path) {
            Ok(natural) => natural,
            Err(err) => {
                self.set_status(format!("无法读取捕获图片 {}: {err}", event.path.display()));
                return;
            }
        };
        if let Some(library) = self.library.as_mut() {
            match library.index_file(&event.path, natural) {
                Ok(_) => self.library_revision = self.library_revision.wrapping_add(1),
                Err(err) => eprintln!("索引捕获图片失败 {}: {err}", event.path.display()),
            }
        }
        let Some(window_id) = self.primary_window_id() else {
            return;
        };
        let Some(bw) = self.windows.get_mut(&window_id) else {
            return;
        };
        let asset =
            bw.board
                .add_asset_with_source(event.path.clone(), natural, event.source_url.clone());
        self.paths.insert(asset, event.path.clone());
        let center = bw.camera.pan();
        let item = bw.board.add_item(asset, center);
        bw.board.select(Some(item));
        let name = event
            .title
            .clone()
            .or_else(|| {
                event
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "捕获图片".to_string());
        // 来源 URL 已写进白板资产表，这里读回一次用于状态栏提示。
        let source = bw
            .board
            .source_url(asset)
            .map(|url| format!(" ← {url}"))
            .unwrap_or_default();
        bw.status_message = Some(format!(
            "已捕获 {name}（{}×{}，{} KB）{source}",
            natural[0],
            natural[1],
            event.byte_len / 1024
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-app-bridge-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        refcanvas_media::encode_png(&refcanvas_media::gradient_rgb(width, height))
            .expect("encode png")
    }

    /// 极简 HTTP/1.1 客户端：返回 (状态码, 响应体)。
    fn http_request(port: u16, raw: &str, body: &[u8]) -> (u16, String) {
        let mut stream = TcpStream::connect((BRIDGE_BIND_ADDR, port)).expect("connect bridge");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("set read timeout");
        stream.write_all(raw.as_bytes()).expect("write headers");
        stream.write_all(body).expect("write body");
        stream.flush().expect("flush");
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        let text = String::from_utf8_lossy(&response).into_owned();
        let status = text
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, text)
    }

    fn recv_event(events: &crossbeam_channel::Receiver<BridgeEvent>) -> Option<BridgeEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(event) => return Some(event),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }

    #[test]
    fn token_generation_is_hex_and_unique() {
        let first = generate_token();
        let second = generate_token();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert!(token_matches(&first, &first));
        assert!(!token_matches(&first, &second));
        assert!(!token_matches("", ""));
    }

    #[test]
    fn base64_and_data_url_decoding() {
        let bytes = png_bytes(8, 4);
        let encoded = base64_encode(&bytes);
        assert_eq!(decode_base64(&encoded).expect("decode"), bytes);
        let data_url = format!("data:image/png;base64,{encoded}");
        assert_eq!(
            decode_data_url_or_base64(&data_url).expect("decode data url"),
            bytes
        );
        assert!(decode_base64("not base64 !!").is_none());
        // 忽略空白与 URL-safe 字母表。
        assert_eq!(decode_base64("aGVs\nbG8=").expect("decode"), b"hello");
        assert_eq!(decode_base64("-_8").expect("decode"), vec![0xFB, 0xFF]);
    }

    /// 测试用 base64 编码（与解码器配对验证）。
    fn base64_encode(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
            let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
            let triple = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(triple & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn image_magic_detection() {
        assert_eq!(image_extension(&png_bytes(2, 2)), Some("png"));
        assert_eq!(image_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_extension(b"GIF89a...."), Some("gif"));
        assert_eq!(image_extension(b"RIFF0000WEBP...."), Some("webp"));
        assert_eq!(image_extension(b"BM0000"), Some("bmp"));
        assert_eq!(image_extension(b"hello world"), None);
    }

    #[test]
    fn cors_origin_allowlist() {
        assert!(origin_allowed("chrome-extension://abcdefghijklmnop"));
        assert!(origin_allowed("edge-extension://abcdefghijklmnop"));
        assert!(origin_allowed("http://127.0.0.1:5173"));
        assert!(origin_allowed("http://localhost:3000"));
        assert!(!origin_allowed("https://evil.example.com"));
        assert!(!origin_allowed("null"));
    }

    #[test]
    fn json_payload_parsing_extracts_metadata() {
        let bytes = png_bytes(4, 4);
        let value = json!({
            "image_data_url": format!("data:image/png;base64,{}", base64_encode(&bytes)),
            "source_url": "https://example.com/art",
            "title": "Concept Art",
            "filename": "C:\\tmp\\art.png",
        });
        let payload = parse_json_payload(&value).expect("parse payload");
        assert_eq!(payload.bytes, bytes);
        assert_eq!(
            payload.source_url.as_deref(),
            Some("https://example.com/art")
        );
        assert_eq!(payload.title.as_deref(), Some("Concept Art"));
        assert_eq!(payload.filename.as_deref(), Some("C:\\tmp\\art.png"));

        let empty = json!({ "title": "x" });
        assert!(parse_json_payload(&empty).is_err());
    }

    #[test]
    fn capture_file_name_uses_sanitized_stem() {
        let name = capture_file_name(Some("../../etc/passwd.png"), None, "png");
        assert!(name.starts_with("passwd-"), "got {name}");
        assert!(name.ends_with(".png"));
        let name = capture_file_name(None, Some("网页 图片/标题"), "jpg");
        assert!(!name.contains('/') && !name.contains('\\'), "got {name}");
        assert!(name.ends_with(".jpg"));
        let name = capture_file_name(None, None, "png");
        assert!(name.starts_with("capture-"));
    }

    #[test]
    fn bridge_server_accepts_raw_binary_capture_with_token() {
        let dir = temp_dir("raw");
        let capture_dir = dir.join("captures");
        let settings = BridgeSettings {
            token: generate_token(),
            port: 0,
            capture_dir: capture_dir.clone(),
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let server = BridgeServer::spawn(&settings, tx).expect("spawn bridge");
        assert_ne!(server.port(), 0);
        assert!(server.base_url().starts_with("http://127.0.0.1:"));

        let png = png_bytes(16, 12);
        let head = format!(
            "POST /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: image/png\r\n{TOKEN_HEADER}: {}\r\n{SOURCE_URL_HEADER}: https://example.com/pic\r\n{TITLE_HEADER}: My Pic\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            settings.token,
            png.len()
        );
        let (status, text) = http_request(server.port(), &head, &png);
        assert_eq!(status, 200, "response: {text}");

        let event = recv_event(&rx).expect("bridge event");
        assert_eq!(event.source_url.as_deref(), Some("https://example.com/pic"));
        assert_eq!(event.title.as_deref(), Some("My Pic"));
        assert_eq!(event.byte_len, png.len());
        assert!(event.path.starts_with(&capture_dir));
        let written = std::fs::read(&event.path).expect("captured file");
        assert_eq!(written, png);
        // 来源 URL 元数据旁挂落盘。
        let sidecar = PathBuf::from(format!("{}.source.json", event.path.display()));
        let meta = std::fs::read_to_string(&sidecar).expect("sidecar");
        assert!(meta.contains("https://example.com/pic"), "meta: {meta}");

        // 无 Token / 错误 Token 一律 401。
        let unauthorized = format!(
            "POST /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            png.len()
        );
        let (status, _) = http_request(server.port(), &unauthorized, &png);
        assert_eq!(status, 401);
        let wrong_token = format!(
            "POST /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: image/png\r\n{TOKEN_HEADER}: wrong\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            png.len()
        );
        let (status, _) = http_request(server.port(), &wrong_token, &png);
        assert_eq!(status, 401);

        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bridge_server_handles_json_capture_ping_and_cors() {
        let dir = temp_dir("json");
        let capture_dir = dir.join("captures");
        let settings = BridgeSettings {
            token: generate_token(),
            port: 0,
            capture_dir,
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let server = BridgeServer::spawn(&settings, tx).expect("spawn bridge");
        let port = server.port();

        // GET /ping
        let ping = "GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
        let (status, text) = http_request(port, ping, &[]);
        assert_eq!(status, 200, "ping: {text}");
        assert!(text.contains("refcanvas-next"));

        // OPTIONS 预检（允许的扩展 Origin）
        let preflight = "OPTIONS /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nConnection: close\r\n\r\n";
        let (status, text) = http_request(port, preflight, &[]);
        assert_eq!(status, 204, "preflight: {text}");
        assert!(text.contains("Access-Control-Allow-Origin: chrome-extension://abc"));

        // 非白名单 Origin 一律 403（即使 Token 正确）
        let png = png_bytes(8, 8);
        let body = json!({
            "token": settings.token,
            "image_base64": base64_encode(&png),
            "source_url": "https://example.com/json",
            "title": "JSON 捕获",
        })
        .to_string();
        let forbidden = format!(
            "POST /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example.com\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let (status, _) = http_request(port, &forbidden, body.as_bytes());
        assert_eq!(status, 403);

        // 正确 Token（放在 JSON body 里）+ 扩展 Origin -> 200
        let ok = format!(
            "POST /capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let (status, text) = http_request(port, &ok, body.as_bytes());
        assert_eq!(status, 200, "json capture: {text}");
        let event = recv_event(&rx).expect("bridge event");
        assert_eq!(
            event.source_url.as_deref(),
            Some("https://example.com/json")
        );
        assert_eq!(event.title.as_deref(), Some("JSON 捕获"));
        assert!(event.path.exists());
        assert!(
            event.path.to_string_lossy().contains("JSON-捕获"),
            "path: {:?}",
            event.path
        );

        // 未知路由 404
        let missing = "GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
        let (status, _) = http_request(port, missing, &[]);
        assert_eq!(status, 404);

        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bridge_settings_persist_token_and_survive_restart() {
        let dir = temp_dir("settings");
        let capture_dir = dir.join("captures");
        let first = BridgeSettings::load_or_create(&dir, &capture_dir);
        assert_eq!(first.token.len(), 32);
        assert_eq!(first.capture_dir, capture_dir);
        let config = dir.join(BRIDGE_CONFIG_FILE);
        assert!(config.exists());

        let second = BridgeSettings::load_or_create(&dir, &capture_dir);
        assert_eq!(second.token, first.token, "二次启动应复用同一 Token");
        assert_eq!(second.port, first.port);

        // 配置文件损坏时重新生成，不 panic。
        std::fs::write(&config, "not json").expect("corrupt config");
        let third = BridgeSettings::load_or_create(&dir, &capture_dir);
        assert_eq!(third.token.len(), 32);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
