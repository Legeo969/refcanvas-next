//! `refcanvas-media`：图像 / EXR / HDR 解码、Mipmap 缩略图、FFmpeg 封装与 3D/PDF 预览提取。
//!
//! 本 crate 严禁直接写 SQLite 或操作 GPU 纹理（见执行计划书 3.2 节）。
//! - M1：同步解码 / 缩略图 / 分块裁剪，以及基于 `crossbeam-channel` 的后台解码池；
//! - M3：纯 Rust OpenEXR / Radiance HDR 解码；
//! - M4：外部 `ffmpeg` / `ffprobe` 子进程封装（[`ffmpeg`]，禁止静态链接 FFmpeg）。
//! - M5：3D 模型（glTF/GLB / OBJ / STL）解析、PDF 首页与翻页渲染、压缩包内嵌预览提取
//!   （[`preview_3d_doc`]）。

pub mod cache;
pub mod decode;
pub mod ffmpeg;
pub mod hdr_decode;
pub mod player;
pub mod preview_3d_doc;
pub mod worker;

pub use preview_3d_doc::{
    DEFAULT_PREVIEW_EDGE, MAX_MESH_VERTICES, MAX_ZIP_PREVIEW_BYTES, MeshBounds, MeshData,
    MeshFormat, MeshVertex, PDFIUM_PATH_ENV, PdfPagePreview, PreviewError, PreviewSource,
    ZipPreview, count_pdf_pages_fallback, extract_zip_preview, extract_zip_preview_from_bytes,
    is_archive_path, is_mesh_path, is_pdf_path, load_mesh, load_stl_from_reader, pdf_page_count,
    pdfium_available, preview_source_for_path, render_document_preview, render_pdf_first_page,
    render_pdf_page, zip_entry_names,
};

pub use cache::{
    CacheError, CacheStats, ThumbCache, ThumbCacheKey, ViewportScheduler, decode_thumb,
    encode_thumb,
};
pub use decode::{
    DecodeError, DecodedImage, crop_region, decode_bytes, decode_file, decode_region,
    decode_thumbnail, encode_png, fit_within, gradient_rgb, image_dimensions, solid_rgba,
    thumbnail,
};
pub use ffmpeg::{
    DEFAULT_TIMEOUT_MS, FfmpegError, FfprobeInfo, export_sequence_mp4, find_tool, parse_frame_rate,
    parse_probe_output, probe_args, probe_video, run_with_timeout, sequence_to_mp4_args,
    thumbnail_args, thumbnail_png,
};
pub use hdr_decode::{
    HdrDecodeError, HdrImage, decode_exr_bytes, decode_exr_file, decode_hdr_file,
    decode_radiance_hdr_bytes, decode_radiance_hdr_file, exr_dimensions, f16_bits_to_f32,
    f32_to_f16_bits, is_hdr_extension,
};
pub use player::{MediaPlayer, PlayerCommand, PlayerEvent, decode_video_thumbnail_mf};
pub use worker::{AssetPathProvider, DecodePool, MAX_FULL_IMAGE_EDGE, SharedPathMap};
