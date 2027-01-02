//! 程序生成宣纸纤维与竹帘纹肌理，以及 `Rgb8 -> RenderImage` 转换工具。

use crate::theme::WINDOW_CORNER_RADIUS;
use gpui_kit::RenderImage;
use image::{Frame, GrayImage, ImageFormat, RgbaImage};
use std::sync::{Arc, OnceLock};
use tuojian_core::Rgb8;

const BAMBOO_MASK_PNG: &[u8] = include_bytes!("../assets/ink-bamboo-mask.png");
const BAMBOO_INK_STRENGTH: f32 = 0.28;

fn bamboo_mask() -> Option<&'static GrayImage> {
    static MASK: OnceLock<Option<GrayImage>> = OnceLock::new();
    MASK.get_or_init(|| {
        image::load_from_memory_with_format(BAMBOO_MASK_PNG, ImageFormat::Png)
            .ok()
            .map(|img| img.to_luma8())
    })
    .as_ref()
}

fn sample_mask_bilinear(mask: &GrayImage, sx: f32, sy: f32) -> f32 {
    let mw = mask.width();
    let mh = mask.height();
    if sx < 0.0 || sy < 0.0 || sx >= mw as f32 || sy >= mh as f32 {
        return 0.0;
    }
    let x0 = sx.floor() as u32;
    let y0 = sy.floor() as u32;
    let x1 = (x0 + 1).min(mw - 1);
    let y1 = (y0 + 1).min(mh - 1);
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let v00 = mask.get_pixel(x0, y0)[0] as f32;
    let v10 = mask.get_pixel(x1, y0)[0] as f32;
    let v01 = mask.get_pixel(x0, y1)[0] as f32;
    let v11 = mask.get_pixel(x1, y1)[0] as f32;
    let top = v00 + (v10 - v00) * fx;
    let bot = v01 + (v11 - v01) * fx;
    (top + (bot - top) * fy) / 255.0
}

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

    let base_r = 241.0f32;
    let base_g = 233.0f32;
    let base_b = 217.0f32;

    let cx = (w as f32 * 0.5).max(1.0);
    let cy = (h as f32 * 0.5).max(1.0);
    let wf = w.max(1) as f32;
    let hf = h.max(1) as f32;
    for y in 0..h {
        let yf = y as f32;
        let yn = yf / hf;
        let chain_line = if y % 20 == 0 {
            -5.2
        } else if y % 20 == 1 {
            2.0
        } else {
            0.0
        };
        let wire_ripple = (yf * 0.92).sin() * 1.45;
        let dy = (yf - cy) / cy;
        let row = &mut buf[y * stride..(y + 1) * stride];

        for x in 0..w {
            let xf = x as f32;
            let xn = xf / wf;
            let dx = (xf - cx) / cx;

            let cloud = (xf * 0.0058 + yf * 0.0029).sin() * 3.1
                + (xf * 0.0115 - yf * 0.0078).cos() * 2.1
                + (xf * 0.024 + yf * 0.019).sin() * 1.1;
            let vertical_rib = if x % 64 == 0 { -3.4 } else { 0.0 };
            let edge_dist = (dx * dx * 0.72 + dy * dy * 0.92).clamp(0.0, 1.5);
            let vignette = -edge_dist * 11.5;
            let grain = (rng.next_f32() - 0.5) * 6.2;

            let delta = cloud + chain_line + wire_ripple + vertical_rib + vignette + grain;
            let mut r = (base_r + delta).clamp(0.0, 255.0);
            let mut g = (base_g + delta * 0.95 - edge_dist * 2.0).clamp(0.0, 255.0);
            let mut b = (base_b + delta * 0.86 - edge_dist * 4.4).clamp(0.0, 255.0);

            // 极淡远山淡墨水印（右下至底部舒展，带晨雾消融，不干扰阅读）
            let ridge_far = 0.60
                - 0.14 * ((xn - 0.78) * 3.2).cos().max(-0.5)
                - 0.065 * (xn * 11.5 + 0.6).sin()
                - 0.028 * (xn * 25.0).cos();
            let ridge_mid = 0.74
                - 0.12 * ((xn - 0.64) * 3.6).cos().max(-0.6)
                - 0.048 * (xn * 9.8 + 1.9).sin()
                - 0.020 * (xn * 21.0 + 0.4).sin();
            let ridge_near = 0.84
                - 0.095 * (xn - 0.18).max(0.0)
                - 0.036 * (xn * 12.2 + 3.1).sin()
                - 0.015 * (xn * 29.0).cos();

            // 右上角微弱松烟/青岚水晕，避免顶右角空板
            let tr_d2 = (xn - 0.92) * (xn - 0.92) * 1.4 + (yn - 0.10) * (yn - 0.10) * 2.6;
            if tr_d2 < 0.24 {
                let wash = (1.0 - tr_d2 / 0.24).powi(2) * 0.036;
                r = r * (1.0 - wash) + 112.0 * wash;
                g = g * (1.0 - wash) + 124.0 * wash;
                b = b * (1.0 - wash) + 116.0 * wash;
            }

            let mist = (1.0 - ((yn - 0.86) / 0.11).abs().clamp(0.0, 1.0)).powi(2) * 0.42;
            let right_fade = ((xn - 0.14) / 0.34).clamp(0.0, 1.0);

            if yn > ridge_far {
                let depth = ((yn - ridge_far) / 0.16).clamp(0.0, 1.0);
                let crest = ((yn - ridge_far) / 0.008).clamp(0.0, 1.0);
                let a = crest * (1.0 - depth * 0.55) * (1.0 - mist * 0.7) * right_fade * 0.052;
                r = r * (1.0 - a) + 104.0 * a;
                g = g * (1.0 - a) + 112.0 * a;
                b = b * (1.0 - a) + 118.0 * a;
            }
            if yn > ridge_mid {
                let depth = ((yn - ridge_mid) / 0.15).clamp(0.0, 1.0);
                let crest = ((yn - ridge_mid) / 0.007).clamp(0.0, 1.0);
                let a = crest * (1.0 - depth * 0.48) * (1.0 - mist * 0.55) * right_fade * 0.068;
                r = r * (1.0 - a) + 78.0 * a;
                g = g * (1.0 - a) + 72.0 * a;
                b = b * (1.0 - a) + 64.0 * a;
            }
            if yn > ridge_near {
                let depth = ((yn - ridge_near) / 0.14).clamp(0.0, 1.0);
                let crest = ((yn - ridge_near) / 0.006).clamp(0.0, 1.0);
                let near_fade = ((xn - 0.24) / 0.32).clamp(0.0, 1.0);
                let a = crest * (1.0 - depth * 0.40) * near_fade * 0.082;
                r = r * (1.0 - a) + 64.0 * a;
                g = g * (1.0 - a) + 56.0 * a;
                b = b * (1.0 - a) + 46.0 * a;
            }

            let off = x * 4;
            row[off] = b.clamp(0.0, 255.0) as u8;
            row[off + 1] = g.clamp(0.0, 255.0) as u8;
            row[off + 2] = r.clamp(0.0, 255.0) as u8;
            row[off + 3] = 255;
        }
    }

    let fiber_count = (w * h) / 700;
    for i in 0..fiber_count {
        let mut x = rng.next_f32() * (w as f32 - 1.0);
        let mut y = rng.next_f32() * (h as f32 - 1.0);
        let mut angle = rng.next_f32() * std::f32::consts::TAU;
        let len = 6 + (rng.next_u64() % 18) as usize;
        let (fr, fg, fb, alpha) = if i % 3 != 0 {
            (255.0f32, 251.0f32, 242.0f32, 0.38f32)
        } else {
            (182.0f32, 165.0f32, 138.0f32, 0.24f32)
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
            angle += (rng.next_f32() - 0.5) * 0.45;
            x += angle.cos();
            y += angle.sin();
        }
    }

    let fleck_count = (w * h) / 4800;
    for _ in 0..fleck_count {
        let fx = (rng.next_u64() as usize) % w;
        let fy = (rng.next_u64() as usize) % h;
        let off = fy * stride + fx * 4;
        let alpha = 0.28f32;
        buf[off] = (buf[off] as f32 * (1.0 - alpha) + 114.0 * alpha) as u8;
        buf[off + 1] = (buf[off + 1] as f32 * (1.0 - alpha) + 132.0 * alpha) as u8;
        buf[off + 2] = (buf[off + 2] as f32 * (1.0 - alpha) + 150.0 * alpha) as u8;
    }

    // 写意墨竹水印：右缘对齐并按松烟墨正片叠底，使竹帘纹与桑皮纤维自然透于墨色之中。
    if let Some(mask) = bamboo_mask() {
        let mw = mask.width() as f32;
        let mh = mask.height() as f32;
        let scale = (wf / mw).min(hf / mh);
        let draw_w = mw * scale;
        let draw_h = mh * scale;
        let ox = wf - draw_w;
        let oy = hf - draw_h;
        for y in 0..h {
            let sy = (y as f32 - oy) / scale;
            if sy < 0.0 || sy >= mh {
                continue;
            }
            let row = &mut buf[y * stride..(y + 1) * stride];
            for x in 0..w {
                let sx = (x as f32 - ox) / scale;
                if sx < 0.0 || sx >= mw {
                    continue;
                }
                let d = sample_mask_bilinear(mask, sx, sy);
                if d <= 0.004 {
                    continue;
                }
                let a = (d * BAMBOO_INK_STRENGTH).clamp(0.0, 0.55);
                let off = x * 4;
                // 暖松烟墨色（BGRA）轻度渗入纸面纤维
                let pr = row[off + 2] as f32;
                let pg = row[off + 1] as f32;
                let pb = row[off] as f32;
                let mul_r = pr * (56.0 / 241.0);
                let mul_g = pg * (49.0 / 233.0);
                let mul_b = pb * (40.0 / 217.0);
                row[off] = (pb * (1.0 - a) + mul_b * a).clamp(0.0, 255.0) as u8;
                row[off + 1] = (pg * (1.0 - a) + mul_g * a).clamp(0.0, 255.0) as u8;
                row[off + 2] = (pr * (1.0 - a) + mul_r * a).clamp(0.0, 255.0) as u8;
            }
        }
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

/// 将 `tuojian_core::Rgb8` 转换为 GPUI 使用的 BGRA `RenderImage`。
pub fn rgb8_to_render_image(src: &Rgb8) -> Arc<RenderImage> {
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

    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

/// 预览切片：保证每块 GPU 纹理不超过硬件尺寸上限，超长图/超宽图不模糊、不黑屏。
#[derive(Clone)]
pub struct ImageTile {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub tex: Arc<RenderImage>,
}

/// 按 `max_tile_w × max_tile_h` 将 `Rgb8` 切为 BGRA 纹理块（普通尺寸直接单块零额外开销）。
pub fn rgb8_to_tiles(src: &Rgb8, max_tile_w: usize, max_tile_h: usize) -> Vec<ImageTile> {
    if src.width == 0 || src.height == 0 {
        return Vec::new();
    }
    let tw_cap = max_tile_w.max(1);
    let th_cap = max_tile_h.max(1);
    if src.width <= tw_cap && src.height <= th_cap {
        return vec![ImageTile {
            x: 0,
            y: 0,
            w: src.width,
            h: src.height,
            tex: rgb8_to_render_image(src),
        }];
    }
    let mut tiles = Vec::new();
    let mut y = 0;
    while y < src.height {
        let th = (src.height - y).min(th_cap);
        let mut x = 0;
        while x < src.width {
            let tw = (src.width - x).min(tw_cap);
            let mut img = RgbaImage::new(tw as u32, th as u32);
            let dst: &mut [u8] = img.as_mut();
            let dst_stride = tw * 4;
            for row_i in 0..th {
                let srow = src.row(y + row_i);
                let drow = &mut dst[row_i * dst_stride..(row_i + 1) * dst_stride];
                for col_i in 0..tw {
                    let si = (x + col_i) * 3;
                    let di = col_i * 4;
                    drow[di] = srow[si + 2];
                    drow[di + 1] = srow[si + 1];
                    drow[di + 2] = srow[si];
                    drow[di + 3] = 255;
                }
            }
            tiles.push(ImageTile {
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

/// 生成右侧概览缩略图（点采样直出，32 MP 长图亦可在毫秒级完成且不复制整图）。
pub fn build_overview_thumbnail(
    src: &Rgb8,
    max_w: usize,
    max_h: usize,
) -> Option<(usize, usize, Arc<RenderImage>)> {
    if src.width == 0 || src.height == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    let scale = (max_w as f32 / src.width as f32)
        .min(max_h as f32 / src.height as f32)
        .min(1.0);
    let tw = ((src.width as f32 * scale).round() as usize)
        .max(1)
        .min(max_w);
    let th = ((src.height as f32 * scale).round() as usize)
        .max(1)
        .min(max_h);
    let mut img = RgbaImage::new(tw as u32, th as u32);
    let dst: &mut [u8] = img.as_mut();
    let dst_stride = tw * 4;
    for y in 0..th {
        let sy = ((y * src.height) / th).min(src.height - 1);
        let srow = src.row(sy);
        let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
        for x in 0..tw {
            let sx = ((x * src.width) / tw).min(src.width - 1);
            let si = sx * 3;
            let di = x * 4;
            drow[di] = srow[si + 2];
            drow[di + 1] = srow[si + 1];
            drow[di + 2] = srow[si];
            drow[di + 3] = 255;
        }
    }
    Some((tw, th, Arc::new(RenderImage::new(vec![Frame::new(img)]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb8_to_tiles_partitions_tall_and_wide_images_without_gaps() {
        let normal = Rgb8::from_raw(64, 48, vec![10; 64 * 48 * 3]);
        let one = rgb8_to_tiles(&normal, 4096, 2048);
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].x, one[0].y, one[0].w, one[0].h), (0, 0, 64, 48));

        let tall = Rgb8::from_raw(10, 5000, vec![20; 10 * 5000 * 3]);
        let strips = rgb8_to_tiles(&tall, 4096, 2048);
        assert_eq!(strips.len(), 3);
        assert_eq!(
            (
                strips[0].y,
                strips[0].h,
                strips[1].y,
                strips[1].h,
                strips[2].y,
                strips[2].h
            ),
            (0, 2048, 2048, 2048, 4096, 904)
        );

        let wide = Rgb8::from_raw(5000, 10, vec![30; 5000 * 10 * 3]);
        let cols = rgb8_to_tiles(&wide, 4096, 2048);
        assert_eq!(cols.len(), 2);
        assert_eq!(
            (cols[0].x, cols[0].w, cols[1].x, cols[1].w),
            (0, 4096, 4096, 904)
        );
    }

    #[test]
    fn overview_thumbnail_respects_bounds() {
        let tall = Rgb8::from_raw(1080, 30000, vec![90; 1080 * 30000 * 3]);
        let (tw, th, _) = build_overview_thumbnail(&tall, 96, 640).unwrap();
        assert!((1..=96).contains(&tw));
        assert_eq!(th, 640);
    }
}
