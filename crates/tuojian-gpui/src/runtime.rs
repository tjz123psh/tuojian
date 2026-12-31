//! 与 `tuojian-cli` / `tuojian-ipc` 守护进程对接的运行时契约。
//!
//! - 安装 `SIGUSR1`（`SA_RESTART`）：长截图进行中再次按下全局快捷键时安全触发收尾拼接。
//! - 管理退出码（`0` 正常结束，`130` 用户取消，匹配守护进程 `NORMAL_EXITS = [0, 130]`）。
//! - 解析 `--no-save` / `--no-copy` 输出覆盖开关与会话环境自愈。

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

pub const EXIT_OK: i32 = 0;
pub const EXIT_CANCELLED: i32 = 130;

static EXIT_CODE: AtomicI32 = AtomicI32::new(EXIT_OK);
static FINISH_ARMED: AtomicBool = AtomicBool::new(false);
static FINISH_PENDING: AtomicBool = AtomicBool::new(false);
static CANCEL_ARMED: AtomicBool = AtomicBool::new(false);
static CANCEL_PENDING: AtomicBool = AtomicBool::new(false);
static LIFECYCLE_SENDER: OnceLock<Mutex<Option<tuojian_core::capture_lifecycle::Sender>>> =
    OnceLock::new();

/// Claim the inherited daemon lifecycle channel once at startup, before any
/// helper process or background thread is spawned.
pub fn claim_lifecycle_sender() {
    // SAFETY: invoked once at process entry in `main()` before spawning threads.
    let sender = unsafe { tuojian_core::capture_lifecycle::Sender::claim_inherited() };
    let _ = LIFECYCLE_SENDER.set(Mutex::new(sender));
}

pub fn notify_handoff_long() {
    if let Some(cell) = LIFECYCLE_SENDER.get()
        && let Some(sender) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    {
        let _ = sender.handoff_long();
    }
}

pub fn notify_handoff_record() {
    if let Some(cell) = LIFECYCLE_SENDER.get()
        && let Some(sender) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    {
        let _ = sender.handoff_record();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputFlags {
    pub no_save: bool,
    pub no_copy: bool,
}

impl OutputFlags {
    pub fn should_save(self, pref_save: bool) -> bool {
        pref_save && !self.no_save
    }

    pub fn should_copy(self, pref_copy: bool) -> bool {
        pref_copy && !self.no_copy
    }
}

pub fn set_exit_cancelled() {
    EXIT_CODE.store(EXIT_CANCELLED, Ordering::SeqCst);
}

pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::SeqCst)
}

fn record_finish_signal(armed: bool, pending: &AtomicBool) {
    if armed {
        pending.store(true, Ordering::SeqCst);
    }
}

extern "C" fn on_sigusr1(_signal: libc::c_int) {
    record_finish_signal(FINISH_ARMED.load(Ordering::SeqCst), &FINISH_PENDING);
}

extern "C" fn on_sigusr2(_signal: libc::c_int) {
    record_finish_signal(CANCEL_ARMED.load(Ordering::SeqCst), &CANCEL_PENDING);
}

/// 在启动任何后台线程与窗口之前安装 `SIGUSR1`（结束保存）与 `SIGUSR2`（取消丢弃）处理器。
///
/// 使用 `SA_RESTART` 避免信号中断 `grim` 管道读取导致误报错。
pub fn install_sigusr1_handler() {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_sigusr1 as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut());

        let mut cancel_action: libc::sigaction = std::mem::zeroed();
        cancel_action.sa_sigaction = on_sigusr2 as *const () as libc::sighandler_t;
        cancel_action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut cancel_action.sa_mask);
        libc::sigaction(libc::SIGUSR2, &cancel_action, std::ptr::null_mut());
    }
}

pub fn arm_finish_signal(armed: bool) {
    FINISH_ARMED.store(armed, Ordering::SeqCst);
    if !armed {
        FINISH_PENDING.store(false, Ordering::SeqCst);
    }
}

pub fn arm_cancel_signal(armed: bool) {
    CANCEL_ARMED.store(armed, Ordering::SeqCst);
    if !armed {
        CANCEL_PENDING.store(false, Ordering::SeqCst);
    }
}

pub fn take_finish_signal() -> bool {
    FINISH_PENDING.swap(false, Ordering::SeqCst)
}

pub fn take_cancel_signal() -> bool {
    CANCEL_PENDING.swap(false, Ordering::SeqCst)
}

/// 当从开机自启的守护进程或托盘拉起时，自愈缺失的输入法与 Wayland 显示环境变量。
pub fn recover_environment() {
    let _ = tuojian_core::session_env::adopt_im_environment();
    if !tuojian_core::session_env::display_is_reachable() {
        let _ = tuojian_core::session_env::adopt_display_environment();
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicBool, Ordering, OutputFlags, record_finish_signal};

    #[test]
    fn finish_signal_only_latches_when_armed() {
        let pending = AtomicBool::new(false);
        record_finish_signal(false, &pending);
        assert!(!pending.load(Ordering::SeqCst));
        record_finish_signal(true, &pending);
        assert!(pending.load(Ordering::SeqCst));
    }

    #[test]
    fn output_flags_strictly_honor_explicit_disables() {
        let defaults = OutputFlags::default();
        assert!(defaults.should_save(true));
        assert!(!defaults.should_save(false));
        assert!(defaults.should_copy(true));
        assert!(!defaults.should_copy(false));

        let none = OutputFlags {
            no_save: true,
            no_copy: true,
        };
        assert!(!none.should_save(true));
        assert!(!none.should_copy(true));
    }
}
