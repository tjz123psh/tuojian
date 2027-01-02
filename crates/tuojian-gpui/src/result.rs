//! 独立 OCR 与翻译结果浮窗（Batch 1 · 乌丝横行笺）。

use crate::paper_texture::build_paper_texture;
use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INDIGO, INDIGO_WASH, INK_MUTED, JADE, JADE_WASH, OCHRE,
    OCHRE_WASH, PAPER_SLIP, SEAL_WASH, c,
};
use crate::widgets::{
    SlipButtonKind, carved_button, letter_textarea, mini_seal, status_stamp, wusilan_window_shell,
};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::*;
use std::sync::Arc;
use tuojian_core::{Config, Rgb8, io};

pub const RESULT_W: u32 = 680;
pub const RESULT_H: u32 = 500;

#[derive(Clone)]
enum ResultStatus {
    Busy(SharedString),
    Ok(SharedString),
    Warn(SharedString),
    Error(SharedString),
}

pub fn open_result_for_image(image: Arc<Rgb8>, cx: &mut App) {
    open_result_inner(None, Some(image), None, false, None, cx);
}

pub fn open_result_for_image_handoff(
    image: Arc<Rgb8>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    open_result_inner(None, Some(image), None, false, close_after, cx);
}

pub fn open_result_for_image_translate(image: Arc<Rgb8>, cx: &mut App) {
    open_result_inner(None, Some(image), None, true, None, cx);
}

pub fn open_result_with_text(text: String, status_note: Option<String>, cx: &mut App) {
    open_result_inner(Some(text), None, status_note, false, None, cx);
}

fn open_result_inner(
    initial_text: Option<String>,
    source_image: Option<Arc<Rgb8>>,
    status_note: Option<String>,
    auto_translate: bool,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let app_id = unique_window_id("result");
    let title = format!("拓笺 · 识译笺 [{app_id}]");
    let options = floating_options(app_id.clone(), RESULT_W, RESULT_H, false, true, cx);
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        float_self_soon(app_id, title, RESULT_W, RESULT_H);
        cx.new(|cx| {
            ResultView::new(
                initial_text,
                source_image,
                status_note,
                auto_translate,
                window,
                cx,
            )
        })
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

struct ResultView {
    paper_bg: Arc<RenderImage>,
    source_image: Option<Arc<Rgb8>>,
    editor: Entity<TextareaState>,
    text_snapshot: SharedString,
    status: ResultStatus,
    busy: bool,
    pending_write: Option<String>,
    _sub: Subscription,
}

impl ResultView {
    fn new(
        initial_text: Option<String>,
        source_image: Option<Arc<Rgb8>>,
        status_note: Option<String>,
        auto_translate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = initial_text.unwrap_or_default();
        let editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("识别或输入的文字会展陈于此，可直接编辑、复制或翻译…")
                .default_value(initial.clone())
        });
        let sub = cx.subscribe_in(&editor, window, |this, state, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.text_snapshot = state.read(cx).value().to_string().into();
                cx.notify();
            } else if matches!(ev, InputEvent::Focus | InputEvent::Blur) {
                cx.notify();
            }
        });

        let start_ocr = source_image.is_some() && initial.is_empty();
        let status = if start_ocr {
            ResultStatus::Busy("正在识字…".into())
        } else if let Some(note) = status_note {
            ResultStatus::Ok(note.into())
        } else {
            ResultStatus::Ok("已就绪".into())
        };

        let mut view = Self {
            paper_bg: build_paper_texture(RESULT_W, RESULT_H),
            source_image,
            editor,
            text_snapshot: initial.into(),
            status,
            busy: false,
            pending_write: None,
            _sub: sub,
        };
        if start_ocr {
            view.run_ocr(auto_translate, cx);
        }
        view
    }

    fn run_ocr(&mut self, translate_after: bool, cx: &mut Context<Self>) {
        let Some(image) = self.source_image.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        let cfg = Config::load();
        self.busy = true;
        self.status = ResultStatus::Busy("正在识字…".into());
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { tuojian_text::recognize(&image, &cfg.api, &cfg.ocr, &cfg.llm) });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                let mut chain_translate = None;
                match outcome {
                    Ok(rec) => {
                        let text = rec.text;
                        this.text_snapshot = text.clone().into();
                        this.pending_write = Some(text.clone());
                        if translate_after && !text.trim().is_empty() {
                            chain_translate = Some(text);
                        } else {
                            this.status =
                                ResultStatus::Ok(format!("识别完成 · {}", rec.engine).into());
                        }
                    }
                    Err(err) => {
                        this.status = ResultStatus::Error(format!("识别失败：{err}").into());
                    }
                }
                if let Some(text) = chain_translate {
                    this.run_translate_text(text, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_translate(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().to_string();
        self.run_translate_text(text, cx);
    }

    fn run_translate_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if text.trim().is_empty() {
            self.status = ResultStatus::Warn("当前无待译文字".into());
            cx.notify();
            return;
        }
        let cfg = Config::load();
        self.busy = true;
        self.status = ResultStatus::Busy(format!("正在译为 {}…", cfg.llm.target_lang).into());
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { tuojian_text::translate(&text, &cfg.api, &cfg.llm) });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match outcome {
                    Ok(tr) => {
                        this.text_snapshot = tr.text.clone().into();
                        this.pending_write = Some(tr.text);
                        this.status = ResultStatus::Ok(tr.transport.label().into());
                    }
                    Err(err) => {
                        this.status = ResultStatus::Error(format!("翻译失败：{err}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_all(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().to_string();
        if text.is_empty() {
            self.status = ResultStatus::Warn("稿纸为空".into());
            cx.notify();
            return;
        }
        match io::copy_text(&text) {
            Ok(()) => self.status = ResultStatus::Ok("已复制全文至剪贴板".into()),
            Err(err) => self.status = ResultStatus::Error(format!("复制失败：{err}").into()),
        }
        cx.notify();
    }
}

impl Render for ResultView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(new_text) = self.pending_write.take() {
            self.editor.update(cx, |s, cx| {
                s.set_value(new_text, window, cx);
            });
        }
        let focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let status_el = match &self.status {
            ResultStatus::Busy(s) => {
                status_stamp(s.clone(), INDIGO, INDIGO_WASH).into_any_element()
            }
            ResultStatus::Ok(s) => status_stamp(s.clone(), JADE, JADE_WASH).into_any_element(),
            ResultStatus::Warn(s) => status_stamp(s.clone(), OCHRE, OCHRE_WASH).into_any_element(),
            ResultStatus::Error(s) => {
                status_stamp(s.clone(), CINNABAR, SEAL_WASH).into_any_element()
            }
        };
        let has_image = self.source_image.is_some();

        let body = div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(20.))
            .py(px(14.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mini_seal("识译"))
                            .child(
                                div()
                                    .font_family(FONT_SERIF)
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("誊录与译笺"),
                            ),
                    )
                    .child(status_el),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(letter_textarea(&self.editor, focused, 316.)),
            )
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(c(INK_MUTED))
                            .child(format!(
                                "{} 字 · {} 行",
                                self.text_snapshot.chars().count(),
                                self.text_snapshot.lines().count().max(1)
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(carved_button(
                                "res-clear",
                                "清空",
                                SlipButtonKind::GhostInk,
                                cx.listener(|this, _, window, cx| {
                                    this.editor.update(cx, |s, cx| s.set_value("", window, cx));
                                    this.text_snapshot = "".into();
                                    cx.notify();
                                }),
                            ))
                            .child(if has_image {
                                carved_button(
                                    "res-reocr",
                                    "重识",
                                    SlipButtonKind::PaperSecondary,
                                    cx.listener(|this, _, _, cx| this.run_ocr(false, cx)),
                                )
                                .into_any_element()
                            } else {
                                div().into_any_element()
                            })
                            .child(carved_button(
                                "res-tr",
                                if self.busy { "处理中…" } else { "译文" },
                                SlipButtonKind::PaperSecondary,
                                cx.listener(|this, _, _, cx| this.run_translate(cx)),
                            ))
                            .child(carved_button(
                                "res-copy",
                                "复制全文",
                                SlipButtonKind::SealPrimary,
                                cx.listener(|this, _, _, cx| this.copy_all(cx)),
                            )),
                    ),
            );

        let _ = PAPER_SLIP;
        wusilan_window_shell(
            self.paper_bg.clone(),
            "识译 · Tuojian",
            "文字结果窗",
            body,
            |_, window, _| {
                window.remove_window();
            },
        )
        .on_key_down(|ev, window, cx| {
            if ev.keystroke.key == "escape" {
                window.remove_window();
                cx.stop_propagation();
            }
        })
    }
}
