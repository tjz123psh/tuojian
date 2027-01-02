//! 原生无控制笺录屏会话（仅 `gpu-screen-recorder` 单后端）。
//!
//! - 不再弹出悬浮控制笺，避免进入录屏画面；
//! - 区域录屏仅在选区外侧显示 4px 乌丝朱砂穿透边框（不侵入采集区域），全屏录屏零界面元素；
//! - 通过系统托盘「停止录屏 / 取消录屏」或快捷键（`SIGUSR1` 保存 / `SIGUSR2` 取消丢弃）结束。

use crate::overlay_dock::{OverlayHandles, edge_rects, spawn_highlight_strips};
use crate::recording_capsule::format_elapsed;
use crate::window_chrome::unique_window_id;
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tuojian_core::record::{
    self, AudioMode, RecordSession, RecordTarget, format_bytes, normalize_even_region,
};
use tuojian_core::{Config, io};

const HANDOFF_START_DELAY: Duration = Duration::from_millis(150);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

struct RecordSentinelView;

impl Render for RecordSentinelView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(transparent_black())
    }
}

fn finish_session(session: RecordSession) {
    let elapsed_secs = session.elapsed().as_secs();
    match session.finish() {
        Ok(path) => {
            let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            eprintln!("[tuojian-gpui] 录屏已保存：{}", path.display());
            notify_saved_with_actions(path, name, elapsed_secs, size_bytes);
        }
        Err(err) => {
            crate::runtime::set_exit_cancelled();
            io::notify("拓笺 录屏失败", &err, "normal");
        }
    }
}

fn notify_saved_with_actions(
    path: std::path::PathBuf,
    name: String,
    elapsed_secs: u64,
    size_bytes: u64,
) {
    let body = format!(
        "{name} · {} · {}",
        format_elapsed(elapsed_secs),
        format_bytes(size_bytes)
    );
    let Some(notify_bin) = tuojian_core::proc::which("notify-send") else {
        io::notify("拓笺 录屏已保存", &body, "normal");
        return;
    };
    thread::spawn(move || {
        let output = std::process::Command::new(notify_bin)
            .arg("--app-name=Tuojian")
            .arg("--urgency=normal")
            .arg("-A")
            .arg("open=打开文件")
            .arg("-A")
            .arg("dir=打开目录")
            .arg("拓笺 录屏已保存")
            .arg(&body)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(out) = output else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let target = match chosen.as_str() {
            "open" => Some(path.as_path()),
            "dir" => path.parent(),
            _ => None,
        };
        if let Some(target) = target
            && let Some(opener) = tuojian_core::proc::which("xdg-open")
            && let Ok(child) = std::process::Command::new(opener)
                .arg(target)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        {
            tuojian_core::proc::reap_in_background(child);
        }
    });
}

fn prepare_record(
    target: RecordTarget,
    audio_override: Option<AudioMode>,
) -> Result<(tuojian_core::config::RecordConfig, RecordTarget, AudioMode), String> {
    if !record::available() {
        return Err("未找到 gpu-screen-recorder，请先安装后重试".into());
    }
    let normalized = match target {
        RecordTarget::Fullscreen => RecordTarget::Fullscreen,
        RecordTarget::Region(rect) => {
            let even = normalize_even_region(rect)
                .ok_or_else(|| "录制区域尺寸无效（需至少 2×2 像素）".to_string())?;
            RecordTarget::Region(even)
        }
    };
    let cfg = Config::load().record;
    let audio = audio_override.unwrap_or_else(|| AudioMode::from_config(&cfg.audio));
    Ok((cfg, normalized, audio))
}

fn notify_started(target: RecordTarget, audio: AudioMode) {
    let scope = match target {
        RecordTarget::Fullscreen => "全屏".to_string(),
        RecordTarget::Region(r) => format!("{}×{}", r.w, r.h),
    };
    io::notify(
        "拓笺 录屏已开始",
        &format!(
            "{scope} · {} · 点托盘「停止录屏」或再按快捷键保存",
            audio.label()
        ),
        "normal",
    );
}

/// 无 GUI 阻塞录屏循环（供 `tuojian record --fullscreen` 等无需边框的场景直接运行，零 Vulkan/窗口开销）。
pub fn run_headless_record(target: RecordTarget, audio_override: Option<AudioMode>) -> i32 {
    let (cfg, normalized, audio) = match prepare_record(target, audio_override) {
        Ok(v) => v,
        Err(err) => {
            io::notify("拓笺 录屏", &err, "normal");
            return crate::runtime::EXIT_CANCELLED;
        }
    };
    crate::runtime::arm_finish_signal(true);
    crate::runtime::arm_cancel_signal(true);

    let mut session = match RecordSession::start(&cfg, normalized, audio) {
        Ok(s) => s,
        Err(err) => {
            crate::runtime::arm_finish_signal(false);
            crate::runtime::arm_cancel_signal(false);
            io::notify("拓笺 录屏失败", &err, "normal");
            return crate::runtime::EXIT_CANCELLED;
        }
    };
    notify_started(normalized, audio);

    loop {
        if crate::runtime::take_cancel_signal() {
            session.cancel();
            crate::runtime::arm_finish_signal(false);
            crate::runtime::arm_cancel_signal(false);
            io::notify("拓笺 录屏", "已取消并丢弃本次录制", "low");
            return crate::runtime::EXIT_CANCELLED;
        }
        if crate::runtime::take_finish_signal() {
            finish_session(session);
            crate::runtime::arm_finish_signal(false);
            crate::runtime::arm_cancel_signal(false);
            return crate::runtime::exit_code();
        }
        if let Some(err) = session.poll_exit() {
            crate::runtime::arm_finish_signal(false);
            crate::runtime::arm_cancel_signal(false);
            io::notify("拓笺 录屏中断", &err, "normal");
            return crate::runtime::EXIT_CANCELLED;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn spawn_invisible_sentinel(handles: Arc<Mutex<OverlayHandles>>, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1.), px(1.)),
        ))),
        titlebar: None,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "tuojian-record-host".to_string(),
            layer: Layer::Background,
            anchor: Anchor::TOP | Anchor::LEFT,
            exclusive_zone: Some(px(-1.)),
            exclusive_edge: None,
            margin: Some((px(0.), px(0.), px(0.), px(0.))),
            keyboard_interactivity: KeyboardInteractivity::None,
        }),
        is_resizable: false,
        window_decorations: Some(WindowDecorations::Server),
        app_id: Some(unique_window_id("record-host")),
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        ..Default::default()
    };
    let task = cx.open_window(options, |window, cx| {
        window.set_input_region(Some(&[]));
        cx.new(|_| RecordSentinelView)
    });
    cx.spawn(async move |cx| {
        if let Ok(wh) = task.await {
            cx.update(|cx| {
                handles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .register_or_close(wh.into(), cx);
            });
        }
    })
    .detach();
}

/// 在 GPUI 应用内启动无控制笺录屏：立即开录，区域模式仅在选区外侧显示 4px 穿透边框。
///
/// 由调用方在自身事件回调内直接调用 `window.remove_window()` 关闭旧窗口，
/// 避免在窗口可变借用期间重入 `cx.update_window()` 导致关闭静默失败。
pub fn open_record(
    target: RecordTarget,
    screen_hint: Option<(i32, i32)>,
    audio_override: Option<AudioMode>,
    from_handoff: bool,
    cx: &mut App,
) {
    let (cfg, normalized, audio) = match prepare_record(target, audio_override) {
        Ok(v) => v,
        Err(err) => {
            io::notify("拓笺 录屏", &err, "normal");
            crate::runtime::set_exit_cancelled();
            cx.quit();
            return;
        }
    };

    crate::runtime::arm_finish_signal(true);
    crate::runtime::arm_cancel_signal(true);
    crate::runtime::notify_handoff_record();

    let screen = screen_hint.or_else(|| {
        cx.primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| {
                let s = d.bounds().size;
                (f32::from(s.width) as i32, f32::from(s.height) as i32)
            })
    });

    let overlays = Arc::new(Mutex::new(OverlayHandles::default()));
    let mut has_border_windows = false;
    if let (RecordTarget::Region(rect), Some(screen_size)) =
        (normalized, screen.filter(|&(w, h)| w > 0 && h > 0))
        && !edge_rects(rect, screen_size, crate::overlay_dock::HIGHLIGHT_W).is_empty()
    {
        spawn_highlight_strips(
            rect,
            screen_size,
            "tuojian-record-highlight",
            Arc::clone(&overlays),
            cx,
        );
        has_border_windows = true;
    }
    if !has_border_windows {
        spawn_invisible_sentinel(Arc::clone(&overlays), cx);
    }

    let start_delay = if from_handoff {
        HANDOFF_START_DELAY
    } else {
        Duration::ZERO
    };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_bg = Arc::clone(&done);
    let overlays_cleanup = Arc::clone(&overlays);

    thread::spawn(move || {
        if !start_delay.is_zero() {
            let deadline = std::time::Instant::now() + start_delay;
            while std::time::Instant::now() < deadline {
                if crate::runtime::take_cancel_signal() {
                    crate::runtime::set_exit_cancelled();
                    io::notify("拓笺 录屏", "已取消本次录制", "low");
                    done_bg.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        let mut session = match RecordSession::start(&cfg, normalized, audio) {
            Ok(s) => s,
            Err(err) => {
                crate::runtime::set_exit_cancelled();
                io::notify("拓笺 录屏失败", &err, "normal");
                done_bg.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        notify_started(normalized, audio);

        loop {
            if crate::runtime::take_cancel_signal() {
                session.cancel();
                crate::runtime::set_exit_cancelled();
                io::notify("拓笺 录屏", "已取消并丢弃本次录制", "low");
                break;
            }
            if crate::runtime::take_finish_signal() {
                finish_session(session);
                break;
            }
            if let Some(err) = session.poll_exit() {
                crate::runtime::set_exit_cancelled();
                io::notify("拓笺 录屏中断", &err, "normal");
                break;
            }
            thread::sleep(POLL_INTERVAL);
        }
        done_bg.store(true, std::sync::atomic::Ordering::Release);
    });

    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            if done.load(std::sync::atomic::Ordering::Acquire) {
                crate::runtime::arm_finish_signal(false);
                crate::runtime::arm_cancel_signal(false);
                cx.update(|cx| {
                    overlays_cleanup
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .close_all(cx);
                    cx.quit();
                });
                break;
            }
        }
    })
    .detach();
}
