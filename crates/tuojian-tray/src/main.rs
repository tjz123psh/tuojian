//! tuojian tray: a StatusNotifierItem that exposes the capture actions and the
//! control service's state.
//!
//! Three decisions carry weight here:
//!
//! * ksni exports `org.kde.StatusNotifierItem` **and** `com.canonical.dbusmenu`
//!   from the same object. Hosts on this desktop (QuickShell under niri) read
//!   the legacy dbusmenu interface; an item that only answers the modern
//!   interface shows an icon with an empty menu, which looks like a working
//!   tray until you click it.
//! * Menu callbacks must not block. ksni runs them on its own service task, so
//!   anything touching a socket or spawning a process is handed to a thread and
//!   the menu is refreshed on the next poll tick.
//! * A second tray is not an error. The lock is released by process exit, so
//!   losing the race just means someone else already owns the icon.

mod prefs;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{MenuItem, ToolTip};

use prefs::Preferences;
use tuojian_ipc::client;
use tuojian_ipc::protocol::{Action, Response, State};

const TRAY_ID: &str = "ai.tuojian.Tray";
const ICON_READY: &str = "ai.tuojian-symbolic";
const ICON_RECORDING: &str = "ai.tuojian-recording-symbolic";
const ICON_WARNING: &str = "ai.tuojian-warning-symbolic";

/// How often the service is polled when a host does not invoke AboutToShow.
const POLL_INTERVAL: Duration = Duration::from_millis(750);
/// Loop granularity, so a queued refresh from a worker lands promptly.
const TICK: Duration = Duration::from_millis(50);
const ENSURE_TIMEOUT: Duration = Duration::from_millis(1500);
const DOCTOR_TIMEOUT: Duration = Duration::from_secs(20);

/// Messages workers send back to the main loop.
enum Message {
    /// Re-read the service status before the next scheduled poll.
    Refresh,
    Quit,
}

enum OutputPreference {
    Save,
    Copy,
}

struct Tray {
    version: String,
    status: Response,
    prefs: Preferences,
    has_last_region: bool,
    record_paused: bool,
    tx: Sender<Message>,
}

impl Tray {
    fn new(tx: Sender<Message>) -> Self {
        Self {
            version: tuojian_core::VERSION.to_string(),
            status: Response::stopped(),
            prefs: prefs::load(),
            has_last_region: tuojian_core::prefs::load_last_region().is_some(),
            record_paused: tuojian_core::record::active_record_paused().unwrap_or(false),
            tx,
        }
    }

    /// Icon plus the human-readable state, kept together because they must
    /// always agree: a recording icon next to "服务已就绪" would be worse than
    /// no icon at all.
    fn presentation(&self) -> (&'static str, String) {
        if !self.status.is_running() {
            return (ICON_WARNING, format!("tuojian {} · 服务异常", self.version));
        }
        match self.active_action() {
            Some(Action::Record) if self.record_paused => (
                ICON_RECORDING,
                format!("tuojian {} · 正在录屏（已暂停）", self.version),
            ),
            Some(action) => (
                ICON_RECORDING,
                format!("tuojian {} · 正在{}", self.version, action.display_name()),
            ),
            None => (ICON_READY, format!("tuojian {} · 服务已就绪", self.version)),
        }
    }

    fn active_action(&self) -> Option<Action> {
        if self.status.state != Some(State::Busy) {
            return None;
        }
        self.status.action.as_deref().and_then(Action::parse)
    }

    /// While a long shot is running the same entry ends it, mirroring the
    /// toggle semantics of the keyboard shortcut.
    fn long_label(&self) -> &'static str {
        if self.active_action() == Some(Action::Long) {
            "完成长截图"
        } else {
            "长截图"
        }
    }

    /// Runs a capture. The service owns the exclusion rules, so the tray only
    /// asks; when no service answers we start the action ourselves rather than
    /// telling the user to retry.
    fn dispatch(&mut self, action: Action) {
        self.dispatch_with_args(action, Vec::new());
    }

    fn dispatch_with_args(&mut self, action: Action, extra_args: Vec<String>) {
        let mut args = self.dispatch_args(action);
        args.extend(extra_args);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            match client::route_action(action, &args) {
                client::Routed::Accepted => {}
                client::Routed::Rejected(message) => {
                    tuojian_core::io::notify("tuojian", &message, "normal");
                }
                client::Routed::Unavailable => spawn_direct(action, &args),
            }
            let _ = tx.send(Message::Refresh);
        });
    }

    fn refresh_preferences(&mut self) {
        self.prefs = prefs::load();
        self.has_last_region = tuojian_core::prefs::load_last_region().is_some();
        self.record_paused = tuojian_core::record::active_record_paused().unwrap_or(false);
    }

    fn refresh(&mut self, status: Response) {
        self.status = status;
        self.refresh_preferences();
    }

    /// Read at the dispatch boundary, even when a panel save happened after the
    /// last poll. Kept separate from routing so flags can be tested without IPC.
    fn dispatch_args(&mut self, action: Action) -> Vec<String> {
        self.refresh_preferences();
        // pin-last and record do not take screenshot save/copy flags.
        match action {
            Action::PinLast | Action::Record => Vec::new(),
            Action::Long => self.prefs.longshot_args(),
            _ => self.prefs.args(),
        }
    }

    fn toggle(&mut self, preference: OutputPreference) {
        let result = tuojian_core::prefs::update(|prefs| match preference {
            OutputPreference::Save => prefs.save = !prefs.save,
            OutputPreference::Copy => prefs.copy = !prefs.copy,
        });
        if let Err(err) = result {
            // Keep the checkmarks consistent with disk when saving fails.
            self.refresh_preferences();
            tuojian_core::io::notify("tuojian", &format!("无法保存托盘偏好：{err}"), "critical");
        } else if let Ok(prefs) = result {
            self.prefs = prefs;
        }
    }

    fn run_diagnostics(&self) {
        std::thread::spawn(move || {
            let (title, body, urgency) = match doctor() {
                Some((errors, warnings)) if errors > 0 => (
                    "tuojian 诊断完成",
                    format!("发现 {errors} 个错误、{warnings} 个提醒"),
                    "critical",
                ),
                Some((_, warnings)) if warnings > 0 => (
                    "tuojian 诊断完成",
                    format!("核心功能正常，另有 {warnings} 个提醒"),
                    "normal",
                ),
                Some(_) => (
                    "tuojian 诊断完成",
                    "截图、通知、OCR、翻译和快捷键均可用".to_string(),
                    "normal",
                ),
                None => (
                    "tuojian 诊断失败",
                    "无法运行 tuojian doctor".to_string(),
                    "critical",
                ),
            };
            tuojian_core::io::notify(title, &body, urgency);
        });
    }

    fn restart_service(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if client::restart_service() {
                tuojian_core::io::notify("tuojian", "截图服务已重新启动", "normal");
            } else {
                tuojian_core::io::notify("tuojian", "截图服务重启失败", "critical");
            }
            let _ = tx.send(Message::Refresh);
        });
    }

    /// Opens the settings panel.
    ///
    /// Launched as «tuojian panel» rather than by re-executing this binary: the
    /// tray deliberately links no GTK (DESIGN.md §1), and the full CLI already
    /// owns the handover to «tuojian-ui». Spawning happens on a thread because
    /// the menu callback must not block the tray's service task.
    fn open_panel(&self) {
        self.spawn_cli("panel", "设置面板无法启动");
    }

    fn spawn_cli(&self, subcommand: &'static str, error_msg: &'static str) {
        std::thread::spawn(move || {
            let Some(exe) = locate("tuojian") else {
                tuojian_core::io::notify("tuojian", "未找到 tuojian 可执行文件", "critical");
                return;
            };
            use std::os::unix::process::CommandExt;
            let mut command = std::process::Command::new(exe);
            command
                .arg(subcommand)
                // Without this the child would die with the tray.
                .process_group(0)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            // The tray starts at login, before the compositor exports its
            // display variables, so a GUI launched from it would otherwise
            // die with "Failed to open display".
            tuojian_core::session_env::apply_to_command(&mut command);
            let spawned = command.spawn();
            match spawned {
                Ok(child) => tuojian_core::proc::reap_in_background(child),
                Err(_) => tuojian_core::io::notify("tuojian", error_msg, "critical"),
            }
        });
    }
}

impl ksni::Tray for Tray {
    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_panel();
    }

    fn id(&self) -> String {
        TRAY_ID.into()
    }

    fn icon_name(&self) -> String {
        self.presentation().0.into()
    }

    fn icon_theme_path(&self) -> String {
        icon_theme_path().unwrap_or_default().display().to_string()
    }

    fn title(&self) -> String {
        self.presentation().1
    }

    fn tool_tip(&self) -> ToolTip {
        let (icon, description) = self.presentation();
        ToolTip {
            icon_name: icon.into(),
            title: "tuojian".into(),
            description,
            ..Default::default()
        }
    }

    fn menu_about_to_show(&mut self) {
        // ksni publishes menu property changes after this hook returns. Polling
        // still covers hosts that do not call AboutToShow.
        self.status = client::status();
        self.refresh_preferences();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let active = self.active_action();
        let recording = active == Some(Action::Record);
        let long_active = active == Some(Action::Long);
        let mut items = Vec::new();

        // 截图与贴图
        items.push(
            StandardItem {
                label: "区域截图".into(),
                icon_name: "camera-photo-symbolic".into(),
                enabled: !recording && !long_active,
                activate: Box::new(|tray: &mut Self| tray.dispatch(Action::Region)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "重复上次选区".into(),
                icon_name: "edit-redo-symbolic".into(),
                enabled: !recording && !long_active && self.has_last_region,
                activate: Box::new(|tray: &mut Self| {
                    tray.dispatch_with_args(Action::Region, vec!["--last-region".into()])
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: self.long_label().into(),
                icon_name: if long_active {
                    "media-playback-stop-symbolic"
                } else {
                    "view-more-symbolic"
                }
                .into(),
                enabled: !recording,
                activate: Box::new(|tray: &mut Self| tray.dispatch(Action::Long)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "钉住剪贴板".into(),
                icon_name: "view-pin-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.dispatch(Action::PinLast)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "取色".into(),
                icon_name: "color-select-symbolic".into(),
                enabled: !recording && !long_active,
                activate: Box::new(|tray: &mut Self| {
                    tray.spawn_cli("pick-color", "取色器无法启动")
                }),
                ..Default::default()
            }
            .into(),
        );

        // 录屏分组：录屏中直接与两个录屏入口原地切换，不跳到菜单顶部。
        items.push(MenuItem::Separator);
        if recording {
            items.push(
                StandardItem {
                    label: if self.record_paused {
                        "继续录屏"
                    } else {
                        "暂停录屏"
                    }
                    .into(),
                    icon_name: if self.record_paused {
                        "media-playback-start-symbolic"
                    } else {
                        "media-playback-pause-symbolic"
                    }
                    .into(),
                    activate: Box::new(|tray: &mut Self| {
                        let tx = tray.tx.clone();
                        std::thread::spawn(move || {
                            match tuojian_core::record::toggle_pause_active() {
                                Ok(paused) => {
                                    let msg = if paused {
                                        "已暂停录屏"
                                    } else {
                                        "已继续录屏"
                                    };
                                    tuojian_core::io::notify("拓笺 录屏", msg, "low");
                                }
                                Err(err) => {
                                    tuojian_core::io::notify("拓笺 录屏", &err, "normal");
                                }
                            }
                            let _ = tx.send(Message::Refresh);
                        });
                    }),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: "停止录屏".into(),
                    icon_name: "media-playback-stop-symbolic".into(),
                    activate: Box::new(|tray: &mut Self| tray.dispatch(Action::Record)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: "取消录屏".into(),
                    icon_name: "process-stop-symbolic".into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.dispatch_with_args(Action::Record, vec!["--cancel".into()])
                    }),
                    ..Default::default()
                }
                .into(),
            );
        } else {
            items.push(
                StandardItem {
                    label: "录屏（区域）".into(),
                    icon_name: "media-record-symbolic".into(),
                    enabled: !long_active,
                    activate: Box::new(|tray: &mut Self| tray.dispatch(Action::Record)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: "录屏（全屏）".into(),
                    icon_name: "video-display-symbolic".into(),
                    enabled: !long_active,
                    activate: Box::new(|tray: &mut Self| {
                        tray.dispatch_with_args(Action::Record, vec!["--fullscreen".into()])
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        // 工作台与截图偏好
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "打开工作台".into(),
                icon_name: "preferences-system-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.open_panel()),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "截图后保存".into(),
                checked: self.prefs.save,
                activate: Box::new(|tray: &mut Self| {
                    tray.toggle(OutputPreference::Save);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "截图后复制".into(),
                checked: self.prefs.copy,
                activate: Box::new(|tray: &mut Self| {
                    tray.toggle(OutputPreference::Copy);
                }),
                ..Default::default()
            }
            .into(),
        );

        // 维护与退出
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "运行诊断".into(),
                icon_name: "dialog-information-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.run_diagnostics()),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "重启截图服务".into(),
                icon_name: "view-refresh-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.restart_service()),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "退出托盘".into(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(Message::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// Icons are looked up in the user's icon theme once installed; the env
/// override exists so the tray can be exercised from a build tree.
fn icon_theme_path() -> Option<PathBuf> {
    if tuojian_core::build_info::is_managed_location() {
        let root = tuojian_core::build_info::versioned_resource_root()?;
        let icons = root.join("icons/hicolor/scalable/status");
        let resolved = icons.canonicalize().ok()?;
        return (resolved.is_dir() && resolved.starts_with(root.canonicalize().ok()?))
            .then_some(resolved);
    }
    if let Some(dir) = std::env::var_os("TUOJIAN_ICON_PATH") {
        return Some(PathBuf::from(dir));
    }
    let dir = status_icon_dir(
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
        tuojian_core::paths::home(),
    );
    dir.is_dir().then_some(dir)
}

fn status_icon_dir(data_home: Option<PathBuf>, home: PathBuf) -> PathBuf {
    data_home
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
        .join("icons/hicolor/scalable/status")
}

/// Starts an action without the service. Used when no daemon answers: the tray
/// is already running, so the user should still get their screenshot.
fn spawn_direct(action: Action, args: &[String]) {
    let Some(exe) = locate("tuojian") else {
        tuojian_core::io::notify("tuojian", "未找到 tuojian 可执行文件", "critical");
        return;
    };
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(exe);
    command
        .arg(action.as_str())
        .args(args)
        // Without this the capture would die with the tray, and it must outlive
        // a tray restart just as it outlives a daemon restart.
        .process_group(0)
        .env(tuojian_ipc::protocol::BYPASS_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Same boot-time hole as the control service: the tray is started before
    // niri exports WAYLAND_DISPLAY, and this fallback exists precisely for the
    // case where no daemon could be reached.
    tuojian_core::session_env::apply_to_command(&mut command);
    let spawned = command.spawn();
    match spawned {
        Ok(child) => tuojian_core::proc::reap_in_background(child),
        Err(_) => tuojian_core::io::notify("tuojian", "截图动作无法启动", "critical"),
    }
}

/// `(errors, warnings)` from `tuojian doctor --json`, or None when it could not
/// be run at all.
fn doctor() -> Option<(u64, u64)> {
    let exe = locate("tuojian")?;
    let output = tuojian_core::proc::run(&exe, &["doctor", "--json"], DOCTOR_TIMEOUT)?;
    // doctor exits non-zero when unhealthy, so the exit status is not an error
    // here; only unparsable output is.
    let value: serde_json::Value = serde_json::from_str(&output.stdout).ok()?;
    let errors = value.get("errors")?.as_u64()?;
    let warnings = value.get("warnings")?.as_u64()?;
    Some((errors, warnings))
}

/// Prefers a sibling of the running binary so an uninstalled build tree stays
/// self-consistent, then falls back to PATH.
fn locate(name: &str) -> Option<PathBuf> {
    let managed = tuojian_core::build_info::is_managed_location();
    if managed && tuojian_core::build_info::managed_release_id().is_none() {
        return None;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(name);
        if tuojian_core::proc::is_executable(&candidate)
            && (!managed
                || candidate
                    .canonicalize()
                    .ok()
                    .and_then(|path| path.parent().map(PathBuf::from))
                    == dir.canonicalize().ok())
        {
            return Some(candidate);
        }
    }
    if managed {
        None
    } else {
        tuojian_core::proc::which(name)
    }
}

/// Exclusive tray lock. Held for the process lifetime; the kernel releases it
/// on exit, including a crash.
fn acquire_lock() -> std::io::Result<Option<std::fs::File>> {
    use std::os::unix::io::AsRawFd;
    let dir = tuojian_core::paths::runtime_dir();
    tuojian_ipc::log::create_private_dir(&dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("tray.lock"))?;
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(taken.then_some(file))
}

fn main() -> std::process::ExitCode {
    // This metadata-only branch must precede locks, DBus, preferences and service startup.
    if std::env::args_os()
        .skip(1)
        .any(|argument| argument == "--build-info-json")
    {
        println!("{}", tuojian_core::build_info::json());
        return std::process::ExitCode::SUCCESS;
    }
    match run() {
        Ok(code) => std::process::ExitCode::from(code),
        Err(err) => {
            eprintln!("[tuojian-tray] error: {err}");
            std::process::ExitCode::from(1)
        }
    }
}

/// How long the tray waits for the shell's `StatusNotifierWatcher`.
///
/// Registration fails with `ServiceUnknown` when the tray starts before the
/// shell (a user manager reached `default.target` long before the compositor
/// spawned the shell). Exiting there would leave the session without a tray
/// icon for good, and systemd's start limit would stop trying after a few
/// seconds, so the process waits it out itself.
const WATCHER_ATTEMPTS: u32 = 60;
const WATCHER_RETRY_DELAY: Duration = Duration::from_secs(5);

fn spawn_with_retry(
    tx: mpsc::Sender<Message>,
) -> Result<ksni::blocking::Handle<Tray>, Box<dyn std::error::Error>> {
    for attempt in 1..=WATCHER_ATTEMPTS {
        match Tray::new(tx.clone()).spawn() {
            Ok(handle) => return Ok(handle),
            Err(err) if attempt == WATCHER_ATTEMPTS => return Err(err.into()),
            Err(err) => {
                if attempt == 1 || attempt % 6 == 0 {
                    eprintln!(
                        "[tuojian-tray] 等待托盘宿主（第 {attempt}/{WATCHER_ATTEMPTS} 次）：{err}"
                    );
                }
                std::thread::sleep(WATCHER_RETRY_DELAY);
            }
        }
    }
    unreachable!("the loop returns on the final attempt")
}

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    let _lock = match acquire_lock()? {
        Some(lock) => lock,
        // Another tray already owns the icon. Two icons would be worse than
        // one, and this is a normal outcome of autostart racing a manual start.
        None => return Ok(0),
    };

    let (tx, rx) = mpsc::channel();
    let handle = spawn_with_retry(tx.clone())?;

    // Bringing the service up can take a moment; do it off the tray thread so
    // the icon appears immediately.
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            client::ensure_service(ENSURE_TIMEOUT);
            let _ = tx.send(Message::Refresh);
        });
    }

    let mut next_poll = Instant::now();
    loop {
        if handle.is_closed() {
            // A broken D-Bus connection is not an explicit user quit. Report
            // failure so the existing Restart=on-failure unit can restore it.
            return Err(std::io::Error::other("托盘连接已关闭，等待服务管理器恢复").into());
        }
        match drain(&rx) {
            Some(Message::Quit) => break,
            Some(Message::Refresh) => next_poll = Instant::now(),
            None => {}
        }
        if Instant::now() >= next_poll {
            let status = client::status();
            // Updating inside the handle lets ksni publish changed checkmarks
            // even when the service status itself has not changed.
            if handle
                .update(|tray: &mut Tray| tray.refresh(status))
                .is_none()
            {
                return Err(std::io::Error::other("无法更新托盘，等待服务管理器恢复").into());
            }
            next_poll = Instant::now() + POLL_INTERVAL;
        }
        std::thread::sleep(TICK);
    }

    handle.shutdown().wait();
    Ok(0)
}

/// Collapses everything queued into a single decision: a Quit anywhere in the
/// backlog wins, otherwise a pending Refresh.
fn drain(rx: &Receiver<Message>) -> Option<Message> {
    let mut result = None;
    loop {
        match rx.try_recv() {
            Ok(Message::Quit) => return Some(Message::Quit),
            Ok(Message::Refresh) => result = Some(Message::Refresh),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tray() -> Tray {
        let (tx, _rx) = mpsc::channel();
        Tray {
            version: tuojian_core::VERSION.to_string(),
            status: Response::stopped(),
            prefs: Preferences::default(),
            has_last_region: false,
            record_paused: false,
            tx,
        }
    }

    // Each filesystem test re-executes only itself with a private HOME/XDG tree.
    // No process-global env mutation, real preferences, IPC, or tray service.
    fn with_isolated_preferences(name: &str, check: impl FnOnce()) {
        const CHILD: &str = "TUOJIAN_TRAY_PREFS_TEST";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            let root = std::env::current_dir().unwrap();
            assert!(
                root.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("tuojian-tray-prefs-test-")
            );
            assert_eq!(
                tuojian_core::prefs::path(),
                root.join("config/tuojian/tray.json")
            );
            check();
            return;
        }

        struct TestDir(PathBuf);
        impl Drop for TestDir {
            fn drop(&mut self) {
                // Only remove the exact, newly created fixture directory.
                assert_eq!(self.0.canonicalize().unwrap(), self.0);
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let base = std::env::temp_dir().canonicalize().unwrap();
        let root = loop {
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = base.join(format!(
                "tuojian-tray-prefs-test-{}-{id}",
                std::process::id()
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => break TestDir(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create test directory: {err}"),
            }
        };
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("tests::{name}"), "--nocapture"])
            .env_clear()
            .env(CHILD, name)
            .env("HOME", root.0.join("home"))
            .env("XDG_CONFIG_HOME", root.0.join("config"))
            .env("XDG_STATE_HOME", root.0.join("state"))
            .env("XDG_RUNTIME_DIR", root.0.join("runtime"))
            .env("PATH", root.0.join("no-executables"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .current_dir(&root.0)
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed;"),
            "isolated {name} failed or did not run: {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn checkmarks(tray: &Tray) -> Vec<(String, bool)> {
        use ksni::Tray as _;
        tray.menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Checkmark(item) => Some((item.label, item.checked)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn panel_save_is_used_by_dispatch_before_polling() {
        with_isolated_preferences("panel_save_is_used_by_dispatch_before_polling", || {
            // Exercise every output combination and both capture actions, with
            // the same atomic store used by the panel after Tray::new.
            for action in [
                Action::Region,
                Action::Long,
                Action::Record,
                Action::PinLast,
            ] {
                for (save, copy) in [(true, true), (false, true), (true, false), (false, false)] {
                    let initial = Preferences {
                        save: !save,
                        copy: !copy,
                        ..Preferences::default()
                    };
                    prefs::store(&initial).unwrap();
                    let (tx, _rx) = mpsc::channel();
                    let mut tray = Tray::new(tx);
                    let saved = Preferences {
                        save,
                        copy,
                        ..Preferences::default()
                    };
                    tuojian_core::prefs::store(&saved).unwrap();
                    assert_eq!(tray.prefs, initial);

                    let mut expected = Vec::new();
                    if !matches!(action, Action::PinLast | Action::Record) {
                        if !save {
                            expected.push("--no-save".to_string());
                        }
                        if !copy && action != Action::Long {
                            expected.push("--no-copy".to_string());
                        }
                    }
                    assert_eq!(tray.dispatch_args(action), expected);
                    assert_eq!(tray.prefs, saved);
                    assert_eq!(
                        prefs::load(),
                        saved,
                        "dispatch must not rewrite preferences"
                    );
                }
            }
        });
    }

    #[test]
    fn toggles_preserve_the_other_panel_saved_field() {
        with_isolated_preferences("toggles_preserve_the_other_panel_saved_field", || {
            use ksni::Tray as _;
            for label in ["截图后保存", "截图后复制"] {
                for (save, copy) in [(true, true), (false, true), (true, false), (false, false)] {
                    let initial = Preferences {
                        save: !save,
                        copy: !copy,
                        ..Preferences::default()
                    };
                    prefs::store(&initial).unwrap();
                    let (tx, _rx) = mpsc::channel();
                    let mut tray = Tray::new(tx);
                    // Retain a callback from before the external save, just as
                    // a host can retain a previously rendered menu.
                    let checkbox = tray
                        .menu()
                        .into_iter()
                        .find_map(|item| match item {
                            MenuItem::Checkmark(item) if item.label == label => Some(item),
                            _ => None,
                        })
                        .unwrap();
                    tuojian_core::prefs::store(&Preferences {
                        save,
                        copy,
                        ..Preferences::default()
                    })
                    .unwrap();
                    (checkbox.activate)(&mut tray);

                    let expected = if label == "截图后保存" {
                        Preferences {
                            save: !save,
                            copy,
                            ..Preferences::default()
                        }
                    } else {
                        Preferences {
                            save,
                            copy: !copy,
                            ..Preferences::default()
                        }
                    };
                    assert_eq!(prefs::load(), expected, "{label}: save={save}, copy={copy}");
                    assert_eq!(tray.prefs, expected);
                    assert_eq!(
                        checkmarks(&tray),
                        vec![
                            ("截图后保存".into(), expected.save),
                            ("截图后复制".into(), expected.copy),
                        ]
                    );
                }
            }
        });
    }

    #[test]
    fn polling_and_menu_open_refresh_panel_saved_checkmarks() {
        with_isolated_preferences(
            "polling_and_menu_open_refresh_panel_saved_checkmarks",
            || {
                use ksni::Tray as _;
                prefs::store(&Preferences::default()).unwrap();
                let (tx, _rx) = mpsc::channel();
                let mut tray = Tray::new(tx);
                let saved = Preferences {
                    save: false,
                    copy: false,
                    ..Preferences::default()
                };
                tuojian_core::prefs::store(&saved).unwrap();
                // The status is unchanged: preferences alone must update the menu.
                tray.refresh(Response::stopped());
                assert_eq!(
                    checkmarks(&tray),
                    vec![("截图后保存".into(), false), ("截图后复制".into(), false),]
                );
                tuojian_core::prefs::store(&Preferences::default()).unwrap();
                tray.menu_about_to_show();
                assert_eq!(
                    checkmarks(&tray),
                    vec![("截图后保存".into(), true), ("截图后复制".into(), true),]
                );
            },
        );
    }

    #[test]
    fn status_icon_location_matches_the_installer() {
        assert_eq!(
            status_icon_dir(Some(PathBuf::from("/data")), PathBuf::from("/home/test")),
            PathBuf::from("/data/icons/hicolor/scalable/status")
        );
        assert_eq!(
            status_icon_dir(None, PathBuf::from("/home/test")),
            PathBuf::from("/home/test/.local/share/icons/hicolor/scalable/status")
        );
    }

    #[test]
    fn a_stopped_service_shows_the_warning_icon() {
        let tray = tray();
        let (icon, text) = tray.presentation();
        assert_eq!(icon, ICON_WARNING);
        assert!(text.contains("服务异常"), "{text}");
    }

    #[test]
    fn an_idle_service_shows_the_ready_icon() {
        let mut tray = tray();
        tray.status = Response {
            ok: true,
            running: true,
            state: Some(State::Idle),
            ..Default::default()
        };
        let (icon, text) = tray.presentation();
        assert_eq!(icon, ICON_READY);
        assert!(text.contains("服务已就绪"), "{text}");
        assert!(tray.active_action().is_none());
    }

    #[test]
    fn a_running_capture_shows_the_recording_icon() {
        let mut tray = tray();
        tray.status = Response {
            ok: true,
            running: true,
            state: Some(State::Busy),
            action: Some("long".into()),
            ..Default::default()
        };
        let (icon, text) = tray.presentation();
        assert_eq!(icon, ICON_RECORDING);
        assert!(text.contains("长截图"), "{text}");
        assert_eq!(tray.active_action(), Some(Action::Long));
        // The same entry ends the running long shot, matching the toggle
        // semantics of the keyboard shortcut.
        assert_eq!(tray.long_label(), "完成长截图");
    }

    #[test]
    fn the_long_entry_starts_a_capture_when_none_is_running() {
        assert_eq!(tray().long_label(), "长截图");
    }

    #[test]
    fn a_running_record_replaces_record_entries_in_place() {
        use ksni::Tray as _;
        let mut tray = tray();
        tray.status = Response {
            ok: true,
            running: true,
            state: Some(State::Busy),
            action: Some("record".into()),
            ..Default::default()
        };
        assert_eq!(tray.active_action(), Some(Action::Record));
        assert_eq!(tray.presentation().0, ICON_RECORDING);

        let labels: Vec<String> = tray
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label),
                MenuItem::Checkmark(item) => Some(item.label),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "区域截图",
                "重复上次选区",
                "长截图",
                "钉住剪贴板",
                "取色",
                "暂停录屏",
                "停止录屏",
                "取消录屏",
                "打开工作台",
                "截图后保存",
                "截图后复制",
                "运行诊断",
                "重启截图服务",
                "退出托盘",
            ]
        );
    }

    #[test]
    fn idle_menu_omits_header_info_and_groups_actions() {
        use ksni::Tray as _;
        let labels: Vec<String> = tray()
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label),
                MenuItem::Checkmark(item) => Some(item.label),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "区域截图",
                "重复上次选区",
                "长截图",
                "钉住剪贴板",
                "取色",
                "录屏（区域）",
                "录屏（全屏）",
                "打开工作台",
                "截图后保存",
                "截图后复制",
                "运行诊断",
                "重启截图服务",
                "退出托盘",
            ]
        );
    }

    #[test]
    fn the_menu_offers_the_settings_panel() {
        use ksni::Tray as _;

        let labels: Vec<String> = tray()
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label),
                MenuItem::Checkmark(item) => Some(item.label),
                _ => None,
            })
            .collect();
        assert!(
            labels.iter().any(|label| label == "打开工作台"),
            "menu lost the panel entry: {labels:?}"
        );
    }

    #[test]
    fn busy_without_a_known_action_is_not_reported_as_recording() {
        // Forward compatibility: a newer daemon could report an action this
        // build does not know, and guessing "recording" would be wrong.
        let mut tray = tray();
        tray.status = Response {
            ok: true,
            running: true,
            state: Some(State::Busy),
            action: Some("something-new".into()),
            ..Default::default()
        };
        assert!(tray.active_action().is_none());
        assert_eq!(tray.presentation().0, ICON_READY);
    }

    #[test]
    fn quit_wins_over_queued_refreshes() {
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Refresh).unwrap();
        tx.send(Message::Quit).unwrap();
        tx.send(Message::Refresh).unwrap();
        assert!(matches!(drain(&rx), Some(Message::Quit)));
    }

    #[test]
    fn an_empty_queue_asks_for_nothing() {
        let (_tx, rx) = mpsc::channel::<Message>();
        assert!(drain(&rx).is_none());
    }
}
