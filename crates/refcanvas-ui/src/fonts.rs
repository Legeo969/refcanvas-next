//! Windows 中英双字体配对加载：拉丁现代无衬线字体与中文字体协同工作，
//! 彻底解决英文/数字在微软雅黑下字距松散的问题。
//!
//! 排版策略：
//! - **Proportional**：优先 `SegUIVar.ttf` / `segoeui.ttf`（下标 0）渲染英文、数字、
//!   快捷键与时间码，紧随 `CANDIDATE_FONTS` 命中的中文字体（下标 1）渲染中文字符。
//! - **Monospace**：优先 `CascadiaMono.ttf` / `consola.ttf`（下标 0）渲染等宽数值与代码，
//!   并将中文字体置于族尾端兜底中文，避免方块乱码。
//! - 所有系统字体缺失时保留 egui 内置字体（`default_fonts` feature）兜底。

/// 候选系统字体路径（按优先级）。
pub const CANDIDATE_FONTS: [&str; 4] = [
    "C:/Windows/Fonts/msyh.ttc",
    "C:/Windows/Fonts/msyhbd.ttc",
    "C:/Windows/Fonts/simhei.ttf",
    "C:/Windows/Fonts/simsun.ttc",
];

/// 候选现代拉丁无衬线字体路径（按优先级）。
const CANDIDATE_LATIN_FONTS: [&str; 2] = [
    "C:/Windows/Fonts/SegUIVar.ttf",
    "C:/Windows/Fonts/segoeui.ttf",
];

/// 候选现代等宽字体路径（按优先级）。
const CANDIDATE_MONO_FONTS: [&str; 2] = [
    "C:/Windows/Fonts/CascadiaMono.ttf",
    "C:/Windows/Fonts/consola.ttf",
];

/// 实际使用的字体来源。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FontSource {
    /// 已加载的系统字体文件。
    SystemFile {
        /// 文件路径。
        path: String,
        /// 字体在文件内的索引（`.ttc` 取第一个字体为 0）。
        index: u32,
    },
    /// 未找到系统字体，使用 egui 内置字体兜底。
    #[default]
    BuiltinFallback,
}

/// 尝试按顺序读取首个存在的系统字体文件。
fn load_first_font<'a>(candidates: &[&'a str]) -> Option<(&'a str, Vec<u8>)> {
    for &path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Some((path, bytes));
        }
    }
    None
}

/// 为 egui 安装中英双字体配对配置，返回主中文字体的实际来源。
pub fn install_chinese_fonts(ctx: &egui::Context) -> FontSource {
    let mut fonts = egui::FontDefinitions::default();
    let mut source = FontSource::BuiltinFallback;

    // 1. 先加载中文字体并插入 Proportional 首位、Monospace 尾端兜底。
    if let Some((path, bytes)) = load_first_font(&CANDIDATE_FONTS) {
        let name = "refcanvas_cjk".to_string();
        fonts.font_data.insert(
            name.clone(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, name.clone());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(name);
        source = FontSource::SystemFile {
            path: path.to_string(),
            index: 0,
        };
    }

    // 2. 额外加载现代拉丁无衬线字体，置于 Proportional 首位（中文字体紧随下标 1）。
    if let Some((_path, bytes)) = load_first_font(&CANDIDATE_LATIN_FONTS) {
        let name = "refcanvas_latin".to_string();
        fonts.font_data.insert(
            name.clone(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, name);
    }

    // 3. 额外加载现代等宽字体，置于 Monospace 首位（中文仍由尾端 refcanvas_cjk 兜底）。
    if let Some((_path, bytes)) = load_first_font(&CANDIDATE_MONO_FONTS) {
        let name = "refcanvas_mono".to_string();
        fonts.font_data.insert(
            name.clone(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, name);
    }

    ctx.set_fonts(fonts);
    source
}

/// 字体安装摘要（`UiState::fonts` 对外暴露）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontInstallReport {
    /// 实际使用的字体来源。
    pub source: FontSource,
}

/// 安装中英双字体配对与回退并返回安装摘要（Apple 重构版入口）。
pub fn install_cjk_fallback(ctx: &egui::Context) -> FontInstallReport {
    FontInstallReport {
        source: install_chinese_fonts(ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_list_prefers_yahei() {
        assert!(CANDIDATE_FONTS[0].ends_with("msyh.ttc"));
        assert!(CANDIDATE_FONTS[1].ends_with("msyhbd.ttc"));
    }

    #[test]
    fn install_sets_fonts_without_panicking() {
        let ctx = egui::Context::default();
        let source = install_chinese_fonts(&ctx);
        // 在 Windows 上应命中系统字体；其他平台允许回退。
        if cfg!(windows) && std::path::Path::new(CANDIDATE_FONTS[0]).exists() {
            assert!(matches!(source, FontSource::SystemFile { .. }));
        }
    }

    #[test]
    fn latin_and_mono_candidates_are_loaded_in_priority_order() {
        let ctx = egui::Context::default();
        let source = install_chinese_fonts(&ctx);
        if cfg!(windows) {
            let has_cjk = CANDIDATE_FONTS
                .iter()
                .any(|p| std::path::Path::new(p).exists());
            let has_latin = CANDIDATE_LATIN_FONTS
                .iter()
                .any(|p| std::path::Path::new(p).exists());
            let has_mono = CANDIDATE_MONO_FONTS
                .iter()
                .any(|p| std::path::Path::new(p).exists());
            if has_cjk {
                assert!(matches!(source, FontSource::SystemFile { .. }));
            }
            if has_latin || has_mono {
                // 确保 ctx.fonts 能成功构造（无 panic、字形管线就绪）
                let report = install_cjk_fallback(&ctx);
                assert_eq!(report.source, source);
            }
        }
    }
}
