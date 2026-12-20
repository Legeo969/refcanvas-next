//! 领域基础类型：资产分类与色彩空间标签。

use serde::{Deserialize, Serialize};

/// 资产大类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssetKind {
    /// 普通位图（PNG / JPEG / WebP / TIFF 等）。
    Image,
    /// OpenEXR / Radiance HDR 高动态范围图像。
    ExrHdr,
    /// 视频文件。
    Video,
    /// 音频文件（MP3 / WAV / FLAC / OGG / M4A / AAC 等）。
    Audio,
    /// 连续编号图片序列（逻辑折叠为单条资产）。
    Sequence,
    /// 3D 模型（glTF / OBJ / STL 等）。
    Model3D,
    /// PDF 文档。
    Pdf,
    /// 白板便签。
    Note,
}

/// 色彩空间标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorSpaceTag {
    /// 标准 sRGB。
    Srgb,
    /// 线性 scRGB（HDR 管线内部工作空间）。
    LinearScRgb,
    /// Rec.2020 PQ（HDR10 显示参考）。
    Rec2020Pq,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ASSET_KINDS: [AssetKind; 8] = [
        AssetKind::Image,
        AssetKind::ExrHdr,
        AssetKind::Video,
        AssetKind::Audio,
        AssetKind::Sequence,
        AssetKind::Model3D,
        AssetKind::Pdf,
        AssetKind::Note,
    ];

    const ALL_COLOR_SPACES: [ColorSpaceTag; 3] = [
        ColorSpaceTag::Srgb,
        ColorSpaceTag::LinearScRgb,
        ColorSpaceTag::Rec2020Pq,
    ];

    #[test]
    fn asset_kind_roundtrips_all_variants() {
        for kind in ALL_ASSET_KINDS {
            let json = serde_json::to_string(&kind).expect("serialize AssetKind");
            let back: AssetKind = serde_json::from_str(&json).expect("deserialize AssetKind");
            assert_eq!(back, kind, "roundtrip failed for {kind:?}");
        }
    }

    #[test]
    fn color_space_tag_roundtrips_all_variants() {
        for space in ALL_COLOR_SPACES {
            let json = serde_json::to_string(&space).expect("serialize ColorSpaceTag");
            let back: ColorSpaceTag =
                serde_json::from_str(&json).expect("deserialize ColorSpaceTag");
            assert_eq!(back, space, "roundtrip failed for {space:?}");
        }
    }

    #[test]
    fn asset_kind_wire_names_are_stable() {
        let names: Vec<String> = ALL_ASSET_KINDS
            .iter()
            .map(|kind| serde_json::to_string(kind).expect("serialize AssetKind"))
            .collect();
        assert_eq!(
            names,
            [
                "\"Image\"",
                "\"ExrHdr\"",
                "\"Video\"",
                "\"Audio\"",
                "\"Sequence\"",
                "\"Model3D\"",
                "\"Pdf\"",
                "\"Note\"",
            ]
        );
    }

    #[test]
    fn color_space_wire_names_are_stable() {
        let names: Vec<String> = ALL_COLOR_SPACES
            .iter()
            .map(|space| serde_json::to_string(space).expect("serialize ColorSpaceTag"))
            .collect();
        assert_eq!(names, ["\"Srgb\"", "\"LinearScRgb\"", "\"Rec2020Pq\""]);
    }
}
