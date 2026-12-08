//! Cursor states and standard shapes shared by profiles and UI (UIS-071, UIS-072).

/// A platform cursor shape, or a hidden cursor for the image mode (UIS-070, PLAT-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Default,
    Pointer,
    Text,
    Crosshair,
    Move,
    Wait,
    Progress,
    Help,
    NotAllowed,
    Grab,
    Grabbing,
    ResizeHorizontal,
    ResizeVertical,
    ResizeDiagonalNeSw,
    ResizeDiagonalNwSe,
    ZoomIn,
    ZoomOut,
    Hidden,
}

impl CursorShape {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "default" => Self::Default,
            "pointer" => Self::Pointer,
            "text" => Self::Text,
            "crosshair" => Self::Crosshair,
            "move" => Self::Move,
            "wait" => Self::Wait,
            "progress" => Self::Progress,
            "help" => Self::Help,
            "not_allowed" => Self::NotAllowed,
            "grab" => Self::Grab,
            "grabbing" => Self::Grabbing,
            "resize_horizontal" => Self::ResizeHorizontal,
            "resize_vertical" => Self::ResizeVertical,
            "resize_diagonal_ne_sw" => Self::ResizeDiagonalNeSw,
            "resize_diagonal_nw_se" => Self::ResizeDiagonalNwSe,
            "zoom_in" => Self::ZoomIn,
            "zoom_out" => Self::ZoomOut,
            _ => return None,
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum CursorState {
    #[default]
    Normal,
    Click,
    Attack,
    Repair,
    Repairing,
    SkillTarget,
    SkillPicked,
}

impl CursorState {
    pub const FRONT_LAYOUT_IDS: [(&str, Self); 2] = [("normal", Self::Normal), ("click", Self::Click)];

    /// Direct child controls of the registry's cursor layout (UIS-070).
    pub const LAYOUT_IDS: [(&str, Self); 6] = [
        ("normal", Self::Normal),
        ("click", Self::Click),
        ("attack", Self::Attack),
        ("repair", Self::Repair),
        ("repairing", Self::Repairing),
        ("skill_target", Self::SkillTarget),
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Click => "click",
            Self::Attack => "attack",
            Self::Repair => "repair",
            Self::Repairing => "repairing",
            Self::SkillTarget => "skill_target",
            Self::SkillPicked => "skill_picked",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        if name == "skill_picked" {
            return Some(Self::SkillPicked);
        }
        Self::LAYOUT_IDS
            .iter()
            .find_map(|&(id, state)| (id == name).then_some(state))
    }
}
