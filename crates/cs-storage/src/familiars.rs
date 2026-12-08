//! Item-bound companion records (FMS-010, FMS-013).

use crate::{CharId, InventorySlot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamiliarRecord {
    pub serial: u64,
    pub kind: u16,
    pub name: String,
    pub name_key: String,
    pub level: u16,
    pub experience: u64,
    pub satiety: u16,
    pub hp: u32,
    pub mp: u32,
    pub stance: Option<String>,
    pub holder: Option<CharId>,
    pub created_at: i64,
    pub died_at: Option<i64>,
    pub summon_at_login: bool,
    pub has_contents: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamiliarWrite {
    pub record: FamiliarRecord,
    /// Enforce folded name uniqueness in the same transaction as the write.
    pub unique_name: bool,
    /// Replace the companion places when present. The area id is supplied on read.
    pub places: Option<Vec<InventorySlot>>,
}
