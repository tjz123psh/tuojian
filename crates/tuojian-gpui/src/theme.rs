//! 「古籍笺纸 · 乌丝栏」单主题设计令牌。
//!
//! 视觉纲领：
//! - 熟宣竹帘纸底（叠加程序生成桑皮纤维纹理，零毛玻璃）。
//! - 乌丝栏：外粗内细双墨线框、锐利 1–2px 切角、微暖纸影与纸顶亮缘。
//! - 朱砂印泥：仅用于方印、主雕版按钮、聚焦墨线与当前题签。
//! - 外缘 24px 连续墨色圆角线与合成器圆角对齐，留出 14px 版心安全区。

use gpui_kit::component::theme::Theme;
use gpui_kit::{App, BoxShadow, Hsla, point, px, rgb};

pub const WINDOW_CORNER_RADIUS: f32 = 24.0;
pub const PAPER_MARGIN: f32 = 14.0;

/// 纸面层级（熟宣素白 → 笺纸高面 → 书脊沉底）
pub const PAPER_BASE: u32 = 0xF1E8D8;
pub const PAPER_SLIP: u32 = 0xFCF8F0;
pub const PAPER_SPINE: u32 = 0xE7DCC9;
pub const PAPER_DEBOSS: u32 = 0xE1D4BD;
pub const PAPER_HIGHLIGHT: u32 = 0xFFFDF8;

/// 墨色层级（松烟墨 / 乌丝栏 / 淡墨）
pub const INK_WOODBLOCK: u32 = 0x2B251F;
pub const INK_PRIMARY: u32 = 0x231F1A;
pub const INK_SECONDARY: u32 = 0x574F45;
pub const INK_MUTED: u32 = 0x857B6E;
pub const INK_RULE: u32 = 0x6D6357;
pub const INK_RULE_LIGHT: u32 = 0xCEC3B0;
pub const INK_RULE_SOFT: u32 = 0xDFD6C5;

/// 朱砂印泥
pub const CINNABAR: u32 = 0xB23526;
pub const CINNABAR_HOVER: u32 = 0x9C2C1F;
pub const CINNABAR_LACQUER: u32 = 0x7A2116;
pub const SEAL_WASH: u32 = 0xEEDBD5;
pub const SEAL_LINE: u32 = 0xC97A6E;

/// 矿彩辅助色（石青 / 赭黄 / 靛墨）
pub const JADE: u32 = 0x2B624B;
pub const JADE_WASH: u32 = 0xDDE9E1;
pub const OCHRE: u32 = 0x8A5614;
pub const OCHRE_WASH: u32 = 0xF1E5CE;
pub const INDIGO: u32 = 0x324C63;
pub const INDIGO_WASH: u32 = 0xDCE3E9;

/// 画卷深色托底（兼顾白底网页与深色终端截图）
pub const STAGE_BG: u32 = 0x2F2924;

pub const FONT_SANS: &str = "Noto Sans CJK SC";
pub const FONT_SERIF: &str = "Noto Serif CJK SC";
pub const FONT_MONO: &str = "Maple Mono NF CN";

#[inline]
pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

#[inline]
pub fn sepia_alpha(alpha: f32) -> Hsla {
    gpui_kit::hsla(0.088, 0.24, 0.16, alpha)
}

pub fn slip_shadows() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: sepia_alpha(0.13),
            offset: point(px(0.), px(2.)),
            blur_radius: px(5.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: sepia_alpha(0.08),
            offset: point(px(0.), px(8.)),
            blur_radius: px(16.),
            spread_radius: px(-2.),
            inset: false,
        },
        BoxShadow {
            color: gpui_kit::hsla(0.11, 0.60, 0.99, 0.94),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
    ]
}

pub fn bookmark_shadows() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: sepia_alpha(0.12),
            offset: point(px(0.), px(2.)),
            blur_radius: px(5.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: gpui_kit::hsla(0.11, 0.60, 0.99, 0.9),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
    ]
}

pub fn apply_wusilan_theme(cx: &mut App) {
    Theme::update(cx, |theme| {
        theme.font_family = FONT_SANS.into();
        theme.font_size = px(13.5);
        theme.mono_font_family = FONT_MONO.into();
        theme.mono_font_size = px(12.);
        theme.radius = px(2.);
        theme.radius_lg = px(3.);
        theme.window_radius = px(WINDOW_CORNER_RADIUS);
        theme.shadow = false;
        theme.focus_ring = false;

        let colors = &mut theme.colors;
        colors.background = c(PAPER_BASE);
        colors.foreground = c(INK_PRIMARY);
        colors.border = c(INK_RULE_LIGHT);
        colors.input = c(INK_RULE_LIGHT);
        colors.caret = c(CINNABAR);
        colors.ring = c(CINNABAR);
        colors.selection = c(SEAL_WASH);

        colors.muted = c(PAPER_SPINE);
        colors.muted_foreground = c(INK_MUTED);
        colors.accent = c(SEAL_WASH);
        colors.accent_foreground = c(CINNABAR);

        colors.popover = c(PAPER_SLIP);
        colors.popover_foreground = c(INK_PRIMARY);

        colors.primary = c(CINNABAR);
        colors.primary_hover = c(CINNABAR_HOVER);
        colors.primary_active = c(CINNABAR_LACQUER);
        colors.primary_foreground = c(PAPER_HIGHLIGHT);

        colors.secondary = c(PAPER_SPINE);
        colors.secondary_hover = c(PAPER_DEBOSS);
        colors.secondary_active = c(INK_RULE_LIGHT);
        colors.secondary_foreground = c(INK_PRIMARY);

        colors.button = c(PAPER_SLIP);
        colors.button_hover = c(PAPER_SPINE);
        colors.button_active = c(PAPER_DEBOSS);
        colors.button_foreground = c(INK_PRIMARY);

        colors.button_primary = c(CINNABAR);
        colors.button_primary_hover = c(CINNABAR_HOVER);
        colors.button_primary_active = c(CINNABAR_LACQUER);
        colors.button_primary_foreground = c(PAPER_HIGHLIGHT);

        colors.scrollbar = c(PAPER_BASE);
        colors.scrollbar_thumb = c(INK_RULE_LIGHT);
        colors.scrollbar_thumb_hover = c(INK_MUTED);

        // 连续 24px 圆角墨色外框，配合 SDF 裁切的宣纸底纹。
        colors.window_border = c(INK_WOODBLOCK);
    });
    Theme::sync_base(cx);
}
