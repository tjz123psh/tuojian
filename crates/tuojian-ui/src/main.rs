//! Minimal companion binary for XDG GlobalShortcuts (`shortcuts-service`,
//! `shortcuts-control`) and private image recovery (`recover-*`).
//!
//! All interactive screenshot, annotation, long-shot, preview, pin, OCR/translate
//! and settings UI lives in `tuojian-gpui`.

mod handoff;
mod portal_shortcuts;

use std::ffi::CString;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args_os()
        .skip(1)
        .any(|argument| argument == "--build-info-json")
    {
        println!("{}", tuojian_core::build_info::json());
        return ExitCode::SUCCESS;
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match dispatch(&args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("[tuojian-ui] error: {err}");
            1
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn dispatch(args: &[String]) -> anyhow::Result<i32> {
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!(
            "usage: tuojian-ui <shortcuts-service|shortcuts-control|recover-list|recover-image|recover-discard> [..]"
        );
        return Ok(1);
    };

    match action {
        "shortcuts-service" => portal_shortcuts::run_service(),
        "shortcuts-control" => {
            let sub = args.get(1).map(String::as_str).unwrap_or("status");
            let method = match sub {
                "enable" => "Enable",
                "disable" => "Disable",
                "configure" => "Configure",
                _ => "GetStatus",
            };
            let result = portal_shortcuts::control(method, method == "Enable")
                .map_err(anyhow::Error::msg)?;
            println!("{result}");
            Ok(0)
        }
        "recover-list" => {
            let ids = handoff::list()?;
            if ids.is_empty() {
                println!("没有待恢复图片");
            }
            for id in ids {
                println!("{id}\t已保留，可打开或明确丢弃");
            }
            Ok(0)
        }
        "recover-image" | "recover-discard" => {
            let id = args
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("missing recovery ID"))?;
            let asset = handoff::Asset::open(id)?;
            if action == "recover-discard" {
                asset.discard()?;
                println!("已丢弃恢复图片 {id}");
                Ok(0)
            } else {
                // Opening is not consent to delete: hand the image path to `tuojian-gpui`
                // while retaining the recovery asset until explicit discard.
                exec_gpui_preview(&asset.image_path())
            }
        }
        other => {
            anyhow::bail!("legacy GTK action `{other}` has been removed; use `tuojian-gpui`")
        }
    }
}

fn exec_gpui_preview(image_path: &std::path::Path) -> anyhow::Result<i32> {
    let gpui_bin = locate_sibling_gpui().ok_or_else(|| {
        anyhow::anyhow!("未找到同目录或 PATH 中的 tuojian-gpui，无法打开恢复图片")
    })?;
    let bin = CString::new(gpui_bin.as_os_str().as_encoded_bytes())?;
    let cmd = CString::new("preview-file")?;
    let path = CString::new(image_path.as_os_str().as_encoded_bytes())?;
    let argv = [bin.as_ptr(), cmd.as_ptr(), path.as_ptr(), std::ptr::null()];
    // SAFETY: `bin`, `cmd`, and `path` remain alive for the duration of `execv`.
    unsafe { libc::execv(bin.as_ptr(), argv.as_ptr()) };
    anyhow::bail!(
        "无法启动 {}：{}",
        gpui_bin.display(),
        std::io::Error::last_os_error()
    )
}

fn locate_sibling_gpui() -> Option<PathBuf> {
    let managed = tuojian_core::build_info::is_managed_location();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join("tuojian-gpui");
        if tuojian_core::proc::is_executable(&candidate)
            && (!managed
                || candidate
                    .canonicalize()
                    .ok()
                    .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                    == dir.canonicalize().ok())
        {
            return Some(candidate);
        }
    }
    if managed {
        None
    } else {
        tuojian_core::proc::which("tuojian-gpui")
    }
}
