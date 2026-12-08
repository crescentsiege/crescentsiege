//! Looks table and base, face and hair dressing (ITM-050, ITM-051, ITM-055, ITM-071, ITM-073).

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, PoisonError};

use cs_formats::{
    character::{
        Skeleton,
        descriptor::{Character, JointNames},
    },
    table::{BindError, RowRef, Str, Table, Value},
};
use cs_profile::{EffectiveTables, Profile, ProfileSource, ProfileValue, TableOpenError};

use cs_profile::engine::looks::{DEFAULT_FACE_SLOT, DEFAULT_HAIR_SLOT, pattern_asset};

pub use cs_profile::engine::looks::{
    FACE_SLOT, HAIR_SLOT, LOOKS, MAX_LOOKS_ROWS, PART_SLOTS, PLUG_SLOTS, register_profile, register_tables,
    validate_profile, validate_table,
};

mod rows {
    use cs_formats::{
        table::{EnumIndex, Nullable, Str},
        typed_table,
    };

    typed_table! {
        pub struct Rows => LooksRow {
            id: u32 = "id",
            label: Str = "label",
            character: Str = "character",
            body: u16 = "body",
            face_pattern: Nullable<Str> = "face_pattern",
            hair_pattern: Nullable<Str> = "hair_pattern",
            radius: Nullable<f32> = "radius",
            height: Nullable<f32> = "height",
            joint_right: i16 = "joint_right",
            joint_left: i16 = "joint_left",
            joint_right_shield: i16 = "joint_right_shield",
            joint_left_shield: i16 = "joint_left_shield",
            joint_back: i16 = "joint_back",
            joint_flag: i16 = "joint_flag",
            /// Index into the schema enum (`own`, `by_height`).
            plug_scale: EnumIndex = "plug_scale",
            effect_plug: Nullable<Str> = "effect_plug",
            death_effect: Nullable<u32> = "death_effect",
            sound_move: Nullable<u32> = "sound_move",
            sound_attack: Nullable<u32> = "sound_attack",
            sound_struck: Nullable<u32> = "sound_struck",
            sound_breathe: Nullable<u32> = "sound_breathe",
            sound_death_a: Nullable<u32> = "sound_death_a",
            sound_death_b: Nullable<u32> = "sound_death_b",
            opacity: f32 = "opacity",
            remove_on_death: bool = "remove_on_death",
            selectable: bool = "selectable",
            name_always: bool = "name_always",
            turns: bool = "turns",
            walk_on: bool = "walk_on",
        }
    }
}

pub use rows::LooksRow;
use rows::Rows;

/// Error opening a compiled looks table.
#[derive(Debug, thiserror::Error)]
pub enum LooksError {
    #[error(transparent)]
    Open(#[from] TableOpenError),
    #[error("looks: {0}")]
    Columns(#[from] BindError),
    #[error("{0}")]
    Content(String),
}

/// A validated looks table. Joint validation runs when a row's skeleton is available.
#[derive(Debug)]
pub struct LooksTable {
    rows: Rows,
    warned_joints: Mutex<HashSet<u32>>,
}

impl LooksTable {
    /// Opens `tables/looks.cstbl` bytes against the effective profile schema.
    pub fn open(tables: &EffectiveTables, bytes: &[u8]) -> Result<Self, LooksError> {
        Self::bind(tables.open(LOOKS, bytes)?)
    }

    /// Reads and opens `tables/looks.cstbl` from a package or folder source.
    pub fn open_from(tables: &EffectiveTables, source: &dyn ProfileSource) -> Result<Self, LooksError> {
        Self::bind(tables.open_from(source, LOOKS)?)
    }

    fn bind(table: Table) -> Result<Self, LooksError> {
        validate_table(LOOKS, &table).map_err(LooksError::Content)?;
        Ok(Self {
            rows: Rows::bind(table)?,
            warned_joints: Mutex::default(),
        })
    }

    /// Looks up a row by its looks ID.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<LooksRow<'_>> {
        self.rows.get(id)
    }

    /// Resolves the race/class, form or template looks ID supplied by the caller (ITM-052).
    #[must_use]
    pub fn select(&self, source: LookSource) -> Option<LooksRow<'_>> {
        let id = match source {
            LookSource::Player {
                race_class_look,
                form,
                ..
            } => form.and_then(|form| form.look).or(race_class_look),
            LookSource::Npc { template_look, .. } => template_look,
        };
        self.get(id?)
    }

    /// Looks up a descriptor asset ID, returning the lowest looks ID when rows share a descriptor.
    #[must_use]
    pub fn for_character(&self, asset_id: &str) -> Option<LooksRow<'_>> {
        let column = self.rows.table().column::<Str>("character").ok()?;
        let index = column.iter().position(|character| character == asset_id)?;
        self.rows.row(index)
    }

    /// Checks the six joint overrides when the row's skeleton loads.
    ///
    /// Each invalid index is replaced by -1. One warning covers all invalid indices for a row,
    /// even if the same table loads the character again.
    #[must_use]
    pub fn resolve_joints(&self, id: u32, skeleton: &impl JointNames) -> Option<LooksJoints> {
        let row = self.get(id)?;
        let joint_count = skeleton.joint_count();
        let mut invalid = Vec::new();
        let mut resolve = |column, index| {
            if index == -1 || usize::try_from(index).is_ok_and(|index| index < joint_count) {
                index
            } else {
                invalid.push((column, index));
                -1
            }
        };
        let joints = LooksJoints {
            right: resolve("joint_right", row.joint_right),
            left: resolve("joint_left", row.joint_left),
            right_shield: resolve("joint_right_shield", row.joint_right_shield),
            left_shield: resolve("joint_left_shield", row.joint_left_shield),
            back: resolve("joint_back", row.joint_back),
            flag: resolve("joint_flag", row.joint_flag),
        };
        if !invalid.is_empty() {
            let first = self
                .warned_joints
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id);
            if first {
                tracing::warn!(looks_id = id, ?invalid, "looks joints outside skeleton, using -1");
            }
        }
        Some(joints)
    }
}

/// Joint overrides checked against a loaded skeleton. The value -1 selects the slot's fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LooksJoints {
    pub right: i16,
    pub left: i16,
    pub right_shield: i16,
    pub left_shield: i16,
    pub back: i16,
    pub flag: i16,
}

/// The two player appearance values in GST-122 order.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    pub face: Option<u32>,
    pub hair: Option<u32>,
}

/// A player's active form. Supply the current scale during the form's growth (SKC-074).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormLook {
    pub look: Option<u32>,
    pub scale: f32,
    pub keep_animations: bool,
    pub right_hand: Option<u32>,
    pub left_hand: Option<u32>,
}

impl FormLook {
    pub fn from_row(row: RowRef<'_>) -> Self {
        let number = |key| match row.get(key) {
            Some(Value::UInt(value)) => u32::try_from(value).ok(),
            _ => None,
        };
        Self {
            look: number("look"),
            scale: match row.get("scale") {
                Some(Value::F32(scale)) => scale,
                _ => 1.0,
            },
            keep_animations: matches!(row.get("keep_animations"), Some(Value::Bool(true))),
            right_hand: number("right_hand"),
            left_hand: number("left_hand"),
        }
    }
}

/// The looks and scale inputs selected by character creation or the entity's template.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LookSource {
    Player {
        race_class_look: Option<u32>,
        appearance: Appearance,
        form: Option<FormLook>,
    },
    /// Both NPCs and monsters use their template's looks and scale.
    Npc { template_look: Option<u32>, scale: f32 },
}

impl LookSource {
    pub(crate) fn scale(self) -> f32 {
        match self {
            Self::Player { form, .. } => form.map_or(1.0, |form| form.scale),
            Self::Npc { scale, .. } => scale,
        }
    }
}

/// Entity scale and scaled collision dimensions (ITM-052 to ITM-054).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookDimensions {
    pub scale: [f32; 3],
    pub radius: f32,
    pub height: f32,
}

impl LookDimensions {
    /// The entity dimensions when its looks row is absent.
    #[must_use]
    pub fn defaults(profile: &Profile) -> Self {
        Self {
            scale: [1.0; 3],
            radius: profile.float("character.default_radius").unwrap_or(1.0) as f32,
            height: profile.float("character.default_height").unwrap_or(1.8) as f32,
        }
    }
}

impl LooksRow<'_> {
    /// Combines descriptor and entity scale. Both dimensions use the vertical scale.
    #[must_use]
    pub fn dimensions(
        &self,
        descriptor: &Character,
        skeleton: &Skeleton,
        entity_scale: f32,
    ) -> LookDimensions {
        let scale = descriptor.scale.map(|axis| axis * entity_scale);
        let y = scale[1];
        LookDimensions {
            scale,
            radius: self.radius.unwrap_or_else(|| skeleton.radius()) * y,
            height: self
                .height
                .map_or_else(|| skeleton.height(y), |height| height * y),
        }
    }

    /// Returns asset IDs by slot for the unequipped outfit. The caller provides the descriptor named
    /// by this row and can use `looks.part_slots` for draw order.
    ///
    /// A missing appearance number or null pattern keeps the default part. A number above 99
    /// empties that slot if its pattern is present.
    #[must_use]
    pub fn dress_parts(
        &self,
        descriptor: &Character,
        profile: &Profile,
        face: Option<u32>,
        hair: Option<u32>,
    ) -> BTreeMap<String, String> {
        let mut parts = descriptor.parts.clone();
        self.apply_appearance(&mut parts, profile, Appearance { face, hair }, false);
        parts
    }

    pub(crate) fn apply_appearance(
        &self,
        parts: &mut BTreeMap<String, String>,
        profile: &Profile,
        appearance: Appearance,
        helmet: bool,
    ) {
        for (slot, pattern, number) in [
            (
                profile.str(FACE_SLOT).unwrap_or(DEFAULT_FACE_SLOT),
                self.face_pattern,
                appearance.face,
            ),
            (
                profile.str(HAIR_SLOT).unwrap_or(DEFAULT_HAIR_SLOT),
                self.hair_pattern,
                appearance.hair.filter(|_| !helmet),
            ),
        ] {
            if let (Some(pattern), Some(number)) = (pattern, number) {
                if let Some(asset) = pattern_asset(pattern, number) {
                    parts.insert(slot.to_owned(), asset);
                } else {
                    parts.remove(slot);
                }
            }
        }
    }
}

/// Orders the outfit's named parts for draw. Descriptor-only slots follow in byte order (ITM-055).
#[must_use]
pub fn parts_in_draw_order<'a>(
    parts: &'a BTreeMap<String, String>,
    profile: &Profile,
) -> Vec<(&'a str, &'a str)> {
    let slots = profile.list(PART_SLOTS).unwrap_or_default();
    let mut ordered: Vec<_> = parts
        .iter()
        .map(|(slot, part)| (slot.as_str(), part.as_str()))
        .collect();
    ordered.sort_by_key(|&(slot, _)| {
        let index = slots
            .iter()
            .position(|value| matches!(value, ProfileValue::Str(name) if name == slot));
        (index.unwrap_or(usize::MAX), slot)
    });
    ordered
}

#[cfg(test)]
mod outfit_tests;
