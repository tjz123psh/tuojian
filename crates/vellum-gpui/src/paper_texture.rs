//! 程序生成宣纸纤维与竹帘纹肌理，以及 `Rgb8 -> RenderImage` 转换工具。

use crate::theme::WINDOW_CORNER_RADIUS;
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use std::sync::Arc;
use vellum_core::Rgb8;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

/// 合成带 23px 抗锯齿圆角透明裁切的宣纸底纹（BGRA 字节序）。
pub fn build_paper_texture(width: u32, height: u32) -> Arc<RenderImage> {
    let mut img = RgbaImage::new(width, height);
    let buf: &mut [u8] = img.as_mut();
    let w = width as usize;
    let h = height as usize;
    let stride = w * 4;
    let mut rng = Rng(0x5645_4C4C_554D_1823);

    let base_r = 244.0f32;
    let base_g = 238.0f32;
    let base_b = 226.0f32;

    let cx = (w as f32 * 0.5).max(1.0);
    let cy = (h as f32 * 0.5).max(1.0);
    for y in 0..h {
        let yf = y as f32;
        let chain_line = if y % 22 == 0 {
            -3.0
        } else if y % 22 == 1 {
            1.0
        } else {
            0.0
        };
        let wire_ripple = (yf * 0.85).sin() * 1.1;
        let dy = (yf - cy) / cy;
        let row = &mut buf[y * stride..(y + 1) * stride];

        for x in 0..w {
            let xf = x as f32;
            let dx = (xf - cx) / cx;

            let cloud = (xf * 0.0065 + yf * 0.0031).sin() * 1.8
                + (xf * 0.011 - yf * 0.008).cos() * 1.3
                + (xf * 0.023 + yf * 0.019).sin() * 0.7;
            let vertical_rib = if x % 68 == 0 { -2.2 } else { 0.0 };
            let edge_dist = (dx * dx * 0.7 + dy * dy * 0.9).clamp(0.0, 1.4);
            let vignette = -edge_dist * 6.5;
            let grain = (rng.next_f32() - 0.5) * 4.4;

            let delta = cloud + chain_line + wire_ripple + vertical_rib + vignette + grain;
            let r = (base_r + delta).clamp(0.0, 255.0) as u8;
            let g = (base_g + delta * 0.96 - edge_dist * 1.2).clamp(0.0, 255.0) as u8;
            let b = (base_b + delta * 0.88 - edge_dist * 2.6).clamp(0.0, 255.0) as u8;

            let off = x * 4;
            row[off] = b;
            row[off + 1] = g;
            row[off + 2] = r;
            row[off + 3] = 255;
        }
    }

    let fiber_count = (w * h) / 1100;
    for i in 0..fiber_count {
        let mut x = rng.next_f32() * (w as f32 - 1.0);
        let mut y = rng.next_f32() * (h as f32 - 1.0);
        let mut angle = rng.next_f32() * std::f32::consts::TAU;
        let len = 5 + (rng.next_u64() % 14) as usize;
        let (fr, fg, fb, alpha) = if i % 3 != 0 {
            (254.0f32, 251.0f32, 244.0f32, 0.28f32)
        } else {
            (196.0f32, 182.0f32, 158.0f32, 0.16f32)
        };
        for _ in 0..len {
            let ix = x as isize;
            let iy = y as isize;
            if ix >= 0 && ix < w as isize && iy >= 0 && iy < h as isize {
                let off = iy as usize * stride + ix as usize * 4;
                buf[off] = (buf[off] as f32 * (1.0 - alpha) + fb * alpha) as u8;
                buf[off + 1] = (buf[off + 1] as f32 * (1.0 - alpha) + fg * alpha) as u8;
                buf[off + 2] = (buf[off + 2] as f32 * (1.0 - alpha) + fr * alpha) as u8;
            }
            angle += (rng.next_f32() - 0.5) * 0.42;
            x += angle.cos();
            y += angle.sin();
        }
    }

    let fleck_count = (w * h) / 6500;
    for _ in 0..fleck_count {
        let fx = (rng.next_u64() as usize) % w;
        let fy = (rng.next_u64() as usize) % h;
        let off = fy * stride + fx * 4;
        let alpha = 0.22f32;
        buf[off] = (buf[off] as f32 * (1.0 - alpha) + 124.0 * alpha) as u8;
        buf[off + 1] = (buf[off + 1] as f32 * (1.0 - alpha) + 140.0 * alpha) as u8;
        buf[off + 2] = (buf[off + 2] as f32 * (1.0 - alpha) + 158.0 * alpha) as u8;
    }

    apply_rounded_corner_alpha(buf, w, h, (WINDOW_CORNER_RADIUS - 1.0).max(0.0));
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

fn apply_rounded_corner_alpha(buf: &mut [u8], w: usize, h: usize, corner_r: f32) {
    if corner_r <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let corner_r = corner_r.min((w.min(h) as f32) * 0.5);
    let stride = w * 4;
    let wf = w as f32;
    let hf = h as f32;
    for y in 0..h {
        let yf = y as f32 + 0.5;
        let in_top = yf < corner_r;
        let in_bot = yf > hf - corner_r;
        if !in_top && !in_bot {
            continue;
        }
        let cy = if in_top { corner_r } else { hf - corner_r };
        let dy = yf - cy;
        let row = &mut buf[y * stride..(y + 1) * stride];
        for x in 0..w {
            let xf = x as f32 + 0.5;
            let in_left = xf < corner_r;
            let in_right = xf > wf - corner_r;
            if !in_left && !in_right {
                continue;
            }
            let cx = if in_left { corner_r } else { wf - corner_r };
            let dx = xf - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (corner_r + 0.5 - dist).clamp(0.0, 1.0);
            let off = x * 4;
            row[off] = (row[off] as f32 * cov) as u8;
            row[off + 1] = (row[off + 1] as f32 * cov) as u8;
            row[off + 2] = (row[off + 2] as f32 * cov) as u8;
            row[off + 3] = (row[off + 3] as f32 * cov) as u8;
        }
    }
}

/// 将 `vellum_core::Rgb8` 转换为 GPUI 使用的 BGRA `RenderImage`。
pub fn rgb8_to_render_image(src: &Rgb8) -> Arc<RenderImage> {
    rgb8_to_render_image_opt_round(src, 0.0)
}

/// 仅供显示层圆角展示（如钉图贴合 WindowBorder 圆角）；不修改用于导出/OCR 的原始 `Rgb8`。
pub fn rgb8_to_render_image_rounded(src: &Rgb8, corner_r: f32) -> Arc<RenderImage> {
    rgb8_to_render_image_opt_round(src, corner_r)
}

fn rgb8_to_render_image_opt_round(src: &Rgb8, corner_r: f32) -> Arc<RenderImage> {
    let w = src.width as u32;
    let h = src.height as u32;
    let mut img = RgbaImage::new(w, h);
    let dst: &mut [u8] = img.as_mut();
    let dst_stride = src.width * 4;

    for y in 0..src.height {
        let srow = src.row(y);
        let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
        for x in 0..src.width {
            let si = x * 3;
            let di = x * 4;
            drow[di] = srow[si + 2];
            drow[di + 1] = srow[si + 1];
            drow[di + 2] = srow[si];
            drow[di + 3] = 255;
        }
    }

    if corner_r > 0.0 {
        apply_rounded_corner_alpha(dst, src.width, src.height, corner_r);
    }

    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}
