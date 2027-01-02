//! 无边框宣纸钉图窗（边缘贴合、零阴影内缩、滚轮原子缩放窗口）。

use crate::paper_texture::rgb8_to_render_image;
use crate::theme::{FONT_SERIF, INK_PRIMARY, INK_WOODBLOCK, PAPER_SLIP, c};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuojian_core::{Rgb8, io};

/// 滚轮缩放指数平滑时间常数（秒）：约 140–180ms 落定，兼顾跟手与顺滑。
const ZOOM_TAU_S: f32 = 0.048;
/// 动画帧间隔（~125Hz，贴合高刷屏且不占空闲 CPU）。
const ANIM_TICK: Duration = Duration::from_millis(8);

pub fn open_pin_image(image: Arc<Rgb8>, cx: &mut App) {
    open_pin_image_handoff(image, None, cx);
}

pub fn open_pin_image_handoff(
    image: Arc<Rgb8>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let app_id = unique_window_id("pin");
    let title = format!("tuojian-pin-{}", app_id);
    let (win_w, win_h) = initial_pin_size(image.width, image.height);
    // 不透明表面 + 绕过 gpui_component::Root/WindowBorder：彻底去掉 20px 透明阴影内缩，
    // 防止合成器把阴影外框当作毛玻璃并在缩放时与图片异步闪烁。
    let options = floating_options(app_id.clone(), win_w, win_h, true, false, cx);
    let app_id_owned = app_id.clone();
    let title_owned = title.clone();
    let task = cx.open_window(options, move |window, cx| {
        window.set_window_title(&title_owned);
        // 仅作未配置 open-floating 规则的合成器兜底；传 0,0 避免覆盖用户滚轮缩放后的尺寸。
        float_self_soon(app_id_owned, title_owned, 0, 0);
        cx.new(|cx| PinView::new(image, window, cx))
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

fn scaled_pin_size(bw: u32, bh: u32, zoom: f32) -> (f32, f32) {
    let min_scale = (160.0 / bw.max(1) as f32).max(100.0 / bh.max(1) as f32);
    let eff = zoom.max(min_scale).min(4.0);
    (
        (bw as f32 * eff).round().max(160.0),
        (bh as f32 * eff).round().max(100.0),
    )
}

fn step_zoom_toward(current: f32, target: f32, dt_s: f32) -> f32 {
    if (target - current).abs() < 0.0015 {
        return target;
    }
    let alpha = 1.0 - (-dt_s.clamp(0.001, 0.05) / ZOOM_TAU_S).exp();
    let next = current + (target - current) * alpha;
    if (target - next).abs() < 0.0015 {
        target
    } else {
        next
    }
}

struct PinView {
    base_size: (u32, u32),
    rgb: Arc<Rgb8>,
    tex: Arc<RenderImage>,
    zoom: f32,
    target_zoom: f32,
    last_sent_size: (u32, u32),
    animating: bool,
    last_tick: Instant,
    focus_handle: FocusHandle,
    note: Option<SharedString>,
}

impl PinView {
    fn new(rgb: Arc<Rgb8>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let base_size = initial_pin_size(rgb.width, rgb.height);
        let tex = rgb8_to_render_image(&rgb);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Self {
            base_size,
            rgb,
            tex,
            zoom: 1.0,
            target_zoom: 1.0,
            last_sent_size: base_size,
            animating: false,
            last_tick: Instant::now(),
            focus_handle,
            note: None,
        }
    }

    fn set_target_zoom(&mut self, next_target: f32, window: &mut Window, cx: &mut Context<Self>) {
        let (bw, bh) = self.base_size;
        let min_scale = (160.0 / bw.max(1) as f32).max(100.0 / bh.max(1) as f32);
        let clamped = next_target.clamp(min_scale.min(1.0), 4.0);
        if (clamped - self.target_zoom).abs() < 0.002 && !self.animating {
            return;
        }
        self.target_zoom = clamped;
        self.note = Some(format!("{:.0}%", self.target_zoom * 100.0).into());
        if self.animating {
            return;
        }
        self.animating = true;
        self.last_tick = Instant::now();
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                loop {
                    cx.background_executor().timer(ANIM_TICK).await;
                    let keep_going = cx
                        .update(|window, cx| {
                            entity
                                .update(cx, |this, cx| this.tick_zoom(window, cx))
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            })
            .detach();
    }

    fn tick_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let dt_s = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let next = step_zoom_toward(self.zoom, self.target_zoom, dt_s);
        self.zoom = next;
        let (nw, nh) = scaled_pin_size(self.base_size.0, self.base_size.1, self.zoom);
        let int_size = (nw as u32, nh as u32);
        if int_size != self.last_sent_size {
            self.last_sent_size = int_size;
            window.resize(size(px(nw), px(nh)));
            cx.notify();
        }
        if (self.target_zoom - self.zoom).abs() < f32::EPSILON {
            self.animating = false;
            return false;
        }
        true
    }
}

impl Render for PinView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("pin-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(c(INK_WOODBLOCK))
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 36.0,
                };
                if dy.abs() < f32::EPSILON {
                    return;
                }
                let steps = dy.clamp(-3.0, 3.0);
                let factor = 1.09f32.powf(steps);
                this.set_target_zoom(this.target_zoom * factor, window, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" | "q" => {
                        window.remove_window();
                        cx.stop_propagation();
                    }
                    "0" => {
                        this.set_target_zoom(1.0, window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                img(self.tex.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            // 底部极简纸签操作栏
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

#[cfg(test)]
mod tests {
    use super::{scaled_pin_size, step_zoom_toward};

    #[test]
    fn scaled_pin_size_preserves_aspect_and_respects_bounds() {
        assert_eq!(scaled_pin_size(800, 400, 1.0), (800.0, 400.0));
        assert_eq!(scaled_pin_size(800, 400, 1.5), (1200.0, 600.0));
        assert_eq!(scaled_pin_size(800, 400, 0.1), (200.0, 100.0));
        assert_eq!(scaled_pin_size(800, 400, 10.0), (3200.0, 1600.0));
    }

    #[test]
    fn zoom_easing_converges_monotonically_without_overshoot() {
        let mut z = 1.0f32;
        let target = 1.5f32;
        for _ in 0..80 {
            let next = step_zoom_toward(z, target, 0.008);
            assert!(next >= z && next <= target);
            z = next;
        }
        assert_eq!(z, target);
    }
}
