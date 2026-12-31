//! 统一无边框悬浮窗口构建与平台增强请求。
//!
//! 本模块不直接判断任何合成器名称，所有可选悬浮/尺寸请求均通过
//! `tuojian_core::platform::float_and_size_own_window` 派发，未知桌面静默降级。

use gpui_kit::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

pub fn unique_window_id(prefix: &str) -> String {
    let n = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("ai.tuojian.{prefix}-{}-{n}", std::process::id())
}

pub fn floating_options(
    app_id: String,
    width: u32,
    height: u32,
    is_resizable: bool,
    transparent: bool,
    cx: &App,
) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(width as f32), px(height as f32)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::Floating,
        is_resizable,
        window_min_size: if is_resizable {
            Some(size(px(width.min(160) as f32), px(height.min(100) as f32)))
        } else {
            Some(size(px(width as f32), px(height as f32)))
        },
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(app_id),
        window_background: if transparent {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    }
}

/// 当 `close_after` 为 `Some` 时，等待异步 `open_window` 任务完成（新窗口已注册）后
/// 再关闭源窗口，避免 `QuitMode::LastWindowClosed` 在交接间隙误判退出。
pub fn finish_open<T: 'static>(
    task: Task<anyhow::Result<T>>,
    close_after: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    match close_after {
        Some(old) => {
            cx.spawn(async move |cx| {
                let res = task.await;
                if res.is_ok() {
                    let _ = cx.update_window(old, |_, window, _| {
                        window.remove_window();
                    });
                } else {
                    eprintln!("[tuojian-gpui] 打开后续窗口失败，保留当前窗口");
                }
            })
            .detach();
        }
        None => task.detach(),
    }
}

/// 异步快速请求当前会话的窗口控制适配器悬浮并定位自身窗口。
pub fn float_self_soon(app_id: String, title: String, width: u32, height: u32) {
    std::thread::spawn(move || {
        // niri 原生 Unix socket 单次查询约 0.07ms；高频轮询可大幅压缩平铺转浮动的闪烁窗口。
        for _ in 0..100 {
            if tuojian_core::platform::float_and_size_own_window(
                &app_id,
                &title,
                width as i32,
                height as i32,
            ) {
                return;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    });
}
