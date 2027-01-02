//! 工具栏图标资源与「古籍笺纸 · 乌丝栏」悬浮提示签。
//!
//! 仅将默认 `gpui_kit::assets::Assets` 中未包含的 Lucide SVG 通过 `icon_assets!`
//! 静态内嵌，避免引入整套 `AllAssets` 造成二进制体积膨胀。

use crate::annotate_model::{Tool, ToolGroup};
use crate::theme::{
    FONT_MONO, FONT_SERIF, INK_MUTED, INK_PRIMARY, INK_WOODBLOCK, PAPER_SLIP, c, slip_shadows,
};
use gpui_kit::assets::{IconName, icon_assets};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyView, App, AppContext as _, AssetSource, Context, Hsla, IntoElement, ParentElement, Render,
    Result, SharedString, Styled, Window, div, px, svg,
};
use std::borrow::Cow;

icon_assets!(
    ExtraIcons,
    [
        Circle,
        ClipboardPaste,
        Crop,
        Droplet,
        Grid3x3,
        Hand,
        Highlighter,
        Keyboard,
        ListOrdered,
        MousePointer2,
        MoveUpRight,
        PenLine,
        Pin,
        Pipette,
        Save,
        Scan,
        ScanText,
        ScrollText,
        Slash,
        Trash,
        Type,
        Video,
        X,
    ]
);

/// 组合资源源：优先返回按需内嵌的工具图标，其余回退至组件库默认资源包。
#[derive(Clone, Copy, Debug, Default)]
pub struct TuojianAssets;

impl AssetSource for TuojianAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::Assets.list(path)?;
        for extra in ExtraIcons.list(path)? {
            if !items.contains(&extra) {
                items.push(extra);
            }
        }
        Ok(items)
    }
}

/// 渲染单色细线 Lucide 图标（随墨色 / 朱砂色变化）。
pub fn ui_icon(icon: IconName, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

pub fn tool_icon(tool: Tool) -> IconName {
    match tool {
        Tool::Select => IconName::MousePointer2,
        Tool::Pen => IconName::PenLine,
        Tool::Highlighter => IconName::Highlighter,
        Tool::Line => IconName::Slash,
        Tool::Arrow => IconName::MoveUpRight,
        Tool::Rect => IconName::Square,
        Tool::Ellipse => IconName::Circle,
        Tool::Step => IconName::ListOrdered,
        Tool::Text => IconName::Type,
        Tool::Opaque => IconName::EyeOff,
        Tool::Mosaic => IconName::Grid3x3,
        Tool::Blur => IconName::Droplet,
        Tool::Eyedropper => IconName::Pipette,
    }
}

pub fn tool_group_shortcut(group: ToolGroup) -> &'static str {
    match group {
        ToolGroup::Select => "1",
        ToolGroup::Brush => "2",
        ToolGroup::Line => "3",
        ToolGroup::Shape => "4",
        ToolGroup::Mark => "5",
        ToolGroup::Redact => "6",
        ToolGroup::Pick => "7",
    }
}

struct PaperTooltip {
    label: SharedString,
    shortcut: Option<&'static str>,
}

impl Render for PaperTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(2.))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_color(c(INK_WOODBLOCK))
            .shadow(slip_shadows())
            .px(px(7.))
            .py(px(3.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .font_family(FONT_SERIF)
            .text_size(px(11.5))
            .text_color(c(INK_PRIMARY))
            .child(self.label.clone())
            .when_some(self.shortcut, |el, key| {
                el.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(c(INK_MUTED))
                        .child(key),
                )
            })
    }
}

pub fn paper_tooltip(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    cx: &mut App,
) -> AnyView {
    let label = label.into();
    cx.new(|_| PaperTooltip { label, shortcut }).into()
}
