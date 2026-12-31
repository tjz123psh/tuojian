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

/// 线性撤销/重做历史（新绘制会丢弃重做分支）。
#[derive(Clone, Debug, Default)]
pub struct History {
    items: Vec<Annotation>,
    redo: Vec<Annotation>,
    pub next_step: u32,
}

impl History {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            redo: Vec::new(),
            next_step: 1,
        }
    }

    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    pub fn can_undo(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn push(&mut self, item: Annotation) {
        if let Annotation::Step { number, .. } = &item {
            self.next_step = (*number).saturating_add(1).max(self.next_step);
        }
        self.items.push(item);
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(item) = self.items.pop() else {
            return false;
        };
        if let Annotation::Step { number, .. } = &item {
            self.next_step = (*number).max(1);
        }
        self.redo.push(item);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(item) = self.redo.pop() else {
            return false;
        };
        if let Annotation::Step { number, .. } = &item {
            self.next_step = (*number).saturating_add(1).max(self.next_step);
        }
        self.items.push(item);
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
}
