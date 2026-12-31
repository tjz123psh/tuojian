//! Batch 3 · 长卷截图会话与控制笺（复用 `tuojian-stitch` 核心拼接算法）。
//!
//! - 不再使用 `layer-shell` 透明红框，改用精简悬浮「乌丝控制笺」与可折叠实时卷尾预览。
//! - 采集与拼接在独立后台线程运行，支持暂停/继续、协作式中断超时与安全导出。
//! - 结束时运行 `Stitcher::result()` 离线重建；若有告警或开启了 `always_preview`，自动在展卷窗打开。

use crate::paper_texture::{build_paper_texture, rgb8_to_render_image};
use crate::recording_capsule::{
    CAPSULE_H_COLLAPSED, CAPSULE_H_EXPANDED, CAPSULE_W, CapsuleActions, CapsuleMetric,
    CapsuleProps, CapsuleState, CaptureMode, NoticeTone, format_elapsed, render_capsule_window,
};
use crate::theme::{
    CINNABAR, FONT_MONO, FONT_SERIF, INK_PRIMARY, INK_RULE_LIGHT, INK_WOODBLOCK, PAPER_HIGHLIGHT,
    PAPER_SLIP, PAPER_SPINE, WINDOW_CORNER_RADIUS, c,
};
use crate::widgets::status_stamp;
use crate::window_chrome::unique_window_id;
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::prelude::FluentBuilder as _;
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

/// 录制边框厚度（严格置于选区外侧，绝不进入采集区域）。
const HIGHLIGHT_W: i32 = 4;
/// 控制笺与录制边框外缘之间的最小间距。
const PANEL_GAP: i32 = 12;
const SCREEN_PAD: i32 = 12;
const MICRO_H_W: u32 = 384;
const MICRO_H_H: u32 = 54;
const MICRO_V_W: u32 = 116;
const MICRO_V_H: u32 = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapsuleLayout {
    Full,
    MicroHorizontal,
    MicroVertical,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CapsulePlacement {
    layout: CapsuleLayout,
    anchor: Anchor,
    /// CSS 顺序：(top, right, bottom, left)
    margin: (i32, i32, i32, i32),
    width: u32,
    height: u32,
    can_expand: bool,
    /// 用于单测验证不与采集区域相交的屏幕矩形。
    rect: Rect,
}

/// 生成 4 条严格位于 `rect` 外侧的录制边框条（角部外延对齐，无缺口、不侵入选区）。
fn edge_rects(rect: Rect, screen: (i32, i32), width: i32) -> Vec<Rect> {
    let rect = rect.normalized();
    let (sw, sh) = screen;
    if !rect.valid() || width <= 0 || sw <= 0 || sh <= 0 {
        return Vec::new();
    }
    let has_top = rect.y >= width;
    let has_bot = rect.y2() + width <= sh;
    let has_left = rect.x >= width;
    let has_right = rect.x2() + width <= sw;
    let ext_l = if has_left { width } else { 0 };
    let ext_r = if has_right { width } else { 0 };

    let mut edges = Vec::with_capacity(4);
    if has_top {
        edges.push(Rect::new(
            rect.x - ext_l,
            rect.y - width,
            rect.w + ext_l + ext_r,
            width,
        ));
    }
    if has_bot {
        edges.push(Rect::new(
            rect.x - ext_l,
            rect.y2(),
            rect.w + ext_l + ext_r,
            width,
        ));
    }
    if has_left {
        edges.push(Rect::new(rect.x - width, rect.y, width, rect.h));
    }
    if has_right {
        edges.push(Rect::new(rect.x2(), rect.y, width, rect.h));
    }
    edges.retain(|r| r.w > 0 && r.h > 0);
    edges
}

/// 选择严格落在采集区域外侧的控制笺停靠位置：右 → 左 → 下 → 上 → 紧凑横条 → 紧凑竖条 → 隐藏。
fn choose_capsule_placement(rect: Rect, screen: (i32, i32)) -> CapsulePlacement {
    let rect = rect.normalized();
    let (sw, sh) = screen;
    let clearance = HIGHLIGHT_W + PANEL_GAP;
    let fw = CAPSULE_W as i32;
    let fh = CAPSULE_H_COLLAPSED as i32;
    let fmax = CAPSULE_H_EXPANDED as i32;

    // 1. 右侧完整控制笺
    let rx = rect.x2() + clearance;
    if rx + fw <= sw {
        let can_expand = fmax <= sh - SCREEN_PAD * 2;
        let reserve_h = if can_expand { fmax } else { fh };
        let cy = rect.y + (rect.h - fh) / 2;
        let max_y = (sh - reserve_h - SCREEN_PAD).max(0);
        let y = cy.clamp(SCREEN_PAD.min(max_y), max_y);
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, rx),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(rx, y, fw, fh),
        };
    }

    // 2. 左侧完整控制笺
    let lx = rect.x - clearance - fw;
    if lx >= 0 {
        let can_expand = fmax <= sh - SCREEN_PAD * 2;
        let reserve_h = if can_expand { fmax } else { fh };
        let cy = rect.y + (rect.h - fh) / 2;
        let max_y = (sh - reserve_h - SCREEN_PAD).max(0);
        let y = cy.clamp(SCREEN_PAD.min(max_y), max_y);
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, lx),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(lx, y, fw, fh),
        };
    }

    // 3. 下方完整控制笺
    let by = rect.y2() + clearance;
    if by + fh <= sh {
        let cx = rect.x + (rect.w - fw) / 2;
        let max_x = (sw - fw - SCREEN_PAD).max(0);
        let x = cx.clamp(SCREEN_PAD.min(max_x), max_x);
        let can_expand = by + fmax <= sh;
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (by, 0, 0, x),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(x, by, fw, fh),
        };
    }

    // 4. 上方完整控制笺（锚定底边，若展开「览卷」则向上延伸，绝不压入选区）
    let ay = rect.y - clearance - fh;
    if ay >= 0 {
        let cx = rect.x + (rect.w - fw) / 2;
        let max_x = (sw - fw - SCREEN_PAD).max(0);
        let x = cx.clamp(SCREEN_PAD.min(max_x), max_x);
        let mb = (sh - (rect.y - clearance)).max(0);
        let can_expand = rect.y - clearance - fmax >= 0;
        return CapsulePlacement {
            layout: CapsuleLayout::Full,
            anchor: Anchor::BOTTOM | Anchor::LEFT,
            margin: (0, 0, mb, x),
            width: CAPSULE_W,
            height: CAPSULE_H_COLLAPSED,
            can_expand,
            rect: Rect::new(x, ay, fw, fh),
        };
    }

    // 5. 紧凑横条（下 → 上）
    let mw = MICRO_H_W as i32;
    let mh = MICRO_H_H as i32;
    let mx = (rect.x + (rect.w - mw) / 2).clamp(0, (sw - mw).max(0));
    if rect.y2() + clearance + mh <= sh && mw <= sw {
        let y = rect.y2() + clearance;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroHorizontal,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, mx),
            width: MICRO_H_W,
            height: MICRO_H_H,
            can_expand: false,
            rect: Rect::new(mx, y, mw, mh),
        };
    }
    if rect.y - clearance - mh >= 0 && mw <= sw {
        let y = rect.y - clearance - mh;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroHorizontal,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (y, 0, 0, mx),
            width: MICRO_H_W,
            height: MICRO_H_H,
            can_expand: false,
            rect: Rect::new(mx, y, mw, mh),
        };
    }

    // 6. 紧凑竖条（右 → 左）
    let vw = MICRO_V_W as i32;
    let vh = MICRO_V_H as i32;
    let vy = (rect.y + (rect.h - vh) / 2).clamp(0, (sh - vh).max(0));
    if rect.x2() + clearance + vw <= sw && vh <= sh {
        let x = rect.x2() + clearance;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroVertical,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (vy, 0, 0, x),
            width: MICRO_V_W,
            height: MICRO_V_H,
            can_expand: false,
            rect: Rect::new(x, vy, vw, vh),
        };
    }
    if rect.x - clearance - vw >= 0 && vh <= sh {
        let x = rect.x - clearance - vw;
        return CapsulePlacement {
            layout: CapsuleLayout::MicroVertical,
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (vy, 0, 0, x),
            width: MICRO_V_W,
            height: MICRO_V_H,
            can_expand: false,
            rect: Rect::new(x, vy, vw, vh),
        };
    }

    // 7. 无任何安全区域：绝不侵入选区，仅保留 1×1 透明穿透锚点，等待快捷键 SIGUSR1 完成
    CapsulePlacement {
        layout: CapsuleLayout::Hidden,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: (0, 0, 0, 0),
        width: 1,
        height: 1,
        can_expand: false,
        rect: Rect::new(0, 0, 0, 0),
    }
}

#[derive(Default)]
struct OverlayHandles {
    closed: bool,
    windows: Vec<AnyWindowHandle>,
}

impl OverlayHandles {
    fn register_or_close(&mut self, handle: AnyWindowHandle, cx: &mut App) {
        if self.closed {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        } else {
            self.windows.push(handle);
        }
    }

    fn close_all(&mut self, cx: &mut App) {
        self.closed = true;
        for handle in self.windows.drain(..) {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        }
    }
}

struct HighlightStripView;

impl Render for HighlightStripView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // 外墨内朱砂的乌丝细框（总厚 4px，严格位于采集区域之外）
        div()
            .size_full()
            .bg(c(INK_WOODBLOCK))
            .p(px(1.))
            .child(div().size_full().bg(c(CINNABAR)))
    }
}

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

fn spawn_highlight_strips(
    rect: Rect,
    screen: (i32, i32),
    handles: Arc<Mutex<OverlayHandles>>,
    cx: &mut App,
) {
    for edge in edge_rects(rect, screen, HIGHLIGHT_W) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(edge.w as f32), px(edge.h as f32)),
            ))),
            titlebar: None,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "tuojian-longshot-highlight".to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::LEFT,
                exclusive_zone: Some(px(-1.)),
                exclusive_edge: None,
                margin: Some((px(edge.y as f32), px(0.), px(0.), px(edge.x as f32))),
                keyboard_interactivity: KeyboardInteractivity::None,
            }),
            is_resizable: false,
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some(unique_window_id("longshot-edge")),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: false,
            ..Default::default()
        };
        let handles_for_task = Arc::clone(&handles);
        let task = cx.open_window(options, |window, cx| {
            window.set_input_region(Some(&[]));
            cx.new(|_| HighlightStripView)
        });
        cx.spawn(async move |cx| {
            if let Ok(wh) = task.await {
                cx.update(|cx| {
                    handles_for_task
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .register_or_close(wh.into(), cx);
                });
            }
        })
        .detach();
    }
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
    let screen = screen_hint.or_else(|| {
        cx.primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| {
                let s = d.bounds().size;
                (f32::from(s.width) as i32, f32::from(s.height) as i32)
            })
    });
    let app_id = unique_window_id("longshot");
    let title = "拓笺 · 长卷摄录".to_string();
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
                spawn_highlight_strips(rect, screen_size, overlays, cx);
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
                let mut parts = Vec::new();
                let do_save = self.output.should_save(p.save);
                let do_copy = self.output.should_copy(p.copy);
                if do_save {
                    match io::save_image(&image, "tuojian-long") {
                        Ok(path) => {
                            let name = path
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            parts.push(format!("已保存 {name}"));
                        }
                        Err(err) => {
                            crate::preview::open_preview_image_with_notice(
                                image,
                                "长卷截图".into(),
                                Some(format!("落盘失败（已保留在查看器）：{err}")),
                                Some(window.window_handle()),
                                cx,
                            );
                            return;
                        }
                    }
                }
                if do_copy {
                    match io::copy_image(&image) {
                        Ok(()) => parts.push("已复制".into()),
                        Err(err) => {
                            parts.push(format!("复制失败：{err}"));
                        }
                    }
                }
                // 与旧版长截图行为一致：完成后始终在「展卷」预览窗打开，方便立即审阅、识字、钉图或处理告警。
                let _ = (p.always_preview, parts);
                crate::preview::open_preview_image_with_notice(
                    image,
                    format!("长卷截图 · {} 帧", res.frames_used),
                    warning,
                    Some(window.window_handle()),
                    cx,
                );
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
            finish_enabled: true,
            pause_enabled: true,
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

fn micro_btn(
    id: impl Into<ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(8.))
        .py(px(4.))
        .rounded(px(2.))
        .text_center()
        .border_1()
        .border_color(if primary {
            c(CINNABAR)
        } else {
            c(INK_RULE_LIGHT)
        })
        .bg(if primary {
            c(CINNABAR)
        } else {
            c(PAPER_HIGHLIGHT)
        })
        .font_family(FONT_SERIF)
        .text_size(px(11.5))
        .text_color(if primary {
            c(PAPER_HIGHLIGHT)
        } else {
            c(INK_PRIMARY)
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|h| {
                    if primary {
                        h.opacity(0.9)
                    } else {
                        h.bg(c(PAPER_SPINE))
                    }
                })
                .on_click(on_click)
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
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
        Anchor, CapsuleLayout, CapsuleState, HIGHLIGHT_W, LiveStats, NoticeTone,
        build_demo_stitched_thumb, choose_capsule_placement, derive_capsule_status, edge_rects,
        format_elapsed,
    };
    use tuojian_core::Rect;

    #[test]
    fn highlight_edges_stay_strictly_outside_selection() {
        let sel = Rect::new(478, 268, 964, 543);
        let edges = edge_rects(sel, (1920, 1080), HIGHLIGHT_W);
        assert_eq!(edges.len(), 4);
        for edge in edges {
            assert!(!edge.intersects(&sel), "edge {edge} overlaps {sel}");
        }

        let corner = Rect::new(0, 0, 300, 200);
        let corner_edges = edge_rects(corner, (1920, 1080), HIGHLIGHT_W);
        assert_eq!(corner_edges.len(), 2);
        for edge in corner_edges {
            assert!(!edge.intersects(&corner));
        }

        let full = Rect::new(0, 0, 1920, 1080);
        assert!(edge_rects(full, (1920, 1080), HIGHLIGHT_W).is_empty());
    }

    #[test]
    fn capsule_placement_never_intersects_selection() {
        // 复现用户截图中 964×543 居中的场景：应停靠右侧且支持展开。
        let centered = Rect::new(478, 268, 964, 543);
        let p = choose_capsule_placement(centered, (1920, 1080));
        assert_eq!(p.layout, CapsuleLayout::Full);
        assert!(p.can_expand);
        assert!(!p.rect.intersects(&centered));

        // 宽选区仅上下有空间：停靠下方或上方，上方使用 BOTTOM 锚点防止展开压入。
        let wide_bottom_tight = Rect::new(80, 380, 1760, 660);
        let p_above = choose_capsule_placement(wide_bottom_tight, (1920, 1080));
        assert_eq!(p_above.layout, CapsuleLayout::Full);
        assert!(p_above.anchor.contains(Anchor::BOTTOM));
        assert!(!p_above.rect.intersects(&wide_bottom_tight));

        // 仅留窄横槽 -> 紧凑横条，依然不重叠。
        let tall_wide = Rect::new(100, 20, 1720, 960);
        let p_mh = choose_capsule_placement(tall_wide, (1920, 1080));
        assert_eq!(p_mh.layout, CapsuleLayout::MicroHorizontal);
        assert!(!p_mh.rect.intersects(&tall_wide));

        // 仅留窄竖槽 -> 紧凑竖条，依然不重叠。
        let full_h = Rect::new(150, 0, 1720, 1080);
        let p_mv = choose_capsule_placement(full_h, (1920, 1080));
        assert_eq!(p_mv.layout, CapsuleLayout::MicroVertical);
        assert!(!p_mv.rect.intersects(&full_h));

        // 全屏 -> Hidden，绝不盖住画面。
        let full = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            choose_capsule_placement(full, (1920, 1080)).layout,
            CapsuleLayout::Hidden
        );
    }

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
