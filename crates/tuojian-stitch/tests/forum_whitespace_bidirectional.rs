//! Regression tests modelled on real forum / docs pages (e.g. Discourse):
//! wide blank white margins (~65%), a narrow content column with dark embedded
//! screenshots, and a sticky right-hand timeline rail that updates slightly as
//! the user scrolls.

use tuojian_core::image::Rgb8;
use tuojian_stitch::{DEFAULT_MAX_DIFF, DEFAULT_MIN_SHIFT_PX, Stitcher};

const W: usize = 1100;
const VIEW_H: usize = 483;
const DOC_H: usize = 3200;

fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Build a Discourse-like thread:
/// - `x = 0..80` and `x = 460..980` are pure `#FFFFFF` (~60% blank width).
/// - `x = 80..440` holds posts separated by thin rules, short text bars, and
///   several tall dark phone screenshots with distinct inner content lines.
fn forum_document() -> Rgb8 {
    let mut img = Rgb8::from_raw(W, DOC_H, vec![255; W * DOC_H * 3]);

    // Posts with embedded tall dark screenshots (similar silhouette, unique content).
    let screenshots = [(120usize, 360usize, 1u32), (520, 340, 2), (1680, 380, 3)];
    for &(sy, sh, id) in &screenshots {
        for y in sy..(sy + sh).min(DOC_H) {
            let row = img.row_mut(y);
            let local = y - sy;
            for x in 100..260 {
                let b = x * 3;
                let mut rgb = [16u8, 18, 26];
                if local % 24 >= 8 && local % 24 <= 15 {
                    let h = mix(id.wrapping_mul(9973) ^ (local as u32));
                    let len = 30 + (h as usize % 100);
                    if x < 118 + len {
                        rgb = [
                            (120 + (h & 0x5f)) as u8,
                            (140 + ((h >> 8) & 0x5f)) as u8,
                            (170 + ((h >> 16) & 0x4f)) as u8,
                        ];
                    }
                }
                row[b..b + 3].copy_from_slice(&rgb);
            }
        }
    }

    // Text-like rows outside dark screenshots.
    for y in 0..DOC_H {
        if screenshots
            .iter()
            .any(|&(sy, sh, _)| y >= sy && y < sy + sh)
        {
            continue;
        }
        let line = y / 22;
        let within = y % 22;
        let row = img.row_mut(y);
        if y % 220 == 0 {
            for x in 80..960 {
                row[x * 3..x * 3 + 3].copy_from_slice(&[228, 230, 234]);
            }
            continue;
        }
        if within >= 6 && within <= 12 {
            let h = mix(line as u32 ^ 0x51f1_5e7d);
            let bar_w = 80 + (h as usize % 270);
            let tone = if line % 7 == 0 {
                [38u8, 42, 48]
            } else {
                [88u8, 94, 102]
            };
            for x in 96..(96 + bar_w).min(450) {
                let word_gap = (x + (h as usize % 17)) % 39;
                if word_gap < 30 {
                    row[x * 3..x * 3 + 3].copy_from_slice(&tone);
                }
            }
        }
    }
    img
}

/// Overlay a sticky right-hand Discourse timeline rail whose thumb moves as
/// `scroll_top` increases (simulating `1/16`, `2/16`, ...).
fn forum_viewport(doc: &Rgb8, scroll_top: usize) -> Rgb8 {
    let mut frame = doc.rows_slice(scroll_top, scroll_top + VIEW_H);
    // Vertical track line at x = 1004..1006
    for y in 36..260 {
        let row = frame.row_mut(y);
        row[1004 * 3..1006 * 3].fill(210);
    }
    // Moving blue progress segment & small post counter pill
    let thumb_y = 40 + (scroll_top * 180 / (DOC_H - VIEW_H)).min(180);
    for y in thumb_y..(thumb_y + 38).min(VIEW_H) {
        let row = frame.row_mut(y);
        for x in 1003..1008 {
            row[x * 3..x * 3 + 3].copy_from_slice(&[56, 138, 224]);
        }
        if y >= thumb_y + 8 && y <= thumb_y + 20 {
            let shade = ((scroll_top / 160 + 1) * 19 % 120) as u8;
            for x in 1018..1056 {
                row[x * 3..x * 3 + 3].copy_from_slice(&[shade, shade + 10, shade + 20]);
            }
        }
    }
    // Fixed timestamp label at bottom-right of rail
    for y in 272..282 {
        let row = frame.row_mut(y);
        for x in 1002..1050 {
            row[x * 3..x * 3 + 3].copy_from_slice(&[140, 146, 154]);
        }
    }
    frame
}

#[test]
fn non_overlapping_jump_between_similar_forum_screenshots_is_rejected() {
    let doc = forum_document();
    let mut st = Stitcher::new(DEFAULT_MAX_DIFF, DEFAULT_MIN_SHIFT_PX);
    // Capture post 1 with dark screenshot #1 (plus sticky rail).
    st.add(&forum_viewport(&doc, 100));
    // Jump directly to post 3 with dark screenshot #3 (ZERO overlap, both have
    // ~60% white margin + dark left column + same sticky right rail).
    let diff = st.add(&forum_viewport(&doc, 1660));
    assert!(
        diff > DEFAULT_MAX_DIFF || st.last_added == 0,
        "unrelated dark-screenshot post on white-margin page was falsely appended: diff={diff}, shift={}, added={}",
        st.last_shift,
        st.last_added
    );
    assert_eq!(
        st.current_height(),
        VIEW_H,
        "canvas grew across a zero-overlap jump"
    );
}

#[test]
fn forum_round_trip_scroll_does_not_duplicate_or_skip() {
    let doc = forum_document();
    let mut st = Stitcher::new(DEFAULT_MAX_DIFF, DEFAULT_MIN_SHIFT_PX);

    // Down: 0 -> 1200 in 40px steps
    for top in (0..=1200).step_by(40) {
        let d = st.add(&forum_viewport(&doc, top));
        assert!(d <= DEFAULT_MAX_DIFF, "downward {top} rejected: {d}");
    }
    let mid_h = st.current_height();
    assert_eq!(mid_h, 1200 + VIEW_H, "initial downward height drifted");

    // Up: 1120 -> 160 in 80px steps (revisiting known content)
    for top in (160..=1120).rev().step_by(80) {
        let d = st.add(&forum_viewport(&doc, top));
        assert!(d <= DEFAULT_MAX_DIFF, "upward {top} rejected: {d}");
        assert_eq!(
            st.last_added, 0,
            "upward revisit duplicated rows at top={top} (shift={})",
            st.last_shift
        );
    }
    assert_eq!(
        st.current_height(),
        mid_h,
        "round-trip rollback inflated canvas height"
    );

    // Down again: 200 -> 2000 in 40px steps
    for top in (200..=2000).step_by(40) {
        let d = st.add(&forum_viewport(&doc, top));
        assert!(d <= DEFAULT_MAX_DIFF, "second downward {top} rejected: {d}");
    }
    assert_eq!(
        st.current_height(),
        2000 + VIEW_H,
        "final stitched height mismatched document span"
    );
    let res = st.result().expect("stitch result");
    assert_eq!(res.image.height, 2000 + VIEW_H);
}

#[test]
fn fast_jump_back_to_earlier_forum_post_reanchors_without_duplicating() {
    let doc = forum_document();
    let mut st = Stitcher::new(DEFAULT_MAX_DIFF, DEFAULT_MIN_SHIFT_PX);

    for top in (0..=1920).step_by(40) {
        st.add(&forum_viewport(&doc, top));
    }
    let before_jump = st.current_height();
    assert_eq!(before_jump, 1920 + VIEW_H);

    // Jump straight back near the top (outside the 6-frame history window).
    let d = st.add(&forum_viewport(&doc, 120));
    assert!(d <= DEFAULT_MAX_DIFF, "jump back to 120 rejected: {d}");
    assert_eq!(st.last_added, 0, "jump back duplicated rows");
    assert_eq!(st.current_height(), before_jump);

    // Continue scrolling down across the entire already-captured thread and past the end.
    for top in (160..=2400).step_by(40) {
        let d = st.add(&forum_viewport(&doc, top));
        assert!(
            d <= DEFAULT_MAX_DIFF,
            "continue after reanchor at {top} rejected: {d}"
        );
        let expected_h = before_jump.max(top + VIEW_H);
        assert_eq!(
            st.current_height(),
            expected_h,
            "diverged at top={top}: shift={} added={} decision={:?} recovered={} diff={d}",
            st.last_shift,
            st.last_added,
            st.last_decision,
            st.last_recovered
        );
    }
    assert_eq!(st.current_height(), 2400 + VIEW_H);
}
