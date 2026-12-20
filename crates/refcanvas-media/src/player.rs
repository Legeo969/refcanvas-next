//! 应用内原生音视频播放引擎（Windows Media Foundation 原生音视频解码 + 安全兜底软解）。
//!
//! 零 FFmpeg 依赖、防闪退流式架构：
//! - **纯音频**在 Windows 上优先由系统内置 Media Foundation（`IMFSourceReader` +
//!   `MFAudioFormat_Float`）在独立后台线程分块解码为 IEEE Float PCM，自动忽略嵌入封面图等
//!   非音频流；仅在系统解码器不支持的格式（如 `.ogg` / `.opus`）或非 Windows 平台时，
//!   才回退到后台线程内受 `catch_unwind` 隔离保护的 `rodio::Decoder`。所有音频一律转为
//!   `SamplesBuffer<f32>` 喂给 `rodio::Sink`，彻底杜绝 `cpal` 实时音频线程发生 IO 或解码 panic。
//! - **视频**（MP4 / MOV / MKV / WEBM / AVI / WMV / M4V）在 Windows 上由 Media Foundation
//!   输出 RGB32 帧与浮点 PCM 音轨，支持倍速（0.25x–4.0x）、快进/快退、循环播放、
//!   动态高清分辨率切换（960 / 1920）、实时 24 频段能量谱可视化。
//! - 另提供 [`decode_video_thumbnail_mf`] 供后台缩略图池在无 FFmpeg 环境下直接提取视频首帧缩略图。

use std::any::Any;
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::fs::File;
use std::io::BufReader;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use rodio::buffer::SamplesBuffer;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

use crate::decode::DecodedImage;

/// 实时播放时的默认视频帧最大边长（普通检查器）。
const DEFAULT_VIDEO_MAX_EDGE: u32 = 960;
const MIN_VIDEO_MAX_EDGE: u32 = 320;
const MAX_VIDEO_MAX_EDGE: u32 = 2560;
const MIN_SPEED: f32 = 0.25;
const MAX_SPEED: f32 = 4.0;
const AUDIO_PREBUFFER_CHUNKS: usize = 4;
const AUDIO_LEVEL_INTERVAL: Duration = Duration::from_millis(33);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(80);
const FALLBACK_CHUNK_FRAMES: usize = 4096;
const MAX_SPECTRUM_QUEUE: usize = 12;
const FFT_SIZE: usize = 1024;
const NUM_LEVEL_BANDS: usize = 24;

/// 一块已解码的 IEEE Float PCM 音频数据：`(channels, sample_rate, samples, pts_secs)`。
type AudioChunk = (u16, u32, Vec<f32>, f64);

/// 发往后台播放线程的控制指令。
#[derive(Debug, Clone)]
pub enum PlayerCommand {
    /// 打开音频文件（加载元信息，默认处于就绪暂停态或按 `autoplay` 开始播放）。
    OpenAudio {
        path: PathBuf,
        autoplay: bool,
        epoch: u64,
    },
    /// 打开视频文件（立刻解码首帧画面，`autoplay` 为 `true` 时开始连续播放）。
    OpenVideo {
        path: PathBuf,
        autoplay: bool,
        epoch: u64,
    },
    /// 开始或继续播放。
    Play,
    /// 暂停播放。
    Pause,
    /// 切换播放/暂停。
    TogglePlay,
    /// 跳转到指定秒数。
    Seek { secs: f64, epoch: u64 },
    /// 相对当前位置快进/快退（秒，正数快进如 +5.0，负数快退如 -5.0）。
    SeekRelative { delta_secs: f64, epoch: u64 },
    /// 设置播放倍速（建议范围 0.25..=4.0，默认 1.0）。
    SetSpeed(f32),
    /// 设置是否单曲/单视频循环播放。
    SetLoop(bool),
    /// 动态调整视频实时解码最大边长（普通检查器 960，全屏舞台 1920）。
    SetVideoMaxEdge(u32),
    /// 设置输出音量（`0.0..=1.0`）。
    SetVolume(f32),
    /// 停止并释放当前媒体资源。
    Stop { epoch: u64 },
}

/// 后台播放线程回传给 UI 层的事件。
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// 媒体已加载完成，携带总时长、分辨率与概要文案。
    Loaded {
        duration_secs: f64,
        width: u32,
        height: u32,
        info_line: String,
        is_audio_only: bool,
    },
    /// 新解码的视频帧（RGBA8），供 UI 刷新纹理。
    Frame(DecodedImage),
    /// 播放进度与状态心跳。
    Progress {
        position_secs: f64,
        duration_secs: f64,
        is_playing: bool,
        seek_epoch: u64,
    },
    /// 实时音频 24 频段平滑能量谱（每个分量 0.0..=1.0），用于真实波形可视化。
    AudioLevels([f32; 24]),
    /// 播放到末尾自然停止。
    Ended,
    /// 打开或解码错误提示。
    Error(String),
}

/// 应用内音视频播放器句柄（主线程非阻塞收发，零全局锁）。
pub struct MediaPlayer {
    cmd_tx: Option<Sender<PlayerCommand>>,
    evt_rx: Receiver<PlayerEvent>,
    handle: Option<std::thread::JoinHandle<()>>,
    seek_epoch: Arc<AtomicU64>,
}

impl Default for MediaPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaPlayer {
    /// 启动独立后台媒体播放线程。
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded();
        let handle = std::thread::Builder::new()
            .name("refcanvas-media-player".to_string())
            .spawn(move || player_thread(cmd_rx, evt_tx))
            .ok();
        Self {
            cmd_tx: Some(cmd_tx),
            evt_rx,
            handle,
            seek_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 当前最新的跳转/切歌/停止代际号，用于丢弃后台在途的过期进度心跳。
    pub fn current_seek_epoch(&self) -> u64 {
        self.seek_epoch.load(Ordering::Acquire)
    }

    fn next_seek_epoch(&self) -> u64 {
        self.seek_epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 打开音频文件。
    pub fn open_audio(&self, path: &Path, autoplay: bool) {
        let epoch = self.next_seek_epoch();
        self.send(PlayerCommand::OpenAudio {
            path: path.to_path_buf(),
            autoplay,
            epoch,
        });
    }

    /// 打开视频文件（立刻解码首帧）。
    pub fn open_video(&self, path: &Path, autoplay: bool) {
        let epoch = self.next_seek_epoch();
        self.send(PlayerCommand::OpenVideo {
            path: path.to_path_buf(),
            autoplay,
            epoch,
        });
    }

    /// 开始或继续播放。
    pub fn play(&self) {
        self.send(PlayerCommand::Play);
    }

    /// 暂停播放。
    pub fn pause(&self) {
        self.send(PlayerCommand::Pause);
    }

    /// 切换播放/暂停。
    pub fn toggle_play(&self) {
        self.send(PlayerCommand::TogglePlay);
    }

    /// 跳转到指定秒数。
    pub fn seek(&self, secs: f64) {
        let epoch = self.next_seek_epoch();
        self.send(PlayerCommand::Seek {
            secs: sanitize_seek(secs),
            epoch,
        });
    }

    /// 相对当前位置快进/快退（秒，正数快进如 `+5.0`，负数快退如 `-5.0`）。
    pub fn seek_relative(&self, delta_secs: f64) {
        let delta = if delta_secs.is_finite() {
            delta_secs
        } else {
            0.0
        };
        let epoch = self.next_seek_epoch();
        self.send(PlayerCommand::SeekRelative {
            delta_secs: delta,
            epoch,
        });
    }

    /// 设置播放倍速（`0.25..=4.0`，默认 `1.0`）。
    pub fn set_speed(&self, speed: f32) {
        self.send(PlayerCommand::SetSpeed(sanitize_speed(speed)));
    }

    /// 设置是否单曲/单视频循环播放。
    pub fn set_loop(&self, looping: bool) {
        self.send(PlayerCommand::SetLoop(looping));
    }

    /// 动态调整视频实时解码最大边长（`320..=2560`，默认 `960`）。
    pub fn set_video_max_edge(&self, max_edge: u32) {
        self.send(PlayerCommand::SetVideoMaxEdge(sanitize_video_max_edge(
            max_edge,
        )));
    }

    /// 设置音量（`0.0..=1.0`）。
    pub fn set_volume(&self, volume: f32) {
        self.send(PlayerCommand::SetVolume(sanitize_volume(volume)));
    }

    /// 停止并释放当前媒体。
    pub fn stop(&self) {
        let epoch = self.next_seek_epoch();
        self.send(PlayerCommand::Stop { epoch });
    }

    /// 非阻塞拉取一条播放器事件。
    pub fn try_recv(&self) -> Option<PlayerEvent> {
        self.evt_rx.try_recv().ok()
    }

    fn send(&self, cmd: PlayerCommand) {
        if let Some(tx) = self.cmd_tx.as_ref() {
            let _ = tx.send(cmd);
        }
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        self.stop();
        self.cmd_tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 根据交错的 `f32` PCM 样本计算 24 频段平滑能量谱（每个分量位于 `0.0..=1.0`）。
///
/// 采用零外部依赖的 Hann 窗 1024 点基-2 FFT 将信号按对数频带映射至 24 段，
/// 并结合 `prev` 执行快升（`0.65`）慢降（`0.78`）包络平滑。
pub fn compute_audio_levels(samples: &[f32], channels: u16, prev: &[f32; 24]) -> [f32; 24] {
    const ATTACK: f32 = 0.65;
    const DECAY: f32 = 0.78;
    const SILENCE_FLOOR: f32 = 0.001;

    let mut out = [0.0_f32; NUM_LEVEL_BANDS];
    let ch = (channels.max(1)) as usize;
    let total_frames = samples.len() / ch;
    let n = total_frames.min(FFT_SIZE);

    if n < 2 {
        for (o, &p) in out.iter_mut().zip(prev.iter()) {
            let prev_v = if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let decayed = prev_v * DECAY;
            *o = if decayed < SILENCE_FLOOR {
                0.0
            } else {
                decayed
            };
        }
        return out;
    }

    // 混缩为单声道并施加 Hann 窗，零填充至 1024 点。
    let mut re = [0.0_f32; FFT_SIZE];
    let mut im = [0.0_f32; FFT_SIZE];
    let denom = (n - 1) as f32;
    let mut window_sum = 0.0_f32;
    let mut sum_sq = 0.0_f32;

    for (i, re_slot) in re.iter_mut().enumerate().take(n) {
        let base = i * ch;
        let mut mono = 0.0_f32;
        for c in 0..ch {
            let s = samples[base + c];
            if s.is_finite() {
                mono += s;
            }
        }
        mono /= ch as f32;
        sum_sq += mono * mono;
        let w = 0.5 * (1.0 - (TAU * i as f32 / denom).cos());
        *re_slot = mono * w;
        window_sum += w;
    }

    let rms = (sum_sq / n as f32).sqrt();
    if rms < 1e-6 || window_sum <= 1e-6 {
        for (o, &p) in out.iter_mut().zip(prev.iter()) {
            let prev_v = if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let decayed = prev_v * DECAY;
            *o = if decayed < SILENCE_FLOOR {
                0.0
            } else {
                decayed
            };
        }
        return out;
    }

    fft_in_place(&mut re, &mut im);

    let norm = 2.0 / window_sum;
    let half_bins = FFT_SIZE / 2;
    let mut mag = [0.0_f32; FFT_SIZE / 2];
    for k in 0..half_bins {
        mag[k] = (re[k] * re[k] + im[k] * im[k]).sqrt() * norm;
    }

    // 对数分布频带：覆盖归一化频 bin 1..511（约 45Hz–22kHz @ 44.1/48kHz）。
    let min_bin = 1.0_f32;
    let max_bin = (half_bins - 1) as f32;
    let ratio = max_bin / min_bin;

    for b in 0..NUM_LEVEL_BANDS {
        let f0 = min_bin * ratio.powf(b as f32 / NUM_LEVEL_BANDS as f32);
        let f1 = min_bin * ratio.powf((b + 1) as f32 / NUM_LEVEL_BANDS as f32);
        let start = (f0.floor() as usize).clamp(1, half_bins - 1);
        let end = (f1.ceil() as usize).clamp(start + 1, half_bins);

        let mut peak = 0.0_f32;
        let mut band_sq = 0.0_f32;
        let count = (end - start) as f32;
        for &m in &mag[start..end] {
            if m > peak {
                peak = m;
            }
            band_sq += m * m;
        }
        let band_rms = (band_sq / count).sqrt();
        // 轻微高频增益补偿，使音乐高潮与人声频段更有层次感。
        let tilt = 1.0 + (b as f32 / (NUM_LEVEL_BANDS - 1) as f32) * 0.5;
        let raw = (peak * 0.72 + band_rms * 0.28) * tilt;
        let target = raw.clamp(0.0, 1.0).powf(0.65).clamp(0.0, 1.0);

        let prev_v = if prev[b].is_finite() {
            prev[b].clamp(0.0, 1.0)
        } else {
            0.0
        };
        let smoothed = if target > prev_v {
            prev_v + (target - prev_v) * ATTACK
        } else {
            (prev_v * DECAY).max(target)
        };
        out[b] = if smoothed < SILENCE_FLOOR {
            0.0
        } else {
            smoothed.clamp(0.0, 1.0)
        };
    }

    out
}

/// 迭代基-2 Cooley-Tukey 复数 FFT（长度固定 `FFT_SIZE = 1024`，零堆分配）。
fn fft_in_place(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    // 位反转重排。
    let mut j = 0usize;
    for i in 1..FFT_SIZE {
        let mut bit = FFT_SIZE >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // 蝶形迭代。
    let mut len = 2usize;
    while len <= FFT_SIZE {
        let half = len >> 1;
        let angle = -TAU / len as f32;
        let wlen_re = angle.cos();
        let wlen_im = angle.sin();
        let mut start = 0usize;
        while start < FFT_SIZE {
            let mut wr = 1.0_f32;
            let mut wi = 0.0_f32;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let vr = re[v_idx] * wr - im[v_idx] * wi;
                let vi = re[v_idx] * wi + im[v_idx] * wr;
                let ur = re[u_idx];
                let ui = im[u_idx];
                re[u_idx] = ur + vr;
                im[u_idx] = ui + vi;
                re[v_idx] = ur - vr;
                im[v_idx] = ui - vi;

                let next_wr = wr * wlen_re - wi * wlen_im;
                wi = wr * wlen_im + wi * wlen_re;
                wr = next_wr;
            }
            start += len;
        }
        len <<= 1;
    }
}

/// 使用 Windows Media Foundation 直接解码视频缩略图（零 FFmpeg 依赖）。
#[cfg(windows)]
pub fn decode_video_thumbnail_mf(path: &Path, target_edge: u32) -> Result<DecodedImage, String> {
    let _guard = mf::MfSession::init()?;
    let mut reader = mf::MfVideoReader::open(path)?;
    let edge = target_edge.max(64);
    // 优先跳到 1.0 秒处取帧（避开片头纯黑帧）；若视频很短则从 0 秒取帧。
    let seek_target = if reader.duration_secs > 2.0 { 1.0 } else { 0.0 };
    if seek_target > 0.0 {
        let _ = reader.seek(seek_target);
    }
    for _ in 0..4 {
        match reader.read_next_video_frame(edge)? {
            mf::VideoRead::Frame(img, _) => return Ok(img),
            mf::VideoRead::Pending => continue,
            mf::VideoRead::Eof => break,
        }
    }
    let _ = reader.seek(0.0);
    for _ in 0..4 {
        match reader.read_next_video_frame(edge)? {
            mf::VideoRead::Frame(img, _) => return Ok(img),
            mf::VideoRead::Pending => continue,
            mf::VideoRead::Eof => break,
        }
    }
    Err("Media Foundation 未能从视频中读取到有效画面帧".to_string())
}

/// 非 Windows 平台占位实现。
#[cfg(not(windows))]
pub fn decode_video_thumbnail_mf(_path: &Path, _target_edge: u32) -> Result<DecodedImage, String> {
    Err("Media Foundation 仅在 Windows 平台可用".to_string())
}

struct AudioOutput {
    _stream: OutputStream,
    handle: OutputStreamHandle,
}

impl AudioOutput {
    fn ensure(slot: &mut Option<Self>) -> Result<&OutputStreamHandle, String> {
        if slot.is_none() {
            let (stream, handle) =
                OutputStream::try_default().map_err(|e| format!("无法打开音频输出设备: {e}"))?;
            *slot = Some(Self {
                _stream: stream,
                handle,
            });
        }
        Ok(&slot.as_ref().expect("audio output initialized").handle)
    }
}

/// 瞬时重建一个干净的 `rodio::Sink`，彻底规避 `rodio 0.20` 的 `Sink::clear()`
/// 在暂停态且队列非空时调用 `sleep_until_end()` 造成的永久死锁。
fn recreate_sink(
    audio_out: &mut Option<AudioOutput>,
    volume: f32,
    speed: f32,
    playing: bool,
) -> Option<Sink> {
    let handle = AudioOutput::ensure(audio_out).ok()?;
    let sink = Sink::try_new(handle).ok()?;
    sink.set_volume(volume);
    sink.set_speed(speed);
    if playing {
        sink.play();
    } else {
        sink.pause();
    }
    Some(sink)
}

/// 用于实时频谱同步的音频缓冲块（记录起止 PTS）。
struct SpectrumChunk {
    start_pts: f64,
    end_pts: f64,
    channels: u16,
    sample_rate: u32,
    samples: Vec<f32>,
}

fn push_spectrum_chunk(
    queue: &mut VecDeque<SpectrumChunk>,
    start_pts: f64,
    channels: u16,
    sample_rate: u32,
    samples: &[f32],
) {
    if samples.is_empty() || channels == 0 || sample_rate == 0 {
        return;
    }
    let dur = (samples.len() as f64) / (channels as f64 * sample_rate as f64);
    queue.push_back(SpectrumChunk {
        start_pts,
        end_pts: start_pts + dur,
        channels,
        sample_rate,
        samples: samples.to_vec(),
    });
    while queue.len() > MAX_SPECTRUM_QUEUE {
        queue.pop_front();
    }
}

fn sample_spectrum_levels(
    queue: &mut VecDeque<SpectrumChunk>,
    current_pos: f64,
    prev: &[f32; 24],
) -> [f32; 24] {
    while let Some(front) = queue.front() {
        if front.end_pts + 0.15 < current_pos && queue.len() > 1 {
            queue.pop_front();
        } else {
            break;
        }
    }

    let chosen = queue
        .iter()
        .find(|c| current_pos >= c.start_pts && current_pos <= c.end_pts)
        .or_else(|| queue.front());

    let Some(chunk) = chosen else {
        return compute_audio_levels(&[], 1, prev);
    };

    let ch = chunk.channels.max(1) as usize;
    let offset_secs = (current_pos - chunk.start_pts).max(0.0);
    let frame_offset = (offset_secs * chunk.sample_rate as f64) as usize;
    let sample_offset = frame_offset.saturating_mul(ch);
    let slice = if sample_offset < chunk.samples.len() {
        &chunk.samples[sample_offset..]
    } else {
        &chunk.samples[chunk.samples.len().saturating_sub(FFT_SIZE * ch)..]
    };
    compute_audio_levels(slice, chunk.channels, prev)
}

/// 统一音频流解码器：Windows 优先 Media Foundation，不支持格式安全回退至后台 `rodio::Decoder`。
enum AudioSourceReader {
    #[cfg(windows)]
    Mf(mf::MfAudioReader),
    Fallback(FallbackAudioReader),
}

impl AudioSourceReader {
    fn open(path: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        {
            match mf::MfAudioReader::open(path) {
                Ok(reader) => Ok(Self::Mf(reader)),
                Err(mf_err) => {
                    FallbackAudioReader::open(path)
                        .map(Self::Fallback)
                        .map_err(|fb_err| {
                            format!("不支持的音频格式或文件损坏（MF: {mf_err}；软解: {fb_err}）")
                        })
                }
            }
        }
        #[cfg(not(windows))]
        {
            FallbackAudioReader::open(path).map(Self::Fallback)
        }
    }

    fn channels(&self) -> u16 {
        match self {
            #[cfg(windows)]
            Self::Mf(r) => r.channels,
            Self::Fallback(r) => r.channels,
        }
    }

    fn sample_rate(&self) -> u32 {
        match self {
            #[cfg(windows)]
            Self::Mf(r) => r.sample_rate,
            Self::Fallback(r) => r.sample_rate,
        }
    }

    fn duration_secs(&self) -> f64 {
        match self {
            #[cfg(windows)]
            Self::Mf(r) => r.duration_secs,
            Self::Fallback(r) => r.duration_secs,
        }
    }

    fn seek(&mut self, secs: f64) -> Result<(), String> {
        match self {
            #[cfg(windows)]
            Self::Mf(r) => r.seek(secs),
            Self::Fallback(r) => r.seek(secs),
        }
    }

    fn read_next_audio_chunk(&mut self) -> Result<Option<AudioChunk>, String> {
        match self {
            #[cfg(windows)]
            Self::Mf(r) => r.read_next_audio_chunk(),
            Self::Fallback(r) => r.read_next_audio_chunk(),
        }
    }
}

/// 兜底软解音频读取器（仅在后台线程内按块解码，全部操作受 `catch_unwind` 隔离保护）。
struct FallbackAudioReader {
    path: PathBuf,
    decoder: Option<Decoder<BufReader<File>>>,
    channels: u16,
    sample_rate: u32,
    duration_secs: f64,
    frames_read: u64,
}

impl FallbackAudioReader {
    fn open(path: &Path) -> Result<Self, String> {
        let path_buf = path.to_path_buf();
        let res = catch_unwind(AssertUnwindSafe(|| -> Result<Self, String> {
            let file = File::open(&path_buf).map_err(|e| format!("无法打开音频文件: {e}"))?;
            let decoder = Decoder::new(BufReader::new(file))
                .map_err(|e| format!("不支持的音频格式或文件损坏: {e}"))?;
            let sample_rate = decoder.sample_rate();
            let channels = decoder.channels();
            if sample_rate == 0 || channels == 0 {
                return Err("音频采样率或声道数无效".to_string());
            }
            let raw_dur = decoder
                .total_duration()
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let duration_secs = if raw_dur.is_finite() && raw_dur > 0.0 {
                raw_dur
            } else {
                0.0
            };
            Ok(Self {
                path: path_buf,
                decoder: Some(decoder),
                channels,
                sample_rate,
                duration_secs,
                frames_read: 0,
            })
        }));

        match res {
            Ok(inner) => inner,
            Err(payload) => Err(format!(
                "音频软解初始化异常: {}",
                panic_payload_message(payload)
            )),
        }
    }

    fn seek(&mut self, secs: f64) -> Result<(), String> {
        let target = secs.max(0.0);
        let path_buf = self.path.clone();
        let target_frames = (target * self.sample_rate as f64).round() as u64;
        let skip_samples = target_frames.saturating_mul(self.channels.max(1) as u64);

        let res = catch_unwind(AssertUnwindSafe(|| {
            let file = File::open(&path_buf).map_err(|e| format!("重新打开音频文件失败: {e}"))?;
            let mut decoder = Decoder::new(BufReader::new(file))
                .map_err(|e| format!("重新初始化音频解码器失败: {e}"))?;
            let mut skipped = 0u64;
            while skipped < skip_samples {
                if decoder.next().is_none() {
                    break;
                }
                skipped += 1;
            }
            Ok::<_, String>((decoder, skipped / self.channels.max(1) as u64))
        }));

        match res {
            Ok(Ok((decoder, actual_frames))) => {
                self.decoder = Some(decoder);
                self.frames_read = actual_frames;
                Ok(())
            }
            Ok(Err(err)) => {
                self.decoder = None;
                Err(err)
            }
            Err(payload) => {
                self.decoder = None;
                Err(format!("音频跳转异常: {}", panic_payload_message(payload)))
            }
        }
    }

    fn read_next_audio_chunk(&mut self) -> Result<Option<AudioChunk>, String> {
        let Some(mut decoder) = self.decoder.take() else {
            return Ok(None);
        };
        let ch = self.channels.max(1);
        let sr = self.sample_rate.max(1);
        let max_samples = FALLBACK_CHUNK_FRAMES.saturating_mul(ch as usize);
        let start_pts = self.frames_read as f64 / sr as f64;

        let res = catch_unwind(AssertUnwindSafe(|| {
            let mut out = Vec::with_capacity(max_samples);
            for _ in 0..max_samples {
                match decoder.next() {
                    Some(sample) => out.push((sample as f32) * (1.0 / 32768.0)),
                    None => break,
                }
            }
            (decoder, out)
        }));

        match res {
            Ok((decoder, samples)) => {
                if samples.is_empty() {
                    self.decoder = None;
                    return Ok(None);
                }
                self.frames_read = self
                    .frames_read
                    .saturating_add((samples.len() as u64) / (ch as u64));
                self.decoder = Some(decoder);
                Ok(Some((ch, sr, samples, start_pts)))
            }
            Err(payload) => {
                self.decoder = None;
                Err(format!("音频解码异常: {}", panic_payload_message(payload)))
            }
        }
    }
}

struct ActiveAudio {
    reader: AudioSourceReader,
    sink: Option<Sink>,
    duration_secs: f64,
    is_playing: bool,
    position_secs: f64,
    clock_anchor_wall: Instant,
    clock_anchor_pts: f64,
    reached_eof: bool,
    last_progress_emit: Instant,
    last_levels_emit: Instant,
    levels: [f32; 24],
    spectrum_queue: VecDeque<SpectrumChunk>,
}

#[cfg(windows)]
struct ActiveVideo {
    reader: mf::MfVideoReader,
    audio_sink: Option<Sink>,
    audio_eof: bool,
    is_playing: bool,
    position_secs: f64,
    clock_anchor_wall: Instant,
    clock_anchor_pts: f64,
    last_progress_emit: Instant,
    last_levels_emit: Instant,
    levels: [f32; 24],
    spectrum_queue: VecDeque<SpectrumChunk>,
    ended: bool,
}

enum ActiveMedia {
    None,
    Audio(Box<ActiveAudio>),
    #[cfg(windows)]
    Video(Box<ActiveVideo>),
}

struct PlayerState {
    active: ActiveMedia,
    audio_out: Option<AudioOutput>,
    volume: f32,
    speed: f32,
    looping: bool,
    video_max_edge: u32,
    last_seek_epoch: u64,
}

impl PlayerState {
    fn new() -> Self {
        Self {
            active: ActiveMedia::None,
            audio_out: None,
            volume: 0.85,
            speed: 1.0,
            looping: false,
            video_max_edge: DEFAULT_VIDEO_MAX_EDGE,
            last_seek_epoch: 0,
        }
    }
}

fn sanitize_seek(secs: f64) -> f64 {
    if secs.is_finite() { secs.max(0.0) } else { 0.0 }
}

fn sanitize_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.clamp(MIN_SPEED, MAX_SPEED)
    } else {
        1.0
    }
}

fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.85
    }
}

fn sanitize_video_max_edge(edge: u32) -> u32 {
    edge.clamp(MIN_VIDEO_MAX_EDGE, MAX_VIDEO_MAX_EDGE)
}

fn compute_clock_pos(
    anchor_pts: f64,
    anchor_wall: Instant,
    is_playing: bool,
    speed: f32,
    duration_secs: f64,
) -> f64 {
    let raw = if is_playing {
        anchor_pts + anchor_wall.elapsed().as_secs_f64() * (speed as f64)
    } else {
        anchor_pts
    };
    if duration_secs > 0.0 {
        raw.clamp(0.0, duration_secs)
    } else {
        raw.max(0.0)
    }
}

fn panic_payload_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知内部异常".to_string()
    }
}

fn emit_zero_levels(evt_tx: &Sender<PlayerEvent>) {
    let _ = evt_tx.send(PlayerEvent::AudioLevels([0.0; NUM_LEVEL_BANDS]));
}

fn player_thread(cmd_rx: Receiver<PlayerCommand>, evt_tx: Sender<PlayerEvent>) {
    #[cfg(windows)]
    let _mf_guard = mf::MfSession::init().ok();

    let mut state = PlayerState::new();

    loop {
        let is_playing = match &state.active {
            ActiveMedia::None => false,
            ActiveMedia::Audio(a) => a.is_playing,
            #[cfg(windows)]
            ActiveMedia::Video(v) => v.is_playing && !v.ended,
        };

        let cmd = if is_playing {
            match cmd_rx.recv_timeout(Duration::from_millis(8)) {
                Ok(c) => Some(c),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match cmd_rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(first_cmd) = cmd {
            // 合并同一批次中积压的连续 Seek / SetVolume / SetSpeed / SetVideoMaxEdge 指令，
            // 只执行最后一次，彻底消除拖动进度条/倍速滑块的排队延迟。
            let mut batch = vec![first_cmd];
            while let Ok(next_cmd) = cmd_rx.try_recv() {
                let same_kind = matches!(
                    (&next_cmd, batch.last()),
                    (PlayerCommand::Seek { .. }, Some(PlayerCommand::Seek { .. }))
                        | (
                            PlayerCommand::SetVolume(_),
                            Some(PlayerCommand::SetVolume(_))
                        )
                        | (PlayerCommand::SetSpeed(_), Some(PlayerCommand::SetSpeed(_)))
                        | (
                            PlayerCommand::SetVideoMaxEdge(_),
                            Some(PlayerCommand::SetVideoMaxEdge(_))
                        )
                );
                if same_kind {
                    *batch.last_mut().expect("non-empty batch") = next_cmd;
                } else {
                    batch.push(next_cmd);
                }
            }
            for item in batch {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    handle_command(item, &mut state, &evt_tx);
                }));
                if let Err(payload) = res {
                    let msg = panic_payload_message(payload);
                    state.active = ActiveMedia::None;
                    emit_zero_levels(&evt_tx);
                    let _ = evt_tx.send(PlayerEvent::Error(format!(
                        "媒体播放指令异常，已安全重置: {msg}"
                    )));
                }
            }
        }

        // 推进播放状态（全局防闪退护盾）。
        let speed = state.speed;
        let volume = state.volume;
        let looping = state.looping;
        let video_max_edge = state.video_max_edge;
        let last_seek_epoch = state.last_seek_epoch;
        let step_res = catch_unwind(AssertUnwindSafe(|| {
            let active = &mut state.active;
            let audio_out = &mut state.audio_out;
            match active {
                ActiveMedia::None => {}
                ActiveMedia::Audio(audio) => {
                    if audio.is_playing {
                        step_audio_playback(
                            audio,
                            audio_out,
                            speed,
                            volume,
                            looping,
                            last_seek_epoch,
                            &evt_tx,
                        );
                    }
                }
                #[cfg(windows)]
                ActiveMedia::Video(video) => {
                    if video.is_playing && !video.ended {
                        step_video_playback(
                            video,
                            audio_out,
                            speed,
                            volume,
                            looping,
                            video_max_edge,
                            last_seek_epoch,
                            &evt_tx,
                        );
                    }
                }
            }
        }));
        if let Err(payload) = step_res {
            let msg = panic_payload_message(payload);
            state.active = ActiveMedia::None;
            emit_zero_levels(&evt_tx);
            let _ = evt_tx.send(PlayerEvent::Error(format!(
                "媒体播放步进异常，已安全重置: {msg}"
            )));
        }
        #[cfg(not(windows))]
        let _ = video_max_edge;
    }
}

fn handle_command(cmd: PlayerCommand, state: &mut PlayerState, evt_tx: &Sender<PlayerEvent>) {
    match cmd {
        PlayerCommand::Stop { epoch } => {
            state.last_seek_epoch = state.last_seek_epoch.max(epoch);
            state.active = ActiveMedia::None;
            emit_zero_levels(evt_tx);
        }
        PlayerCommand::SetVolume(v) => {
            state.volume = sanitize_volume(v);
            match &state.active {
                ActiveMedia::Audio(a) => {
                    if let Some(sink) = a.sink.as_ref() {
                        sink.set_volume(state.volume);
                    }
                }
                #[cfg(windows)]
                ActiveMedia::Video(vid) => {
                    if let Some(sink) = vid.audio_sink.as_ref() {
                        sink.set_volume(state.volume);
                    }
                }
                ActiveMedia::None => {}
            }
        }
        PlayerCommand::SetSpeed(s) => {
            let new_speed = sanitize_speed(s);
            let old_speed = state.speed;
            state.speed = new_speed;
            match &mut state.active {
                ActiveMedia::Audio(a) => {
                    let pos = compute_clock_pos(
                        a.clock_anchor_pts,
                        a.clock_anchor_wall,
                        a.is_playing,
                        old_speed,
                        a.duration_secs,
                    );
                    a.position_secs = pos;
                    a.clock_anchor_pts = pos;
                    a.clock_anchor_wall = Instant::now();
                    if let Some(sink) = a.sink.as_ref() {
                        sink.set_speed(new_speed);
                    }
                }
                #[cfg(windows)]
                ActiveMedia::Video(vid) => {
                    let pos = compute_clock_pos(
                        vid.clock_anchor_pts,
                        vid.clock_anchor_wall,
                        vid.is_playing && !vid.ended,
                        old_speed,
                        vid.reader.duration_secs,
                    );
                    vid.position_secs = pos;
                    vid.clock_anchor_pts = pos;
                    vid.clock_anchor_wall = Instant::now();
                    if let Some(sink) = vid.audio_sink.as_ref() {
                        sink.set_speed(new_speed);
                    }
                }
                ActiveMedia::None => {}
            }
        }
        PlayerCommand::SetLoop(looping) => {
            state.looping = looping;
        }
        PlayerCommand::SetVideoMaxEdge(max_edge) => {
            let new_edge = sanitize_video_max_edge(max_edge);
            let changed = state.video_max_edge != new_edge;
            state.video_max_edge = new_edge;
            #[cfg(windows)]
            if changed
                && let ActiveMedia::Video(video) = &mut state.active
                && !video.is_playing
                && !video.ended
            {
                let target = video.position_secs;
                if video.reader.seek(target).is_ok()
                    && let Ok(mf::VideoRead::Frame(img, pts)) =
                        video.reader.read_next_video_frame(new_edge)
                {
                    if video.reader.has_audio() {
                        video.audio_sink = None;
                        video.audio_sink =
                            recreate_sink(&mut state.audio_out, state.volume, state.speed, false);
                    }
                    video.audio_eof = false;
                    video.spectrum_queue.clear();
                    let clamped = if video.reader.duration_secs > 0.0 {
                        pts.clamp(0.0, video.reader.duration_secs)
                    } else {
                        pts.max(0.0)
                    };
                    video.position_secs = clamped;
                    video.clock_anchor_pts = clamped;
                    video.clock_anchor_wall = Instant::now();
                    let _ = evt_tx.send(PlayerEvent::Frame(img));
                }
            }
            #[cfg(not(windows))]
            let _ = changed;
        }
        PlayerCommand::OpenAudio {
            path,
            autoplay,
            epoch,
        } => {
            state.last_seek_epoch = state.last_seek_epoch.max(epoch);
            state.active = ActiveMedia::None;
            emit_zero_levels(evt_tx);
            match open_audio_track(
                &path,
                &mut state.audio_out,
                state.volume,
                state.speed,
                autoplay,
            ) {
                Ok((audio, info_line)) => {
                    let dur = audio.duration_secs;
                    let playing = audio.is_playing;
                    state.active = ActiveMedia::Audio(Box::new(audio));
                    let _ = evt_tx.send(PlayerEvent::Loaded {
                        duration_secs: dur,
                        width: 0,
                        height: 0,
                        info_line,
                        is_audio_only: true,
                    });
                    let _ = evt_tx.send(PlayerEvent::Progress {
                        position_secs: 0.0,
                        duration_secs: dur,
                        is_playing: playing,
                        seek_epoch: state.last_seek_epoch,
                    });
                }
                Err(err) => {
                    let _ = evt_tx.send(PlayerEvent::Error(err));
                }
            }
        }
        PlayerCommand::OpenVideo {
            path,
            autoplay,
            epoch,
        } => {
            state.last_seek_epoch = state.last_seek_epoch.max(epoch);
            state.active = ActiveMedia::None;
            emit_zero_levels(evt_tx);
            #[cfg(windows)]
            {
                match open_video_track(
                    &path,
                    &mut state.audio_out,
                    state.volume,
                    state.speed,
                    state.video_max_edge,
                    autoplay,
                ) {
                    Ok((video, first_frame, info_line)) => {
                        let dur = video.reader.duration_secs;
                        let w = video.reader.width;
                        let h = video.reader.height;
                        let playing = video.is_playing;
                        let pos = video.position_secs;
                        state.active = ActiveMedia::Video(Box::new(video));
                        let _ = evt_tx.send(PlayerEvent::Loaded {
                            duration_secs: dur,
                            width: w,
                            height: h,
                            info_line,
                            is_audio_only: false,
                        });
                        if let Some(frame) = first_frame {
                            let _ = evt_tx.send(PlayerEvent::Frame(frame));
                        }
                        let _ = evt_tx.send(PlayerEvent::Progress {
                            position_secs: pos,
                            duration_secs: dur,
                            is_playing: playing,
                            seek_epoch: state.last_seek_epoch,
                        });
                    }
                    Err(err) => {
                        let _ = evt_tx.send(PlayerEvent::Error(err));
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (path, autoplay);
                let _ = evt_tx.send(PlayerEvent::Error(
                    "内置原生视频播放目前仅支持 Windows 10/11 平台".to_string(),
                ));
            }
        }
        PlayerCommand::Play => set_playing(state, true, evt_tx),
        PlayerCommand::Pause => set_playing(state, false, evt_tx),
        PlayerCommand::TogglePlay => {
            let currently_playing = match &state.active {
                ActiveMedia::None => false,
                ActiveMedia::Audio(a) => a.is_playing,
                #[cfg(windows)]
                ActiveMedia::Video(v) => v.is_playing && !v.ended,
            };
            set_playing(state, !currently_playing, evt_tx);
        }
        PlayerCommand::Seek { secs, epoch } => {
            state.last_seek_epoch = state.last_seek_epoch.max(epoch);
            perform_seek(state, sanitize_seek(secs), evt_tx);
        }
        PlayerCommand::SeekRelative { delta_secs, epoch } => {
            state.last_seek_epoch = state.last_seek_epoch.max(epoch);
            let delta = if delta_secs.is_finite() {
                delta_secs
            } else {
                0.0
            };
            let cur_pos = match &state.active {
                ActiveMedia::None => return,
                ActiveMedia::Audio(a) => compute_clock_pos(
                    a.clock_anchor_pts,
                    a.clock_anchor_wall,
                    a.is_playing,
                    state.speed,
                    a.duration_secs,
                ),
                #[cfg(windows)]
                ActiveMedia::Video(v) => compute_clock_pos(
                    v.clock_anchor_pts,
                    v.clock_anchor_wall,
                    v.is_playing && !v.ended,
                    state.speed,
                    v.reader.duration_secs,
                ),
            };
            perform_seek(state, (cur_pos + delta).max(0.0), evt_tx);
        }
    }
}

fn perform_seek(state: &mut PlayerState, secs: f64, evt_tx: &Sender<PlayerEvent>) {
    let seek_epoch = state.last_seek_epoch;
    let volume = state.volume;
    let speed = state.speed;
    let video_max_edge = state.video_max_edge;
    let active = &mut state.active;
    let audio_out = &mut state.audio_out;
    match active {
        ActiveMedia::None => {}
        ActiveMedia::Audio(audio) => {
            let target = if audio.duration_secs > 0.0 {
                secs.clamp(0.0, audio.duration_secs)
            } else {
                secs.max(0.0)
            };
            if let Err(err) = audio.reader.seek(target) {
                let _ = evt_tx.send(PlayerEvent::Error(format!("音频跳转失败: {err}")));
                return;
            }
            // 先释放旧 Sink 再重建新 Sink，彻底避免 rodio::Sink::clear() 在暂停态死锁。
            audio.sink = None;
            let Some(new_sink) = recreate_sink(audio_out, volume, speed, audio.is_playing) else {
                audio.is_playing = false;
                audio.levels = [0.0; NUM_LEVEL_BANDS];
                emit_zero_levels(evt_tx);
                let _ = evt_tx.send(PlayerEvent::Error("重建音频播放通道失败".to_string()));
                return;
            };
            audio.reached_eof = false;
            audio.spectrum_queue.clear();
            audio.position_secs = target;
            audio.clock_anchor_pts = target;
            audio.clock_anchor_wall = Instant::now();
            if audio.is_playing {
                // 跳转后立即预缓冲一块音频以降低起播延迟。
                if let Ok(Some((ch, sr, samples, pts))) = audio.reader.read_next_audio_chunk()
                    && !samples.is_empty()
                {
                    push_spectrum_chunk(&mut audio.spectrum_queue, pts, ch, sr, &samples);
                    new_sink.append(SamplesBuffer::new(ch, sr, samples));
                }
            } else {
                audio.levels = [0.0; NUM_LEVEL_BANDS];
                emit_zero_levels(evt_tx);
            }
            audio.sink = Some(new_sink);
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: audio.position_secs,
                duration_secs: audio.duration_secs,
                is_playing: audio.is_playing,
                seek_epoch,
            });
        }
        #[cfg(windows)]
        ActiveMedia::Video(video) => {
            let target = if video.reader.duration_secs > 0.0 {
                secs.clamp(0.0, video.reader.duration_secs)
            } else {
                secs.max(0.0)
            };
            if let Err(err) = video.reader.seek(target) {
                let _ = evt_tx.send(PlayerEvent::Error(format!("视频跳转失败: {err}")));
                return;
            }
            if video.reader.has_audio() {
                video.audio_sink = None;
                video.audio_sink = recreate_sink(audio_out, volume, speed, video.is_playing);
            }
            video.ended = false;
            video.audio_eof = false;
            video.spectrum_queue.clear();
            video.position_secs = target;
            video.clock_anchor_wall = Instant::now();
            video.clock_anchor_pts = target;
            // 跳转后循环尝试解码并展示首帧，即使处于暂停态也能实时预览画面。
            // 若只收到 Pending 则保留 target 为锚点，交由后续步进继续解码，绝不误判 EOF。
            let mut seek_frame = None;
            for _ in 0..4 {
                match video.reader.read_next_video_frame(video_max_edge) {
                    Ok(mf::VideoRead::Frame(img, pts)) => {
                        seek_frame = Some((img, pts));
                        break;
                    }
                    Ok(mf::VideoRead::Pending) => continue,
                    Ok(mf::VideoRead::Eof) | Err(_) => break,
                }
            }
            if let Some((img, pts)) = seek_frame {
                let clamped = if video.reader.duration_secs > 0.0 {
                    pts.clamp(0.0, video.reader.duration_secs)
                } else {
                    pts.max(0.0)
                };
                video.position_secs = clamped;
                video.clock_anchor_pts = clamped;
                video.clock_anchor_wall = Instant::now();
                let _ = evt_tx.send(PlayerEvent::Frame(img));
            }
            if !video.is_playing {
                video.levels = [0.0; NUM_LEVEL_BANDS];
                emit_zero_levels(evt_tx);
            }
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: video.position_secs,
                duration_secs: video.reader.duration_secs,
                is_playing: video.is_playing,
                seek_epoch,
            });
        }
    }
    #[cfg(not(windows))]
    let _ = video_max_edge;
}

fn set_playing(state: &mut PlayerState, play: bool, evt_tx: &Sender<PlayerEvent>) {
    let seek_epoch = state.last_seek_epoch;
    let volume = state.volume;
    let speed = state.speed;
    let active = &mut state.active;
    let audio_out = &mut state.audio_out;
    match active {
        ActiveMedia::None => {}
        ActiveMedia::Audio(audio) => {
            if play {
                let sink_empty = audio.sink.as_ref().is_none_or(Sink::empty);
                if audio.reached_eof && sink_empty {
                    let _ = audio.reader.seek(0.0);
                    audio.sink = None;
                    audio.sink = recreate_sink(audio_out, volume, speed, true);
                    audio.reached_eof = false;
                    audio.spectrum_queue.clear();
                    audio.position_secs = 0.0;
                } else if audio.sink.is_none() {
                    audio.sink = recreate_sink(audio_out, volume, speed, true);
                }
                audio.is_playing = audio.sink.is_some();
                audio.clock_anchor_pts = audio.position_secs;
                audio.clock_anchor_wall = Instant::now();
                if let Some(sink) = audio.sink.as_ref() {
                    sink.set_volume(volume);
                    sink.set_speed(speed);
                    sink.play();
                } else {
                    let _ = evt_tx.send(PlayerEvent::Error("音频播放通道不可用".to_string()));
                }
            } else {
                let pos = compute_clock_pos(
                    audio.clock_anchor_pts,
                    audio.clock_anchor_wall,
                    audio.is_playing,
                    speed,
                    audio.duration_secs,
                );
                audio.position_secs = pos;
                audio.clock_anchor_pts = pos;
                audio.clock_anchor_wall = Instant::now();
                audio.is_playing = false;
                if let Some(sink) = audio.sink.as_ref() {
                    sink.pause();
                }
                audio.levels = [0.0; NUM_LEVEL_BANDS];
                emit_zero_levels(evt_tx);
            }
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: audio.position_secs,
                duration_secs: audio.duration_secs,
                is_playing: audio.is_playing,
                seek_epoch,
            });
        }
        #[cfg(windows)]
        ActiveMedia::Video(video) => {
            if play {
                if video.ended {
                    let _ = video.reader.seek(0.0);
                    video.ended = false;
                    video.audio_eof = false;
                    video.spectrum_queue.clear();
                    video.position_secs = 0.0;
                    if video.reader.has_audio() {
                        video.audio_sink = None;
                        video.audio_sink = recreate_sink(audio_out, volume, speed, true);
                    }
                }
                video.is_playing = true;
                video.clock_anchor_pts = video.position_secs;
                video.clock_anchor_wall = Instant::now();
                if let Some(sink) = video.audio_sink.as_ref() {
                    sink.set_volume(volume);
                    sink.set_speed(speed);
                    sink.play();
                }
            } else {
                let pos = compute_clock_pos(
                    video.clock_anchor_pts,
                    video.clock_anchor_wall,
                    video.is_playing && !video.ended,
                    speed,
                    video.reader.duration_secs,
                );
                video.position_secs = pos;
                video.clock_anchor_pts = pos;
                video.clock_anchor_wall = Instant::now();
                video.is_playing = false;
                if let Some(sink) = video.audio_sink.as_ref() {
                    sink.pause();
                }
                video.levels = [0.0; NUM_LEVEL_BANDS];
                emit_zero_levels(evt_tx);
            }
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: video.position_secs,
                duration_secs: video.reader.duration_secs,
                is_playing: video.is_playing,
                seek_epoch,
            });
        }
    }
}

fn open_audio_track(
    path: &Path,
    audio_out: &mut Option<AudioOutput>,
    volume: f32,
    speed: f32,
    autoplay: bool,
) -> Result<(ActiveAudio, String), String> {
    // 先打开并校验音频流，避免对损坏文件无意义地初始化音频设备。
    let reader = AudioSourceReader::open(path)?;
    let sample_rate = reader.sample_rate();
    let channels = reader.channels();
    let duration_secs = reader.duration_secs();

    let handle = AudioOutput::ensure(audio_out)?;
    let sink = Sink::try_new(handle).map_err(|e| format!("创建音频播放通道失败: {e}"))?;
    sink.set_volume(volume);
    sink.set_speed(speed);
    if !autoplay {
        sink.pause();
    }

    let ch_label = match channels {
        1 => "单声道",
        2 => "立体声",
        _ => "多声道",
    };
    let info_line = if duration_secs > 0.0 {
        format!(
            "{:.1} kHz · {} · {}",
            sample_rate as f64 / 1000.0,
            ch_label,
            format_duration(duration_secs)
        )
    } else {
        format!("{:.1} kHz · {}", sample_rate as f64 / 1000.0, ch_label)
    };
    let now = Instant::now();
    Ok((
        ActiveAudio {
            reader,
            sink: Some(sink),
            duration_secs,
            is_playing: autoplay,
            position_secs: 0.0,
            clock_anchor_wall: now,
            clock_anchor_pts: 0.0,
            reached_eof: false,
            last_progress_emit: now,
            last_levels_emit: now,
            levels: [0.0; NUM_LEVEL_BANDS],
            spectrum_queue: VecDeque::new(),
        },
        info_line,
    ))
}

fn step_audio_playback(
    audio: &mut ActiveAudio,
    audio_out: &mut Option<AudioOutput>,
    speed: f32,
    volume: f32,
    looping: bool,
    seek_epoch: u64,
    evt_tx: &Sender<PlayerEvent>,
) {
    let Some(sink) = audio.sink.as_ref() else {
        audio.is_playing = false;
        audio.levels = [0.0; NUM_LEVEL_BANDS];
        emit_zero_levels(evt_tx);
        let _ = evt_tx.send(PlayerEvent::Error("音频播放通道不可用".to_string()));
        return;
    };

    // 1. 保持音频队列有轻量预缓冲（全部在后台线程解为 SamplesBuffer<f32>）。
    while !audio.reached_eof && sink.len() < AUDIO_PREBUFFER_CHUNKS {
        match audio.reader.read_next_audio_chunk() {
            Ok(Some((ch, sr, samples, pts))) => {
                if !samples.is_empty() {
                    push_spectrum_chunk(&mut audio.spectrum_queue, pts, ch, sr, &samples);
                    sink.append(SamplesBuffer::new(ch, sr, samples));
                }
            }
            Ok(None) => {
                audio.reached_eof = true;
                break;
            }
            Err(err) => {
                audio.is_playing = false;
                audio.levels = [0.0; NUM_LEVEL_BANDS];
                audio.spectrum_queue.clear();
                emit_zero_levels(evt_tx);
                let _ = evt_tx.send(PlayerEvent::Error(format!("音频解码中断: {err}")));
                return;
            }
        }
    }

    let sink_empty = sink.empty();

    // 2. 使用精确时钟推进当前位置（绝不依赖易中毒的 sink.get_pos()）。
    let pos = compute_clock_pos(
        audio.clock_anchor_pts,
        audio.clock_anchor_wall,
        true,
        speed,
        audio.duration_secs,
    );
    audio.position_secs = pos;

    // 3. 到达末尾处理（支持单曲循环）。
    if audio.reached_eof && sink_empty {
        if looping && audio.reader.seek(0.0).is_ok() {
            audio.reached_eof = false;
            audio.position_secs = 0.0;
            audio.clock_anchor_pts = 0.0;
            audio.clock_anchor_wall = Instant::now();
            audio.spectrum_queue.clear();
            audio.sink = None;
            let Some(new_sink) = recreate_sink(audio_out, volume, speed, true) else {
                audio.is_playing = false;
                let _ = evt_tx.send(PlayerEvent::Error("重建音频播放通道失败".to_string()));
                return;
            };
            audio.sink = Some(new_sink);
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: 0.0,
                duration_secs: audio.duration_secs,
                is_playing: true,
                seek_epoch,
            });
            return;
        }
        audio.is_playing = false;
        audio.levels = [0.0; NUM_LEVEL_BANDS];
        audio.spectrum_queue.clear();
        audio.position_secs = audio.duration_secs.max(pos);
        audio.clock_anchor_pts = audio.position_secs;
        audio.clock_anchor_wall = Instant::now();
        let _ = evt_tx.send(PlayerEvent::Progress {
            position_secs: audio.position_secs,
            duration_secs: audio.duration_secs,
            is_playing: false,
            seek_epoch,
        });
        emit_zero_levels(evt_tx);
        let _ = evt_tx.send(PlayerEvent::Ended);
        return;
    }

    // 4. 每 ~33ms 推送一次真实 24 频段平滑能量谱。
    if audio.last_levels_emit.elapsed() >= AUDIO_LEVEL_INTERVAL {
        audio.last_levels_emit = Instant::now();
        let levels = sample_spectrum_levels(&mut audio.spectrum_queue, pos, &audio.levels);
        audio.levels = levels;
        let _ = evt_tx.send(PlayerEvent::AudioLevels(levels));
    }

    // 5. 每 ~80ms 推送一次进度心跳。
    if audio.last_progress_emit.elapsed() >= PROGRESS_INTERVAL {
        audio.last_progress_emit = Instant::now();
        let _ = evt_tx.send(PlayerEvent::Progress {
            position_secs: pos,
            duration_secs: audio.duration_secs,
            is_playing: true,
            seek_epoch,
        });
    }
}

#[cfg(windows)]
fn open_video_track(
    path: &Path,
    audio_out: &mut Option<AudioOutput>,
    volume: f32,
    speed: f32,
    video_max_edge: u32,
    autoplay: bool,
) -> Result<(ActiveVideo, Option<DecodedImage>, String), String> {
    let mut reader = mf::MfVideoReader::open(path)?;
    let audio_sink = if reader.has_audio() {
        AudioOutput::ensure(audio_out)
            .ok()
            .and_then(|h| Sink::try_new(h).ok())
            .inspect(|sink| {
                sink.set_volume(volume);
                sink.set_speed(speed);
                if !autoplay {
                    sink.pause();
                }
            })
    } else {
        None
    };

    // 立刻解码首帧用于界面预览。
    let mut first_frame = None;
    for _ in 0..4 {
        match reader.read_next_video_frame(video_max_edge)? {
            mf::VideoRead::Frame(img, _) => {
                first_frame = Some(img);
                break;
            }
            mf::VideoRead::Pending => continue,
            mf::VideoRead::Eof => break,
        }
    }

    let mut info = format!("{}×{}", reader.width, reader.height);
    if reader.duration_secs > 0.0 {
        info.push_str(&format!(" · {}", format_duration(reader.duration_secs)));
    }
    if reader.has_audio() {
        info.push_str(" · 含音轨");
    } else {
        info.push_str(" · 无音轨");
    }

    let now = Instant::now();
    let active = ActiveVideo {
        reader,
        audio_sink,
        audio_eof: false,
        is_playing: autoplay,
        position_secs: 0.0,
        clock_anchor_wall: now,
        clock_anchor_pts: 0.0,
        last_progress_emit: now,
        last_levels_emit: now,
        levels: [0.0; NUM_LEVEL_BANDS],
        spectrum_queue: VecDeque::new(),
        ended: false,
    };
    Ok((active, first_frame, info))
}

#[cfg(windows)]
fn finish_video_eof(video: &mut ActiveVideo, seek_epoch: u64, evt_tx: &Sender<PlayerEvent>) {
    video.is_playing = false;
    video.ended = true;
    video.levels = [0.0; NUM_LEVEL_BANDS];
    video.spectrum_queue.clear();
    if let Some(sink) = video.audio_sink.as_ref() {
        sink.pause();
    }
    let _ = evt_tx.send(PlayerEvent::Progress {
        position_secs: video.reader.duration_secs.max(video.position_secs),
        duration_secs: video.reader.duration_secs,
        is_playing: false,
        seek_epoch,
    });
    emit_zero_levels(evt_tx);
    let _ = evt_tx.send(PlayerEvent::Ended);
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn step_video_playback(
    video: &mut ActiveVideo,
    audio_out: &mut Option<AudioOutput>,
    speed: f32,
    volume: f32,
    looping: bool,
    video_max_edge: u32,
    seek_epoch: u64,
    evt_tx: &Sender<PlayerEvent>,
) {
    // 1. 保持音频队列有轻微预缓冲，并记录频谱块。
    if let Some(sink) = video.audio_sink.as_ref() {
        while !video.audio_eof && sink.len() < AUDIO_PREBUFFER_CHUNKS {
            match video.reader.read_next_audio_chunk() {
                Ok(Some((channels, sample_rate, samples, pts))) => {
                    if !samples.is_empty() {
                        push_spectrum_chunk(
                            &mut video.spectrum_queue,
                            pts,
                            channels,
                            sample_rate,
                            &samples,
                        );
                        sink.append(SamplesBuffer::new(channels, sample_rate, samples));
                    }
                }
                Ok(None) => {
                    video.audio_eof = true;
                    break;
                }
                Err(_) => break,
            }
        }
    }

    // 2. 按系统时钟与倍速推进视频帧。
    let elapsed = video.clock_anchor_wall.elapsed().as_secs_f64();
    let target_pts = video.clock_anchor_pts + elapsed * (speed as f64);

    if video.audio_sink.is_some() && video.last_levels_emit.elapsed() >= AUDIO_LEVEL_INTERVAL {
        video.last_levels_emit = Instant::now();
        let levels = sample_spectrum_levels(&mut video.spectrum_queue, target_pts, &video.levels);
        video.levels = levels;
        let _ = evt_tx.send(PlayerEvent::AudioLevels(levels));
    }

    if target_pts + 0.004 < video.position_secs {
        return;
    }

    // 倍速 > 1.0 时每次步进最多追赶跳过 4 帧（只发最后一帧给 UI），保证流畅不掉队。
    let max_reads = if speed > 1.0 { 5 } else { 1 };
    let mut latest_frame: Option<(DecodedImage, f64)> = None;
    let mut hit_eof = false;

    for i in 0..max_reads {
        match video.reader.read_next_video_frame(video_max_edge) {
            Ok(mf::VideoRead::Frame(img, pts)) => {
                latest_frame = Some((img, pts));
                if pts + 0.004 >= target_pts || i + 1 == max_reads {
                    break;
                }
            }
            Ok(mf::VideoRead::Pending) => {
                break;
            }
            Ok(mf::VideoRead::Eof) => {
                hit_eof = true;
                break;
            }
            Err(err) => {
                video.is_playing = false;
                video.levels = [0.0; NUM_LEVEL_BANDS];
                video.spectrum_queue.clear();
                emit_zero_levels(evt_tx);
                let _ = evt_tx.send(PlayerEvent::Error(format!("视频解码中断: {err}")));
                return;
            }
        }
    }

    if let Some((img, pts)) = latest_frame {
        // 若解码滞后过多，重新对齐时钟锚点避免无限追帧卡死。
        if target_pts - pts > 0.5 {
            video.clock_anchor_wall = Instant::now();
            video.clock_anchor_pts = pts;
        }
        video.position_secs = pts;
        let _ = evt_tx.send(PlayerEvent::Frame(img));
        if video.last_progress_emit.elapsed() >= PROGRESS_INTERVAL {
            video.last_progress_emit = Instant::now();
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: video.position_secs,
                duration_secs: video.reader.duration_secs,
                is_playing: true,
                seek_epoch,
            });
        }
    }

    if hit_eof {
        if looping && video.reader.seek(0.0).is_ok() {
            video.ended = false;
            video.audio_eof = false;
            video.position_secs = 0.0;
            video.clock_anchor_wall = Instant::now();
            video.clock_anchor_pts = 0.0;
            video.spectrum_queue.clear();
            if video.reader.has_audio() {
                video.audio_sink = None;
                video.audio_sink = recreate_sink(audio_out, volume, speed, true);
            }
            let _ = evt_tx.send(PlayerEvent::Progress {
                position_secs: 0.0,
                duration_secs: video.reader.duration_secs,
                is_playing: true,
                seek_epoch,
            });
        } else {
            finish_video_eof(video, seek_epoch, evt_tx);
        }
    }
}

fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(windows)]
mod mf {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
        MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_VERSION,
        MFAudioFormat_Float, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL,
        MFMediaType_Audio, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
        MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToInt64};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::{GUID, PCWSTR};

    use super::AudioChunk;
    use crate::decode::DecodedImage;

    // Media Foundation 固定流索引与标志（ABI 常量，不依赖 crate 整型封装差异）。
    const STREAM_FIRST_VIDEO: u32 = 0xFFFF_FFFC;
    const STREAM_FIRST_AUDIO: u32 = 0xFFFF_FFFD;
    const STREAM_ALL_STREAMS: u32 = 0xFFFF_FFFE;
    const STREAM_MEDIASOURCE: u32 = 0xFFFF_FFFF;
    const FLAG_ENDOFSTREAM: u32 = 0x0000_0002;

    /// 线程级 COM + Media Foundation 生命周期守卫。
    pub struct MfSession {
        co_inited: bool,
    }

    impl MfSession {
        pub fn init() -> Result<Self, String> {
            let co_inited = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
                .map_err(|e| format!("初始化 Windows Media Foundation 失败: {e}"))?;
            Ok(Self { co_inited })
        }
    }

    impl Drop for MfSession {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                if self.co_inited {
                    CoUninitialize();
                }
            }
        }
    }

    fn query_duration_secs(reader: &IMFSourceReader) -> f64 {
        unsafe {
            reader
                .GetPresentationAttribute(STREAM_MEDIASOURCE, &MF_PD_DURATION)
                .ok()
                .and_then(|prop| PropVariantToInt64(&prop).ok())
                .map(|ticks| (ticks.max(0) as f64) / 10_000_000.0)
                .unwrap_or(0.0)
        }
    }

    fn configure_float_audio(reader: &IMFSourceReader) -> Option<(u16, u32)> {
        let atype = unsafe { MFCreateMediaType() }.ok()?;
        let ok = unsafe {
            atype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                && atype.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).is_ok()
                && reader
                    .SetCurrentMediaType(STREAM_FIRST_AUDIO, None, &atype)
                    .is_ok()
        };
        if !ok {
            return None;
        }
        let actual_a = unsafe { reader.GetCurrentMediaType(STREAM_FIRST_AUDIO) }.ok()?;
        let subtype = unsafe { actual_a.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
        if subtype != MFAudioFormat_Float {
            return None;
        }
        let ch = unsafe { actual_a.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
        let sr = unsafe { actual_a.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
        if ch > 0 && sr > 0 {
            Some((ch as u16, sr))
        } else {
            None
        }
    }

    fn extract_float_pcm(sample: &IMFSample) -> Result<Vec<f32>, String> {
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }
            .map_err(|e| format!("获取音频缓冲区失败: {e}"))?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len: u32 = 0;
        unsafe { buffer.Lock(&mut ptr, None, Some(&mut cur_len)) }
            .map_err(|e| format!("锁定音频缓冲区失败: {e}"))?;

        let mut out = Vec::new();
        if !ptr.is_null() && cur_len >= 4 {
            let data = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
            out.reserve(data.len() / 4);
            for chunk in data.chunks_exact(4) {
                out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
        unsafe {
            let _ = buffer.Unlock();
        }
        Ok(out)
    }

    /// Windows Media Foundation 纯音频 `IMFSourceReader` 封装（自动忽略视频/封面图流）。
    pub struct MfAudioReader {
        reader: IMFSourceReader,
        pub channels: u16,
        pub sample_rate: u32,
        pub duration_secs: f64,
    }

    impl MfAudioReader {
        pub fn open(path: &Path) -> Result<Self, String> {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let reader =
                unsafe { MFCreateSourceReaderFromURL(PCWSTR::from_raw(wide.as_ptr()), None) }
                    .map_err(|e| format!("Windows 无法打开该音频文件: {e}"))?;

            // 禁用所有非音频流（如 MP3/M4A 内嵌封面图），仅选择第一条音频流。
            unsafe {
                let _ = reader.SetStreamSelection(STREAM_ALL_STREAMS, false);
                reader
                    .SetStreamSelection(STREAM_FIRST_AUDIO, true)
                    .map_err(|e| format!("未找到有效音频流: {e}"))?;
            }

            let (channels, sample_rate) = configure_float_audio(&reader).ok_or_else(|| {
                "Windows Media Foundation 无法将该音频解码为 Float PCM".to_string()
            })?;
            let duration_secs = query_duration_secs(&reader);

            Ok(Self {
                reader,
                channels,
                sample_rate,
                duration_secs,
            })
        }

        pub fn seek(&mut self, secs: f64) -> Result<(), String> {
            let ticks = (secs.max(0.0) * 10_000_000.0) as i64;
            let prop = PROPVARIANT::from(ticks);
            unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &prop) }
                .map_err(|e| format!("SetCurrentPosition 失败: {e}"))
        }

        /// 读取下一块音频样本（IEEE Float PCM），返回 `(channels, sample_rate, samples, pts_secs)`。
        pub fn read_next_audio_chunk(&mut self) -> Result<Option<AudioChunk>, String> {
            for _ in 0..16 {
                let mut actual_stream = 0u32;
                let mut flags = 0u32;
                let mut timestamp = 0i64;
                let mut sample: Option<IMFSample> = None;
                unsafe {
                    self.reader
                        .ReadSample(
                            STREAM_FIRST_AUDIO,
                            0,
                            Some(&mut actual_stream),
                            Some(&mut flags),
                            Some(&mut timestamp),
                            Some(&mut sample),
                        )
                        .map_err(|e| format!("读取音频样本失败: {e}"))?;
                }
                if (flags & FLAG_ENDOFSTREAM) != 0 {
                    return Ok(None);
                }
                let Some(sample) = sample else {
                    continue;
                };
                let out = extract_float_pcm(&sample)?;
                if !out.is_empty() {
                    let pts = (timestamp.max(0) as f64) / 10_000_000.0;
                    return Ok(Some((self.channels, self.sample_rate, out, pts)));
                }
            }
            Ok(Some((self.channels, self.sample_rate, Vec::new(), 0.0)))
        }
    }

    /// 视频单帧读取结果（明确区分真实 EOF 与暂时无样本/流标记）。
    pub enum VideoRead {
        Frame(DecodedImage, f64),
        Pending,
        Eof,
    }

    /// Windows Media Foundation `IMFSourceReader` 封装（视频 RGB32 + 音频 Float PCM）。
    pub struct MfVideoReader {
        reader: IMFSourceReader,
        pub width: u32,
        pub height: u32,
        stride: i32,
        pub duration_secs: f64,
        audio_channels: u16,
        audio_sample_rate: u32,
        audio_enabled: bool,
    }

    impl MfVideoReader {
        pub fn open(path: &Path) -> Result<Self, String> {
            let mut attrs: Option<IMFAttributes> = None;
            unsafe { MFCreateAttributes(&mut attrs, 1) }
                .map_err(|e| format!("创建 MF 属性表失败: {e}"))?;
            let attrs = attrs.ok_or_else(|| "MFCreateAttributes 返回空".to_string())?;
            unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
                .map_err(|e| format!("启用 MF 视频颜色转换失败: {e}"))?;

            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let reader =
                unsafe { MFCreateSourceReaderFromURL(PCWSTR::from_raw(wide.as_ptr()), &attrs) }
                    .map_err(|e| {
                        format!("Windows 无法打开该视频文件（可能缺少系统编解码器）: {e}")
                    })?;

            // 配置视频流输出为 RGB32（BGRA8）。
            let vtype: IMFMediaType =
                unsafe { MFCreateMediaType() }.map_err(|e| format!("创建视频媒体类型失败: {e}"))?;
            unsafe {
                vtype
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| format!("设置视频主类型失败: {e}"))?;
                vtype
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                    .map_err(|e| format!("设置 RGB32 输出格式失败: {e}"))?;
                reader
                    .SetCurrentMediaType(STREAM_FIRST_VIDEO, None, &vtype)
                    .map_err(|e| format!("该视频编码暂不被 Windows Media Foundation 支持: {e}"))?;
            }

            let actual_vtype = unsafe { reader.GetCurrentMediaType(STREAM_FIRST_VIDEO) }
                .map_err(|e| format!("读取视频输出格式失败: {e}"))?;
            let frame_size = unsafe { actual_vtype.GetUINT64(&MF_MT_FRAME_SIZE) }
                .map_err(|e| format!("读取视频分辨率失败: {e}"))?;
            let width = ((frame_size >> 32) as u32).max(1);
            let height = ((frame_size & 0xFFFF_FFFF) as u32).max(1);
            let stride = unsafe { actual_vtype.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                .map(|v| v as i32)
                .unwrap_or((width * 4) as i32);

            let duration_secs = query_duration_secs(&reader);

            // 可选配置音频流输出为 IEEE Float PCM（无音轨的视频优雅降级为静音播放）。
            let (audio_enabled, audio_channels, audio_sample_rate) =
                match configure_float_audio(&reader) {
                    Some((ch, sr)) => (true, ch, sr),
                    None => (false, 2, 48_000),
                };

            Ok(Self {
                reader,
                width,
                height,
                stride,
                duration_secs,
                audio_channels,
                audio_sample_rate,
                audio_enabled,
            })
        }

        pub fn has_audio(&self) -> bool {
            self.audio_enabled
        }

        pub fn seek(&mut self, secs: f64) -> Result<(), String> {
            let ticks = (secs.max(0.0) * 10_000_000.0) as i64;
            let prop = PROPVARIANT::from(ticks);
            unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &prop) }
                .map_err(|e| format!("SetCurrentPosition 失败: {e}"))
        }

        /// 读取下一帧视频并按 `max_edge` 等比降采样转为 RGBA8，同时返回 PTS（秒）。
        ///
        /// 仅在真正收到 `FLAG_ENDOFSTREAM` 时返回 `VideoRead::Eof`；若 64 次读取仍仅遇到
        /// 空样本或流事件标记（如 `STREAMTICK` / `MEDIATYPECHANGED`）则返回 `VideoRead::Pending`。
        pub fn read_next_video_frame(&mut self, max_edge: u32) -> Result<VideoRead, String> {
            for _ in 0..64 {
                let mut actual_stream = 0u32;
                let mut flags = 0u32;
                let mut timestamp = 0i64;
                let mut sample: Option<IMFSample> = None;
                unsafe {
                    self.reader
                        .ReadSample(
                            STREAM_FIRST_VIDEO,
                            0,
                            Some(&mut actual_stream),
                            Some(&mut flags),
                            Some(&mut timestamp),
                            Some(&mut sample),
                        )
                        .map_err(|e| format!("读取视频样本失败: {e}"))?;
                }
                if (flags & FLAG_ENDOFSTREAM) != 0 {
                    return Ok(VideoRead::Eof);
                }
                let Some(sample) = sample else {
                    continue;
                };
                let buffer = unsafe { sample.ConvertToContiguousBuffer() }
                    .map_err(|e| format!("获取视频帧缓冲区失败: {e}"))?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len: u32 = 0;
                unsafe { buffer.Lock(&mut ptr, None, Some(&mut cur_len)) }
                    .map_err(|e| format!("锁定视频帧缓冲区失败: {e}"))?;

                let img = if !ptr.is_null() && cur_len > 0 {
                    let data = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
                    Some(bgra_to_rgba_scaled(
                        data,
                        self.width,
                        self.height,
                        self.stride,
                        max_edge,
                    ))
                } else {
                    None
                };
                unsafe {
                    let _ = buffer.Unlock();
                }

                if let Some(img) = img {
                    let pts = (timestamp.max(0) as f64) / 10_000_000.0;
                    return Ok(VideoRead::Frame(img, pts));
                }
            }
            Ok(VideoRead::Pending)
        }

        /// 读取下一块音频样本（IEEE Float PCM），返回 `(channels, sample_rate, samples, pts_secs)`。
        pub fn read_next_audio_chunk(&mut self) -> Result<Option<AudioChunk>, String> {
            if !self.audio_enabled {
                return Ok(None);
            }
            let mut actual_stream = 0u32;
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader
                    .ReadSample(
                        STREAM_FIRST_AUDIO,
                        0,
                        Some(&mut actual_stream),
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("读取音频样本失败: {e}"))?;
            }
            if (flags & FLAG_ENDOFSTREAM) != 0 {
                return Ok(None);
            }
            let Some(sample) = sample else {
                return Ok(Some((
                    self.audio_channels,
                    self.audio_sample_rate,
                    Vec::new(),
                    0.0,
                )));
            };
            let out = extract_float_pcm(&sample)?;
            let pts = (timestamp.max(0) as f64) / 10_000_000.0;
            Ok(Some((
                self.audio_channels,
                self.audio_sample_rate,
                out,
                pts,
            )))
        }
    }

    /// 将 Media Foundation RGB32（BGRA，支持正/负 stride）快速等比缩放转为 RGBA8。
    fn bgra_to_rgba_scaled(
        data: &[u8],
        src_w: u32,
        src_h: u32,
        stride: i32,
        max_edge: u32,
    ) -> DecodedImage {
        let abs_stride = (stride.unsigned_abs() as usize).max((src_w as usize) * 4);
        let bottom_up = stride < 0;
        let max_src = src_w.max(src_h).max(1);
        let (dst_w, dst_h) = if max_src > max_edge && max_edge > 0 {
            let scale = max_edge as f64 / max_src as f64;
            (
                ((src_w as f64 * scale).round() as u32).max(1),
                ((src_h as f64 * scale).round() as u32).max(1),
            )
        } else {
            (src_w, src_h)
        };

        let mut pixels = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        for dy in 0..dst_h {
            let sy = ((dy as u64) * (src_h as u64) / (dst_h as u64)) as usize;
            let row_idx = if bottom_up {
                (src_h as usize).saturating_sub(1 + sy)
            } else {
                sy
            };
            let row_start = row_idx.saturating_mul(abs_stride);
            let dst_row_start = (dy as usize) * (dst_w as usize) * 4;
            for dx in 0..dst_w {
                let sx = ((dx as u64) * (src_w as u64) / (dst_w as u64)) as usize;
                let src_off = row_start + sx * 4;
                let dst_off = dst_row_start + (dx as usize) * 4;
                if src_off + 3 < data.len() {
                    pixels[dst_off] = data[src_off + 2]; // R
                    pixels[dst_off + 1] = data[src_off + 1]; // G
                    pixels[dst_off + 2] = data[src_off]; // B
                    pixels[dst_off + 3] = 255; // A
                }
            }
        }
        DecodedImage {
            width: dst_w,
            height: dst_h,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp_path(ext: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        std::env::temp_dir().join(format!("refcanvas_player_test_{pid}_{id}.{ext}"))
    }

    fn write_test_wav(path: &Path, sample_rate: u32, duration_secs: f32, freq_hz: f32) {
        let channels: u16 = 1;
        let bits_per_sample: u16 = 16;
        let num_frames = (sample_rate as f32 * duration_secs).round() as u32;
        let data_size = num_frames * channels as u32 * (bits_per_sample as u32 / 8);
        let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
        let block_align = channels * (bits_per_sample / 8);
        let riff_size = 36 + data_size;

        let mut buf = Vec::with_capacity(44 + data_size as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());

        for i in 0..num_frames {
            let t = i as f32 / sample_rate as f32;
            let sample = (TAU * freq_hz * t).sin() * 0.6;
            let s16 = (sample * i16::MAX as f32) as i16;
            buf.extend_from_slice(&s16.to_le_bytes());
        }

        let mut f = File::create(path).expect("create temp wav");
        f.write_all(&buf).expect("write temp wav");
    }

    fn wait_for_event<F>(
        player: &MediaPlayer,
        timeout: Duration,
        mut pred: F,
    ) -> Option<PlayerEvent>
    where
        F: FnMut(&PlayerEvent) -> bool,
    {
        let start = Instant::now();
        while start.elapsed() < timeout {
            while let Some(evt) = player.try_recv() {
                if pred(&evt) {
                    return Some(evt);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn compute_audio_levels_silence_and_sine() {
        let zeros = vec![0.0_f32; 1024];
        let prev_zero = [0.0_f32; 24];
        let silent_out = compute_audio_levels(&zeros, 1, &prev_zero);
        assert!(silent_out.iter().all(|&v| v == 0.0));

        // 已有能量时输入静音应平滑衰减。
        let prev_active = [0.8_f32; 24];
        let decayed = compute_audio_levels(&zeros, 1, &prev_active);
        for &v in &decayed {
            assert!(v > 0.0 && v < 0.8, "expected smooth decay, got {v}");
        }

        // 正弦波输入应在 0.0..=1.0 范围内并产生明显能量。
        let sr = 44_100.0_f32;
        let sine: Vec<f32> = (0..1024)
            .map(|i| (TAU * 1000.0 * i as f32 / sr).sin() * 0.8)
            .collect();
        let levels = compute_audio_levels(&sine, 1, &prev_zero);
        for &v in &levels {
            assert!((0.0..=1.0).contains(&v), "level out of range: {v}");
        }
        let peak = levels.iter().copied().fold(0.0_f32, f32::max);
        assert!(peak > 0.3, "expected clear sine wave energy, got {peak}");
    }

    /// 无声卡环境（如 CI 容器）打开合法音频会得到 cpal 的 NoDevice 错误。
    /// 只有这种情况跳过测试，其他错误照常让测试失败。
    fn audio_output_unavailable(err: &str) -> bool {
        err.contains("NoDevice") || err.contains("无法打开音频输出设备")
    }

    #[test]
    fn wav_playback_lifecycle_and_accurate_duration() {
        let path = unique_temp_path("wav");
        write_test_wav(&path, 44_100, 0.2, 440.0);

        let player = MediaPlayer::new();
        player.set_video_max_edge(1920);
        player.set_loop(true);
        player.set_speed(1.5);
        player.open_audio(&path, false);

        let loaded = wait_for_event(&player, Duration::from_secs(5), |e| {
            matches!(e, PlayerEvent::Loaded { .. } | PlayerEvent::Error(_))
        });

        let Some(evt) = loaded else {
            let _ = std::fs::remove_file(&path);
            panic!("timed out waiting for Loaded or Error event");
        };

        match evt {
            PlayerEvent::Loaded {
                duration_secs,
                is_audio_only,
                ..
            } => {
                assert!(is_audio_only);
                assert!(
                    (0.15..=0.30).contains(&duration_secs),
                    "unexpected WAV duration: {duration_secs}"
                );
            }
            PlayerEvent::Error(err) => {
                let _ = std::fs::remove_file(&path);
                if audio_output_unavailable(&err) {
                    eprintln!("skipped: no audio output device ({err})");
                    return;
                }
                panic!("unexpected error opening valid WAV: {err}");
            }
            _ => unreachable!(),
        }

        player.play();
        std::thread::sleep(Duration::from_millis(60));
        player.seek_relative(0.05);
        player.seek_relative(-0.02);
        player.set_speed(2.0);
        player.set_loop(false);
        std::thread::sleep(Duration::from_millis(60));
        player.pause();
        player.stop();
        drop(player);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupted_mp3_returns_error_without_panic() {
        let path = unique_temp_path("mp3");
        let garbage = [0xFFu8, 0xFB, 0x90, 0x00, 0xDE, 0xAD, 0xBE, 0xEF];
        let mut repeated = Vec::with_capacity(1024);
        for _ in 0..128 {
            repeated.extend_from_slice(&garbage);
        }
        std::fs::write(&path, &repeated).expect("write corrupt mp3");

        let player = MediaPlayer::new();
        player.open_audio(&path, true);

        let evt = wait_for_event(&player, Duration::from_secs(5), |e| {
            matches!(e, PlayerEvent::Error(_) | PlayerEvent::Loaded { .. })
        });
        drop(player);
        let _ = std::fs::remove_file(&path);

        match evt {
            Some(PlayerEvent::Error(_)) => {}
            other => panic!("expected PlayerEvent::Error for corrupted mp3, got {other:?}"),
        }
    }

    #[test]
    fn paused_seek_does_not_deadlock_and_epoch_monotonic() {
        let path = unique_temp_path("wav");
        write_test_wav(&path, 44_100, 0.6, 440.0);

        let player = MediaPlayer::new();
        let e_init = player.current_seek_epoch();

        player.open_audio(&path, true);
        let e_open = player.current_seek_epoch();
        assert!(e_open > e_init, "open_audio should increment seek_epoch");

        let loaded = wait_for_event(&player, Duration::from_secs(5), |e| {
            matches!(e, PlayerEvent::Loaded { .. } | PlayerEvent::Error(_))
        });
        match loaded {
            Some(PlayerEvent::Loaded { .. }) => {}
            Some(PlayerEvent::Error(err)) if audio_output_unavailable(&err) => {
                let _ = std::fs::remove_file(&path);
                eprintln!("skipped: no audio output device ({err})");
                return;
            }
            other => {
                let _ = std::fs::remove_file(&path);
                panic!("expected Loaded event for valid WAV, got {other:?}");
            }
        }

        // 播放片刻确保音频 Sink 队列非空，再暂停（此状态曾导致 rodio::Sink::clear() 永久死锁）。
        std::thread::sleep(Duration::from_millis(60));
        player.pause();
        let paused = wait_for_event(&player, Duration::from_secs(3), |e| {
            matches!(
                e,
                PlayerEvent::Progress {
                    is_playing: false,
                    ..
                }
            )
        });
        assert!(paused.is_some(), "expected paused Progress event");

        let e_before = player.current_seek_epoch();
        player.seek(0.30);
        let e_seek1 = player.current_seek_epoch();
        assert!(e_seek1 > e_before, "first seek should increment seek_epoch");

        player.seek(0.10);
        let e_seek2 = player.current_seek_epoch();
        assert!(e_seek2 > e_seek1, "second seek should increment seek_epoch");

        player.seek_relative(0.05);
        let e_seek3 = player.current_seek_epoch();
        assert!(
            e_seek3 > e_seek2,
            "seek_relative should increment seek_epoch"
        );

        let seek_evt = wait_for_event(&player, Duration::from_secs(3), |e| {
            matches!(
                e,
                PlayerEvent::Progress { seek_epoch, .. } if *seek_epoch == e_seek3
            )
        });
        match seek_evt {
            Some(PlayerEvent::Progress {
                position_secs,
                is_playing,
                seek_epoch,
                ..
            }) => {
                assert_eq!(seek_epoch, e_seek3);
                assert!(!is_playing);
                assert!(
                    (0.12..=0.18).contains(&position_secs),
                    "expected seek position near 0.15s, got {position_secs}"
                );
            }
            other => {
                let _ = std::fs::remove_file(&path);
                panic!("paused seek timed out or returned unexpected event: {other:?}");
            }
        }

        player.stop();
        let e_stop = player.current_seek_epoch();
        assert!(e_stop > e_seek3, "stop should increment seek_epoch");

        drop(player);
        let _ = std::fs::remove_file(&path);
    }
}
