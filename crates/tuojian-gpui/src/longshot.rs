//! Batch 3 · 长卷截图会话与控制笺（复用 `tuojian-stitch` 核心拼接算法）。
//!
//! - 不再使用 `layer-shell` 透明红框，改用精简悬浮「乌丝控制笺」与可折叠实时卷尾预览。
//! - 采集与拼接在独立后台线程运行，支持暂停/继续、协作式中断超时与安全导出。
//! - 结束时运行 `Stitcher::result()` 离线重建；若有告警或开启了 `always_preview`，自动在展卷窗打开。

use crate::overlay_dock::{
    CapsuleLayout, CapsulePlacement, OverlayHandles, choose_capsule_placement, micro_btn,
    spawn_highlight_strips,
};
use crate::paper_texture::{build_paper_texture, rgb8_to_render_image};
use crate::recording_capsule::{
    CAPSULE_H_COLLAPSED, CAPSULE_H_EXPANDED, CAPSULE_W, CapsuleActions, CapsuleMetric,
    CapsuleProps, CapsuleState, CaptureMode, NoticeTone, format_elapsed, render_capsule_window,
};
use crate::theme::{
    FONT_MONO, INK_PRIMARY, INK_RULE_LIGHT, INK_WOODBLOCK, PAPER_SLIP, WINDOW_CORNER_RADIUS, c,
};
use crate::widgets::status_stamp;
use crate::window_chrome::unique_window_id;
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tuojian_core::capture::{self, CaptureError, DEFAULT_GRIM_TIMEOUT};
use tuojian_core::{Config, Rect, Rgb8, io, platform, prefs};
use tuojian_stitch::{StitchDecision, StitchResult, Stitcher};

const MAX_QUEUED_FRAMES: usize = 12;
const FINAL_GRAB_GRACE: Duration = Duration::from_millis(380);
const HANDOFF_START_DELAY: Duration = Duration::from_millis(240);
const PREVIEW_MAX_W: usize = 352;
const PREVIEW_MAX_H: usize = 168;
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(80);

#[derive(Clone, Default)]
struct LiveStats {
    frames_grabbed: u64,
    frames_used: usize,
    current_height: usize,
    anchor_pos: i64,
    view_height: usize,
    last_added: usize,
    last_decision: Option<StitchDecision>,
    last_recovered: bool,
    rejected_streak: u32,
    retrying: Option<(u32, bool)>,
    resource_limited: bool,
    preview_seq: u64,
    preview_thumb: Option<Arc<RenderImage>>,
    preview_dims: Option<(usize, usize)>,
    finalizing: bool,
}

struct FinishedOutput {
    result: Option<StitchResult>,
    cancelled: bool,
}

struct SharedSession {
    paused: AtomicBool,
    stop: AtomicBool,
    abort: AtomicBool,
    user_cancelled: AtomicBool,
    queue: Mutex<VecDeque<Rgb8>>,
    cond: Condvar,
    cond_space: Condvar,
    stats: Mutex<LiveStats>,
    finished: Mutex<Option<Result<FinishedOutput, String>>>,
}

impl SharedSession {
    fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            abort: AtomicBool::new(false),
            user_cancelled: AtomicBool::new(false),
            queue: Mutex::new(VecDeque::new()),
            cond: Condvar::new(),
            cond_space: Condvar::new(),
            stats: Mutex::new(LiveStats::default()),
            finished: Mutex::new(None),
        }
    }

    /// Apply backpressure instead of dropping bridge frames so fast scrolling
    /// preserves overlap continuity across consecutive frames.
    fn push_frame(&self, frame: Rgb8) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_QUEUED_FRAMES {
            if self.stop.load(Ordering::Relaxed) || self.abort.load(Ordering::Relaxed) {
                return;
            }
            let (guard, _) = self
                .cond_space
                .wait_timeout(q, Duration::from_millis(60))
                .unwrap_or_else(|e| e.into_inner());
            q = guard;
        }
        q.push_back(frame);
        self.cond.notify_one();
    }

    fn pop_frame_or_wait(&self) -> Option<Rgb8> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(frame) = q.pop_front() {
                self.cond_space.notify_one();
                return Some(frame);
            }
            if self.stop.load(Ordering::Relaxed) || self.abort.load(Ordering::Relaxed) {
                return None;
            }
            let (guard, _) = self
                .cond
                .wait_timeout(q, Duration::from_millis(80))
                .unwrap_or_else(|e| e.into_inner());
            q = guard;
        }
    }

    fn request_finish(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.cond.notify_all();
        self.cond_space.notify_all();
    }

    fn request_cancel(&self) {
        self.user_cancelled.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
        self.abort.store(true, Ordering::Relaxed);
        self.cond.notify_all();
        self.cond_space.notify_all();
    }
}

fn scale_fit_rgb(src: &Rgb8, max_w: usize, max_h: usize) -> Option<Rgb8> {
    if src.width == 0 || src.height == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    let ratio = (max_w as f64 / src.width as f64)
        .min(max_h as f64 / src.height as f64)
        .min(1.0);
    let tw = ((src.width as f64 * ratio).round() as usize).max(1);
    let th = ((src.height as f64 * ratio).round() as usize).max(1);
    Some(if tw == src.width && th == src.height {
        src.clone()
    } else {
        src.resize(tw, th)
    })
}

fn spawn_longshot_workers(rect: Rect, start_delay: Duration, shared: Arc<SharedSession>) {
    let cfg = Config::load();
    let max_diff = cfg.longshot.max_diff;
    let min_shift_px = cfg.longshot.min_shift_px;
    let poll = Duration::from_millis(cfg.longshot.poll_ms);

    let capture_shared = Arc::clone(&shared);
    let capture_handle = thread::spawn(move || {
        // 从区域选区交接时短暂等待覆盖层完全退场，避免首帧录到暗纱。
        if !start_delay.is_zero() {
            let start = Instant::now();
            while start.elapsed() < start_delay {
                if capture_shared.stop.load(Ordering::Relaxed)
                    || capture_shared.abort.load(Ordering::Relaxed)
                {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        // Prefer persistent `zwlr_screencopy_manager_v1` (~2 ms/frame with damage
        // tracking) and fall back once to `grim` if unavailable or failing.
        let mut sc = crate::screencopy::ScreencopyCapturer::new(rect, None, || {
            capture_shared.abort.load(Ordering::Relaxed)
                || capture_shared.stop.load(Ordering::Relaxed)
        })
        .ok();
        let mut warmed = false;
        let mut consecutive_failures = 0u32;
        while !capture_shared.stop.load(Ordering::Relaxed)
            && !capture_shared.abort.load(Ordering::Relaxed)
        {
            if capture_shared.paused.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(60));
                continue;
            }
            let res = if let Some(capturer) = sc.as_mut() {
                match capturer.capture(None, || {
                    capture_shared.abort.load(Ordering::Relaxed)
                        || capture_shared.stop.load(Ordering::Relaxed)
                }) {
                    Ok(frame) => Ok(frame),
                    Err(crate::screencopy::ScreencopyError::Cancelled) => {
                        Err(CaptureError::Cancelled)
                    }
                    Err(crate::screencopy::ScreencopyError::Timeout) => {
                        // Drop persistent connection and fall back once to grim.
                        sc = None;
                        Err(CaptureError::Timeout)
                    }
                    Err(err) => {
                        sc = None;
                        Err(CaptureError::Failed(err.to_string()))
                    }
                }
            } else {
                capture::grab_region_interruptible(rect, DEFAULT_GRIM_TIMEOUT, || {
                    capture_shared.abort.load(Ordering::Relaxed)
                })
            };
            match res {
                Ok(frame) => {
                    consecutive_failures = 0;
                    if !warmed {
                        // 首帧冷启动丢弃（与既有长图采集契约一致）
                        warmed = true;
                        let mut st = capture_shared
                            .stats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        st.retrying = None;
                        continue;
                    }
                    {
                        let mut st = capture_shared
                            .stats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        st.frames_grabbed = st.frames_grabbed.saturating_add(1);
                        st.retrying = None;
                    }
                    capture_shared.push_frame(frame);
                    if !poll.is_zero() {
                        thread::sleep(poll);
                    }
                }
                Err(CaptureError::Cancelled)
                    if capture_shared.abort.load(Ordering::Relaxed)
                        || capture_shared.stop.load(Ordering::Relaxed) =>
                {
                    break;
                }
                Err(err) => {
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    let timed_out = matches!(err, CaptureError::Timeout);
                    {
                        let mut st = capture_shared
                            .stats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        st.retrying = Some((consecutive_failures, timed_out));
                    }
                    thread::sleep(Duration::from_millis(120));
                }
            }
        }
    });

    let stitch_shared = Arc::clone(&shared);
    thread::spawn(move || {
        let mut stitcher = Stitcher::new(max_diff, min_shift_px);
        let mut capture_thread = Some(capture_handle);
        let mut last_preview_at = Instant::now() - PREVIEW_MIN_INTERVAL;

        loop {
            if stitch_shared.abort.load(Ordering::Relaxed) {
                break;
            }
            if let Some(frame) = stitch_shared.pop_frame_or_wait() {
                stitcher.add(&frame);
                let decision = stitcher.last_decision;
                let needs_preview = match decision {
                    Some(StitchDecision::Stationary) => {
                        last_preview_at.elapsed() >= Duration::from_secs(1)
                            && stitcher.frames_used == 1
                    }
                    _ => {
                        last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL
                            || stitcher.last_added > 0
                            || stitcher.frames_used <= 1
                    }
                };
                // Show the live viewport (never stuck on the tail when scrolling up
                // or revisiting), while pairing with `anchor_pos` for the position rail.
                let (preview_dims, preview_tex) = if needs_preview {
                    last_preview_at = Instant::now();
                    match scale_fit_rgb(&frame, PREVIEW_MAX_W, PREVIEW_MAX_H) {
                        Some(rgb) => (
                            Some((rgb.width, rgb.height)),
                            Some(rgb8_to_render_image(&rgb)),
                        ),
                        None => (None, None),
                    }
                } else {
                    (None, None)
                };
                let mut st = stitch_shared
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                st.frames_used = stitcher.frames_used;
                st.current_height = stitcher.current_height();
                st.anchor_pos = stitcher.anchor_pos();
                st.view_height = frame.height;
                st.last_added = stitcher.last_added;
                st.last_decision = decision;
                st.last_recovered = stitcher.last_recovered;
                st.resource_limited = stitcher.resource_limited();
                if matches!(decision, Some(StitchDecision::Rejected)) {
                    st.rejected_streak = st.rejected_streak.saturating_add(1);
                } else if matches!(
                    decision,
                    Some(
                        StitchDecision::Accepted
                            | StitchDecision::Seed
                            | StitchDecision::Reanchored
                            | StitchDecision::Revisit
                    )
                ) {
                    st.rejected_streak = 0;
                }
                if preview_tex.is_some() {
                    st.preview_seq = st.preview_seq.saturating_add(1);
                    st.preview_thumb = preview_tex;
                    st.preview_dims = preview_dims;
                }
                if stitcher.resource_limited() {
                    stitch_shared.stop.store(true, Ordering::Relaxed);
                }
            } else {
                break;
            }
        }

        // 若为正常完成，给采集线程有限宽限期收尾，否则协作中止以免卡死 UI
        let finish_started = Instant::now();
        if let Some(handle) = capture_thread.take() {
            while !handle.is_finished() && finish_started.elapsed() < FINAL_GRAB_GRACE {
                thread::sleep(Duration::from_millis(15));
            }
            if !handle.is_finished() {
                stitch_shared.abort.store(true, Ordering::Relaxed);
            }
            let _ = handle.join();
        }

        if stitch_shared.user_cancelled.load(Ordering::Relaxed) {
            let mut fin = stitch_shared
                .finished
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *fin = Some(Ok(FinishedOutput {
                result: None,
                cancelled: true,
            }));
            return;
        }

        // 排空停止前刚刚入队的残留帧（注：abort 可能因宽限期超时被置位以结束卡住的 grim，
        // 只要不是用户主动取消，仍保留并拼入已采集到的队列帧）
        while let Some(frame) = {
            let mut q = stitch_shared
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            q.pop_front()
        } {
            if stitch_shared.user_cancelled.load(Ordering::Relaxed) {
                break;
            }
            stitcher.add(&frame);
        }

        if stitch_shared.user_cancelled.load(Ordering::Relaxed) || stitcher.frames_used == 0 {
            let mut fin = stitch_shared
                .finished
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *fin = Some(Ok(FinishedOutput {
                result: None,
                cancelled: true,
            }));
            return;
        }

        let outcome = match stitcher.result() {
            Ok(res) => Ok(FinishedOutput {
                result: Some(res),
                cancelled: false,
            }),
            Err(msg) => Err(msg.to_string()),
        };

        let mut fin = stitch_shared
            .finished
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *fin = Some(outcome);
    });
}

/// 打开真实长卷录制控制笺（优先 `LayerShell` 外置边框与停靠，不支持时回退悬浮窗）。
pub fn open_longshot(
    rect: Rect,
    screen_hint: Option<(i32, i32)>,
    output: crate::runtime::OutputFlags,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let rect = rect.normalized();
    if !rect.valid() {
        io::notify("拓笺 长截图", "选区尺寸无效，已取消", "normal");
        crate::runtime::set_exit_cancelled();
        cx.quit();
        return;
    }
    crate::runtime::arm_finish_signal(true);
    crate::runtime::notify_handoff_long();
    let screen = screen_hint.or_else(|| {
        cx.primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| {
                let s = d.bounds().size;
                (f32::from(s.width) as i32, f32::from(s.height) as i32)
            })
    });
    let app_id = unique_window_id("longshot");
    let title = format!("拓笺 · 长卷摄录 [{app_id}]");
    let shared = Arc::new(SharedSession::new());
    let start_delay = if close_after.is_some() {
        HANDOFF_START_DELAY
    } else {
        Duration::ZERO
    };
    spawn_longshot_workers(rect, start_delay, Arc::clone(&shared));

    let overlays = Arc::new(Mutex::new(OverlayHandles::default()));
    let Some(screen_size) = screen.filter(|&(w, h)| w > 0 && h > 0) else {
        open_longshot_floating_fallback(
            app_id,
            title,
            rect,
            output,
            shared,
            overlays,
            close_after,
            cx,
        );
        return;
    };

    let placement = choose_capsule_placement(rect, screen_size);
    if placement.layout == CapsuleLayout::Hidden {
        io::notify(
            "拓笺 长卷已开始",
            "选区占满屏幕，控制笺已隐藏以免入镜；再次按长截图快捷键即可完成",
            "normal",
        );
    }
    let layer_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(placement.width as f32), px(placement.height as f32)),
        ))),
        titlebar: None,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "tuojian-longshot-panel".to_string(),
            layer: Layer::Overlay,
            anchor: placement.anchor,
            exclusive_zone: Some(px(-1.)),
            exclusive_edge: None,
            margin: Some((
                px(placement.margin.0 as f32),
                px(placement.margin.1 as f32),
                px(placement.margin.2 as f32),
                px(placement.margin.3 as f32),
            )),
            keyboard_interactivity: if placement.layout == CapsuleLayout::Hidden {
                KeyboardInteractivity::None
            } else {
                KeyboardInteractivity::OnDemand
            },
        }),
        is_resizable: false,
        window_decorations: Some(WindowDecorations::Server),
        app_id: Some(app_id.clone()),
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        ..Default::default()
    };

    let app_id_ls = app_id.clone();
    let title_ls = title.clone();
    let shared_ls = Arc::clone(&shared);
    let overlays_ls = Arc::clone(&overlays);
    let task = cx.open_window(layer_options, move |window, cx| {
        if placement.layout == CapsuleLayout::Hidden {
            window.set_input_region(Some(&[]));
        }
        cx.new(|cx| {
            LongshotView::live(
                app_id_ls,
                title_ls,
                rect,
                output,
                shared_ls,
                overlays_ls,
                placement,
                true,
                window,
                cx,
            )
        })
    });

    cx.spawn(async move |cx| {
        if let Err(err) = task.await {
            eprintln!("[tuojian-gpui] longshot LayerShell 不可用，回退悬浮窗：{err}");
        } else {
            cx.update(|cx| {
                spawn_highlight_strips(
                    rect,
                    screen_size,
                    "tuojian-longshot-highlight",
                    overlays,
                    cx,
                );
                if let Some(old) = close_after {
                    let _ = cx.update_window(old, |_, window, _| {
                        window.remove_window();
                    });
                }
            });
            return;
        }
        cx.update(|cx| {
            open_longshot_floating_fallback(
                app_id,
                title,
                rect,
                output,
                shared,
                overlays,
                close_after,
                cx,
            );
        });
    })
    .detach();
}

#[allow(clippy::too_many_arguments)]
fn open_longshot_floating_fallback(
    app_id: String,
    title: String,
    rect: Rect,
    output: crate::runtime::OutputFlags,
    shared: Arc<SharedSession>,
    overlays: Arc<Mutex<OverlayHandles>>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let fallback_placement = CapsulePlacement {
        layout: CapsuleLayout::Full,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: (0, 0, 0, 0),
        width: CAPSULE_W,
        height: CAPSULE_H_COLLAPSED,
        can_expand: true,
        rect: Rect::new(0, 0, CAPSULE_W as i32, CAPSULE_H_COLLAPSED as i32),
    };
    let options = crate::window_chrome::floating_options(
        app_id.clone(),
        CAPSULE_W,
        CAPSULE_H_COLLAPSED,
        false,
        true,
        cx,
    );
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        crate::window_chrome::float_self_soon(
            app_id.clone(),
            title.clone(),
            CAPSULE_W,
            CAPSULE_H_COLLAPSED,
        );
        cx.new(|cx| {
            LongshotView::live(
                app_id,
                title,
                rect,
                output,
                shared,
                overlays,
                fallback_placement,
                false,
                window,
                cx,
            )
        })
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

struct LongshotView {
    app_id: String,
    title: String,
    rect: Rect,
    output: crate::runtime::OutputFlags,
    shared: Option<Arc<SharedSession>>,
    overlays: Arc<Mutex<OverlayHandles>>,
    placement: CapsulePlacement,
    is_layer_shell: bool,
    stats: LiveStats,
    last_preview_seq: u64,
    stale_images: Vec<Arc<RenderImage>>,
    paused: bool,
    preview_expanded: bool,
    paper_collapsed: Arc<RenderImage>,
    paper_expanded: Arc<RenderImage>,
    elapsed_acc: Duration,
    last_tick: Instant,
    focus_handle: FocusHandle,
    handled_finish: bool,
}

impl LongshotView {
    #[allow(clippy::too_many_arguments)]
    fn live(
        app_id: String,
        title: String,
        rect: Rect,
        output: crate::runtime::OutputFlags,
        shared: Arc<SharedSession>,
        overlays: Arc<Mutex<OverlayHandles>>,
        placement: CapsulePlacement,
        is_layer_shell: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        if placement.layout != CapsuleLayout::Hidden {
            focus_handle.focus(window, cx);
        }
        let view = Self {
            app_id,
            title,
            rect,
            output,
            shared: Some(shared),
            overlays,
            placement,
            is_layer_shell,
            stats: LiveStats::default(),
            last_preview_seq: 0,
            stale_images: Vec::new(),
            paused: false,
            preview_expanded: false,
            paper_collapsed: build_paper_texture(CAPSULE_W, CAPSULE_H_COLLAPSED),
            paper_expanded: build_paper_texture(CAPSULE_W, CAPSULE_H_EXPANDED),
            elapsed_acc: Duration::ZERO,
            last_tick: Instant::now(),
            focus_handle,
            handled_finish: false,
        };
        view.start_polling(window, cx);
        view
    }

    fn start_polling(&self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(60))
                        .await;
                    let keep_going = cx
                        .update(|window, cx| {
                            entity
                                .update(cx, |this, cx| this.tick(window, cx))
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

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        if !self.paused && !self.stats.finalizing {
            self.elapsed_acc += dt;
        }

        if crate::runtime::take_finish_signal() && !self.stats.finalizing {
            self.request_finish(window, cx);
        }

        let Some(shared) = &self.shared else {
            return false;
        };
        let st = shared.stats.lock().unwrap_or_else(|e| e.into_inner());
        self.stats.frames_grabbed = st.frames_grabbed;
        self.stats.frames_used = st.frames_used;
        self.stats.current_height = st.current_height;
        self.stats.anchor_pos = st.anchor_pos;
        self.stats.view_height = st.view_height;
        self.stats.last_added = st.last_added;
        self.stats.last_decision = st.last_decision;
        self.stats.last_recovered = st.last_recovered;
        self.stats.rejected_streak = st.rejected_streak;
        self.stats.retrying = st.retrying;
        self.stats.resource_limited = st.resource_limited;
        if st.preview_seq != self.last_preview_seq
            && let Some(next_tex) = st.preview_thumb.clone()
        {
            self.last_preview_seq = st.preview_seq;
            self.stats.preview_dims = st.preview_dims;
            if let Some(old) = self.stats.preview_thumb.replace(next_tex) {
                self.stale_images.push(old);
            }
        }
        drop(st);
        let finished = shared
            .finished
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();

        if let Some(outcome) = finished {
            if !self.handled_finish {
                self.handled_finish = true;
                self.handle_finished(outcome, window, cx);
            }
            return false;
        }
        cx.notify();
        true
    }

    fn close_overlays(&self, cx: &mut App) {
        self.overlays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close_all(cx);
    }

    fn handle_finished(
        &mut self,
        outcome: Result<FinishedOutput, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlays(cx);
        match outcome {
            Ok(FinishedOutput {
                cancelled: true, ..
            })
            | Ok(FinishedOutput { result: None, .. }) => {
                crate::runtime::arm_finish_signal(false);
                crate::runtime::set_exit_cancelled();
                if self.stats.frames_used == 0 {
                    io::notify("拓笺 长截图", "未采集到有效画面，已取消", "low");
                }
                window.remove_window();
            }
            Ok(FinishedOutput {
                result: Some(res), ..
            }) => {
                crate::runtime::arm_finish_signal(false);
                let image = Arc::new(res.image);
                let warning = if res.warnings.is_empty() {
                    None
                } else {
                    Some(res.warnings.join("；"))
                };
                let p = prefs::load();
                let do_save = self.output.should_save(p.save);
                let do_copy = self.output.should_copy(p.copy);
                let handle = window.window_handle();
                let frames_used = res.frames_used;
                let image_bg = Arc::clone(&image);
                self.stats.finalizing = true;
                cx.notify();

                let io_task = cx.background_executor().spawn(async move {
                    let mut notes = Vec::new();
                    let mut save_failed = false;
                    if do_save && let Err(err) = io::save_image(&image_bg, "tuojian-long") {
                        save_failed = true;
                        notes.push(format!("落盘失败（已保留在查看器）：{err}"));
                    }
                    if !save_failed
                        && do_copy
                        && let Err(err) = io::copy_image(&image_bg)
                    {
                        notes.push(format!("复制失败：{err}"));
                    }
                    (save_failed, notes)
                });
                cx.spawn(async move |_, cx| {
                    let (save_failed, mut notes) = io_task.await;
                    if let Some(w) = warning {
                        notes.push(w);
                    }
                    let notice = (!notes.is_empty()).then(|| notes.join("；"));
                    let label = if save_failed {
                        "长卷截图".into()
                    } else {
                        format!("长卷截图 · {frames_used} 帧")
                    };
                    cx.update(|cx| {
                        crate::preview::open_preview_image_with_notice(
                            image,
                            label,
                            notice,
                            Some(handle),
                            cx,
                        );
                    });
                })
                .detach();
            }
            Err(err) => {
                crate::runtime::arm_finish_signal(false);
                io::notify("拓笺 长截图失败", &err, "normal");
                window.remove_window();
            }
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if self.stats.finalizing {
            return;
        }
        self.paused = !self.paused;
        if let Some(shared) = &self.shared {
            shared.paused.store(self.paused, Ordering::Relaxed);
        }
        cx.notify();
    }

    fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.placement.can_expand {
            return;
        }
        self.preview_expanded = !self.preview_expanded;
        let h = if self.preview_expanded {
            CAPSULE_H_EXPANDED
        } else {
            CAPSULE_H_COLLAPSED
        };
        window.resize(size(px(CAPSULE_W as f32), px(h as f32)));
        if !self.is_layer_shell {
            let app_id = self.app_id.clone();
            let title = self.title.clone();
            thread::spawn(move || {
                let ctl = platform::window_control();
                if let Some(win) = ctl.own_window(&app_id, &title) {
                    ctl.set_window_size(&win, CAPSULE_W as i32, h as i32);
                }
            });
        }
        cx.notify();
    }

    fn request_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::runtime::arm_finish_signal(false);
        crate::runtime::set_exit_cancelled();
        if let Some(shared) = &self.shared {
            shared.request_cancel();
        }
        self.close_overlays(cx);
        window.remove_window();
    }

    fn request_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stats.finalizing {
            return;
        }
        if let Some(shared) = &self.shared {
            self.stats.finalizing = true;
            shared.request_finish();
            cx.notify();
        } else {
            window.remove_window();
        }
    }

    fn derive_status(&self) -> (CapsuleState, SharedString, NoticeTone) {
        derive_capsule_status(&self.stats, self.paused)
    }
}

fn derive_capsule_status(
    stats: &LiveStats,
    paused: bool,
) -> (CapsuleState, SharedString, NoticeTone) {
    if stats.finalizing {
        return (
            CapsuleState::Finalizing,
            "正在收尾并重建最优接缝…".into(),
            NoticeTone::Normal,
        );
    }
    if stats.resource_limited {
        return (
            CapsuleState::Warning,
            "已达安全高度上限，请点击「完成成稿」保存当前长卷".into(),
            NoticeTone::Warn,
        );
    }
    if paused {
        return (
            CapsuleState::Paused,
            "已暂停采集 · 请按「继续」恢复滚屏拼接".into(),
            NoticeTone::Normal,
        );
    }
    if let Some((n, timed_out)) = stats.retrying {
        let kind = if timed_out {
            "采样超时"
        } else {
            "采样中断"
        };
        return (
            CapsuleState::Warning,
            format!("{kind}，正在第 {n} 次自动重试…").into(),
            NoticeTone::Error,
        );
    }
    if stats.rejected_streak >= 2 {
        return (
            CapsuleState::Warning,
            "滚动过快或画面跳变，请稍回滚一点以衔接".into(),
            NoticeTone::Warn,
        );
    }
    if stats.frames_used <= 1 {
        return (
            CapsuleState::Waiting,
            "请缓慢滚动目标区域 · 完成后点「完成成稿」或再按快捷键".into(),
            NoticeTone::Normal,
        );
    }
    if stats.last_recovered {
        return (
            CapsuleState::Recording,
            "已自动重连历史帧，建议保持匀速滚动".into(),
            NoticeTone::Warn,
        );
    }
    (
        CapsuleState::Recording,
        "正在自动拼接 · 完成后点击「完成成稿」导出".into(),
        NoticeTone::Normal,
    )
}

impl Render for LongshotView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.stale_images.drain(..) {
            let _ = window.drop_image(old);
        }
        if self.placement.layout == CapsuleLayout::Hidden {
            return div().size_full().bg(transparent_black());
        }
        let (state, notice, tone) = self.derive_status();
        if self.placement.layout == CapsuleLayout::MicroHorizontal {
            return self.render_micro_horizontal(state, cx);
        }
        if self.placement.layout == CapsuleLayout::MicroVertical {
            return self.render_micro_vertical(state, cx);
        }
        let paper_bg = if self.preview_expanded {
            self.paper_expanded.clone()
        } else {
            self.paper_collapsed.clone()
        };

        let delta_label = if self.stats.frames_used == 0 {
            "—".to_string()
        } else if self.stats.last_added > 0 {
            format!("+{}", self.stats.last_added)
        } else {
            match self.stats.last_decision {
                Some(StitchDecision::Stationary) => "静止".to_string(),
                Some(StitchDecision::Revisit) => "回卷".to_string(),
                Some(StitchDecision::Rejected) => "待重连".to_string(),
                _ => "首帧".to_string(),
            }
        };

        let metrics = vec![
            CapsuleMetric {
                key: "已采帧",
                value: self.stats.frames_used.to_string().into(),
            },
            CapsuleMetric {
                key: "累计高",
                value: format!("{} px", self.stats.current_height).into(),
            },
            CapsuleMetric {
                key: "增量",
                value: delta_label.into(),
            },
            CapsuleMetric {
                key: "耗时",
                value: format_elapsed(self.elapsed_acc.as_secs()).into(),
            },
        ];

        let preview_caption = match self.stats.preview_dims {
            Some((w, h)) => format!(
                "实时画面 {w}×{h} · 总高 {} px（锚点 {}）",
                self.stats.current_height,
                self.stats.anchor_pos.max(0)
            ),
            None => "实时画面预览".to_string(),
        };

        let preview_position = if self.stats.current_height > 0 && self.stats.view_height > 0 {
            let total = self.stats.current_height as f32;
            let start = self.stats.anchor_pos.max(0) as f32 / total;
            let end = (self.stats.anchor_pos.max(0) + self.stats.view_height as i64) as f32 / total;
            Some((start, end))
        } else {
            None
        };

        let props = CapsuleProps {
            mode: CaptureMode::Longshot,
            region_label: format!("{}×{}", self.rect.w, self.rect.h).into(),
            state,
            metrics,
            notice,
            notice_tone: tone,
            preview_expanded: self.preview_expanded,
            preview_allowed: self.placement.can_expand,
            preview_tex: self.stats.preview_thumb.clone(),
            preview_caption: preview_caption.into(),
            preview_position,
            aux_action: None,
            finish_enabled: true,
            finish_label: if self.stats.finalizing {
                "拼接中…"
            } else {
                "完成成稿"
            }
            .into(),
            pause_enabled: true,
            show_pause: true,
            pause_label: if self.paused { "继续" } else { "暂停" }.into(),
        };

        let actions = CapsuleActions {
            on_toggle_pause: Box::new(cx.listener(|this, _, _, cx| this.toggle_pause(cx))),
            on_toggle_preview: Box::new(
                cx.listener(|this, _, window, cx| this.toggle_preview(window, cx)),
            ),
            on_cancel: Box::new(cx.listener(|this, _, window, cx| this.request_cancel(window, cx))),
            on_finish: Box::new(cx.listener(|this, _, window, cx| this.request_finish(window, cx))),
        };

        let shell = render_capsule_window(
            paper_bg,
            props,
            actions,
            cx.listener(|this, _, window, cx| this.request_cancel(window, cx)),
        );
        let shell = if self.is_layer_shell {
            // 绕过 WindowBorder 后由外壳自带 1px 墨色外线，与 24px 圆角宣纸底纹严密贴合。
            shell
                .border_1()
                .border_color(c(INK_WOODBLOCK))
                .rounded(px(WINDOW_CORNER_RADIUS - 1.0))
        } else {
            shell
        };
        shell
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "space" => {
                        this.toggle_pause(cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.request_finish(window, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.request_cancel(window, cx);
                        cx.stop_propagation();
                    }
                    "p" => {
                        this.toggle_preview(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
    }
}

impl LongshotView {
    fn render_micro_horizontal(&self, state: CapsuleState, cx: &mut Context<Self>) -> Div {
        let (state_label, dot_color, fg_color, bg_color) = state.stamp();
        let is_finalizing = self.stats.finalizing;
        div()
            .size_full()
            .rounded(px(4.))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_color(c(INK_WOODBLOCK))
            .p(px(2.))
            .child(
                div()
                    .size_full()
                    .border_1()
                    .border_color(c(INK_RULE_LIGHT))
                    .px(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().w(px(7.)).h(px(7.)).rounded(px(4.)).bg(c(dot_color)))
                            .child(status_stamp(state_label, fg_color, bg_color))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(c(INK_PRIMARY))
                                    .child(format!(
                                        "{}帧 · {}px",
                                        self.stats.frames_used, self.stats.current_height
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(micro_btn(
                                "mh-pause",
                                if self.paused { "继续" } else { "暂停" },
                                false,
                                !is_finalizing,
                                cx.listener(|this, _, _, cx| this.toggle_pause(cx)),
                            ))
                            .child(micro_btn(
                                "mh-cancel",
                                "取消",
                                false,
                                !is_finalizing,
                                cx.listener(|this, _, window, cx| this.request_cancel(window, cx)),
                            ))
                            .child(micro_btn(
                                "mh-finish",
                                if is_finalizing { "拼接…" } else { "完成" },
                                true,
                                !is_finalizing,
                                cx.listener(|this, _, window, cx| this.request_finish(window, cx)),
                            )),
                    ),
            )
    }

    fn render_micro_vertical(&self, state: CapsuleState, cx: &mut Context<Self>) -> Div {
        let (state_label, dot_color, fg_color, bg_color) = state.stamp();
        let is_finalizing = self.stats.finalizing;
        div()
            .size_full()
            .rounded(px(4.))
            .bg(c(PAPER_SLIP))
            .border_1()
            .border_color(c(INK_WOODBLOCK))
            .p(px(2.))
            .child(
                div()
                    .size_full()
                    .border_1()
                    .border_color(c(INK_RULE_LIGHT))
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(div().w(px(7.)).h(px(7.)).rounded(px(4.)).bg(c(dot_color)))
                            .child(status_stamp(state_label, fg_color, bg_color))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.))
                                    .text_color(c(INK_PRIMARY))
                                    .child(format!("{}帧", self.stats.frames_used)),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.))
                                    .text_color(c(INK_PRIMARY))
                                    .child(format!("{}px", self.stats.current_height)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(micro_btn(
                                "mv-finish",
                                if is_finalizing {
                                    "拼接…"
                                } else {
                                    "完成成稿"
                                },
                                true,
                                !is_finalizing,
                                cx.listener(|this, _, window, cx| this.request_finish(window, cx)),
                            ))
                            .child(micro_btn(
                                "mv-pause",
                                if self.paused { "继续" } else { "暂停" },
                                false,
                                !is_finalizing,
                                cx.listener(|this, _, _, cx| this.toggle_pause(cx)),
                            ))
                            .child(micro_btn(
                                "mv-cancel",
                                "取消",
                                false,
                                !is_finalizing,
                                cx.listener(|this, _, window, cx| this.request_cancel(window, cx)),
                            )),
                    ),
            )
    }
}

/// 生成一组真实走过 `tuojian-stitch::Stitcher` 的合成滚屏帧，仅单测使用。
#[cfg(test)]
fn build_demo_stitched_thumb() -> (Stitcher, Option<Rgb8>) {
    let w = 420usize;
    let total_h = 900usize;
    let view_h = 260usize;
    let mut doc = Rgb8::new(w, total_h);
    for y in 0..total_h {
        let row = doc.row_mut(y);
        let band = y / 36;
        for x in 0..w {
            let mut r = 248u8;
            let mut g = 243u8;
            let mut b = 232u8;
            if y % 36 == 0 {
                r = 212;
                g = 202;
                b = 186;
            } else if (28..w - 28).contains(&x) && (y % 36) >= 12 && (y % 36) <= 22 {
                let bar_len = 160 + ((band * 67) % 180);
                if x < 28 + bar_len {
                    if band % 4 == 0 {
                        r = 178;
                        g = 53;
                        b = 38;
                    } else {
                        r = 56;
                        g = 50;
                        b = 43;
                    }
                }
            }
            if (x < 10) || (x >= w - 10) {
                r = 236;
                g = 228;
                b = 214;
            }
            row[x * 3] = r;
            row[x * 3 + 1] = g;
            row[x * 3 + 2] = b;
        }
    }

    let mut stitcher = Stitcher::new(
        tuojian_stitch::DEFAULT_MAX_DIFF,
        tuojian_stitch::DEFAULT_MIN_SHIFT_PX,
    );
    for y0 in (0..=(total_h - view_h)).step_by(120) {
        let mut frame = Rgb8::new(w, view_h);
        for dy in 0..view_h {
            frame.row_mut(dy).copy_from_slice(doc.row(y0 + dy));
        }
        stitcher.add(&frame);
    }
    let thumb = stitcher.preview_thumbnail(PREVIEW_MAX_W, PREVIEW_MAX_H);
    (stitcher, thumb)
}

#[cfg(test)]
mod tests {
    use super::{
        CapsuleState, LiveStats, NoticeTone, build_demo_stitched_thumb, derive_capsule_status,
        format_elapsed,
    };

    #[test]
    fn elapsed_timer_formats_mm_ss() {
        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(9), "00:09");
        assert_eq!(format_elapsed(65), "01:05");
        assert_eq!(format_elapsed(3729), "62:09");
    }

    #[test]
    fn demo_scroll_frames_stitch_through_real_stitcher() {
        let (stitcher, thumb) = build_demo_stitched_thumb();
        assert!(stitcher.frames_used >= 3, "got {}", stitcher.frames_used);
        assert!(
            stitcher.current_height() > 260,
            "expected stitched height > 260, got {}",
            stitcher.current_height()
        );
        assert!(thumb.is_some(), "expected preview thumbnail");
    }

    #[test]
    fn capsule_status_handles_waiting_paused_warning_and_retry() {
        let mut st = LiveStats::default();
        assert_eq!(derive_capsule_status(&st, false).0, CapsuleState::Waiting);
        assert_eq!(derive_capsule_status(&st, true).0, CapsuleState::Paused);

        st.frames_used = 4;
        assert_eq!(derive_capsule_status(&st, false).0, CapsuleState::Recording);

        st.rejected_streak = 3;
        assert_eq!(derive_capsule_status(&st, false).0, CapsuleState::Warning);

        st.rejected_streak = 0;
        st.retrying = Some((2, true));
        let (s, msg, tone) = derive_capsule_status(&st, false);
        assert_eq!(s, CapsuleState::Warning);
        assert_eq!(tone, NoticeTone::Error);
        assert!(msg.contains("超时"));

        st.finalizing = true;
        assert_eq!(
            derive_capsule_status(&st, false).0,
            CapsuleState::Finalizing
        );
    }
}
