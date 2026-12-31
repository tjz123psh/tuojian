//! 无边框宣纸钉图窗（Batch 1 · 紧凑贴图 + 极细乌丝墨边区分背景）。

use crate::paper_texture::rgb8_to_render_image_rounded;
use crate::theme::{FONT_SERIF, INK_PRIMARY, INK_WOODBLOCK, PAPER_SLIP, WINDOW_CORNER_RADIUS, c};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::*;
use std::sync::Arc;
use vellum_core::{Rgb8, io};

pub fn open_pin_image(image: Arc<Rgb8>, cx: &mut App) {
    open_pin_image_handoff(image, None, cx);
}

pub fn open_pin_image_handoff(
    image: Arc<Rgb8>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let app_id = unique_window_id("pin");
    let title = format!("vellum-pin-{}", app_id);
    let (win_w, win_h) = initial_pin_size(image.width, image.height);
    let options = floating_options(app_id.clone(), win_w, win_h, false, true, cx);
    let app_id_owned = app_id.clone();
    let title_owned = title.clone();
    let task = gpui_kit::open_window(options, cx, move |_, cx| {
        float_self_soon(app_id_owned, title_owned, win_w, win_h);
        cx.new(|_| PinView::new(app_id, title, image))
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

fn initial_pin_size(w: usize, h: usize) -> (u32, u32) {
    let max_w = 1000.0f32;
    let max_h = 720.0f32;
    let scale = (max_w / w.max(1) as f32)
        .min(max_h / h.max(1) as f32)
        .min(1.0);
    let rw = ((w as f32 * scale).round() as u32).max(160);
    let rh = ((h as f32 * scale).round() as u32).max(100);
    (rw, rh)
}

struct PinView {
    app_id: String,
    title: String,
    rgb: Arc<Rgb8>,
    tex: Arc<RenderImage>,
    zoom: f32,
    note: Option<SharedString>,
}

impl PinView {
    fn new(app_id: String, title: String, rgb: Arc<Rgb8>) -> Self {
        let (win_w, win_h) = initial_pin_size(rgb.width, rgb.height);
        let scale_x = rgb.width as f32 / win_w.max(1) as f32;
        let scale_y = rgb.height as f32 / win_h.max(1) as f32;
        let corner_r = (WINDOW_CORNER_RADIUS - 1.0) * scale_x.max(scale_y);
        let tex = rgb8_to_render_image_rounded(&rgb, corner_r);
        Self {
            app_id,
            title,
            rgb,
            tex,
            zoom: 1.0,
            note: None,
        }
    }
}

impl Render for PinView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("pin-root")
            .size_full()
            .relative()
            .overflow_hidden()
            .rounded(px(WINDOW_CORNER_RADIUS - 1.0))
            .bg(transparent_black())
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 36.0,
                };
                this.zoom = (this.zoom * if dy > 0. { 1.08 } else { 0.92 }).clamp(0.25, 4.0);
                let (bw, bh) = initial_pin_size(this.rgb.width, this.rgb.height);
                let nw = ((bw as f32 * this.zoom).round() as i32).max(160);
                let nh = ((bh as f32 * this.zoom).round() as i32).max(100);
                let _ = window;
                let ctl = vellum_core::platform::window_control();
                if let Some(handle) = ctl.own_window(&this.app_id, &this.title) {
                    ctl.set_window_size(&handle, nw, nh);
                }
                cx.notify();
            }))
            .on_key_down(|ev, window, cx| {
                if ev.keystroke.key == "escape" || ev.keystroke.key == "q" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        img(self.tex.clone())
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            // 底部极简纸签操作栏（悬停或常驻极淡显示）
            .child(
                div()
                    .absolute()
                    .bottom(px(8.))
                    .right(px(8.))
                    .rounded(px(2.))
                    .bg(c(PAPER_SLIP))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .px(px(6.))
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(pin_action(
                        "pin-ocr",
                        "识字",
                        cx.listener(|this, _, _, cx| {
                            crate::result::open_result_for_image(this.rgb.clone(), cx);
                        }),
                    ))
                    .child(pin_action(
                        "pin-copy",
                        "复制",
                        cx.listener(|this, _, _, cx| {
                            match io::copy_image(&this.rgb) {
                                Ok(()) => this.note = Some("已复制".into()),
                                Err(_) => this.note = Some("失败".into()),
                            }
                            cx.notify();
                        }),
                    ))
                    .child(pin_action(
                        "pin-save",
                        "落盘",
                        cx.listener(|this, _, _, cx| {
                            match io::save_image(&this.rgb, "pin") {
                                Ok(_) => this.note = Some("已落盘".into()),
                                Err(_) => this.note = Some("失败".into()),
                            }
                            cx.notify();
                        }),
                    ))
                    .child(pin_action("pin-close", "×", |_, window, _| {
                        window.remove_window();
                    })),
            )
            .child(if let Some(msg) = &self.note {
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(2.))
                    .bg(c(PAPER_SLIP))
                    .border_1()
                    .border_color(c(INK_WOODBLOCK))
                    .font_family(FONT_SERIF)
                    .text_size(px(11.))
                    .text_color(c(INK_PRIMARY))
                    .child(msg.clone())
                    .into_any_element()
            } else {
                div().into_any_element()
            })
    }
}

fn pin_action(
    id: impl Into<ElementId>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(5.))
        .py(px(1.5))
        .rounded(px(1.5))
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .text_color(c(INK_PRIMARY))
        .hover(|h| {
            h.bg(c(crate::theme::SEAL_WASH))
                .text_color(c(crate::theme::CINNABAR))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(label)
}
