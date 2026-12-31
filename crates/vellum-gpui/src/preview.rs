//! 独立宣纸图片查看器（Batch 1 · 支持 19MP 超长图流畅缩放拖动）。

use crate::paper_texture::{build_paper_texture, rgb8_to_render_image};
use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INDIGO, INDIGO_WASH, INK_MUTED, INK_RULE_LIGHT, INK_WOODBLOCK,
    JADE, JADE_WASH, OCHRE, OCHRE_WASH, PAPER_SLIP, SEAL_WASH, STAGE_BG, c, slip_shadows,
};
use crate::widgets::{
    SlipButtonKind, carved_button, mini_seal, status_stamp, wusilan_window_shell,
};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use vellum_core::{Rgb8, io};

pub const PREVIEW_W: u32 = 1080;
pub const PREVIEW_H: u32 = 740;

#[derive(Clone)]
enum PreviewStatus {
    Info(SharedString),
    Ok(SharedString),
    Warn(SharedString),
    Error(SharedString),
}

pub fn open_preview_path(path: PathBuf, cx: &mut App) {
    let app_id = unique_window_id("preview");
    let title = "Vellum · 展卷".to_string();
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|cx| PreviewView::from_path(path, window, cx))
    })
    .detach();
}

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
    let title = "Vellum · 展卷".to_string();
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    let task = gpui_kit::open_window(options, cx, move |_, cx| {
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|_| PreviewView::from_rgb_with_notice(image, label, notice))
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

pub fn open_preview_empty(cx: &mut App) {
    let app_id = unique_window_id("preview");
    let title = "Vellum · 展卷".to_string();
    let options = floating_options(app_id.clone(), PREVIEW_W, PREVIEW_H, false, true, cx);
    gpui_kit::open_window(options, cx, move |_, cx| {
        float_self_soon(app_id, title, PREVIEW_W, PREVIEW_H);
        cx.new(|_| PreviewView::empty())
    })
    .detach();
}

struct PreviewView {
    paper_bg: Arc<RenderImage>,
    label: SharedString,
    rgb: Option<Arc<Rgb8>>,
    tex: Option<Arc<RenderImage>>,
    loading: bool,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    dragging: bool,
    drag_last: Option<Point<Pixels>>,
    status: PreviewStatus,
}

impl PreviewView {
    fn empty() -> Self {
        Self {
            paper_bg: build_paper_texture(PREVIEW_W, PREVIEW_H),
            label: "暂无图片".into(),
            rgb: None,
            tex: None,
            loading: false,
            zoom: 1.0,
            pan_x: 0.,
            pan_y: 0.,
            dragging: false,
            drag_last: None,
            status: PreviewStatus::Info("点击「粘贴」从剪贴板读入图片，或带路径启动".into()),
        }
    }

    fn from_rgb_with_notice(rgb: Arc<Rgb8>, label: String, notice: Option<String>) -> Self {
        let tex = rgb8_to_render_image(&rgb);
        let zoom = fit_zoom(rgb.width, rgb.height);
        let status = match notice {
            Some(msg) if !msg.trim().is_empty() => PreviewStatus::Warn(msg.into()),
            _ => PreviewStatus::Ok(format!("{}×{}", rgb.width, rgb.height).into()),
        };
        Self {
            paper_bg: build_paper_texture(PREVIEW_W, PREVIEW_H),
            label: label.into(),
            status,
            rgb: Some(rgb),
            tex: Some(tex),
            loading: false,
            zoom,
            pan_x: 0.,
            pan_y: 0.,
            dragging: false,
            drag_last: None,
        }
    }

    fn from_path(path: PathBuf, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let mut view = Self {
            paper_bg: build_paper_texture(PREVIEW_W, PREVIEW_H),
            label: name.into(),
            rgb: None,
            tex: None,
            loading: true,
            zoom: 1.0,
            pan_x: 0.,
            pan_y: 0.,
            dragging: false,
            drag_last: None,
            status: PreviewStatus::Info("正在解码图片…".into()),
        };
        let task = cx.background_executor().spawn(async move {
            let rgb = Rgb8::load(&path)?;
            let tex = rgb8_to_render_image(&rgb);
            Ok::<_, String>((Arc::new(rgb), tex))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((rgb, tex)) => {
                        this.zoom = fit_zoom(rgb.width, rgb.height);
                        this.status =
                            PreviewStatus::Ok(format!("{}×{}", rgb.width, rgb.height).into());
                        this.rgb = Some(rgb);
                        this.tex = Some(tex);
                    }
                    Err(err) => {
                        this.status = PreviewStatus::Error(format!("打开失败：{err}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        view.dragging = false;
        view
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        match io::paste_image_result() {
            Ok(rgb) => {
                let tex = rgb8_to_render_image(&rgb);
                self.zoom = fit_zoom(rgb.width, rgb.height);
                self.pan_x = 0.;
                self.pan_y = 0.;
                self.label = "剪贴板图片".into();
                self.status =
                    PreviewStatus::Ok(format!("已载入 {}×{}", rgb.width, rgb.height).into());
                self.rgb = Some(Arc::new(rgb));
                self.tex = Some(tex);
            }
            Err(err) => {
                self.status = PreviewStatus::Warn(format!("剪贴板无图片：{err}").into());
            }
        }
        cx.notify();
    }

    fn copy_full(&mut self, cx: &mut Context<Self>) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        match io::copy_image(rgb) {
            Ok(()) => self.status = PreviewStatus::Ok("已复制全图至剪贴板".into()),
            Err(err) => self.status = PreviewStatus::Error(format!("复制失败：{err}").into()),
        }
        cx.notify();
    }

    fn save_full(&mut self, cx: &mut Context<Self>) {
        let Some(rgb) = self.rgb.as_ref() else {
            return;
        };
        match io::save_image(rgb, "vellum") {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                self.status = PreviewStatus::Ok(format!("已保存：{name}").into());
            }
            Err(err) => {
                self.status = PreviewStatus::Error(format!("保存失败：{err}").into());
            }
        }
        cx.notify();
    }
}

impl Render for PreviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tex_info = self
            .rgb
            .as_ref()
            .zip(self.tex.as_ref())
            .map(|(rgb, tex)| (tex.clone(), rgb.width, rgb.height));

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
                    .child(mini_seal("展卷"))
                    .child(
                        div()
                            .font_family(FONT_SERIF)
                            .text_size(px(13.))
                            .text_color(c(crate::theme::INK_PRIMARY))
                            .child(self.label.clone()),
                    )
                    .child(status_el),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(carved_button(
                        "pv-paste",
                        "粘贴",
                        SlipButtonKind::GhostInk,
                        cx.listener(|this, _, _, cx| this.paste_clipboard(cx)),
                    ))
                    .child(carved_button(
                        "pv-ocr",
                        "识字",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, _, cx| {
                            if let Some(rgb) = this.rgb.clone() {
                                crate::result::open_result_for_image(rgb, cx);
                            }
                        }),
                    ))
                    .child(carved_button(
                        "pv-pin",
                        "钉图",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, _, cx| {
                            if let Some(rgb) = this.rgb.clone() {
                                crate::pin::open_pin_image(rgb, cx);
                            }
                        }),
                    ))
                    .child(carved_button(
                        "pv-copy",
                        "复制",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, _, cx| this.copy_full(cx)),
                    ))
                    .child(carved_button(
                        "pv-save",
                        "落盘",
                        SlipButtonKind::SealPrimary,
                        cx.listener(|this, _, _, cx| this.save_full(cx)),
                    )),
            );

        let stage = div()
            .id("preview-stage")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .bg(c(STAGE_BG))
            .cursor_grab()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 36.0,
                };
                if ev.modifiers.control {
                    let factor = if dy > 0. { 1.12 } else { 0.89 };
                    this.zoom = (this.zoom * factor).clamp(0.05, 6.0);
                } else {
                    this.pan_y += dy * 48.0;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.dragging = true;
                    this.drag_last = Some(ev.position);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = false;
                    this.drag_last = None;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.dragging {
                    if let Some(last) = this.drag_last {
                        this.pan_x += f32::from(ev.position.x - last.x);
                        this.pan_y += f32::from(ev.position.y - last.y);
                    }
                    this.drag_last = Some(ev.position);
                    cx.notify();
                }
            }))
            .when_some(tex_info, |st, (tex, w, h)| {
                let dw = w as f32 * self.zoom;
                let dh = h as f32 * self.zoom;
                let stage_w = PREVIEW_W as f32 - 36.0;
                let stage_h = PREVIEW_H as f32 - 122.0;
                let base_x = ((stage_w - dw) * 0.5).max(24.0);
                let base_y = if h > w * 2 {
                    24.0
                } else {
                    ((stage_h - dh) * 0.5).max(24.0)
                };
                st.child(
                    div()
                        .absolute()
                        .left(px(base_x + self.pan_x))
                        .top(px(base_y + self.pan_y))
                        .child(img(tex).w(px(dw)).h(px(dh))),
                )
            })
            .when(self.tex.is_none() && !self.loading, |st| {
                st.flex().items_center().justify_center().child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(14.))
                        .text_color(c(INK_MUTED))
                        .child("未载入画卷 · 可点上方「粘贴」打开剪贴板图片"),
                )
            })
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
                            .text_color(c(crate::theme::INK_PRIMARY))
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
            .child(stage);

        wusilan_window_shell(
            self.paper_bg.clone(),
            "展卷 · Vellum",
            "画卷查看器",
            body,
            |_, window, _| {
                window.remove_window();
            },
        )
        .on_key_down(|ev, window, cx| {
            if ev.keystroke.key == "escape" || ev.keystroke.key == "q" {
                window.remove_window();
                cx.stop_propagation();
            }
        })
    }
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
