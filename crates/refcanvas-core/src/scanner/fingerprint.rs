//! Blake3 快速指纹与断链重连。
//!
//! 指纹只读取「文件大小 + 头部 64 KiB + 尾部 64 KiB」，大文件不会全量读盘，
//! 满足 NAS / 4K 素材目录下的快速重连需求。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::ScanError;

/// 指纹采样的头尾字节数。
pub const FINGERPRINT_EDGE_BYTES: usize = 64 * 1024;

/// 计算磁盘文件的快速指纹（小写十六进制 blake3）。
pub fn fingerprint_file(path: &Path) -> Result<String, ScanError> {
    let io_err = |source: std::io::Error| ScanError::Io {
        path: path.display().to_string(),
        source,
    };
    let mut file = File::open(path).map_err(io_err)?;
    let len = file.metadata().map_err(io_err)?.len();
    let edge = len.min(FINGERPRINT_EDGE_BYTES as u64) as usize;

    let mut head = vec![0u8; edge];
    file.read_exact(&mut head).map_err(io_err)?;

    let mut tail = vec![0u8; edge];
    if len > edge as u64 {
        file.seek(SeekFrom::End(-(edge as i64))).map_err(io_err)?;
        file.read_exact(&mut tail).map_err(io_err)?;
    } else {
        // 小文件：头尾是同一段，直接复用，避免重复读盘。
        tail.copy_from_slice(&head);
    }
    Ok(fingerprint_parts(len, &head, &tail))
}

/// 由「大小 + 头部 + 尾部」字节计算指纹（与 [`fingerprint_file`] 同算法，便于测试）。
pub fn fingerprint_parts(size: u64, head: &[u8], tail: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&size.to_le_bytes());
    hasher.update(&(head.len() as u32).to_le_bytes());
    hasher.update(head);
    hasher.update(tail);
    hasher.finalize().to_hex().to_string()
}

/// 带指纹的文件条目（断链重连的输入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintedFile {
    /// 文件路径。
    pub path: PathBuf,
    /// 指纹（小写十六进制）。
    pub fingerprint: String,
    /// 文件字节数。
    pub byte_size: u64,
}

impl FingerprintedFile {
    /// 计算磁盘文件的指纹条目。
    pub fn from_path(path: impl Into<PathBuf>) -> Result<Self, ScanError> {
        let path = path.into();
        let byte_size = std::fs::metadata(&path)
            .map_err(|source| ScanError::Io {
                path: path.display().to_string(),
                source,
            })?
            .len();
        let fingerprint = fingerprint_file(&path)?;
        Ok(Self {
            path,
            fingerprint,
            byte_size,
        })
    }
}

/// 一次断链重连的结果：旧路径的元数据/白板引用应指向新路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconnect {
    /// 断链的旧路径。
    pub old_path: PathBuf,
    /// 重新找到的新路径。
    pub new_path: PathBuf,
    /// 命中的指纹。
    pub fingerprint: String,
}

/// 依据「指纹 + 文件大小」把断链资产重连到新扫描到的文件。
///
/// 约定：
/// - 只有指纹与大小同时一致才算命中，避免碰撞误连；
/// - 同一个候选文件只会被重连一次（按 `missing` 顺序先到先得）；
/// - 输出按 `missing` 顺序稳定排列，便于写测试与日志。
pub fn plan_reconnect(
    missing: &[FingerprintedFile],
    scanned: &[FingerprintedFile],
) -> Vec<Reconnect> {
    let mut candidates: HashMap<(&str, u64), Vec<&PathBuf>> = HashMap::new();
    for file in scanned {
        candidates
            .entry((file.fingerprint.as_str(), file.byte_size))
            .or_default()
            .push(&file.path);
    }
    for paths in candidates.values_mut() {
        paths.sort();
    }

    let mut used: Vec<&PathBuf> = Vec::new();
    let mut plan = Vec::new();
    for item in missing {
        let Some(paths) = candidates.get(&(item.fingerprint.as_str(), item.byte_size)) else {
            continue;
        };
        let picked = paths
            .iter()
            .find(|candidate| **candidate != &item.path && !used.contains(candidate));
        if let Some(new_path) = picked {
            used.push(new_path);
            plan.push(Reconnect {
                old_path: item.path.clone(),
                new_path: (*new_path).clone(),
                fingerprint: item.fingerprint.clone(),
            });
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-core-scanner-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn scanner_fingerprint_is_stable_across_identical_content() {
        let dir = temp_dir("fingerprint-stable");
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        let payload: Vec<u8> = (0..200_000u32).map(|v| (v % 251) as u8).collect();
        std::fs::write(&a, &payload).expect("write a");
        std::fs::write(&b, &payload).expect("write b");

        let fa = fingerprint_file(&a).expect("fingerprint a");
        let fb = fingerprint_file(&b).expect("fingerprint b");
        assert_eq!(fa.len(), 64, "blake3 十六进制长度");
        assert_eq!(fa, fb, "同内容文件指纹必须一致");

        // 尾部改动必须改变指纹（证明尾部参与了哈希）。
        let mut changed = payload.clone();
        let last = changed.len() - 1;
        changed[last] ^= 0xFF;
        std::fs::write(&b, &changed).expect("rewrite b");
        let fb_changed = fingerprint_file(&b).expect("fingerprint changed b");
        assert_ne!(fa, fb_changed, "尾部字节变化必须改变指纹");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_fingerprint_handles_tiny_and_empty_files() {
        let dir = temp_dir("fingerprint-tiny");
        let empty = dir.join("empty.bin");
        let tiny = dir.join("tiny.bin");
        std::fs::write(&empty, b"").expect("write empty");
        std::fs::write(&tiny, b"abc").expect("write tiny");

        let fe = fingerprint_file(&empty).expect("fingerprint empty");
        let ft = fingerprint_file(&tiny).expect("fingerprint tiny");
        assert_eq!(fe.len(), 64);
        assert_eq!(ft.len(), 64);
        assert_ne!(fe, ft);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_fingerprint_parts_matches_file_reading() {
        let dir = temp_dir("fingerprint-parts");
        let path = dir.join("parts.bin");
        let payload: Vec<u8> = (0..(FINGERPRINT_EDGE_BYTES * 2 + 7))
            .map(|v| (v % 253) as u8)
            .collect();
        std::fs::write(&path, &payload).expect("write");

        let head = &payload[..FINGERPRINT_EDGE_BYTES];
        let tail = &payload[payload.len() - FINGERPRINT_EDGE_BYTES..];
        let expected = fingerprint_parts(payload.len() as u64, head, tail);
        assert_eq!(fingerprint_file(&path).expect("file"), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_reconnect_maps_renamed_and_moved_files_by_fingerprint() {
        let dir = temp_dir("reconnect");
        let original = dir.join("shot_0001.png");
        let renamed = dir.join("renamed_shot.png");
        let moved = dir.join("sub").join("shot_0001.png");
        std::fs::create_dir_all(dir.join("sub")).expect("create sub dir");
        let payload: Vec<u8> = (0..50_000u32).map(|v| (v % 241) as u8).collect();
        std::fs::write(&original, &payload).expect("write original");
        let old_entry = FingerprintedFile::from_path(&original).expect("fingerprint original");

        // 改名：原路径消失，新路径出现。
        std::fs::rename(&original, &renamed).expect("rename");
        let scanned = vec![FingerprintedFile::from_path(&renamed).expect("fingerprint renamed")];
        let plan = plan_reconnect(std::slice::from_ref(&old_entry), &scanned);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].old_path, original);
        assert_eq!(plan[0].new_path, renamed);
        assert_eq!(plan[0].fingerprint, old_entry.fingerprint);

        // 跨目录移动：同样按指纹重连。
        std::fs::rename(&renamed, &moved).expect("move");
        let scanned = vec![FingerprintedFile::from_path(&moved).expect("fingerprint moved")];
        let plan = plan_reconnect(std::slice::from_ref(&old_entry), &scanned);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].new_path, moved);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_reconnect_ignores_unrelated_and_already_used_candidates() {
        let missing = vec![
            FingerprintedFile {
                path: PathBuf::from("D:/old/a.png"),
                fingerprint: "aaa".to_string(),
                byte_size: 10,
            },
            FingerprintedFile {
                path: PathBuf::from("D:/old/b.png"),
                fingerprint: "aaa".to_string(),
                byte_size: 10,
            },
            FingerprintedFile {
                path: PathBuf::from("D:/old/c.png"),
                fingerprint: "ccc".to_string(),
                byte_size: 10,
            },
        ];
        let scanned = vec![
            FingerprintedFile {
                path: PathBuf::from("D:/new/only_one.png"),
                fingerprint: "aaa".to_string(),
                byte_size: 10,
            },
            // 指纹一致但大小不同：不得重连。
            FingerprintedFile {
                path: PathBuf::from("D:/new/size_mismatch.png"),
                fingerprint: "ccc".to_string(),
                byte_size: 11,
            },
        ];
        let plan = plan_reconnect(&missing, &scanned);
        assert_eq!(plan.len(), 1, "同指纹候选只能被重连一次");
        assert_eq!(plan[0].old_path, PathBuf::from("D:/old/a.png"));
        assert_eq!(plan[0].new_path, PathBuf::from("D:/new/only_one.png"));
    }
}
