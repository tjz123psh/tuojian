//! 长截图与录屏共用的外置穿透边框（4px 乌丝朱砂）与非重叠控制笺停靠布局。

use crate::recording_capsule::{CAPSULE_H_COLLAPSED, CAPSULE_H_EXPANDED, CAPSULE_W};
use crate::theme::{
    CINNABAR, FONT_SERIF, INK_PRIMARY, INK_RULE_LIGHT, INK_WOODBLOCK, PAPER_HIGHLIGHT, PAPER_SPINE,
    c,
};
use crate::window_chrome::unique_window_id;
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::{Arc, Mutex};
use tuojian_core::Rect;

/// 录制边框厚度（严格置于选区外侧，绝不进入采集区域）。
pub const HIGHLIGHT_W: i32 = 4;
/// 控制笺与录制边框外缘之间的最小间距。
const PANEL_GAP: i32 = 12;
const SCREEN_PAD: i32 = 12;
const MICRO_H_W: u32 = 384;
const MICRO_H_H: u32 = 54;
const MICRO_V_W: u32 = 116;
const MICRO_V_H: u32 = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapsuleLayout {
    Full,
    MicroHorizontal,
    MicroVertical,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapsulePlacement {
    pub layout: CapsuleLayout,
    pub anchor: Anchor,
    /// CSS 顺序：(top, right, bottom, left)
    pub margin: (i32, i32, i32, i32),
    pub width: u32,
    pub height: u32,
    pub can_expand: bool,
    /// 用于单测验证不与采集区域相交的屏幕矩形。
    pub rect: Rect,
}

/// 生成 4 条严格位于 `rect` 外侧的录制边框条（角部外延对齐，无缺口、不侵入选区）。
pub fn edge_rects(rect: Rect, screen: (i32, i32), width: i32) -> Vec<Rect> {
    let rect = rect.normalized();
    let (sw, sh) = screen;
    if !rect.valid() || width <= 0 || sw <= 0 || sh <= 0 {
        return Vec::new();
    }
    let has_top = rect.y >= width;
    let has_bot = rect.y2() + width <= sh;
    let has_left = rect.x >= width;
    let has_right = rect.x2() + width <= sw;
    let ext_l = if has_left { width } else { 0 };
    let ext_r = if has_right { width } else { 0 };

    let mut edges = Vec::with_capacity(4);
    if has_top {
        edges.push(Rect::new(
            rect.x - ext_l,
            rect.y - width,
            rect.w + ext_l + ext_r,
            width,
        ));
    }
    if has_bot {
        edges.push(Rect::new(
            rect.x - ext_l,
            rect.y2(),
            rect.w + ext_l + ext_r,
            width,
        ));
    }
    if has_left {
        edges.push(Rect::new(rect.x - width, rect.y, width, rect.h));
    }
    if has_right {
        edges.push(Rect::new(rect.x2(), rect.y, width, rect.h));
    }
    edges.retain(|r| r.w > 0 && r.h > 0);
    edges
}

/// 选择严格落在采集区域外侧的控制笺停靠位置：右 → 左 → 下 → 上 → 紧凑横条 → 紧凑竖条 → 隐藏。
pub fn choose_capsule_placement(rect: Rect, screen: (i32, i32)) -> CapsulePlacement {
    let rect = rect.normalized();
    let (sw, sh) = screen;
    let clearance = HIGHLIGHT_W + PANEL_GAP;
    let fw = CAPSULE_W as i32;
    let fh = CAPSULE_H_COLLAPSED as i32;
    let fmax = CAPSULE_H_EXPANDED as i32;

    let rx = rect.x2() + clearance;
    if rx + fw <= sw {
        let can_expand = fmax <= sh - SCREEN_PAD * 2;
        let reserve_h = if can_expand { fmax } else { fh };
        let cy = rect.y + (rect.h - fh) / 2;
        let max_y = (sh - reserve_h - SCREEN_PAD).max(0);
        let y = cy.clamp(SCREEN_PAD.min(max_y), max_y);
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, rx),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(rx, y, fw, fh),
        };
    }

    let lx = rect.x - clearance - fw;
    if lx >= 0 {
        let can_expand = fmax <= sh - SCREEN_PAD * 2;
        let reserve_h = if can_expand { fmax } else { fh };
        let cy = rect.y + (rect.h - fh) / 2;
        let max_y = (sh - reserve_h - SCREEN_PAD).max(0);
        let y = cy.clamp(SCREEN_PAD.min(max_y), max_y);
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, lx),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(lx, y, fw, fh),
        };
    }

    let by = rect.y2() + clearance;
    if by + fh <= sh {
        let cx = rect.x + (rect.w - fw) / 2;
        let max_x = (sw - fw - SCREEN_PAD).max(0);
        let x = cx.clamp(SCREEN_PAD.min(max_x), max_x);
        let can_expand = by + fmax <= sh;
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (by, 0, 0, x),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(x, by, fw, fh),
        };
    }

    let ay = rect.y - clearance - fh;
    if ay >= 0 {
        let cx = rect.x + (rect.w - fw) / 2;
        let max_x = (sw - fw - SCREEN_PAD).max(0);
        let x = cx.clamp(SCREEN_PAD.min(max_x), max_x);
        let mb = (sh - (rect.y - clearance)).max(0);
        let can_expand = rect.y - clearance - fmax >= 0;
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::BOTTOM | Anchor::LEFT,
            margin: (0, 0, mb, x),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(x, ay, fw, fh),
        };
    }

    let mw = MICRO_H_W as i32;
    let mh = MICRO_H_H as i32;
    let mx = (rect.x + (rect.w - mw) / 2).clamp(0, (sw - mw).max(0));
    if rect.y2() + clearance + mh <= sh && mw <= sw {
        let y = rect.y2() + clearance;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroHorizontal,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, mx),
            width: MICRO_H_W,
            height: MICRO_H_H,
            can_expand: false,
            rect: Rect::new(mx, y, mw, mh),
        };
    }
    if rect.y - clearance - mh >= 0 && mw <= sw {
        let y = rect.y - clearance - mh;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroHorizontal,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, mx),
            width: MICRO_H_W,
            height: MICRO_H_H,
            can_expand: false,
            rect: Rect::new(mx, y, mw, mh),
        };
    }

    let vw = MICRO_V_W as i32;
    let vh = MICRO_V_H as i32;
    let vy = (rect.y + (rect.h - vh) / 2).clamp(0, (sh - vh).max(0));
    if rect.x2() + clearance + vw <= sw && vh <= sh {
        let x = rect.x2() + clearance;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroVertical,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (vy, 0, 0, x),
            width: MICRO_V_W,
            height: MICRO_V_H,
            can_expand: false,
            rect: Rect::new(x, vy, vw, vh),
        };
    }
    if rect.x - clearance - vw >= 0 && vh <= sh {
        let x = rect.x - clearance - vw;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroVertical,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (vy, 0, 0, x),
            width: MICRO_V_W,
            height: MICRO_V_H,
            can_expand: false,
            rect: Rect::new(x, vy, vw, vh),
        };
    }

    CapsulePlacement {
        layout: CapsuleLayout::Hidden,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: (0, 0, 0, 0),
        width: 1,
        height: 1,
        can_expand: false,
        rect: Rect::new(0, 0, 0, 0),
    }
}

#[derive(Default)]
pub struct OverlayHandles {
    closed: bool,
    windows: Vec<AnyWindowHandle>,
}

impl OverlayHandles {
    pub fn register_or_close(&mut self, handle: AnyWindowHandle, cx: &mut App) {
        if self.closed {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        } else {
            self.windows.push(handle);
        }
    }

    pub fn close_all(&mut self, cx: &mut App) {
        self.closed = true;
        for handle in self.windows.drain(..) {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        }
    }
}

struct HighlightStripView;

impl Render for HighlightStripView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(c(INK_WOODBLOCK))
            .p(px(1.))
            .child(div().size_full().bg(c(CINNABAR)))
    }
}

pub fn spawn_highlight_strips(
    rect: Rect,
    screen: (i32, i32),
    namespace: &'static str,
    handles: Arc<Mutex<OverlayHandles>>,
    cx: &mut App,
) {
    for edge in edge_rects(rect, screen, HIGHLIGHT_W) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(edge.w as f32), px(edge.h as f32)),
            ))),
            titlebar: None,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: namespace.to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::LEFT,
                exclusive_zone: Some(px(-1.)),
                exclusive_edge: None,
                margin: Some((px(edge.y as f32), px(0.), px(0.), px(edge.x as f32))),
                keyboard_interactivity: KeyboardInteractivity::None,
            }),
            is_resizable: false,
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some(unique_window_id("overlay-edge")),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: false,
            ..Default::default()
        };
        let handles_for_task = Arc::clone(&handles);
        let task = cx.open_window(options, |window, cx| {
            window.set_input_region(Some(&[]));
            cx.new(|_| HighlightStripView)
        });
        cx.spawn(async move |cx| {
            if let Ok(wh) = task.await {
                cx.update(|cx| {
                    handles_for_task
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .register_or_close(wh.into(), cx);
                });
            }
        })
        .detach();
    }
}

pub fn micro_btn(
    id: impl Into<ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(8.))
        .py(px(4.))
        .rounded(px(2.))
        .text_center()
        .border_1()
        .border_color(if primary {
            c(CINNABAR)
        } else {
            c(INK_RULE_LIGHT)
        })
        .bg(if primary {
            c(CINNABAR)
        } else {
            c(PAPER_HIGHLIGHT)
        })
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .text_color(if primary {
            c(PAPER_HIGHLIGHT)
        } else {
            c(INK_PRIMARY)
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|h| {
                    if primary {
                        h.opacity(0.9)
                    } else {
                        h.bg(c(PAPER_SPINE))
                    }
                })
                .on_click(on_click)
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::{Anchor, CapsuleLayout, HIGHLIGHT_W, choose_capsule_placement, edge_rects};
    use tuojian_core::Rect;

    #[test]
    fn highlight_edges_stay_strictly_outside_selection() {
        let sel = Rect::new(478, 268, 964, 543);
        let edges = edge_rects(sel, (1920, 1080), HIGHLIGHT_W);
        assert_eq!(edges.len(), 4);
        for edge in edges {
            assert!(!edge.intersects(&sel), "edge {edge} overlaps {sel}");
        }

        let corner = Rect::new(0, 0, 300, 200);
        let corner_edges = edge_rects(corner, (1920, 1080), HIGHLIGHT_W);
        assert_eq!(corner_edges.len(), 2);
        for edge in corner_edges {
            assert!(!edge.intersects(&corner));
        }

        let full = Rect::new(0, 0, 1920, 1080);
        assert!(edge_rects(full, (1920, 1080), HIGHLIGHT_W).is_empty());
    }

    #[test]
    fn capsule_placement_never_intersects_selection() {
        let centered = Rect::new(478, 268, 964, 543);
        let p = choose_capsule_placement(centered, (1920, 1080));
        assert_eq!(p.layout, CapsuleLayout::Full);
        assert!(p.can_expand);
        assert!(!p.rect.intersects(&centered));

        let wide_bottom_tight = Rect::new(80, 380, 1760, 660);
        let p_above = choose_capsule_placement(wide_bottom_tight, (1920, 1080));
        assert_eq!(p_above.layout, CapsuleLayout::Full);
        assert!(p_above.anchor.contains(Anchor::BOTTOM));
        assert!(!p_above.rect.intersects(&wide_bottom_tight));

        let tall_wide = Rect::new(100, 20, 1720, 960);
        let p_mh = choose_capsule_placement(tall_wide, (1920, 1080));
        assert_eq!(p_mh.layout, CapsuleLayout::MicroHorizontal);
        assert!(!p_mh.rect.intersects(&tall_wide));

        let full_h = Rect::new(150, 0, 1720, 1080);
        let p_mv = choose_capsule_placement(full_h, (1920, 1080));
        assert_eq!(p_mv.layout, CapsuleLayout::MicroVertical);
        assert!(!p_mv.rect.intersects(&full_h));

        let full = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            choose_capsule_placement(full, (1920, 1080)).layout,
            CapsuleLayout::Hidden
        );
    }
}
