//! Screen recording runner backed solely by `gpu-screen-recorder`.
//!
//! No software/secondary recorder fallback is used: if `gpu-screen-recorder` is
//! absent or exits during startup, an actionable error is returned directly.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{
    DEFAULT_RECORD_FILENAME_TEMPLATE, RECORD_AUDIO_BOTH, RECORD_AUDIO_MIC, RECORD_AUDIO_OFF,
    RECORD_AUDIO_SYSTEM, RecordConfig, validate_audio_device_id, validate_codec_container,
};
use crate::geom::Rect;
use crate::{io, paths, prefs, proc};

const BINARY: &str = "gpu-screen-recorder";
const STDERR_CAP: usize = 8 * 1024;
const STARTUP_WAIT: Duration = Duration::from_millis(350);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const TERM_STOP_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordTarget {
    Fullscreen,
    Region(Rect),
}

impl RecordTarget {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Fullscreen => "fullscreen",
            Self::Region(_) => "region",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMode {
    Off,
    System,
    Mic,
    Both,
}

impl AudioMode {
    pub fn from_config(value: &str) -> Self {
        match value.trim() {
            RECORD_AUDIO_OFF => Self::Off,
            RECORD_AUDIO_MIC => Self::Mic,
            RECORD_AUDIO_BOTH => Self::Both,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => RECORD_AUDIO_OFF,
            Self::System => RECORD_AUDIO_SYSTEM,
            Self::Mic => RECORD_AUDIO_MIC,
            Self::Both => RECORD_AUDIO_BOTH,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "静音",
            Self::System => "系统音",
            Self::Mic => "麦克风",
            Self::Both => "双音轨",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Both,
            Self::Both => Self::Mic,
            Self::Mic => Self::Off,
            Self::Off => Self::System,
        }
    }

    fn gsr_arg_with_devices(
        self,
        output_dev: &str,
        input_dev: &str,
    ) -> Result<Option<String>, String> {
        let out_trim = output_dev.trim();
        let in_trim = input_dev.trim();
        validate_audio_device_id(out_trim)?;
        validate_audio_device_id(in_trim)?;
        let out_id = if out_trim.is_empty() {
            "default_output"
        } else {
            out_trim
        };
        let in_id = if in_trim.is_empty() {
            "default_input"
        } else {
            in_trim
        };
        Ok(match self {
            Self::Off => None,
            Self::System => Some(out_id.to_string()),
            Self::Mic => Some(in_id.to_string()),
            Self::Both => Some(format!("{out_id}|{in_id}")),
        })
    }
}

/// Audio device entry reported by `gpu-screen-recorder --list-audio-devices`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub label: String,
}

/// Parse lines of `id|Human label` from `gpu-screen-recorder --list-audio-devices`.
pub fn parse_audio_devices(stdout: &str) -> Vec<AudioDevice> {
    stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (id, label) = trimmed.split_once('|')?;
            let id = id.trim();
            let label = label.trim();
            if id.is_empty() || id.contains('|') {
                return None;
            }
            Some(AudioDevice {
                id: id.to_string(),
                label: if label.is_empty() {
                    id.to_string()
                } else {
                    label.to_string()
                },
            })
        })
        .collect()
}

/// List available audio devices through `gpu-screen-recorder --list-audio-devices`.
pub fn list_audio_devices() -> Vec<AudioDevice> {
    let Some(bin) = proc::which(BINARY) else {
        return Vec::new();
    };
    let Some(out) = proc::run(&bin, &["--list-audio-devices"], Duration::from_secs(3)) else {
        return Vec::new();
    };
    if !out.success {
        return Vec::new();
    }
    parse_audio_devices(&out.stdout)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RecordStateFile {
    pid: u32,
    ipc_socket: PathBuf,
    paused: bool,
}

fn read_record_state(path: &Path) -> Option<RecordStateFile> {
    let text = fs::read_to_string(path).ok()?;
    let state: RecordStateFile = serde_json::from_str(&text).ok()?;
    state.ipc_socket.exists().then_some(state)
}

fn write_record_state(path: &Path, state: &RecordStateFile) -> std::io::Result<()> {
    let text = serde_json::to_string(state).map_err(std::io::Error::other)?;
    io::write_private_file_atomic(path, format!("{text}\n").as_bytes())
}

fn remove_owned_record_state(pid: u32) {
    let path = paths::record_state_path();
    if let Ok(text) = fs::read_to_string(&path)
        && let Ok(state) = serde_json::from_str::<RecordStateFile>(&text)
        && state.pid == pid
    {
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&state.ipc_socket);
    }
}

/// Return whether an active recording is currently paused (`None` when no IPC session is live).
pub fn active_record_paused() -> Option<bool> {
    read_record_state(&paths::record_state_path()).map(|s| s.paused)
}

fn send_set_paused(socket_path: &Path, paused: bool) -> Result<(), String> {
    let mut stream =
        UnixStream::connect(socket_path).map_err(|err| format!("无法连接录屏控制通道：{err}"))?;
    let timeout = Some(Duration::from_millis(1500));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let req = serde_json::json!({
        "id": 1,
        "name": "set-paused",
        "data": paused,
    });
    stream
        .write_all(format!("{req}\n").as_bytes())
        .map_err(|err| format!("发送暂停指令失败：{err}"))?;
    let _ = stream.flush();
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    let n = reader
        .read_line(&mut line)
        .map_err(|err| format!("读取录屏控制响应失败：{err}"))?;
    if n == 0 {
        return Err("录屏控制通道未返回响应".into());
    }
    let reply: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|err| format!("录屏控制响应无效：{err}"))?;
    if reply.get("result").and_then(serde_json::Value::as_str) == Some("error") {
        let msg = reply
            .get("data")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("编码器拒绝操作");
        return Err(msg.to_string());
    }
    Ok(())
}

/// Toggle pause/resume for the active recording via `gpu-screen-recorder -ipc`.
/// Returns `Ok(true)` if now paused, `Ok(false)` if resumed.
pub fn toggle_pause_active() -> Result<bool, String> {
    toggle_pause_at(&paths::record_state_path())
}

fn toggle_pause_at(state_path: &Path) -> Result<bool, String> {
    let mut state = read_record_state(state_path)
        .ok_or_else(|| "当前没有支持暂停/继续的运行中录屏".to_string())?;
    let next_paused = !state.paused;
    send_set_paused(&state.ipc_socket, next_paused)?;
    state.paused = next_paused;
    let _ = write_record_state(state_path, &state);
    Ok(next_paused)
}

/// Normalize a logical region rectangle so width and height are even and >= 2
/// (required by YUV420 hardware encoders).
pub fn normalize_even_region(rect: Rect) -> Option<Rect> {
    let r = rect.normalized();
    let w = (r.w & !1).max(0);
    let h = (r.h & !1).max(0);
    (w >= 2 && h >= 2).then(|| Rect::new(r.x.max(0), r.y.max(0), w, h))
}

fn container_ext(container: &str) -> &'static str {
    match container.trim() {
        "mkv" => "mkv",
        "webm" => "webm",
        _ => "mp4",
    }
}

/// Preview an example recording filename (with extension) using the current local time.
pub fn preview_filename_template(template: &str, container: &str) -> std::io::Result<String> {
    let stem = prefs::render_filename_template(template, "region", &chrono::Local::now())?;
    Ok(format!("{stem}.{}", container_ext(container)))
}

/// Build an output path using `template` (falling back to
/// [`DEFAULT_RECORD_FILENAME_TEMPLATE`] if an invalid template slipped into config).
pub fn next_output_path(
    dir: &Path,
    target: RecordTarget,
    container: &str,
    template: &str,
) -> PathBuf {
    let now = chrono::Local::now();
    let stem = prefs::render_filename_template(template.trim(), target.slug(), &now)
        .or_else(|_| {
            prefs::render_filename_template(DEFAULT_RECORD_FILENAME_TEMPLATE, target.slug(), &now)
        })
        .unwrap_or_else(|_| format!("rec-{}", target.slug()));
    let ext = container_ext(container);
    let base = dir.join(format!("{stem}.{ext}"));
    if !base.exists() {
        return base;
    }
    for idx in 2..=9999 {
        let candidate = dir.join(format!("{stem}-{idx}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let uniq = format!("{}-{}", now.timestamp_subsec_micros(), std::process::id());
    dir.join(format!("{stem}-{uniq}.{ext}"))
}

/// Pure argument builder for `gpu-screen-recorder`.
pub fn build_gsr_args(
    cfg: &RecordConfig,
    target: RecordTarget,
    audio: AudioMode,
    output: &Path,
) -> Result<Vec<String>, String> {
    let container = match cfg.container.as_str() {
        "mkv" => "mkv",
        "webm" => "webm",
        _ => "mp4",
    };
    let codec = match cfg.codec.as_str() {
        "hevc" => "hevc",
        "av1" => "av1",
        "vp9" => "vp9",
        _ => "h264",
    };
    validate_codec_container(codec, container)?;
    let quality = match cfg.quality.as_str() {
        "medium" | "high" | "very_high" | "ultra" => cfg.quality.as_str(),
        _ => "very_high",
    };
    let fps = cfg.fps.clamp(1, 240);
    let cursor = if cfg.cursor { "yes" } else { "no" };

    let mut args = vec![
        "-f".into(),
        fps.to_string(),
        "-c".into(),
        container.into(),
        "-k".into(),
        codec.into(),
        "-q".into(),
        quality.into(),
        "-bm".into(),
        "qp".into(),
        "-cursor".into(),
        cursor.into(),
        "-fallback-cpu-encoding".into(),
        "yes".into(),
    ];

    match target {
        RecordTarget::Fullscreen => {
            args.push("-w".into());
            args.push("screen".into());
        }
        RecordTarget::Region(rect) => {
            let r = normalize_even_region(rect)
                .ok_or_else(|| "录制区域尺寸过小（需至少 2×2 像素）".to_string())?;
            args.push("-w".into());
            args.push("region".into());
            args.push("-region".into());
            args.push(format!("{}x{}+{}+{}", r.w, r.h, r.x, r.y));
        }
    }

    if let Some(audio_arg) =
        audio.gsr_arg_with_devices(&cfg.audio_output_device, &cfg.audio_input_device)?
    {
        args.push("-a".into());
        args.push(audio_arg);
    }

    args.push("-o".into());
    args.push(output.to_string_lossy().into_owned());
    Ok(args)
}

pub fn available() -> bool {
    proc::which(BINARY).is_some()
}

pub struct RecordSession {
    child: Child,
    output_path: PathBuf,
    ipc_socket: PathBuf,
    owner_pid: u32,
    started_at: Instant,
    stderr_tail: Arc<Mutex<String>>,
    exited: bool,
}

impl RecordSession {
    pub fn start(
        cfg: &RecordConfig,
        target: RecordTarget,
        audio: AudioMode,
    ) -> Result<Self, String> {
        let bin = proc::which(BINARY)
            .ok_or_else(|| "未找到 gpu-screen-recorder，请先安装后重试".to_string())?;
        let dir = cfg.resolved_output_dir();
        fs::create_dir_all(&dir)
            .map_err(|err| format!("无法创建录屏目录 {}：{err}", dir.display()))?;
        let output_path = next_output_path(&dir, target, &cfg.container, &cfg.filename_template);
        let owner_pid = std::process::id();
        let ipc_socket = paths::record_ipc_socket_path(owner_pid);
        if let Some(parent) = ipc_socket.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::remove_file(&ipc_socket);
        let mut args = build_gsr_args(cfg, target, audio, &output_path)?;
        args.push("-ipc".into());
        args.push(ipc_socket.to_string_lossy().into_owned());

        let mut child = Command::new(bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|err| format!("无法启动 {BINARY}：{err}"))?;

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                loop {
                    match stderr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let chunk = String::from_utf8_lossy(&buf[..n]);
                            let mut s = tail.lock().unwrap_or_else(|e| e.into_inner());
                            s.push_str(&chunk);
                            if s.len() > STDERR_CAP {
                                let mut safe = s.len() - STDERR_CAP;
                                while safe < s.len() && !s.is_char_boundary(safe) {
                                    safe += 1;
                                }
                                s.drain(..safe);
                            }
                        }
                    }
                }
            });
        }

        // Wait briefly to catch immediate codec / permission / region failures.
        let deadline = Instant::now() + STARTUP_WAIT;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                let msg = sanitize_stderr(&stderr_tail);
                remove_partial_file(&output_path);
                let _ = fs::remove_file(&ipc_socket);
                let detail = if msg.is_empty() {
                    format!("退出状态 {status}")
                } else {
                    msg
                };
                return Err(format!("录屏启动失败：{detail}"));
            }
            thread::sleep(Duration::from_millis(25));
        }

        let _ = write_record_state(
            &paths::record_state_path(),
            &RecordStateFile {
                pid: owner_pid,
                ipc_socket: ipc_socket.clone(),
                paused: false,
            },
        );

        Ok(Self {
            child,
            output_path,
            ipc_socket,
            owner_pid,
            started_at: Instant::now(),
            stderr_tail,
            exited: false,
        })
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn file_size(&self) -> u64 {
        fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Non-blocking check for unexpected encoder exit.
    pub fn poll_exit(&mut self) -> Option<String> {
        if self.exited {
            return Some("录屏进程已结束".into());
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exited = true;
                remove_owned_record_state(self.owner_pid);
                let _ = fs::remove_file(&self.ipc_socket);
                let msg = sanitize_stderr(&self.stderr_tail);
                let tail_note = cleanup_abnormal_exit_file(&self.output_path);
                let base = if msg.is_empty() {
                    format!("录屏进程意外退出（{status}）")
                } else {
                    format!("录屏中断：{msg}")
                };
                Some(match tail_note {
                    Some(note) => format!("{base}；{note}"),
                    None => base,
                })
            }
            Ok(None) | Err(_) => None,
        }
    }

    /// Send `SIGINT` so `gpu-screen-recorder` flushes the container index cleanly.
    pub fn finish(mut self) -> Result<PathBuf, String> {
        if !self.exited {
            let pid = self.child.id() as libc::pid_t;
            // SAFETY: signal the exact child process we spawned.
            unsafe { libc::kill(pid, libc::SIGINT) };
            if !wait_exit(&mut self.child, GRACEFUL_STOP_TIMEOUT) {
                unsafe { libc::kill(pid, libc::SIGTERM) };
                if !wait_exit(&mut self.child, TERM_STOP_TIMEOUT) {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                }
            }
            self.exited = true;
        }
        remove_owned_record_state(self.owner_pid);
        let _ = fs::remove_file(&self.ipc_socket);
        if self.output_path.is_file() && self.file_size() > 0 {
            Ok(self.output_path.clone())
        } else {
            let msg = sanitize_stderr(&self.stderr_tail);
            Err(if msg.is_empty() {
                "录屏未生成有效视频文件".into()
            } else {
                format!("录屏结束但未生成文件：{msg}")
            })
        }
    }

    /// Stop the encoder and discard the partial recording created by this session.
    pub fn cancel(mut self) {
        if !self.exited {
            let pid = self.child.id() as libc::pid_t;
            // SAFETY: signal the exact child process we spawned.
            unsafe { libc::kill(pid, libc::SIGINT) };
            if !wait_exit(&mut self.child, Duration::from_secs(2)) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            self.exited = true;
        }
        remove_owned_record_state(self.owner_pid);
        let _ = fs::remove_file(&self.ipc_socket);
        remove_partial_file(&self.output_path);
    }
}

impl Drop for RecordSession {
    fn drop(&mut self) {
        if !self.exited {
            let pid = self.child.id() as libc::pid_t;
            // SAFETY: best-effort graceful shutdown so no orphan recorder remains.
            unsafe { libc::kill(pid, libc::SIGINT) };
            if !wait_exit(&mut self.child, Duration::from_secs(2)) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            self.exited = true;
        }
        remove_owned_record_state(self.owner_pid);
        let _ = fs::remove_file(&self.ipc_socket);
    }
}

fn wait_exit(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            _ => return false,
        }
    }
}

fn remove_partial_file(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_file()
        && !meta.file_type().is_symlink()
    {
        let _ = fs::remove_file(path);
    }
}

/// Remove empty or header-only (<64 KiB) partial output after an unexpected exit,
/// while preserving larger footage so long recordings are not silently discarded.
fn cleanup_abnormal_exit_file(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return None;
    }
    if meta.len() < 64 * 1024 {
        let _ = fs::remove_file(path);
        Some("已清理不完整的半成品文件".into())
    } else {
        Some(format!(
            "已保留部分录制文件（{}）：{}",
            format_bytes(meta.len()),
            path.display()
        ))
    }
}

fn sanitize_stderr(tail: &Arc<Mutex<String>>) -> String {
    let raw = tail.lock().unwrap_or_else(|e| e.into_inner()).clone();
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_region_rounds_down_and_rejects_tiny_rects() {
        assert_eq!(
            normalize_even_region(Rect::new(10, 20, 301, 203)),
            Some(Rect::new(10, 20, 300, 202))
        );
        assert_eq!(normalize_even_region(Rect::new(0, 0, 1, 100)), None);
        assert_eq!(
            normalize_even_region(Rect::new(-5, -3, 100, 80)),
            Some(Rect::new(0, 0, 100, 80))
        );
    }

    #[test]
    fn builds_expected_gsr_args_for_region_and_fullscreen() {
        let cfg = RecordConfig::default();
        let out = Path::new("/tmp/out.mp4");

        let full = build_gsr_args(&cfg, RecordTarget::Fullscreen, AudioMode::System, out).unwrap();
        assert!(full.windows(2).any(|w| w == ["-w", "screen"]));
        assert!(full.windows(2).any(|w| w == ["-a", "default_output"]));
        assert!(full.windows(2).any(|w| w == ["-f", "60"]));
        assert!(full.windows(2).any(|w| w == ["-k", "h264"]));
        assert!(full.windows(2).any(|w| w == ["-c", "mp4"]));

        let reg = build_gsr_args(
            &cfg,
            RecordTarget::Region(Rect::new(100, 120, 641, 481)),
            AudioMode::Both,
            out,
        )
        .unwrap();
        assert!(reg.windows(2).any(|w| w == ["-w", "region"]));
        assert!(reg.windows(2).any(|w| w == ["-region", "640x480+100+120"]));
        assert!(
            reg.windows(2)
                .any(|w| w == ["-a", "default_output|default_input"])
        );

        let mute = build_gsr_args(&cfg, RecordTarget::Fullscreen, AudioMode::Off, out).unwrap();
        assert!(!mute.iter().any(|a| a == "-a"));
    }

    #[test]
    fn audio_mode_cycles_cleanly() {
        assert_eq!(AudioMode::from_config("system"), AudioMode::System);
        assert_eq!(AudioMode::from_config("unknown"), AudioMode::System);
        assert_eq!(AudioMode::System.next(), AudioMode::Both);
        assert_eq!(AudioMode::Both.next(), AudioMode::Mic);
        assert_eq!(AudioMode::Mic.next(), AudioMode::Off);
        assert_eq!(AudioMode::Off.next(), AudioMode::System);
    }

    #[test]
    fn format_bytes_scales_units() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn next_output_path_applies_template_fallback_and_collision_suffix() {
        let dir = std::env::temp_dir().join(format!("tuojian-rec-tpl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = next_output_path(
            &dir,
            RecordTarget::Region(Rect::new(0, 0, 10, 10)),
            "mkv",
            "clip-{kind}",
        );
        assert_eq!(
            p1.file_name().and_then(|s| s.to_str()),
            Some("clip-region.mkv")
        );
        fs::write(&p1, b"").unwrap();

        let p2 = next_output_path(
            &dir,
            RecordTarget::Region(Rect::new(0, 0, 10, 10)),
            "mkv",
            "clip-{kind}",
        );
        assert_eq!(
            p2.file_name().and_then(|s| s.to_str()),
            Some("clip-region-2.mkv")
        );

        let fallback = next_output_path(&dir, RecordTarget::Fullscreen, "mp4", "../bad");
        let name = fallback.file_name().and_then(|s| s.to_str()).unwrap();
        assert!(name.starts_with("rec-") && name.ends_with("-fullscreen.mp4"));

        let preview = preview_filename_template("demo-{kind}", "webm").unwrap();
        assert_eq!(preview, "demo-region.webm");
        assert!(preview_filename_template("bad/path", "mp4").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn abnormal_exit_cleans_tiny_partial_and_keeps_large_file() {
        let dir = std::env::temp_dir().join(format!("tuojian-rec-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let tiny = dir.join("tiny.mp4");
        fs::write(&tiny, vec![0u8; 1024]).unwrap();
        let note_tiny = cleanup_abnormal_exit_file(&tiny).unwrap();
        assert!(!tiny.exists());
        assert!(note_tiny.contains("已清理"));

        let large = dir.join("large.mp4");
        fs::write(&large, vec![0u8; 70 * 1024]).unwrap();
        let note_large = cleanup_abnormal_exit_file(&large).unwrap();
        assert!(large.exists());
        assert!(note_large.contains("已保留"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_gsr_args_rejects_incompatible_webm_codec() {
        let cfg = RecordConfig {
            codec: "h264".into(),
            container: "webm".into(),
            ..RecordConfig::default()
        };
        assert!(
            build_gsr_args(
                &cfg,
                RecordTarget::Fullscreen,
                AudioMode::System,
                Path::new("/tmp/a.webm")
            )
            .is_err()
        );
    }

    #[test]
    fn audio_device_parsing_and_custom_args() {
        let sample = "\
default_output|Default output
alsa_input.usb|USB Mic
bad|extra|pipe
|empty_id
";
        let devices = parse_audio_devices(sample);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].id, "default_output");
        assert_eq!(devices[1].label, "USB Mic");

        let cfg = RecordConfig {
            audio_output_device: "sink.custom".into(),
            audio_input_device: "src.custom".into(),
            ..RecordConfig::default()
        };
        let args = build_gsr_args(
            &cfg,
            RecordTarget::Fullscreen,
            AudioMode::Both,
            Path::new("/tmp/a.mp4"),
        )
        .unwrap();
        let a_idx = args.iter().position(|s| s == "-a").unwrap();
        assert_eq!(args[a_idx + 1], "sink.custom|src.custom");

        let injected = RecordConfig {
            audio_output_device: "a|b".into(),
            ..RecordConfig::default()
        };
        assert!(
            build_gsr_args(
                &injected,
                RecordTarget::Fullscreen,
                AudioMode::System,
                Path::new("/tmp/a.mp4")
            )
            .is_err()
        );
    }

    #[test]
    fn toggle_pause_ipc_round_trips_over_unix_socket() {
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!("tuojian-rec-ipc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("mock-gsr.sock");
        let state_path = dir.join("record-state.json");

        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = thread::spawn(move || {
            for expected in [true, false] {
                let (mut conn, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&conn).read_line(&mut line).unwrap();
                let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(msg["name"], "set-paused");
                assert_eq!(msg["data"], expected);
                writeln!(conn, r#"{{"id":1,"result":"ok"}}"#).unwrap();
            }
        });

        write_record_state(
            &state_path,
            &RecordStateFile {
                pid: std::process::id(),
                ipc_socket: sock_path,
                paused: false,
            },
        )
        .unwrap();
        assert!(toggle_pause_at(&state_path).unwrap());
        assert!(read_record_state(&state_path).unwrap().paused);
        assert!(!toggle_pause_at(&state_path).unwrap());
        assert!(!read_record_state(&state_path).unwrap().paused);
        server.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
