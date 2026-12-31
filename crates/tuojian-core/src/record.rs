//! Screen recording runner backed solely by `gpu-screen-recorder`.
//!
//! No software/secondary recorder fallback is used: if `gpu-screen-recorder` is
//! absent or exits during startup, an actionable error is returned directly.

use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{
    RECORD_AUDIO_BOTH, RECORD_AUDIO_MIC, RECORD_AUDIO_OFF, RECORD_AUDIO_SYSTEM, RecordConfig,
};
use crate::geom::Rect;
use crate::proc;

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

    fn gsr_arg(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::System => Some("default_output"),
            Self::Mic => Some("default_input"),
            Self::Both => Some("default_output|default_input"),
        }
    }
}

/// Normalize a logical region rectangle so width and height are even and >= 2
/// (required by YUV420 hardware encoders).
pub fn normalize_even_region(rect: Rect) -> Option<Rect> {
    let r = rect.normalized();
    let w = (r.w & !1).max(0);
    let h = (r.h & !1).max(0);
    (w >= 2 && h >= 2).then(|| Rect::new(r.x.max(0), r.y.max(0), w, h))
}

/// Build an output path such as `~/Videos/录屏/rec-20261231-194012-region.mp4`.
pub fn next_output_path(dir: &Path, target: RecordTarget, container: &str) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let ext = match container.trim() {
        "mkv" => "mkv",
        "webm" => "webm",
        _ => "mp4",
    };
    let base = dir.join(format!("rec-{stamp}-{}.{ext}", target.slug()));
    if !base.exists() {
        return base;
    }
    for idx in 2..=99 {
        let candidate = dir.join(format!("rec-{stamp}-{}-{idx}.{ext}", target.slug()));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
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

    if let Some(audio_arg) = audio.gsr_arg() {
        args.push("-a".into());
        args.push(audio_arg.into());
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
        let output_path = next_output_path(&dir, target, &cfg.container);
        let args = build_gsr_args(cfg, target, audio, &output_path)?;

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
                let detail = if msg.is_empty() {
                    format!("退出状态 {status}")
                } else {
                    msg
                };
                return Err(format!("录屏启动失败：{detail}"));
            }
            thread::sleep(Duration::from_millis(25));
        }

        Ok(Self {
            child,
            output_path,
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
                let msg = sanitize_stderr(&self.stderr_tail);
                Some(if msg.is_empty() {
                    format!("录屏进程意外退出（{status}）")
                } else {
                    format!("录屏中断：{msg}")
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
}
