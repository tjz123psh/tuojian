//! The `tuojian` binary: full command line, control daemon entry point, and the
//! fallback path when the thin client cannot reach the service.
//!
//! Capture actions are routed through the daemon first (so a second keypress
//! can toggle a running long shot) and only run in this process when no daemon
//! is reachable. That fallback is what makes the tool usable before the
//! systemd unit is installed.

use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use tuojian_cli::{diagnostics, release, shortcuts, ui};
use tuojian_ipc::client::{self, Routed};
use tuojian_ipc::{Action, State};

/// Exit code for "the service is not running". Distinct from a real failure so
/// scripts can tell an idle machine from a broken one.
const EXIT_NOT_RUNNING: u8 = 3;

#[derive(Parser)]
#[command(
    name = "tuojian",
    version,
    about = "Wayland 截图工具：区域截图、长截图、标注、OCR 与翻译",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 安全安装、查看、回退、修复或卸载版本化程序
    Release {
        #[command(subcommand)]
        command: release::ReleaseCommand,
    },
    /// 显示可追踪的版本、源码和构建身份
    BuildInfo {
        #[arg(long)]
        json: bool,
    },
    /// 生成可公开分享的脱敏支持报告（不包含截图或原始配置）
    Support {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        output: Option<std::path::PathBuf>,
    },
    /// 框选截图
    Region {
        #[command(flatten)]
        output: OutputFlags,
        /// 抓取屏幕前等待的秒数（0–60）
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=60))]
        delay: u32,
        /// 重复上一次已确认的选区直接截图
        #[arg(long)]
        last_region: bool,
    },
    /// 独立屏幕取色器：点击采样并复制 #RRGGBB 后退出
    PickColor,
    /// 长截图（滚动拼接）
    Long {
        #[command(flatten)]
        output: OutputFlags,
        /// Internal opt-in forwarded across the daemon boundary.
        #[arg(long, hide = true)]
        longshot_trace: bool,
        /// Internal daemon-generated trace correlation id.
        #[arg(long, hide = true)]
        longshot_trace_session: Option<String>,
    },
    /// 录屏（使用 gpu-screen-recorder，再按一次快捷键可优雅停止保存）
    Record {
        /// 直接全屏录制（默认先框选区域）
        #[arg(long)]
        fullscreen: bool,
        /// 覆盖默认音频模式：off | system | mic | both
        #[arg(long)]
        audio: Option<String>,
        /// 兼容旧参数：当前已默认立即开始录制
        #[arg(long)]
        immediate: bool,
        /// 取消当前正在进行的录屏并丢弃临时文件
        #[arg(long)]
        cancel: bool,
        /// 暂停或继续当前正在进行的录屏
        #[arg(long)]
        pause: bool,
    },
    /// 把剪贴板里的图片钉到屏幕上
    PinLast,
    /// 托盘图标
    Tray,
    /// 打开截图工作台与偏好设置
    Panel,
    /// 浏览 PNG 图片，支持长图滚动、缩放、复制与落盘
    Preview { path: String },
    /// 查看、重新打开或明确清理未完成交接的图片
    Recover {
        #[command(subcommand)]
        command: Option<RecoveryCommand>,
    },
    /// 查看服务状态
    Status {
        /// 以 JSON 输出
        #[arg(long)]
        json: bool,
    },
    /// 检查运行环境
    Doctor {
        /// 以 JSON 输出
        #[arg(long)]
        json: bool,
    },
    /// 重启控制服务
    Restart,
    /// 查看服务日志
    Logs {
        /// 显示最后多少行
        #[arg(long, default_value_t = 50)]
        lines: usize,
    },
    /// 管理应用全局快捷键（通过系统授权，无需编辑桌面配置）
    Shortcuts {
        #[command(subcommand)]
        command: Option<ShortcutsCommand>,
    },
    /// 控制服务（一般由 systemd 或快捷键自动拉起）
    Daemon,
    /// 抓一张全屏图，用于排查捕获链路
    DebugCapture {
        #[command(flatten)]
        output: OutputFlags,
    },
    /// 内部命令：把指定图片文件钉到屏幕上
    #[command(hide = true)]
    PinFile {
        path: String,
        /// 兼容旧内部参数；任意用户文件不会因该标记被删除
        #[arg(long)]
        cleanup: bool,
    },
    /// 内部命令：对指定图片文件做 OCR 或翻译
    #[command(hide = true)]
    TextFile {
        path: String,
        #[arg(long, value_enum, default_value_t = TextMode::Ocr)]
        mode: TextMode,
        /// 兼容旧内部参数；清理由经过验证的图片交接协议负责
        #[arg(long)]
        cleanup: bool,
    },
}

#[derive(Subcommand)]
enum RecoveryCommand {
    /// 只读列出待恢复图片编号
    List,
    /// 重新打开指定图片；保留恢复副本直到明确清理
    Open {
        #[arg(value_parser = recovery_id)]
        id: String,
    },
    /// 明确删除指定恢复副本，不删除用户另存的图片
    Discard {
        #[arg(value_parser = recovery_id)]
        id: String,
    },
}

fn recovery_id(value: &str) -> Result<String, String> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("请输入 recover list 列出的图片编号，不接受文件路径".into());
    }
    Ok(value.into())
}

fn recovery_args(command: Option<RecoveryCommand>) -> Vec<String> {
    match command.unwrap_or(RecoveryCommand::List) {
        RecoveryCommand::List => vec!["recover-list".into()],
        RecoveryCommand::Open { id } => vec!["recover-image".into(), id],
        RecoveryCommand::Discard { id } => vec!["recover-discard".into(), id],
    }
}

#[derive(Subcommand)]
enum ShortcutsCommand {
    /// 查看系统实际授权的快捷键
    List,
    /// 查看快捷键服务状态
    Status,
    /// 启用并申请系统授权
    Enable,
    /// 停用应用管理的快捷键（不动旧桌面绑定）
    Disable,
    /// 打开系统快捷键配置（需要接口版本2）
    Configure,
    /// 运行持久快捷键服务
    #[command(hide = true)]
    Run,
    /// 按用户开机自启偏好启动快捷键服务
    #[command(hide = true)]
    Autostart,
    /// 只读查看旧桌面配置中的绑定
    LegacyList,
    /// 传统兼容方式：显式写入桌面快捷键配置，不是默认方案
    Install,
    /// 传统兼容方式：移除旧 tuojian 托管配置块
    Remove,
}

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum)]
enum TextMode {
    Ocr,
    Translate,
}

impl TextMode {
    fn as_str(self) -> &'static str {
        match self {
            TextMode::Ocr => "ocr",
            TextMode::Translate => "translate",
        }
    }
}

/// Save/copy switches shared by the capture subcommands.
///
/// `--save` exists alongside the default so an alias can force it back on.
#[derive(clap::Args, Default)]
struct OutputFlags {
    /// 保存到 ~/Pictures/Screenshots（默认开启）
    #[arg(long)]
    save: bool,
    /// 不保存文件
    #[arg(long, conflicts_with = "save")]
    no_save: bool,
    /// 不写入剪贴板
    #[arg(long)]
    no_copy: bool,
}

impl OutputFlags {
    /// Rebuild the flags the GUI needs. Only non-default switches are passed on
    /// so the argument list stays short enough to read in a process listing.
    fn forwarded(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.no_save {
            args.push("--no-save".to_string());
        }
        if self.no_copy {
            args.push("--no-copy".to_string());
        }
        args
    }
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-info-json")) {
        if std::env::args_os().count() != 2 {
            return ExitCode::from(2);
        }
        println!("{}", tuojian_core::build_info::json());
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("[tuojian] error: {err}");
            if std::env::var(tuojian_core::HOTKEY_FALLBACK_ENV).as_deref() == Ok("1") {
                tuojian_core::io::notify(
                    "Tuojian 界面启动失败",
                    "无法启动截图界面；请从托盘运行诊断或执行 tuojian doctor",
                    "critical",
                );
            }
            ExitCode::from(1)
        }
    }
}

fn run() -> anyhow::Result<u8> {
    let cli = Cli::parse();
    match cli.command {
        Command::Release { command } => {
            release::run(command).map(|code| u8::try_from(code).unwrap_or(1))
        }
        Command::BuildInfo { json } => {
            let info = tuojian_core::build_info::current();
            if json {
                println!("{}", tuojian_core::build_info::json());
            } else {
                let source = match info.source_dirty {
                    Some(true) => "开发构建（源码有修改）",
                    Some(false) => "干净源码构建",
                    None => "源码状态未知",
                };
                println!(
                    "Tuojian {}\n构建：{}\n目标：{}\n来源：{}\n{}",
                    info.version, info.build_id, info.target, info.source_commit, source
                );
            }
            Ok(0)
        }
        Command::Support { json, output } => support(json, output),
        Command::Region {
            output,
            delay,
            last_region,
        } => {
            let mut internal = Vec::new();
            if delay > 0 {
                internal.push("--delay".to_string());
                internal.push(delay.to_string());
            }
            if last_region {
                internal.push("--last-region".to_string());
            }
            capture(Action::Region, &output, &internal)
        }
        Command::PickColor => handover(ui::active_ui_binary(), &["pick-color".to_string()]),
        Command::Long {
            output,
            longshot_trace,
            longshot_trace_session,
        } => {
            let mut internal = Vec::new();
            if longshot_trace {
                internal.push(tuojian_core::longshot_trace::TRACE_ARG.to_string());
            }
            if let Some(session) = longshot_trace_session {
                internal.push(format!(
                    "{}{}",
                    tuojian_core::longshot_trace::TRACE_SESSION_ARG_PREFIX,
                    session
                ));
            }
            capture(Action::Long, &output, &internal)
        }
        Command::Record {
            fullscreen,
            audio,
            immediate,
            cancel,
            pause,
        } => {
            if pause {
                return match tuojian_core::record::toggle_pause_active() {
                    Ok(paused) => {
                        let msg = if paused {
                            "已暂停录屏"
                        } else {
                            "已继续录屏"
                        };
                        println!("{msg}");
                        tuojian_core::io::notify("拓笺 录屏", msg, "low");
                        Ok(0)
                    }
                    Err(err) => {
                        eprintln!("[tuojian] {err}");
                        tuojian_core::io::notify("拓笺 录屏", &err, "normal");
                        Ok(2)
                    }
                };
            }
            let mut internal = Vec::new();
            if cancel {
                internal.push("--cancel".to_string());
            } else {
                if fullscreen {
                    internal.push("--fullscreen".to_string());
                }
                if let Some(a) = audio {
                    internal.push("--audio".to_string());
                    internal.push(a);
                }
                if immediate {
                    internal.push("--immediate".to_string());
                }
            }
            capture(Action::Record, &OutputFlags::default(), &internal)
        }
        Command::PinLast => capture(Action::PinLast, &OutputFlags::default(), &[]),
        Command::Tray => handover(ui::TRAY_BINARY, &[]),
        Command::Panel => handover(ui::active_ui_binary(), &["panel".to_string()]),
        Command::Preview { path } => {
            let path = std::fs::canonicalize(path)?;
            handover(
                ui::active_ui_binary(),
                &[
                    "preview-file".to_string(),
                    path.to_string_lossy().into_owned(),
                ],
            )
        }
        Command::Recover { command } => handover(ui::UI_BINARY, &recovery_args(command)),
        Command::Status { json } => status(json),
        Command::Doctor { json } => Ok(doctor(json)),
        Command::Restart => Ok(restart()),
        Command::Logs { lines } => Ok(logs(lines)),
        Command::Shortcuts { command } => manage_shortcuts(command),
        Command::Daemon => Ok(tuojian_ipc::daemon::run()? as u8),
        Command::DebugCapture { output } => {
            let mut args = vec!["debug-capture".to_string()];
            args.extend(output.forwarded());
            handover(ui::active_ui_binary(), &args)
        }
        Command::PinFile { path, cleanup } => {
            let mut args = vec!["pin-file".to_string(), path];
            if cleanup {
                args.push("--cleanup".to_string());
            }
            handover(ui::active_ui_binary(), &args)
        }
        Command::TextFile {
            path,
            mode,
            cleanup,
        } => {
            let mut args = vec![
                "text-file".to_string(),
                path,
                "--mode".to_string(),
                mode.as_str().to_string(),
            ];
            if cleanup {
                args.push("--cleanup".to_string());
            }
            handover(ui::active_ui_binary(), &args)
        }
    }
}

/// Ask the daemon to run the action; run it here if there is no daemon.
///
/// Routing first is what gives `long` its toggle behaviour: the daemon owns the
/// running capture and signals it, which this process could not do on its own.
fn capture(action: Action, output: &OutputFlags, internal: &[String]) -> anyhow::Result<u8> {
    let mut forwarded = output.forwarded();
    forwarded.extend_from_slice(internal);
    if action == Action::Long && tuojian_core::longshot_trace::env_enabled() {
        tuojian_core::longshot_trace::ensure_trace_arg(&mut forwarded);
    }

    let bypassed = std::env::var(tuojian_ipc::protocol::BYPASS_ENV).as_deref() == Ok("1");
    if !bypassed {
        match client::route_action(action, &forwarded) {
            Routed::Accepted => return Ok(0),
            Routed::Rejected(message) => {
                eprintln!("[tuojian] {message}");
                tuojian_core::io::notify("tuojian", &message, "normal");
                return Ok(2);
            }
            Routed::Unavailable => {
                if action == Action::Record && internal.iter().any(|a| a == "--cancel") {
                    eprintln!("[tuojian] 未检测到运行中的录屏服务，无法取消当前录屏");
                    return Ok(2);
                }
                let (_, message) = service_fallback_notice(action);
                eprintln!("[tuojian] {message}");
                // Do not create a desktop notification before capture: both grim
                // and screencopy can record notification surfaces. A direct long
                // shot shows the limitation persistently in its safe panel; if no
                // panel can be shown, the UI fails before sampling instead.
            }
        }
    }

    if action == Action::Record && internal.iter().any(|a| a == "--cancel") {
        eprintln!("[tuojian] 未检测到运行中的录屏服务，无法取消当前录屏");
        return Ok(2);
    }

    let mut args = vec![action.as_str().to_string()];
    args.extend(forwarded);
    handover(ui::active_ui_binary(), &args)
}

fn service_fallback_notice(action: Action) -> (&'static str, &'static str) {
    match action {
        Action::Long => (
            "Tuojian 服务未启动",
            "已直接打开长截图；再次按快捷键无法完成，请使用控制面板的“完成”按钮",
        ),
        Action::Record => (
            "Tuojian 服务未启动",
            "已直接开始录屏（无控制笺）；控制服务未启动，请使用系统托盘或结束 gpu-screen-recorder 进程停止",
        ),
        Action::Region | Action::PinLast => (
            "Tuojian 服务未启动",
            "控制服务启动失败，已直接打开本次截图；建议稍后运行 tuojian doctor",
        ),
    }
}

/// `execv` into a GUI binary. Only returns on failure.
fn handover(program: &str, args: &[String]) -> anyhow::Result<u8> {
    match ui::exec(program, args)? {}
}

fn status(json: bool) -> anyhow::Result<u8> {
    let response = client::status();

    if json {
        let mut value = serde_json::to_value(&response)?;
        if response.action.as_deref() == Some("record")
            && let Some(paused) = tuojian_core::record::active_record_paused()
            && let Some(obj) = value.as_object_mut()
        {
            obj.insert("record_paused".into(), paused.into());
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(if response.is_running() {
            0
        } else {
            EXIT_NOT_RUNNING
        });
    }

    if !response.is_running() {
        println!("tuojian 服务未运行（执行截图时会自动启动）");
        return Ok(EXIT_NOT_RUNNING);
    }

    let pid = response
        .pid
        .map(|pid| pid.to_string())
        .unwrap_or_else(|| "?".to_string());
    let state = match response.state {
        Some(State::Busy) => match response.action.as_deref() {
            Some("region") => "正在区域截图",
            Some("long") => "正在长截图",
            Some("record") if tuojian_core::record::active_record_paused() == Some(true) => {
                "正在录屏（已暂停）"
            }
            Some("record") => "正在录屏",
            _ => "忙",
        },
        _ => "空闲",
    };
    println!("tuojian 服务已就绪 · PID {pid} · {state}");
    if let Some(event) = response.last_event.as_deref() {
        println!("最近活动：{event}");
    }
    Ok(0)
}

fn support(json: bool, output: Option<std::path::PathBuf>) -> anyhow::Result<u8> {
    let report = diagnostics::support_report();
    let mut body = serde_json::to_vec_pretty(&report)?;
    body.push(10); // trailing newline
    if let Some(path) = output {
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()?.join(path)
        };
        match tuojian_core::io::write_private_file_atomic(&path, &body) {
            Ok(()) => println!("脱敏支持报告已写入"),
            Err(error) if tuojian_core::io::committed_save_path(&error).is_some() => {
                eprintln!("支持报告已写入，但目录同步未确认；请核对后再分享");
                return Ok(1);
            }
            Err(error) => return Err(error.into()),
        }
    } else {
        if !json {
            println!("Tuojian 支持报告（默认脱敏，不含截图、识别正文或原始配置）");
        }
        print!("{}", String::from_utf8(body)?);
    }
    Ok(0)
}

fn doctor(json: bool) -> u8 {
    let report = diagnostics::run();

    if json {
        // Hand-rolled rather than deriving Serialize on the report: the JSON
        // shape is a CLI contract, and keeping it here makes that visible.
        let checks: Vec<serde_json::Value> = report
            .checks
            .iter()
            .map(|check| {
                serde_json::json!({
                    "id": check.id,
                    "title": check.title,
                    "status": check.level.as_str(),
                    "detail": check.detail,
                })
            })
            .collect();
        let summary = serde_json::json!({
            "healthy": report.healthy(),
            "errors": report.errors(),
            "warnings": report.warnings(),
            "checks": checks,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{}".to_string())
        );
        return if report.healthy() { 0 } else { 1 };
    }

    for check in &report.checks {
        println!("{} {}: {}", check.level.mark(), check.title, check.detail);
    }
    println!(
        "\n诊断完成：{} 个错误，{} 个提醒",
        report.errors(),
        report.warnings()
    );
    if report.healthy() { 0 } else { 1 }
}

fn restart() -> u8 {
    if client::restart_service() {
        println!("tuojian 服务已重新启动");
        0
    } else {
        eprintln!("tuojian 服务重启失败");
        1
    }
}

fn logs(lines: usize) -> u8 {
    let path = tuojian_core::paths::log_path();
    let text = tuojian_ipc::log::tail(&path, lines);
    if text.is_empty() {
        println!("暂无日志：{}", path.display());
    } else {
        print!("{text}");
        if !text.ends_with('\n') {
            println!();
        }
    }
    // Absence of logs is not an error: a fresh install has none.
    0
}

fn manage_shortcuts(command: Option<ShortcutsCommand>) -> anyhow::Result<u8> {
    let action = match command.unwrap_or(ShortcutsCommand::Status) {
        ShortcutsCommand::LegacyList => return Ok(list_shortcuts()),
        ShortcutsCommand::Install => return Ok(report_shortcuts(shortcuts::install(None))),
        ShortcutsCommand::Remove => return Ok(report_shortcuts(shortcuts::remove(None))),
        ShortcutsCommand::Run => return handover(ui::UI_BINARY, &["shortcuts-service".into()]),
        ShortcutsCommand::Autostart => {
            if !tuojian_core::autostart::login_enabled()? {
                return Ok(0);
            }
            return handover(ui::UI_BINARY, &["shortcuts-service".into()]);
        }
        ShortcutsCommand::List | ShortcutsCommand::Status => "status",
        ShortcutsCommand::Enable => "enable",
        ShortcutsCommand::Disable => "disable",
        ShortcutsCommand::Configure => "configure",
    };
    handover(ui::UI_BINARY, &["shortcuts-control".into(), action.into()])
}

fn list_shortcuts() -> u8 {
    if shortcuts::target() == tuojian_core::compositor::Compositor::Kde {
        println!("KDE Plasma 使用系统快捷键授权；请运行 tuojian shortcuts enable，或在设置页启用");
        return 0;
    }
    let root = shortcuts::config_dir();
    // Name the compositor we actually detected. Telling a niri user that their
    // shortcuts are missing is a bug report waiting to happen.
    println!(
        "{} 快捷键配置：{}",
        shortcuts::target().label(),
        root.display()
    );

    let bindings = shortcuts::discover(None);
    if bindings.is_empty() {
        println!("未发现 tuojian 快捷键；可执行 tuojian shortcuts install 写入默认配置");
        return 1;
    }

    for binding in bindings {
        println!(
            "{:12} → {:8} ({}:{})",
            binding.key,
            shortcuts::action_label(&binding.action),
            binding.path.display(),
            binding.line
        );
    }
    0
}

fn report_shortcuts(result: shortcuts::InstallResult) -> u8 {
    println!("{}", result.detail);

    for key in &result.conflicts {
        println!("冲突：{key}");
    }
    for key in &result.added {
        println!("已添加：{key}");
    }
    if let Some(target) = &result.target {
        println!("目标文件：{}", target.display());
    }
    // A read-only backend may return text for the user to paste manually.
    // Print it verbatim so no quoting or truncation survives the trip.
    if let Some(snippet) = &result.snippet {
        println!("\n把下面的内容加入你的配置：\n");
        println!("{snippet}");
    }

    match result.status {
        shortcuts::Status::Ok | shortcuts::Status::Installed | shortcuts::Status::Removed => 0,
        // Conflict and unavailable are user-fixable states, not crashes, but
        // they must not look like success to a script.
        shortcuts::Status::Conflict | shortcuts::Status::Unavailable | shortcuts::Status::Error => {
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_is_explicit_and_never_accepts_a_file_path() {
        for (args, expected) in [
            (vec!["tuojian", "recover"], vec!["recover-list"]),
            (vec!["tuojian", "recover", "list"], vec!["recover-list"]),
            (
                vec!["tuojian", "recover", "open", "request-123"],
                vec!["recover-image", "request-123"],
            ),
            (
                vec!["tuojian", "recover", "discard", "request-123"],
                vec!["recover-discard", "request-123"],
            ),
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            let Command::Recover { command } = cli.command else {
                panic!("wrong command")
            };
            assert_eq!(recovery_args(command), expected);
        }
        for id in ["", "../private.png", "/tmp/photo.png", "a/b", "..", "a b"] {
            assert!(Cli::try_parse_from(["tuojian", "recover", "discard", id]).is_err());
        }
    }

    #[test]
    fn the_panel_subcommand_is_reachable_from_the_cli() {
        let cli = Cli::try_parse_from(["tuojian", "panel"]).expect("panel parses");
        assert!(matches!(cli.command, Command::Panel));
    }

    #[test]
    fn longshot_service_fallback_explains_that_toggle_is_unavailable() {
        let (title, body) = service_fallback_notice(Action::Long);
        assert_eq!(title, "Tuojian 服务未启动");
        assert!(body.contains("再次按快捷键无法完成"));
        assert!(body.contains("完成"));
    }

    #[test]
    fn ordinary_capture_service_fallback_does_not_claim_total_failure() {
        let (_, body) = service_fallback_notice(Action::Region);
        assert!(body.contains("已直接打开"));
        assert!(!body.contains("再次按快捷键"));
    }

    #[test]
    fn hidden_longshot_trace_arguments_survive_full_cli_parsing() {
        let session = "00112233445566778899aabbccddeeff";
        let cli = Cli::try_parse_from([
            "tuojian",
            "long",
            "--longshot-trace",
            &format!("--longshot-trace-session={session}"),
        ])
        .expect("hidden trace args parse");
        match cli.command {
            Command::Long {
                longshot_trace,
                longshot_trace_session,
                ..
            } => {
                assert!(longshot_trace);
                assert_eq!(longshot_trace_session.as_deref(), Some(session));
            }
            _ => panic!("parsed the wrong command"),
        }
    }

    #[test]
    fn region_delay_last_region_and_pick_color_parse() {
        let cli = Cli::try_parse_from(["tuojian", "region", "--delay", "5", "--last-region"])
            .expect("region shortcut flags parse");
        match cli.command {
            Command::Region {
                delay, last_region, ..
            } => {
                assert_eq!(delay, 5);
                assert!(last_region);
            }
            _ => panic!("parsed the wrong command"),
        }
        assert!(Cli::try_parse_from(["tuojian", "region", "--delay", "61"]).is_err());
        let pick = Cli::try_parse_from(["tuojian", "pick-color"]).expect("pick-color parses");
        assert!(matches!(pick.command, Command::PickColor));
    }
}
