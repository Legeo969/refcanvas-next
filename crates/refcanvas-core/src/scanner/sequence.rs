//! 图片序列折叠引擎。
//!
//! 把 `shot_0001.exr ~ shot_0120.exr` 这类「同目录 + 同前缀 + 同扩展名 + 同补零位数」
//! 的连续编号帧在逻辑视图合并成单条 [`SequenceGroup`]，并记录帧范围与缺帧位置。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 文件名（不含扩展名）末尾连续数字的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameName {
    /// 编号前的固定前缀（如 `shot_`）。
    pub prefix: String,
    /// 帧编号。
    pub number: u32,
    /// 补零位数（如 `0001` 为 4，`1` 为 1）。
    pub padding: u32,
}

/// 解析文件名主干末尾的连续数字；没有数字或数字过长（溢出风险）时返回 `None`。
pub fn parse_frame_name(stem: &str) -> Option<FrameName> {
    let bytes = stem.as_bytes();
    let mut start = bytes.len();
    while start > 0 && bytes[start - 1].is_ascii_digit() {
        start -= 1;
    }
    if start == bytes.len() {
        return None;
    }
    let digits = &stem[start..];
    if digits.len() > 9 {
        return None;
    }
    let number: u32 = digits.parse().ok()?;
    Some(FrameName {
        prefix: stem[..start].to_string(),
        number,
        padding: digits.len() as u32,
    })
}

/// 序列中的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceFrame {
    /// 帧编号。
    pub number: u32,
    /// 帧文件路径。
    pub path: PathBuf,
}

/// 折叠后的图片序列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceGroup {
    /// 所在目录。
    pub directory: PathBuf,
    /// 编号前缀。
    pub prefix: String,
    /// 扩展名（小写，不含点）。
    pub extension: String,
    /// 补零位数。
    pub padding: u32,
    /// 按帧编号升序排列的帧列表。
    pub frames: Vec<SequenceFrame>,
}

impl SequenceGroup {
    /// 首帧编号。
    pub fn first_number(&self) -> Option<u32> {
        self.frames.first().map(|frame| frame.number)
    }

    /// 末帧编号。
    pub fn last_number(&self) -> Option<u32> {
        self.frames.last().map(|frame| frame.number)
    }

    /// 帧数。
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// 首帧到末帧之间的缺帧编号（升序）。
    pub fn missing_frames(&self) -> Vec<u32> {
        let (Some(first), Some(last)) = (self.first_number(), self.last_number()) else {
            return Vec::new();
        };
        let span = last.saturating_sub(first);
        if span > 100_000 {
            // 极端跨度过大时不做全量枚举，避免缺帧表爆炸。
            return Vec::new();
        }
        let present: std::collections::HashSet<u32> =
            self.frames.iter().map(|frame| frame.number).collect();
        (first..=last)
            .filter(|number| !present.contains(number))
            .collect()
    }

    /// 序列在磁盘上的通配路径（`shot_####.exr`），用作逻辑资产路径。
    pub fn pattern_path(&self) -> PathBuf {
        let padding = self.padding.max(1) as usize;
        let mut name =
            String::with_capacity(self.prefix.len() + padding + self.extension.len() + 1);
        name.push_str(&self.prefix);
        for _ in 0..padding {
            name.push('#');
        }
        if !self.extension.is_empty() {
            name.push('.');
            name.push_str(&self.extension);
        }
        self.directory.join(name)
    }

    /// 取指定帧编号对应的文件路径。
    pub fn frame_path(&self, number: u32) -> Option<&Path> {
        self.frames
            .iter()
            .find(|frame| frame.number == number)
            .map(|frame| frame.path.as_path())
    }
}

/// 目录折叠结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldedFiles {
    /// 未构成序列的单张文件（按路径排序）。
    pub singles: Vec<PathBuf>,
    /// 折叠出的序列（按目录、前缀、扩展名排序）。
    pub sequences: Vec<SequenceGroup>,
}

/// 分组键：目录 + 前缀 + 扩展名 + 补零位数。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    directory: PathBuf,
    prefix: String,
    extension: String,
    padding: u32,
}

/// 把一批文件路径折叠为「单张 + 序列」。至少 2 帧才折叠为序列。
pub fn fold_sequences(files: &[PathBuf]) -> FoldedFiles {
    let mut groups: BTreeMap<GroupKey, Vec<SequenceFrame>> = BTreeMap::new();
    let mut unframed: Vec<PathBuf> = Vec::new();

    for path in files {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            unframed.push(path.clone());
            continue;
        };
        let Some(parsed) = parse_frame_name(stem) else {
            unframed.push(path.clone());
            continue;
        };
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let directory = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(PathBuf::new);
        groups
            .entry(GroupKey {
                directory,
                prefix: parsed.prefix,
                extension,
                padding: parsed.padding,
            })
            .or_default()
            .push(SequenceFrame {
                number: parsed.number,
                path: path.clone(),
            });
    }

    let mut singles = unframed;
    let mut sequences = Vec::new();
    for (key, mut frames) in groups {
        if frames.len() < 2 {
            singles.extend(frames.into_iter().map(|frame| frame.path));
            continue;
        }
        frames.sort_by(|a, b| a.number.cmp(&b.number).then_with(|| a.path.cmp(&b.path)));
        frames.dedup_by(|a, b| a.number == b.number && a.path == b.path);
        sequences.push(SequenceGroup {
            directory: key.directory,
            prefix: key.prefix,
            extension: key.extension,
            padding: key.padding,
            frames,
        });
    }
    singles.sort();
    FoldedFiles { singles, sequences }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(items: &[&str]) -> Vec<PathBuf> {
        items.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn scanner_sequence_parse_handles_padding_variants() {
        let parsed = parse_frame_name("shot_0001").expect("parse padded");
        assert_eq!(parsed.prefix, "shot_");
        assert_eq!(parsed.number, 1);
        assert_eq!(parsed.padding, 4);

        let unpadded = parse_frame_name("shot_1").expect("parse unpadded");
        assert_eq!(unpadded.padding, 1);
        assert_eq!(unpadded.number, 1);

        let digits_only = parse_frame_name("0007").expect("parse digits only");
        assert_eq!(digits_only.prefix, "");
        assert_eq!(digits_only.number, 7);
        assert_eq!(digits_only.padding, 4);

        assert_eq!(parse_frame_name("shot_"), None, "无数字不构成帧名");
        assert_eq!(parse_frame_name("shot_0001_final"), None, "数字不在末尾");
        assert_eq!(
            parse_frame_name("shot_1234567890123"),
            None,
            "超长数字串视为非序列，避免溢出"
        );
    }

    #[test]
    fn scanner_sequence_folds_contiguous_frames_into_single_group() {
        let files = paths(&[
            "D:/refs/shot_0001.exr",
            "D:/refs/shot_0002.exr",
            "D:/refs/shot_0003.exr",
        ]);
        let folded = fold_sequences(&files);
        assert!(folded.singles.is_empty());
        assert_eq!(folded.sequences.len(), 1);
        let group = &folded.sequences[0];
        assert_eq!(group.prefix, "shot_");
        assert_eq!(group.extension, "exr");
        assert_eq!(group.padding, 4);
        assert_eq!(group.frame_count(), 3);
        assert_eq!(group.first_number(), Some(1));
        assert_eq!(group.last_number(), Some(3));
        assert!(group.missing_frames().is_empty());
        assert_eq!(group.pattern_path(), PathBuf::from("D:/refs/shot_####.exr"));
        assert_eq!(
            group.frame_path(2),
            Some(Path::new("D:/refs/shot_0002.exr"))
        );
    }

    #[test]
    fn scanner_sequence_keeps_padding_widths_separate() {
        let files = paths(&[
            "D:/refs/shot_0001.exr",
            "D:/refs/shot_0002.exr",
            "D:/refs/take_1.exr",
            "D:/refs/take_2.exr",
            "D:/refs/take_10.exr",
        ]);
        let folded = fold_sequences(&files);
        assert_eq!(folded.sequences.len(), 2);
        let padded = folded
            .sequences
            .iter()
            .find(|group| group.prefix == "shot_")
            .expect("padded group");
        assert_eq!(padded.padding, 4);
        assert_eq!(padded.frame_count(), 2);

        let unpadded = folded
            .sequences
            .iter()
            .find(|group| group.prefix == "take_")
            .expect("unpadded group");
        assert_eq!(unpadded.padding, 1);
        assert_eq!(unpadded.frame_count(), 2, "take_1 / take_2 同为 1 位补零");
        assert!(unpadded.missing_frames().is_empty());

        // `take_10` 补零位数为 2，与 `take_1`/`take_2` 不同组，单帧落回单张。
        assert_eq!(
            folded.singles,
            vec![PathBuf::from("D:/refs/take_10.exr")],
            "补零位数不同不得折叠"
        );
    }

    #[test]
    fn scanner_sequence_reports_missing_frames() {
        let files = paths(&[
            "D:/refs/shot_0001.exr",
            "D:/refs/shot_0002.exr",
            "D:/refs/shot_0005.exr",
        ]);
        let folded = fold_sequences(&files);
        let group = &folded.sequences[0];
        assert_eq!(group.frame_count(), 3);
        assert_eq!(group.first_number(), Some(1));
        assert_eq!(group.last_number(), Some(5));
        assert_eq!(group.missing_frames(), vec![3, 4]);
        assert_eq!(group.frame_path(3), None, "缺帧查询返回 None");
    }

    #[test]
    fn scanner_sequence_mixed_directory_stays_separate_and_singles_kept() {
        let files = paths(&[
            "D:/refs/plates/shot_0001.exr",
            "D:/refs/plates/shot_0002.exr",
            "D:/refs/renders/shot_0001.exr",
            "D:/refs/renders/shot_0002.exr",
            "D:/refs/renders/cover.png",
            "D:/refs/renders/notes.txt",
            "D:/refs/renders/lone_0001.png",
        ]);
        let folded = fold_sequences(&files);
        assert_eq!(folded.sequences.len(), 2, "不同目录不得合并");
        assert_eq!(
            folded.singles,
            paths(&[
                "D:/refs/renders/cover.png",
                "D:/refs/renders/lone_0001.png",
                "D:/refs/renders/notes.txt",
            ]),
            "单帧与无编号文件保持单张"
        );
        for group in &folded.sequences {
            assert_eq!(group.frame_count(), 2);
            assert!(group.directory.ends_with("plates") || group.directory.ends_with("renders"));
        }
    }

    #[test]
    fn scanner_sequence_extension_case_insensitive_but_kind_separated() {
        let files = paths(&[
            "D:/refs/shot_0001.EXR",
            "D:/refs/shot_0002.exr",
            "D:/refs/shot_0003.png",
        ]);
        let folded = fold_sequences(&files);
        let exr = folded
            .sequences
            .iter()
            .find(|group| group.extension == "exr")
            .expect("exr group");
        assert_eq!(exr.frame_count(), 2, "大小写扩展名归一化后同组");
        assert_eq!(folded.singles, paths(&["D:/refs/shot_0003.png"]));
    }
}
