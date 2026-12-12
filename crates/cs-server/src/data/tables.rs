//! Typed column bindings for compiled tables shared with the content bundle.

use std::sync::Arc;

use cs_formats::table::{
    BindError, ColumnHandle, Elems, EnumIndex, FlagBits, ItemKind, Nullable, RowRef, ScalarType, Str, Table,
};

macro_rules! named_values {
    ($name:ident { $($variant:ident = $symbol:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u16)]
        pub enum $name {
            $($variant,)+
        }

        impl $name {
            const NAMES: &'static [&'static str] = &[$($symbol,)+];
            const VALUES: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

macro_rules! table_enum {
    ($name:ident { $first:ident = $first_name:literal $(, $variant:ident = $symbol:literal)* $(,)? }) => {
        named_values!($name { $first = $first_name $(, $variant = $symbol)* });

        impl ItemKind for $name {
            type Out<'t> = Self;
            const EXPECTED: &'static str = concat!("enum with the ", stringify!($name), " symbols in schema order");

            fn accepts(ty: &ScalarType) -> bool {
                matches!(ty, ScalarType::Enum { values }
                    if values.iter().map(String::as_str).eq(Self::NAMES.iter().copied()))
            }

            fn read(table: &Table, bytes: &[u8]) -> Self {
                let index = usize::from(EnumIndex::read(table, bytes));
                // The table reader validates every enum index before this binding is used.
                Self::VALUES.get(index).copied().unwrap_or(Self::$first)
            }
        }
    };
}

table_enum!(NpcKind { Npc = "npc", Monster = "monster" });

table_enum!(Aggression {
    Peaceful = "peaceful",
    Passive = "passive",
    PassiveFamily = "passive_family",
    Aggressive = "aggressive",
});

table_enum!(AttackStyle { Melee = "melee", Ranged = "ranged" });

table_enum!(NpcFeature {
    Board = "board",
    Election = "election",
    Treasury = "treasury",
    CastleGuard = "castle_guard",
    CastleAdmin = "castle_admin",
    Cloaks = "cloaks",
    Arenas = "arenas",
    MapVote = "map_vote",
});

table_enum!(NpcTalk {
    Auto = "auto",
    Event = "event",
    Quests = "quests",
    ClassChange = "class_change",
    WarpList = "warp_list",
    Action = "action",
    None = "none",
});

named_values!(NpcFlag {
    Boss = "boss",
    Guard = "guard",
    Healer = "healer",
    Object = "object",
    Invulnerable = "invulnerable",
    GridChase = "grid_chase",
    StrikeWhileTracing = "strike_while_tracing",
    FightInRange = "fight_in_range",
    IgnorePlayers = "ignore_players",
    RangedInOuterRange = "ranged_in_outer_range",
    ReserveSlot = "reserve_slot",
});

/// Set of behaviour switches from the combat row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NpcFlags(u64);

impl NpcFlags {
    pub fn contains(self, flag: NpcFlag) -> bool {
        self.0 & (1 << flag as u16) != 0
    }

    pub fn iter(self) -> impl Iterator<Item = NpcFlag> {
        NpcFlag::VALUES
            .iter()
            .copied()
            .filter(move |&flag| self.contains(flag))
    }
}

impl ItemKind for NpcFlags {
    type Out<'t> = Self;
    const EXPECTED: &'static str = "flags with the NpcFlag symbols in schema order";

    fn accepts(ty: &ScalarType) -> bool {
        matches!(ty, ScalarType::Flags { values }
            if values.iter().map(String::as_str).eq(NpcFlag::NAMES.iter().copied()))
    }

    fn read(table: &Table, bytes: &[u8]) -> Self {
        Self(FlagBits::read(table, bytes))
    }
}

/// Binds a column that the table's schema may not have yet: absent reads as `None`; present with
/// another type or nullability is an error like any other column's.
fn optional_handle<C: cs_formats::table::Bindable>(
    table: &Table,
    name: &str,
) -> Result<Option<ColumnHandle<C>>, BindError> {
    match table.handle::<C>(name) {
        Ok(handle) => Ok(Some(handle)),
        Err(BindError::NoColumn(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

macro_rules! shared_table {
    (
        $table:ident, $row:ident $(, $key:ident)? { $($field:ident : $ty:ty = $name:literal),+ $(,)? }
        $(optional { $($ofield:ident : $oty:ty = $oname:literal),+ $(,)? })?
    ) => {
        #[derive(Debug)]
        pub struct $table {
            table: Arc<Table>,
            $($field: ColumnHandle<$ty>,)+
            $($($ofield: Option<ColumnHandle<$oty>>,)+)?
        }

        #[derive(Debug, Clone, Copy)]
        pub struct $row<'a> {
            row: RowRef<'a>,
            $(pub $field: <$ty as cs_formats::table::Bindable>::Out<'a>,)+
            $($(
                #[doc = concat!("`", $oname, "`; `None` when the table's schema has no such column.")]
                pub $ofield: Option<<$oty as cs_formats::table::Bindable>::Out<'a>>,
            )+)?
        }

        impl $table {
            pub(super) fn bind(table: Arc<Table>) -> Result<Self, BindError> {
                Ok(Self {
                    $($field: table.handle::<$ty>($name)?,)+
                    $($($ofield: optional_handle::<$oty>(&table, $oname)?,)+)?
                    table,
                })
            }

            shared_table!(@lookup $row $(, $key)?);

            pub fn row(&self, index: usize) -> Option<$row<'_>> {
                self.table.row(index).map(|row| self.read(row))
            }

            pub fn iter(&self) -> impl ExactSizeIterator<Item = $row<'_>> {
                self.table.rows().map(|row| self.read(row))
            }

            pub fn len(&self) -> usize {
                self.table.len()
            }

            pub fn is_empty(&self) -> bool {
                self.table.is_empty()
            }

            fn read<'a>(&'a self, row: RowRef<'a>) -> $row<'a> {
                $row {
                    row,
                    $($field: self.$field.read(&self.table, row.index()),)+
                    $($($ofield: self.$ofield.map(|column| column.read(&self.table, row.index())),)+)?
                }
            }
        }

        impl<'a> $row<'a> {
            /// Named access to every column, including profile extensions.
            pub fn columns(&self) -> RowRef<'a> {
                self.row
            }
        }
    };
    (@lookup $row:ident) => {
        pub fn get(&self, key: u32) -> Option<$row<'_>> {
            self.table.get(key).map(|row| self.read(row))
        }
    };
    (@lookup $row:ident, composite) => {};
}

shared_table!(NpcTemplates, NpcTemplate {
    id: u32 = "id",
    name: Nullable<Str> = "name",
    kind: NpcKind = "kind",
    r#type: u8 = "type",
    look: Nullable<u32> = "look",
    scale: f32 = "scale",
    marker_class: u8 = "marker_class",
    title: Nullable<Str> = "title",
    nation: u8 = "nation",
    level: u16 = "level",
    walk_speed: f32 = "walk_speed",
    run_speed: f32 = "run_speed",
    body_radius: f32 = "body_radius",
    weapon_right: Nullable<u32> = "weapon_right",
    weapon_left: Nullable<u32> = "weapon_left",
    zone_object: Nullable<u32> = "zone_object",
    attackable: bool = "attackable",
} optional {
    // SVD-001 (Q-1561). Optional until the engine schema declares it; a profile may add it (TBL-010).
    reach_radius: Nullable<f32> = "reach_radius",
});

impl NpcTemplate<'_> {
    /// WLD-080 (Q-1561): the radius players' strikes measure to, also sent as
    /// `EntitySpawn.reach_radius`: the template's `reach_radius`, else its `body_radius` (SVD-001).
    /// The NPC's own chase and reach (WLD-056, WLD-060) keep `body_radius`.
    pub fn strike_radius(&self) -> f32 {
        self.reach_radius.flatten().unwrap_or(self.body_radius)
    }
}

impl NpcTemplates {
    /// Q-1749: the lowest-id template whose `type` is `npc_type`, the one whose `talk`, `menu`,
    /// `shop` and `service` columns route an NPC assigned that type. None when no template
    /// carries it.
    pub fn type_template(&self, npc_type: u8) -> Option<u32> {
        self.iter()
            .filter(|template| template.r#type == npc_type)
            .map(|template| template.id)
            .min()
    }
}

shared_table!(NpcCombatTable, NpcCombat {
    id: u32 = "id",
    hp_max: u32 = "hp_max",
    mp_max: u32 = "mp_max",
    attack: i32 = "attack",
    defence: i32 = "defence",
    accuracy: i32 = "accuracy",
    evasion: i32 = "evasion",
    attack_interval: f32 = "attack_interval",
    attack_range: f32 = "attack_range",
    cast_time: f32 = "cast_time",
    search_range: f32 = "search_range",
    chase_range: f32 = "chase_range",
    idle_time: f32 = "idle_time",
    aggression: Aggression = "aggression",
    family: u16 = "family",
    attack_style: AttackStyle = "attack_style",
    flags: NpcFlags = "flags",
    experience: u64 = "experience",
    menu: Nullable<u16> = "menu",
    shop: Nullable<u32> = "shop",
    service: Nullable<u16> = "service",
    feature: Nullable<NpcFeature> = "feature",
    talk: NpcTalk = "talk",
    talk_arg: u32 = "talk_arg",
    quest_text: Nullable<Str> = "quest_text",
    dialogue_title: Nullable<Str> = "dialogue_title",
    repair_percent: u16 = "repair_percent",
    drop_table: Nullable<u32> = "drop_table",
    money_min: u64 = "money_min",
    money_max: u64 = "money_max",
    cast_skill: Nullable<u32> = "cast_skill",
    special_skill: Nullable<u32> = "special_skill",
    special_chance: u16 = "special_chance",
    special_area: bool = "special_area",
    special_delay: f32 = "special_delay",
    heal_skill: Nullable<u32> = "heal_skill",
});

shared_table!(RespawnPoints, RespawnPoint {
    id: u32 = "id",
    zone: u32 = "zone",
    nation: u8 = "nation",
    to_zone: Nullable<u32> = "to_zone",
    area: Elems<f32> = "area",
    whole_metres: bool = "whole_metres",
    heading: Nullable<f32> = "heading",
});

shared_table!(
    Levels,
    Level {
        // TBL-004 stores the narrow level key as a bounded u32.
        level: u32 = "level",
        experience: u64 = "experience",
    }
);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use cs_formats::table::{ColumnDef, FloatType, KeyRef, Lookup, Schema, source};
    use cs_profile::engine::{engine_tables, npcs::NPC_TEMPLATES};

    use super::*;

    const FILE: &str = "tables/npc_templates.toml";

    /// `reach_radius` as SVD-001 declares it: f32, 0–100 m, nullable, default null.
    fn declared() -> ColumnDef {
        ColumnDef::scalar(
            "reach_radius",
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(0.0),
                max: Some(100.0),
            },
        )
        .nullable()
    }

    /// `npc_templates` compiled from `rows` under the engine's columns with `reach_radius` as
    /// `column` (`None`: no such column).
    fn templates(column: Option<ColumnDef>, rows: &str) -> Result<Arc<Table>, String> {
        let engine = engine_tables().unwrap();
        let mut columns: Vec<ColumnDef> = engine
            .get(NPC_TEMPLATES)
            .unwrap()
            .columns()
            .iter()
            .filter(|column| column.name != "reach_radius")
            .cloned()
            .collect();
        columns.extend(column);
        let schema = Schema::new(columns).unwrap();
        let compiled = source::compile_with_schema(
            &schema,
            FILE,
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .map_err(|errors| format!("{errors:?}"))?;
        Ok(Arc::new(Table::from_bytes(&compiled.bytes).unwrap()))
    }

    /// SVD-001, WLD-080 (Q-1561): the radius players' strikes measure to is the template's
    /// `reach_radius`, else (null, or a schema without the column) its `body_radius`, which stays
    /// the template's own radius.
    #[test]
    fn q_1561_strike_radius_is_the_reach_radius_else_the_body_radius() {
        let rows = "[[row]]\nid = 1\nbody_radius = 0.5\nreach_radius = 4.0\n[[row]]\nid = 2\nbody_radius = 0.75\n\
                    [[row]]\nid = 3\n";
        let bound = NpcTemplates::bind(templates(Some(declared()), rows).unwrap()).unwrap();
        let radii = |id| {
            let row = bound.get(id).unwrap();
            (row.reach_radius, row.body_radius, row.strike_radius())
        };
        assert_eq!(radii(1), (Some(Some(4.0)), 0.5, 4.0));
        assert_eq!(radii(2), (Some(None), 0.75, 0.75));
        assert_eq!(radii(3), (Some(None), 0.5, 0.5));

        let rows = "[[row]]\nid = 1\nbody_radius = 0.5\n";
        let without = NpcTemplates::bind(templates(None, rows).unwrap()).unwrap();
        let row = without.get(1).unwrap();
        assert_eq!((row.reach_radius, row.strike_radius()), (None, 0.5));
    }

    /// Q-1749: an assigned type routes by the lowest-id template of that type, whatever the
    /// row order; a type no template carries has none.
    #[test]
    fn q_1749_type_template_is_the_lowest_id_template_of_the_type() {
        let rows = "[[row]]\nid = 9\ntype = 11\n[[row]]\nid = 4\ntype = 11\n[[row]]\nid = 2\ntype = 7\n\
                    [[row]]\nid = 6\n";
        let bound = NpcTemplates::bind(templates(Some(declared()), rows).unwrap()).unwrap();
        assert_eq!(bound.type_template(11), Some(4));
        assert_eq!(bound.type_template(7), Some(2));
        assert_eq!(bound.type_template(0), Some(6));
        assert_eq!(bound.type_template(12), None);
    }

    /// SVD-001: a `reach_radius` outside 0–100 m is refused when the table is compiled, naming
    /// the file and the column; a column of another type is refused when the server binds it.
    #[test]
    fn q_1561_reach_radius_out_of_range_or_mistyped_is_refused() {
        for value in ["100.5", "-0.5"] {
            let rows = format!("[[row]]\nid = 1\nreach_radius = {value}\n");
            let error = templates(Some(declared()), &rows).unwrap_err();
            assert!(
                error.contains(FILE) && error.contains("reach_radius"),
                "{value}: {error}"
            );
        }
        for value in ["0.0", "100.0"] {
            let rows = format!("[[row]]\nid = 1\nreach_radius = {value}\n");
            assert!(templates(Some(declared()), &rows).is_ok(), "{value}");
        }
        let mistyped = ColumnDef::scalar("reach_radius", ScalarType::int(cs_formats::table::IntType::U32));
        let table = templates(Some(mistyped.nullable()), "[[row]]\nid = 1\n").unwrap();
        assert!(matches!(
            NpcTemplates::bind(table),
            Err(BindError::WrongType { ref column, .. }) if column == "reach_radius"
        ));
    }

    /// SVD-001: the server's own load check refuses a `reach_radius` outside 0–100 m that a
    /// profile's wider column let through, and passes null and in-range values.
    #[test]
    fn q_1561_load_check_reports_a_reach_radius_outside_0_to_100() {
        let unbounded = ColumnDef::scalar("reach_radius", ScalarType::float(FloatType::F32)).nullable();
        let rows = "[[row]]\nid = 1\nreach_radius = 150.0\n[[row]]\nid = 2\nreach_radius = -1.0\n\
                    [[row]]\nid = 3\nreach_radius = 100.0\n[[row]]\nid = 4\nreach_radius = 0.0\n[[row]]\nid = 5\n";
        let table = templates(Some(unbounded), rows).unwrap();
        let mut problems = Vec::new();
        for row in table.rows() {
            super::super::validate::check_template_row(row, &mut problems);
        }
        let messages: Vec<String> = problems.iter().map(ToString::to_string).collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        for (message, key) in messages.iter().zip(["row key 1,", "row key 2,"]) {
            assert!(
                message.contains("npc_templates")
                    && message.contains(key)
                    && message.contains("reach_radius"),
                "{message}"
            );
        }
    }

    #[test]
    fn npc_symbols_must_follow_the_schema_order() {
        assert!(NpcKind::accepts(&ScalarType::enumeration(NpcKind::NAMES)));
        assert!(!NpcKind::accepts(&ScalarType::enumeration(&["monster", "npc"])));

        let mut flags = NpcFlag::NAMES.to_vec();
        assert!(NpcFlags::accepts(&ScalarType::flags(&flags)));
        flags.swap(0, 1);
        assert!(!NpcFlags::accepts(&ScalarType::flags(&flags)));
    }
}
