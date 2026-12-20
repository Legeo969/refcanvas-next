//! SQLite 数据层记录模型（只存路径与元数据，绝不复制用户源文件）。

use std::path::{Path, PathBuf};

use crate::contract::AssetId;
use crate::domain::{AssetKind, ColorSpaceTag};

/// 资产大类在数据库中的稳定文本编码（与 `AssetKind` 的 serde 名一致）。
pub fn asset_kind_to_str(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Image => "Image",
        AssetKind::ExrHdr => "ExrHdr",
        AssetKind::Video => "Video",
        AssetKind::Audio => "Audio",
        AssetKind::Sequence => "Sequence",
        AssetKind::Model3D => "Model3D",
        AssetKind::Pdf => "Pdf",
        AssetKind::Note => "Note",
    }
}

/// 解析数据库中的资产大类文本；未知取值按 [`AssetKind::Image`] 降级，保证旧库可读。
pub fn asset_kind_from_str(raw: &str) -> AssetKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "image" | "bitmap" | "photo" => AssetKind::Image,
        "exrhdr" | "exr" | "hdr" | "hdri" => AssetKind::ExrHdr,
        "video" | "movie" => AssetKind::Video,
        "audio" | "sound" | "music" => AssetKind::Audio,
        "sequence" | "seq" => AssetKind::Sequence,
        "model3d" | "model" | "3d" => AssetKind::Model3D,
        "pdf" => AssetKind::Pdf,
        "note" => AssetKind::Note,
        other => match other {
            "image" => AssetKind::Image,
            _ => AssetKind::Image,
        },
    }
}

/// 色彩空间标签的稳定文本编码。
pub fn color_space_to_str(tag: ColorSpaceTag) -> &'static str {
    match tag {
        ColorSpaceTag::Srgb => "Srgb",
        ColorSpaceTag::LinearScRgb => "LinearScRgb",
        ColorSpaceTag::Rec2020Pq => "Rec2020Pq",
    }
}

/// 解析色彩空间标签文本；未知取值降级为 [`ColorSpaceTag::Srgb`]。
pub fn color_space_from_str(raw: &str) -> ColorSpaceTag {
    match raw.trim().to_ascii_lowercase().as_str() {
        "linearscrgb" | "scrgb" | "linear" => ColorSpaceTag::LinearScRgb,
        "rec2020pq" | "rec2020" | "pq" | "hdr10" => ColorSpaceTag::Rec2020Pq,
        _ => ColorSpaceTag::Srgb,
    }
}

/// 待入库的新资产（由扫描器或拖入窗口的动作产生）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAsset {
    /// 磁盘路径（唯一键，只存路径）。
    pub path: PathBuf,
    /// 资产大类。
    pub kind: AssetKind,
    /// 色彩空间标签。
    pub color_space: ColorSpaceTag,
    /// 文件字节数。
    pub byte_size: u64,
    /// 文件修改时间（Unix 毫秒）。
    pub modified_ms: u64,
    /// 原始像素宽（未知为 0）。
    pub width: u32,
    /// 原始像素高（未知为 0）。
    pub height: u32,
    /// 头部+尾部+文件大小的 blake3 指纹（十六进制）。
    pub fingerprint: Option<String>,
    /// 序列帧数（非序列为 1）。
    pub frame_count: u32,
    /// 序列首帧编号。
    pub frame_start: Option<u32>,
    /// 序列末帧编号。
    pub frame_end: Option<u32>,
    /// 序列补零位数。
    pub padding: Option<u32>,
}

impl NewAsset {
    /// 由路径构造一条最小资产记录（其余字段取默认值）。
    pub fn from_path(path: impl Into<PathBuf>, kind: AssetKind) -> Self {
        Self {
            path: path.into(),
            kind,
            color_space: ColorSpaceTag::Srgb,
            byte_size: 0,
            modified_ms: 0,
            width: 0,
            height: 0,
            fingerprint: None,
            frame_count: 1,
            frame_start: None,
            frame_end: None,
            padding: None,
        }
    }
}

/// 已入库的资产记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRecord {
    /// 资产标识。
    pub id: AssetId,
    /// 磁盘路径。
    pub path: PathBuf,
    /// 资产大类。
    pub kind: AssetKind,
    /// 色彩空间标签。
    pub color_space: ColorSpaceTag,
    /// 文件字节数。
    pub byte_size: u64,
    /// 文件修改时间（Unix 毫秒）。
    pub modified_ms: u64,
    /// 原始像素宽。
    pub width: u32,
    /// 原始像素高。
    pub height: u32,
    /// blake3 指纹。
    pub fingerprint: Option<String>,
    /// 序列帧数。
    pub frame_count: u32,
    /// 序列首帧编号。
    pub frame_start: Option<u32>,
    /// 序列末帧编号。
    pub frame_end: Option<u32>,
    /// 序列补零位数。
    pub padding: Option<u32>,
    /// 关联标签。
    pub tags: Vec<String>,
}

impl AssetRecord {
    /// 文件名（不含目录）。
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// 文件主干名（不含扩展名）。
    pub fn file_stem(&self) -> String {
        self.path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// 白板记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardRecord {
    /// 白板标识。
    pub id: i64,
    /// 白板名称。
    pub name: String,
    /// 创建时间（Unix 毫秒）。
    pub created_ms: u64,
    /// 更新时间（Unix 毫秒）。
    pub updated_ms: u64,
}

/// 白板条目记录（只引用资产 id，不复制文件）。
#[derive(Debug, Clone, PartialEq)]
pub struct BoardItemRecord {
    /// 条目标识。
    pub id: i64,
    /// 所属白板。
    pub board_id: i64,
    /// 引用资产。
    pub asset_id: AssetId,
    /// 世界坐标中心点。
    pub position: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放。
    pub scale: [f32; 2],
    /// 透明度。
    pub opacity: f32,
}

/// 路径转数据库文本（Windows 下保留原始分隔符，不做规范化，避免破坏用户路径）。
pub fn path_to_db(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 数据库文本转路径。
pub fn path_from_db(raw: &str) -> PathBuf {
    PathBuf::from(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_kind_roundtrip_covers_all_variants() {
        for kind in [
            AssetKind::Image,
            AssetKind::ExrHdr,
            AssetKind::Video,
            AssetKind::Audio,
            AssetKind::Sequence,
            AssetKind::Model3D,
            AssetKind::Pdf,
            AssetKind::Note,
        ] {
            let text = asset_kind_to_str(kind);
            assert_eq!(asset_kind_from_str(text), kind, "kind {kind:?}");
            assert_eq!(
                asset_kind_from_str(&text.to_ascii_lowercase()),
                kind,
                "lowercase kind {kind:?}"
            );
        }
    }

    #[test]
    fn db_kind_parses_legacy_aliases_and_falls_back_to_image() {
        assert_eq!(asset_kind_from_str("exr"), AssetKind::ExrHdr);
        assert_eq!(asset_kind_from_str("hdr"), AssetKind::ExrHdr);
        assert_eq!(asset_kind_from_str("seq"), AssetKind::Sequence);
        assert_eq!(asset_kind_from_str("3d"), AssetKind::Model3D);
        assert_eq!(asset_kind_from_str("whatever"), AssetKind::Image);
        assert_eq!(asset_kind_from_str(""), AssetKind::Image);
    }

    #[test]
    fn db_color_space_roundtrip_and_fallback() {
        for tag in [
            ColorSpaceTag::Srgb,
            ColorSpaceTag::LinearScRgb,
            ColorSpaceTag::Rec2020Pq,
        ] {
            assert_eq!(color_space_from_str(color_space_to_str(tag)), tag);
        }
        assert_eq!(color_space_from_str("unknown"), ColorSpaceTag::Srgb);
    }

    #[test]
    fn db_asset_record_exposes_name_helpers() {
        let record = AssetRecord {
            id: AssetId(1),
            path: PathBuf::from("D:/refs/shot_0001.exr"),
            kind: AssetKind::ExrHdr,
            color_space: ColorSpaceTag::LinearScRgb,
            byte_size: 1024,
            modified_ms: 7,
            width: 1920,
            height: 1080,
            fingerprint: None,
            frame_count: 1,
            frame_start: None,
            frame_end: None,
            padding: None,
            tags: Vec::new(),
        };
        assert_eq!(record.file_name(), "shot_0001.exr");
        assert_eq!(record.file_stem(), "shot_0001");
    }
}
