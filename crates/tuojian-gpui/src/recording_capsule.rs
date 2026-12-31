//! 通用摄录控制笺（Batch 3 · 长截图与后续录屏共用视觉语言）。
//!
//! 无毛玻璃、无强制 `layer-shell`，统一采用「古籍笺纸 · 乌丝栏」悬浮卡片，
//! 供当前长卷拼接与后续视频录制会话共享状态印记、计量账格、提示条与主操作区。

use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INDIGO, INDIGO_WASH, INK_MUTED, INK_PRIMARY, INK_RULE_LIGHT,
    INK_SECONDARY, INK_WOODBLOCK, JADE, JADE_WASH, OCHRE, OCHRE_WASH, PAPER_HIGHLIGHT, PAPER_SLIP,
    PAPER_SPINE, SEAL_WASH, STAGE_BG, c,
};
use crate::widgets::{SlipButtonKind, carved_button, status_stamp};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;

pub const CAPSULE_W: u32 = 420;
pub const CAPSULE_H_COLLAPSED: u32 = 284;
pub const CAPSULE_H_EXPANDED: u32 = 492;

/// 摄录会话类别（预留 `Video` 供后续录屏功能直接复用此控制笺）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CaptureMode {
    Longshot,
    Video,
}

impl CaptureMode {
    pub fn header_title(self) -> &'static str {
        match self {
            Self::Longshot => "长卷摄录",
            Self::Video => "荧幕录制",
        }
    }

    pub fn header_subtitle(self) -> &'static str {
        match self {
            Self::Longshot => "长图拼接 · 乌丝控制笺",
            Self::Video => "硬件编码 · 乌丝控制笺",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapsuleState {
    Waiting,
    Recording,
    Paused,
    Finalizing,
    Warning,
}

impl CapsuleState {
    pub fn stamp(self) -> (&'static str, u32, u32, u32) {
        // (标签, 印色, 文字色, 淡底色)
        match self {
            Self::Waiting => ("待开始", INDIGO, INDIGO, INDIGO_WASH),
            Self::Recording => ("录制中", CINNABAR, CINNABAR, SEAL_WASH),
            Self::Paused => ("已暂停", OCHRE, OCHRE, OCHRE_WASH),
            Self::Finalizing => ("收尾保存", JADE, JADE, JADE_WASH),
            Self::Warning => ("需留意", OCHRE, OCHRE, OCHRE_WASH),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CapsuleMetric {
    pub key: &'static str,
    pub value: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    Normal,
    Warn,
    Error,
}

pub type CapsuleHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub struct CapsuleActions {
    pub on_toggle_pause: CapsuleHandler,
    pub on_toggle_preview: CapsuleHandler,
    pub on_cancel: CapsuleHandler,
    pub on_finish: CapsuleHandler,
}

pub struct CapsuleAuxAction {
    pub label: SharedString,
    pub active: bool,
    pub enabled: bool,
    pub on_click: CapsuleHandler,
}

pub struct CapsuleProps {
    pub mode: CaptureMode,
    pub region_label: SharedString,
    pub state: CapsuleState,
    pub metrics: Vec<CapsuleMetric>,
    pub notice: SharedString,
    pub notice_tone: NoticeTone,
    pub preview_expanded: bool,
    pub preview_allowed: bool,
    pub preview_tex: Option<Arc<RenderImage>>,
    pub preview_caption: SharedString,
    /// Normalized `(start, end)` within `0.0..=1.0` showing where the current
    /// viewport sits inside the accumulated long-shot canvas.
    pub preview_position: Option<(f32, f32)>,
    pub aux_action: Option<CapsuleAuxAction>,
    pub finish_enabled: bool,
    pub finish_label: SharedString,
    pub pause_enabled: bool,
    /// When `false`, the secondary button is omitted (e.g. Video Batch 1: 开始/取消/停止).
    pub show_pause: bool,
    pub pause_label: SharedString,
}

pub fn format_elapsed(total_secs: u64) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

/// 渲染完整摄录控制笺窗口外壳（统一标题、模式副标与「古籍笺纸 · 乌丝栏」主体）。
pub fn render_capsule_window(
    paper_bg: Arc<RenderImage>,
    props: CapsuleProps,
    actions: CapsuleActions,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let title = props.mode.header_title();
    let subtitle = props.mode.header_subtitle();
    let body = render_capsule_body(props, actions);
    crate::widgets::wusilan_window_shell(paper_bg, title, subtitle, body, on_close)
}

/// 渲染控制笺内部主体（置于 `wusilan_window_shell` 中）。
pub fn render_capsule_body(props: CapsuleProps, actions: CapsuleActions) -> impl IntoElement {
    let (state_label, dot_color, fg_color, bg_color) = props.state.stamp();
    let is_finalizing = props.state == CapsuleState::Finalizing;
    let (notice_fg, notice_bg, notice_border) = match props.notice_tone {
        NoticeTone::Normal => (INK_SECONDARY, PAPER_SPINE, INK_RULE_LIGHT),
        NoticeTone::Warn => (OCHRE, OCHRE_WASH, OCHRE),
        NoticeTone::Error => (CINNABAR, SEAL_WASH, CINNABAR),
    };

    div()
        .size_full()
        .px(px(14.))
        .py(px(12.))
        .flex()
        .flex_col()
        .gap(px(9.))
        // 状态印记行 + 区域尺寸 + 览卷开关
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .w(px(8.))
                                .h(px(8.))
                                .rounded(px(match props.state {
                                    CapsuleState::Paused => 1.,
                                    _ => 4.,
                                }))
                                .bg(c(dot_color)),
                        )
                        .child(status_stamp(state_label, fg_color, bg_color))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(11.5))
                                .text_color(c(INK_MUTED))
                                .child(props.region_label),
                        ),
                )
                .when(props.preview_allowed, |row| {
                    row.child(
                        div()
                            .id("capsule-preview-toggle")
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(2.5))
                            .rounded(px(1.5))
                            .border_1()
                            .border_color(if props.preview_expanded {
                                c(CINNABAR)
                            } else {
                                c(INK_RULE_LIGHT)
                            })
                            .bg(if props.preview_expanded {
                                c(SEAL_WASH)
                            } else {
                                c(PAPER_HIGHLIGHT)
                            })
                            .hover(|h| h.bg(c(PAPER_SPINE)))
                            .on_click(actions.on_toggle_preview)
                            .font_family(FONT_SERIF)
                            .text_size(px(11.5))
                            .text_color(if props.preview_expanded {
                                c(CINNABAR)
                            } else {
                                c(INK_SECONDARY)
                            })
                            .child(if props.preview_expanded {
                                "收卷"
                            } else {
                                "览卷"
                            }),
                    )
                })
                .when_some(props.aux_action, |row, aux| {
                    row.child(
                        div()
                            .id("capsule-aux-action")
                            .px(px(8.))
                            .py(px(2.5))
                            .rounded(px(1.5))
                            .border_1()
                            .border_color(if aux.active {
                                c(CINNABAR)
                            } else {
                                c(INK_RULE_LIGHT)
                            })
                            .bg(if aux.active {
                                c(SEAL_WASH)
                            } else {
                                c(PAPER_HIGHLIGHT)
                            })
                            .font_family(FONT_SERIF)
                            .text_size(px(11.5))
                            .text_color(if aux.active {
                                c(CINNABAR)
                            } else {
                                c(INK_SECONDARY)
                            })
                            .when(aux.enabled, |d| {
                                d.cursor_pointer()
                                    .hover(|h| h.bg(c(PAPER_SPINE)))
                                    .on_click(aux.on_click)
                            })
                            .when(!aux.enabled, |d| d.opacity(0.6))
                            .child(aux.label),
                    )
                }),
        )
        // 四格乌丝账格（帧数 / 累计高 / 增量 / 耗时）
        .child(
            div()
                .w_full()
                .rounded(px(1.5))
                .bg(c(PAPER_SLIP))
                .border_1()
                .border_color(c(INK_WOODBLOCK))
                .p(px(2.))
                .child(
                    div()
                        .border_1()
                        .border_color(c(INK_RULE_LIGHT))
                        .flex()
                        .flex_row()
                        .children(props.metrics.into_iter().enumerate().map(|(i, m)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .py(px(7.))
                                .px(px(4.))
                                .when(i > 0, |d| d.border_l_1().border_color(c(INK_RULE_LIGHT)))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_family(FONT_SERIF)
                                        .text_size(px(10.5))
                                        .text_color(c(INK_MUTED))
                                        .child(m.key),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(INK_PRIMARY))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(m.value),
                                )
                        })),
                ),
        )
        // 单行提示笺
        .child(
            div()
                .w_full()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(1.5))
                .bg(c(notice_bg))
                .border_1()
                .border_color(c(notice_border))
                .font_family(FONT_SERIF)
                .text_size(px(11.5))
                .text_color(c(notice_fg))
                .overflow_hidden()
                .text_ellipsis()
                .child(props.notice),
        )
        // 可折叠实时卷尾预览抽屉
        .when(props.preview_expanded, |col| {
            col.child(
                div()
                    .w_full()
                    .h(px(198.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(c(STAGE_BG))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_stretch()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .overflow_hidden()
                                    .child(match props.preview_tex {
                                        Some(tex) => img(tex)
                                            .max_w_full()
                                            .max_h_full()
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element(),
                                        None => div()
                                            .font_family(FONT_SERIF)
                                            .text_size(px(11.5))
                                            .text_color(c(INK_RULE_LIGHT))
                                            .child("等待首帧拼入卷轴…")
                                            .into_any_element(),
                                    }),
                            )
                            .when_some(props.preview_position, |row, (start, end)| {
                                let top_pct = start.clamp(0.0, 1.0);
                                let span_pct = (end - start).clamp(0.08, 1.0);
                                let top_pct = top_pct.min(1.0 - span_pct);
                                let track_h = 158.0f32;
                                row.child(
                                    div()
                                        .w(px(5.))
                                        .h_full()
                                        .flex_shrink_0()
                                        .rounded(px(2.))
                                        .bg(hsla(0.08, 0.12, 0.92, 0.16))
                                        .relative()
                                        .child(
                                            div()
                                                .absolute()
                                                .left(px(0.))
                                                .right(px(0.))
                                                .top(px(top_pct * track_h))
                                                .h(px((span_pct * track_h).max(12.0)))
                                                .rounded(px(2.))
                                                .bg(c(CINNABAR)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .font_family(FONT_MONO)
                            .text_size(px(10.))
                            .text_color(c(INK_RULE_LIGHT))
                            .child(props.preview_caption),
                    ),
            )
        })
        // 底部主操作区
        .child(
            div()
                .mt_auto()
                .pt(px(2.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .when(props.show_pause, |row| {
                            row.child(
                                div()
                                    .when(!(props.pause_enabled && !is_finalizing), |d| {
                                        d.opacity(0.45)
                                    })
                                    .child(carved_button(
                                        "capsule-pause",
                                        props.pause_label,
                                        SlipButtonKind::PaperSecondary,
                                        actions.on_toggle_pause,
                                    )),
                            )
                        })
                        .child(div().when(is_finalizing, |d| d.opacity(0.45)).child(
                            carved_button(
                                "capsule-cancel",
                                "取消",
                                SlipButtonKind::GhostInk,
                                actions.on_cancel,
                            ),
                        )),
                )
                .child(
                    div()
                        .when(!(props.finish_enabled && !is_finalizing), |d| {
                            d.opacity(0.6)
                        })
                        .child(carved_button(
                            "capsule-finish",
                            props.finish_label,
                            SlipButtonKind::SealPrimary,
                            actions.on_finish,
                        )),
                ),
        )
}
