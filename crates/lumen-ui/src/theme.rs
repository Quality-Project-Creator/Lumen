//! 设计令牌（规格 4.2 的浅色主题）。
//!
//! 颜色以 `0xRRGGBB` / `0xRRGGBBAA` 常量保存，渲染时才转成 GPUI 的 `Rgba`：
//! 这样主题表可以被单元测试、文档和未来的深色主题复用。

use gpui::{rgb, rgba, Rgba};

/// 一套主题。
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_pressed: u32,
    pub accent_soft: u32,
    pub accent_border: u32,
    pub bg_window: u32,
    pub bg_chrome: u32,
    pub bg_inspector: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_tertiary: u32,
    pub line: u32,
    pub line_strong: u32,
    pub danger: u32,
    pub success: u32,
    pub warning: u32,
    /// 行悬停底色（含透明度）。
    pub fill_hover: u32,
    /// 多选行底（含透明度）。
    pub selection: u32,
}

/// 浅色主题（规格 4.2）。
pub const LIGHT: Theme = Theme {
    accent: 0x6E56CF,
    accent_hover: 0x7E68DC,
    accent_pressed: 0x5A45B8,
    accent_soft: 0xEFEAFC,
    accent_border: 0xDCD2F7,
    bg_window: 0xFFFFFF,
    bg_chrome: 0xFBFAFD,
    bg_inspector: 0xF7F4FC,
    text_primary: 0x1B1A20,
    text_secondary: 0x6A6875,
    text_tertiary: 0x9C9AA6,
    line: 0xECEAF1,
    line_strong: 0xDFDCE8,
    danger: 0xD64545,
    success: 0x2F9E63,
    warning: 0xC9821A,
    fill_hover: 0x1C1A2A0D,
    selection: 0x6E56CF1F,
};

impl Theme {
    pub fn accent(&self) -> Rgba {
        rgb(self.accent)
    }

    pub fn accent_hover(&self) -> Rgba {
        rgb(self.accent_hover)
    }

    pub fn accent_pressed(&self) -> Rgba {
        rgb(self.accent_pressed)
    }

    pub fn accent_soft(&self) -> Rgba {
        rgb(self.accent_soft)
    }

    pub fn accent_border(&self) -> Rgba {
        rgb(self.accent_border)
    }

    pub fn window(&self) -> Rgba {
        rgb(self.bg_window)
    }

    pub fn chrome(&self) -> Rgba {
        rgb(self.bg_chrome)
    }

    pub fn inspector(&self) -> Rgba {
        rgb(self.bg_inspector)
    }

    pub fn primary_text(&self) -> Rgba {
        rgb(self.text_primary)
    }

    pub fn secondary_text(&self) -> Rgba {
        rgb(self.text_secondary)
    }

    pub fn tertiary_text(&self) -> Rgba {
        rgb(self.text_tertiary)
    }

    pub fn line(&self) -> Rgba {
        rgb(self.line)
    }

    pub fn line_strong(&self) -> Rgba {
        rgb(self.line_strong)
    }

    pub fn danger(&self) -> Rgba {
        rgb(self.danger)
    }

    pub fn success(&self) -> Rgba {
        rgb(self.success)
    }

    pub fn warning(&self) -> Rgba {
        rgb(self.warning)
    }

    pub fn fill_hover(&self) -> Rgba {
        rgba(self.fill_hover)
    }

    pub fn selection(&self) -> Rgba {
        rgba(self.selection)
    }
}

/// 全局布局尺寸（规格 4.2 / 5.1）。
pub mod sizes {
    pub const TITLE_BAR_HEIGHT: f32 = 52.0;
    pub const BREADCRUMB_HEIGHT: f32 = 40.0;
    pub const INSPECTOR_WIDTH: f32 = 300.0;
    pub const FLOATING_BAR_HEIGHT: f32 = 44.0;
    pub const FLOATING_BAR_INSET: f32 = 16.0;
    pub const LIST_ROW_HEIGHT: f32 = 32.0;
    pub const LIST_HEADER_HEIGHT: f32 = 28.0;
    pub const CONTROL_HEIGHT: f32 = 28.0;
    pub const CONTROL_SIZE: f32 = 28.0;
    pub const ICON_CARD_WIDTH: f32 = 112.0;
    pub const ICON_CARD_HEIGHT: f32 = 120.0;
    pub const ICON_GLYPH: f32 = 40.0;
    pub const RADIUS_CONTROL: f32 = 6.0;
    pub const RADIUS_CARD: f32 = 10.0;
    pub const RADIUS_SHEET: f32 = 12.0;
    pub const RADIUS_FLOATING: f32 = 22.0;
    pub const WINDOW_DEFAULT_WIDTH: f32 = 1180.0;
    pub const WINDOW_DEFAULT_HEIGHT: f32 = 760.0;
    pub const WINDOW_MIN_WIDTH: f32 = 820.0;
    pub const WINDOW_MIN_HEIGHT: f32 = 520.0;
    pub const SHEET_CREATE_WIDTH: f32 = 640.0;
    pub const SHEET_EXTRACT_WIDTH: f32 = 520.0;
    pub const SHEET_PASSWORD_WIDTH: f32 = 420.0;
    pub const SHEET_OPEN_WIDTH: f32 = 520.0;
    pub const TASK_PANEL_WIDTH: f32 = 440.0;
    pub const TOAST_WIDTH: f32 = 420.0;
    pub const CONTENT_PADDING: f32 = 16.0;
    pub const FOOTER_RESERVE: f32 = 60.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_matches_spec() {
        assert_eq!(LIGHT.accent, 0x6E56CF);
    }

    #[test]
    fn layout_sizes_match_spec() {
        assert_eq!(sizes::TITLE_BAR_HEIGHT, 52.0);
        assert_eq!(sizes::BREADCRUMB_HEIGHT, 40.0);
        assert_eq!(sizes::INSPECTOR_WIDTH, 300.0);
        assert_eq!(sizes::LIST_ROW_HEIGHT, 32.0);
        assert_eq!(sizes::FLOATING_BAR_HEIGHT, 44.0);
    }

    #[test]
    fn translucent_tokens_keep_alpha() {
        assert_eq!(LIGHT.fill_hover & 0xFF, 0x0D);
        assert_eq!(LIGHT.selection & 0xFF, 0x1F);
    }
}
