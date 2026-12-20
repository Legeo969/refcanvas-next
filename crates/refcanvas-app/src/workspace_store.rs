//! 工作区工程持久化（基于 `serde_json::Value` 原子写入 `workspace_state.json`，零新增依赖）。
//!
//! 自动保存与恢复：
//! - 全部独立参考板（名称、画布条目路径/位置/旋转/缩放/裁切/透明度、相机视角）
//! - 左侧导航栏星标收藏路径
//! - 浏览页多标签目录与激活标签

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// 单条持久化的参考板图片条目。
#[derive(Debug, Clone)]
pub struct SavedBoardItem {
    pub path: PathBuf,
    pub position: [f32; 2],
    pub rotation: f32,
    pub scale: [f32; 2],
    pub crop_uv: [f32; 4],
    pub opacity: f32,
}

/// 单个持久化的参考板。
#[derive(Debug, Clone)]
pub struct SavedBoard {
    pub name: String,
    pub pan: [f32; 2],
    pub zoom: f32,
    pub items: Vec<SavedBoardItem>,
}

/// 完整工作区持久化快照。
#[derive(Debug, Clone, Default)]
pub struct SavedWorkspace {
    pub active_board: usize,
    pub boards: Vec<SavedBoard>,
    pub favorites: Vec<(String, PathBuf)>,
    pub tabs: Vec<PathBuf>,
    pub active_tab: usize,
}

/// 默认工作区状态文件路径。
pub fn default_workspace_path() -> PathBuf {
    crate::library::default_cache_dir().join("workspace_state.json")
}

/// 原子写入工作区状态（先写 `.tmp` 再 rename，杜绝半截文件）。
pub fn save_workspace(path: &Path, ws: &SavedWorkspace) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let boards_json: Vec<Value> = ws
        .boards
        .iter()
        .map(|b| {
            let items: Vec<Value> = b
                .items
                .iter()
                .map(|it| {
                    json!({
                        "path": it.path.to_string_lossy(),
                        "position": it.position,
                        "rotation": it.rotation,
                        "scale": it.scale,
                        "crop_uv": it.crop_uv,
                        "opacity": it.opacity,
                    })
                })
                .collect();
            json!({
                "name": b.name,
                "pan": b.pan,
                "zoom": b.zoom,
                "items": items,
            })
        })
        .collect();
    let favs_json: Vec<Value> = ws
        .favorites
        .iter()
        .map(|(label, p)| json!({ "label": label, "path": p.to_string_lossy() }))
        .collect();
    let tabs_json: Vec<Value> = ws
        .tabs
        .iter()
        .map(|p| Value::String(p.to_string_lossy().into_owned()))
        .collect();
    let root = json!({
        "version": 1,
        "active_board": ws.active_board,
        "boards": boards_json,
        "favorites": favs_json,
        "tabs": tabs_json,
        "active_tab": ws.active_tab,
    });
    let text = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写入临时文件失败: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("提交工作区文件失败: {e}"))?;
    Ok(())
}

/// 读取已保存的工作区状态（不存在或损坏时安静返回 `None`）。
pub fn load_workspace(path: &Path) -> Option<SavedWorkspace> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let active_board = v.get("active_board").and_then(Value::as_u64).unwrap_or(0) as usize;
    let active_tab = v.get("active_tab").and_then(Value::as_u64).unwrap_or(0) as usize;

    let mut boards = Vec::new();
    if let Some(arr) = v.get("boards").and_then(Value::as_array) {
        for b in arr {
            let name = b
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("参考板 01")
                .to_string();
            let pan = read_vec2(b.get("pan")).unwrap_or([0.0, 0.0]);
            let zoom = b.get("zoom").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            let mut items = Vec::new();
            if let Some(it_arr) = b.get("items").and_then(Value::as_array) {
                for it in it_arr {
                    let Some(p_str) = it.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let p = PathBuf::from(p_str);
                    if !p.exists() {
                        continue;
                    }
                    items.push(SavedBoardItem {
                        path: p,
                        position: read_vec2(it.get("position")).unwrap_or([0.0, 0.0]),
                        rotation: it.get("rotation").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                        scale: read_vec2(it.get("scale")).unwrap_or([1.0, 1.0]),
                        crop_uv: read_vec4(it.get("crop_uv")).unwrap_or([0.0, 0.0, 1.0, 1.0]),
                        opacity: it.get("opacity").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                    });
                }
            }
            boards.push(SavedBoard {
                name,
                pan,
                zoom,
                items,
            });
        }
    }

    let mut favorites = Vec::new();
    if let Some(arr) = v.get("favorites").and_then(Value::as_array) {
        for f in arr {
            if let (Some(label), Some(p)) = (
                f.get("label").and_then(Value::as_str),
                f.get("path").and_then(Value::as_str),
            ) {
                favorites.push((label.to_string(), PathBuf::from(p)));
            }
        }
    }

    let mut tabs = Vec::new();
    if let Some(arr) = v.get("tabs").and_then(Value::as_array) {
        for t in arr {
            if let Some(s) = t.as_str() {
                tabs.push(PathBuf::from(s));
            }
        }
    }

    Some(SavedWorkspace {
        active_board,
        boards,
        favorites,
        tabs,
        active_tab,
    })
}

fn read_vec2(v: Option<&Value>) -> Option<[f32; 2]> {
    let a = v?.as_array()?;
    if a.len() < 2 {
        return None;
    }
    Some([a[0].as_f64()? as f32, a[1].as_f64()? as f32])
}

fn read_vec4(v: Option<&Value>) -> Option<[f32; 4]> {
    let a = v?.as_array()?;
    if a.len() < 4 {
        return None;
    }
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
        a[3].as_f64()? as f32,
    ])
}
