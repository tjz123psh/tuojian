mod annotate_model;
mod annotate_render;
mod longshot;
mod panel;
mod paper_texture;
mod pin;
mod preview;
mod recording_capsule;
mod region;
mod result;
mod runtime;
mod theme;
mod widgets;
mod window_chrome;

use runtime::OutputFlags;
use std::path::PathBuf;
use std::sync::Arc;
use vellum_core::{Rect, Rgb8, io, platform, prefs};

enum LaunchMode {
    Panel(Option<String>),
    Region {
        image: Option<PathBuf>,
        select: Option<Rect>,
        tool: Option<annotate_model::Tool>,
        output: OutputFlags,
    },
    Long {
        image: Option<PathBuf>,
        select: Option<Rect>,
        output: OutputFlags,
    },
    Longshot {
        select: Option<Rect>,
        demo: Option<String>,
        expanded: bool,
        output: OutputFlags,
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
            let mut output = OutputFlags::default();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--image" => image = args.next().map(PathBuf::from),
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--tool" => tool = args.next().and_then(|s| annotate_model::Tool::from_cli(&s)),
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    _ => {}
                }
            }
            LaunchMode::Region {
                image,
                select,
                tool,
                output,
            }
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
            let mut demo = None;
            let mut expanded = false;
            let mut output = OutputFlags::default();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--select" => select = args.next().and_then(|s| parse_rect(&s)),
                    "--demo" => demo = Some(args.next().unwrap_or_else(|| "recording".into())),
                    "--expanded" => expanded = true,
                    "--no-save" => output.no_save = true,
                    "--no-copy" => output.no_copy = true,
                    _ => {}
                }
            }
            LaunchMode::Longshot {
                select,
                demo,
                expanded,
                output,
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
            eprintln!("[vellum-gpui] debug-capture 失败：{err}");
            return 1;
        }
    };
    let p = prefs::load();
    println!("captured {}x{}", img.width, img.height);
    if output.should_save(p.save) {
        match io::save_image(&img, "vellum-debug") {
            Ok(path) => println!("saved {}", path.display()),
            Err(err) => {
                eprintln!("[vellum-gpui] 保存失败：{err}");
                return 1;
            }
        }
    }
    if output.should_copy(p.copy) {
        if let Err(err) = io::copy_image(&img) {
            eprintln!("[vellum-gpui] 复制失败：{err}");
            return 1;
        }
        println!("copied to clipboard");
    }
    0
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-info-json")) {
        if std::env::args_os().count() != 2 {
            std::process::exit(2);
        }
        println!("{}", vellum_core::build_info::json());
        return;
    }
    runtime::recover_environment();
    runtime::install_sigusr1_handler();

    let mode = parse_args();
    if let LaunchMode::DebugCapture(output) = mode {
        std::process::exit(run_debug_capture(output));
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::apply_wusilan_theme(cx);

            match mode {
                LaunchMode::Panel(tab) => panel::open_panel_at(tab.as_deref(), cx),
                LaunchMode::Region {
                    image,
                    select,
                    tool,
                    output,
                } => region::open_region(image, select, tool, false, output, cx),
                LaunchMode::Long {
                    image,
                    select,
                    output,
                } => {
                    if let Some(rect) = select {
                        longshot::open_longshot(rect, output, None, cx);
                    } else {
                        region::open_region(image, None, None, true, output, cx);
                    }
                }
                LaunchMode::Longshot {
                    select,
                    demo,
                    expanded,
                    output,
                } => {
                    if let Some(mode) = demo {
                        longshot::open_longshot_demo(&mode, expanded, cx);
                    } else if let Some(rect) = select {
                        longshot::open_longshot(rect, output, None, cx);
                    } else {
                        region::open_region(None, None, None, true, output, cx);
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
                        io::notify("Vellum 钉图失败", &err, "normal");
                        runtime::set_exit_cancelled();
                        cx.quit();
                    }
                },
                LaunchMode::PinLast => match io::paste_image() {
                    Some(rgb) => pin::open_pin_image(Arc::new(rgb), cx),
                    None => {
                        io::notify("Vellum 钉图", "剪贴板中未找到可用图片", "normal");
                        runtime::set_exit_cancelled();
                        cx.quit();
                    }
                },
                LaunchMode::DebugCapture(_) => unreachable!(),
            }
        });

    std::process::exit(runtime::exit_code());
}
