//! FFmpeg / FFprobe 子进程封装（M4-T4）。
//!
//! 严格遵守执行计划书 2.4 条：**禁止静态链接 FFmpeg**，一律通过独立的
//! `std::process::Command` 调用外部 `ffmpeg.exe` / `ffprobe.exe`，并强制带超时终止与错误捕获。
//!
//! - [`probe_video`]：解析时长、帧率、分辨率、色彩空间与编码器；
//! - [`thumbnail_png`]：抽首帧 / 指定帧并缩放为 PNG 字节流（供缩略图与搓帧使用）；
//! - [`export_sequence_mp4`]：把图片序列按帧率导出为 MP4。
//!
//! 所有外部工具调用都走 [`run_with_timeout`]：超时立即 `kill()` 并返回
//! [`FfmpegError::Timeout`]，绝不让死循环子进程挂死应用。

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// 未指定超时时的默认值（毫秒）。
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// FFmpeg 封装错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FfmpegError {
    /// 找不到 `ffmpeg` / `ffprobe` 可执行文件。
    ToolMissing(String),
    /// 子进程启动失败。
    Spawn(String),
    /// 子进程超时，已被强制终止。
    Timeout {
        /// 超时毫秒数。
        timeout_ms: u64,
        /// 被终止的命令名。
        tool: String,
    },
    /// 子进程非零退出。
    Failed {
        /// 退出码（被信号终止时为 `None`，此处记为 `-1`）。
        code: i32,
        /// 标准错误输出（截断）。
        stderr: String,
    },
    /// 元数据输出解析失败。
    Parse(String),
    /// 产出为空（例如抽帧没有拿到任何像素）。
    EmptyOutput(String),
    /// 文件系统错误。
    Io(String),
}

impl fmt::Display for FfmpegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ToolMissing(tool) => write!(f, "external tool not found: {tool}"),
            Self::Spawn(message) => write!(f, "failed to spawn ffmpeg tool: {message}"),
            Self::Timeout { timeout_ms, tool } => {
                write!(f, "{tool} timed out after {timeout_ms} ms and was killed")
            }
            Self::Failed { code, stderr } => {
                write!(f, "ffmpeg tool exited with code {code}: {stderr}")
            }
            Self::Parse(message) => write!(f, "cannot parse ffprobe output: {message}"),
            Self::EmptyOutput(message) => write!(f, "ffmpeg produced no output: {message}"),
            Self::Io(message) => write!(f, "ffmpeg io error: {message}"),
        }
    }
}

impl std::error::Error for FfmpegError {}

/// `ffprobe` 解析出的视频元数据。
#[derive(Debug, Clone, PartialEq)]
pub struct FfprobeInfo {
    /// 时长（秒）。
    pub duration_secs: f64,
    /// 帧率（帧/秒）。
    pub fps: f64,
    /// 画面宽度（像素）。
    pub width: u32,
    /// 画面高度（像素）。
    pub height: u32,
    /// 色彩空间标记（如 `bt709` / `bt2020nc`）。
    pub color_space: Option<String>,
    /// 编码器名称（如 `h264`）。
    pub codec: Option<String>,
}

impl FfprobeInfo {
    /// 总帧数（按时长 × 帧率估算，向下取整，至少 1）。
    pub fn estimated_frame_count(&self) -> u32 {
        let frames = self.duration_secs.max(0.0) * self.fps.max(0.0);
        if frames.is_finite() && frames >= 1.0 {
            frames.round() as u32
        } else {
            1
        }
    }
}

/// 解析 `avg_frame_rate` / `r_frame_rate` 形式的分式帧率（如 `30000/1001`）。
pub fn parse_frame_rate(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value = if let Some((num, den)) = trimmed.split_once('/') {
        let num: f64 = num.trim().parse().ok()?;
        let den: f64 = den.trim().parse().ok()?;
        if den.abs() < f64::EPSILON {
            return None;
        }
        num / den
    } else {
        trimmed.parse().ok()?
    };
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

/// 解析 `ffprobe -of default=noprint_wrappers=1` 的 `key=value` 输出。
///
/// 只关心视频流的关键字段，未知键一律忽略（向前兼容 ffprobe 新版本）。
pub fn parse_probe_output(text: &str) -> Result<FfprobeInfo, FfmpegError> {
    let mut width = None;
    let mut height = None;
    let mut duration = None;
    let mut avg_rate = None;
    let mut raw_rate = None;
    let mut color_space = None;
    let mut codec = None;

    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "width" => width = value.parse::<u32>().ok(),
            "height" => height = value.parse::<u32>().ok(),
            "duration" => duration = value.parse::<f64>().ok(),
            "avg_frame_rate" => avg_rate = parse_frame_rate(value),
            "r_frame_rate" => raw_rate = parse_frame_rate(value),
            "color_space" => {
                if !value.is_empty() && value != "unknown" {
                    color_space = Some(value.to_string());
                }
            }
            "codec_name" if !value.is_empty() => codec = Some(value.to_string()),
            _ => {}
        }
    }

    let width = width
        .filter(|w| *w > 0)
        .ok_or_else(|| FfmpegError::Parse("missing or invalid `width`".to_string()))?;
    let height = height
        .filter(|h| *h > 0)
        .ok_or_else(|| FfmpegError::Parse("missing or invalid `height`".to_string()))?;
    let fps = avg_rate
        .or(raw_rate)
        .ok_or_else(|| FfmpegError::Parse("missing or invalid frame rate".to_string()))?;
    let duration_secs = duration
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(0.0);

    Ok(FfprobeInfo {
        duration_secs,
        fps,
        width,
        height,
        color_space,
        codec,
    })
}

/// 构造 `ffprobe` 参数列表。
pub fn probe_args(path: &Path) -> Vec<String> {
    vec![
        "-v".to_string(),
        "error".to_string(),
        "-select_streams".to_string(),
        "v:0".to_string(),
        "-show_entries".to_string(),
        "stream=width,height,avg_frame_rate,r_frame_rate,duration,color_space,codec_name"
            .to_string(),
        "-of".to_string(),
        "default=noprint_wrappers=1".to_string(),
        path.to_string_lossy().into_owned(),
    ]
}

/// 构造抽帧缩略图参数列表（`image2pipe` 输出 PNG 到 stdout）。
pub fn thumbnail_args(path: &Path, frame_index: u32, target_edge: u32) -> Vec<String> {
    let edge = target_edge.max(1);
    vec![
        "-v".to_string(),
        "error".to_string(),
        "-ss".to_string(),
        format!("{:.3}", frame_index as f64 / 30.0),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale='min({edge},iw)':'min({edge},ih)':force_original_aspect_ratio=decrease"),
        "-f".to_string(),
        "image2pipe".to_string(),
        "-vcodec".to_string(),
        "png".to_string(),
        "-".to_string(),
    ]
}

/// 构造图片序列导出 MP4 的参数列表。
pub fn sequence_to_mp4_args(pattern: &Path, fps: f64, output: &Path) -> Vec<String> {
    let fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        24.0
    };
    vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-framerate".to_string(),
        format!("{fps:.3}"),
        "-i".to_string(),
        pattern.to_string_lossy().into_owned(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-crf".to_string(),
        "18".to_string(),
        output.to_string_lossy().into_owned(),
    ]
}

/// 定位外部工具（`ffmpeg` / `ffprobe`）。
///
/// 查找顺序：`REFCANVAS_FFMPEG_DIR` → `FFMPEG_DIR` → 当前可执行文件同目录 → `PATH`。
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let file_name = if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    for key in ["REFCANVAS_FFMPEG_DIR", "FFMPEG_DIR"] {
        if let Some(dir) = std::env::var_os(key) {
            let candidate = PathBuf::from(dir).join(&file_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(&file_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(&file_name))
        .find(|candidate| candidate.is_file())
}

/// 带超时执行外部命令：超时立即 `kill()` 并返回 [`FfmpegError::Timeout`]。
///
/// stdout / stderr 由独立线程读取，避免管道写满导致子进程阻塞（死锁）。
pub fn run_with_timeout(
    tool: &str,
    args: &[String],
    timeout_ms: u64,
) -> Result<Output, FfmpegError> {
    let program = find_tool(tool).ok_or_else(|| FfmpegError::ToolMissing(tool.to_string()))?;
    let mut command = Command::new(&program);
    command.args(args);
    run_command_with_timeout(tool, &mut command, timeout_ms)
}

/// 对已配置好的 `Command` 施加超时控制（便于单元测试注入假命令）。
pub fn run_command_with_timeout(
    tool: &str,
    command: &mut Command,
    timeout_ms: u64,
) -> Result<Output, FfmpegError> {
    let started = Instant::now();
    // 统一接管标准流：stdin 置空避免子进程等待输入，stdout / stderr 由独立线程读取。
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|err| FfmpegError::Spawn(format!("{tool}: {err}")))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_all(stdout_pipe));
    let stderr_reader = std::thread::spawn(move || read_all(stderr_pipe));

    let limit = Duration::from_millis(if timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        timeout_ms
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(FfmpegError::Timeout {
                        timeout_ms,
                        tool: tool.to_string(),
                    });
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(FfmpegError::Spawn(format!("{tool} try_wait: {err}"))),
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn read_all<R: std::io::Read>(pipe: Option<R>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut buffer = Vec::new();
    let _ = std::io::Read::read_to_end(&mut pipe, &mut buffer);
    buffer
}

fn ensure_success(tool: &str, output: &Output) -> Result<(), FfmpegError> {
    if output.status.success() {
        return Ok(());
    }
    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let truncated: String = stderr.chars().take(2048).collect();
    Err(FfmpegError::Failed {
        code,
        stderr: format!("{tool}: {truncated}"),
    })
}

/// 解析视频元数据（时长 / 帧率 / 分辨率 / 色彩空间 / 编码器）。
pub fn probe_video(path: &Path, timeout_ms: u64) -> Result<FfprobeInfo, FfmpegError> {
    if !path.is_file() {
        return Err(FfmpegError::Io(format!("not a file: {}", path.display())));
    }
    let output = run_with_timeout("ffprobe", &probe_args(path), timeout_ms)?;
    ensure_success("ffprobe", &output)?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_probe_output(&text)
}

/// 抽取指定帧并缩放为 PNG 字节流（`target_edge` 为长边上限）。
pub fn thumbnail_png(
    path: &Path,
    frame_index: u32,
    target_edge: u32,
    timeout_ms: u64,
) -> Result<Vec<u8>, FfmpegError> {
    if !path.is_file() {
        return Err(FfmpegError::Io(format!("not a file: {}", path.display())));
    }
    let output = run_with_timeout(
        "ffmpeg",
        &thumbnail_args(path, frame_index, target_edge),
        timeout_ms,
    )?;
    ensure_success("ffmpeg", &output)?;
    if output.stdout.is_empty() {
        return Err(FfmpegError::EmptyOutput(format!(
            "no frame extracted from {}",
            path.display()
        )));
    }
    Ok(output.stdout)
}

/// 把图片序列（`shot_%04d.exr` 之类的 ffmpeg 模式）按帧率导出为 MP4。
pub fn export_sequence_mp4(
    pattern: &Path,
    fps: f64,
    output_path: &Path,
    timeout_ms: u64,
) -> Result<(), FfmpegError> {
    let output = run_with_timeout(
        "ffmpeg",
        &sequence_to_mp4_args(pattern, fps, output_path),
        timeout_ms,
    )?;
    ensure_success("ffmpeg", &output)?;
    if !output_path.is_file() {
        return Err(FfmpegError::EmptyOutput(format!(
            "mp4 not written: {}",
            output_path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_parses_fractions_and_decimals() {
        let ntsc = parse_frame_rate("30000/1001").expect("ntsc rate");
        assert!((ntsc - 29.97).abs() < 0.01, "got {ntsc}");
        assert_eq!(parse_frame_rate("24"), Some(24.0));
        assert_eq!(parse_frame_rate("0/0"), None);
        assert_eq!(parse_frame_rate(""), None);
        assert_eq!(parse_frame_rate("abc"), None);
        assert_eq!(parse_frame_rate("-30"), None);
    }

    #[test]
    fn probe_output_parses_video_metadata() {
        let text = "width=3840\nheight=2160\nduration=12.500000\navg_frame_rate=30000/1001\nr_frame_rate=60/1\ncolor_space=bt2020nc\ncodec_name=hevc\nunknown_key=1\n";
        let info = parse_probe_output(text).expect("parse");
        assert_eq!(info.width, 3840);
        assert_eq!(info.height, 2160);
        assert!((info.duration_secs - 12.5).abs() < 1.0e-6);
        assert!((info.fps - 29.97).abs() < 0.01);
        assert_eq!(info.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(info.codec.as_deref(), Some("hevc"));
        assert_eq!(info.estimated_frame_count(), 375);
    }

    #[test]
    fn probe_output_falls_back_to_r_frame_rate_and_rejects_garbage() {
        let text = "width=1920\nheight=1080\nr_frame_rate=25/1\ncolor_space=unknown\n";
        let info = parse_probe_output(text).expect("parse");
        assert_eq!(info.fps, 25.0);
        assert_eq!(info.duration_secs, 0.0);
        assert_eq!(info.color_space, None);
        assert_eq!(info.estimated_frame_count(), 1);

        assert!(parse_probe_output("width=0\nheight=1080\navg_frame_rate=25/1\n").is_err());
        assert!(parse_probe_output("width=1920\nheight=1080\n").is_err());
        assert!(parse_probe_output("").is_err());
    }

    #[test]
    fn probe_and_thumbnail_args_are_well_formed() {
        let args = probe_args(Path::new("C:/clips/a.mp4"));
        assert_eq!(args.last().map(String::as_str), Some("C:/clips/a.mp4"));
        assert!(args.contains(&"v:0".to_string()));
        assert!(args.contains(&"default=noprint_wrappers=1".to_string()));

        let args = thumbnail_args(Path::new("C:/clips/a.mp4"), 30, 512);
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.contains(&"image2pipe".to_string()));
        assert!(args.contains(&"png".to_string()));
        // 帧号 30 @30fps = 1.000s 定位。
        let ss_index = args.iter().position(|arg| arg == "-ss").expect("-ss");
        assert_eq!(args[ss_index + 1], "1.000");
        let vf = args
            .iter()
            .position(|arg| arg == "-vf")
            .map(|index| args[index + 1].clone())
            .expect("-vf");
        assert!(vf.contains("min(512,iw)"), "vf was {vf}");
    }

    #[test]
    fn sequence_args_use_requested_fps_and_sanitize_invalid() {
        let args = sequence_to_mp4_args(
            Path::new("C:/seq/shot_%04d.exr"),
            23.976,
            Path::new("C:/out/shot.mp4"),
        );
        let rate_index = args
            .iter()
            .position(|arg| arg == "-framerate")
            .expect("-framerate");
        assert_eq!(args[rate_index + 1], "23.976");
        assert_eq!(args.last().map(String::as_str), Some("C:/out/shot.mp4"));

        let fallback = sequence_to_mp4_args(Path::new("a_%04d.png"), f64::NAN, Path::new("o.mp4"));
        let rate_index = fallback
            .iter()
            .position(|arg| arg == "-framerate")
            .expect("-framerate");
        assert_eq!(fallback[rate_index + 1], "24.000");
    }

    #[test]
    fn missing_tool_and_missing_file_report_errors() {
        let missing = find_tool("refcanvas-definitely-not-a-real-tool");
        assert!(missing.is_none());
        assert!(matches!(
            run_with_timeout("refcanvas-definitely-not-a-real-tool", &[], 100),
            Err(FfmpegError::ToolMissing(_))
        ));
        let absent = Path::new("C:/definitely/not/here.mp4");
        assert!(matches!(probe_video(absent, 100), Err(FfmpegError::Io(_))));
        assert!(matches!(
            thumbnail_png(absent, 0, 256, 100),
            Err(FfmpegError::Io(_))
        ));
    }

    #[cfg(windows)]
    fn sleeper_command() -> Command {
        let mut command = Command::new("cmd");
        command.args(["/C", "ping -n 6 127.0.0.1 > nul"]);
        command
    }

    #[cfg(not(windows))]
    fn sleeper_command() -> Command {
        let mut command = Command::new("sleep");
        command.arg("6");
        command
    }

    #[test]
    fn runaway_child_is_killed_on_timeout() {
        let mut command = sleeper_command();
        let started = Instant::now();
        match run_command_with_timeout("sleep-test", &mut command, 200) {
            Err(FfmpegError::Timeout { timeout_ms, tool }) => {
                assert_eq!(timeout_ms, 200);
                assert_eq!(tool, "sleep-test");
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "超时必须立刻返回，实际 {:?}",
                    started.elapsed()
                );
            }
            other => panic!("expected timeout, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn fast_child_captures_stdout() {
        let mut command = Command::new("cmd");
        command.args(["/C", "echo ffmpeg-ok"]);
        let output = run_command_with_timeout("echo-test", &mut command, 5000).expect("run");
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("ffmpeg-ok"), "stdout was {text:?}");
    }

    #[test]
    fn default_timeout_is_applied_when_zero() {
        // timeout_ms = 0 时回落到 DEFAULT_TIMEOUT_MS，不会立刻误判超时。
        let mut command = Command::new(if cfg!(windows) { "cmd" } else { "true" });
        if cfg!(windows) {
            command.args(["/C", "echo ok"]);
        }
        let output = run_command_with_timeout("quick", &mut command, 0).expect("run");
        assert!(output.status.success());
    }
}
