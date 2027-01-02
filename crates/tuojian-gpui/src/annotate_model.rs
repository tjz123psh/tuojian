//! 标注数据模型与撤销/重做历史（纯数据，零 UI 依赖）。

use tuojian_core::Rect;

/// 宣纸色 + 常用工程色印泥盘（10 色）。
pub const PALETTE: [(u32, &str); 10] = [
    (0xB23526, "朱砂"),
    (0x231F1A, "松烟"),
    (0xFAF6EE, "素宣"),
    (0x2B624B, "石青"),
    (0x8A5614, "赭黄"),
    (0x324C63, "靛墨"),
    (0xE8B838, "藤黄"),
    (0x2B6CB0, "群青"),
    (0xB83280, "胭脂"),
    (0xC05621, "橘红"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Pen,
    Highlighter,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Step,
    Text,
    Opaque,
    Mosaic,
    Blur,
    Eyedropper,
}

/// 标注工具七大类别组（主栏收束为类别，次栏展开子工具）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolGroup {
    Select = 0,
    Brush = 1,
    Line = 2,
    Shape = 3,
    Mark = 4,
    Redact = 5,
    Pick = 6,
}

impl ToolGroup {
    pub const ALL: [Self; 7] = [
        Self::Select,
        Self::Brush,
        Self::Line,
        Self::Shape,
        Self::Mark,
        Self::Redact,
        Self::Pick,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "选区",
            Self::Brush => "笔迹",
            Self::Line => "线条",
            Self::Shape => "形状",
            Self::Mark => "标记",
            Self::Redact => "脱敏",
            Self::Pick => "取色",
        }
    }

    pub fn tools(self) -> &'static [Tool] {
        match self {
            Self::Select => &[Tool::Select],
            Self::Brush => &[Tool::Pen, Tool::Highlighter],
            Self::Line => &[Tool::Line, Tool::Arrow],
            Self::Shape => &[Tool::Rect, Tool::Ellipse],
            Self::Mark => &[Tool::Step, Tool::Text],
            Self::Redact => &[Tool::Opaque, Tool::Mosaic, Tool::Blur],
            Self::Pick => &[Tool::Eyedropper],
        }
    }

    pub fn default_tool(self) -> Tool {
        match self {
            Self::Select => Tool::Select,
            Self::Brush => Tool::Pen,
            Self::Line => Tool::Arrow,
            Self::Shape => Tool::Rect,
            Self::Mark => Tool::Step,
            Self::Redact => Tool::Mosaic,
            Self::Pick => Tool::Eyedropper,
        }
    }
}

impl Tool {
    #[cfg(test)]
    pub const ALL: [Self; 13] = [
        Self::Select,
        Self::Pen,
        Self::Highlighter,
        Self::Line,
        Self::Arrow,
        Self::Rect,
        Self::Ellipse,
        Self::Step,
        Self::Text,
        Self::Opaque,
        Self::Mosaic,
        Self::Blur,
        Self::Eyedropper,
    ];

    pub fn group(self) -> ToolGroup {
        match self {
            Self::Select => ToolGroup::Select,
            Self::Pen | Self::Highlighter => ToolGroup::Brush,
            Self::Line | Self::Arrow => ToolGroup::Line,
            Self::Rect | Self::Ellipse => ToolGroup::Shape,
            Self::Step | Self::Text => ToolGroup::Mark,
            Self::Opaque | Self::Mosaic | Self::Blur => ToolGroup::Redact,
            Self::Eyedropper => ToolGroup::Pick,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "选区",
            Self::Pen => "画笔",
            Self::Highlighter => "荧光",
            Self::Line => "直线",
            Self::Arrow => "箭头",
            Self::Rect => "方框",
            Self::Ellipse => "椭圆",
            Self::Step => "序号",
            Self::Text => "文字",
            Self::Opaque => "遮挡",
            Self::Mosaic => "马赛克",
            Self::Blur => "模糊",
            Self::Eyedropper => "取色",
        }
    }

    pub fn shows_color(self) -> bool {
        matches!(
            self,
            Self::Pen
                | Self::Highlighter
                | Self::Line
                | Self::Arrow
                | Self::Rect
                | Self::Ellipse
                | Self::Step
                | Self::Text
                | Self::Opaque
        )
    }

    pub fn shows_stroke(self) -> bool {
        matches!(
            self,
            Self::Pen | Self::Highlighter | Self::Line | Self::Arrow | Self::Rect | Self::Ellipse
        )
    }

    pub fn shows_strength(self) -> bool {
        matches!(self, Self::Mosaic | Self::Blur)
    }

    pub fn shows_shape_options(self) -> bool {
        matches!(self, Self::Rect | Self::Ellipse)
    }

    pub fn from_cli(s: &str) -> Option<Self> {
        Some(match s {
            "select" => Self::Select,
            "pen" => Self::Pen,
            "highlighter" => Self::Highlighter,
            "line" => Self::Line,
            "arrow" => Self::Arrow,
            "rect" => Self::Rect,
            "ellipse" => Self::Ellipse,
            "step" => Self::Step,
            "text" => Self::Text,
            "opaque" => Self::Opaque,
            "mosaic" => Self::Mosaic,
            "blur" => Self::Blur,
            "eyedropper" => Self::Eyedropper,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AnnotationStyle {
    pub color: u32,
    pub stroke_width: f32,
    pub font_size: f32,
    pub filled: bool,
    pub rounded: bool,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: 0xB23526,
            stroke_width: 3.0,
            font_size: 22.0,
            filled: false,
            rounded: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Annotation {
    Pen {
        points: Vec<(f32, f32)>,
        color: u32,
        width: f32,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
        color: u32,
        width: f32,
    },
    Line {
        start: (f32, f32),
        end: (f32, f32),
        color: u32,
        width: f32,
    },
    Arrow {
        start: (f32, f32),
        end: (f32, f32),
        color: u32,
        width: f32,
    },
    Rect {
        rect: Rect,
        color: u32,
        width: f32,
        filled: bool,
        rounded: bool,
    },
    Ellipse {
        rect: Rect,
        color: u32,
        width: f32,
        filled: bool,
    },
    Step {
        center: (f32, f32),
        number: u32,
        color: u32,
        radius: f32,
    },
    Text {
        pos: (f32, f32),
        text: String,
        color: u32,
        font_size: f32,
    },
    Opaque {
        rect: Rect,
        color: u32,
    },
    Mosaic {
        rect: Rect,
        block: usize,
    },
    Blur {
        rect: Rect,
        radius: usize,
    },
}

/// 每个工具独立的样式记忆表（画笔细红、荧光宽黄、遮挡实黑互不干扰）。
#[derive(Clone, Debug)]
pub struct ToolStyleMemory {
    slots: [AnnotationStyle; 13],
}

impl Default for ToolStyleMemory {
    fn default() -> Self {
        let mut slots = [AnnotationStyle::default(); 13];
        slots[Tool::Highlighter as usize].color = 0xE8B838;
        slots[Tool::Highlighter as usize].stroke_width = 12.0;
        slots[Tool::Opaque as usize].color = 0x231F1A;
        slots[Tool::Text as usize].color = 0xB23526;
        slots[Tool::Text as usize].font_size = 22.0;
        Self { slots }
    }
}

impl ToolStyleMemory {
    pub fn get(&self, tool: Tool) -> AnnotationStyle {
        self.slots[tool as usize]
    }

    pub fn set(&mut self, tool: Tool, style: AnnotationStyle) {
        self.slots[tool as usize] = style;
    }
}

impl Annotation {
    /// 估算对象外包围盒（用于绘制选中虚线框）。
    pub fn bounds(&self) -> Rect {
        match self {
            Self::Pen { points, width, .. } | Self::Highlighter { points, width, .. } => {
                if points.is_empty() {
                    return Rect::new(0, 0, 0, 0);
                }
                let mut min_x = f32::MAX;
                let mut min_y = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_y = f32::MIN;
                for &(px, py) in points {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                let pad = (*width * 0.5).max(4.0);
                Rect::new(
                    (min_x - pad).floor() as i32,
                    (min_y - pad).floor() as i32,
                    (max_x - min_x + pad * 2.0).ceil().max(1.0) as i32,
                    (max_y - min_y + pad * 2.0).ceil().max(1.0) as i32,
                )
            }
            Self::Line {
                start, end, width, ..
            }
            | Self::Arrow {
                start, end, width, ..
            } => {
                let pad = (*width * 0.5).max(6.0);
                let min_x = start.0.min(end.0) - pad;
                let min_y = start.1.min(end.1) - pad;
                let max_x = start.0.max(end.0) + pad;
                let max_y = start.1.max(end.1) + pad;
                Rect::new(
                    min_x.floor() as i32,
                    min_y.floor() as i32,
                    (max_x - min_x).ceil().max(1.0) as i32,
                    (max_y - min_y).ceil().max(1.0) as i32,
                )
            }
            Self::Rect { rect, width, .. } | Self::Ellipse { rect, width, .. } => {
                let pad = (*width * 0.5).ceil() as i32 + 2;
                let r = rect.normalized();
                Rect::new(r.x - pad, r.y - pad, r.w + pad * 2, r.h + pad * 2)
            }
            Self::Step { center, radius, .. } => {
                let r = radius.ceil() as i32 + 2;
                Rect::new(
                    center.0.round() as i32 - r,
                    center.1.round() as i32 - r,
                    r * 2,
                    r * 2,
                )
            }
            Self::Text {
                pos,
                text,
                font_size,
                ..
            } => {
                let line_w: f32 = text
                    .lines()
                    .map(|l| {
                        l.chars()
                            .map(|ch| {
                                if ch.is_ascii() {
                                    *font_size * 0.62
                                } else {
                                    *font_size * 1.05
                                }
                            })
                            .sum::<f32>()
                    })
                    .fold(*font_size * 1.5, f32::max);
                let lines = text.lines().count().max(1) as f32;
                let h = lines * (*font_size * 1.35);
                Rect::new(
                    pos.0.floor() as i32 - 3,
                    pos.1.floor() as i32 - 3,
                    line_w.ceil() as i32 + 6,
                    h.ceil() as i32 + 6,
                )
            }
            Self::Opaque { rect, .. } | Self::Mosaic { rect, .. } | Self::Blur { rect, .. } => {
                rect.normalized()
            }
        }
    }

    /// 命中检测（点到线段/轮廓/文字包围盒，用于对象选中与拖动）。
    pub fn hit_test(&self, pt: (f32, f32)) -> bool {
        let tol = 7.0f32;
        match self {
            Self::Pen { points, width, .. } | Self::Highlighter { points, width, .. } => {
                let r = (*width * 0.5).max(tol);
                if points.len() == 1 {
                    let (px, py) = points[0];
                    return (pt.0 - px).hypot(pt.1 - py) <= r;
                }
                points
                    .windows(2)
                    .any(|seg| dist_to_segment(pt, seg[0], seg[1]) <= r)
            }
            Self::Line {
                start, end, width, ..
            }
            | Self::Arrow {
                start, end, width, ..
            } => dist_to_segment(pt, *start, *end) <= (*width * 0.5).max(tol),
            Self::Rect {
                rect,
                width,
                filled,
                ..
            } => {
                let r = rect.normalized();
                let (x1, y1, x2, y2) = (r.x as f32, r.y as f32, r.x2() as f32, r.y2() as f32);
                if *filled {
                    return pt.0 >= x1 - 3.0
                        && pt.0 <= x2 + 3.0
                        && pt.1 >= y1 - 3.0
                        && pt.1 <= y2 + 3.0;
                }
                let band = (*width * 0.5).max(tol);
                let in_outer = pt.0 >= x1 - band
                    && pt.0 <= x2 + band
                    && pt.1 >= y1 - band
                    && pt.1 <= y2 + band;
                let in_inner =
                    pt.0 > x1 + band && pt.0 < x2 - band && pt.1 > y1 + band && pt.1 < y2 - band;
                in_outer && !in_inner
            }
            Self::Ellipse {
                rect,
                width,
                filled,
                ..
            } => {
                let r = rect.normalized();
                let rx = (r.w as f32 * 0.5).max(1.0);
                let ry = (r.h as f32 * 0.5).max(1.0);
                let cx = r.x as f32 + rx;
                let cy = r.y as f32 + ry;
                let d = (((pt.0 - cx) / rx).powi(2) + ((pt.1 - cy) / ry).powi(2)).sqrt();
                if *filled {
                    d <= 1.08
                } else {
                    let band = ((*width * 0.5).max(tol) / rx.min(ry)).clamp(0.12, 0.45);
                    (d - 1.0).abs() <= band
                }
            }
            Self::Step { center, radius, .. } => {
                (pt.0 - center.0).hypot(pt.1 - center.1) <= radius + 4.0
            }
            Self::Text { .. } => {
                let b = self.bounds();
                b.contains(pt.0 as f64, pt.1 as f64)
            }
            Self::Opaque { rect, .. } | Self::Mosaic { rect, .. } | Self::Blur { rect, .. } => {
                rect.normalized().contains(pt.0 as f64, pt.1 as f64)
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            Self::Pen { points, .. } | Self::Highlighter { points, .. } => {
                for p in points {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            Self::Line { start, end, .. } | Self::Arrow { start, end, .. } => {
                start.0 += dx;
                start.1 += dy;
                end.0 += dx;
                end.1 += dy;
            }
            Self::Rect { rect, .. }
            | Self::Ellipse { rect, .. }
            | Self::Opaque { rect, .. }
            | Self::Mosaic { rect, .. }
            | Self::Blur { rect, .. } => {
                rect.x = (rect.x as f32 + dx).round() as i32;
                rect.y = (rect.y as f32 + dy).round() as i32;
            }
            Self::Step { center, .. } => {
                center.0 += dx;
                center.1 += dy;
            }
            Self::Text { pos, .. } => {
                pos.0 += dx;
                pos.1 += dy;
            }
        }
    }
}

fn dist_to_segment(pt: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-4 {
        return (pt.0 - a.0).hypot(pt.1 - a.1);
    }
    let t = (((pt.0 - a.0) * abx + (pt.1 - a.1) * aby) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.0 + abx * t;
    let proj_y = a.1 + aby * t;
    (pt.0 - proj_x).hypot(pt.1 - proj_y)
}

/// 线性撤销/重做历史（支持对象移动/编辑/删除的快照撤销，新操作丢弃重做分支）。
#[derive(Clone, Debug, Default)]
pub struct History {
    items: Vec<Annotation>,
    undo_snaps: Vec<(Vec<Annotation>, u32)>,
    redo_snaps: Vec<(Vec<Annotation>, u32)>,
    pub next_step: u32,
}

impl History {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_snaps: Vec::new(),
            redo_snaps: Vec::new(),
            next_step: 1,
        }
    }

    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    pub fn items_mut(&mut self) -> &mut [Annotation] {
        &mut self.items
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_snaps.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_snaps.is_empty()
    }

    /// 在就地修改（移动、重编辑、删除）前压入一次可撤销快照。
    pub fn checkpoint(&mut self) {
        self.undo_snaps.push((self.items.clone(), self.next_step));
        self.redo_snaps.clear();
    }

    pub fn push(&mut self, item: Annotation) {
        self.checkpoint();
        if let Annotation::Step { number, .. } = &item {
            self.next_step = (*number).saturating_add(1).max(self.next_step);
        }
        self.items.push(item);
    }

    pub fn remove_at(&mut self, idx: usize) -> Option<Annotation> {
        if idx >= self.items.len() {
            return None;
        }
        self.checkpoint();
        Some(self.items.remove(idx))
    }

    pub fn hit_test_top(&self, pt: (f32, f32)) -> Option<usize> {
        self.items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, item)| item.hit_test(pt).then_some(idx))
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_items, prev_step)) = self.undo_snaps.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.items, prev_items);
        let cur_step = std::mem::replace(&mut self.next_step, prev_step);
        self.redo_snaps.push((cur, cur_step));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((next_items, next_step)) = self.redo_snaps.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.items, next_items);
        let cur_step = std::mem::replace(&mut self.next_step, next_step);
        self.undo_snaps.push((cur, cur_step));
        true
    }

    pub fn reset_step(&mut self) {
        self.next_step = 1;
    }
}

pub fn hex_rgb(color: u32) -> (u8, u8, u8) {
    (
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
    )
}

pub fn format_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Shift 拖动直线/箭头时按 45° 吸附。
pub fn snap_angle(start: (f32, f32), end: (f32, f32)) -> (f32, f32) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return end;
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (dy.atan2(dx) / step).round() * step;
    (start.0 + len * angle.cos(), start.1 + len * angle.sin())
}

#[cfg(test)]
mod tests {
    use super::{Tool, ToolGroup};

    #[test]
    fn tool_groups_partition_all_tools_without_gaps_or_duplicates() {
        let mut seen = Vec::new();
        for group in ToolGroup::ALL {
            assert!(!group.tools().is_empty());
            assert!(group.tools().contains(&group.default_tool()));
            for &tool in group.tools() {
                assert_eq!(tool.group(), group);
                assert!(!seen.contains(&tool), "duplicate tool: {tool:?}");
                seen.push(tool);
            }
        }
        assert_eq!(seen.len(), Tool::ALL.len());
        for tool in Tool::ALL {
            assert!(seen.contains(&tool), "missing tool: {tool:?}");
        }
    }

    #[test]
    fn annotation_hit_test_translate_and_snapshot_undo() {
        use super::{Annotation, History, ToolStyleMemory};
        use tuojian_core::Rect;

        let mut styles = ToolStyleMemory::default();
        let mut pen = styles.get(Tool::Pen);
        pen.stroke_width = 7.0;
        styles.set(Tool::Pen, pen);
        assert_eq!(styles.get(Tool::Pen).stroke_width, 7.0);
        assert_ne!(styles.get(Tool::Highlighter).stroke_width, 7.0);

        let mut hist = History::new();
        hist.push(Annotation::Arrow {
            start: (10.0, 10.0),
            end: (110.0, 10.0),
            color: 0xB23526,
            width: 4.0,
        });
        hist.push(Annotation::Rect {
            rect: Rect::new(200, 200, 80, 60),
            color: 0x231F1A,
            width: 3.0,
            filled: false,
            rounded: false,
        });

        assert_eq!(hist.hit_test_top((60.0, 11.0)), Some(0));
        assert_eq!(hist.hit_test_top((200.0, 230.0)), Some(1));
        assert_eq!(hist.hit_test_top((240.0, 230.0)), None);

        hist.checkpoint();
        hist.items_mut()[0].translate(20.0, 30.0);
        assert_eq!(hist.hit_test_top((60.0, 11.0)), None);
        assert_eq!(hist.hit_test_top((80.0, 41.0)), Some(0));
        assert!(hist.undo());
        assert_eq!(hist.hit_test_top((60.0, 11.0)), Some(0));

        assert!(hist.remove_at(1).is_some());
        assert_eq!(hist.items().len(), 1);
        assert!(hist.undo());
        assert_eq!(hist.items().len(), 2);
    }
}
