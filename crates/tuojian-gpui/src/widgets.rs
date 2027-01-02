//! 「古籍笺纸 · 乌丝栏」手工专属构件库。

use crate::icons::ui_icon;
use crate::theme::{
    CINNABAR, CINNABAR_HOVER, CINNABAR_LACQUER, FONT_MONO, FONT_SERIF, INK_MUTED, INK_PRIMARY,
    INK_RULE, INK_RULE_LIGHT, INK_RULE_SOFT, INK_SECONDARY, INK_WOODBLOCK, PAPER_DEBOSS,
    PAPER_HIGHLIGHT, PAPER_MARGIN, PAPER_SLIP, PAPER_SPINE, SEAL_LINE, SEAL_WASH,
    WINDOW_CORNER_RADIUS, bookmark_shadows, c, slip_shadows,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;

/// 全窗宣纸外壳：铺满圆角宣纸底纹 + 14px 版心留白 + 乌丝栏双墨框 + 可拖动书眉栏。
pub fn wusilan_window_shell(
    paper_bg: Arc<RenderImage>,
    header_title: &'static str,
    header_subtitle: &'static str,
    body: impl IntoElement,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .size_full()
        .relative()
        .overflow_hidden()
        .rounded(px(WINDOW_CORNER_RADIUS - 1.0))
        .bg(transparent_black())
        .text_color(c(INK_PRIMARY))
        .child(
            img(paper_bg)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
        .child(
            div().absolute().inset_0().p(px(PAPER_MARGIN)).child(
                div()
                    .size_full()
                    .relative()
                    .border_2()
                    .border_color(c(INK_WOODBLOCK))
                    .p(px(3.))
                    // 四角乌丝栏压印小角花（明清刻本版框细节）
                    .children(
                        [(true, true), (false, true), (true, false), (false, false)]
                            .into_iter()
                            .map(|(is_left, is_top)| {
                                div()
                                    .absolute()
                                    .w(px(5.))
                                    .h(px(5.))
                                    .bg(c(INK_WOODBLOCK))
                                    .when(is_left, |d| d.left(px(0.)))
                                    .when(!is_left, |d| d.right(px(0.)))
                                    .when(is_top, |d| d.top(px(0.)))
                                    .when(!is_top, |d| d.bottom(px(0.)))
                            }),
                    )
                    .child(
                        div()
                            .size_full()
                            .border_1()
                            .border_color(c(INK_RULE))
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(window_header(header_title, header_subtitle, on_close))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .child(body),
                            ),
                    ),
            ),
        )
}

fn window_header(
    title: &'static str,
    subtitle: &'static str,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .h(px(36.))
        .w_full()
        .flex_shrink_0()
        .border_b_1()
        .border_color(c(INK_WOODBLOCK))
        .bg(hsla(0.11, 0.25, 0.91, 0.55))
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .id("wusilan-drag")
                .flex_1()
                .h_full()
                .px(px(14.))
                .cursor_grab()
                .flex()
                .items_center()
                .gap(px(9.))
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    window.start_window_move();
                })
                .child(div().w(px(6.)).h(px(6.)).bg(c(CINNABAR)))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(INK_PRIMARY))
                        .child(title),
                )
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(11.))
                        .text_color(c(INK_MUTED))
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .h_full()
                .pr(px(8.))
                .gap(px(4.))
                .child(
                    div()
                        .id("wusilan-min")
                        .w(px(26.))
                        .h(px(22.))
                        .rounded(px(2.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(FONT_SERIF)
                        .text_size(px(12.5))
                        .text_color(c(INK_SECONDARY))
                        .hover(|h| h.bg(c(PAPER_DEBOSS)).text_color(c(INK_PRIMARY)))
                        .on_click(|_, window, _| window.minimize_window())
                        .child("一"),
                )
                .child(
                    div()
                        .id("wusilan-close")
                        .w(px(26.))
                        .h(px(22.))
                        .rounded(px(2.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(FONT_SERIF)
                        .text_size(px(14.))
                        .text_color(c(INK_SECONDARY))
                        .hover(|h| h.bg(c(CINNABAR)).text_color(c(PAPER_HIGHLIGHT)))
                        .on_click(on_close)
                        .child("×"),
                ),
        )
}

pub fn page_heading(
    title: &'static str,
    seal: &'static str,
    desc: &'static str,
    margin_note: &'static str,
) -> impl IntoElement {
    div()
        .w_full()
        .pb(px(7.))
        .border_b_1()
        .border_color(c(INK_WOODBLOCK))
        .flex()
        .items_end()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .font_family(FONT_SERIF)
                                .text_size(px(23.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(INK_PRIMARY))
                                .child(title),
                        )
                        .child(mini_seal(seal)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(c(INK_SECONDARY))
                        .child(desc),
                ),
        )
        .child(vertical_note(margin_note, INK_MUTED))
}

pub fn wusilan_sheet(
    label: &'static str,
    folio_note: &'static str,
    body: impl IntoElement,
) -> impl IntoElement {
    div()
        .w_full()
        .rounded(px(2.))
        // 微微透出底层宣纸竹帘纹与淡墨远山，避免大白块把纸感完全盖死
        .bg(hsla(0.108, 0.56, 0.97, 0.80))
        .border_1()
        .border_color(c(INK_WOODBLOCK))
        .shadow(slip_shadows())
        .p(px(3.))
        .child(
            div()
                .w_full()
                .relative()
                .border_1()
                .border_color(c(INK_RULE_LIGHT))
                .flex()
                .flex_col()
                .children(
                    [(true, true), (false, true), (true, false), (false, false)]
                        .into_iter()
                        .map(|(is_left, is_top)| {
                            div()
                                .absolute()
                                .w(px(3.5))
                                .h(px(3.5))
                                .bg(c(INK_RULE))
                                .when(is_left, |d| d.left(px(0.)))
                                .when(!is_left, |d| d.right(px(0.)))
                                .when(is_top, |d| d.top(px(0.)))
                                .when(!is_top, |d| d.bottom(px(0.)))
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(7.))
                        .bg(hsla(0.10, 0.30, 0.89, 0.45))
                        .border_b_1()
                        .border_color(c(INK_RULE_LIGHT))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w(px(4.))
                                        .h(px(12.))
                                        .bg(c(CINNABAR))
                                        .border_r_1()
                                        .border_color(c(CINNABAR_LACQUER)),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_SERIF)
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(INK_PRIMARY))
                                        .child(label),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_SERIF)
                                .text_size(px(11.))
                                .text_color(c(INK_MUTED))
                                .child(folio_note),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(6.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(body),
                ),
        )
}

pub fn seal_chop(glyph: &'static str, size_px: f32) -> impl IntoElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(2.))
        .bg(c(CINNABAR))
        .border_b_2()
        .border_color(c(CINNABAR_LACQUER))
        .p(px(2.5))
        .child(
            div()
                .size_full()
                .rounded(px(1.))
                .border_1()
                .border_color(hsla(0.03, 0.45, 0.94, 0.58))
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SERIF)
                .text_size(px(size_px * 0.52))
                .font_weight(FontWeight::BOLD)
                .text_color(c(PAPER_HIGHLIGHT))
                .child(glyph),
        )
}

pub fn mini_seal(text: &'static str) -> impl IntoElement {
    div()
        .px(px(5.))
        .py(px(1.5))
        .rounded(px(1.5))
        .border_1()
        .border_color(c(SEAL_LINE))
        .bg(c(SEAL_WASH))
        .font_family(FONT_SERIF)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(CINNABAR))
        .child(text)
}

pub fn status_stamp(text: impl Into<SharedString>, fg: u32, bg: u32) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(2.5))
        .rounded(px(1.5))
        .bg(c(bg))
        .border_1()
        .border_color(c(fg))
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(fg))
        .child(text.into())
}

pub fn vertical_note(text: &'static str, color_hex: u32) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.5))
        .children(text.chars().map(move |ch| {
            div()
                .font_family(FONT_SERIF)
                .text_size(px(10.5))
                .line_height(px(12.))
                .text_color(c(color_hex))
                .child(ch.to_string())
        }))
}

pub fn spine_binding() -> impl IntoElement {
    div()
        .w(px(14.))
        .h_full()
        .flex_shrink_0()
        .relative()
        .flex()
        .flex_row()
        .items_stretch()
        .child(div().w(px(1.5)).h_full().bg(c(INK_WOODBLOCK)))
        .child(div().w(px(4.)).h_full().bg(hsla(0.088, 0.28, 0.20, 0.08)))
        .child(div().w(px(1.)).h_full().bg(c(INK_RULE_LIGHT)))
        .child(div().w(px(3.)).h_full().bg(hsla(0.088, 0.25, 0.22, 0.045)))
        .child(div().w(px(4.5)).h_full().bg(hsla(0.088, 0.22, 0.24, 0.018)))
        .children([92.0f32, 238.0, 384.0, 530.0].into_iter().map(|top_y| {
            div()
                .absolute()
                .left(px(0.))
                .top(px(top_y))
                .w(px(9.))
                .h(px(3.5))
                .bg(c(PAPER_HIGHLIGHT))
                .border_y_1()
                .border_color(c(INK_RULE))
        }))
}

pub fn title_slip(
    id: impl Into<ElementId>,
    numeral: &'static str,
    icon: IconName,
    title: &'static str,
    hint: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .cursor_pointer()
        .w_full()
        .px(px(10.))
        .py(px(9.))
        .rounded(px(2.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(9.))
        .border_1()
        .border_l_3()
        .border_color(if active {
            c(INK_WOODBLOCK)
        } else {
            transparent_black()
        })
        .when(active, |s| {
            s.bg(hsla(0.108, 0.56, 0.97, 0.90))
                .shadow(bookmark_shadows())
                .child(div().w(px(3.)).h(px(26.)).bg(c(CINNABAR)))
        })
        .when(!active, |s| {
            s.bg(transparent_black())
                .hover(|h| {
                    h.bg(hsla(0.10, 0.28, 0.85, 0.55))
                        .border_color(c(INK_RULE_LIGHT))
                })
                .child(div().w(px(3.)).h(px(26.)).bg(c(INK_RULE_LIGHT)))
        })
        .on_click(on_click)
        .child(
            div()
                .w(px(22.))
                .h(px(22.))
                .rounded(px(1.5))
                .border_1()
                .border_color(if active {
                    c(CINNABAR)
                } else {
                    c(INK_RULE_LIGHT)
                })
                .bg(if active { c(SEAL_WASH) } else { c(PAPER_SPINE) })
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SERIF)
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if active {
                    c(CINNABAR)
                } else {
                    c(INK_SECONDARY)
                })
                .child(numeral),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(14.))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            c(INK_PRIMARY)
                        } else {
                            c(INK_SECONDARY)
                        })
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(c(INK_MUTED))
                        .child(hint),
                ),
        )
        .child(ui_icon(
            icon,
            13.5,
            if active { c(CINNABAR) } else { c(INK_MUTED) },
        ))
}

pub fn seal_toggle(
    id: impl Into<ElementId>,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(8.))
        .on_click(on_click)
        .child(
            div()
                .font_family(FONT_SERIF)
                .text_size(px(11.5))
                .text_color(if checked { c(CINNABAR) } else { c(INK_MUTED) })
                .child(if checked { "启" } else { "止" }),
        )
        .child(
            div()
                .w(px(46.))
                .h(px(24.))
                .rounded(px(2.))
                .p(px(2.))
                .bg(if checked {
                    c(SEAL_WASH)
                } else {
                    c(PAPER_DEBOSS)
                })
                .border_1()
                .border_color(if checked { c(CINNABAR) } else { c(INK_RULE) })
                .flex()
                .items_center()
                .when(checked, |s| s.justify_end())
                .when(!checked, |s| s.justify_start())
                .child(
                    div()
                        .w(px(18.))
                        .h(px(18.))
                        .rounded(px(1.5))
                        .bg(if checked { c(CINNABAR) } else { c(PAPER_SLIP) })
                        .border_1()
                        .border_b_2()
                        .border_color(if checked {
                            c(CINNABAR_LACQUER)
                        } else {
                            c(INK_RULE)
                        })
                        .p(px(2.))
                        .child(div().size_full().border_1().border_color(if checked {
                            hsla(0.03, 0.45, 0.94, 0.55)
                        } else {
                            c(INK_RULE_SOFT)
                        })),
                ),
        )
}

pub fn ruled_tabs(
    id_prefix: &'static str,
    options: &[&'static str],
    selected: usize,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = std::rc::Rc::new(on_select);
    div()
        .flex()
        .flex_row()
        .rounded(px(2.))
        .border_1()
        .border_color(c(INK_WOODBLOCK))
        .bg(c(PAPER_HIGHLIGHT))
        .overflow_hidden()
        .children(options.iter().enumerate().map(|(idx, label)| {
            let active = idx == selected;
            let handler = on_select.clone();
            div()
                .id((id_prefix, idx))
                .cursor_pointer()
                .px(px(12.))
                .py(px(5.))
                .when(idx > 0, |s| s.border_l_1().border_color(c(INK_RULE_LIGHT)))
                .border_b_2()
                .border_color(if active {
                    c(CINNABAR)
                } else {
                    transparent_black()
                })
                .bg(if active {
                    c(SEAL_WASH)
                } else {
                    c(PAPER_HIGHLIGHT)
                })
                .hover(|h| if active { h } else { h.bg(c(PAPER_SPINE)) })
                .on_click(move |_, window, cx| handler(&idx, window, cx))
                .flex()
                .items_center()
                .gap(px(6.))
                .when(active, |s| {
                    s.child(div().w(px(5.)).h(px(5.)).bg(c(CINNABAR)))
                })
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(12.5))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            c(CINNABAR)
                        } else {
                            c(INK_SECONDARY)
                        })
                        .child(*label),
                )
        }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlipButtonKind {
    SealPrimary,
    PaperSecondary,
    GhostInk,
}

pub fn carved_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    kind: SlipButtonKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    match kind {
        SlipButtonKind::SealPrimary => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .bg(c(CINNABAR))
            .border_1()
            .border_b_2()
            .border_color(c(CINNABAR_LACQUER))
            .p(px(2.))
            .hover(|h| h.bg(c(CINNABAR_HOVER)))
            .active(|a| a.mt(px(1.)).border_b_1())
            .on_click(on_click)
            .child(
                div()
                    .px(px(11.))
                    .py(px(3.5))
                    .border_1()
                    .border_color(hsla(0.03, 0.45, 0.94, 0.45))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .font_family(FONT_SERIF)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(PAPER_HIGHLIGHT))
                    .child(ui_icon(icon, 13., c(PAPER_HIGHLIGHT)))
                    .child(label),
            )
            .into_any_element(),
        SlipButtonKind::PaperSecondary => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .px(px(10.))
            .py(px(5.5))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_b_2()
            .border_color(c(INK_WOODBLOCK))
            .hover(|h| h.bg(c(PAPER_SPINE)))
            .active(|a| a.mt(px(1.)).border_b_1())
            .on_click(on_click)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .font_family(FONT_SERIF)
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(INK_PRIMARY))
            .child(ui_icon(icon, 13., c(INK_SECONDARY)))
            .child(label)
            .into_any_element(),
        SlipButtonKind::GhostInk => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .px(px(8.))
            .py(px(4.5))
            .bg(transparent_black())
            .border_1()
            .border_color(transparent_black())
            .hover(|h| {
                h.bg(c(PAPER_DEBOSS))
                    .border_color(c(INK_RULE_LIGHT))
                    .text_color(c(INK_PRIMARY))
            })
            .on_click(on_click)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.5))
            .font_family(FONT_SERIF)
            .text_size(px(12.5))
            .text_color(c(INK_SECONDARY))
            .child(ui_icon(icon, 13., c(INK_SECONDARY)))
            .child(label)
            .into_any_element(),
    }
}

pub fn carved_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: SlipButtonKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    match kind {
        SlipButtonKind::SealPrimary => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .bg(c(CINNABAR))
            .border_1()
            .border_b_2()
            .border_color(c(CINNABAR_LACQUER))
            .p(px(2.))
            .hover(|h| h.bg(c(CINNABAR_HOVER)))
            .active(|a| a.mt(px(1.)).border_b_1())
            .on_click(on_click)
            .child(
                div()
                    .px(px(13.))
                    .py(px(3.5))
                    .border_1()
                    .border_color(hsla(0.03, 0.45, 0.94, 0.45))
                    .font_family(FONT_SERIF)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(PAPER_HIGHLIGHT))
                    .child(label),
            )
            .into_any_element(),
        SlipButtonKind::PaperSecondary => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .px(px(12.))
            .py(px(5.5))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_b_2()
            .border_color(c(INK_WOODBLOCK))
            .hover(|h| h.bg(c(PAPER_SPINE)))
            .active(|a| a.mt(px(1.)).border_b_1())
            .on_click(on_click)
            .font_family(FONT_SERIF)
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(INK_PRIMARY))
            .child(label)
            .into_any_element(),
        SlipButtonKind::GhostInk => div()
            .id(id)
            .cursor_pointer()
            .rounded(px(2.))
            .px(px(9.))
            .py(px(4.5))
            .bg(transparent_black())
            .border_1()
            .border_color(transparent_black())
            .hover(|h| {
                h.bg(c(PAPER_DEBOSS))
                    .border_color(c(INK_RULE_LIGHT))
                    .text_color(c(INK_PRIMARY))
            })
            .on_click(on_click)
            .font_family(FONT_SERIF)
            .text_size(px(12.5))
            .text_color(c(INK_SECONDARY))
            .child(label)
            .into_any_element(),
    }
}

pub fn letter_input(state: &Entity<InputState>, focused: bool) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div().px(px(2.)).py(px(2.)).child(
                Input::new(state)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false),
            ),
        )
        .child(
            div()
                .w_full()
                .h(if focused { px(2.) } else { px(1.) })
                .bg(if focused { c(CINNABAR) } else { c(INK_RULE) })
                .relative()
                .when(focused, |line| {
                    line.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(-2.))
                            .w(px(5.))
                            .h(px(5.))
                            .bg(c(CINNABAR)),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(0.))
                            .top(px(-2.))
                            .w(px(5.))
                            .h(px(5.))
                            .bg(c(CINNABAR)),
                    )
                }),
        )
}

pub fn letter_textarea(
    state: &Entity<TextareaState>,
    focused: bool,
    height_px: f32,
) -> impl IntoElement {
    let inner_h = (height_px - 12.0).max(80.0);
    div()
        .w_full()
        .h(px(height_px))
        .bg(c(PAPER_HIGHLIGHT))
        .border_y_1()
        .border_color(if focused { c(CINNABAR) } else { c(INK_RULE) })
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(
            // 左侧朱丝/淡墨竖界线（避免横格线与折行文字冲突）
            div().w(px(3.)).h_full().flex_shrink_0().bg(if focused {
                c(CINNABAR)
            } else {
                c(INK_RULE_LIGHT)
            }),
        )
        .child(
            div().flex_1().h_full().px(px(10.)).py(px(6.)).child(
                Textarea::new(state)
                    .appearance(false)
                    .bordered(false)
                    .h(px(inner_h)),
            ),
        )
}

pub fn ruled_row(
    title: &'static str,
    desc: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    div()
        .w_full()
        .py(px(3.5))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(1.5))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(INK_PRIMARY))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(c(INK_MUTED))
                        .child(desc),
                ),
        )
        .child(control)
}

pub fn field_block(
    label: &'static str,
    hint: &'static str,
    input: impl IntoElement,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.))
        .py(px(3.))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(INK_PRIMARY))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(c(INK_MUTED))
                        .child(hint),
                ),
        )
        .child(input)
}

pub fn ink_hairline() -> impl IntoElement {
    div().w_full().h(px(1.)).bg(c(INK_RULE_SOFT))
}

pub fn ledger_pair(key: &'static str, value: impl Into<SharedString>) -> impl IntoElement {
    div()
        .w_full()
        .py(px(4.5))
        .border_b_1()
        .border_color(c(INK_RULE_SOFT))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .overflow_hidden()
        .child(
            div()
                .flex_shrink_0()
                .font_family(FONT_SERIF)
                .text_size(px(12.5))
                .text_color(c(INK_SECONDARY))
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .text_ellipsis()
                .text_right()
                .font_family(FONT_MONO)
                .text_size(px(11.5))
                .text_color(c(INK_PRIMARY))
                .child(value.into()),
        )
}
