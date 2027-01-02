//! 纯 Rust 单一真相源标注光栅化引擎（`tiny-skia 0.12` + `cosmic-text 0.19`）。
//!
//! 预览与最终保存/复制共用同一渲染路径，彻底杜绝“屏幕预览和导出 PNG 偏移不一致”，
//! 并确保实色遮挡以精确整数像素直接覆盖、马赛克/模糊只读取原始未标注底图。

use crate::annotate_model::{Annotation, hex_rgb};
use cosmic_text::{
    Attrs, Buffer, Color as CtColor, Family, FontSystem, Metrics, Shaping, SwashCache,
};
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::{
    BlendMode, Color, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};
use tuojian_core::{Rect, Rgb8};

struct TextEngine {
    fonts: FontSystem,
    cache: SwashCache,
}

fn text_engine() -> &'static Mutex<TextEngine> {
    static ENGINE: OnceLock<Mutex<TextEngine>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        Mutex::new(TextEngine {
            fonts: FontSystem::new(),
            cache: SwashCache::new(),
        })
    })
}

/// 从原始底图构建可增量叠加标注的 `tiny_skia::Pixmap`（RGBA 预乘）。
pub fn pixmap_from_base(base: &Rgb8) -> Pixmap {
    let w = base.width as u32;
    let h = base.height as u32;
    let mut pixmap = Pixmap::new(w, h).expect("valid screenshot dimensions");
    let dst = pixmap.data_mut();
    for y in 0..base.height {
        let srow = base.row(y);
        let drow = &mut dst[y * base.width * 4..(y + 1) * base.width * 4];
        for x in 0..base.width {
            let si = x * 3;
            let di = x * 4;
            drow[di] = srow[si];
            drow[di + 1] = srow[si + 1];
            drow[di + 2] = srow[si + 2];
            drow[di + 3] = 255;
        }
    }
    pixmap
}

/// 将单条标注增量绘制到已有 `Pixmap` 上（马赛克/模糊仍从原始未标注 `base` 采样）。
pub fn draw_annotation_onto(pixmap: &mut Pixmap, base: &Rgb8, item: &Annotation) {
    draw_annotation(pixmap, base, item);
}

/// 将 `Pixmap` 转为 GPUI BGRA `RenderImage`。
pub fn pixmap_to_gpui(pixmap: &Pixmap) -> Arc<RenderImage> {
    let w = pixmap.width();
    let h = pixmap.height();
    let src = pixmap.data();
    let mut bgra = vec![0u8; src.len()];
    for i in (0..src.len()).step_by(4) {
        bgra[i] = src[i + 2];
        bgra[i + 1] = src[i + 1];
        bgra[i + 2] = src[i];
        bgra[i + 3] = 255;
    }
    let img = RgbaImage::from_raw(w, h, bgra).expect("bgra buffer size matches");
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

/// 将 `tiny-skia` 画布切分为不超过 `max_tile_w × max_tile_h` 的预览纹理块。
pub fn pixmap_to_tiles(
    pixmap: &Pixmap,
    max_tile_w: usize,
    max_tile_h: usize,
) -> Vec<crate::paper_texture::ImageTile> {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let tw_cap = max_tile_w.max(1);
    let th_cap = max_tile_h.max(1);
    if w <= tw_cap && h <= th_cap {
        return vec![crate::paper_texture::ImageTile {
            x: 0,
            y: 0,
            w,
            h,
            tex: pixmap_to_gpui(pixmap),
        }];
    }
    let src = pixmap.data();
    let src_stride = w * 4;
    let mut tiles = Vec::new();
    let mut y = 0;
    while y < h {
        let th = (h - y).min(th_cap);
        let mut x = 0;
        while x < w {
            let tw = (w - x).min(tw_cap);
            let mut bgra = vec![0u8; tw * th * 4];
            let dst_stride = tw * 4;
            for row_i in 0..th {
                let srow = &src[(y + row_i) * src_stride + x * 4..][..dst_stride];
                let drow = &mut bgra[row_i * dst_stride..(row_i + 1) * dst_stride];
                for i in (0..dst_stride).step_by(4) {
                    drow[i] = srow[i + 2];
                    drow[i + 1] = srow[i + 1];
                    drow[i + 2] = srow[i];
                    drow[i + 3] = 255;
                }
            }
            let img = RgbaImage::from_raw(tw as u32, th as u32, bgra)
                .expect("bgra tile buffer size matches");
            tiles.push(crate::paper_texture::ImageTile {
                x,
                y,
                w: tw,
                h: th,
                tex: Arc::new(RenderImage::new(vec![Frame::new(img)])),
            });
            x += tw;
        }
        y += th;
    }
    tiles
}

/// 仅对马赛克/模糊草稿渲染脏矩形补丁纹理，避免拖拽时重建整张全屏纹理。
pub fn render_effect_patch(base: &Rgb8, item: &Annotation) -> Option<(Rect, Arc<RenderImage>)> {
    let (raw_rect, is_mosaic, param) = match item {
        Annotation::Mosaic { rect, block } => (*rect, true, (*block).max(4)),
        Annotation::Blur { rect, radius } => (*rect, false, (*radius).clamp(2, 24)),
        _ => return None,
    };
    let r = raw_rect
        .normalized()
        .clamp_to(base.width as i32, base.height as i32);
    if !r.valid() {
        return None;
    }
    let rw = r.w as usize;
    let rh = r.h as usize;
    let x0 = r.x as usize;
    let y0 = r.y as usize;
    let mut patch_base = Rgb8::new(rw, rh);
    for dy in 0..rh {
        let srow = base.row(y0 + dy);
        patch_base
            .row_mut(dy)
            .copy_from_slice(&srow[x0 * 3..(x0 + rw) * 3]);
    }
    let mut pixmap = pixmap_from_base(&patch_base);
    let local = Rect::new(0, 0, r.w, r.h);
    if is_mosaic {
        apply_mosaic(&mut pixmap, &patch_base, local, param);
    } else {
        apply_blur(&mut pixmap, &patch_base, local, param);
    }
    Some((r, pixmap_to_gpui(&pixmap)))
}

/// 渲染完整画面（底图 + 全部标注 + 可选进行中草稿）到 `tiny_skia::Pixmap`（RGBA 预乘）。
pub fn render_pixmap(base: &Rgb8, items: &[Annotation], draft: Option<&Annotation>) -> Pixmap {
    let mut pixmap = pixmap_from_base(base);

    for item in items.iter().chain(draft) {
        draw_annotation(&mut pixmap, base, item);
    }

    pixmap
}

/// 裁剪并导出为 `tuojian_core::Rgb8`（用于保存 PNG、复制剪贴板、OCR 与钉图）。
pub fn render_crop_to_rgb8(base: &Rgb8, crop: Rect, items: &[Annotation]) -> Rgb8 {
    let crop = crop
        .normalized()
        .clamp_to(base.width as i32, base.height as i32);
    let pixmap = render_pixmap(base, items, None);
    let src = pixmap.data();
    let cw = crop.w.max(0) as usize;
    let ch = crop.h.max(0) as usize;
    let mut out = Rgb8::new(cw, ch);
    for dy in 0..ch {
        let sy = crop.y as usize + dy;
        let drow = out.row_mut(dy);
        for dx in 0..cw {
            let sx = crop.x as usize + dx;
            let si = (sy * base.width + sx) * 4;
            let di = dx * 3;
            drow[di] = src[si];
            drow[di + 1] = src[si + 1];
            drow[di + 2] = src[si + 2];
        }
    }
    out
}

fn draw_annotation(pixmap: &mut Pixmap, base: &Rgb8, item: &Annotation) {
    match item {
        Annotation::Pen {
            points,
            color,
            width,
        } => {
            stroke_polyline(pixmap, points, *color, 255, *width);
        }
        Annotation::Highlighter {
            points,
            color,
            width,
        } => {
            stroke_polyline(pixmap, points, *color, 88, (*width * 3.4).max(12.0));
        }
        Annotation::Line {
            start,
            end,
            color,
            width,
        } => {
            stroke_polyline(pixmap, &[*start, *end], *color, 255, *width);
        }
        Annotation::Arrow {
            start,
            end,
            color,
            width,
        } => {
            draw_arrow(pixmap, *start, *end, *color, *width);
        }
        Annotation::Rect {
            rect,
            color,
            width,
            filled,
            rounded,
        } => {
            draw_rect(pixmap, *rect, *color, *width, *filled, *rounded);
        }
        Annotation::Ellipse {
            rect,
            color,
            width,
            filled,
        } => {
            draw_ellipse(pixmap, *rect, *color, *width, *filled);
        }
        Annotation::Step {
            center,
            number,
            color,
            radius,
        } => {
            draw_step_seal(pixmap, *center, *number, *color, *radius);
        }
        Annotation::Text {
            pos,
            text,
            color,
            font_size,
        } => {
            draw_text(pixmap, *pos, text, *color, *font_size);
        }
        // 隐私契约：实色遮挡直接覆写整数像素，绝对零抗锯齿泄露。
        Annotation::Opaque { rect, color } => {
            fill_opaque_exact(pixmap, *rect, *color);
        }
        // 隐私/还原契约：马赛克与模糊均从原始未标注底图采样，不读取已有笔迹。
        Annotation::Mosaic { rect, block } => {
            apply_mosaic(pixmap, base, *rect, (*block).max(4));
        }
        Annotation::Blur { rect, radius } => {
            apply_blur(pixmap, base, *rect, (*radius).clamp(2, 24));
        }
    }
}

fn solid_paint(color: u32, alpha: u8) -> Paint<'static> {
    let (r, g, b) = hex_rgb(color);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, alpha));
    paint.anti_alias = true;
    paint.blend_mode = BlendMode::SourceOver;
    paint
}

fn stroke_polyline(pixmap: &mut Pixmap, points: &[(f32, f32)], color: u32, alpha: u8, width: f32) {
    if points.is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].0, points[0].1);
    if points.len() == 1 {
        pb.line_to(points[0].0 + 0.01, points[0].1);
    } else {
        for &(x, y) in &points[1..] {
            pb.line_to(x, y);
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let stroke = Stroke {
        width: width.max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let paint = solid_paint(color, alpha);
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_arrow(pixmap: &mut Pixmap, start: (f32, f32), end: (f32, f32), color: u32, width: f32) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 2.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (width * 4.2).max(12.0).min(len * 0.65);
    let head_half_w = head_len * 0.42;

    let shaft_end = (end.0 - ux * head_len * 0.72, end.1 - uy * head_len * 0.72);
    stroke_polyline(pixmap, &[start, shaft_end], color, 255, width);

    let bx = end.0 - ux * head_len;
    let by = end.1 - uy * head_len;
    let px = -uy * head_half_w;
    let py = ux * head_half_w;

    let mut pb = PathBuilder::new();
    pb.move_to(end.0, end.1);
    pb.line_to(bx + px, by + py);
    pb.line_to(bx - px, by - py);
    pb.close();
    if let Some(head) = pb.finish() {
        let paint = solid_paint(color, 255);
        pixmap.fill_path(
            &head,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_rect(pixmap: &mut Pixmap, rect: Rect, color: u32, width: f32, filled: bool, rounded: bool) {
    let r = rect.normalized();
    if !r.valid() {
        return;
    }
    let x = r.x as f32;
    let y = r.y as f32;
    let w = r.w as f32;
    let h = r.h as f32;
    let path = if rounded {
        let rad = 10.0f32.min(w * 0.35).min(h * 0.35);
        rounded_rect_path(x, y, w, h, rad)
    } else {
        let mut pb = PathBuilder::new();
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();
        pb.finish()
    };
    let Some(path) = path else {
        return;
    };
    let paint = solid_paint(color, 255);
    if filled {
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    } else {
        let stroke = Stroke {
            width: width.max(1.0),
            line_join: LineJoin::Miter,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn draw_ellipse(pixmap: &mut Pixmap, rect: Rect, color: u32, width: f32, filled: bool) {
    let r = rect.normalized();
    if !r.valid() {
        return;
    }
    let rx = r.w as f32 * 0.5;
    let ry = r.h as f32 * 0.5;
    let cx = r.x as f32 + rx;
    let cy = r.y as f32 + ry;
    let Some(oval) = tiny_skia::Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry) else {
        return;
    };
    let Some(path) = PathBuilder::from_oval(oval) else {
        return;
    };
    let paint = solid_paint(color, 255);
    if filled {
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    } else {
        let stroke = Stroke {
            width: width.max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_step_seal(pixmap: &mut Pixmap, center: (f32, f32), number: u32, color: u32, radius: f32) {
    let r = radius.max(12.0);
    if let Some(outer) = PathBuilder::from_circle(center.0, center.1, r) {
        let fill = solid_paint(color, 255);
        pixmap.fill_path(
            &outer,
            &fill,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if let Some(inner) = PathBuilder::from_circle(center.0, center.1, (r - 2.5).max(8.0)) {
        let ring = solid_paint(0xFAF6EE, 150);
        let stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(&inner, &ring, &stroke, Transform::identity(), None);
    }
    let text = number.to_string();
    let fs = r * if text.len() >= 2 { 0.96 } else { 1.12 };
    let fg = if color == 0xFAF6EE || color == 0xE8B838 {
        0x231F1A
    } else {
        0xFAF6EE
    };
    draw_text_centered(pixmap, center, &text, fg, fs);
}

fn draw_text_centered(
    pixmap: &mut Pixmap,
    center: (f32, f32),
    text: &str,
    color: u32,
    font_size: f32,
) {
    if text.is_empty() {
        return;
    }
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let (cr, cg, cb) = hex_rgb(color);

    let mut engine = text_engine().lock().unwrap_or_else(|e| e.into_inner());
    let TextEngine { fonts, cache } = &mut *engine;
    let metrics = Metrics::new(font_size, font_size * 1.25);
    let mut buffer = Buffer::new(fonts, metrics);
    buffer.set_size(Some(200.0), Some(100.0));
    let attrs = Attrs::new().family(Family::Name("Noto Sans CJK SC"));
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);

    // 先收集字形实际墨迹像素与外接框，使单/双位数在印章圆环内严格居中
    let mut glyphs: Vec<(i32, i32, u32, u32, u8)> = Vec::new();
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    buffer.draw(
        fonts,
        cache,
        CtColor::rgba(cr, cg, cb, 255),
        |x, y, w, h, col| {
            let a = col.a();
            if a == 0 {
                return;
            }
            glyphs.push((x, y, w, h, a));
            if w > 0 && h > 0 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w as i32);
                max_y = max_y.max(y + h as i32);
            }
        },
    );
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    let ox = (center.0 - (min_x + max_x) as f32 * 0.5).round() as i32;
    let oy = (center.1 - (min_y + max_y) as f32 * 0.5).round() as i32;

    for (x, y, w, h, a) in glyphs {
        let alpha = a as f32 / 255.0;
        let sr = cr as f32;
        let sg = cg as f32;
        let sb = cb as f32;
        for dy in 0..h as i32 {
            let py = oy + y + dy;
            if py < 0 || py >= ph {
                continue;
            }
            for dx in 0..w as i32 {
                let px = ox + x + dx;
                if px < 0 || px >= pw {
                    continue;
                }
                let i = ((py * pw + px) * 4) as usize;
                data[i] = (data[i] as f32 * (1.0 - alpha) + sr * alpha).round() as u8;
                data[i + 1] = (data[i + 1] as f32 * (1.0 - alpha) + sg * alpha).round() as u8;
                data[i + 2] = (data[i + 2] as f32 * (1.0 - alpha) + sb * alpha).round() as u8;
                data[i + 3] = 255;
            }
        }
    }
}

fn draw_text(pixmap: &mut Pixmap, pos: (f32, f32), text: &str, color: u32, font_size: f32) {
    if text.is_empty() {
        return;
    }
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let (cr, cg, cb) = hex_rgb(color);
    let ox = pos.0.round() as i32;
    let oy = pos.1.round() as i32;

    let mut engine = text_engine().lock().unwrap_or_else(|e| e.into_inner());
    let TextEngine { fonts, cache } = &mut *engine;
    let metrics = Metrics::new(font_size, font_size * 1.25);
    let mut buffer = Buffer::new(fonts, metrics);
    buffer.set_size(Some((pw - ox).max(40) as f32), Some(ph as f32));
    let attrs = Attrs::new().family(Family::Name("Noto Sans CJK SC"));
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);

    buffer.draw(
        fonts,
        cache,
        CtColor::rgba(cr, cg, cb, 255),
        |x, y, w, h, col| {
            let a = col.a();
            if a == 0 {
                return;
            }
            let alpha = a as f32 / 255.0;
            let sr = col.r() as f32;
            let sg = col.g() as f32;
            let sb = col.b() as f32;
            for dy in 0..h as i32 {
                let py = oy + y + dy;
                if py < 0 || py >= ph {
                    continue;
                }
                for dx in 0..w as i32 {
                    let px = ox + x + dx;
                    if px < 0 || px >= pw {
                        continue;
                    }
                    let i = ((py * pw + px) * 4) as usize;
                    data[i] = (data[i] as f32 * (1.0 - alpha) + sr * alpha).round() as u8;
                    data[i + 1] = (data[i + 1] as f32 * (1.0 - alpha) + sg * alpha).round() as u8;
                    data[i + 2] = (data[i + 2] as f32 * (1.0 - alpha) + sb * alpha).round() as u8;
                    data[i + 3] = 255;
                }
            }
        },
    );
}

/// 精确整数像素实色遮挡：不做任何抗锯齿混合，覆盖范围内每个像素均被完全替换。
fn fill_opaque_exact(pixmap: &mut Pixmap, rect: Rect, color: u32) {
    let r = rect
        .normalized()
        .clamp_to(pixmap.width() as i32, pixmap.height() as i32);
    if !r.valid() {
        return;
    }
    let (cr, cg, cb) = hex_rgb(color);
    let stride = pixmap.width() as usize * 4;
    let data = pixmap.data_mut();
    for y in r.y as usize..r.y2() as usize {
        let row = &mut data[y * stride..(y + 1) * stride];
        for x in r.x as usize..r.x2() as usize {
            let i = x * 4;
            row[i] = cr;
            row[i + 1] = cg;
            row[i + 2] = cb;
            row[i + 3] = 255;
        }
    }
}

/// 从原始底图采样做块状马赛克（绝不读取已标注层）。
fn apply_mosaic(pixmap: &mut Pixmap, base: &Rgb8, rect: Rect, block: usize) {
    let r = rect
        .normalized()
        .clamp_to(base.width as i32, base.height as i32);
    if !r.valid() {
        return;
    }
    let stride = pixmap.width() as usize * 4;
    let data = pixmap.data_mut();
    let x0 = r.x as usize;
    let y0 = r.y as usize;
    let x1 = r.x2() as usize;
    let y1 = r.y2() as usize;

    let mut by = y0;
    while by < y1 {
        let bh_end = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bw_end = (bx + block).min(x1);
            let mut sum = [0u64; 3];
            let mut count = 0u64;
            for sy in by..bh_end {
                let srow = base.row(sy);
                for sx in bx..bw_end {
                    let si = sx * 3;
                    sum[0] += srow[si] as u64;
                    sum[1] += srow[si + 1] as u64;
                    sum[2] += srow[si + 2] as u64;
                    count += 1;
                }
            }
            let avg = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
            ];
            for sy in by..bh_end {
                let row = &mut data[sy * stride..(sy + 1) * stride];
                for sx in bx..bw_end {
                    let di = sx * 4;
                    row[di] = avg[0];
                    row[di + 1] = avg[1];
                    row[di + 2] = avg[2];
                    row[di + 3] = 255;
                }
            }
            bx = bw_end;
        }
        by = bh_end;
    }
}

/// 从原始底图采样做两遍可分离 `O(W×H)` 滑动窗口盒式模糊（绝不读取已标注层）。
fn apply_blur(pixmap: &mut Pixmap, base: &Rgb8, rect: Rect, radius: usize) {
    let r = rect
        .normalized()
        .clamp_to(base.width as i32, base.height as i32);
    if !r.valid() {
        return;
    }
    let rw = r.w as usize;
    let rh = r.h as usize;
    let x0 = r.x as usize;
    let y0 = r.y as usize;

    let mut buf = vec![0u8; rw * rh * 3];
    for dy in 0..rh {
        let srow = base.row(y0 + dy);
        let drow = &mut buf[dy * rw * 3..(dy + 1) * rw * 3];
        drow.copy_from_slice(&srow[x0 * 3..(x0 + rw) * 3]);
    }
    let mut tmp = vec![0u8; buf.len()];

    for _ in 0..2 {
        // 横向滑动窗口
        let init_x = (radius + 1).min(rw);
        for y in 0..rh {
            let row_off = y * rw * 3;
            let mut sum = [0u32; 3];
            for k in 0..init_x {
                let i = row_off + k * 3;
                sum[0] += buf[i] as u32;
                sum[1] += buf[i + 1] as u32;
                sum[2] += buf[i + 2] as u32;
            }
            for x in 0..rw {
                let lo = x.saturating_sub(radius);
                let hi = (x + radius + 1).min(rw);
                let cnt = (hi - lo) as u32;
                let di = row_off + x * 3;
                tmp[di] = (sum[0] / cnt) as u8;
                tmp[di + 1] = (sum[1] / cnt) as u8;
                tmp[di + 2] = (sum[2] / cnt) as u8;

                if x >= radius {
                    let si = row_off + lo * 3;
                    sum[0] -= buf[si] as u32;
                    sum[1] -= buf[si + 1] as u32;
                    sum[2] -= buf[si + 2] as u32;
                }
                let next_hi = x + radius + 1;
                if next_hi < rw {
                    let si = row_off + next_hi * 3;
                    sum[0] += buf[si] as u32;
                    sum[1] += buf[si + 1] as u32;
                    sum[2] += buf[si + 2] as u32;
                }
            }
        }
        // 纵向滑动窗口
        let init_y = (radius + 1).min(rh);
        for x in 0..rw {
            let mut sum = [0u32; 3];
            for k in 0..init_y {
                let i = (k * rw + x) * 3;
                sum[0] += tmp[i] as u32;
                sum[1] += tmp[i + 1] as u32;
                sum[2] += tmp[i + 2] as u32;
            }
            for y in 0..rh {
                let lo = y.saturating_sub(radius);
                let hi = (y + radius + 1).min(rh);
                let cnt = (hi - lo) as u32;
                let di = (y * rw + x) * 3;
                buf[di] = (sum[0] / cnt) as u8;
                buf[di + 1] = (sum[1] / cnt) as u8;
                buf[di + 2] = (sum[2] / cnt) as u8;

                if y >= radius {
                    let si = (lo * rw + x) * 3;
                    sum[0] -= tmp[si] as u32;
                    sum[1] -= tmp[si + 1] as u32;
                    sum[2] -= tmp[si + 2] as u32;
                }
                let next_hi = y + radius + 1;
                if next_hi < rh {
                    let si = (next_hi * rw + x) * 3;
                    sum[0] += tmp[si] as u32;
                    sum[1] += tmp[si + 1] as u32;
                    sum[2] += tmp[si + 2] as u32;
                }
            }
        }
    }

    let stride = pixmap.width() as usize * 4;
    let data = pixmap.data_mut();
    for dy in 0..rh {
        let row = &mut data[(y0 + dy) * stride..(y0 + dy + 1) * stride];
        for dx in 0..rw {
            let si = (dy * rw + dx) * 3;
            let di = (x0 + dx) * 4;
            row[di] = buf[si];
            row[di + 1] = buf[si + 1];
            row[di + 2] = buf[si + 2];
            row[di + 3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate_model::History;

    fn patterned_base(w: usize, h: usize) -> Rgb8 {
        let mut img = Rgb8::new(w, h);
        for y in 0..h {
            let row = img.row_mut(y);
            for x in 0..w {
                row[x * 3] = ((x * 7) % 256) as u8;
                row[x * 3 + 1] = ((y * 11) % 256) as u8;
                row[x * 3 + 2] = (((x ^ y) * 5) % 256) as u8;
            }
        }
        img
    }

    #[test]
    fn opaque_redaction_covers_every_pixel_without_leakage() {
        let base = patterned_base(64, 48);
        let cover = Rect::new(10, 8, 20, 15);
        let out = render_crop_to_rgb8(
            &base,
            Rect::new(0, 0, 64, 48),
            &[Annotation::Opaque {
                rect: cover,
                color: 0x112233,
            }],
        );
        for y in 0..48 {
            for x in 0..64 {
                let p = out.pixel(x, y);
                if cover.contains(x as f64, y as f64) {
                    assert_eq!(p, [0x11, 0x22, 0x33], "leak at ({x},{y})");
                } else {
                    assert_eq!(p, base.pixel(x, y), "unexpected bleed at ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn mosaic_and_blur_read_original_image_not_previous_strokes() {
        let mut base = Rgb8::new(64, 48);
        for y in 0..48 {
            let row = base.row_mut(y);
            for x in 0..64 {
                row[x * 3] = 200;
                row[x * 3 + 1] = 200;
                row[x * 3 + 2] = 200;
            }
        }
        let target = Rect::new(8, 8, 24, 24);
        let out_mosaic = render_crop_to_rgb8(
            &base,
            Rect::new(0, 0, 64, 48),
            &[
                Annotation::Opaque {
                    rect: target,
                    color: 0xFF0000,
                },
                Annotation::Mosaic {
                    rect: target,
                    block: 8,
                },
            ],
        );
        let out_blur = render_crop_to_rgb8(
            &base,
            Rect::new(0, 0, 64, 48),
            &[
                Annotation::Opaque {
                    rect: target,
                    color: 0x0000FF,
                },
                Annotation::Blur {
                    rect: target,
                    radius: 4,
                },
            ],
        );
        for y in 8..32 {
            for x in 8..32 {
                assert_eq!(out_mosaic.pixel(x, y), [200, 200, 200]);
                assert_eq!(out_blur.pixel(x, y), [200, 200, 200]);
            }
        }
    }

    #[test]
    fn arrow_short_drags_never_panic() {
        let base = patterned_base(64, 64);
        for len in [0.0f32, 0.5, 1.9, 2.0, 2.8, 5.0, 10.0, 18.4, 18.5, 40.0] {
            for width in [1.0f32, 3.0, 8.0, 24.0] {
                let pm = render_pixmap(
                    &base,
                    &[Annotation::Arrow {
                        start: (10.0, 10.0),
                        end: (10.0 + len, 10.0),
                        color: 0xB23526,
                        width,
                    }],
                    None,
                );
                assert_eq!((pm.width(), pm.height()), (64, 64));
            }
        }
    }

    #[test]
    fn crop_export_matches_full_canvas_coordinates() {
        let base = patterned_base(80, 60);
        let crop = Rect::new(20, 15, 30, 25);
        let cover = Rect::new(25, 20, 10, 10);
        let cropped = render_crop_to_rgb8(
            &base,
            crop,
            &[Annotation::Opaque {
                rect: cover,
                color: 0xB23526,
            }],
        );
        assert_eq!((cropped.width, cropped.height), (30, 25));
        assert_eq!(cropped.pixel(5, 5), [0xB2, 0x35, 0x26]);
        assert_eq!(cropped.pixel(4, 4), base.pixel(24, 19));
    }

    #[test]
    fn undo_redo_and_step_counter_contract() {
        let mut h = History::new();
        h.push(Annotation::Step {
            center: (10.0, 10.0),
            number: 1,
            color: 0xB23526,
            radius: 14.0,
        });
        assert_eq!(h.next_step, 2);
        h.push(Annotation::Step {
            center: (30.0, 30.0),
            number: 2,
            color: 0xB23526,
            radius: 14.0,
        });
        assert_eq!(h.next_step, 3);
        assert!(h.undo());
        assert_eq!(h.next_step, 2);
        assert!(h.can_redo());
        h.push(Annotation::Line {
            start: (0.0, 0.0),
            end: (10.0, 10.0),
            color: 0x231F1A,
            width: 3.0,
        });
        assert!(!h.can_redo());
    }

    #[test]
    fn showcase_renders_all_primitives_including_cjk_text() {
        let mut base = Rgb8::new(920, 420);
        for y in 0..420 {
            let row = base.row_mut(y);
            for x in 0..920 {
                let mut r = 247u8;
                let mut g = 242u8;
                let mut b = 232u8;
                if x % 40 == 0 || y % 40 == 0 {
                    r = 230;
                    g = 223;
                    b = 210;
                }
                if (640..880).contains(&x) && (220..360).contains(&y) {
                    if ((x / 8) + (y / 8)) % 2 == 0 {
                        r = 35;
                        g = 31;
                        b = 26;
                    } else {
                        r = 220;
                        g = 175;
                        b = 90;
                    }
                }
                row[x * 3] = r;
                row[x * 3 + 1] = g;
                row[x * 3 + 2] = b;
            }
        }
        let items = vec![
            Annotation::Highlighter {
                points: vec![(40.0, 62.0), (310.0, 62.0)],
                color: 0xE8B838,
                width: 6.0,
            },
            Annotation::Text {
                pos: (42.0, 42.0),
                text: "古籍笺纸 · 乌丝栏批注 123".into(),
                color: 0x231F1A,
                font_size: 26.0,
            },
            Annotation::Pen {
                points: vec![
                    (40.0, 140.0),
                    (90.0, 118.0),
                    (150.0, 152.0),
                    (220.0, 128.0),
                    (270.0, 150.0),
                ],
                color: 0xB23526,
                width: 4.0,
            },
            Annotation::Line {
                start: (40.0, 200.0),
                end: (260.0, 200.0),
                color: 0x324C63,
                width: 3.0,
            },
            Annotation::Arrow {
                start: (40.0, 250.0),
                end: (260.0, 290.0),
                color: 0xB23526,
                width: 4.0,
            },
            Annotation::Rect {
                rect: Rect::new(340, 110, 130, 80),
                color: 0x2B624B,
                width: 3.0,
                filled: false,
                rounded: true,
            },
            Annotation::Rect {
                rect: Rect::new(490, 110, 110, 80),
                color: 0x8A5614,
                width: 3.0,
                filled: true,
                rounded: false,
            },
            Annotation::Ellipse {
                rect: Rect::new(340, 220, 130, 80),
                color: 0x2B6CB0,
                width: 3.0,
                filled: false,
            },
            Annotation::Step {
                center: (520.0, 260.0),
                number: 1,
                color: 0xB23526,
                radius: 16.0,
            },
            Annotation::Step {
                center: (575.0, 260.0),
                number: 12,
                color: 0x231F1A,
                radius: 16.0,
            },
            Annotation::Opaque {
                rect: Rect::new(640, 40, 240, 120),
                color: 0x231F1A,
            },
            Annotation::Mosaic {
                rect: Rect::new(640, 220, 110, 140),
                block: 12,
            },
            Annotation::Blur {
                rect: Rect::new(770, 220, 110, 140),
                radius: 8,
            },
        ];
        let out = render_crop_to_rgb8(&base, Rect::new(0, 0, 920, 420), &items);
        // 确认文字区域至少有墨色像素
        let mut dark_text = 0usize;
        for y in 40..85 {
            for x in 40..320 {
                let [r, g, b] = out.pixel(x, y);
                if r < 90 && g < 90 && b < 90 {
                    dark_text += 1;
                }
            }
        }
        assert!(
            dark_text > 100,
            "expected rendered CJK text ink pixels, got {dark_text}"
        );
        // 确认步骤印章 1 中心区域有浅色字或朱砂底
        assert_ne!(out.pixel(520, 260), [247, 242, 232]);
        if let Ok(path) = std::env::var("TUOJIAN_DUMP_ANNOT_PREVIEW") {
            out.save_png(std::path::Path::new(&path)).unwrap();
        }
    }
}
