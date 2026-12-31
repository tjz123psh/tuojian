//! Batch 2 · 冻结帧全屏区域截图与「古籍笺纸 · 乌丝栏」标注覆盖层。
//!
//! 架构要点：
//! - 使用标准无边框全屏 `xdg_toplevel`（不强绑 `layer-shell`，零毛玻璃）。
//! - 屏幕预览与最终 PNG/剪贴板导出共用 `annotate_render` 纯 Rust 渲染管线。
//! - 支持 13 种工具：选区、画笔、荧光笔、直线、箭头、方框（圆角/实心）、
//!   椭圆（实心）、序号印章、中文文字（接 fcitx5）、实色遮挡、马赛克、模糊、取色器。

use crate::annotate_model::{
    Annotation, AnnotationStyle, History, PALETTE, Tool, format_hex, snap_angle,
};
use crate::annotate_render::{render_crop_to_rgb8, render_to_gpui};
use crate::theme::{
    CINNABAR, CINNABAR_HOVER, CINNABAR_LACQUER, FONT_MONO, FONT_SERIF, INK_MUTED, INK_PRIMARY,
    INK_RULE_LIGHT, INK_SECONDARY, INK_WOODBLOCK, JADE, JADE_WASH, PAPER_HIGHLIGHT, PAPER_SLIP,
    PAPER_SPINE, SEAL_WASH, c, slip_shadows,
};
use crate::window_chrome::unique_window_id;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use vellum_core::geom::{HANDLE_ORDER, Handle};
use vellum_core::{Rect, Rgb8, io, platform, prefs};

const HANDLE_HIT_R: f64 = 10.0;
const MAG_RADIUS: isize = 5;
const MAG_CELL: f32 = 7.0;

#[derive(Clone, Copy)]
enum DragMode {
    None,
    Creating { start: (f32, f32) },
    MovingSel { start: (f32, f32), orig: Rect },
    ResizingSel { handle: Handle, orig: Rect },
    Drawing { start: (f32, f32) },
}

pub fn open_region(
    image_path: Option<PathBuf>,
    initial_selection: Option<Rect>,
    initial_tool: Option<crate::annotate_model::Tool>,
    long_shot_pick: bool,
    output: crate::runtime::OutputFlags,
    cx: &mut App,
) {
    let base = match image_path {
        Some(path) => match Rgb8::load(&path) {
            Ok(rgb) => rgb,
            Err(err) => {
                io::notify("Vellum 截图失败", &format!("打开底图失败：{err}"), "normal");
                crate::runtime::set_exit_cancelled();
                cx.quit();
                return;
            }
        },
        None => match platform::active_capture_backend().capture_full() {
            Ok(rgb) => rgb,
            Err(err) => {
                io::notify("Vellum 截图失败", &err.to_string(), "normal");
                crate::runtime::set_exit_cancelled();
                cx.quit();
                return;
            }
        },
    };

    let w = base.width as f32;
    let h = base.height as f32;
    let app_id = unique_window_id("region");
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(w), px(h)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Fullscreen(bounds)),
        titlebar: None,
        kind: WindowKind::Normal,
        is_resizable: false,
        window_decorations: Some(WindowDecorations::Server),
        app_id: Some(app_id),
        window_background: WindowBackgroundAppearance::Opaque,
        focus: true,
        ..Default::default()
    };

    let base = Arc::new(base);
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            RegionView::new(
                base,
                initial_selection,
                initial_tool,
                long_shot_pick,
                output,
                window,
                cx,
            )
        })
    })
    .detach();
}

struct RegionView {
    base: Arc<Rgb8>,
    rendered_tex: Arc<RenderImage>,
    selection: Option<Rect>,
    long_shot_pick: bool,
    output: crate::runtime::OutputFlags,
    tool: Tool,
    style: AnnotationStyle,
    history: History,
    draft: Option<Annotation>,
    drag: DragMode,
    cursor_pos: Option<(f32, f32)>,
    focus_handle: FocusHandle,

    // 内联文字标注输入（支持 fcitx5）
    text_editor: Entity<InputState>,
    text_anchor: Option<(f32, f32)>,
    text_pending_focus: bool,

    // 底部提示签
    toast: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl RegionView {
    fn new(
        base: Arc<Rgb8>,
        initial_selection: Option<Rect>,
        initial_tool: Option<Tool>,
        long_shot_pick: bool,
        output: crate::runtime::OutputFlags,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rendered_tex = render_to_gpui(&base, &[], None);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let text_editor = cx
            .new(|cx| InputState::new(window, cx).placeholder("输入标注文字，回车落字，Esc 取消"));
        let sub = cx.subscribe_in(&text_editor, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_text(window, cx);
            }
        });

        let selection = initial_selection
            .map(|r| {
                r.normalized()
                    .clamp_to(base.width as i32, base.height as i32)
            })
            .filter(Rect::valid);

        Self {
            base,
            rendered_tex,
            selection,
            long_shot_pick,
            output,
            tool: initial_tool.unwrap_or(Tool::Select),
            style: AnnotationStyle::default(),
            history: History::new(),
            draft: None,
            drag: DragMode::None,
            cursor_pos: None,
            focus_handle,
            text_editor,
            text_anchor: None,
            text_pending_focus: false,
            toast: None,
            _subs: vec![sub],
        }
    }

    fn img_size(&self) -> (i32, i32) {
        (self.base.width as i32, self.base.height as i32)
    }

    fn rebuild_tex(&mut self) {
        self.rendered_tex = render_to_gpui(&self.base, self.history.items(), self.draft.as_ref());
    }

    fn hit_handle(&self, pos: (f32, f32)) -> Option<Handle> {
        let sel = self.selection?;
        for (h, hx, hy) in sel.handle_positions() {
            if (pos.0 as f64 - hx).abs() <= HANDLE_HIT_R
                && (pos.1 as f64 - hy).abs() <= HANDLE_HIT_R
            {
                return Some(h);
            }
        }
        None
    }

    fn commit_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pos) = self.text_anchor.take() else {
            return;
        };
        let value = self.text_editor.read(cx).value().trim().to_string();
        self.text_editor
            .update(cx, |s, cx| s.set_value("", window, cx));
        if !value.is_empty() {
            self.history.push(Annotation::Text {
                pos,
                text: value,
                color: self.style.color,
                font_size: self.style.font_size,
            });
            self.rebuild_tex();
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn cancel_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_anchor = None;
        self.text_editor
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn pick_color(&mut self, pos: (f32, f32)) {
        let x =
            (pos.0.floor() as isize).clamp(0, self.base.width.saturating_sub(1) as isize) as usize;
        let y =
            (pos.1.floor() as isize).clamp(0, self.base.height.saturating_sub(1) as isize) as usize;
        let [r, g, b] = self.base.pixel(x, y);
        self.style.color = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
        let hex = format_hex(r, g, b);
        match io::copy_text(&hex) {
            Ok(()) => self.toast = Some(format!("已取色并复制 {hex}").into()),
            Err(_) => self.toast = Some(format!("已取色 {hex}").into()),
        }
    }

    fn export_selection(&self) -> Option<Rgb8> {
        let sel = self.selection?;
        if !sel.valid() {
            return None;
        }
        Some(render_crop_to_rgb8(&self.base, sel, self.history.items()))
    }

    fn action_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = self.export_selection() else {
            self.toast = Some("请先框选区域".into());
            cx.notify();
            return;
        };
        let p = prefs::load();
        let mut msgs = Vec::new();
        let do_save = self.output.should_save(p.save);
        let do_copy = self.output.should_copy(p.copy);
        if do_save {
            match io::save_image(&crop, "vellum") {
                Ok(path) => {
                    msgs.push(format!(
                        "已保存 {}",
                        path.file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ));
                }
                Err(err) => {
                    self.toast = Some(format!("保存失败：{err}").into());
                    cx.notify();
                    return;
                }
            }
        }
        if do_copy {
            match io::copy_image(&crop) {
                Ok(()) => msgs.push("已复制".into()),
                Err(err) => {
                    self.toast = Some(format!("复制失败：{err}").into());
                    cx.notify();
                    return;
                }
            }
        }
        if p.always_preview || (!do_save && !do_copy) {
            crate::preview::open_preview_image_with_notice(
                Arc::new(crop),
                "区域截图".into(),
                None,
                Some(window.window_handle()),
                cx,
            );
        } else {
            if !msgs.is_empty() {
                io::notify("Vellum 截图完成", &msgs.join(" · "), "low");
            }
            window.remove_window();
        }
    }

    fn action_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = self.export_selection() else {
            self.toast = Some("请先框选区域".into());
            cx.notify();
            return;
        };
        match io::copy_image(&crop) {
            Ok(()) => {
                io::notify(
                    "Vellum 已复制",
                    &format!("{}×{}", crop.width, crop.height),
                    "low",
                );
                window.remove_window();
            }
            Err(err) => {
                self.toast = Some(format!("复制失败：{err}").into());
                cx.notify();
            }
        }
    }

    fn action_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = self.export_selection() else {
            return;
        };
        crate::pin::open_pin_image_handoff(Arc::new(crop), Some(window.window_handle()), cx);
    }

    fn action_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = self.export_selection() else {
            return;
        };
        crate::result::open_result_for_image_handoff(
            Arc::new(crop),
            Some(window.window_handle()),
            cx,
        );
    }

    fn action_longshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.selection.filter(Rect::valid) else {
            self.toast = Some("请先框选长截图区域".into());
            cx.notify();
            return;
        };
        crate::longshot::open_longshot(sel, self.output, Some(window.window_handle()), cx);
    }

    fn on_pointer_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text_anchor.is_some() {
            self.commit_text(window, cx);
            return;
        }
        let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
        self.cursor_pos = Some(pos);
        self.toast = None;

        if self.tool == Tool::Eyedropper {
            self.pick_color(pos);
            cx.notify();
            return;
        }
        if self.tool == Tool::Step {
            if let Some(sel) = self.selection
                && sel.contains(pos.0 as f64, pos.1 as f64)
            {
                let num = self.history.next_step;
                self.history.push(Annotation::Step {
                    center: pos,
                    number: num,
                    color: self.style.color,
                    radius: (12.0 + self.style.stroke_width * 0.6).clamp(13.0, 22.0),
                });
                self.rebuild_tex();
                cx.notify();
            }
            return;
        }
        if self.tool == Tool::Text {
            if let Some(sel) = self.selection
                && sel.contains(pos.0 as f64, pos.1 as f64)
            {
                self.text_anchor = Some(pos);
                self.text_pending_focus = true;
                cx.notify();
            }
            return;
        }

        if self.tool == Tool::Select {
            if let Some(handle) = self.hit_handle(pos)
                && let Some(orig) = self.selection
            {
                self.drag = DragMode::ResizingSel { handle, orig };
            } else if let Some(orig) = self.selection
                && orig.contains(pos.0 as f64, pos.1 as f64)
            {
                self.drag = DragMode::MovingSel { start: pos, orig };
            } else {
                self.drag = DragMode::Creating { start: pos };
                self.selection = Some(Rect::new(pos.0 as i32, pos.1 as i32, 0, 0));
            }
            cx.notify();
            return;
        }

        // 其余绘制工具：要求有选区（若无选区自动退化为框选）
        if self.selection.is_none() {
            self.drag = DragMode::Creating { start: pos };
            self.selection = Some(Rect::new(pos.0 as i32, pos.1 as i32, 0, 0));
        } else {
            self.drag = DragMode::Drawing { start: pos };
            self.draft = self.make_initial_draft(pos);
            self.rebuild_tex();
        }
        cx.notify();
    }

    fn on_pointer_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
        self.cursor_pos = Some(pos);
        let (sw, sh) = self.img_size();
        let shift = ev.modifiers.shift;

        match self.drag {
            DragMode::None => {
                if self.selection.is_none() || self.tool == Tool::Eyedropper {
                    cx.notify();
                }
            }
            DragMode::Creating { start } => {
                let mut dx = (pos.0 - start.0).round() as i32;
                let mut dy = (pos.1 - start.1).round() as i32;
                if shift {
                    let s = dx.abs().max(dy.abs());
                    dx = if pos.0 >= start.0 { s } else { -s };
                    dy = if pos.1 >= start.1 { s } else { -s };
                }
                let r = Rect::new(start.0.round() as i32, start.1.round() as i32, dx, dy)
                    .normalized()
                    .clamp_to(sw, sh);
                self.selection = Some(r);
                cx.notify();
            }
            DragMode::MovingSel { start, orig } => {
                let dx = (pos.0 - start.0).round() as i32;
                let dy = (pos.1 - start.1).round() as i32;
                let nx = (orig.x + dx).clamp(0, (sw - orig.w).max(0));
                let ny = (orig.y + dy).clamp(0, (sh - orig.h).max(0));
                self.selection = Some(Rect::new(nx, ny, orig.w, orig.h));
                cx.notify();
            }
            DragMode::ResizingSel { handle, orig } => {
                let mut x1 = orig.x;
                let mut y1 = orig.y;
                let mut x2 = orig.x2();
                let mut y2 = orig.y2();
                let px_i = (pos.0.round() as i32).clamp(0, sw);
                let py_i = (pos.1.round() as i32).clamp(0, sh);
                match handle {
                    Handle::Nw => {
                        x1 = px_i;
                        y1 = py_i;
                    }
                    Handle::N => y1 = py_i,
                    Handle::Ne => {
                        x2 = px_i;
                        y1 = py_i;
                    }
                    Handle::E => x2 = px_i,
                    Handle::Se => {
                        x2 = px_i;
                        y2 = py_i;
                    }
                    Handle::S => y2 = py_i,
                    Handle::Sw => {
                        x1 = px_i;
                        y2 = py_i;
                    }
                    Handle::W => x1 = px_i,
                }
                let r = Rect::new(x1, y1, x2 - x1, y2 - y1)
                    .normalized()
                    .clamp_to(sw, sh);
                self.selection = Some(r);
                cx.notify();
            }
            DragMode::Drawing { start } => {
                let end = if shift && matches!(self.tool, Tool::Line | Tool::Arrow) {
                    snap_angle(start, pos)
                } else {
                    pos
                };
                self.update_draft(start, end);
                self.rebuild_tex();
                cx.notify();
            }
        }
    }

    fn on_pointer_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag {
            DragMode::Creating { .. } => {
                if self.selection.is_some_and(|r| r.w < 4 || r.h < 4) {
                    self.selection = None;
                } else if self.long_shot_pick
                    && let Some(sel) = self.selection.filter(Rect::valid)
                {
                    self.drag = DragMode::None;
                    crate::longshot::open_longshot(
                        sel,
                        self.output,
                        Some(window.window_handle()),
                        cx,
                    );
                    return;
                }
            }
            DragMode::Drawing { .. } => {
                if let Some(item) = self.draft.take() {
                    self.history.push(item);
                    self.rebuild_tex();
                }
            }
            _ => {}
        }
        self.drag = DragMode::None;
        cx.notify();
    }

    fn make_initial_draft(&self, start: (f32, f32)) -> Option<Annotation> {
        let s = self.style;
        let zero = Rect::new(start.0 as i32, start.1 as i32, 0, 0);
        Some(match self.tool {
            Tool::Pen => Annotation::Pen {
                points: vec![start],
                color: s.color,
                width: s.stroke_width,
            },
            Tool::Highlighter => Annotation::Highlighter {
                points: vec![start],
                color: s.color,
                width: s.stroke_width,
            },
            Tool::Line => Annotation::Line {
                start,
                end: start,
                color: s.color,
                width: s.stroke_width,
            },
            Tool::Arrow => Annotation::Arrow {
                start,
                end: start,
                color: s.color,
                width: s.stroke_width,
            },
            Tool::Rect => Annotation::Rect {
                rect: zero,
                color: s.color,
                width: s.stroke_width,
                filled: s.filled,
                rounded: s.rounded,
            },
            Tool::Ellipse => Annotation::Ellipse {
                rect: zero,
                color: s.color,
                width: s.stroke_width,
                filled: s.filled,
            },
            Tool::Opaque => Annotation::Opaque {
                rect: zero,
                color: s.color,
            },
            Tool::Mosaic => Annotation::Mosaic {
                rect: zero,
                block: (6 + (s.stroke_width as usize)).clamp(8, 28),
            },
            Tool::Blur => Annotation::Blur {
                rect: zero,
                radius: (4 + (s.stroke_width as usize / 2)).clamp(4, 18),
            },
            Tool::Select | Tool::Step | Tool::Text | Tool::Eyedropper => return None,
        })
    }

    fn update_draft(&mut self, start: (f32, f32), end: (f32, f32)) {
        let r = Rect::new(
            start.0.round() as i32,
            start.1.round() as i32,
            (end.0 - start.0).round() as i32,
            (end.1 - start.1).round() as i32,
        )
        .normalized();
        if let Some(d) = &mut self.draft {
            match d {
                Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                    if points
                        .last()
                        .is_none_or(|p| (p.0 - end.0).hypot(p.1 - end.1) >= 2.0)
                    {
                        points.push(end);
                    }
                }
                Annotation::Line { end: e, .. } | Annotation::Arrow { end: e, .. } => *e = end,
                Annotation::Rect { rect, .. }
                | Annotation::Ellipse { rect, .. }
                | Annotation::Opaque { rect, .. }
                | Annotation::Mosaic { rect, .. }
                | Annotation::Blur { rect, .. } => *rect = r,
                Annotation::Step { .. } | Annotation::Text { .. } => {}
            }
        }
    }

    fn render_dim_veil(&self, sel: Option<Rect>) -> impl IntoElement {
        let (sw, sh) = self.img_size();
        let veil = hsla(0.08, 0.14, 0.09, 0.56);
        let Some(r) = sel.filter(Rect::valid) else {
            return div().absolute().inset_0().bg(veil).into_any_element();
        };
        let rx2 = r.x2().min(sw);
        let ry2 = r.y2().min(sh);
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(sw as f32))
                    .h(px(r.y as f32))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(ry2 as f32))
                    .w(px(sw as f32))
                    .h(px((sh - ry2).max(0) as f32))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(r.y as f32))
                    .w(px(r.x as f32))
                    .h(px(r.h as f32))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx2 as f32))
                    .top(px(r.y as f32))
                    .w(px((sw - rx2).max(0) as f32))
                    .h(px(r.h as f32))
                    .bg(veil),
            )
            .into_any_element()
    }

    fn render_selection_frame(&self, sel: Rect) -> impl IntoElement {
        let (_, sh) = self.img_size();
        let toolbar_above = (sel.y2() as f32 + 10.0 + 92.0) >= sh as f32 && sel.y as f32 >= 98.0;
        let (badge_left, badge_top) = if sel.y >= 32 && !toolbar_above {
            (sel.x as f32, (sel.y - 28) as f32)
        } else {
            ((sel.x + 8) as f32, (sel.y + 8) as f32)
        };
        div()
            .absolute()
            .inset_0()
            // 外墨底衬 + 内朱砂细线，兼顾深浅背景
            .child(
                div()
                    .absolute()
                    .left(px(sel.x as f32 - 2.))
                    .top(px(sel.y as f32 - 2.))
                    .w(px(sel.w as f32 + 4.))
                    .h(px(sel.h as f32 + 4.))
                    .border_1()
                    .border_color(hsla(0.08, 0.25, 0.08, 0.72)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(sel.x as f32 - 1.))
                    .top(px(sel.y as f32 - 1.))
                    .w(px(sel.w as f32 + 2.))
                    .h(px(sel.h as f32 + 2.))
                    .border_2()
                    .border_color(c(CINNABAR)),
            )
            // 尺寸角标（宣纸小签）
            .child(
                div()
                    .absolute()
                    .left(px(badge_left))
                    .top(px(badge_top))
                    .px(px(8.))
                    .py(px(2.5))
                    .rounded(px(2.))
                    .bg(c(PAPER_SLIP))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .font_family(FONT_MONO)
                    .text_size(px(11.5))
                    .text_color(c(INK_PRIMARY))
                    .child(format!("{}×{} · ({}, {})", sel.w, sel.h, sel.x, sel.y)),
            )
            // 8 个方形印章控制点
            .when(self.tool == Tool::Select, |layer| {
                let handles = sel.handle_positions();
                layer.children(HANDLE_ORDER.into_iter().filter_map(move |target| {
                    let (_, hx, hy) = handles.into_iter().find(|(h, _, _)| *h == target)?;
                    Some(
                        div()
                            .absolute()
                            .left(px(hx as f32 - 5.))
                            .top(px(hy as f32 - 5.))
                            .w(px(10.))
                            .h(px(10.))
                            .rounded(px(1.))
                            .bg(c(PAPER_HIGHLIGHT))
                            .border_2()
                            .border_color(c(INK_WOODBLOCK)),
                    )
                }))
            })
    }

    fn render_magnifier(&self, pos: (f32, f32)) -> impl IntoElement {
        let (sw, sh) = self.img_size();
        let grid_dim = (MAG_RADIUS * 2 + 1) as usize;
        let box_w = grid_dim as f32 * MAG_CELL;
        let mx = if pos.0 + 24.0 + box_w + 18.0 < sw as f32 {
            pos.0 + 22.0
        } else {
            (pos.0 - box_w - 30.0).max(8.0)
        };
        let my = if pos.1 + 24.0 + box_w + 48.0 < sh as f32 {
            pos.1 + 22.0
        } else {
            (pos.1 - box_w - 60.0).max(8.0)
        };

        let px_i = (pos.0.floor() as isize).clamp(0, sw.max(1) as isize - 1);
        let py_i = (pos.1.floor() as isize).clamp(0, sh.max(1) as isize - 1);
        let [cr, cg, cb] = self.base.pixel(px_i as usize, py_i as usize);
        let hex = format_hex(cr, cg, cb);

        div()
            .absolute()
            .left(px(mx))
            .top(px(my))
            .rounded(px(2.))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_color(c(INK_WOODBLOCK))
            .shadow(slip_shadows())
            .p(px(3.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .w(px(box_w))
                    .h(px(box_w))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .flex()
                    .flex_col()
                    .children((-MAG_RADIUS..=MAG_RADIUS).map(|dy| {
                        div()
                            .flex()
                            .flex_row()
                            .children((-MAG_RADIUS..=MAG_RADIUS).map(|dx| {
                                let sx = (px_i + dx).clamp(0, sw.max(1) as isize - 1) as usize;
                                let sy = (py_i + dy).clamp(0, sh.max(1) as isize - 1) as usize;
                                let [r, g, b] = self.base.pixel(sx, sy);
                                let col_u32 = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                                let is_center = dx == 0 && dy == 0;
                                div()
                                    .w(px(MAG_CELL))
                                    .h(px(MAG_CELL))
                                    .bg(c(col_u32))
                                    .when(is_center, |cell| {
                                        cell.border_1().border_color(c(CINNABAR))
                                    })
                            }))
                    })),
            )
            .child(
                div()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .w(px(10.))
                                    .h(px(10.))
                                    .border_1()
                                    .border_color(c(INK_WOODBLOCK))
                                    .bg(rgb(((cr as u32) << 16) | ((cg as u32) << 8) | cb as u32)),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .text_color(c(INK_PRIMARY))
                                    .child(hex),
                            ),
                    ),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .text_color(c(INK_MUTED))
                    .child(format!("{px_i}, {py_i}")),
            )
    }

    fn render_toolbar(&self, sel: Rect, cx: &mut Context<Self>) -> impl IntoElement {
        let (sw, sh) = self.img_size();
        let right_inset = (sw as f32 - sel.x2() as f32)
            .max(12.0)
            .min((sw as f32 - 910.0).max(12.0));
        let attr_right_inset = (sw as f32 - sel.x2() as f32)
            .max(12.0)
            .min((sw as f32 - 520.0).max(12.0));
        let has_attr_bar = self.tool.shows_color()
            || self.tool.shows_stroke()
            || self.tool.shows_strength()
            || self.tool == Tool::Step;
        let below_y = sel.y2() as f32 + 10.0;
        let (bar_y, attr_y) = if below_y + 92.0 < sh as f32 {
            (below_y, below_y + 44.0)
        } else if sel.y as f32 >= 98.0 {
            (sel.y as f32 - 48.0, sel.y as f32 - 90.0)
        } else {
            ((sh as f32 - 98.0).max(12.0), (sh as f32 - 54.0).max(56.0))
        };

        let main_bar = div()
            .id("region-toolbar")
            .rounded(px(2.))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_color(c(INK_WOODBLOCK))
            .shadow(slip_shadows())
            .p(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .border_1()
                    .border_color(c(INK_RULE_LIGHT))
                    .px(px(6.))
                    .py(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .children(Tool::ALL.into_iter().map(|tool| {
                        let active = self.tool == tool;
                        div()
                            .id(("rt", tool as usize))
                            .cursor_pointer()
                            .px(px(7.))
                            .py(px(4.))
                            .rounded(px(1.5))
                            .border_b_2()
                            .border_color(if active {
                                c(CINNABAR)
                            } else {
                                transparent_black()
                            })
                            .bg(if active {
                                c(SEAL_WASH)
                            } else {
                                transparent_black()
                            })
                            .hover(|h| if active { h } else { h.bg(c(PAPER_SPINE)) })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.text_anchor.is_some() {
                                    this.commit_text(window, cx);
                                }
                                this.tool = tool;
                                cx.notify();
                            }))
                            .font_family(FONT_SERIF)
                            .text_size(px(12.))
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
                            .child(tool.label())
                    }))
                    .child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(c(INK_RULE_LIGHT)))
                    .child(tb_action(
                        "rt-undo",
                        "撤销",
                        self.history.can_undo(),
                        cx.listener(|this, _, _, cx| {
                            if this.history.undo() {
                                this.rebuild_tex();
                                cx.notify();
                            }
                        }),
                    ))
                    .child(tb_action(
                        "rt-redo",
                        "重做",
                        self.history.can_redo(),
                        cx.listener(|this, _, _, cx| {
                            if this.history.redo() {
                                this.rebuild_tex();
                                cx.notify();
                            }
                        }),
                    ))
                    .child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(c(INK_RULE_LIGHT)))
                    .child(tb_action(
                        "rt-longshot",
                        "长图",
                        true,
                        cx.listener(|this, _, window, cx| this.action_longshot(window, cx)),
                    ))
                    .child(tb_action(
                        "rt-ocr",
                        "识字",
                        true,
                        cx.listener(|this, _, window, cx| this.action_ocr(window, cx)),
                    ))
                    .child(tb_action(
                        "rt-pin",
                        "钉图",
                        true,
                        cx.listener(|this, _, window, cx| this.action_pin(window, cx)),
                    ))
                    .child(tb_action(
                        "rt-copy",
                        "复制",
                        true,
                        cx.listener(|this, _, window, cx| this.action_copy(window, cx)),
                    ))
                    .child(
                        div()
                            .id("rt-save")
                            .cursor_pointer()
                            .ml(px(3.))
                            .px(px(11.))
                            .py(px(4.))
                            .rounded(px(1.5))
                            .bg(c(CINNABAR))
                            .border_1()
                            .border_b_2()
                            .border_color(c(CINNABAR_LACQUER))
                            .hover(|h| h.bg(c(CINNABAR_HOVER)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.action_save(window, cx)),
                            )
                            .font_family(FONT_SERIF)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(PAPER_HIGHLIGHT))
                            .child("落盘"),
                    )
                    .child(tb_action("rt-cancel", "×", true, |_, window, _| {
                        crate::runtime::set_exit_cancelled();
                        window.remove_window();
                    })),
            );

        let attr_bar = if has_attr_bar {
            Some(
                div()
                    .id("region-attrbar")
                    .rounded(px(2.))
                    .bg(c(PAPER_SLIP))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .shadow(slip_shadows())
                    .p(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .border_1()
                            .border_color(c(INK_RULE_LIGHT))
                            .px(px(10.))
                            .py(px(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .when(self.tool.shows_color(), |bar| {
                                bar.child(div().flex().items_center().gap(px(4.)).children(
                                    PALETTE.into_iter().map(|(hex, _)| {
                                        let active = self.style.color == hex;
                                        div()
                                            .id(("pal", hex as usize))
                                            .cursor_pointer()
                                            .w(px(18.))
                                            .h(px(18.))
                                            .rounded(px(2.))
                                            .p(px(1.5))
                                            .border_1()
                                            .border_color(if active {
                                                c(INK_WOODBLOCK)
                                            } else {
                                                c(INK_RULE_LIGHT)
                                            })
                                            .bg(if active {
                                                c(PAPER_HIGHLIGHT)
                                            } else {
                                                transparent_black()
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.style.color = hex;
                                                cx.notify();
                                            }))
                                            .child(div().size_full().rounded(px(1.)).bg(c(hex)))
                                    }),
                                ))
                            })
                            .when(
                                self.tool.shows_stroke()
                                    || self.tool.shows_strength()
                                    || self.tool == Tool::Text,
                                |bar| {
                                    let is_text = self.tool == Tool::Text;
                                    let is_mosaic = self.tool == Tool::Mosaic;
                                    let is_blur = self.tool == Tool::Blur;
                                    let val_label = if is_text {
                                        format!("字号 {:.0}", self.style.font_size)
                                    } else if is_mosaic {
                                        format!(
                                            "块大小 {}",
                                            (6 + (self.style.stroke_width as usize)).clamp(8, 28)
                                        )
                                    } else if is_blur {
                                        format!(
                                            "半径 {}",
                                            (4 + (self.style.stroke_width as usize / 2))
                                                .clamp(4, 18)
                                        )
                                    } else {
                                        format!("粗细 {:.0}", self.style.stroke_width)
                                    };
                                    bar.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(tb_action(
                                                "sz-minus",
                                                "−",
                                                true,
                                                cx.listener(move |this, _, _, cx| {
                                                    if is_text {
                                                        this.style.font_size =
                                                            (this.style.font_size - 2.0).max(14.0);
                                                    } else {
                                                        this.style.stroke_width =
                                                            (this.style.stroke_width - 1.0)
                                                                .max(1.0);
                                                    }
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(11.5))
                                                    .text_color(c(INK_PRIMARY))
                                                    .child(val_label),
                                            )
                                            .child(tb_action(
                                                "sz-plus",
                                                "+",
                                                true,
                                                cx.listener(move |this, _, _, cx| {
                                                    if is_text {
                                                        this.style.font_size =
                                                            (this.style.font_size + 2.0).min(72.0);
                                                    } else {
                                                        this.style.stroke_width =
                                                            (this.style.stroke_width + 1.0)
                                                                .min(24.0);
                                                    }
                                                    cx.notify();
                                                }),
                                            )),
                                    )
                                },
                            )
                            .when(self.tool.shows_shape_options(), |bar| {
                                bar.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(toggle_chip(
                                            "opt-fill",
                                            if self.style.filled {
                                                "实心"
                                            } else {
                                                "空心"
                                            },
                                            self.style.filled,
                                            cx.listener(|this, _, _, cx| {
                                                this.style.filled = !this.style.filled;
                                                cx.notify();
                                            }),
                                        ))
                                        .when(self.tool == Tool::Rect, |b| {
                                            b.child(toggle_chip(
                                                "opt-round",
                                                if self.style.rounded {
                                                    "圆角"
                                                } else {
                                                    "直角"
                                                },
                                                self.style.rounded,
                                                cx.listener(|this, _, _, cx| {
                                                    this.style.rounded = !this.style.rounded;
                                                    cx.notify();
                                                }),
                                            ))
                                        }),
                                )
                            })
                            .when(self.tool == Tool::Step, |bar| {
                                bar.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(11.5))
                                                .text_color(c(INK_SECONDARY))
                                                .child(format!(
                                                    "下枚序号：{}",
                                                    self.history.next_step
                                                )),
                                        )
                                        .child(tb_action(
                                            "step-reset",
                                            "归壹",
                                            true,
                                            cx.listener(|this, _, _, cx| {
                                                this.history.reset_step();
                                                cx.notify();
                                            }),
                                        )),
                                )
                            }),
                    ),
            )
        } else {
            None
        };

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .right(px(right_inset))
                    .top(px(bar_y))
                    .flex()
                    .justify_end()
                    .child(main_bar),
            )
            .when_some(attr_bar, |l, b| {
                l.child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .right(px(attr_right_inset))
                        .top(px(attr_y))
                        .flex()
                        .justify_end()
                        .child(b),
                )
            })
    }
}

impl Render for RegionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.text_pending_focus {
            self.text_pending_focus = false;
            let fh = self.text_editor.read(cx).focus_handle(cx);
            fh.focus(window, cx);
        }

        let show_mag = (self.selection.is_none() || self.tool == Tool::Eyedropper)
            && !matches!(self.drag, DragMode::Drawing { .. });

        let (sw, sh) = self.img_size();

        div()
            .id("region-overlay")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(c(0x1C1814))
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev, window, cx| this.on_pointer_down(ev, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    if this.text_anchor.is_some() {
                        this.cancel_text(window, cx);
                    } else {
                        crate::runtime::set_exit_cancelled();
                        window.remove_window();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev, _, cx| this.on_pointer_move(ev, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.on_pointer_up(window, cx)),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = ev.keystroke.key.as_str();
                let ctrl = ev.keystroke.modifiers.control;
                let shift = ev.keystroke.modifiers.shift;
                if this.text_anchor.is_some() {
                    if k == "escape" {
                        this.cancel_text(window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                match k {
                    "escape" => {
                        crate::runtime::set_exit_cancelled();
                        window.remove_window();
                        cx.stop_propagation();
                    }
                    "enter" => this.action_save(window, cx),
                    "z" if ctrl && shift => {
                        if this.history.redo() {
                            this.rebuild_tex();
                            cx.notify();
                        }
                    }
                    "z" if ctrl => {
                        if this.history.undo() {
                            this.rebuild_tex();
                            cx.notify();
                        }
                    }
                    "y" if ctrl => {
                        if this.history.redo() {
                            this.rebuild_tex();
                            cx.notify();
                        }
                    }
                    "c" if ctrl => this.action_copy(window, cx),
                    "s" if ctrl => this.action_save(window, cx),
                    "1" => {
                        this.tool = Tool::Select;
                        cx.notify();
                    }
                    "2" => {
                        this.tool = Tool::Pen;
                        cx.notify();
                    }
                    "3" => {
                        this.tool = Tool::Highlighter;
                        cx.notify();
                    }
                    "4" => {
                        this.tool = Tool::Arrow;
                        cx.notify();
                    }
                    "5" => {
                        this.tool = Tool::Rect;
                        cx.notify();
                    }
                    "6" => {
                        this.tool = Tool::Step;
                        cx.notify();
                    }
                    "7" => {
                        this.tool = Tool::Text;
                        cx.notify();
                    }
                    "8" => {
                        this.tool = Tool::Opaque;
                        cx.notify();
                    }
                    "9" => {
                        this.tool = Tool::Mosaic;
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            // 冻结底图 + 全部纯 Rust 合成标注（与 PNG 导出 100% 逐像素一致）
            .child(
                img(self.rendered_tex.clone())
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(sw as f32))
                    .h(px(sh as f32)),
            )
            // 暖墨暗纱遮罩
            .child(self.render_dim_veil(self.selection))
            // 选区框 + 尺寸签 + 控制点
            .when_some(self.selection.filter(Rect::valid), |root, sel| {
                root.child(self.render_selection_frame(sel))
            })
            // 内联文字输入框（fcitx5 兼容）
            .when_some(self.text_anchor, |root, (tx, ty)| {
                root.child(
                    div()
                        .id("text-inline-box")
                        .absolute()
                        .left(px(tx.clamp(12., (sw as f32 - 280.).max(12.))))
                        .top(px(ty.clamp(12., (sh as f32 - 56.).max(12.))))
                        .w(px(260.))
                        .rounded(px(2.))
                        .bg(c(PAPER_SLIP))
                        .border_1()
                        .border_color(c(CINNABAR))
                        .shadow(slip_shadows())
                        .px(px(6.))
                        .py(px(3.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(&self.text_editor)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false),
                        ),
                )
            })
            // 工具条（选区有效后显现）
            .when_some(
                self.selection.filter(|r| r.w >= 4 && r.h >= 4),
                |root, sel| root.child(self.render_toolbar(sel, cx)),
            )
            // 未选区时的操作提示签
            .when(self.selection.is_none(), |root| {
                root.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(24.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .rounded(px(2.))
                                .bg(c(PAPER_SLIP))
                                .border_1()
                                .border_color(c(INK_WOODBLOCK))
                                .shadow(slip_shadows())
                                .px(px(14.))
                                .py(px(6.))
                                .font_family(FONT_SERIF)
                                .text_size(px(13.))
                                .text_color(c(INK_PRIMARY))
                                .child(if self.long_shot_pick {
                                    "拖曳框选长截图区域 · 松手即开始摄录 · 右键或 Esc 取消"
                                } else {
                                    "拖曳框选区域 · 右键或 Esc 取消"
                                }),
                        ),
                )
            })
            // 实时放大镜
            .when(show_mag, |root| {
                if let Some(pos) = self.cursor_pos {
                    root.child(self.render_magnifier(pos))
                } else {
                    root
                }
            })
            // 提示签
            .when_some(self.toast.clone(), |root, msg| {
                root.child(
                    div()
                        .absolute()
                        .top(px(20.))
                        .right(px(24.))
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(px(2.))
                        .bg(c(JADE_WASH))
                        .border_1()
                        .border_color(c(JADE))
                        .font_family(FONT_SERIF)
                        .text_size(px(12.5))
                        .text_color(c(JADE))
                        .child(msg),
                )
            })
    }
}

fn tb_action(
    id: impl Into<ElementId>,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(7.))
        .py(px(4.))
        .rounded(px(1.5))
        .font_family(FONT_SERIF)
        .text_size(px(12.))
        .text_color(if enabled {
            c(INK_PRIMARY)
        } else {
            c(INK_MUTED)
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|h| h.bg(c(PAPER_SPINE)))
                .on_click(on_click)
        })
        .child(label)
}

fn toggle_chip(
    id: impl Into<ElementId>,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(1.5))
        .border_1()
        .border_color(if active {
            c(CINNABAR)
        } else {
            c(INK_RULE_LIGHT)
        })
        .bg(if active {
            c(SEAL_WASH)
        } else {
            c(PAPER_HIGHLIGHT)
        })
        .on_click(on_click)
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .text_color(if active {
            c(CINNABAR)
        } else {
            c(INK_SECONDARY)
        })
        .child(label)
}
