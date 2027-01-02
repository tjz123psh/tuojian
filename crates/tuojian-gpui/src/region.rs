//! Batch 2 · 冻结帧全屏区域截图与「古籍笺纸 · 乌丝栏」标注覆盖层。
//!
//! 架构要点：
//! - 使用标准无边框全屏 `xdg_toplevel`（不强绑 `layer-shell`，零毛玻璃）。
//! - 屏幕预览与最终 PNG/剪贴板导出共用 `annotate_render` 纯 Rust 渲染管线。
//! - 支持 13 种工具：选区、画笔、荧光笔、直线、箭头、方框（圆角/实心）、
//!   椭圆（实心）、序号印章、中文文字（接 fcitx5）、实色遮挡、马赛克、模糊、取色器。

use crate::annotate_model::{
    Annotation, AnnotationStyle, History, PALETTE, Tool, ToolGroup, ToolStyleMemory, format_hex,
    hex_rgb, snap_angle,
};
use crate::annotate_render::{
    draw_annotation_onto, pixmap_from_base, pixmap_to_gpui, render_crop_to_rgb8,
    render_effect_patch, render_pixmap,
};
use crate::icons::{paper_tooltip, tool_group_shortcut, tool_icon, ui_icon};
use crate::theme::{
    CINNABAR, CINNABAR_HOVER, CINNABAR_LACQUER, FONT_MONO, FONT_SERIF, INK_MUTED, INK_PRIMARY,
    INK_RULE_LIGHT, INK_SECONDARY, INK_WOODBLOCK, JADE, JADE_WASH, PAPER_HIGHLIGHT, PAPER_SLIP,
    PAPER_SPINE, SEAL_WASH, c, slip_shadows,
};
use crate::window_chrome::unique_window_id;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use tuojian_core::geom::{HANDLE_ORDER, Handle};
use tuojian_core::{Rect, Rgb8, io, platform, prefs};

const HANDLE_HIT_R: f64 = 10.0;
const MAG_RADIUS: isize = 5;
const MAG_CELL: f32 = 7.0;

#[derive(Clone, Copy)]
enum DragMode {
    None,
    Creating { start: (f32, f32) },
    MovingSel { start: (f32, f32), orig: Rect },
    ResizingSel { handle: Handle, orig: Rect },
    MovingAnno { idx: usize, last: (f32, f32) },
    Drawing { start: (f32, f32) },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickMode {
    Capture,
    Longshot,
    Record {
        audio: Option<tuojian_core::record::AudioMode>,
    },
    PickColor,
}

fn open_region_window_with_fallback(
    base: Arc<Rgb8>,
    initial_selection: Option<Rect>,
    initial_tool: Option<Tool>,
    pick_mode: PickMode,
    output: crate::runtime::OutputFlags,
    cx: &mut App,
) {
    let w = base.width as f32;
    let h = base.height as f32;
    let app_id = unique_window_id("region");
    // 优先使用原生 zwlr_layer_shell_v1 的 Overlay 层：零平铺闪烁、零顶栏与窗口动画。
    // 按协议四边锚定并传 (0, 0) 由合成器直接铺满当前输出；不支持的合成器自动回退全屏窗口。
    let layer_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(0.), px(0.)),
        ))),
        titlebar: None,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "tuojian-overlay".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            exclusive_zone: Some(px(-1.)),
            exclusive_edge: None,
            margin: None,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
        }),
        is_resizable: false,
        window_decorations: Some(WindowDecorations::Server),
        app_id: Some(app_id.clone()),
        window_background: WindowBackgroundAppearance::Opaque,
        focus: true,
        ..Default::default()
    };

    let base_for_layer = Arc::clone(&base);
    // 直接使用 cx.open_window，绕过 gpui_component::Root 的 WindowBorder
    // （LayerShell 无 xdg_toplevel decoration，gpui_platform_linux 会将其视为 Client 并套上 20px 阴影内缩与 24px 圆角）。
    let task = cx.open_window(layer_options, move |window, cx| {
        cx.new(|cx| {
            RegionView::new(
                base_for_layer,
                initial_selection,
                initial_tool,
                pick_mode,
                output,
                window,
                cx,
            )
        })
    });

    cx.spawn(async move |cx| {
        if task.await.is_ok() {
            return;
        }
        let fallback_bounds = Bounds::new(point(px(0.), px(0.)), size(px(w), px(h)));
        let fallback_options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(fallback_bounds)),
            titlebar: None,
            kind: WindowKind::Normal,
            is_resizable: false,
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some(app_id),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: true,
            ..Default::default()
        };
        cx.update(|cx| {
            cx.open_window(fallback_options, move |window, cx| {
                cx.new(|cx| {
                    RegionView::new(
                        base,
                        initial_selection,
                        initial_tool,
                        pick_mode,
                        output,
                        window,
                        cx,
                    )
                })
            })
            .detach();
        });
    })
    .detach();
}

pub fn open_region(
    image_path: Option<PathBuf>,
    initial_selection: Option<Rect>,
    initial_tool: Option<crate::annotate_model::Tool>,
    pick_mode: PickMode,
    output: crate::runtime::OutputFlags,
    cx: &mut App,
) {
    let base = match image_path {
        Some(path) => match Rgb8::load(&path) {
            Ok(rgb) => rgb,
            Err(err) => {
                io::notify("拓笺 截图失败", &format!("打开底图失败：{err}"), "normal");
                crate::runtime::set_exit_cancelled();
                cx.quit();
                return;
            }
        },
        None => match platform::active_capture_backend().capture_full() {
            Ok(rgb) => rgb,
            Err(err) => {
                io::notify("拓笺 截图失败", &err.to_string(), "normal");
                crate::runtime::set_exit_cancelled();
                cx.quit();
                return;
            }
        },
    };
    open_region_window_with_fallback(
        Arc::new(base),
        initial_selection,
        initial_tool,
        pick_mode,
        output,
        cx,
    );
}

pub fn open_region_prefetched(
    rx: mpsc::Receiver<Result<Rgb8, String>>,
    initial_selection: Option<Rect>,
    initial_tool: Option<Tool>,
    pick_mode: PickMode,
    output: crate::runtime::OutputFlags,
    cx: &mut App,
) {
    match rx.recv() {
        Ok(Ok(rgb)) => {
            open_region_window_with_fallback(
                Arc::new(rgb),
                initial_selection,
                initial_tool,
                pick_mode,
                output,
                cx,
            );
        }
        Ok(Err(err)) => {
            io::notify("拓笺 截图失败", &err, "normal");
            crate::runtime::set_exit_cancelled();
            cx.quit();
        }
        Err(_) => {
            io::notify("拓笺 截图失败", "预抓取线程异常退出", "normal");
            crate::runtime::set_exit_cancelled();
            cx.quit();
        }
    }
}

struct RegionView {
    base: Arc<Rgb8>,
    committed_pixmap: tiny_skia::Pixmap,
    rendered_tex: Arc<RenderImage>,
    draft_patch: Option<(Rect, Arc<RenderImage>)>,
    stale_images: Vec<Arc<RenderImage>>,
    selection: Option<Rect>,
    pick_mode: PickMode,
    output: crate::runtime::OutputFlags,
    tool: Tool,
    group_last_tool: [Tool; 7],
    tool_styles: ToolStyleMemory,
    style: AnnotationStyle,
    history: History,
    selected_anno: Option<usize>,
    editing_text_idx: Option<usize>,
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
        pick_mode: PickMode,
        output: crate::runtime::OutputFlags,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let committed_pixmap = pixmap_from_base(&base);
        let rendered_tex = crate::paper_texture::rgb8_to_render_image(&base);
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

        let initial = initial_tool.unwrap_or(Tool::Select);
        let mut group_last_tool = ToolGroup::ALL.map(ToolGroup::default_tool);
        group_last_tool[initial.group() as usize] = initial;

        let tool_styles = ToolStyleMemory::default();
        let initial_style = tool_styles.get(initial);
        Self {
            base,
            committed_pixmap,
            rendered_tex,
            draft_patch: None,
            stale_images: Vec::new(),
            selection,
            pick_mode,
            output,
            tool: initial,
            group_last_tool,
            tool_styles,
            style: initial_style,
            history: History::new(),
            selected_anno: None,
            editing_text_idx: None,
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

    fn replace_rendered_tex(&mut self, next: Arc<RenderImage>) {
        let old = std::mem::replace(&mut self.rendered_tex, next);
        self.stale_images.push(old);
    }

    fn clear_draft_patch(&mut self) {
        if let Some((_, old)) = self.draft_patch.take() {
            self.stale_images.push(old);
        }
    }

    fn commit_item(&mut self, item: &Annotation) {
        draw_annotation_onto(&mut self.committed_pixmap, &self.base, item);
        let next = pixmap_to_gpui(&self.committed_pixmap);
        self.replace_rendered_tex(next);
    }

    fn rebuild_committed(&mut self) {
        self.committed_pixmap = render_pixmap(&self.base, self.history.items(), None);
        let next = pixmap_to_gpui(&self.committed_pixmap);
        self.replace_rendered_tex(next);
    }

    fn update_draft_patch(&mut self) {
        let next = self
            .draft
            .as_ref()
            .and_then(|item| render_effect_patch(&self.base, item));
        self.clear_draft_patch();
        self.draft_patch = next;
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
        if let Some(edit_idx) = self.editing_text_idx.take() {
            if value.is_empty() {
                let _ = self.history.remove_at(edit_idx);
                self.selected_anno = None;
            } else if let Some(Annotation::Text { text, .. }) =
                self.history.items().get(edit_idx).cloned()
                && text != value
            {
                self.history.checkpoint();
                if let Some(Annotation::Text { text: slot, .. }) =
                    self.history.items_mut().get_mut(edit_idx)
                {
                    *slot = value;
                }
            }
            self.rebuild_committed();
        } else if !value.is_empty() {
            let item = Annotation::Text {
                pos,
                text: value,
                color: self.style.color,
                font_size: self.style.font_size,
            };
            self.commit_item(&item);
            self.history.push(item);
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn cancel_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_anchor = None;
        self.editing_text_idx = None;
        self.text_editor
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn pick_color(&mut self, pos: (f32, f32)) -> String {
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
        hex
    }

    fn remember_selection(&self) {
        if self.pick_mode == PickMode::Capture
            && let Some(sel) = self.selection.filter(Rect::valid)
        {
            let _ = prefs::save_last_region(sel);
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
            match io::save_image(&crop, "tuojian") {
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
        self.remember_selection();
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
                io::notify("拓笺 截图完成", &msgs.join(" · "), "low");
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
                self.remember_selection();
                io::notify(
                    "拓笺 已复制",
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
        self.remember_selection();
        crate::pin::open_pin_image_handoff(Arc::new(crop), Some(window.window_handle()), cx);
    }

    fn action_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = self.export_selection() else {
            return;
        };
        self.remember_selection();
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
        crate::longshot::open_longshot(
            sel,
            Some(self.img_size()),
            self.output,
            Some(window.window_handle()),
            cx,
        );
    }

    fn action_record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.selection.filter(Rect::valid) else {
            self.toast = Some("请先框选录屏区域".into());
            cx.notify();
            return;
        };
        crate::record::open_record(
            tuojian_core::record::RecordTarget::Region(sel),
            Some(self.img_size()),
            None,
            true,
            cx,
        );
        window.remove_window();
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

        if self.pick_mode == PickMode::PickColor {
            let hex = self.pick_color(pos);
            let msg = self
                .toast
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("已取色 {hex}"));
            io::notify("拓笺 取色", &msg, "low");
            window.remove_window();
            return;
        }
        if self.tool == Tool::Eyedropper {
            let _ = self.pick_color(pos);
            cx.notify();
            return;
        }
        if self.tool == Tool::Step {
            if let Some(sel) = self.selection
                && sel.contains(pos.0 as f64, pos.1 as f64)
            {
                let num = self.history.next_step;
                let item = Annotation::Step {
                    center: pos,
                    number: num,
                    color: self.style.color,
                    radius: (12.0 + self.style.stroke_width * 0.6).clamp(13.0, 22.0),
                };
                self.commit_item(&item);
                self.history.push(item);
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
                self.selected_anno = None;
                self.drag = DragMode::ResizingSel { handle, orig };
            } else if let Some(hit_idx) = self.history.hit_test_top(pos) {
                self.selected_anno = Some(hit_idx);
                if ev.click_count >= 2
                    && let Some(Annotation::Text {
                        pos: tpos, text, ..
                    }) = self.history.items().get(hit_idx).cloned()
                {
                    self.editing_text_idx = Some(hit_idx);
                    self.text_anchor = Some(tpos);
                    self.text_editor
                        .update(cx, |s, cx| s.set_value(text, window, cx));
                    self.text_pending_focus = true;
                    self.drag = DragMode::None;
                } else {
                    self.history.checkpoint();
                    self.drag = DragMode::MovingAnno {
                        idx: hit_idx,
                        last: pos,
                    };
                }
            } else if let Some(orig) = self.selection
                && orig.contains(pos.0 as f64, pos.1 as f64)
            {
                self.selected_anno = None;
                self.drag = DragMode::MovingSel { start: pos, orig };
            } else {
                self.selected_anno = None;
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
            self.update_draft_patch();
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
            DragMode::MovingAnno { idx, last } => {
                let dx = pos.0 - last.0;
                let dy = pos.1 - last.1;
                if dx.abs() > 0.0 || dy.abs() > 0.0 {
                    if let Some(item) = self.history.items_mut().get_mut(idx) {
                        item.translate(dx, dy);
                    }
                    self.drag = DragMode::MovingAnno { idx, last: pos };
                    self.rebuild_committed();
                    cx.notify();
                }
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
                if matches!(
                    self.draft,
                    Some(Annotation::Mosaic { .. } | Annotation::Blur { .. })
                ) {
                    self.update_draft_patch();
                }
                cx.notify();
            }
        }
    }

    fn on_pointer_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag {
            DragMode::Creating { .. } => {
                if self.selection.is_some_and(|r| r.w < 4 || r.h < 4) {
                    self.selection = None;
                } else if let Some(sel) = self.selection.filter(Rect::valid) {
                    match self.pick_mode {
                        PickMode::Longshot => {
                            self.drag = DragMode::None;
                            crate::longshot::open_longshot(
                                sel,
                                Some(self.img_size()),
                                self.output,
                                Some(window.window_handle()),
                                cx,
                            );
                            return;
                        }
                        PickMode::Record { audio } => {
                            self.drag = DragMode::None;
                            crate::record::open_record(
                                tuojian_core::record::RecordTarget::Region(sel),
                                Some(self.img_size()),
                                audio,
                                true,
                                cx,
                            );
                            window.remove_window();
                            return;
                        }
                        PickMode::Capture | PickMode::PickColor => {}
                    }
                }
            }
            DragMode::Drawing { .. } => {
                self.clear_draft_patch();
                if let Some(item) = self.draft.take() {
                    self.commit_item(&item);
                    self.history.push(item);
                }
            }
            _ => {}
        }
        self.drag = DragMode::None;
        cx.notify();
    }

    fn make_initial_draft(&self, start: (f32, f32)) -> Option<Annotation> {
        make_initial_draft_for(self.tool, self.style, start)
    }

    fn update_draft(&mut self, start: (f32, f32), end: (f32, f32)) {
        update_draft_item(&mut self.draft, start, end);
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

    fn set_tool(&mut self, tool: Tool) {
        self.tool_styles.set(self.tool, self.style);
        self.tool = tool;
        self.style = self.tool_styles.get(tool);
        if tool != Tool::Select {
            self.selected_anno = None;
        }
        self.group_last_tool[tool.group() as usize] = tool;
    }

    fn activate_group(&mut self, group: ToolGroup, cycle_if_active: bool) {
        let tools = group.tools();
        if self.tool.group() == group {
            if cycle_if_active && tools.len() > 1 {
                let idx = tools.iter().position(|&t| t == self.tool).unwrap_or(0);
                self.set_tool(tools[(idx + 1) % tools.len()]);
            }
            return;
        }
        let remembered = self.group_last_tool[group as usize];
        self.set_tool(if tools.contains(&remembered) {
            remembered
        } else {
            group.default_tool()
        });
    }

    fn render_toolbar(&self, sel: Rect, cx: &mut Context<Self>) -> impl IntoElement {
        let (sw, sh) = self.img_size();
        let active_group = self.tool.group();
        let group_tools = active_group.tools();
        let show_subtools = group_tools.len() > 1;
        let right_inset = (sw as f32 - sel.x2() as f32)
            .max(12.0)
            .min((sw as f32 - 676.0).max(12.0));
        let attr_right_inset = (sw as f32 - sel.x2() as f32)
            .max(12.0)
            .min((sw as f32 - 620.0).max(12.0));
        let has_attr_bar = show_subtools
            || self.tool.shows_color()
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
                    .children(ToolGroup::ALL.into_iter().map(|group| {
                        let active = active_group == group;
                        let has_more = group.tools().len() > 1;
                        let current_tool = if active {
                            self.tool
                        } else {
                            self.group_last_tool[group as usize]
                        };
                        let icon_color = if active {
                            c(CINNABAR)
                        } else {
                            c(INK_SECONDARY)
                        };
                        let tip_label = if has_more {
                            format!("{} · {}", group.label(), current_tool.label())
                        } else {
                            group.label().to_string()
                        };
                        let tip_key = tool_group_shortcut(group);
                        div()
                            .id(("rtg", group as usize))
                            .cursor_pointer()
                            .h(px(26.))
                            .px(if has_more { px(5.) } else { px(6.) })
                            .rounded(px(1.5))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(1.))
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
                            .tooltip(move |_, cx| {
                                paper_tooltip(tip_label.clone(), Some(tip_key), cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.text_anchor.is_some() {
                                    this.commit_text(window, cx);
                                }
                                this.activate_group(group, false);
                                cx.notify();
                            }))
                            .child(ui_icon(tool_icon(current_tool), 14.5, icon_color))
                            .when(has_more, |el| {
                                el.child(div().pt(px(5.)).child(ui_icon(
                                    IconName::ChevronDown,
                                    8.5,
                                    if active { c(CINNABAR) } else { c(INK_MUTED) },
                                )))
                            })
                    }))
                    .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(c(INK_RULE_LIGHT)))
                    .child(tb_icon_action(
                        "rt-undo",
                        IconName::Undo2,
                        self.history.can_undo(),
                        "撤销",
                        Some("Ctrl+Z"),
                        cx.listener(|this, _, _, cx| {
                            if this.history.undo() {
                                this.rebuild_committed();
                                cx.notify();
                            }
                        }),
                    ))
                    .child(tb_icon_action(
                        "rt-redo",
                        IconName::Redo2,
                        self.history.can_redo(),
                        "重做",
                        Some("Ctrl+Y"),
                        cx.listener(|this, _, _, cx| {
                            if this.history.redo() {
                                this.rebuild_committed();
                                cx.notify();
                            }
                        }),
                    ))
                    .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(c(INK_RULE_LIGHT)))
                    .child(tb_icon_label_action(
                        "rt-longshot",
                        IconName::ScrollText,
                        "长图",
                        cx.listener(|this, _, window, cx| this.action_longshot(window, cx)),
                    ))
                    .child(tb_icon_label_action(
                        "rt-record",
                        IconName::Video,
                        "录屏",
                        cx.listener(|this, _, window, cx| this.action_record(window, cx)),
                    ))
                    .child(tb_icon_label_action(
                        "rt-ocr",
                        IconName::ScanText,
                        "识字",
                        cx.listener(|this, _, window, cx| this.action_ocr(window, cx)),
                    ))
                    .child(tb_icon_label_action(
                        "rt-pin",
                        IconName::Pin,
                        "钉图",
                        cx.listener(|this, _, window, cx| this.action_pin(window, cx)),
                    ))
                    .child(div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(c(INK_RULE_LIGHT)))
                    .child(tb_icon_action(
                        "rt-copy",
                        IconName::Copy,
                        true,
                        "复制",
                        Some("Ctrl+C"),
                        cx.listener(|this, _, window, cx| this.action_copy(window, cx)),
                    ))
                    .child(
                        div()
                            .id("rt-save")
                            .cursor_pointer()
                            .ml(px(3.))
                            .h(px(26.))
                            .px(px(11.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(1.5))
                            .bg(c(CINNABAR))
                            .border_1()
                            .border_b_2()
                            .border_color(c(CINNABAR_LACQUER))
                            .hover(|h| h.bg(c(CINNABAR_HOVER)))
                            .tooltip(|_, cx| paper_tooltip("落盘", Some("Enter"), cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.action_save(window, cx)),
                            )
                            .font_family(FONT_SERIF)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(PAPER_HIGHLIGHT))
                            .child("落盘"),
                    )
                    .child(div().ml(px(2.)).child(tb_icon_action(
                        "rt-cancel",
                        IconName::X,
                        true,
                        "取消",
                        Some("Esc"),
                        |_, window, _| {
                            crate::runtime::set_exit_cancelled();
                            window.remove_window();
                        },
                    ))),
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
                            .when(show_subtools, |bar| {
                                bar.child(
                                    div().flex().flex_row().items_center().gap(px(4.)).children(
                                        group_tools.iter().copied().map(|tool| {
                                            let active = self.tool == tool;
                                            toggle_icon_chip(
                                                ("rts", tool as usize),
                                                tool_icon(tool),
                                                tool.label(),
                                                active,
                                                cx.listener(move |this, _, window, cx| {
                                                    if this.text_anchor.is_some() {
                                                        this.commit_text(window, cx);
                                                    }
                                                    this.set_tool(tool);
                                                    cx.notify();
                                                }),
                                            )
                                        }),
                                    ),
                                )
                                .when(
                                    self.tool.shows_color()
                                        || self.tool.shows_stroke()
                                        || self.tool.shows_strength()
                                        || self.tool == Tool::Step,
                                    |b| b.child(div().w(px(1.)).h(px(16.)).bg(c(INK_RULE_LIGHT))),
                                )
                            })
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
        for old in self.stale_images.drain(..) {
            let _ = window.drop_image(old);
        }
        if self.text_pending_focus {
            self.text_pending_focus = false;
            let fh = self.text_editor.read(cx).focus_handle(cx);
            fh.focus(window, cx);
        }

        let show_mag = (self.pick_mode == PickMode::PickColor
            || self.selection.is_none()
            || self.tool == Tool::Eyedropper)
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
                    "space" if this.pick_mode == PickMode::Capture => {
                        let (w, h) = this.img_size();
                        this.selection = Some(Rect::new(0, 0, w, h));
                        this.drag = DragMode::None;
                        this.toast = Some("已全选当前画面".into());
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" if this.pick_mode != PickMode::PickColor => {
                        this.action_save(window, cx)
                    }
                    "z" if ctrl && shift => {
                        if this.history.redo() {
                            this.selected_anno = None;
                            this.rebuild_committed();
                            cx.notify();
                        }
                    }
                    "z" if ctrl => {
                        if this.history.undo() {
                            this.selected_anno = None;
                            this.rebuild_committed();
                            cx.notify();
                        }
                    }
                    "y" if ctrl => {
                        if this.history.redo() {
                            this.selected_anno = None;
                            this.rebuild_committed();
                            cx.notify();
                        }
                    }
                    "delete" | "backspace" => {
                        if let Some(idx) = this.selected_anno.take()
                            && this.history.remove_at(idx).is_some()
                        {
                            this.rebuild_committed();
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                    "up" | "down" | "left" | "right" => {
                        if let Some(idx) = this.selected_anno {
                            let step = if shift { 10.0 } else { 1.0 };
                            let (dx, dy) = match k {
                                "up" => (0.0, -step),
                                "down" => (0.0, step),
                                "left" => (-step, 0.0),
                                _ => (step, 0.0),
                            };
                            this.history.checkpoint();
                            if let Some(item) = this.history.items_mut().get_mut(idx) {
                                item.translate(dx, dy);
                            }
                            this.rebuild_committed();
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                    "c" if ctrl => this.action_copy(window, cx),
                    "s" if ctrl => this.action_save(window, cx),
                    "1" => {
                        this.activate_group(ToolGroup::Select, false);
                        cx.notify();
                    }
                    "2" => {
                        this.activate_group(ToolGroup::Brush, true);
                        cx.notify();
                    }
                    "3" => {
                        this.activate_group(ToolGroup::Line, true);
                        cx.notify();
                    }
                    "4" => {
                        this.activate_group(ToolGroup::Shape, true);
                        cx.notify();
                    }
                    "5" => {
                        this.activate_group(ToolGroup::Mark, true);
                        cx.notify();
                    }
                    "6" => {
                        this.activate_group(ToolGroup::Redact, true);
                        cx.notify();
                    }
                    "7" => {
                        this.activate_group(ToolGroup::Pick, false);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            // 冻结底图 + 已落笔标注（零拷贝 GPU 纹理）
            .child(
                img(self.rendered_tex.clone())
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(sw as f32))
                    .h(px(sh as f32)),
            )
            // 马赛克 / 模糊草稿脏矩形补丁（仅重算并上传选区局部）
            .when_some(self.draft_patch.clone(), |root, (pr, tex)| {
                root.child(
                    img(tex)
                        .absolute()
                        .left(px(pr.x as f32))
                        .top(px(pr.y as f32))
                        .w(px(pr.w as f32))
                        .h(px(pr.h as f32)),
                )
            })
            // 其余草稿使用 GPUI 原生 GPU 矢量/四边形实时预览（拖拽零全屏像素拷贝）
            .when_some(self.draft.clone(), |root, draft| {
                root.child(render_draft_overlay(draft))
            })
            // 选中标注对象外框（支持方向键微移 / Delete 删除 / 文字双击重编辑）
            .when_some(
                self.selected_anno
                    .and_then(|idx| self.history.items().get(idx))
                    .map(Annotation::bounds)
                    .filter(Rect::valid),
                |root, b| {
                    root.child(
                        div()
                            .absolute()
                            .left(px(b.x as f32 - 3.))
                            .top(px(b.y as f32 - 3.))
                            .w(px(b.w as f32 + 6.))
                            .h(px(b.h as f32 + 6.))
                            .border_1()
                            .border_color(c(CINNABAR))
                            .bg(hsla(0.02, 0.70, 0.44, 0.08)),
                    )
                },
            )
            // 暖墨暗纱遮罩（独立取色模式保持原图清晰不压暗）
            .when(self.pick_mode != PickMode::PickColor, |root| {
                root.child(self.render_dim_veil(self.selection))
            })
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
            // 工具条（仅普通截图模式且选区框选松手后显现，拖动过程及长图/录屏框选时不出现）
            .when_some(
                self.selection.filter(|r| {
                    self.pick_mode == PickMode::Capture
                        && !matches!(self.drag, DragMode::Creating { .. })
                        && r.w >= 4
                        && r.h >= 4
                }),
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
                                .child(match self.pick_mode {
                                    PickMode::Longshot => {
                                        "拖曳框选长截图区域 · 松手即开始摄录 · 右键或 Esc 取消"
                                    }
                                    PickMode::Record { .. } => {
                                        "拖曳框选录屏区域 · 松手即开始录制 · 右键或 Esc 取消"
                                    }
                                    PickMode::PickColor => {
                                        "点击取色并复制 #RRGGBB · 右键或 Esc 取消"
                                    }
                                    PickMode::Capture => {
                                        "拖曳框选区域 · 空格全屏 · 右键或 Esc 取消"
                                    }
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

fn draft_hsla(color: u32, alpha: f32) -> Hsla {
    let (r, g, b) = hex_rgb(color);
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: alpha,
    }
    .into()
}

pub(crate) fn make_initial_draft_for(
    tool: Tool,
    s: AnnotationStyle,
    start: (f32, f32),
) -> Option<Annotation> {
    let zero = Rect::new(start.0 as i32, start.1 as i32, 0, 0);
    Some(match tool {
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

pub(crate) fn update_draft_item(
    draft: &mut Option<Annotation>,
    start: (f32, f32),
    end: (f32, f32),
) {
    let r = Rect::new(
        start.0.round() as i32,
        start.1.round() as i32,
        (end.0 - start.0).round() as i32,
        (end.1 - start.1).round() as i32,
    )
    .normalized();
    if let Some(d) = draft {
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

/// 拖拽期间的零拷贝 GPU 草稿预览（松手后由 `tiny-skia` 精确光栅化落盘，保证导出与预览一致）。
pub(crate) fn render_draft_overlay(draft: Annotation) -> AnyElement {
    render_draft_overlay_scaled(draft, 1.0)
}

/// 带缩放倍率的零拷贝 GPU 草稿预览：所有坐标与线宽按原图空间计算后再映射至当前视口，
/// 并在 `canvas` 绘制阶段叠加 `bounds.origin`，避免非全屏容器（如展卷查看器）偏移。
pub(crate) fn render_draft_overlay_scaled(draft: Annotation, zoom: f32) -> AnyElement {
    let z = zoom.max(0.01);
    match draft {
        Annotation::Opaque { rect, color } => {
            let r = rect.normalized();
            if !r.valid() {
                return div().into_any_element();
            }
            div()
                .absolute()
                .left(px(r.x as f32 * z))
                .top(px(r.y as f32 * z))
                .w(px(r.w as f32 * z))
                .h(px(r.h as f32 * z))
                .bg(c(color))
                .into_any_element()
        }
        Annotation::Rect {
            rect,
            color,
            width,
            filled,
            rounded,
        } => {
            let r = rect.normalized();
            if !r.valid() {
                return div().into_any_element();
            }
            let rad = if rounded {
                10.0f32.min(r.w as f32 * 0.35).min(r.h as f32 * 0.35) * z
            } else {
                0.0
            };
            let base = div()
                .absolute()
                .left(px(r.x as f32 * z))
                .top(px(r.y as f32 * z))
                .w(px(r.w as f32 * z))
                .h(px(r.h as f32 * z))
                .rounded(px(rad));
            if filled {
                base.bg(c(color)).into_any_element()
            } else {
                base.border(px((width.max(1.0) * z).max(1.0)))
                    .border_color(c(color))
                    .into_any_element()
            }
        }
        Annotation::Ellipse {
            rect,
            color,
            width,
            filled,
        } => {
            let r = rect.normalized();
            if !r.valid() {
                return div().into_any_element();
            }
            let base = div()
                .absolute()
                .left(px(r.x as f32 * z))
                .top(px(r.y as f32 * z))
                .w(px(r.w as f32 * z))
                .h(px(r.h as f32 * z))
                .rounded_full();
            if filled {
                base.bg(c(color)).into_any_element()
            } else {
                base.border(px((width.max(1.0) * z).max(1.0)))
                    .border_color(c(color))
                    .into_any_element()
            }
        }
        Annotation::Pen {
            points,
            color,
            width,
        } => vector_polyline_canvas(points, draft_hsla(color, 1.0), width.max(1.0), z),
        Annotation::Highlighter {
            points,
            color,
            width,
        } => vector_polyline_canvas(
            points,
            draft_hsla(color, 88.0 / 255.0),
            (width * 3.4).max(12.0),
            z,
        ),
        Annotation::Line {
            start,
            end,
            color,
            width,
        } => vector_polyline_canvas(vec![start, end], draft_hsla(color, 1.0), width.max(1.0), z),
        Annotation::Arrow {
            start,
            end,
            color,
            width,
        } => arrow_draft_canvas(start, end, draft_hsla(color, 1.0), width.max(1.0), z),
        Annotation::Mosaic { .. }
        | Annotation::Blur { .. }
        | Annotation::Step { .. }
        | Annotation::Text { .. } => div().into_any_element(),
    }
}

fn vector_polyline_canvas(
    points: Vec<(f32, f32)>,
    color: Hsla,
    width: f32,
    zoom: f32,
) -> AnyElement {
    if points.is_empty() {
        return div().into_any_element();
    }
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let mut pb = PathBuilder::stroke(px((width * zoom).max(1.0)));
            pb.move_to(point(
                px(ox + points[0].0 * zoom),
                px(oy + points[0].1 * zoom),
            ));
            if points.len() == 1 {
                pb.line_to(point(
                    px(ox + (points[0].0 + 0.5) * zoom),
                    px(oy + points[0].1 * zoom),
                ));
            } else {
                for &(x, y) in &points[1..] {
                    pb.line_to(point(px(ox + x * zoom), px(oy + y * zoom)));
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn arrow_draft_canvas(
    start: (f32, f32),
    end: (f32, f32),
    color: Hsla,
    width: f32,
    zoom: f32,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let dx = end.0 - start.0;
            let dy = end.1 - start.1;
            let len = (dx * dx + dy * dy).sqrt();
            if len < 2.0 {
                return;
            }
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let ux = dx / len;
            let uy = dy / len;
            let head_len = (width * 4.2).max(12.0).min(len * 0.65);
            let head_half_w = head_len * 0.42;
            let shaft_end = (end.0 - ux * head_len * 0.72, end.1 - uy * head_len * 0.72);

            let mut shaft = PathBuilder::stroke(px((width * zoom).max(1.0)));
            shaft.move_to(point(px(ox + start.0 * zoom), px(oy + start.1 * zoom)));
            shaft.line_to(point(
                px(ox + shaft_end.0 * zoom),
                px(oy + shaft_end.1 * zoom),
            ));
            if let Ok(path) = shaft.build() {
                window.paint_path(path, color);
            }

            let bx = end.0 - ux * head_len;
            let by = end.1 - uy * head_len;
            let px_off = -uy * head_half_w;
            let py_off = ux * head_half_w;
            let mut head = PathBuilder::fill();
            head.move_to(point(px(ox + end.0 * zoom), px(oy + end.1 * zoom)));
            head.line_to(point(
                px(ox + (bx + px_off) * zoom),
                px(oy + (by + py_off) * zoom),
            ));
            head.line_to(point(
                px(ox + (bx - px_off) * zoom),
                px(oy + (by - py_off) * zoom),
            ));
            head.close();
            if let Ok(path) = head.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub(crate) fn tb_action(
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

pub(crate) fn tb_icon_action(
    id: impl Into<ElementId>,
    icon: IconName,
    enabled: bool,
    tooltip: &'static str,
    shortcut: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(26.))
        .h(px(26.))
        .rounded(px(1.5))
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |_, cx| paper_tooltip(tooltip, shortcut, cx))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|h| h.bg(c(PAPER_SPINE)))
                .on_click(on_click)
        })
        .child(ui_icon(
            icon,
            14.5,
            if enabled {
                c(INK_PRIMARY)
            } else {
                c(INK_MUTED)
            },
        ))
}

fn tb_icon_label_action(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(26.))
        .px(px(6.))
        .rounded(px(1.5))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .cursor_pointer()
        .hover(|h| h.bg(c(PAPER_SPINE)))
        .on_click(on_click)
        .font_family(FONT_SERIF)
        .text_size(px(12.))
        .text_color(c(INK_PRIMARY))
        .child(ui_icon(icon, 13., c(INK_SECONDARY)))
        .child(label)
}

pub(crate) fn toggle_icon_chip(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if active {
        c(CINNABAR)
    } else {
        c(INK_SECONDARY)
    };
    div()
        .id(id)
        .cursor_pointer()
        .px(px(7.))
        .py(px(2.5))
        .rounded(px(1.5))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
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
        .text_color(fg)
        .child(ui_icon(icon, 12.5, fg))
        .child(label)
}

pub(crate) fn toggle_chip(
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
