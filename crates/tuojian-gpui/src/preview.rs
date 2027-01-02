//! 独立宣纸图片查看器（展卷 · 支持长图流畅缩放拖动与就地批注编辑）。

use crate::annotate_model::{
    Annotation, AnnotationStyle, History, PALETTE, Tool, ToolGroup, ToolStyleMemory, format_hex,
    snap_angle,
};
use crate::annotate_render::{
    draw_annotation_onto, pixmap_from_base, pixmap_to_tiles, render_crop_to_rgb8,
    render_effect_patch, render_pixmap,
};
use crate::icons::{paper_tooltip, tool_group_shortcut, tool_icon, ui_icon};
use crate::paper_texture::{
    ImageTile, build_overview_thumbnail, build_paper_texture, rgb8_to_tiles,
};
use crate::region::{
    make_initial_draft_for, render_draft_overlay_scaled, tb_action, tb_icon_action, toggle_chip,
    toggle_icon_chip, update_draft_item,
};
use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INDIGO, INDIGO_WASH, INK_MUTED, INK_PRIMARY, INK_RULE_LIGHT,
    INK_SECONDARY, INK_WOODBLOCK, JADE, JADE_WASH, OCHRE, OCHRE_WASH, PAPER_HIGHLIGHT, PAPER_SLIP,
    PAPER_SPINE, SEAL_WASH, STAGE_BG, c, slip_shadows,
};
use crate::widgets::{
    SlipButtonKind, carved_button, carved_icon_button, mini_seal, status_stamp,
    wusilan_window_shell,
};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use tuojian_core::{Rect, Rgb8, io};

pub const PREVIEW_W: u32 = 1080;
pub const PREVIEW_H: u32 = 740;
/// 超过 24 MP 时禁止进入内存编辑以防 OOM（浏览/复制/落盘不受影响）。
const MAX_EDIT_PIXELS: usize = 24_000_000;
/// 预览单块 GPU 纹理上限（4096×2048，兼容常见 Vulkan/GL 硬件限制并避免整图上传爆显存）。
const PREVIEW_TILE_W: usize = 4096;
const PREVIEW_TILE_H: usize = 2048;
/// 视口裁剪过扫描边距（逻辑像素），滚动时提前挂载相邻切片减少空白闪烁。
const TILE_OVERSCAN_PX: f32 = 160.0;
const OVERVIEW_MAX_W: usize = 92;
const OVERVIEW_MAX_H: usize = 560;
const OVERVIEW_MIN_STAGE_W: f32 = 620.0;

#[derive(Clone)]
enum PreviewStatus {
    Info(SharedString),
    Ok(SharedString),
    Warn(SharedString),
    Error(SharedString),
}

pub fn open_preview_path(path: PathBuf, cx: &mut App) {
    let app_id = unique_window_id("preview");
    let title = format!("拓笺 · 展卷 [{app_id}]");
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|cx| PreviewView::from_path(path, window, cx))
    })
    .detach();
}

#[allow(dead_code)]
pub fn open_preview_image(image: Arc<Rgb8>, label: String, cx: &mut App) {
    open_preview_image_with_notice(image, label, None, None, cx);
}

pub fn open_preview_image_with_notice(
    image: Arc<Rgb8>,
    label: String,
    notice: Option<String>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let app_id = unique_window_id("preview");
    let title = format!("拓笺 · 展卷 [{app_id}]");
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|cx| PreviewView::from_rgb_with_notice(image, label, notice, window, cx))
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

pub fn open_preview_empty(cx: &mut App) {
    let app_id = unique_window_id("preview");
    let title = format!("拓笺 · 展卷 [{app_id}]");
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|cx| PreviewView::empty(window, cx))
    })
    .detach();
}

struct StageGeometry {
    origin_x: Cell<f32>,
    origin_y: Cell<f32>,
    width: Cell<f32>,
    height: Cell<f32>,
}

impl StageGeometry {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            origin_x: Cell::new(18.0),
            origin_y: Cell::new(88.0),
            width: Cell::new((PREVIEW_W as f32 - 36.0).max(200.0)),
            height: Cell::new((PREVIEW_H as f32 - 122.0).max(200.0)),
        })
    }
}

struct PreviewView {
    paper_bg: Arc<RenderImage>,
    label: SharedString,
    rgb: Option<Arc<Rgb8>>,
    tiles: Vec<ImageTile>,
    overview: Option<(usize, usize, Arc<RenderImage>)>,
    overview_dragging: bool,
    overview_geo: Rc<StageGeometry>,
    comparing_original: bool,
    stale_images: Vec<Arc<RenderImage>>,
    loading: bool,
    busy: bool,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    dragging: bool,
    drag_last: Option<Point<Pixels>>,
    status: PreviewStatus,
    stage_geo: Rc<StageGeometry>,
    focus_handle: FocusHandle,

    // 就地标注编辑状态（复用 region.rs / annotate_render 同一管线）
    editing: bool,
    tool: Tool,
    group_last_tool: [Tool; 7],
    tool_styles: ToolStyleMemory,
    style: AnnotationStyle,
    history: History,
    selected_anno: Option<usize>,
    dragging_anno: Option<(usize, (f32, f32))>,
    editing_text_idx: Option<usize>,
    cropping: bool,
    crop_start: Option<(f32, f32)>,
    crop_rect: Option<Rect>,
    committed_pixmap: Option<tiny_skia::Pixmap>,
    draft: Option<Annotation>,
    draft_start: Option<(f32, f32)>,
    draft_patch: Option<(Rect, Arc<RenderImage>)>,
    text_editor: Entity<InputState>,
    text_anchor: Option<(f32, f32)>,
    text_pending_focus: bool,
    _subs: Vec<Subscription>,
}

impl PreviewView {
    fn base_new(
        label: SharedString,
        status: PreviewStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let text_editor = cx
            .new(|cx| InputState::new(window, cx).placeholder("输入标注文字，回车落字，Esc 取消"));
        let sub = cx.subscribe_in(&text_editor, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_text(window, cx);
            }
        });
        let tool_styles = ToolStyleMemory::default();
        let initial_style = tool_styles.get(Tool::Arrow);
        Self {
            paper_bg: build_paper_texture(PREVIEW_W, PREVIEW_H),
            label,
            rgb: None,
            tiles: Vec::new(),
            overview: None,
            overview_dragging: false,
            overview_geo: StageGeometry::new(),
            comparing_original: false,
            stale_images: Vec::new(),
            loading: false,
            busy: false,
            zoom: 1.0,
            pan_x: 0.,
            pan_y: 0.,
            dragging: false,
            drag_last: None,
            status,
            stage_geo: StageGeometry::new(),
            focus_handle,
            editing: false,
            tool: Tool::Arrow,
            group_last_tool: ToolGroup::ALL.map(ToolGroup::default_tool),
            tool_styles,
            style: initial_style,
            history: History::new(),
            selected_anno: None,
            dragging_anno: None,
            editing_text_idx: None,
            cropping: false,
            crop_start: None,
            crop_rect: None,
            committed_pixmap: None,
            draft: None,
            draft_start: None,
            draft_patch: None,
            text_editor,
            text_anchor: None,
            text_pending_focus: false,
            _subs: vec![sub],
        }
    }

    fn empty(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::base_new(
            "暂无图片".into(),
            PreviewStatus::Info("点击「打开/粘贴」或拖入图片文件即可浏览".into()),
            window,
            cx,
        )
    }

    fn from_rgb_with_notice(
        rgb: Arc<Rgb8>,
        label: String,
        notice: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tiles = rgb8_to_tiles(&rgb, PREVIEW_TILE_W, PREVIEW_TILE_H);
        let overview = build_overview_thumbnail(&rgb, OVERVIEW_MAX_W, OVERVIEW_MAX_H);
        let zoom = fit_zoom(rgb.width, rgb.height);
        let status = match notice {
            Some(msg) if !msg.trim().is_empty() => PreviewStatus::Warn(msg.into()),
            _ => PreviewStatus::Ok(format!("{}×{}", rgb.width, rgb.height).into()),
        };
        let mut view = Self::base_new(label.into(), status, window, cx);
        view.rgb = Some(rgb);
        view.tiles = tiles;
        view.overview = overview;
        view.zoom = zoom;
        view
    }

    fn from_path(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::base_new(
            "打开图片".into(),
            PreviewStatus::Info("正在解码图片…".into()),
            window,
            cx,
        );
        view.load_path(path, cx);
        view
    }

    fn load_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.label = name.into();
        self.loading = true;
        self.status = PreviewStatus::Info("正在解码图片…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let rgb = Rgb8::load(&path)?;
            let tiles = rgb8_to_tiles(&rgb, PREVIEW_TILE_W, PREVIEW_TILE_H);
            let overview = build_overview_thumbnail(&rgb, OVERVIEW_MAX_W, OVERVIEW_MAX_H);
            Ok::<_, String>((Arc::new(rgb), tiles, overview))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((rgb, tiles, overview)) => {
                        this.reset_edit_state();
                        this.zoom = fit_zoom(rgb.width, rgb.height);
                        this.pan_x = 0.;
                        this.pan_y = 0.;
                        this.status =
                            PreviewStatus::Ok(format!("{}×{}", rgb.width, rgb.height).into());
                        this.rgb = Some(rgb);
                        this.replace_overview(overview);
                        this.replace_tiles(tiles);
                    }
                    Err(err) => {
                        this.status = PreviewStatus::Error(format!("打开失败：{err}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("打开图片".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.load_path(path, cx));
        })
        .detach();
    }

    fn replace_overview(&mut self, next: Option<(usize, usize, Arc<RenderImage>)>) {
        if let Some((_, _, old)) = std::mem::replace(&mut self.overview, next) {
            self.stale_images.push(old);
        }
    }

    fn replace_tiles(&mut self, next: Vec<ImageTile>) {
        for old in std::mem::replace(&mut self.tiles, next) {
            self.stale_images.push(old.tex);
        }
    }

    fn clear_draft_patch(&mut self) {
        if let Some((_, old)) = self.draft_patch.take() {
            self.stale_images.push(old);
        }
    }

    fn reset_edit_state(&mut self) {
        self.editing = false;
        self.comparing_original = false;
        self.cropping = false;
        self.crop_start = None;
        self.crop_rect = None;
        self.selected_anno = None;
        self.dragging_anno = None;
        self.editing_text_idx = None;
        self.history = History::new();
        self.committed_pixmap = None;
        self.draft = None;
        self.draft_start = None;
        self.clear_draft_patch();
        self.text_anchor = None;
    }

    fn toggle_cropping(&mut self, cx: &mut Context<Self>) {
        self.cropping = !self.cropping;
        self.crop_start = None;
        self.crop_rect = None;
        self.selected_anno = None;
        self.dragging_anno = None;
        self.status = if self.cropping {
            PreviewStatus::Info("裁剪模式：在图上拖框后按 Enter 或点「应用裁剪」".into())
        } else {
            PreviewStatus::Info("已退出裁剪模式".into())
        };
        cx.notify();
    }

    fn apply_crop(&mut self, cx: &mut Context<Self>) {
        let Some(rect) = self.crop_rect.filter(Rect::valid) else {
            self.status = PreviewStatus::Warn("请先拖选裁剪区域".into());
            cx.notify();
            return;
        };
        let Some(base) = self.rgb.as_ref() else {
            return;
        };
        let clamped = rect
            .normalized()
            .clamp_to(base.width as i32, base.height as i32);
        if !clamped.valid() {
            return;
        }
        let cropped = Arc::new(render_crop_to_rgb8(base, clamped, self.history.items()));
        let tiles = rgb8_to_tiles(&cropped, PREVIEW_TILE_W, PREVIEW_TILE_H);
        let overview = build_overview_thumbnail(&cropped, OVERVIEW_MAX_W, OVERVIEW_MAX_H);
        let (cw, ch) = (cropped.width, cropped.height);
        self.reset_edit_state();
        self.editing = true;
        self.zoom = fit_zoom(cw, ch);
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.rgb = Some(cropped);
        self.replace_overview(overview);
        self.replace_tiles(tiles);
        self.status = PreviewStatus::Ok(format!("已裁剪为 {cw}×{ch}").into());
        cx.notify();
    }

    fn toggle_compare_original(&mut self, cx: &mut Context<Self>) {
        if self.history.items().is_empty() {
            return;
        }
        let Some(base) = self.rgb.as_ref().map(Arc::clone) else {
            return;
        };
        self.comparing_original = !self.comparing_original;
        self.clear_draft_patch();
        if self.comparing_original {
            let next = rgb8_to_tiles(&base, PREVIEW_TILE_W, PREVIEW_TILE_H);
            self.replace_tiles(next);
            self.status = PreviewStatus::Info("对比中：当前显示原图（按 \\ 切回批注）".into());
        } else {
            self.rebuild_committed();
            self.status = PreviewStatus::Info("已切回批注视图".into());
        }
        cx.notify();
    }

    fn toggle_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing {
            if self.text_anchor.is_some() {
                self.commit_text(window, cx);
            }
            self.editing = false;
            self.draft = None;
            self.draft_start = None;
            self.clear_draft_patch();
            if let Some(rgb) = self.rgb.as_ref() {
                let count = self.history.items().len();
                self.status = if count == 0 {
                    PreviewStatus::Ok(format!("{}×{}", rgb.width, rgb.height).into())
                } else {
                    PreviewStatus::Ok(
                        format!("{}×{} · 已批注 {count} 处", rgb.width, rgb.height).into(),
                    )
                };
            }
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        let Some(rgb) = self.rgb.as_ref() else {
            self.status = PreviewStatus::Warn("请先载入图片".into());
            cx.notify();
            return;
        };
        if rgb.width.saturating_mul(rgb.height) > MAX_EDIT_PIXELS {
            self.status =
                PreviewStatus::Warn("图片超过 24 MP 安全编辑上限，仅支持浏览与导出".into());
            cx.notify();
            return;
        }
        if self.committed_pixmap.is_none() {
            self.committed_pixmap = Some(pixmap_from_base(rgb));
        }
        self.editing = true;
        self.dragging = false;
        self.drag_last = None;
        self.status = PreviewStatus::Info("编辑中 · 左键标注，滚轮/中键平移，Ctrl+Z 撤销".into());
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn set_tool(&mut self, tool: Tool) {
        self.tool_styles.set(self.tool, self.style);
        self.tool = tool;
        self.style = self.tool_styles.get(tool);
        if tool != Tool::Select {
            self.selected_anno = None;
        }
        self.cropping = false;
        self.crop_start = None;
        self.crop_rect = None;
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

    fn commit_item(&mut self, item: &Annotation) {
        let Some(base) = self.rgb.as_ref() else {
            return;
        };
        self.comparing_original = false;
        let pm = self
            .committed_pixmap
            .get_or_insert_with(|| pixmap_from_base(base));
        draw_annotation_onto(pm, base, item);
        let next = pixmap_to_tiles(pm, PREVIEW_TILE_W, PREVIEW_TILE_H);
        self.replace_tiles(next);
    }

    fn rebuild_committed(&mut self) {
        let Some(base) = self.rgb.as_ref() else {
            return;
        };
        self.comparing_original = false;
        let pm = render_pixmap(base, self.history.items(), None);
        let next = pixmap_to_tiles(&pm, PREVIEW_TILE_W, PREVIEW_TILE_H);
        self.committed_pixmap = Some(pm);
        self.replace_tiles(next);
    }

    fn update_draft_patch(&mut self) {
        let next = self
            .rgb
            .as_ref()
            .zip(self.draft.as_ref())
            .and_then(|(base, item)| render_effect_patch(base, item));
        self.clear_draft_patch();
        self.draft_patch = next;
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

    fn image_draw_origin(&self, w: usize, h: usize) -> (f32, f32) {
        let stage_w = self.stage_geo.width.get();
        let stage_h = self.stage_geo.height.get();
        let (base_x, base_y) = base_origin(w, h, self.zoom, stage_w, stage_h);
        (base_x + self.pan_x, base_y + self.pan_y)
    }

    fn stage_viewport(&self) -> (f32, f32) {
        let w = self.stage_geo.width.get();
        let h = self.stage_geo.height.get();
        (
            if w > 1.0 { w } else { PREVIEW_W as f32 },
            if h > 1.0 { h } else { PREVIEW_H as f32 },
        )
    }

    fn clamp_current_pan(&mut self) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        let (vw, vh) = self.stage_viewport();
        let (px, py) = clamp_pan(
            self.pan_x, self.pan_y, rgb.width, rgb.height, self.zoom, vw, vh,
        );
        self.pan_x = px;
        self.pan_y = py;
    }

    fn zoom_around_center(&mut self, next_zoom: f32) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        let old_zoom = self.zoom.max(0.01);
        let new_zoom = next_zoom.clamp(0.05, 6.0);
        let (stage_w, stage_h) = self.stage_viewport();
        let cx_s = stage_w * 0.5;
        let cy_s = stage_h * 0.5;
        let (old_bx, old_by) = base_origin(rgb.width, rgb.height, old_zoom, stage_w, stage_h);
        let img_x = (cx_s - (old_bx + self.pan_x)) / old_zoom;
        let img_y = (cy_s - (old_by + self.pan_y)) / old_zoom;
        let (new_bx, new_by) = base_origin(rgb.width, rgb.height, new_zoom, stage_w, stage_h);
        self.zoom = new_zoom;
        self.pan_x = cx_s - img_x * new_zoom - new_bx;
        self.pan_y = cy_s - img_y * new_zoom - new_by;
        self.clamp_current_pan();
    }

    fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.pan_y = 0.0;
        self.clamp_current_pan();
        cx.notify();
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        let (vw, vh) = self.stage_viewport();
        let (_, by) = base_origin(rgb.width, rgb.height, self.zoom, vw, vh);
        let dh = rgb.height as f32 * self.zoom;
        self.pan_y = vh - 16.0 - dh - by;
        self.clamp_current_pan();
        cx.notify();
    }

    fn scroll_page(&mut self, dir: f32, cx: &mut Context<Self>) {
        let (_, vh) = self.stage_viewport();
        self.pan_y += dir * vh * 0.85;
        self.clamp_current_pan();
        cx.notify();
    }

    fn jump_from_overview(&mut self, pos_y: f32, cx: &mut Context<Self>) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        let rail_y = self.overview_geo.origin_y.get();
        let rail_h = self.overview_geo.height.get().max(1.0);
        let frac = ((pos_y - rail_y) / rail_h).clamp(0.0, 1.0);
        let (vw, vh) = self.stage_viewport();
        let (_, by) = base_origin(rgb.width, rgb.height, self.zoom, vw, vh);
        let target_img_y = frac * rgb.height as f32;
        self.pan_y = vh * 0.5 - target_img_y * self.zoom - by;
        self.clamp_current_pan();
        cx.notify();
    }

    fn screen_to_image(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let rgb = self.rgb.as_ref()?;
        let (dx, dy) = self.image_draw_origin(rgb.width, rgb.height);
        let ox = self.stage_geo.origin_x.get();
        let oy = self.stage_geo.origin_y.get();
        let ix = (f32::from(pos.x) - ox - dx) / self.zoom.max(0.01);
        let iy = (f32::from(pos.y) - oy - dy) / self.zoom.max(0.01);
        if ix < 0.0 || iy < 0.0 || ix >= rgb.width as f32 || iy >= rgb.height as f32 {
            None
        } else {
            Some((ix, iy))
        }
    }

    fn screen_to_image_clamped(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let rgb = self.rgb.as_ref()?;
        let (dx, dy) = self.image_draw_origin(rgb.width, rgb.height);
        let ox = self.stage_geo.origin_x.get();
        let oy = self.stage_geo.origin_y.get();
        let ix = (f32::from(pos.x) - ox - dx) / self.zoom.max(0.01);
        let iy = (f32::from(pos.y) - oy - dy) / self.zoom.max(0.01);
        Some((
            ix.clamp(0.0, rgb.width.saturating_sub(1) as f32),
            iy.clamp(0.0, rgb.height.saturating_sub(1) as f32),
        ))
    }

    fn pick_color(&mut self, pos: (f32, f32)) {
        let Some(base) = self.rgb.as_ref() else {
            return;
        };
        let x = (pos.0.floor() as isize).clamp(0, base.width.saturating_sub(1) as isize) as usize;
        let y = (pos.1.floor() as isize).clamp(0, base.height.saturating_sub(1) as isize) as usize;
        let [r, g, b] = base.pixel(x, y);
        self.style.color = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
        let hex = format_hex(r, g, b);
        self.status = match io::copy_text(&hex) {
            Ok(()) => PreviewStatus::Ok(format!("已取色并复制 {hex}").into()),
            Err(_) => PreviewStatus::Ok(format!("已取色 {hex}").into()),
        };
    }

    fn exported_image(&self) -> Option<Arc<Rgb8>> {
        let base = self.rgb.as_ref()?;
        if self.history.items().is_empty() {
            return Some(Arc::clone(base));
        }
        let full = Rect::new(0, 0, base.width as i32, base.height as i32);
        Some(Arc::new(render_crop_to_rgb8(
            base,
            full,
            self.history.items(),
        )))
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        match io::paste_image_result() {
            Ok(rgb) => {
                self.reset_edit_state();
                let tiles = rgb8_to_tiles(&rgb, PREVIEW_TILE_W, PREVIEW_TILE_H);
                let overview = build_overview_thumbnail(&rgb, OVERVIEW_MAX_W, OVERVIEW_MAX_H);
                self.zoom = fit_zoom(rgb.width, rgb.height);
                self.pan_x = 0.;
                self.pan_y = 0.;
                self.label = "剪贴板图片".into();
                self.status =
                    PreviewStatus::Ok(format!("已载入 {}×{}", rgb.width, rgb.height).into());
                self.rgb = Some(Arc::new(rgb));
                self.replace_overview(overview);
                self.replace_tiles(tiles);
            }
            Err(err) => {
                self.status = PreviewStatus::Warn(format!("剪贴板无图片：{err}").into());
            }
        }
        cx.notify();
    }

    fn copy_visible(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(base) = self.rgb.as_ref().map(Arc::clone) else {
            return;
        };
        let (vw, vh) = self.stage_viewport();
        let (dx, dy) = self.image_draw_origin(base.width, base.height);
        let Some(rect) = visible_image_rect(base.width, base.height, dx, dy, self.zoom, vw, vh)
        else {
            self.status = PreviewStatus::Warn("当前视口无可见图像区域".into());
            cx.notify();
            return;
        };
        let items = self.history.items().to_vec();
        self.busy = true;
        self.status = PreviewStatus::Info("正在复制可见区域…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let crop = render_crop_to_rgb8(&base, rect, &items);
            io::copy_image(&crop)
                .map(|()| (crop.width, crop.height))
                .map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.status = match result {
                    Ok((cw, ch)) => PreviewStatus::Ok(format!("已复制可见区 {cw}×{ch}").into()),
                    Err(err) => PreviewStatus::Error(format!("复制可见区失败：{err}").into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(img) = self.exported_image() else {
            return;
        };
        let dir = tuojian_core::paths::screenshot_dir();
        let dir = if dir.is_dir() {
            dir
        } else {
            tuojian_core::paths::home()
        };
        let suggested = format!("tuojian-{}.png", tuojian_core::io::timestamp());
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.busy {
                    return;
                }
                this.busy = true;
                this.status = PreviewStatus::Info("正在另存为…".into());
                cx.notify();
                let write_path = dest.clone();
                let task = cx.background_executor().spawn(async move {
                    io::save_image_to_path(&write_path, &img).map_err(|e| e.to_string())
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = match result {
                            Ok(()) => {
                                let name = dest
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| dest.display().to_string());
                                PreviewStatus::Ok(format!("已另存为：{name}").into())
                            }
                            Err(err) => PreviewStatus::Error(format!("另存为失败：{err}").into()),
                        };
                        cx.notify();
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    fn copy_full(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(img) = self.exported_image() else {
            return;
        };
        self.busy = true;
        self.status = PreviewStatus::Info("正在复制至剪贴板…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { io::copy_image(&img).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.status = match result {
                    Ok(()) => PreviewStatus::Ok("已复制全图至剪贴板".into()),
                    Err(err) => PreviewStatus::Error(format!("复制失败：{err}").into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save_full(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(img) = self.exported_image() else {
            return;
        };
        self.busy = true;
        self.status = PreviewStatus::Info("正在落盘保存…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { io::save_image(&img, "tuojian").map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.status = match result {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        PreviewStatus::Ok(format!("已保存：{name}").into())
                    }
                    Err(err) => PreviewStatus::Error(format!("保存失败：{err}").into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn render_edit_bars(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_group = self.tool.group();
        let group_tools = active_group.tools();
        let show_subtools = group_tools.len() > 1;
        let has_attr_bar = show_subtools
            || self.tool.shows_color()
            || self.tool.shows_stroke()
            || self.tool.shows_strength()
            || self.tool == Tool::Step;

        div()
            .w_full()
            .flex_shrink_0()
            .bg(c(PAPER_SLIP))
            .border_b_1()
            .border_color(c(INK_RULE_LIGHT))
            .px(px(14.))
            .py(px(5.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(div().flex().flex_row().items_center().gap(px(2.)).children(
                        ToolGroup::ALL.into_iter().map(|group| {
                            let active = active_group == group;
                            let base_label = if group == ToolGroup::Select {
                                "拖移"
                            } else {
                                group.label()
                            };
                            let has_more = group.tools().len() > 1;
                            let current_tool = if active {
                                self.tool
                            } else {
                                self.group_last_tool[group as usize]
                            };
                            let icon = if group == ToolGroup::Select {
                                IconName::Hand
                            } else {
                                tool_icon(current_tool)
                            };
                            let icon_color = if active {
                                c(CINNABAR)
                            } else {
                                c(INK_SECONDARY)
                            };
                            let tip_label = if has_more {
                                format!("{base_label} · {}", current_tool.label())
                            } else {
                                base_label.to_string()
                            };
                            let tip_key = tool_group_shortcut(group);
                            div()
                                .id(("ptg", group as usize))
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
                                .child(ui_icon(icon, 14.5, icon_color))
                                .when(has_more, |el| {
                                    el.child(div().pt(px(5.)).child(ui_icon(
                                        IconName::ChevronDown,
                                        8.5,
                                        if active { c(CINNABAR) } else { c(INK_MUTED) },
                                    )))
                                })
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .child(tb_icon_action(
                                "pv-undo",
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
                                "pv-redo",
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
                            .child(div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(c(INK_RULE_LIGHT)))
                            .child(tb_icon_action(
                                "pv-clear",
                                IconName::Trash,
                                !self.history.items().is_empty(),
                                "清空批注",
                                None,
                                cx.listener(|this, _, _, cx| {
                                    this.history = History::new();
                                    this.selected_anno = None;
                                    this.rebuild_committed();
                                    cx.notify();
                                }),
                            ))
                            .child(toggle_icon_chip(
                                "pv-crop",
                                IconName::Crop,
                                if self.cropping {
                                    "退出裁剪"
                                } else {
                                    "裁剪"
                                },
                                self.cropping,
                                cx.listener(|this, _, _, cx| this.toggle_cropping(cx)),
                            ))
                            .when(
                                self.cropping && self.crop_rect.is_some_and(|r| r.valid()),
                                |row| {
                                    row.child(tb_action(
                                        "pv-crop-apply",
                                        "应用裁剪",
                                        true,
                                        cx.listener(|this, _, _, cx| this.apply_crop(cx)),
                                    ))
                                },
                            )
                            .when(!self.history.items().is_empty(), |row| {
                                row.child(toggle_icon_chip(
                                    "pv-compare",
                                    IconName::Eye,
                                    if self.comparing_original {
                                        "原图中"
                                    } else {
                                        "对比原图"
                                    },
                                    self.comparing_original,
                                    cx.listener(|this, _, _, cx| this.toggle_compare_original(cx)),
                                ))
                            }),
                    ),
            )
            .when(has_attr_bar, |col| {
                col.child(
                    div()
                        .pt(px(4.))
                        .border_t_1()
                        .border_color(c(INK_RULE_LIGHT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .when(show_subtools, |bar| {
                            bar.child(div().flex().flex_row().items_center().gap(px(4.)).children(
                                group_tools.iter().copied().map(|tool| {
                                    let active = self.tool == tool;
                                    toggle_icon_chip(
                                        ("pts", tool as usize),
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
                            ))
                        })
                        .when(self.tool.shows_color(), |bar| {
                            bar.child(div().flex().items_center().gap(px(4.)).children(
                                PALETTE.into_iter().map(|(hex, _)| {
                                    let active = self.style.color == hex;
                                    div()
                                        .id(("ppal", hex as usize))
                                        .cursor_pointer()
                                        .w(px(17.))
                                        .h(px(17.))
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
                                        (4 + (self.style.stroke_width as usize / 2)).clamp(4, 18)
                                    )
                                } else {
                                    format!("粗细 {:.0}", self.style.stroke_width)
                                };
                                bar.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(tb_action(
                                            "psz-minus",
                                            "−",
                                            true,
                                            cx.listener(move |this, _, _, cx| {
                                                if is_text {
                                                    this.style.font_size =
                                                        (this.style.font_size - 2.0).max(14.0);
                                                } else {
                                                    this.style.stroke_width =
                                                        (this.style.stroke_width - 1.0).max(1.0);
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
                                            "psz-plus",
                                            "+",
                                            true,
                                            cx.listener(move |this, _, _, cx| {
                                                if is_text {
                                                    this.style.font_size =
                                                        (this.style.font_size + 2.0).min(72.0);
                                                } else {
                                                    this.style.stroke_width =
                                                        (this.style.stroke_width + 1.0).min(24.0);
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
                                        "popt-fill",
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
                                            "popt-round",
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
                                            .child(format!("下枚序号：{}", self.history.next_step)),
                                    )
                                    .child(tb_action(
                                        "pstep-reset",
                                        "归壹",
                                        true,
                                        cx.listener(|this, _, _, cx| {
                                            this.history.reset_step();
                                            cx.notify();
                                        }),
                                    )),
                            )
                        }),
                )
            })
    }
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.stale_images.drain(..) {
            let _ = window.drop_image(old);
        }
        if self.text_pending_focus {
            self.text_pending_focus = false;
            let fh = self.text_editor.read(cx).focus_handle(cx);
            fh.focus(window, cx);
        }

        let image_info = self
            .rgb
            .as_ref()
            .filter(|_| !self.tiles.is_empty())
            .map(|rgb| (rgb.width, rgb.height));

        let status_el = match &self.status {
            PreviewStatus::Ok(s) => status_stamp(s.clone(), JADE, JADE_WASH).into_any_element(),
            PreviewStatus::Warn(s) => status_stamp(s.clone(), OCHRE, OCHRE_WASH).into_any_element(),
            PreviewStatus::Info(s) => {
                status_stamp(s.clone(), INDIGO, INDIGO_WASH).into_any_element()
            }
            PreviewStatus::Error(s) => {
                status_stamp(s.clone(), CINNABAR, SEAL_WASH).into_any_element()
            }
        };

        // 顶栏移除「识字」，原位放置「编辑」开关，不增加顶栏拥挤度。
        let toolbar = div()
            .w_full()
            .flex_shrink_0()
            .px(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(c(INK_RULE_LIGHT))
            .bg(c(PAPER_SLIP))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(mini_seal("展卷"))
                    .child(
                        div()
                            .font_family(FONT_SERIF)
                            .text_size(px(13.))
                            .text_color(c(INK_PRIMARY))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(self.label.clone()),
                    )
                    .child(status_el),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .child(tb_icon_action(
                        "pv-open",
                        IconName::FolderOpen,
                        !self.loading,
                        "打开图片",
                        Some("Ctrl+O"),
                        cx.listener(|this, _, _, cx| this.open_file_dialog(cx)),
                    ))
                    .child(carved_icon_button(
                        "pv-paste",
                        IconName::ClipboardPaste,
                        "粘贴",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| this.paste_clipboard(cx)),
                    ))
                    .child(carved_icon_button(
                        "pv-edit",
                        if self.editing {
                            IconName::Check
                        } else {
                            IconName::PenLine
                        },
                        if self.editing { "完成" } else { "编辑" },
                        if self.editing {
                            SlipButtonKind::SealPrimary
                        } else {
                            SlipButtonKind::PaperSecondary
                        },
                        cx.listener(|this, _, window, cx| this.toggle_editing(window, cx)),
                    ))
                    .child(carved_icon_button(
                        "pv-pin",
                        IconName::Pin,
                        "钉图",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, _, cx| {
                            if let Some(rgb) = this.exported_image() {
                                crate::pin::open_pin_image(rgb, cx);
                            }
                        }),
                    ))
                    .child(tb_icon_action(
                        "pv-copy-vis",
                        IconName::Scan,
                        self.rgb.is_some() && !self.busy,
                        "复制可见区域",
                        Some("Ctrl+Shift+C"),
                        cx.listener(|this, _, _, cx| this.copy_visible(cx)),
                    ))
                    .child(carved_icon_button(
                        "pv-copy",
                        IconName::Copy,
                        "复制",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, _, cx| this.copy_full(cx)),
                    ))
                    .child(tb_icon_action(
                        "pv-save-as",
                        IconName::Save,
                        self.rgb.is_some() && !self.busy,
                        "另存为",
                        Some("Ctrl+Shift+S"),
                        cx.listener(|this, _, _, cx| this.save_as(cx)),
                    ))
                    .child(carved_button(
                        "pv-save",
                        "落盘",
                        if self.editing {
                            SlipButtonKind::PaperSecondary
                        } else {
                            SlipButtonKind::SealPrimary
                        },
                        cx.listener(|this, _, _, cx| this.save_full(cx)),
                    )),
            );

        let stage_geo_probe = Rc::clone(&self.stage_geo);
        let stage_cursor = if self.editing && self.tool != Tool::Select {
            CursorStyle::Crosshair
        } else {
            CursorStyle::OpenHand
        };
        let stage = div()
            .id("preview-stage")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .bg(c(STAGE_BG))
            .cursor(stage_cursor)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    this.load_path(path.clone(), cx);
                }
            }))
            // 记录真实视口原点与宽高，确保缩放居中及编辑坐标映射严丝合缝。
            .child(
                canvas(
                    move |bounds, _, _| {
                        stage_geo_probe.origin_x.set(f32::from(bounds.origin.x));
                        stage_geo_probe.origin_y.set(f32::from(bounds.origin.y));
                        stage_geo_probe
                            .width
                            .set(f32::from(bounds.size.width).max(1.0));
                        stage_geo_probe
                            .height
                            .set(f32::from(bounds.size.height).max(1.0));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let (dx, dy) = match ev.delta {
                    ScrollDelta::Lines(p) => (p.x, p.y),
                    ScrollDelta::Pixels(p) => (f32::from(p.x) / 36.0, f32::from(p.y) / 36.0),
                };
                if ev.modifiers.control {
                    let old_zoom = this.zoom.max(0.01);
                    let factor = if dy > 0. { 1.12 } else { 0.89 };
                    let new_zoom = (old_zoom * factor).clamp(0.05, 6.0);
                    if let Some(rgb) = &this.rgb {
                        // 锚定鼠标指针下方像素：缩放前后该像素在视口内保持不动。
                        let stage_w = this.stage_geo.width.get();
                        let stage_h = this.stage_geo.height.get();
                        let ox = this.stage_geo.origin_x.get();
                        let oy = this.stage_geo.origin_y.get();
                        let px_in_stage = f32::from(ev.position.x) - ox;
                        let py_in_stage = f32::from(ev.position.y) - oy;
                        let (old_dx, old_dy) = this.image_draw_origin(rgb.width, rgb.height);
                        let img_x = (px_in_stage - old_dx) / old_zoom;
                        let img_y = (py_in_stage - old_dy) / old_zoom;
                        let new_base_x = ((stage_w - rgb.width as f32 * new_zoom) * 0.5).max(16.0);
                        let new_base_y = if rgb.height > rgb.width * 2 {
                            16.0
                        } else {
                            ((stage_h - rgb.height as f32 * new_zoom) * 0.5).max(16.0)
                        };
                        this.pan_x = px_in_stage - img_x * new_zoom - new_base_x;
                        this.pan_y = py_in_stage - img_y * new_zoom - new_base_y;
                    }
                    this.zoom = new_zoom;
                } else if ev.modifiers.shift {
                    this.pan_x += dy * 48.0;
                } else {
                    this.pan_x += dx * 48.0;
                    this.pan_y += dy * 48.0;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.dragging = true;
                    this.drag_last = Some(ev.position);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    this.dragging = false;
                    this.drag_last = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if !this.editing {
                        this.dragging = true;
                        this.drag_last = Some(ev.position);
                        cx.notify();
                        return;
                    }
                    if this.text_anchor.is_some() {
                        this.commit_text(window, cx);
                        return;
                    }
                    if this.cropping {
                        if let Some(pos) = this.screen_to_image(ev.position) {
                            this.crop_start = Some(pos);
                            this.crop_rect = Some(Rect::new(pos.0 as i32, pos.1 as i32, 0, 0));
                            cx.notify();
                        }
                        return;
                    }
                    if this.tool == Tool::Select {
                        if let Some(pos) = this.screen_to_image(ev.position)
                            && let Some(hit_idx) = this.history.hit_test_top(pos)
                        {
                            this.selected_anno = Some(hit_idx);
                            if ev.click_count >= 2
                                && let Some(Annotation::Text {
                                    pos: tpos, text, ..
                                }) = this.history.items().get(hit_idx).cloned()
                            {
                                this.editing_text_idx = Some(hit_idx);
                                this.text_anchor = Some(tpos);
                                this.text_editor
                                    .update(cx, |s, cx| s.set_value(text, window, cx));
                                this.text_pending_focus = true;
                            } else {
                                this.history.checkpoint();
                                this.dragging_anno = Some((hit_idx, pos));
                            }
                            cx.notify();
                            return;
                        }
                        this.selected_anno = None;
                        this.dragging = true;
                        this.drag_last = Some(ev.position);
                        cx.notify();
                        return;
                    }
                    let Some(pos) = this.screen_to_image(ev.position) else {
                        return;
                    };
                    if this.tool == Tool::Eyedropper {
                        this.pick_color(pos);
                        cx.notify();
                        return;
                    }
                    if this.tool == Tool::Step {
                        let num = this.history.next_step;
                        let item = Annotation::Step {
                            center: pos,
                            number: num,
                            color: this.style.color,
                            radius: (12.0 + this.style.stroke_width * 0.6).clamp(13.0, 22.0),
                        };
                        this.commit_item(&item);
                        this.history.push(item);
                        cx.notify();
                        return;
                    }
                    if this.tool == Tool::Text {
                        this.text_anchor = Some(pos);
                        this.text_pending_focus = true;
                        cx.notify();
                        return;
                    }
                    this.draft_start = Some(pos);
                    this.draft = make_initial_draft_for(this.tool, this.style, pos);
                    this.update_draft_patch();
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overview_dragging = false;
                    if this.crop_start.take().is_some() {
                        if this.crop_rect.is_some_and(|r| r.w < 4 || r.h < 4) {
                            this.crop_rect = None;
                        }
                        cx.notify();
                        return;
                    }
                    if this.dragging_anno.take().is_some() {
                        cx.notify();
                        return;
                    }
                    if this.dragging {
                        this.dragging = false;
                        this.drag_last = None;
                        cx.notify();
                        return;
                    }
                    if this.draft_start.take().is_some() {
                        this.clear_draft_patch();
                        if let Some(item) = this.draft.take() {
                            this.commit_item(&item);
                            this.history.push(item);
                        }
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.overview_dragging {
                    this.jump_from_overview(f32::from(ev.position.y), cx);
                    return;
                }
                if let Some(start) = this.crop_start
                    && let Some(pos) = this.screen_to_image_clamped(ev.position)
                {
                    let r = Rect::new(
                        start.0.round() as i32,
                        start.1.round() as i32,
                        (pos.0 - start.0).round() as i32,
                        (pos.1 - start.1).round() as i32,
                    )
                    .normalized();
                    this.crop_rect = Some(r);
                    cx.notify();
                    return;
                }
                if let Some((idx, last)) = this.dragging_anno
                    && let Some(pos) = this.screen_to_image_clamped(ev.position)
                {
                    let dx = pos.0 - last.0;
                    let dy = pos.1 - last.1;
                    if dx.abs() > 0.0 || dy.abs() > 0.0 {
                        if let Some(item) = this.history.items_mut().get_mut(idx) {
                            item.translate(dx, dy);
                        }
                        this.dragging_anno = Some((idx, pos));
                        this.rebuild_committed();
                        cx.notify();
                    }
                    return;
                }
                if this.dragging {
                    if let Some(last) = this.drag_last {
                        this.pan_x += f32::from(ev.position.x - last.x);
                        this.pan_y += f32::from(ev.position.y - last.y);
                    }
                    this.drag_last = Some(ev.position);
                    cx.notify();
                    return;
                }
                if let Some(start) = this.draft_start
                    && let Some(pos) = this.screen_to_image_clamped(ev.position)
                {
                    let end = if ev.modifiers.shift && matches!(this.tool, Tool::Line | Tool::Arrow)
                    {
                        snap_angle(start, pos)
                    } else {
                        pos
                    };
                    update_draft_item(&mut this.draft, start, end);
                    if matches!(
                        this.draft,
                        Some(Annotation::Mosaic { .. } | Annotation::Blur { .. })
                    ) {
                        this.update_draft_patch();
                    }
                    cx.notify();
                }
            }))
            .when_some(image_info, |st, (w, h)| {
                let dw = w as f32 * self.zoom;
                let dh = h as f32 * self.zoom;
                let (draw_x, draw_y) = self.image_draw_origin(w, h);
                let stage_w = self.stage_geo.width.get();
                let stage_h = self.stage_geo.height.get();
                let view_w = if stage_w > 1.0 {
                    stage_w
                } else {
                    PREVIEW_W as f32
                };
                let view_h = if stage_h > 1.0 {
                    stage_h
                } else {
                    PREVIEW_H as f32
                };
                let visible_tiles: Vec<_> = self
                    .tiles
                    .iter()
                    .filter(|tile| {
                        tile_intersects_viewport(
                            (tile.x, tile.y, tile.w, tile.h),
                            (draw_x, draw_y),
                            self.zoom,
                            (view_w, view_h, TILE_OVERSCAN_PX),
                        )
                    })
                    .map(|tile| {
                        let pad_r = if tile.x + tile.w < w { 0.5 } else { 0.0 };
                        let pad_b = if tile.y + tile.h < h { 0.5 } else { 0.0 };
                        div()
                            .absolute()
                            .left(px(tile.x as f32 * self.zoom))
                            .top(px(tile.y as f32 * self.zoom))
                            .w(px(tile.w as f32 * self.zoom + pad_r))
                            .h(px(tile.h as f32 * self.zoom + pad_b))
                            .child(img(tile.tex.clone()).size_full())
                    })
                    .collect();
                st.child(
                    div()
                        .absolute()
                        .left(px(draw_x))
                        .top(px(draw_y))
                        .w(px(dw))
                        .h(px(dh))
                        .children(visible_tiles)
                        .when_some(self.draft_patch.clone(), |layer, (pr, ptex)| {
                            layer.child(
                                img(ptex)
                                    .absolute()
                                    .left(px(pr.x as f32 * self.zoom))
                                    .top(px(pr.y as f32 * self.zoom))
                                    .w(px(pr.w as f32 * self.zoom))
                                    .h(px(pr.h as f32 * self.zoom)),
                            )
                        })
                        .when_some(self.draft.clone(), |layer, draft| {
                            layer.child(render_draft_overlay_scaled(draft, self.zoom))
                        })
                        .when_some(
                            self.selected_anno
                                .and_then(|idx| self.history.items().get(idx))
                                .map(Annotation::bounds)
                                .filter(Rect::valid),
                            |layer, b| {
                                layer.child(
                                    div()
                                        .absolute()
                                        .left(px(b.x as f32 * self.zoom - 2.))
                                        .top(px(b.y as f32 * self.zoom - 2.))
                                        .w(px(b.w as f32 * self.zoom + 4.))
                                        .h(px(b.h as f32 * self.zoom + 4.))
                                        .border_1()
                                        .border_color(c(CINNABAR))
                                        .bg(hsla(0.02, 0.70, 0.44, 0.08)),
                                )
                            },
                        )
                        .when_some(self.crop_rect.filter(Rect::valid), |layer, cr| {
                            layer.child(
                                div()
                                    .absolute()
                                    .left(px(cr.x as f32 * self.zoom))
                                    .top(px(cr.y as f32 * self.zoom))
                                    .w(px(cr.w as f32 * self.zoom))
                                    .h(px(cr.h as f32 * self.zoom))
                                    .border_2()
                                    .border_color(c(CINNABAR))
                                    .bg(hsla(0.02, 0.72, 0.44, 0.12)),
                            )
                        })
                        .when_some(self.text_anchor, |layer, (tx, ty)| {
                            layer.child(
                                div()
                                    .id("pv-text-inline-box")
                                    .absolute()
                                    .left(px((tx * self.zoom).clamp(8., (dw - 268.).max(8.))))
                                    .top(px((ty * self.zoom).clamp(8., (dh - 44.).max(8.))))
                                    .w(px(260.))
                                    .rounded(px(2.))
                                    .bg(c(PAPER_SLIP))
                                    .border_1()
                                    .border_color(c(CINNABAR))
                                    .shadow(slip_shadows())
                                    .px(px(6.))
                                    .py(px(3.))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        Input::new(&self.text_editor)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false),
                                    ),
                            )
                        }),
                )
            })
            .when(self.tiles.is_empty() && !self.loading, |st| {
                st.flex().items_center().justify_center().child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(14.))
                        .text_color(c(INK_MUTED))
                        .child("未载入画卷 · 可点「打开」「粘贴」或直接拖入图片"),
                )
            })
            // 右侧长图概览轨（窄窗或一屏放得下时自动隐藏）
            .when_some(
                image_info.zip(self.overview.clone()).filter(|((_, h), _)| {
                    let (vw, vh) = self.stage_viewport();
                    vw >= OVERVIEW_MIN_STAGE_W && (*h as f32 * self.zoom) > vh * 1.05
                }),
                |st, ((w, h), (ow, oh, otex))| {
                    let (_, vh) = self.stage_viewport();
                    let (_, draw_y) = self.image_draw_origin(w, h);
                    let max_rail_h = (vh - 88.0).clamp(120.0, 560.0);
                    let rail_scale = (max_rail_h / oh as f32).min(1.0);
                    let rail_w = (ow as f32 * rail_scale).max(28.0);
                    let rail_h = (oh as f32 * rail_scale).max(48.0);
                    let (band_top, band_h) =
                        overview_viewport_band(h, draw_y, self.zoom, vh, rail_h);
                    let ov_probe = Rc::clone(&self.overview_geo);
                    st.child(
                        div()
                            .id("pv-overview-rail")
                            .absolute()
                            .right(px(14.))
                            .top(px(14.))
                            .p(px(3.))
                            .rounded(px(2.))
                            .bg(c(PAPER_SLIP))
                            .border_1()
                            .border_color(c(INK_WOODBLOCK))
                            .shadow(slip_shadows())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    this.overview_dragging = true;
                                    this.jump_from_overview(f32::from(ev.position.y), cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                if this.overview_dragging {
                                    this.jump_from_overview(f32::from(ev.position.y), cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if this.overview_dragging {
                                        this.overview_dragging = false;
                                        cx.stop_propagation();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w(px(rail_w))
                                    .h(px(rail_h))
                                    .overflow_hidden()
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                ov_probe.origin_y.set(f32::from(bounds.origin.y));
                                                ov_probe
                                                    .height
                                                    .set(f32::from(bounds.size.height).max(1.0));
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(img(otex).size_full())
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(0.))
                                            .right(px(0.))
                                            .top(px(band_top))
                                            .h(px(band_h))
                                            .border_1()
                                            .border_color(c(CINNABAR))
                                            .bg(hsla(0.02, 0.72, 0.44, 0.14)),
                                    ),
                            ),
                    )
                },
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(12.))
                    .right(px(14.))
                    .rounded(px(2.))
                    .bg(c(PAPER_SLIP))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .shadow(slip_shadows())
                    .px(px(8.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(carved_button(
                        "pv-zo",
                        "−",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| {
                            this.zoom = (this.zoom * 0.8).clamp(0.05, 6.0);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(c(INK_PRIMARY))
                            .child(format!("{:.0}%", self.zoom * 100.)),
                    )
                    .child(carved_button(
                        "pv-zi",
                        "+",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| {
                            this.zoom = (this.zoom * 1.25).clamp(0.05, 6.0);
                            cx.notify();
                        }),
                    ))
                    .child(carved_button(
                        "pv-fit",
                        "适应",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| {
                            if let Some(rgb) = &this.rgb {
                                this.zoom = fit_zoom(rgb.width, rgb.height);
                            }
                            this.pan_x = 0.;
                            this.pan_y = 0.;
                            cx.notify();
                        }),
                    ))
                    .child(carved_button(
                        "pv-100",
                        "1:1",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| {
                            this.zoom = 1.0;
                            this.pan_x = 0.;
                            this.pan_y = 0.;
                            cx.notify();
                        }),
                    )),
            );

        let body = div()
            .flex()
            .flex_col()
            .size_full()
            .child(toolbar)
            .when(self.editing, |col| col.child(self.render_edit_bars(cx)))
            .child(stage);

        wusilan_window_shell(
            self.paper_bg.clone(),
            "展卷 · Tuojian",
            "画卷查看器",
            body,
            |_, window, _| {
                window.remove_window();
            },
        )
        .track_focus(&self.focus_handle)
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
                    if this.cropping {
                        this.toggle_cropping(cx);
                    } else if this.editing {
                        this.toggle_editing(window, cx);
                    } else {
                        window.remove_window();
                    }
                    cx.stop_propagation();
                }
                "enter" if this.cropping && this.crop_rect.is_some_and(|r| r.valid()) => {
                    this.apply_crop(cx);
                    cx.stop_propagation();
                }
                "delete" | "backspace" if this.editing => {
                    if let Some(idx) = this.selected_anno.take()
                        && this.history.remove_at(idx).is_some()
                    {
                        this.rebuild_committed();
                        cx.notify();
                        cx.stop_propagation();
                    }
                }
                "up" | "down" | "left" | "right" if this.editing => {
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
                "q" if !this.editing => {
                    window.remove_window();
                    cx.stop_propagation();
                }
                "z" if ctrl && shift && this.editing => {
                    if this.history.redo() {
                        this.selected_anno = None;
                        this.rebuild_committed();
                        cx.notify();
                    }
                }
                "z" if ctrl && this.editing => {
                    if this.history.undo() {
                        this.selected_anno = None;
                        this.rebuild_committed();
                        cx.notify();
                    }
                }
                "y" if ctrl && this.editing => {
                    if this.history.redo() {
                        this.selected_anno = None;
                        this.rebuild_committed();
                        cx.notify();
                    }
                }
                "c" if ctrl && shift => this.copy_visible(cx),
                "c" if ctrl => this.copy_full(cx),
                "s" if ctrl && shift => this.save_as(cx),
                "s" if ctrl => this.save_full(cx),
                "o" if ctrl => this.open_file_dialog(cx),
                "home" => this.scroll_to_top(cx),
                "end" => this.scroll_to_bottom(cx),
                "pageup" => this.scroll_page(1.0, cx),
                "pagedown" => this.scroll_page(-1.0, cx),
                "=" | "+" => {
                    this.zoom_around_center(this.zoom * 1.25);
                    cx.notify();
                }
                "-" | "_" => {
                    this.zoom_around_center(this.zoom * 0.8);
                    cx.notify();
                }
                "0" => {
                    if let Some(rgb) = &this.rgb {
                        this.zoom = fit_zoom(rgb.width, rgb.height);
                    }
                    this.pan_x = 0.;
                    this.pan_y = 0.;
                    cx.notify();
                }
                "\\" if !this.history.items().is_empty() => this.toggle_compare_original(cx),
                "1" if this.editing => {
                    this.activate_group(ToolGroup::Select, false);
                    cx.notify();
                }
                "2" if this.editing => {
                    this.activate_group(ToolGroup::Brush, true);
                    cx.notify();
                }
                "3" if this.editing => {
                    this.activate_group(ToolGroup::Line, true);
                    cx.notify();
                }
                "4" if this.editing => {
                    this.activate_group(ToolGroup::Shape, true);
                    cx.notify();
                }
                "5" if this.editing => {
                    this.activate_group(ToolGroup::Mark, true);
                    cx.notify();
                }
                "6" if this.editing => {
                    this.activate_group(ToolGroup::Redact, true);
                    cx.notify();
                }
                "7" if this.editing => {
                    this.activate_group(ToolGroup::Pick, false);
                    cx.notify();
                }
                _ => {}
            }
        }))
    }
}

fn tile_intersects_viewport(
    tile_rect: (usize, usize, usize, usize),
    draw_origin: (f32, f32),
    zoom: f32,
    viewport: (f32, f32, f32),
) -> bool {
    let (tx, ty, tw, th) = tile_rect;
    let (draw_x, draw_y) = draw_origin;
    let (view_w, view_h, overscan) = viewport;
    let left = draw_x + tx as f32 * zoom;
    let right = left + tw as f32 * zoom;
    let top = draw_y + ty as f32 * zoom;
    let bottom = top + th as f32 * zoom;
    right >= -overscan
        && left <= view_w + overscan
        && bottom >= -overscan
        && top <= view_h + overscan
}

fn fit_zoom(w: usize, h: usize) -> f32 {
    if w == 0 || h == 0 {
        return 1.0;
    }
    let avail_w = (PREVIEW_W as f32 - 110.0).max(200.0);
    let avail_h = (PREVIEW_H as f32 - 180.0).max(200.0);
    if h > w * 2 {
        (avail_w / w as f32).clamp(0.1, 1.0)
    } else {
        (avail_w / w as f32).min(avail_h / h as f32).clamp(0.1, 1.0)
    }
}

fn base_origin(w: usize, h: usize, zoom: f32, stage_w: f32, stage_h: f32) -> (f32, f32) {
    let dw = w as f32 * zoom;
    let dh = h as f32 * zoom;
    let base_x = ((stage_w - dw) * 0.5).max(16.0);
    let base_y = if h > w * 2 {
        16.0
    } else {
        ((stage_h - dh) * 0.5).max(16.0)
    };
    (base_x, base_y)
}

fn clamp_pan(
    pan_x: f32,
    pan_y: f32,
    w: usize,
    h: usize,
    zoom: f32,
    stage_w: f32,
    stage_h: f32,
) -> (f32, f32) {
    let (bx, by) = base_origin(w, h, zoom, stage_w, stage_h);
    let dw = w as f32 * zoom;
    let dh = h as f32 * zoom;
    let px = if dw <= stage_w - 32.0 {
        0.0
    } else {
        let min_pan_x = stage_w - 16.0 - dw - bx;
        let max_pan_x = 16.0 - bx;
        pan_x.clamp(min_pan_x, max_pan_x)
    };
    let py = if dh <= stage_h - 32.0 {
        0.0
    } else {
        let min_pan_y = stage_h - 16.0 - dh - by;
        let max_pan_y = 16.0 - by;
        pan_y.clamp(min_pan_y, max_pan_y)
    };
    (px, py)
}

fn visible_image_rect(
    w: usize,
    h: usize,
    draw_x: f32,
    draw_y: f32,
    zoom: f32,
    stage_w: f32,
    stage_h: f32,
) -> Option<Rect> {
    if w == 0 || h == 0 || zoom <= 0.0 {
        return None;
    }
    let left = ((0.0 - draw_x) / zoom).floor().max(0.0) as i32;
    let top = ((0.0 - draw_y) / zoom).floor().max(0.0) as i32;
    let right = ((stage_w - draw_x) / zoom).ceil().min(w as f32) as i32;
    let bottom = ((stage_h - draw_y) / zoom).ceil().min(h as f32) as i32;
    let rect = Rect::new(left, top, right - left, bottom - top);
    rect.valid().then_some(rect)
}

fn overview_viewport_band(
    h: usize,
    draw_y: f32,
    zoom: f32,
    stage_h: f32,
    rail_h: f32,
) -> (f32, f32) {
    if h == 0 || zoom <= 0.0 || rail_h <= 0.0 {
        return (0.0, rail_h.max(1.0));
    }
    let hf = h as f32;
    let vis_top = ((-draw_y) / zoom).clamp(0.0, hf);
    let vis_bot = ((stage_h - draw_y) / zoom).clamp(0.0, hf);
    let band_top = (vis_top / hf) * rail_h;
    let band_h = (((vis_bot - vis_top) / hf) * rail_h)
        .max(12.0)
        .min(rail_h - band_top.min(rail_h));
    (
        band_top.clamp(0.0, (rail_h - band_h).max(0.0)),
        band_h.max(1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::{clamp_pan, overview_viewport_band, tile_intersects_viewport, visible_image_rect};
    use tuojian_core::Rect;

    #[test]
    fn viewport_culling_mounts_only_visible_and_overscan_tiles() {
        // 1080x10000 竖长图，缩放 1.0，视口 1080x700，顶部对齐。
        let vp = (1080.0, 700.0, 160.0);
        assert!(tile_intersects_viewport(
            (0, 0, 1080, 2048),
            (0.0, 0.0),
            1.0,
            vp
        ));
        assert!(!tile_intersects_viewport(
            (0, 2048, 1080, 2048),
            (0.0, 0.0),
            1.0,
            vp
        ));
        // 滚到第二块附近时应提前挂载（overscan=160）。
        assert!(tile_intersects_viewport(
            (0, 2048, 1080, 2048),
            (0.0, -1250.0),
            1.0,
            vp
        ));
    }

    #[test]
    fn visible_rect_and_overview_band_track_scroll_accurately() {
        let vis = visible_image_rect(1000, 5000, 40.0, -1000.0, 1.0, 1080.0, 600.0);
        assert_eq!(vis, Some(Rect::new(0, 1000, 1000, 600)));

        let (top, height) = overview_viewport_band(5000, -1000.0, 1.0, 600.0, 500.0);
        assert!((top - 100.0).abs() < 0.5);
        assert!((height - 60.0).abs() < 0.5);

        let (_, py) = clamp_pan(0.0, -99999.0, 1000, 5000, 1.0, 1080.0, 600.0);
        assert!((py - (600.0 - 16.0 - 5000.0 - 16.0)).abs() < 0.5);
    }
}
