//! 工作区工程持久化（基于 `serde_json::Value` 原子写入 `workspace_state.json`，零新增依赖）。
//!
//! 自动保存与恢复：
//! - 全部独立参考板（名称、画布条目路径/位置/旋转/缩放/裁切/透明度、相机视角）
//! - 左侧导航栏星标收藏路径
//! - 浏览页多标签目录与激活标签

use std::path::{Path, PathBuf};

use refcanvas_ui::AppSettings;
use serde_json::{Value, json};

/// 持久化的全局应用偏好设置（与 [`AppSettings`] 字段一一对应，旧配置缺失字段时自动回退默认值）。
#[derive(Debug, Clone, PartialEq)]
pub struct SavedSettings {
    pub default_damping_smooth: bool,
    pub vram_budget_mb: u32,
    pub show_grid_dots: bool,
    pub media_seek_step_secs: u32,
    pub media_default_speed: f32,
    pub media_default_loop: bool,
    pub fullscreen_hud_hide_secs: f32,
}

impl Default for SavedSettings {
    fn default() -> Self {
        Self::from(&AppSettings::default())
    }
}

impl From<&AppSettings> for SavedSettings {
    fn from(s: &AppSettings) -> Self {
        Self {
            default_damping_smooth: s.default_damping_smooth,
            vram_budget_mb: s.vram_budget_mb,
            show_grid_dots: s.show_grid_dots,
            media_seek_step_secs: s.media_seek_step_secs,
            media_default_speed: s.media_default_speed,
            media_default_loop: s.media_default_loop,
            fullscreen_hud_hide_secs: s.fullscreen_hud_hide_secs,
        }
    }
}

impl SavedSettings {
    /// 转换为运行期 [`AppSettings`]，并对数值范围做安全夹紧。
    pub fn to_app_settings(&self) -> AppSettings {
        AppSettings {
            default_damping_smooth: self.default_damping_smooth,
            vram_budget_mb: self.vram_budget_mb.clamp(256, 4096),
            show_grid_dots: self.show_grid_dots,
            media_seek_step_secs: self.media_seek_step_secs.clamp(1, 60),
            media_default_speed: self.media_default_speed.clamp(0.25, 4.0),
            media_default_loop: self.media_default_loop,
            fullscreen_hud_hide_secs: self.fullscreen_hud_hide_secs.clamp(1.0, 5.0),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "default_damping_smooth": self.default_damping_smooth,
            "vram_budget_mb": self.vram_budget_mb,
            "show_grid_dots": self.show_grid_dots,
            "media_seek_step_secs": self.media_seek_step_secs,
            "media_default_speed": self.media_default_speed,
            "media_default_loop": self.media_default_loop,
            "fullscreen_hud_hide_secs": self.fullscreen_hud_hide_secs,
        })
    }

    fn from_json(value: Option<&Value>) -> Self {
        let mut s = Self::default();
        let Some(v) = value else {
            return s;
        };
        if let Some(b) = v.get("default_damping_smooth").and_then(Value::as_bool) {
            s.default_damping_smooth = b;
        }
        if let Some(n) = v.get("vram_budget_mb").and_then(Value::as_u64) {
            s.vram_budget_mb = (n as u32).clamp(256, 4096);
        }
        if let Some(b) = v.get("show_grid_dots").and_then(Value::as_bool) {
            s.show_grid_dots = b;
        }
        if let Some(n) = v.get("media_seek_step_secs").and_then(Value::as_u64) {
            s.media_seek_step_secs = (n as u32).clamp(1, 60);
        }
        if let Some(f) = v.get("media_default_speed").and_then(Value::as_f64) {
            s.media_default_speed = (f as f32).clamp(0.25, 4.0);
        }
        if let Some(b) = v.get("media_default_loop").and_then(Value::as_bool) {
            s.media_default_loop = b;
        }
        if let Some(f) = v.get("fullscreen_hud_hide_secs").and_then(Value::as_f64) {
            s.fullscreen_hud_hide_secs = (f as f32).clamp(1.0, 5.0);
        }
        s
    }
}

/// 单条持久化的参考板图片条目。
#[derive(Debug, Clone)]
pub struct SavedBoardItem {
    pub path: PathBuf,
    pub position: [f32; 2],
    pub rotation: f32,
    pub scale: [f32; 2],
    pub crop_uv: [f32; 4],
    pub opacity: f32,
    pub locked: bool,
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
    pub settings: SavedSettings,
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
                        "locked": it.locked,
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
        "settings": ws.settings.to_json(),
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
                        opacity: (it.get("opacity").and_then(Value::as_f64).unwrap_or(1.0) as f32)
                            .clamp(0.1, 1.0),
                        locked: it.get("locked").and_then(Value::as_bool).unwrap_or(false),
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

    let settings = SavedSettings::from_json(v.get("settings"));

    Some(SavedWorkspace {
        active_board,
        boards,
        favorites,
        tabs,
        active_tab,
        settings,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_workspace_json_loads_with_default_settings_and_unlocked() {
        let dir = std::env::temp_dir().join(format!(
            "refcanvas-ws-compat-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let img = dir.join("sample.png");
        std::fs::write(&img, b"stub").expect("write stub");
        let ws_path = dir.join("workspace_state.json");
        let legacy = json!({
            "version": 1,
            "active_board": 0,
            "boards": [{
                "name": "旧参考板",
                "pan": [10.0, -5.0],
                "zoom": 1.25,
                "items": [{
                    "path": img.to_string_lossy(),
                    "position": [0.0, 0.0],
                    "rotation": 0.0,
                    "scale": [1.0, 1.0],
                    "crop_uv": [0.0, 0.0, 1.0, 1.0],
                    "opacity": 0.8
                }]
            }],
            "favorites": [],
            "tabs": [],
            "active_tab": 0
        });
        std::fs::write(&ws_path, serde_json::to_string(&legacy).expect("json"))
            .expect("write legacy");

        let loaded = load_workspace(&ws_path).expect("load legacy");
        assert_eq!(loaded.settings, SavedSettings::default());
        assert_eq!(loaded.boards.len(), 1);
        assert_eq!(loaded.boards[0].items.len(), 1);
        assert!(!loaded.boards[0].items[0].locked);
        assert!((loaded.boards[0].items[0].opacity - 0.8).abs() < 1.0e-5);

        // Save back with custom settings + locked = true and verify round-trip
        let mut updated = loaded;
        updated.boards[0].items[0].locked = true;
        updated.settings = SavedSettings {
            default_damping_smooth: false,
            vram_budget_mb: 2048,
            show_grid_dots: false,
            media_seek_step_secs: 15,
            media_default_speed: 1.5,
            media_default_loop: true,
            fullscreen_hud_hide_secs: 3.2,
        };
        save_workspace(&ws_path, &updated).expect("save updated");
        let reloaded = load_workspace(&ws_path).expect("reload");
        assert!(reloaded.boards[0].items[0].locked);
        assert_eq!(reloaded.settings, updated.settings);
        let app_s = reloaded.settings.to_app_settings();
        assert_eq!(app_s.vram_budget_mb, 2048);
        assert!(!app_s.default_damping_smooth);
        assert!(app_s.media_default_loop);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
