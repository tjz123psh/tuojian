mod annotate_model;
mod annotate_render;
mod icons;
mod longshot;
mod overlay_dock;
mod panel;
mod paper_texture;
mod pin;
mod preview;
mod record;
mod recording_capsule;
mod region;
mod result;
mod runtime;
mod screencopy;
mod theme;
mod widgets;
mod window_chrome;

use runtime::OutputFlags;
use std::path::PathBuf;
use std::sync::Arc;
use tuojian_core::{Rect, Rgb8, io, platform, prefs};

enum LaunchMode {
    Panel(Option<String>),
    Region {
        image: Option<PathBuf>,
        select: Option<Rect>,
        tool: Option<annotate_model::Tool>,
        delay_secs: u32,
        last_region: bool,
        output: OutputFlags,
    },
    PickColor {
        image: Option<PathBuf>,
    },
    Long {
        image: Option<PathBuf>,
        select: Option<Rect>,
        output: OutputFlags,
    },
    Longshot {
        select: Option<Rect>,
        output: OutputFlags,
    },
    Record {
        fullscreen: bool,
        select: Option<Rect>,
        audio: Option<tuojian_core::record::AudioMode>,
    },
    Preview(Option<PathBuf>),
    ResultText(String),
    ResultImage {
        path: PathBuf,
        translate: bool,
    },
    PinPath(PathBuf),
    PinLast,
    DebugCapture(OutputFlags),
}

fn parse_rect(spec: &str) -> Option<Rect> {
    let parts: Vec<i32> = spec
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    (parts.len() == 4).then(|| Rect::new(parts[0], parts[1], parts[2], parts[3]))
}

fn parse_args() -> LaunchMode {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return LaunchMode::Panel(None);
    };
    match cmd.as_str() {
        "panel" => LaunchMode::Panel(args.next()),
        "region" => {
            let mut image = None;
            let mut select = None;
            let mut tool = None;
            let mut delay_secs = 0u32;
            let mut last_region = false;
            let mut output = OutputFlags::default();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--image" => image = args.next().map(PathBuf::from),
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--tool" => tool = args.next().and_then(|s| annotate_model::Tool::from_cli(&s)),
                    "--delay" => {
                        if let Some(secs) = args.next().and_then(|s| s.parse::<u32>().ok()) {
                            delay_secs = secs.min(60);
                        }
                    }
                    "--last-region" => last_region = true,
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    _ => {}
                }
            }
            LaunchMode::Region {
                image,
                select,
                tool,
                delay_secs,
                last_region,
                output,
            }
        }
        "pick-color" => {
            let mut image = None;
            while let Some(flag) = args.next() {
                if flag == "--image" {
                    image = args.next().map(PathBuf::from);
                }
            }
            LaunchMode::PickColor { image }
        }
        "long" => {
            let mut image = None;
            let mut select = None;
            let mut output = OutputFlags::default();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--image" => image = args.next().map(PathBuf::from),
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    // 守护进程透传的诊断参数：当前前端安全忽略，不阻断启动
                    "--longshot-trace" => {}
                    s if s.starts_with("--longshot-trace-session=") => {}
                    _ => {}
                }
            }
            LaunchMode::Long {
                image,
                select,
                output,
            }
        }
        "longshot" => {
            let mut select = None;
            let mut output = OutputFlags::default();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    _ => {}
                }
            }
            LaunchMode::Longshot { select, output }
        }
        "record" => {
            let mut fullscreen = false;
            let mut select = None;
            let mut audio = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--fullscreen" => fullscreen = true,
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--audio" => {
                        audio = args.next().and_then(|s| match s.as_str() {
                            "off" => Some(tuojian_core::record::AudioMode::Off),
                            "system" => Some(tuojian_core::record::AudioMode::System),
                            "mic" => Some(tuojian_core::record::AudioMode::Mic),
                            "both" => Some(tuojian_core::record::AudioMode::Both),
                            _ => None,
                        });
                    }
                    "--cancel" => {
                        eprintln!(
                            "[tuojian-gpui] 未检测到运行中的录屏会话，无法通过 --cancel 启动新录屏"
                        );
                        std::process::exit(2);
                    }
                    // 兼容旧参数：当前已默认无控制笺立即开录
                    "--immediate" => {}
                    _ => {}
                }
            }
            LaunchMode::Record {
                fullscreen,
                select,
                audio,
            }
        }
        "preview" | "preview-file" => LaunchMode::Preview(args.next().map(PathBuf::from)),
        "result" => {
            let Some(flag) = args.next() else {
                return LaunchMode::ResultText(String::new());
            };
            match flag.as_str() {
                "--text" => LaunchMode::ResultText(args.collect::<Vec<_>>().join(" ")),
                "--image" => match args.next() {
                    Some(p) => LaunchMode::ResultImage {
                        path: PathBuf::from(p),
                        translate: false,
                    },
                    None => LaunchMode::ResultText(String::new()),
                },
                other => LaunchMode::ResultText(other.to_string()),
            }
        }
        "text-file" => {
            let Some(path) = args.next() else {
                return LaunchMode::ResultText(String::new());
            };
            let mut translate = false;
            while let Some(flag) = args.next() {
                if flag == "--mode"
                    && let Some(mode) = args.next()
                {
                    translate = mode == "translate";
                }
                // `--cleanup` 安全忽略，绝不删除任意用户文件
            }
            LaunchMode::ResultImage {
                path: PathBuf::from(path),
                translate,
            }
        }
        "pin" | "pin-file" => match args.next() {
            // `--cleanup` 安全忽略，绝不删除任意用户文件
            Some(p) => LaunchMode::PinPath(PathBuf::from(p)),
            None => LaunchMode::PinLast,
        },
        "pin-last" => LaunchMode::PinLast,
        "debug-capture" => {
            let mut output = OutputFlags::default();
            for flag in args {
                match flag.as_str() {
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    _ => {}
                }
            }
            LaunchMode::DebugCapture(output)
        }
        _ => LaunchMode::Panel(None),
    }
}

fn run_debug_capture(output: OutputFlags) -> i32 {
    let img = match platform::active_capture_backend().capture_full() {
        Ok(rgb) => rgb,
        Err(err) => {
            eprintln!("[tuojian-gpui] debug-capture 失败：{err}");
            return 1;
        }
    };
    let p = prefs::load();
    println!("captured {}x{}", img.width, img.height);
    if output.should_save(p.save) {
        match io::save_image(&img, "tuojian-debug") {
            Ok(path) => println!("saved {}", path.display()),
            Err(err) => {
                eprintln!("[tuojian-gpui] 保存失败：{err}");
                return 1;
            }
        }
    }
    if output.should_copy(p.copy) {
        if let Err(err) = io::copy_image(&img) {
            eprintln!("[tuojian-gpui] 复制失败：{err}");
            return 1;
        }
        println!("copied to clipboard");
    }
    0
}

/// 根据显卡运行时电源状态挑选活跃非休眠 ICD，避免双显卡下 `wgpu` 枚举唤醒 D3cold 独显（~1.9s）。
fn pick_active_icd_path<'a>(
    gpus: &[(&str, &str)],
    available_icds: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let has_suspended_nvidia = gpus
        .iter()
        .any(|(vendor, status)| *vendor == "0x10de" && *status == "suspended");
    if !has_suspended_nvidia {
        return None;
    }
    for (vendor, status) in gpus {
        if *status != "active" {
            continue;
        }
        let candidate = match *vendor {
            "0x1002" => "/usr/share/vulkan/icd.d/radeon_icd.json",
            "0x8086" => "/usr/share/vulkan/icd.d/intel_icd.json",
            _ => continue,
        };
        if available_icds(candidate) {
            return Some(candidate);
        }
    }
    None
}

fn prefer_active_vulkan_icd() {
    if std::env::var_os("VK_DRIVER_FILES").is_some()
        || std::env::var_os("VK_LOADER_DRIVERS_SELECT").is_some()
        || std::env::var_os("VK_ICD_FILENAMES").is_some()
    {
        return;
    }
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return;
    };
    let mut gpus = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let Ok(vendor) = std::fs::read_to_string(dev.join("vendor")) else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(dev.join("power/runtime_status")) else {
            continue;
        };
        gpus.push((vendor.trim().to_string(), status.trim().to_string()));
    }
    let borrowed: Vec<(&str, &str)> = gpus.iter().map(|(v, s)| (v.as_str(), s.as_str())).collect();
    if let Some(icd) = pick_active_icd_path(&borrowed, |p| std::path::Path::new(p).exists()) {
        // SAFETY: 此时为单线程启动阶段，尚未启动 GPU/Wayland 或任何后台线程。
        unsafe { std::env::set_var("VK_DRIVER_FILES", icd) };
    }
}

fn run_last_region_capture(output: OutputFlags) -> Result<Option<Arc<Rgb8>>, i32> {
    let Some(rect) = prefs::load_last_region() else {
        let msg = "尚无上次选区记录，请先完成一次区域截图";
        eprintln!("[tuojian-gpui] {msg}");
        io::notify("拓笺 重复上次选区", msg, "normal");
        return Err(2);
    };
    let crop = match platform::active_capture_backend().capture_region(rect) {
        Ok(rgb) => rgb,
        Err(err) => {
            let msg = format!("按上次选区截图失败：{err}");
            eprintln!("[tuojian-gpui] {msg}");
            io::notify("拓笺 截图失败", &msg, "normal");
            return Err(1);
        }
    };
    let p = prefs::load();
    let do_save = output.should_save(p.save);
    let do_copy = output.should_copy(p.copy);
    let mut msgs = Vec::new();
    if do_save {
        match io::save_image(&crop, "tuojian") {
            Ok(path) => {
                if let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) {
                    msgs.push(format!("已保存 {name}"));
                }
            }
            Err(err) => {
                let msg = format!("保存失败：{err}");
                eprintln!("[tuojian-gpui] {msg}");
                io::notify("拓笺 截图失败", &msg, "normal");
                return Err(1);
            }
        }
    }
    if do_copy {
        match io::copy_image(&crop) {
            Ok(()) => msgs.push("已复制".into()),
            Err(err) => {
                let msg = format!("复制失败：{err}");
                eprintln!("[tuojian-gpui] {msg}");
                io::notify("拓笺 截图失败", &msg, "normal");
                return Err(1);
            }
        }
    }
    if p.always_preview || (!do_save && !do_copy) {
        Ok(Some(Arc::new(crop)))
    } else {
        if !msgs.is_empty() {
            io::notify("拓笺 截图完成", &msgs.join(" · "), "low");
        }
        Ok(None)
    }
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-info-json")) {
        if std::env::args_os().count() != 2 {
            std::process::exit(2);
        }
        println!("{}", tuojian_core::build_info::json());
        return;
    }
    runtime::claim_lifecycle_sender();
    runtime::recover_environment();
    runtime::install_sigusr1_handler();
    prefer_active_vulkan_icd();

    let mode = parse_args();
    if let LaunchMode::DebugCapture(output) = mode {
        std::process::exit(run_debug_capture(output));
    }
    if let LaunchMode::Region { delay_secs, .. } = &mode
        && *delay_secs > 0
    {
        std::thread::sleep(std::time::Duration::from_secs(u64::from(*delay_secs)));
    }
    let last_region_preview = if let LaunchMode::Region {
        last_region: true,
        output,
        ..
    } = &mode
    {
        match run_last_region_capture(*output) {
            Ok(None) => std::process::exit(0),
            Ok(Some(img)) => Some(img),
            Err(code) => std::process::exit(code),
        }
    } else {
        None
    };
    if let LaunchMode::Record {
        fullscreen: true,
        audio,
        ..
    } = &mode
    {
        std::process::exit(record::run_headless_record(
            tuojian_core::record::RecordTarget::Fullscreen,
            *audio,
        ));
    }

    // 在 GPUI/Vulkan 初始化前并行抓取屏幕底图，避免串行等待 grim 完成。
    let prefetched_frame = match &mode {
        LaunchMode::Region {
            image: None,
            last_region: false,
            ..
        }
        | LaunchMode::PickColor { image: None }
        | LaunchMode::Long {
            image: None,
            select: None,
            ..
        }
        | LaunchMode::Longshot { select: None, .. }
        | LaunchMode::Record {
            fullscreen: false,
            select: None,
            ..
        } => {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let res = platform::active_capture_backend()
                    .capture_full()
                    .map_err(|err| err.to_string());
                let _ = tx.send(res);
            });
            Some(rx)
        }
        _ => None,
    };

    gpui_kit::application()
        .with_assets(icons::TuojianAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::apply_wusilan_theme(cx);

            match mode {
                LaunchMode::Panel(tab) => panel::open_panel_at(tab.as_deref(), cx),
                LaunchMode::Region {
                    image,
                    select,
                    tool,
                    last_region,
                    output,
                    ..
                } => {
                    if last_region {
                        if let Some(crop) = last_region_preview {
                            preview::open_preview_image_with_notice(
                                crop,
                                "上次选区".into(),
                                None,
                                None,
                                cx,
                            );
                        } else {
                            cx.quit();
                        }
                    } else if let Some(rx) = prefetched_frame {
                        region::open_region_prefetched(
                            rx,
                            select,
                            tool,
                            region::PickMode::Capture,
                            output,
                            cx,
                        );
                    } else {
                        region::open_region(
                            image,
                            select,
                            tool,
                            region::PickMode::Capture,
                            output,
                            cx,
                        );
                    }
                }
                LaunchMode::PickColor { image } => match prefetched_frame {
                    Some(rx) => region::open_region_prefetched(
                        rx,
                        None,
                        Some(annotate_model::Tool::Eyedropper),
                        region::PickMode::PickColor,
                        OutputFlags::default(),
                        cx,
                    ),
                    None => region::open_region(
                        image,
                        None,
                        Some(annotate_model::Tool::Eyedropper),
                        region::PickMode::PickColor,
                        OutputFlags::default(),
                        cx,
                    ),
                },
                LaunchMode::Long {
                    image,
                    select,
                    output,
                } => {
                    if let Some(rect) = select {
                        longshot::open_longshot(rect, None, output, None, cx);
                    } else if let Some(rx) = prefetched_frame {
                        region::open_region_prefetched(
                            rx,
                            None,
                            None,
                            region::PickMode::Longshot,
                            output,
                            cx,
                        );
                    } else {
                        region::open_region(
                            image,
                            None,
                            None,
                            region::PickMode::Longshot,
                            output,
                            cx,
                        );
                    }
                }
                LaunchMode::Longshot { select, output } => {
                    if let Some(rect) = select {
                        longshot::open_longshot(rect, None, output, None, cx);
                    } else if let Some(rx) = prefetched_frame {
                        region::open_region_prefetched(
                            rx,
                            None,
                            None,
                            region::PickMode::Longshot,
                            output,
                            cx,
                        );
                    } else {
                        region::open_region(
                            None,
                            None,
                            None,
                            region::PickMode::Longshot,
                            output,
                            cx,
                        );
                    }
                }
                LaunchMode::Record {
                    fullscreen,
                    select,
                    audio,
                    ..
                } => {
                    if fullscreen {
                        record::open_record(
                            tuojian_core::record::RecordTarget::Fullscreen,
                            None,
                            audio,
                            false,
                            cx,
                        );
                    } else if let Some(rect) = select {
                        record::open_record(
                            tuojian_core::record::RecordTarget::Region(rect),
                            None,
                            audio,
                            false,
                            cx,
                        );
                    } else if let Some(rx) = prefetched_frame {
                        region::open_region_prefetched(
                            rx,
                            None,
                            None,
                            region::PickMode::Record { audio },
                            OutputFlags::default(),
                            cx,
                        );
                    } else {
                        region::open_region(
                            None,
                            None,
                            None,
                            region::PickMode::Record { audio },
                            OutputFlags::default(),
                            cx,
                        );
                    }
                }
                LaunchMode::Preview(Some(path)) => preview::open_preview_path(path, cx),
                LaunchMode::Preview(None) => preview::open_preview_empty(cx),
                LaunchMode::ResultText(text) => result::open_result_with_text(text, None, cx),
                LaunchMode::ResultImage { path, translate } => match Rgb8::load(&path) {
                    Ok(rgb) if translate => {
                        result::open_result_for_image_translate(Arc::new(rgb), cx)
                    }
                    Ok(rgb) => result::open_result_for_image(Arc::new(rgb), cx),
                    Err(err) => result::open_result_with_text(
                        String::new(),
                        Some(format!("打开图片失败：{err}")),
                        cx,
                    ),
                },
                LaunchMode::PinPath(path) => match Rgb8::load(&path) {
                    Ok(rgb) => pin::open_pin_image(Arc::new(rgb), cx),
                    Err(err) => {
                        io::notify("拓笺 钉图失败", &err, "normal");
                        runtime::set_exit_cancelled();
                        cx.quit();
                    }
                },
                LaunchMode::PinLast => match io::paste_image() {
                    Some(rgb) => pin::open_pin_image(Arc::new(rgb), cx),
                    None => {
                        io::notify("拓笺 钉图", "剪贴板中未找到可用图片", "normal");
                        runtime::set_exit_cancelled();
                        cx.quit();
                    }
                },
                LaunchMode::DebugCapture(_) => unreachable!(),
            }
        });

    std::process::exit(runtime::exit_code());
}

#[cfg(test)]
mod tests {
    use super::pick_active_icd_path;

    #[test]
    fn picks_active_igpu_only_when_nvidia_is_suspended() {
        let hybrid = [("0x10de", "suspended"), ("0x1002", "active")];
        assert_eq!(
            pick_active_icd_path(&hybrid, |p| p.ends_with("radeon_icd.json")),
            Some("/usr/share/vulkan/icd.d/radeon_icd.json")
        );

        let intel_hybrid = [("0x10de", "suspended"), ("0x8086", "active")];
        assert_eq!(
            pick_active_icd_path(&intel_hybrid, |p| p.ends_with("intel_icd.json")),
            Some("/usr/share/vulkan/icd.d/intel_icd.json")
        );

        let awake = [("0x10de", "active"), ("0x1002", "active")];
        assert_eq!(pick_active_icd_path(&awake, |_| true), None);

        let single = [("0x1002", "active")];
        assert_eq!(pick_active_icd_path(&single, |_| true), None);
    }
}
