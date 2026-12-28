//! Shared layout model (LAY-001, LAY-002, LAY §2).

use serde::{Deserialize, Serialize};

use crate::strings::StringId;

mod io;
pub mod registry;

pub use io::{Error, read, validate, validate_layout, write};

/// Package format version for layout assets (LAY-001, PKG-091).
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_NODES: usize = 4096;
pub const MAX_DEPTH: usize = 16;
pub const MAX_RECT_COORD: i32 = 16_384;

/// A rectangle in authored pixels, in left, top, right, bottom order (LAY-002).
pub type Rect = [i32; 4];

/// The authored design size and root of a layout (LAY-001).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Layout {
    pub format: u32,
    pub design_size: [u32; 2],
    pub root: LayoutNode,
}

/// Common layout properties and kind-specific data for one node (LAY-002).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutNode {
    #[serde(flatten)]
    pub kind: NodeKind,
    pub id: String,
    pub rect: Rect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drag: Option<Rect>,
    pub role: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<TextValue>,
    pub sounds: NodeSounds,
    pub resident: Residency,
    pub hidden: bool,
    /// Child nodes in back-to-front drawing order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<LayoutNode>,
}

impl LayoutNode {
    /// Find a direct child by control ID (LAY-030). The last matching child wins.
    #[must_use]
    pub fn find_child(&self, id: &str) -> Option<&Self> {
        let lowercase = (!id.is_ascii()).then(|| id.to_lowercase());
        let key = lowercase.as_deref().unwrap_or(id);
        self.children.iter().rev().find(|child| {
            if child.id.is_ascii() {
                child.id.eq_ignore_ascii_case(key)
            } else {
                child.id.to_lowercase().eq_ignore_ascii_case(key)
            }
        })
    }

    /// Resolve a sequence of direct-child IDs starting at this node.
    #[must_use]
    pub fn find_path<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Option<&Self> {
        ids.into_iter().try_fold(self, Self::find_child)
    }

    /// A button's hit rectangle, with the node rectangle as its default.
    #[must_use]
    pub fn button_hit_rect(&self) -> Option<Rect> {
        match self.kind {
            NodeKind::Button { hit, .. } => Some(hit.unwrap_or(self.rect)),
            _ => None,
        }
    }
}

/// Content text is either a string identifier or an explicitly marked literal (LAY-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TextValue {
    Id(#[serde(with = "io::string_id")] StringId),
    Literal(#[serde(with = "io::literal")] String),
}

/// Sound asset references for a layout node (LAY-002).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSounds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typing: Option<String>,
}

/// Texture lifetime policy for a layout node (LAY-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Residency {
    #[default]
    OnOpen,
    Always,
    Linger,
}

/// Node kinds and their authored properties (LAY-002, LAY §2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeKind {
    Window {
        #[serde(default)]
        styles: Vec<WindowStyle>,
    },
    Image {
        #[serde(skip_serializing_if = "Option::is_none")]
        texture: Option<String>,
        #[serde(default)]
        uv: [f32; 4],
        #[serde(default)]
        animated: bool,
        #[serde(default)]
        fps: f32,
    },
    Button {
        #[serde(default)]
        mode: ButtonMode,
        #[serde(skip_serializing_if = "Option::is_none")]
        hit: Option<Rect>,
    },
    Static,
    Area {
        area_kind: AreaKind,
    },
    Text(Text),
    Entry(Entry),
    List {
        font: Font,
        #[serde(default = "io::white")]
        row_colour: u32,
    },
    /// Images: role 0 the background, role 1 the fill, role 2 the trail (optional; UIS-036, Q-2514).
    Progress {
        #[serde(default)]
        direction: FillDirection,
    },
    Slider {
        #[serde(default)]
        vertical: bool,
    },
    Scrollbar {
        #[serde(default)]
        vertical: bool,
    },
    Tree,
    TreeNode,
    Tooltip,
}

/// The named styles accepted on windows (LAY-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowStyle {
    AlwaysOnTop,
    NeverFocus,
    HidesOthers,
    KeepOnHideAll,
    PassesEscape,
    IgnoresEscape,
    HideOnMove,
    DockLeft,
    DockRight,
    ExclusiveMouse,
}

/// A button's authored mode (LAY §2, UIS-030).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonMode {
    #[default]
    Push,
    Toggle,
}

/// An area's profile name or numeric identifier (LAY §2, UIS-031).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AreaKind {
    Name(String),
    Number(u16),
}

/// Font role, point size and face selection (LAY-011).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Font {
    pub role: String,
    pub size: f32,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
}

/// Authored text properties shared by text and entry nodes (LAY §2, LAY-012).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub font: Font,
    /// Packed ARGB.
    #[serde(default = "io::white")]
    pub colour: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextValue>,
    #[serde(default)]
    pub line_spacing: i32,
    #[serde(default)]
    pub single_line: bool,
    #[serde(default)]
    pub align: HorizontalAlign,
    #[serde(default)]
    pub valign: VerticalAlign,
    #[serde(default)]
    pub shadow: bool,
}

/// Authored entry options (LAY §2, UIS-034).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "io::EntryFields")]
pub struct Entry {
    #[serde(flatten)]
    pub text: Text,
    pub password: bool,
    pub digits: bool,
    pub multi_line: bool,
    pub auto_scroll: bool,
    pub replace_on_first_key: bool,
    pub max_bytes: u16,
}

/// Horizontal alignment for single-line text (LAY-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalAlign {
    #[default]
    Left,
    Centre,
    Right,
}

/// Vertical alignment for single-line text (LAY-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    #[default]
    Top,
    Middle,
    Bottom,
}

/// Direction of a progress indicator's fill (LAY §2, UIS-036).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillDirection {
    #[default]
    Right,
    Left,
    Down,
    Up,
}
