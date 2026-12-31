//! Batch 3 · 长卷截图会话与控制笺（复用 `vellum-stitch` 核心拼接算法）。
//!
//! - 不再使用 `layer-shell` 透明红框，改用精简悬浮「乌丝控制笺」与可折叠实时卷尾预览。
//! - 采集与拼接在独立后台线程运行，支持暂停/继续、协作式中断超时与安全导出。
//! - 结束时运行 `Stitcher::result()` 离线重建；若有告警或开启了 `always_preview`，自动在展卷窗打开。

use crate::paper_texture::{build_paper_texture, rgb8_to_render_image};
use crate::recording_capsule::{
    CAPSULE_H_COLLAPSED, CAPSULE_H_EXPANDED, CAPSULE_W, CapsuleActions, CapsuleMetric,
    CapsuleProps, CapsuleState, CaptureMode, NoticeTone, format_elapsed, render_capsule_window,
};
use crate::window_chrome::{float_self_soon, floating_options, unique_window_id};
use gpui_kit::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vellum_core::capture::{self, CaptureError, DEFAULT_GRIM_TIMEOUT};
use vellum_core::{Config, Rect, Rgb8, io, platform, prefs};
use vellum_stitch::{StitchDecision, StitchResult, Stitcher};

const MAX_QUEUED_FRAMES: usize = 8;
const FINAL_GRAB_GRACE: Duration = Duration::from_millis(380);
const PREVIEW_MAX_W: usize = 352;
const PREVIEW_MAX_H: usize = 168;

#[derive(Clone, Default)]
struct LiveStats {
    frames_grabbed: u64,
    frames_used: usize,
    current_height: usize,
    last_added: usize,
    last_decision: Option<StitchDecision>,
    last_recovered: bool,
    rejected_streak: u32,
    retrying: Option<(u32, bool)>,
    resource_limited: bool,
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
            stats: Mutex::new(LiveStats::default()),
            finished: Mutex::new(None),
        }
    }

    fn push_frame(&self, frame: Rgb8) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= MAX_QUEUED_FRAMES {
            // 有界缓冲：丢弃中间旧帧，保留最新帧以免收尾丢内容或内存膨胀
            q.pop_front();
        }
        q.push_back(frame);
        self.cond.notify_one();
    }

    fn pop_frame_or_wait(&self) -> Option<Rgb8> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(frame) = q.pop_front() {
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
    }

    fn request_cancel(&self) {
        self.user_cancelled.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
        self.abort.store(true, Ordering::Relaxed);
        self.cond.notify_all();
    }
}

fn spawn_longshot_workers(rect: Rect, shared: Arc<SharedSession>) {
    let cfg = Config::load();
    let max_diff = cfg.longshot.max_diff;
    let min_shift_px = cfg.longshot.min_shift_px;
    let poll = Duration::from_millis(cfg.longshot.poll_ms);

    let capture_shared = Arc::clone(&shared);
    let capture_handle = thread::spawn(move || {
        let mut warmed = false;
        let mut consecutive_failures = 0u32;
        while !capture_shared.stop.load(Ordering::Relaxed)
            && !capture_shared.abort.load(Ordering::Relaxed)
        {
            if capture_shared.paused.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(60));
                continue;
            }
            let res = capture::grab_region_interruptible(rect, DEFAULT_GRIM_TIMEOUT, || {
                capture_shared.abort.load(Ordering::Relaxed)
            });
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

        loop {
            if stitch_shared.abort.load(Ordering::Relaxed) {
                break;
            }
            if let Some(frame) = stitch_shared.pop_frame_or_wait() {
                stitcher.add(&frame);
                let thumb = stitcher.preview_thumbnail(PREVIEW_MAX_W, PREVIEW_MAX_H);
                let (preview_dims, preview_tex) = match thumb {
                    Some(rgb) => (
                        Some((rgb.width, rgb.height)),
                        Some(rgb8_to_render_image(&rgb)),
                    ),
                    None => (None, None),
                };
                let mut st = stitch_shared
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                st.frames_used = stitcher.frames_used;
                st.current_height = stitcher.current_height();
                st.last_added = stitcher.last_added;
                st.last_decision = stitcher.last_decision;
                st.last_recovered = stitcher.last_recovered;
                st.resource_limited = stitcher.resource_limited();
                if matches!(stitcher.last_decision, Some(StitchDecision::Rejected)) {
                    st.rejected_streak = st.rejected_streak.saturating_add(1);
                } else if matches!(
                    stitcher.last_decision,
                    Some(
                        StitchDecision::Accepted
                            | StitchDecision::Seed
                            | StitchDecision::Reanchored
                    )
                ) {
                    st.rejected_streak = 0;
                }
                if preview_tex.is_some() {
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

/// 打开真实长卷录制控制笺（使用默认配置与 `vellum-stitch` 拼接）。
pub fn open_longshot(
    rect: Rect,
    output: crate::runtime::OutputFlags,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let rect = rect.normalized();
    if !rect.valid() {
        io::notify("Vellum 长截图", "选区尺寸无效，已取消", "normal");
        crate::runtime::set_exit_cancelled();
        cx.quit();
        return;
    }
    crate::runtime::arm_finish_signal(true);
    let app_id = unique_window_id("longshot");
    let title = "Vellum · 长卷摄录".to_string();
    let shared = Arc::new(SharedSession::new());
    spawn_longshot_workers(rect, Arc::clone(&shared));

    let options = floating_options(
        app_id.clone(),
        CAPSULE_W,
        CAPSULE_H_COLLAPSED,
        false,
        true,
        cx,
    );
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        float_self_soon(
            app_id.clone(),
            title.clone(),
            CAPSULE_W,
            CAPSULE_H_COLLAPSED,
        );
        cx.new(|cx| LongshotView::live(app_id, title, rect, output, shared, window, cx))
    });
    crate::window_chrome::finish_open(task, close_after, cx);
}

/// 打开合成演练控制笺（用于界面核验与视觉回归，不抓取真实桌面）。
pub fn open_longshot_demo(state_name: &str, expanded: bool, cx: &mut App) {
    let app_id = unique_window_id("longshot-demo");
    let title = "Vellum · 长卷摄录".to_string();
    let h = if expanded {
        CAPSULE_H_EXPANDED
    } else {
        CAPSULE_H_COLLAPSED
    };
    let options = floating_options(app_id.clone(), CAPSULE_W, h, false, true, cx);
    let mode = state_name.to_string();
    gpui_kit::open_window(options, cx, move |window, cx| {
        float_self_soon(app_id.clone(), title.clone(), CAPSULE_W, h);
        cx.new(|cx| LongshotView::demo(app_id, title, &mode, expanded, window, cx))
    })
    .detach();
}

struct LongshotView {
    app_id: String,
    title: String,
    rect: Rect,
    output: crate::runtime::OutputFlags,
    shared: Option<Arc<SharedSession>>,
    stats: LiveStats,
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
    fn live(
        app_id: String,
        title: String,
        rect: Rect,
        output: crate::runtime::OutputFlags,
        shared: Arc<SharedSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let view = Self {
            app_id,
            title,
            rect,
            output,
            shared: Some(shared),
            stats: LiveStats::default(),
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

    fn demo(
        app_id: String,
        title: String,
        mode: &str,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let mut stats = LiveStats::default();
        let mut paused = false;
        let mut elapsed_secs = 0u64;

        if mode != "waiting" {
            let (frames, thumb) = build_demo_stitched_thumb();
            stats.frames_grabbed = 14;
            stats.frames_used = frames.frames_used;
            stats.current_height = frames.current_height();
            stats.last_added = 120;
            stats.last_decision = Some(StitchDecision::Accepted);
            stats.preview_dims = thumb.as_ref().map(|t| (t.width, t.height));
            stats.preview_thumb = thumb.as_ref().map(rgb8_to_render_image);
            elapsed_secs = 18;
        }
        match mode {
            "paused" => {
                paused = true;
                elapsed_secs = 24;
            }
            "warning" => {
                stats.rejected_streak = 4;
                stats.last_decision = Some(StitchDecision::Rejected);
                stats.last_added = 0;
                elapsed_secs = 31;
            }
            "finalizing" => {
                stats.finalizing = true;
                elapsed_secs = 39;
            }
            _ => {}
        }

        Self {
            app_id,
            title,
            rect: Rect::new(360, 180, 960, 560),
            output: crate::runtime::OutputFlags::default(),
            shared: None,
            stats,
            paused,
            preview_expanded: expanded,
            paper_collapsed: build_paper_texture(CAPSULE_W, CAPSULE_H_COLLAPSED),
            paper_expanded: build_paper_texture(CAPSULE_W, CAPSULE_H_EXPANDED),
            elapsed_acc: Duration::from_secs(elapsed_secs),
            last_tick: Instant::now(),
            focus_handle,
            handled_finish: false,
        }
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
        self.stats.last_added = st.last_added;
        self.stats.last_decision = st.last_decision;
        self.stats.last_recovered = st.last_recovered;
        self.stats.rejected_streak = st.rejected_streak;
        self.stats.retrying = st.retrying;
        self.stats.resource_limited = st.resource_limited;
        if st.preview_thumb.is_some() {
            self.stats.preview_thumb = st.preview_thumb.clone();
            self.stats.preview_dims = st.preview_dims;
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

    fn handle_finished(
        &mut self,
        outcome: Result<FinishedOutput, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(FinishedOutput {
                cancelled: true, ..
            })
            | Ok(FinishedOutput { result: None, .. }) => {
                crate::runtime::arm_finish_signal(false);
                crate::runtime::set_exit_cancelled();
                if self.stats.frames_used == 0 {
                    io::notify("Vellum 长截图", "未采集到有效画面，已取消", "low");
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
                    match io::save_image(&image, "vellum-long") {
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
                // 有拼接警告、开启了 always_preview、或既不保存也不复制时，在展卷窗保留结果
                if p.always_preview || warning.is_some() || (!do_save && !do_copy) {
                    crate::preview::open_preview_image_with_notice(
                        image,
                        format!("长卷截图 · {} 帧", res.frames_used),
                        warning,
                        Some(window.window_handle()),
                        cx,
                    );
                } else {
                    io::notify(
                        "Vellum 长卷完成",
                        &format!("{}×{} · {}", image.width, image.height, parts.join(" · ")),
                        "low",
                    );
                    window.remove_window();
                }
            }
            Err(err) => {
                crate::runtime::arm_finish_signal(false);
                io::notify("Vellum 长截图失败", &err, "normal");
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
        self.preview_expanded = !self.preview_expanded;
        let h = if self.preview_expanded {
            CAPSULE_H_EXPANDED
        } else {
            CAPSULE_H_COLLAPSED
        };
        window.resize(size(px(CAPSULE_W as f32), px(h as f32)));
        let app_id = self.app_id.clone();
        let title = self.title.clone();
        thread::spawn(move || {
            let ctl = platform::window_control();
            if let Some(win) = ctl.own_window(&app_id, &title) {
                ctl.set_window_size(&win, CAPSULE_W as i32, h as i32);
            }
        });
        cx.notify();
    }

    fn request_cancel(&mut self, window: &mut Window) {
        crate::runtime::arm_finish_signal(false);
        crate::runtime::set_exit_cancelled();
        if let Some(shared) = &self.shared {
            shared.request_cancel();
        }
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
    if stats.rejected_streak >= 3 {
        return (
            CapsuleState::Warning,
            "连续数帧未能可靠匹配，请放慢滚动速度".into(),
            NoticeTone::Warn,
        );
    }
    if stats.frames_used <= 1 {
        return (
            CapsuleState::Waiting,
            "请缓慢向下滚动目标区域，切勿将此笺移入滚屏内".into(),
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (state, notice, tone) = self.derive_status();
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
                "实时卷尾缩略 {w}×{h}（原图总高 {} px）",
                self.stats.current_height
            ),
            None => "实时卷尾缩略预览".to_string(),
        };

        let props = CapsuleProps {
            mode: CaptureMode::Longshot,
            region_label: format!("{}×{}", self.rect.w, self.rect.h).into(),
            state,
            metrics,
            notice,
            notice_tone: tone,
            preview_expanded: self.preview_expanded,
            preview_tex: self.stats.preview_thumb.clone(),
            preview_caption: preview_caption.into(),
            finish_enabled: true,
            pause_enabled: true,
        };

        let actions = CapsuleActions {
            on_toggle_pause: Box::new(cx.listener(|this, _, _, cx| this.toggle_pause(cx))),
            on_toggle_preview: Box::new(
                cx.listener(|this, _, window, cx| this.toggle_preview(window, cx)),
            ),
            on_cancel: Box::new(cx.listener(|this, _, window, _| this.request_cancel(window))),
            on_finish: Box::new(cx.listener(|this, _, window, cx| this.request_finish(window, cx))),
        };

        render_capsule_window(
            paper_bg,
            props,
            actions,
            cx.listener(|this, _, window, _| this.request_cancel(window)),
        )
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
                    this.request_cancel(window);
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

/// 生成一组真实走过 `vellum-stitch::Stitcher` 的合成滚屏帧，供演练与单测使用。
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
        vellum_stitch::DEFAULT_MAX_DIFF,
        vellum_stitch::DEFAULT_MIN_SHIFT_PX,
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
