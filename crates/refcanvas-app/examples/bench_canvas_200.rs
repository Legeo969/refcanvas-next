//! M1-T4 压测示例：200 张 4K 测试图铺在无限画布上，模拟连续缩放与平移，
//! 输出平均帧耗时、P99 帧耗时、显存峰值与淘汰次数。
//!
//! 运行：`cargo run --release -p refcanvas-app --example bench_canvas_200 [帧数]`

use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use refcanvas_core::{
    AssetId, BoardItemId, BoardItemRenderDesc, CameraDampingMode, CameraTransform,
    CanvasFrameSnapshot,
};
use refcanvas_render::scene::{SceneItem, build_desired_textures, build_draw_requests};
use refcanvas_render::{CanvasRenderer, TextureKey};

const ITEM_COLS: u32 = 20;
const ITEM_ROWS: u32 = 10;
const IMAGE_W: u32 = 3840;
const IMAGE_H: u32 = 2160;
const SPACING_X: f32 = 4200.0;
const SPACING_Y: f32 = 2400.0;
const VIEWPORT: [f32; 2] = [1920.0, 1080.0];
const VRAM_BUDGET_BYTES: usize = 1024 * 1024 * 1024;
/// 每帧最多上传的纹理数（模拟异步解码结果逐帧到达）。
const UPLOADS_PER_FRAME: usize = 2;

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// 快速生成一张 4K 渐变测试图（RGBA8）。
fn make_test_image(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let mut pixels = vec![0u8; row_bytes * height as usize];
    for (y, row) in pixels.chunks_exact_mut(row_bytes).enumerate() {
        let g = ((y as u32 * 255) / height.max(1)) as u8;
        let b = ((seed.wrapping_mul(37)) % 256) as u8;
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            px[0] = ((x as u32 * 255) / width.max(1)) as u8;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
    }
    pixels
}

fn build_items() -> Vec<SceneItem> {
    let mut items = Vec::with_capacity((ITEM_COLS * ITEM_ROWS) as usize);
    let mut index = 0u64;
    for row in 0..ITEM_ROWS {
        for col in 0..ITEM_COLS {
            index += 1;
            let x = col as f32 * SPACING_X - (ITEM_COLS as f32 * SPACING_X) * 0.5;
            let y = row as f32 * SPACING_Y - (ITEM_ROWS as f32 * SPACING_Y) * 0.5;
            items.push(SceneItem {
                item_id: BoardItemId(index),
                asset: AssetId(index),
                position: [x, y],
                rotation: 0.0,
                scale: [1.0, 1.0],
                crop_uv: [0.0, 0.0, 1.0, 1.0],
                opacity: 1.0,
                natural_size: [IMAGE_W, IMAGE_H],
            });
        }
    }
    items
}

/// 模拟连续缩放 + 平移的相机轨迹。
fn camera_at(frame: usize, total: usize) -> CameraTransform {
    let t = frame as f32 / total.max(1) as f32;
    let pan_x = (t - 0.5) * 70_000.0;
    let pan_y = (t * std::f32::consts::TAU).sin() * 6_000.0;
    // 3840px 长边的整图档位要求投影 > 384px，即 zoom > 0.1；轨迹在 [0.35, 1.15] 间摆动，
    // 全程走「整图」档位并触发大量显存淘汰。
    let zoom = 0.75 + 0.4 * (t * std::f32::consts::TAU * 2.0).sin();
    CameraTransform {
        pan: [pan_x, pan_y],
        zoom,
        viewport: VIEWPORT,
    }
}

fn snapshot_for(camera: &CameraTransform, items: &[SceneItem]) -> CanvasFrameSnapshot {
    CanvasFrameSnapshot {
        camera: *camera,
        damping_mode: CameraDampingMode::SpringSmooth,
        items: items
            .iter()
            .map(|item| BoardItemRenderDesc {
                item_id: item.item_id,
                asset_id: item.asset,
                position: item.position,
                rotation: item.rotation,
                scale: item.scale,
                crop_uv: item.crop_uv,
                opacity: item.opacity,
                lut_enabled: false,
                split_x: None,
            })
            .collect(),
        snap_guides: Vec::new(),
        selection: None,
        pixel_picker: None,
        grayscale: false,
        show_grid_dots: true,
    }
}

fn main() {
    let frames: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(600);

    let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    instance_descriptor.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(instance_descriptor);
    let adapter_options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    };
    let adapter = match block_on(instance.request_adapter(&adapter_options)) {
        Ok(adapter) => adapter,
        Err(_) => {
            // DX12 不可用时回退全部后端。
            let fallback =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            match block_on(fallback.request_adapter(&adapter_options)) {
                Ok(adapter) => adapter,
                Err(err) => {
                    eprintln!("bench_canvas_200: 没有可用的 GPU 适配器: {err}");
                    std::process::exit(2);
                }
            }
        }
    };
    let info = adapter.get_info();
    println!(
        "bench_canvas_200: 适配器 {} ({:?})",
        info.name, info.backend
    );
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("refcanvas-bench-device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    })) else {
        eprintln!("bench_canvas_200: 创建 GPU 设备失败");
        std::process::exit(2);
    };

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("refcanvas-bench-target"),
        size: wgpu::Extent3d {
            width: VIEWPORT[0] as u32,
            height: VIEWPORT[1] as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut renderer = CanvasRenderer::new(
        device.clone(),
        queue.clone(),
        format,
        Some(VRAM_BUDGET_BYTES),
    );
    let items = build_items();
    println!(
        "bench_canvas_200: {} 张 {}x{} 测试图，显存预算 {} MB，模拟 {} 帧",
        items.len(),
        IMAGE_W,
        IMAGE_H,
        VRAM_BUDGET_BYTES / (1024 * 1024),
        frames
    );

    let mut frame_times_ms: Vec<f64> = Vec::with_capacity(frames);
    let mut uploads = 0usize;
    let mut uploaded_any = vec![false; items.len()];
    let mut total_draws = 0usize;

    for frame in 0..frames {
        let started = Instant::now();
        let camera = camera_at(frame, frames);

        // 1) 逐帧模拟异步解码结果到达：为视口内缺失纹理的条目上传测试图。
        let desired = build_desired_textures(&items, &camera, 64);
        let mut uploaded_this_frame = 0usize;
        for key in &desired {
            if uploaded_this_frame >= UPLOADS_PER_FRAME {
                break;
            }
            if renderer.has_texture(key) {
                continue;
            }
            let index = match key {
                TextureKey::Thumbnail { asset, .. }
                | TextureKey::Full { asset }
                | TextureKey::Tile { asset, .. } => asset.0 as usize - 1,
            };
            if uploaded_any[index] {
                continue;
            }
            let pixels = make_test_image(IMAGE_W, IMAGE_H, index as u32);
            if let Err(err) =
                renderer.upload_rgba8(*key, IMAGE_W, IMAGE_H, &pixels, AssetId(index as u64 + 1))
            {
                eprintln!("bench_canvas_200: 纹理上传失败: {err}");
                std::process::exit(2);
            }
            uploaded_any[index] = true;
            uploaded_this_frame += 1;
            uploads += 1;
        }

        // 2) 组装绘制请求并离屏渲染一帧。
        let draws = build_draw_requests(&items, &camera);
        total_draws += draws.len();
        let snapshot = snapshot_for(&camera, &items);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("refcanvas-bench-frame"),
        });
        renderer.render(&mut encoder, &target_view, &snapshot, &draws, 1.0);
        queue.submit([encoder.finish()]);
        if let Err(err) = device.poll(wgpu::PollType::wait_indefinitely()) {
            eprintln!("bench_canvas_200: 设备轮询失败: {err}");
            std::process::exit(2);
        }
        frame_times_ms.push(started.elapsed().as_secs_f64() * 1000.0);
    }

    frame_times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg = frame_times_ms.iter().sum::<f64>() / frame_times_ms.len().max(1) as f64;
    let p99_index = ((frame_times_ms.len() as f64) * 0.99).ceil() as usize;
    let p99 = frame_times_ms
        .get(p99_index.saturating_sub(1))
        .copied()
        .unwrap_or(0.0);
    let peak_mb = renderer.peak_bytes() as f64 / (1024.0 * 1024.0);
    let budget_mb = VRAM_BUDGET_BYTES as f64 / (1024.0 * 1024.0);
    let resident_mb = renderer.used_bytes() as f64 / (1024.0 * 1024.0);

    println!("---- bench_canvas_200 结果 ----");
    println!("帧数                : {frames}");
    println!(
        "平均帧耗时          : {avg:.3} ms ({:.1} FPS)",
        1000.0 / avg.max(1.0e-3)
    );
    println!(
        "P99 帧耗时          : {p99:.3} ms ({:.1} FPS)",
        1000.0 / p99.max(1.0e-3)
    );
    println!(
        "最小 / 最大帧耗时   : {:.3} ms / {:.3} ms",
        frame_times_ms.first().copied().unwrap_or(0.0),
        frame_times_ms.last().copied().unwrap_or(0.0)
    );
    println!(
        "纹理上传次数        : {uploads}（每张 {:.1} MB）",
        (IMAGE_W as f64 * IMAGE_H as f64 * 4.0) / (1024.0 * 1024.0)
    );
    println!(
        "平均绘制 Quad 数/帧 : {:.1}",
        total_draws as f64 / frames.max(1) as f64
    );
    println!("显存峰值            : {peak_mb:.1} MB / 预算 {budget_mb:.1} MB");
    println!("当前显存占用        : {resident_mb:.1} MB");
    println!("LRU 淘汰次数        : {}", renderer.evictions());

    assert!(
        renderer.peak_bytes() <= VRAM_BUDGET_BYTES,
        "显存峰值 {} 超过预算 {}",
        renderer.peak_bytes(),
        VRAM_BUDGET_BYTES
    );
    println!("OK: 显存峰值受控在预算内。");
}
