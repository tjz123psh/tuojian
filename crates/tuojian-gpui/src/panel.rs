//! 正式设置工作台（Batch 1 · 古籍笺纸 · 乌丝栏）。
//!
//! 真实读写 `~/.config/tuojian/config.toml`、`tray.json` 与 `autostart.json`：
//! - 所有修改仅在点击「落盘保存」后经跨进程锁 + 0600 原子写入生效；
//! - API 密钥默认遮蔽显示，不在日志或状态栏回显任何敏感值。

use crate::icons::ui_icon;
use crate::paper_texture::build_paper_texture;
use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INDIGO, INDIGO_WASH, INK_MUTED, INK_PRIMARY, INK_RULE_LIGHT,
    INK_SECONDARY, INK_WOODBLOCK, JADE, JADE_WASH, OCHRE, OCHRE_WASH, PAPER_SLIP, PAPER_SPINE,
    SEAL_WASH, c,
};
use crate::widgets::{
    SlipButtonKind, carved_button, field_block, ink_hairline, ledger_pair, letter_input, mini_seal,
    page_heading, ruled_row, ruled_tabs, seal_chop, seal_toggle, spine_binding, status_stamp,
    title_slip, wusilan_sheet, wusilan_window_shell,
};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tuojian_core::config::{
    DEFAULT_RECORD_FILENAME_TEMPLATE, OCR_ENGINE_API, OCR_ENGINE_BUILTIN, RECORD_AUDIO_MODES,
    RECORD_CODECS, RECORD_CONTAINERS, RECORD_QUALITIES, default_codec_for_container,
    is_codec_supported_in_container, validate_codec_container, validate_record_output_dir,
};
use tuojian_core::prefs::Preferences;
use tuojian_core::{Config, autostart, io, paths, platform, prefs, record};

pub const PANEL_W: u32 = 1140;
pub const PANEL_H: u32 = 760;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelPage {
    General,
    Api,
    Text,
    Longshot,
    Record,
    Shortcuts,
}

impl PanelPage {
    const ALL: [(Self, &'static str, IconName, &'static str, &'static str); 6] = [
        (
            Self::General,
            "壹",
            IconName::Settings,
            "常规",
            "落盘与驻留",
        ),
        (Self::Api, "贰", IconName::Globe, "接口", "端点与秘钥"),
        (Self::Text, "叁", IconName::ScanText, "识译", "识字与译文"),
        (
            Self::Longshot,
            "肆",
            IconName::ScrollText,
            "长卷",
            "阈值与诊断",
        ),
        (Self::Record, "伍", IconName::Video, "录屏", "格式与音频"),
        (
            Self::Shortcuts,
            "陆",
            IconName::Keyboard,
            "热键",
            "授权与兼容",
        ),
    ];
}

#[derive(Clone, Default)]
struct ShortcutsSnapshot {
    loaded: bool,
    busy: bool,
    phase: String,
    message: String,
    can_configure: bool,
    bindings: Vec<(String, String)>,
    niri_legacy: String,
}

#[derive(Clone)]
enum StatusTone {
    Ok(SharedString),
    Warn(SharedString),
    Info(SharedString),
    Error(SharedString),
}

pub fn open_panel_at(initial_tab: Option<&str>, cx: &mut App) {
    let initial_page = match initial_tab {
        Some("api" | "2") => PanelPage::Api,
        Some("text" | "3") => PanelPage::Text,
        Some("longshot" | "4") => PanelPage::Longshot,
        Some("record" | "5") => PanelPage::Record,
        Some("shortcuts" | "6") => PanelPage::Shortcuts,
        _ => PanelPage::General,
    };
    let app_id = unique_window_id("panel");
    let title = format!("拓笺 · Tuojian 工作台 [{app_id}]");
    let options = floating_options(app_id.clone(), PANEL_W, PANEL_H, false, true, cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        float_self_soon(app_id, title, PANEL_W, PANEL_H);
        cx.new(|cx| {
            let mut view = PanelView::new(window, cx);
            view.page = initial_page;
            view
        })
    })
    .detach();
}

struct PanelView {
    paper_bg: Arc<RenderImage>,
    page: PanelPage,

    // 基线快照（用于跨进程三方合并）
    base_cfg: Config,
    base_prefs: Preferences,
    base_autostart: bool,

    // 可编辑开关 / 单选
    pref_save: bool,
    pref_copy: bool,
    pref_always_preview: bool,
    autostart_enabled: bool,
    ocr_engine_idx: usize,
    ocr_preprocess: bool,
    key_visible: bool,

    // 可编辑文本字段
    output_dir: Entity<InputState>,
    filename_template: Entity<InputState>,
    api_base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    api_key_env: Entity<InputState>,
    api_proxy: Entity<InputState>,
    api_timeout_s: Entity<InputState>,
    llm_model: Entity<InputState>,
    llm_fallbacks: Entity<InputState>,
    llm_target_lang: Entity<InputState>,
    llm_glossary: Entity<InputState>,
    ocr_langs: Entity<InputState>,
    ocr_upscale: Entity<InputState>,
    ocr_api_model: Entity<InputState>,
    ocr_api_timeout_s: Entity<InputState>,
    ls_poll_ms: Entity<InputState>,
    ls_min_shift: Entity<InputState>,
    ls_max_diff: Entity<InputState>,
    rec_output_dir: Entity<InputState>,
    rec_filename_template: Entity<InputState>,
    rec_fps: Entity<InputState>,
    rec_codec_idx: usize,
    rec_quality_idx: usize,
    rec_container_idx: usize,
    rec_audio_idx: usize,
    rec_audio_output_device: String,
    rec_audio_input_device: String,
    rec_audio_devices: Vec<record::AudioDevice>,
    rec_cursor: bool,

    // 状态与接口探测
    status: Option<StatusTone>,
    probing: bool,
    probed_models: Vec<String>,
    shortcuts: ShortcutsSnapshot,
    confirm_niri_install: bool,
    dirty: bool,
    confirm_close: bool,
    _subscriptions: Vec<Subscription>,
}

impl PanelView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let base_cfg = Config::load();
        let base_prefs = prefs::load();
        let base_autostart = autostart::login_enabled().unwrap_or(true);
        let paper_bg = build_paper_texture(PANEL_W, PANEL_H);

        let mk_input =
            |cx: &mut Context<Self>, window: &mut Window, val: String, ph: &'static str| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(ph)
                        .default_value(val)
                })
            };

        let output_dir = mk_input(
            cx,
            window,
            base_prefs.output_dir.clone(),
            "留空使用 ~/Pictures/Screenshots",
        );
        let filename_template = mk_input(
            cx,
            window,
            base_prefs.filename_template.clone(),
            "{kind}-{date}_{time}",
        );
        let api_base_url = mk_input(
            cx,
            window,
            base_cfg.api.base_url.clone(),
            "https://api.openai.com/v1",
        );
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空则读取环境变量")
                .default_value(base_cfg.api.api_key.clone())
                .masked(true)
        });
        let api_key_env = mk_input(
            cx,
            window,
            base_cfg.api.api_key_env.clone(),
            "TUOJIAN_API_KEY",
        );
        let api_proxy = mk_input(
            cx,
            window,
            base_cfg.api.proxy.clone(),
            "留空跟随环境变量；填 none 直连",
        );
        let api_timeout_s = mk_input(cx, window, base_cfg.api.timeout_s.to_string(), "60");
        let llm_model = mk_input(cx, window, base_cfg.llm.model.clone(), "gpt-4o-mini");
        let llm_fallbacks = mk_input(
            cx,
            window,
            base_cfg.llm.fallback_models.join(", "),
            "以逗号分隔多个备用模型",
        );
        let llm_target_lang = mk_input(cx, window, base_cfg.llm.target_lang.clone(), "简体中文");
        let llm_glossary = mk_input(
            cx,
            window,
            base_cfg.llm.glossary.join(", "),
            "例：Tuojian, API=接口",
        );
        let ocr_langs = mk_input(cx, window, base_cfg.ocr.langs.clone(), "chi_sim+eng");
        let ocr_upscale = mk_input(cx, window, format!("{:.1}", base_cfg.ocr.upscale), "3.0");
        let ocr_api_model = mk_input(
            cx,
            window,
            base_cfg.ocr.api_model.clone(),
            "留空则复用翻译主模型",
        );
        let ocr_api_timeout_s = mk_input(cx, window, base_cfg.ocr.api_timeout_s.to_string(), "60");
        let ls_poll_ms = mk_input(cx, window, base_cfg.longshot.poll_ms.to_string(), "0");
        let ls_min_shift = mk_input(cx, window, base_cfg.longshot.min_shift_px.to_string(), "4");
        let ls_max_diff = mk_input(
            cx,
            window,
            format!("{:.1}", base_cfg.longshot.max_diff),
            "9.0",
        );
        let rec_output_dir = mk_input(
            cx,
            window,
            base_cfg.record.output_dir.clone(),
            "留空使用 ~/Videos/录屏",
        );
        let rec_filename_template = mk_input(
            cx,
            window,
            base_cfg.record.filename_template.clone(),
            DEFAULT_RECORD_FILENAME_TEMPLATE,
        );
        let rec_fps = mk_input(cx, window, base_cfg.record.fps.to_string(), "60");
        let rec_codec_idx = index_in(RECORD_CODECS, &base_cfg.record.codec, 0);
        let rec_quality_idx = index_in(RECORD_QUALITIES, &base_cfg.record.quality, 2);
        let rec_container_idx = index_in(RECORD_CONTAINERS, &base_cfg.record.container, 0);
        let rec_audio_idx = index_in(RECORD_AUDIO_MODES, &base_cfg.record.audio, 1);

        let all_inputs = [
            &output_dir,
            &filename_template,
            &api_base_url,
            &api_key,
            &api_key_env,
            &api_proxy,
            &api_timeout_s,
            &llm_model,
            &llm_fallbacks,
            &llm_target_lang,
            &llm_glossary,
            &ocr_langs,
            &ocr_upscale,
            &ocr_api_model,
            &ocr_api_timeout_s,
            &ls_poll_ms,
            &ls_min_shift,
            &ls_max_diff,
            &rec_output_dir,
            &rec_filename_template,
            &rec_fps,
        ];
        let mut subs = Vec::with_capacity(all_inputs.len());
        for entity in all_inputs {
            subs.push(cx.subscribe_in(entity, window, |this, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.dirty = true;
                    cx.notify();
                } else if matches!(ev, InputEvent::Focus | InputEvent::Blur) {
                    cx.notify();
                }
            }));
        }

        Self {
            paper_bg,
            page: PanelPage::General,
            pref_save: base_prefs.save,
            pref_copy: base_prefs.copy,
            pref_always_preview: base_prefs.always_preview,
            autostart_enabled: base_autostart,
            ocr_engine_idx: if base_cfg.ocr.uses_api() { 1 } else { 0 },
            ocr_preprocess: base_cfg.ocr.preprocess,
            rec_codec_idx,
            rec_quality_idx,
            rec_container_idx,
            rec_audio_idx,
            rec_audio_output_device: base_cfg.record.audio_output_device.clone(),
            rec_audio_input_device: base_cfg.record.audio_input_device.clone(),
            rec_audio_devices: Vec::new(),
            rec_cursor: base_cfg.record.cursor,
            key_visible: false,
            base_cfg,
            base_prefs,
            base_autostart,
            output_dir,
            filename_template,
            api_base_url,
            api_key,
            api_key_env,
            api_proxy,
            api_timeout_s,
            llm_model,
            llm_fallbacks,
            llm_target_lang,
            llm_glossary,
            ocr_langs,
            ocr_upscale,
            ocr_api_model,
            ocr_api_timeout_s,
            ls_poll_ms,
            ls_min_shift,
            ls_max_diff,
            rec_output_dir,
            rec_filename_template,
            rec_fps,
            status: None,
            probing: false,
            probed_models: Vec::new(),
            shortcuts: ShortcutsSnapshot::default(),
            confirm_niri_install: false,
            dirty: false,
            confirm_close: false,
            _subscriptions: subs,
        }
    }

    fn collect_config(&self, cx: &App) -> Result<Config, String> {
        let mut cfg = self.base_cfg.clone();
        cfg.api.base_url = self.api_base_url.read(cx).value().trim().to_string();
        cfg.api.api_key = self.api_key.read(cx).value().to_string();
        cfg.api.api_key_env = self.api_key_env.read(cx).value().trim().to_string();
        cfg.api.proxy = self.api_proxy.read(cx).value().trim().to_string();
        cfg.api.timeout_s = parse_u64(&self.api_timeout_s.read(cx).value(), "接口超时", 1..=600)?;

        cfg.llm.model = self.llm_model.read(cx).value().trim().to_string();
        cfg.llm.fallback_models = split_csv(&self.llm_fallbacks.read(cx).value());
        cfg.llm.target_lang = self.llm_target_lang.read(cx).value().trim().to_string();
        cfg.llm.glossary = split_csv(&self.llm_glossary.read(cx).value());

        cfg.ocr.engine = if self.ocr_engine_idx == 1 {
            OCR_ENGINE_API.into()
        } else {
            OCR_ENGINE_BUILTIN.into()
        };
        cfg.ocr.langs = self.ocr_langs.read(cx).value().trim().to_string();
        cfg.ocr.preprocess = self.ocr_preprocess;
        cfg.ocr.upscale = parse_f32(
            &self.ocr_upscale.read(cx).value(),
            "OCR 放大倍数",
            1.0..=6.0,
        )?;
        cfg.ocr.api_model = self.ocr_api_model.read(cx).value().trim().to_string();
        cfg.ocr.api_timeout_s = parse_u64(
            &self.ocr_api_timeout_s.read(cx).value(),
            "OCR 超时",
            1..=600,
        )?;

        cfg.longshot.poll_ms = parse_u64(&self.ls_poll_ms.read(cx).value(), "采样间隔", 0..=1000)?;
        cfg.longshot.min_shift_px =
            parse_u64(&self.ls_min_shift.read(cx).value(), "最小位移", 1..=200)? as u32;
        cfg.longshot.max_diff = parse_f32(
            &self.ls_max_diff.read(cx).value(),
            "最大差异阈值",
            0.5..=60.0,
        )?;

        let rec_dir = self.rec_output_dir.read(cx).value().trim().to_string();
        validate_record_output_dir(&rec_dir)?;
        cfg.record.output_dir = rec_dir;
        let rec_tpl = self
            .rec_filename_template
            .read(cx)
            .value()
            .trim()
            .to_string();
        prefs::validate_filename_template(&rec_tpl)
            .map_err(|err| format!("录屏文件名模板无效：{err}"))?;
        cfg.record.filename_template = rec_tpl;
        cfg.record.fps = parse_u64(&self.rec_fps.read(cx).value(), "录屏帧率", 1..=240)? as u32;
        cfg.record.codec = RECORD_CODECS[self.rec_codec_idx.min(RECORD_CODECS.len() - 1)].into();
        cfg.record.quality =
            RECORD_QUALITIES[self.rec_quality_idx.min(RECORD_QUALITIES.len() - 1)].into();
        cfg.record.container =
            RECORD_CONTAINERS[self.rec_container_idx.min(RECORD_CONTAINERS.len() - 1)].into();
        validate_codec_container(&cfg.record.codec, &cfg.record.container)?;
        cfg.record.audio =
            RECORD_AUDIO_MODES[self.rec_audio_idx.min(RECORD_AUDIO_MODES.len() - 1)].into();
        cfg.record.audio_output_device = self.rec_audio_output_device.clone();
        cfg.record.audio_input_device = self.rec_audio_input_device.clone();
        cfg.record.cursor = self.rec_cursor;
        Ok(cfg)
    }

    fn collect_prefs(&self, cx: &App) -> Preferences {
        Preferences {
            save: self.pref_save,
            copy: self.pref_copy,
            output_dir: self.output_dir.read(cx).value().trim().to_string(),
            filename_template: self.filename_template.read(cx).value().trim().to_string(),
            always_preview: self.pref_always_preview,
        }
    }

    fn save_all(&mut self, cx: &mut Context<Self>) -> bool {
        let cfg = match self.collect_config(cx) {
            Ok(v) => v,
            Err(msg) => {
                self.status = Some(StatusTone::Error(msg.into()));
                cx.notify();
                return false;
            }
        };
        let edited_prefs = self.collect_prefs(cx);
        if let Err(err) = edited_prefs.check_output_directory() {
            self.status = Some(StatusTone::Error(format!("输出设置无效：{err}").into()));
            cx.notify();
            return false;
        }
        let (merged_cfg, merged_prefs) =
            match cfg.save_settings(&self.base_cfg, &self.base_prefs, &edited_prefs) {
                Ok(v) => v,
                Err(err) => {
                    self.status = Some(StatusTone::Error(format!("保存失败：{err}").into()));
                    cx.notify();
                    return false;
                }
            };

        let mut autostart_note = "";
        if self.autostart_enabled != self.base_autostart
            && let Some(config_home) = config_home_dir()
        {
            match autostart::save_at(&config_home, self.autostart_enabled) {
                Ok(()) => {
                    self.base_autostart = self.autostart_enabled;
                    autostart_note = "（自启偏好已更新）";
                }
                Err(err) => {
                    self.base_cfg = merged_cfg;
                    self.base_prefs = merged_prefs;
                    self.dirty = false;
                    self.confirm_close = false;
                    self.status = Some(StatusTone::Warn(
                        format!("设置已落盘，但自启偏好未保存：{err}").into(),
                    ));
                    cx.notify();
                    return true;
                }
            }
        }

        self.base_cfg = merged_cfg;
        self.base_prefs = merged_prefs;
        self.dirty = false;
        self.confirm_close = false;
        self.status = Some(StatusTone::Ok(format!("已落盘保存{autostart_note}").into()));
        cx.notify();
        true
    }

    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty {
            self.confirm_close = true;
            cx.notify();
        } else {
            window.remove_window();
        }
    }

    fn reset_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.base_cfg.clone();
        let p = self.base_prefs.clone();
        self.pref_save = p.save;
        self.pref_copy = p.copy;
        self.pref_always_preview = p.always_preview;
        self.autostart_enabled = self.base_autostart;
        self.ocr_engine_idx = if cfg.ocr.uses_api() { 1 } else { 0 };
        self.ocr_preprocess = cfg.ocr.preprocess;
        self.rec_codec_idx = index_in(RECORD_CODECS, &cfg.record.codec, 0);
        self.rec_quality_idx = index_in(RECORD_QUALITIES, &cfg.record.quality, 2);
        self.rec_container_idx = index_in(RECORD_CONTAINERS, &cfg.record.container, 0);
        self.rec_audio_idx = index_in(RECORD_AUDIO_MODES, &cfg.record.audio, 1);
        self.rec_audio_output_device = cfg.record.audio_output_device.clone();
        self.rec_audio_input_device = cfg.record.audio_input_device.clone();
        self.rec_cursor = cfg.record.cursor;

        self.output_dir
            .update(cx, |s, cx| s.set_value(p.output_dir, window, cx));
        self.filename_template
            .update(cx, |s, cx| s.set_value(p.filename_template, window, cx));
        self.api_base_url
            .update(cx, |s, cx| s.set_value(cfg.api.base_url, window, cx));
        self.api_key
            .update(cx, |s, cx| s.set_value(cfg.api.api_key, window, cx));
        self.api_key_env
            .update(cx, |s, cx| s.set_value(cfg.api.api_key_env, window, cx));
        self.api_proxy
            .update(cx, |s, cx| s.set_value(cfg.api.proxy, window, cx));
        self.api_timeout_s.update(cx, |s, cx| {
            s.set_value(cfg.api.timeout_s.to_string(), window, cx)
        });
        self.llm_model
            .update(cx, |s, cx| s.set_value(cfg.llm.model, window, cx));
        self.llm_fallbacks.update(cx, |s, cx| {
            s.set_value(cfg.llm.fallback_models.join(", "), window, cx)
        });
        self.llm_target_lang
            .update(cx, |s, cx| s.set_value(cfg.llm.target_lang, window, cx));
        self.llm_glossary.update(cx, |s, cx| {
            s.set_value(cfg.llm.glossary.join(", "), window, cx)
        });
        self.ocr_langs
            .update(cx, |s, cx| s.set_value(cfg.ocr.langs, window, cx));
        self.ocr_upscale.update(cx, |s, cx| {
            s.set_value(format!("{:.1}", cfg.ocr.upscale), window, cx)
        });
        self.ocr_api_model
            .update(cx, |s, cx| s.set_value(cfg.ocr.api_model, window, cx));
        self.ocr_api_timeout_s.update(cx, |s, cx| {
            s.set_value(cfg.ocr.api_timeout_s.to_string(), window, cx)
        });
        self.ls_poll_ms.update(cx, |s, cx| {
            s.set_value(cfg.longshot.poll_ms.to_string(), window, cx)
        });
        self.ls_min_shift.update(cx, |s, cx| {
            s.set_value(cfg.longshot.min_shift_px.to_string(), window, cx)
        });
        self.ls_max_diff.update(cx, |s, cx| {
            s.set_value(format!("{:.1}", cfg.longshot.max_diff), window, cx)
        });
        self.rec_output_dir
            .update(cx, |s, cx| s.set_value(cfg.record.output_dir, window, cx));
        self.rec_filename_template.update(cx, |s, cx| {
            s.set_value(cfg.record.filename_template, window, cx)
        });
        self.rec_fps.update(cx, |s, cx| {
            s.set_value(cfg.record.fps.to_string(), window, cx)
        });

        self.dirty = false;
        self.confirm_close = false;
        self.status = Some(StatusTone::Info("已复原至当前落盘配置".into()));
        cx.notify();
    }

    fn test_connection(&mut self, cx: &mut Context<Self>) {
        if self.probing {
            return;
        }
        let cfg = match self.collect_config(cx) {
            Ok(v) => v,
            Err(msg) => {
                self.status = Some(StatusTone::Error(msg.into()));
                cx.notify();
                return;
            }
        };
        let timeout = Duration::from_secs(cfg.api.timeout_s.clamp(5, 30));
        let api = cfg.api;
        self.probing = true;
        self.status = Some(StatusTone::Info("正在探测接口模型列表…".into()));
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { tuojian_text::probe(&api, timeout) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.probing = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        this.probed_models = models.into_iter().take(6).collect();
                        this.status = Some(StatusTone::Ok(
                            format!("接口连通 · 返回 {count} 个模型").into(),
                        ));
                    }
                    Err(err) => {
                        this.status = Some(StatusTone::Error(format!("探测失败：{err}").into()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_clipboard_tool(&mut self, tool: &'static str, cx: &mut Context<Self>) {
        let Some(img) = io::paste_image() else {
            self.status = Some(StatusTone::Warn("剪贴板中未找到可用图片".into()));
            cx.notify();
            return;
        };
        match tool {
            "preview" => crate::preview::open_preview_image(Arc::new(img), "剪贴板图片".into(), cx),
            "pin" => crate::pin::open_pin_image(Arc::new(img), cx),
            "ocr" => crate::result::open_result_for_image(Arc::new(img), cx),
            _ => {}
        }
    }

    fn render_spine(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(222.))
            .h_full()
            .flex_shrink_0()
            .bg(hsla(0.105, 0.28, 0.87, 0.72))
            .flex()
            .flex_row()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .pb(px(14.))
                            .border_b_1()
                            .border_color(c(INK_RULE_LIGHT))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(seal_chop("拓", 36.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .font_family(FONT_SERIF)
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c(INK_PRIMARY))
                                            .child("Tuojian"),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_SERIF)
                                            .text_size(px(11.))
                                            .text_color(c(INK_MUTED))
                                            .child("撷影 · 批注 · 识字"),
                                    ),
                            ),
                    )
                    .child(
                        div().flex().flex_col().gap(px(7.)).children(
                            PanelPage::ALL
                                .into_iter()
                                .map(|(page, num, icon, title, hint)| {
                                    let active = self.page == page;
                                    title_slip(
                                        ("panel-nav", page as usize),
                                        num,
                                        icon,
                                        title,
                                        hint,
                                        active,
                                        cx.listener(move |this, _, _, cx| {
                                            this.page = page;
                                            if page == PanelPage::Shortcuts
                                                && !this.shortcuts.loaded
                                                && !this.shortcuts.busy
                                            {
                                                this.run_shortcuts_action(None, cx);
                                            }
                                            cx.notify();
                                        }),
                                    )
                                }),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(c(INK_RULE_LIGHT))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family(FONT_SERIF)
                                    .text_size(px(11.))
                                    .text_color(c(INK_MUTED))
                                    .child("剪贴板快捷"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .child(spine_quick_tile(
                                        "q-preview",
                                        IconName::Eye,
                                        "看图",
                                        cx.listener(|this, _, _, cx| {
                                            this.open_clipboard_tool("preview", cx);
                                        }),
                                    ))
                                    .child(spine_quick_tile(
                                        "q-pin",
                                        IconName::Pin,
                                        "钉图",
                                        cx.listener(|this, _, _, cx| {
                                            this.open_clipboard_tool("pin", cx);
                                        }),
                                    ))
                                    .child(spine_quick_tile(
                                        "q-ocr",
                                        IconName::ScanText,
                                        "识字",
                                        cx.listener(|this, _, _, cx| {
                                            this.open_clipboard_tool("ocr", cx);
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(8.))
                            .border_t_1()
                            .border_color(c(INK_RULE_LIGHT))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .text_color(c(INK_MUTED))
                                    .child(format!("v{}", tuojian_core::VERSION)),
                            )
                            .child(mini_seal("素宣")),
                    ),
            )
            .child(spine_binding())
    }

    fn render_general(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dir_focused = self.output_dir.read(cx).focus_handle(cx).is_focused(window);
        let tpl_focused = self
            .filename_template
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(page_heading(
                "常规",
                "卷壹",
                "控制普通截图落盘、剪贴板复制、预览行为与开机驻留；保存后立即生效。",
                "素宣轻墨",
            ))
            .child(wusilan_sheet(
                "成图与驻留",
                "日常偏好",
                div()
                    .flex()
                    .flex_col()
                    .child(ruled_row(
                        "默认保存图片文件",
                        "截图完成后按下方目录与命名模板自动落盘。",
                        seal_toggle(
                            "p-save",
                            self.pref_save,
                            cx.listener(|this, _, _, cx| {
                                this.pref_save = !this.pref_save;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "默认复制至剪贴板",
                        "仅影响普通区域截图；长截图完成时默认始终复制全图。",
                        seal_toggle(
                            "p-copy",
                            self.pref_copy,
                            cx.listener(|this, _, _, cx| {
                                this.pref_copy = !this.pref_copy;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "完成后打开查看器",
                        "开启后每次截图都会在宣纸查看器中展卷预览。",
                        seal_toggle(
                            "p-prev",
                            self.pref_always_preview,
                            cx.listener(|this, _, _, cx| {
                                this.pref_always_preview = !this.pref_always_preview;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "开机随席驻留",
                        "随会话启动截图守护与系统托盘，不改动合成器快捷键。",
                        seal_toggle(
                            "p-auto",
                            self.autostart_enabled,
                            cx.listener(|this, _, _, cx| {
                                this.autostart_enabled = !this.autostart_enabled;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    )),
            ))
            .child(wusilan_sheet(
                "落盘路径与命名",
                "输出位置",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(field_block(
                        "保存目录",
                        "绝对路径；留空使用默认目录",
                        letter_input(&self.output_dir, dir_focused),
                    ))
                    .child(field_block(
                        "文件名模板",
                        "占位符：{kind} 类型 / {date} 日期 / {time} 时间",
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(letter_input(&self.filename_template, tpl_focused))
                            .child({
                                let raw =
                                    self.filename_template.read(cx).value().trim().to_string();
                                match prefs::preview_filename_template(&raw) {
                                    Ok(stem) => div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(11.5))
                                        .text_color(c(JADE))
                                        .child(format!("示例：{stem}.png（落盘时附微秒防重名）"))
                                        .into_any_element(),
                                    Err(err) => div()
                                        .font_family(FONT_SERIF)
                                        .text_size(px(11.5))
                                        .text_color(c(CINNABAR))
                                        .child(format!("模板无效：{err}"))
                                        .into_any_element(),
                                }
                            }),
                    )),
            ))
    }

    fn render_api(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base_f = self
            .api_base_url
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let key_f = self.api_key.read(cx).focus_handle(cx).is_focused(window);
        let env_f = self
            .api_key_env
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let proxy_f = self.api_proxy.read(cx).focus_handle(cx).is_focused(window);
        let timeout_f = self
            .api_timeout_s
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(page_heading(
                "接口",
                "卷贰",
                "翻译与视觉 OCR 共用一套 OpenAI 兼容接口；秘钥文件以 0600 权限原子保存。",
                "凭信通达",
            ))
            .child(wusilan_sheet(
                "服务端点与秘钥",
                "兼容 /v1",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(field_block(
                        "接口地址（base_url）",
                        "填至 /v1，不含 /chat/completions",
                        letter_input(&self.api_base_url, base_f),
                    ))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .py(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(FONT_SERIF)
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(INK_PRIMARY))
                                            .child("内联秘钥（api_key）"),
                                    )
                                    .child(carved_button(
                                        "btn-toggle-key",
                                        if self.key_visible { "隐去" } else { "显露" },
                                        SlipButtonKind::GhostInk,
                                        cx.listener(|this, _, window, cx| {
                                            this.key_visible = !this.key_visible;
                                            let masked = !this.key_visible;
                                            this.api_key.update(cx, |s, cx| {
                                                s.set_masked(masked, window, cx)
                                            });
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(letter_input(&self.api_key, key_f)),
                    )
                    .child(field_block(
                        "秘钥环境变量名",
                        "内联留空时依次尝试此变量、TUOJIAN_API_KEY、OPENAI_API_KEY",
                        letter_input(&self.api_key_env, env_f),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(20.))
                            .child(div().flex_1().child(field_block(
                                "HTTP 代理",
                                "留空跟随系统；填 none 强制直连",
                                letter_input(&self.api_proxy, proxy_f),
                            )))
                            .child(div().w(px(160.)).child(field_block(
                                "超时（秒）",
                                "1–600",
                                letter_input(&self.api_timeout_s, timeout_f),
                            ))),
                    )
                    .child(
                        div()
                            .pt(px(8.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(c(INK_MUTED))
                                    .child(if self.probed_models.is_empty() {
                                        "探测结果仅显示前 6 个模型名称".to_string()
                                    } else {
                                        format!("示例：{}", self.probed_models.join(", "))
                                    }),
                            )
                            .child(carved_button(
                                "btn-probe",
                                if self.probing {
                                    "探测中…"
                                } else {
                                    "测通并取模型"
                                },
                                SlipButtonKind::PaperSecondary,
                                cx.listener(|this, _, _, cx| {
                                    this.test_connection(cx);
                                }),
                            )),
                    ),
            ))
    }

    fn render_text(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let langs_f = self.ocr_langs.read(cx).focus_handle(cx).is_focused(window);
        let up_f = self
            .ocr_upscale
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let omodel_f = self
            .ocr_api_model
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let oto_f = self
            .ocr_api_timeout_s
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let model_f = self.llm_model.read(cx).focus_handle(cx).is_focused(window);
        let fb_f = self
            .llm_fallbacks
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let tl_f = self
            .llm_target_lang
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let gl_f = self
            .llm_glossary
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(page_heading(
                "识译",
                "卷叁",
                "内置 Tesseract 离线可用；切换视觉模型后若请求失败仍自动回退至本地引擎。",
                "识字辨音",
            ))
            .child(wusilan_sheet(
                "OCR 识字引擎",
                "内置 / 视觉模型",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(ruled_row(
                        "识别方式",
                        "下方语言包 / 预处理 / 放大仅作用于本地 Tesseract。",
                        ruled_tabs(
                            "ocr-mode",
                            &["内置 Tesseract", "API 视觉模型"],
                            self.ocr_engine_idx,
                            cx.listener(|this, idx, _, cx| {
                                this.ocr_engine_idx = *idx;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "图像预处理",
                        "自动增强暗淡字色、渐变与低对比度干扰背景。",
                        seal_toggle(
                            "ocr-prep",
                            self.ocr_preprocess,
                            cx.listener(|this, _, _, cx| {
                                this.ocr_preprocess = !this.ocr_preprocess;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(16.))
                            .child(div().flex_1().child(field_block(
                                "语言包",
                                "chi_sim+eng",
                                letter_input(&self.ocr_langs, langs_f),
                            )))
                            .child(div().w(px(120.)).child(field_block(
                                "放大倍数",
                                "1.0–6.0",
                                letter_input(&self.ocr_upscale, up_f),
                            )))
                            .child(div().flex_1().child(field_block(
                                "视觉模型",
                                "留空复用主模型",
                                letter_input(&self.ocr_api_model, omodel_f),
                            )))
                            .child(div().w(px(108.)).child(field_block(
                                "超时（秒）",
                                "1–600",
                                letter_input(&self.ocr_api_timeout_s, oto_f),
                            ))),
                    ),
            ))
            .child(wusilan_sheet(
                "译文与术语表",
                "API 翻译",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(16.))
                            .child(div().flex_1().child(field_block(
                                "主翻译模型",
                                "OpenAI 兼容模型 ID",
                                letter_input(&self.llm_model, model_f),
                            )))
                            .child(div().w(px(180.)).child(field_block(
                                "目标语言",
                                "默认简体中文",
                                letter_input(&self.llm_target_lang, tl_f),
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(16.))
                            .child(div().flex_1().child(field_block(
                                "备用模型",
                                "逗号分隔；仅拒绝时顺延",
                                letter_input(&self.llm_fallbacks, fb_f),
                            )))
                            .child(div().flex_1().child(field_block(
                                "术语表",
                                "原样或 API=接口，逗号分隔",
                                letter_input(&self.llm_glossary, gl_f),
                            ))),
                    ),
            ))
    }

    fn render_longshot(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let poll_f = self.ls_poll_ms.read(cx).focus_handle(cx).is_focused(window);
        let shift_f = self
            .ls_min_shift
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let diff_f = self
            .ls_max_diff
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let ctl = platform::window_control();
        let cap = platform::detect_capture_capability();

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(page_heading(
                "长卷",
                "卷肆",
                "长截图拼接阈值与运行能力诊断；UI 本身不绑定具体合成器。",
                "长卷续接",
            ))
            .child(wusilan_sheet(
                "拼接与采样阈值",
                "默认已过回归",
                div()
                    .flex()
                    .flex_row()
                    .gap(px(18.))
                    .child(div().flex_1().child(field_block(
                        "最小采样间隔（ms）",
                        "0 为紧接连续采样",
                        letter_input(&self.ls_poll_ms, poll_f),
                    )))
                    .child(div().flex_1().child(field_block(
                        "最小有效位移（px）",
                        "1–200",
                        letter_input(&self.ls_min_shift, shift_f),
                    )))
                    .child(div().flex_1().child(field_block(
                        "最大重叠差异",
                        "越低越严格，默认 9.0",
                        letter_input(&self.ls_max_diff, diff_f),
                    ))),
            ))
            .child(wusilan_sheet(
                "运行环境诊断",
                "能力探测",
                div()
                    .flex()
                    .flex_col()
                    .child(ledger_pair("抓屏能力", cap.label()))
                    .child(ledger_pair("窗口增强适配", ctl.name()))
                    .child(ledger_pair(
                        "配置文件",
                        short_home_path(&paths::config_path()),
                    ))
                    .child(ledger_pair("偏好文件", short_home_path(&prefs::path()))),
            ))
    }

    fn render_record(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dir_f = self
            .rec_output_dir
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let tpl_f = self
            .rec_filename_template
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let fps_f = self.rec_fps.read(cx).focus_handle(cx).is_focused(window);
        let active_container =
            RECORD_CONTAINERS[self.rec_container_idx.min(RECORD_CONTAINERS.len() - 1)];
        let codec_labels = ["H.264", "HEVC", "AV1", "VP9"];
        let quality_labels = ["均衡", "高清", "极清", "原画"];
        let audio_labels = ["静音", "系统音", "麦克风", "双音轨"];
        let container_labels = ["MP4", "MKV", "WebM"];
        let fps_badge = self.rec_fps.read(cx).value().trim().to_string();
        let fps_badge = if fps_badge.is_empty() {
            "60".to_string()
        } else {
            fps_badge
        };
        let backend_status = if record::available() {
            "gpu-screen-recorder（已就绪）"
        } else {
            "未检测到 gpu-screen-recorder"
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(page_heading(
                "录屏",
                "卷伍",
                "原生硬件录屏配置，仅使用 gpu-screen-recorder；修改保存后下次录屏生效。",
                "荧幕留影",
            ))
            // 成片规格铭牌（矿彩点缀，一眼确认当前参数组合）
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(2.))
                    .bg(hsla(0.10, 0.30, 0.87, 0.58))
                    .border_1()
                    .border_color(c(INK_RULE_LIGHT))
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
                            .child(ui_icon(IconName::Video, 13.5, c(INK_SECONDARY)))
                            .child(
                                div()
                                    .font_family(FONT_SERIF)
                                    .text_size(px(11.5))
                                    .text_color(c(INK_SECONDARY))
                                    .child("当前成片规格"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(status_stamp(
                                format!("{fps_badge} fps"),
                                INDIGO,
                                INDIGO_WASH,
                            ))
                            .child(status_stamp(
                                format!(
                                    "{} · {}",
                                    codec_labels[self.rec_codec_idx.min(codec_labels.len() - 1)],
                                    quality_labels
                                        [self.rec_quality_idx.min(quality_labels.len() - 1)]
                                ),
                                OCHRE,
                                OCHRE_WASH,
                            ))
                            .child(status_stamp(
                                container_labels
                                    [self.rec_container_idx.min(container_labels.len() - 1)],
                                JADE,
                                JADE_WASH,
                            ))
                            .child(if self.rec_audio_idx == 0 {
                                status_stamp("静音", INK_MUTED, PAPER_SPINE)
                            } else {
                                status_stamp(
                                    audio_labels[self.rec_audio_idx.min(audio_labels.len() - 1)],
                                    CINNABAR,
                                    SEAL_WASH,
                                )
                            }),
                    ),
            )
            .child(wusilan_sheet(
                "视频与音频参数",
                backend_status,
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(24.))
                            .child(div().flex_1().child(field_block(
                                "录屏保存目录",
                                "默认 ~/Videos/录屏",
                                letter_input(&self.rec_output_dir, dir_f),
                            )))
                            .child(div().w(px(190.)).child(field_block(
                                "帧率（fps）",
                                "1–240，默认 60",
                                letter_input(&self.rec_fps, fps_f),
                            ))),
                    )
                    .child(field_block(
                        "文件名模板",
                        "占位符：{kind} 类型（region/fullscreen）/ {date} 日期 / {time} 时间",
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(letter_input(&self.rec_filename_template, tpl_f))
                            .child({
                                let raw = self
                                    .rec_filename_template
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                match record::preview_filename_template(&raw, active_container) {
                                    Ok(name) => div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(11.5))
                                        .text_color(c(JADE))
                                        .child(format!("示例：{name}（重名时自动附序号）"))
                                        .into_any_element(),
                                    Err(err) => div()
                                        .font_family(FONT_SERIF)
                                        .text_size(px(11.5))
                                        .text_color(c(CINNABAR))
                                        .child(format!("模板无效：{err}"))
                                        .into_any_element(),
                                }
                            }),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "默认音轨",
                        "默认开启系统声音；开始后在托盘暂停/停止/取消，或再按快捷键停止。",
                        ruled_tabs(
                            "rec-audio",
                            &["静音", "系统音", "麦克风", "双音轨"],
                            self.rec_audio_idx,
                            cx.listener(|this, idx, _, cx| {
                                this.rec_audio_idx = *idx;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .when(self.rec_audio_idx != 0, |card| {
                        let out_label = if self.rec_audio_output_device.is_empty() {
                            "输出：默认".to_string()
                        } else {
                            let label = self
                                .rec_audio_devices
                                .iter()
                                .find(|d| d.id == self.rec_audio_output_device)
                                .map(|d| d.label.as_str())
                                .unwrap_or(&self.rec_audio_output_device);
                            format!("输出：{label}")
                        };
                        let in_label = if self.rec_audio_input_device.is_empty() {
                            "输入：默认".to_string()
                        } else {
                            let label = self
                                .rec_audio_devices
                                .iter()
                                .find(|d| d.id == self.rec_audio_input_device)
                                .map(|d| d.label.as_str())
                                .unwrap_or(&self.rec_audio_input_device);
                            format!("输入：{label}")
                        };
                        card.child(ink_hairline()).child(ruled_row(
                            "音轨设备",
                            "点击按钮在已探测设备间切换（留空使用系统默认）。",
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .when(matches!(self.rec_audio_idx, 1 | 3), |r| {
                                    r.child(carved_button(
                                        "rec-dev-out",
                                        out_label,
                                        SlipButtonKind::PaperSecondary,
                                        cx.listener(|this, _, _, cx| {
                                            let choices: Vec<String> =
                                                std::iter::once(String::new())
                                                    .chain(
                                                        this.rec_audio_devices
                                                            .iter()
                                                            .filter(|d| {
                                                                (d.id.contains("output")
                                                                    || d.id.contains("monitor"))
                                                                    && d.id != "default_output"
                                                            })
                                                            .map(|d| d.id.clone()),
                                                    )
                                                    .collect();
                                            let cur = choices
                                                .iter()
                                                .position(|id| id == &this.rec_audio_output_device)
                                                .unwrap_or(0);
                                            this.rec_audio_output_device =
                                                choices[(cur + 1) % choices.len()].clone();
                                            this.dirty = true;
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .when(matches!(self.rec_audio_idx, 2 | 3), |r| {
                                    r.child(carved_button(
                                        "rec-dev-in",
                                        in_label,
                                        SlipButtonKind::PaperSecondary,
                                        cx.listener(|this, _, _, cx| {
                                            let choices: Vec<String> =
                                                std::iter::once(String::new())
                                                    .chain(
                                                        this.rec_audio_devices
                                                            .iter()
                                                            .filter(|d| {
                                                                d.id.contains("input")
                                                                    && !d.id.contains("monitor")
                                                                    && d.id != "default_input"
                                                            })
                                                            .map(|d| d.id.clone()),
                                                    )
                                                    .collect();
                                            let cur = choices
                                                .iter()
                                                .position(|id| id == &this.rec_audio_input_device)
                                                .unwrap_or(0);
                                            this.rec_audio_input_device =
                                                choices[(cur + 1) % choices.len()].clone();
                                            this.dirty = true;
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .child(carved_button(
                                    "rec-dev-refresh",
                                    "刷新",
                                    SlipButtonKind::GhostInk,
                                    cx.listener(|_, _, _, cx| {
                                        let task = cx
                                            .background_executor()
                                            .spawn(async move { record::list_audio_devices() });
                                        cx.spawn(async move |this, cx| {
                                            let devices = task.await;
                                            let _ = this.update(cx, |this, cx| {
                                                let count = devices.len();
                                                this.rec_audio_devices = devices;
                                                this.status = Some(StatusTone::Info(
                                                    format!("已探测 {count} 个音频设备").into(),
                                                ));
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }),
                                )),
                        ))
                    })
                    .child(ink_hairline())
                    .child(ruled_row(
                        "视频编码",
                        "优先使用核显 VA-API 硬件编码，不支持时自动降级。",
                        ruled_tabs(
                            "rec-codec",
                            &["H.264", "HEVC", "AV1", "VP9"],
                            self.rec_codec_idx,
                            cx.listener(|this, idx: &usize, _, cx| {
                                let chosen_codec =
                                    RECORD_CODECS[(*idx).min(RECORD_CODECS.len() - 1)];
                                let cur_container = RECORD_CONTAINERS
                                    [this.rec_container_idx.min(RECORD_CONTAINERS.len() - 1)];
                                if let Err(msg) =
                                    validate_codec_container(chosen_codec, cur_container)
                                {
                                    this.status = Some(StatusTone::Warn(msg.into()));
                                    cx.notify();
                                    return;
                                }
                                this.rec_codec_idx = *idx;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "画质档位",
                        "档位越高体积越大。",
                        ruled_tabs(
                            "rec-quality",
                            &["均衡", "高清", "极清", "原画"],
                            self.rec_quality_idx,
                            cx.listener(|this, idx, _, cx| {
                                this.rec_quality_idx = *idx;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "封装格式",
                        "MP4 兼容性最好；MKV 更耐意外中断；WebM 仅支持 VP9 / AV1。",
                        ruled_tabs(
                            "rec-container",
                            &["MP4", "MKV", "WebM"],
                            self.rec_container_idx,
                            cx.listener(|this, idx, _, cx| {
                                this.rec_container_idx = *idx;
                                let next_container =
                                    RECORD_CONTAINERS[(*idx).min(RECORD_CONTAINERS.len() - 1)];
                                let cur_codec =
                                    RECORD_CODECS[this.rec_codec_idx.min(RECORD_CODECS.len() - 1)];
                                if !is_codec_supported_in_container(cur_codec, next_container) {
                                    let fallback = default_codec_for_container(next_container);
                                    this.rec_codec_idx = index_in(RECORD_CODECS, fallback, 3);
                                    this.status = Some(StatusTone::Info(
                                        format!(
                                            "{} 不支持 {}，已自动切换为 {}",
                                            next_container.to_ascii_uppercase(),
                                            cur_codec.to_ascii_uppercase(),
                                            fallback.to_ascii_uppercase()
                                        )
                                        .into(),
                                    ));
                                }
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(ink_hairline())
                    .child(ruled_row(
                        "录制鼠标指针",
                        "关闭后画面中不显示系统光标。",
                        seal_toggle(
                            "rec-cursor",
                            self.rec_cursor,
                            cx.listener(|this, _, _, cx| {
                                this.rec_cursor = !this.rec_cursor;
                                this.dirty = true;
                                cx.notify();
                            }),
                        ),
                    )),
            ))
    }

    fn locate_helper(name: &str) -> Option<PathBuf> {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let sibling = dir.join(name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        tuojian_core::proc::which(name)
    }

    fn fetch_shortcuts_snapshot(action: Option<&'static str>) -> ShortcutsSnapshot {
        let mut snap = ShortcutsSnapshot {
            loaded: true,
            ..ShortcutsSnapshot::default()
        };
        if let Some(ui) = Self::locate_helper("tuojian-ui") {
            let cmd = action.unwrap_or("status");
            let args = ["shortcuts-control", cmd];
            if let Some(out) =
                tuojian_core::proc::run(&ui, &args, std::time::Duration::from_secs(5))
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&out.stdout)
            {
                snap.phase = val["phase"].as_str().unwrap_or("unknown").to_string();
                snap.message = val["message"]
                    .as_str()
                    .unwrap_or("未返回快捷键授权详情")
                    .to_string();
                snap.can_configure = val["can_configure"].as_bool().unwrap_or(false);
                if let Some(map) = val["bindings"].as_object() {
                    snap.bindings = map
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                        .collect();
                }
            } else {
                snap.phase = "unavailable".into();
                snap.message = "无法读取 tuojian-ui 全局快捷键服务".into();
            }
        } else {
            snap.phase = "missing".into();
            snap.message = "未找到伴生进程 tuojian-ui".into();
        }
        if tuojian_core::compositor::detect() == tuojian_core::compositor::Compositor::Niri
            && let Some(cli) = Self::locate_helper("tuojian")
            && let Some(out) = tuojian_core::proc::run(
                &cli,
                &["shortcuts", "legacy-list"],
                std::time::Duration::from_secs(4),
            )
        {
            let text = out.stdout.trim();
            snap.niri_legacy = if text.is_empty() {
                "未检测到托管的 niri 快捷键块".into()
            } else {
                text.to_string()
            };
        }
        snap
    }

    fn run_shortcuts_action(&mut self, action: Option<&'static str>, cx: &mut Context<Self>) {
        if self.shortcuts.busy {
            return;
        }
        self.shortcuts.busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { Self::fetch_shortcuts_snapshot(action) });
        cx.spawn(async move |this, cx| {
            let snap = task.await;
            let _ = this.update(cx, |this, cx| {
                this.shortcuts = snap;
                cx.notify();
            });
        })
        .detach();
    }

    fn run_niri_legacy_cmd(&mut self, sub: &'static str, cx: &mut Context<Self>) {
        if self.shortcuts.busy {
            return;
        }
        self.confirm_niri_install = false;
        self.shortcuts.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let outcome = Self::locate_helper("tuojian")
                .and_then(|cli| {
                    tuojian_core::proc::run(
                        &cli,
                        &["shortcuts", sub],
                        std::time::Duration::from_secs(5),
                    )
                })
                .map(|out| {
                    if out.success {
                        Ok(out.stdout.trim().to_string())
                    } else {
                        Err(out.stderr.trim().to_string())
                    }
                })
                .unwrap_or_else(|| Err("无法调用 tuojian shortcuts".into()));
            let snap = Self::fetch_shortcuts_snapshot(None);
            (outcome, snap)
        });
        cx.spawn(async move |this, cx| {
            let (outcome, snap) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.shortcuts = snap;
                this.status = Some(match outcome {
                    Ok(msg) if !msg.is_empty() => StatusTone::Ok(msg.into()),
                    Ok(_) => StatusTone::Ok("已完成 niri 快捷键操作".into()),
                    Err(err) if !err.is_empty() => StatusTone::Error(err.into()),
                    Err(_) => StatusTone::Error("niri 快捷键操作失败".into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn render_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_niri =
            tuojian_core::compositor::detect() == tuojian_core::compositor::Compositor::Niri;
        let (phase_label, phase_fg, phase_bg) = match self.shortcuts.phase.as_str() {
            "active" => ("已生效", JADE, JADE_WASH),
            "pending" | "authorizing" => ("待授权", OCHRE, OCHRE_WASH),
            "disabled" | "stopped" => ("未启用", INK_MUTED, PAPER_SPINE),
            "" => ("未探测", INK_MUTED, PAPER_SPINE),
            _ => ("异常", CINNABAR, SEAL_WASH),
        };
        let status_msg = if self.shortcuts.busy {
            "正在查询系统快捷键状态…".to_string()
        } else if self.shortcuts.loaded {
            self.shortcuts.message.clone()
        } else {
            "点击「刷新状态」读取 XDG GlobalShortcuts 授权情况。".to_string()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(page_heading(
                "热键",
                "卷陆",
                "应用全局快捷键通过系统授权启用；桌面配置变更必须显式确认。",
                "快捷执钥",
            ))
            .child(wusilan_sheet(
                "系统全局快捷键（XDG GlobalShortcuts）",
                "系统授权",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(status_stamp(phase_label, phase_fg, phase_bg))
                            .child(
                                div()
                                    .font_family(FONT_SERIF)
                                    .text_size(px(12.5))
                                    .text_color(c(INK_SECONDARY))
                                    .child(status_msg),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(carved_button(
                                "sc-refresh",
                                "刷新状态",
                                SlipButtonKind::PaperSecondary,
                                cx.listener(|this, _, _, cx| this.run_shortcuts_action(None, cx)),
                            ))
                            .child(carved_button(
                                "sc-enable",
                                "启用并申请授权",
                                SlipButtonKind::SealPrimary,
                                cx.listener(|this, _, _, cx| {
                                    this.run_shortcuts_action(Some("enable"), cx)
                                }),
                            ))
                            .child(carved_button(
                                "sc-disable",
                                "停用",
                                SlipButtonKind::GhostInk,
                                cx.listener(|this, _, _, cx| {
                                    this.run_shortcuts_action(Some("disable"), cx)
                                }),
                            ))
                            .when(self.shortcuts.can_configure, |row| {
                                row.child(carved_button(
                                    "sc-config",
                                    "打开系统配置",
                                    SlipButtonKind::PaperSecondary,
                                    cx.listener(|this, _, _, cx| {
                                        this.run_shortcuts_action(Some("configure"), cx)
                                    }),
                                ))
                            }),
                    )
                    .when(!self.shortcuts.bindings.is_empty(), |card| {
                        card.child(ink_hairline()).child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(self.shortcuts.bindings.iter().map(|(id, chord)| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(FONT_SERIF)
                                                .text_size(px(12.))
                                                .text_color(c(INK_SECONDARY))
                                                .child(id.clone()),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(12.))
                                                .text_color(c(INK_PRIMARY))
                                                .child(chord.clone()),
                                        )
                                })),
                        )
                    }),
            ))
            .when(is_niri, |col| {
                col.child(wusilan_sheet(
                    "niri 兼容绑定（仅显式确认后写入）",
                    "手动确认",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(11.5))
                                .text_color(c(INK_SECONDARY))
                                .child(if self.shortcuts.niri_legacy.is_empty() {
                                    "点击「刷新状态」只读查看当前 config.kdl 中的托管绑定。"
                                        .to_string()
                                } else {
                                    self.shortcuts.niri_legacy.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(carved_button(
                                    "sc-niri-ask",
                                    "写入 niri 托管块…",
                                    SlipButtonKind::PaperSecondary,
                                    cx.listener(|this, _, _, cx| {
                                        this.confirm_niri_install = true;
                                        cx.notify();
                                    }),
                                ))
                                .child(carved_button(
                                    "sc-niri-remove",
                                    "移除托管块",
                                    SlipButtonKind::GhostInk,
                                    cx.listener(|this, _, _, cx| {
                                        this.run_niri_legacy_cmd("remove", cx)
                                    }),
                                )),
                        )
                        .when(self.confirm_niri_install, |card| {
                            card.child(
                                div()
                                    .rounded(px(2.))
                                    .bg(c(SEAL_WASH))
                                    .border_1()
                                    .border_color(c(CINNABAR))
                                    .p(px(10.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .font_family(FONT_SERIF)
                                            .text_size(px(12.))
                                            .text_color(c(CINNABAR))
                                            .child("将自动备份 config.kdl 后写入托管快捷键块并校验，确认写入？"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(carved_button(
                                                "sc-niri-cancel",
                                                "取消",
                                                SlipButtonKind::GhostInk,
                                                cx.listener(|this, _, _, cx| {
                                                    this.confirm_niri_install = false;
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(carved_button(
                                                "sc-niri-confirm",
                                                "确认写入",
                                                SlipButtonKind::SealPrimary,
                                                cx.listener(|this, _, _, cx| {
                                                    this.run_niri_legacy_cmd("install", cx)
                                                }),
                                            )),
                                    ),
                            )
                        }),
                ))
            })
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.confirm_close {
            return div()
                .w_full()
                .px(px(24.))
                .py(px(11.))
                .border_t_1()
                .border_color(c(CINNABAR))
                .bg(c(SEAL_WASH))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .text_size(px(12.5))
                        .text_color(c(CINNABAR))
                        .child("仍有未落盘改动，是否先保存再关闭？"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(carved_button(
                            "p-close-discard",
                            "放弃并关闭",
                            SlipButtonKind::GhostInk,
                            |_, window, _| window.remove_window(),
                        ))
                        .child(carved_button(
                            "p-close-cancel",
                            "继续编辑",
                            SlipButtonKind::PaperSecondary,
                            cx.listener(|this, _, _, cx| {
                                this.confirm_close = false;
                                cx.notify();
                            }),
                        ))
                        .child(carved_button(
                            "p-close-save",
                            "保存并关闭",
                            SlipButtonKind::SealPrimary,
                            cx.listener(|this, _, window, cx| {
                                if this.save_all(cx) {
                                    window.remove_window();
                                }
                            }),
                        )),
                )
                .into_any_element();
        }

        let status_el = match &self.status {
            Some(StatusTone::Ok(msg)) => {
                status_stamp(msg.clone(), JADE, JADE_WASH).into_any_element()
            }
            Some(StatusTone::Warn(msg)) => {
                status_stamp(msg.clone(), OCHRE, OCHRE_WASH).into_any_element()
            }
            Some(StatusTone::Info(msg)) => {
                status_stamp(msg.clone(), INDIGO, INDIGO_WASH).into_any_element()
            }
            Some(StatusTone::Error(msg)) => {
                status_stamp(msg.clone(), CINNABAR, SEAL_WASH).into_any_element()
            }
            None if self.dirty => {
                status_stamp("有未落盘改动", OCHRE, OCHRE_WASH).into_any_element()
            }
            None => div()
                .font_family(FONT_SERIF)
                .text_size(px(12.))
                .text_color(c(INK_MUTED))
                .child("改动仅在点击「落盘保存」后生效")
                .into_any_element(),
        };

        div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(10.))
            .border_t_1()
            .border_color(c(INK_RULE_LIGHT))
            .bg(c(PAPER_SLIP))
            .flex()
            .items_center()
            .justify_between()
            .child(status_el)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(carved_button(
                        "panel-reset",
                        "复原初值",
                        SlipButtonKind::PaperSecondary,
                        cx.listener(|this, _, window, cx| {
                            this.reset_form(window, cx);
                        }),
                    ))
                    .child(carved_button(
                        "panel-save",
                        "落盘保存",
                        SlipButtonKind::SealPrimary,
                        cx.listener(|this, _, _, cx| {
                            let _ = this.save_all(cx);
                        }),
                    )),
            )
            .into_any_element()
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div().flex_1().min_h_0().overflow_y_scrollbar().child(
                    div()
                        .max_w(px(860.))
                        .px(px(24.))
                        .py(px(12.))
                        .child(match self.page {
                            PanelPage::General => {
                                self.render_general(window, cx).into_any_element()
                            }
                            PanelPage::Api => self.render_api(window, cx).into_any_element(),
                            PanelPage::Text => self.render_text(window, cx).into_any_element(),
                            PanelPage::Longshot => {
                                self.render_longshot(window, cx).into_any_element()
                            }
                            PanelPage::Record => self.render_record(window, cx).into_any_element(),
                            PanelPage::Shortcuts => self.render_shortcuts(cx).into_any_element(),
                        }),
                ),
            )
            .child(self.render_footer(cx));

        let body = div()
            .flex()
            .flex_row()
            .size_full()
            .child(self.render_spine(cx))
            .child(content);

        wusilan_window_shell(
            self.paper_bg.clone(),
            "拓笺 · Tuojian",
            "工作台",
            body,
            cx.listener(|this, _, window, cx| {
                this.request_close(window, cx);
            }),
        )
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            let k = ev.keystroke.key.as_str();
            let ctrl = ev.keystroke.modifiers.control;
            match k {
                "escape" => {
                    if this.confirm_close {
                        this.confirm_close = false;
                        cx.notify();
                    } else {
                        this.request_close(window, cx);
                    }
                    cx.stop_propagation();
                }
                "s" if ctrl => {
                    let _ = this.save_all(cx);
                    cx.stop_propagation();
                }
                "1" if ctrl => {
                    this.page = PanelPage::General;
                    cx.notify();
                    cx.stop_propagation();
                }
                "2" if ctrl => {
                    this.page = PanelPage::Api;
                    cx.notify();
                    cx.stop_propagation();
                }
                "3" if ctrl => {
                    this.page = PanelPage::Text;
                    cx.notify();
                    cx.stop_propagation();
                }
                "4" if ctrl => {
                    this.page = PanelPage::Longshot;
                    cx.notify();
                    cx.stop_propagation();
                }
                "5" if ctrl => {
                    this.page = PanelPage::Record;
                    cx.notify();
                    cx.stop_propagation();
                }
                "6" if ctrl => {
                    this.page = PanelPage::Shortcuts;
                    if !this.shortcuts.loaded && !this.shortcuts.busy {
                        this.run_shortcuts_action(None, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
        }))
    }
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn spine_quick_tile(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .cursor_pointer()
        .py(px(7.))
        .rounded(px(2.))
        .bg(hsla(0.108, 0.56, 0.97, 0.85))
        .border_1()
        .border_b_2()
        .border_color(c(INK_WOODBLOCK))
        .hover(|h| h.bg(c(PAPER_SPINE)))
        .active(|a| a.mt(px(1.)).border_b_1())
        .on_click(on_click)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .text_color(c(INK_PRIMARY))
        .child(ui_icon(icon, 14., c(INK_SECONDARY)))
        .child(label)
}

fn parse_u64(raw: &str, name: &str, range: std::ops::RangeInclusive<u64>) -> Result<u64, String> {
    let val = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{name}需为整数"))?;
    if !range.contains(&val) {
        return Err(format!("{name}范围需在 {}–{}", range.start(), range.end()));
    }
    Ok(val)
}

fn parse_f32(raw: &str, name: &str, range: std::ops::RangeInclusive<f32>) -> Result<f32, String> {
    let val = raw
        .trim()
        .parse::<f32>()
        .map_err(|_| format!("{name}需为数字"))?;
    if !val.is_finite() || !range.contains(&val) {
        return Err(format!("{name}范围需在 {}–{}", range.start(), range.end()));
    }
    Ok(val)
}

fn config_home_dir() -> Option<PathBuf> {
    paths::config_path()
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
}

fn short_home_path(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(rel) = path.strip_prefix(home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn index_in(choices: &[&str], value: &str, default_idx: usize) -> usize {
    choices
        .iter()
        .position(|c| *c == value)
        .unwrap_or(default_idx)
}
