//! Typed server views of the M9 tables (SKS-001 through SKS-010).

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_formats::table::{
    BindError, ColumnHandle, Elems, EnumIndex, FlagBits, ItemKind, KeyPart, Nullable, RowRef, ScalarType,
    Str, Table, Value,
};
use cs_profile::engine::skill_server::{
    CLASS_CHANGES, SKILL_EFFECTS, SKILL_PAGES, SKILL_TREES, SKILLS, STATUSES,
};

use crate::content::ContentProblem;

macro_rules! skill_flags {
    ($set:ident, $flag:ident { $($variant:ident = $name:literal),+ $(,)? }) => {
        named_values!($flag { $($variant = $name),+ });

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $set(u64);

        impl $set {
            pub fn contains(self, flag: $flag) -> bool {
                self.0 & (1 << flag as u16) != 0
            }

            pub fn iter(self) -> impl Iterator<Item = $flag> {
                $flag::VALUES.iter().copied().filter(move |&flag| self.contains(flag))
            }
        }

        impl ItemKind for $set {
            type Out<'t> = Self;
            const EXPECTED: &'static str = concat!("flags with the ", stringify!($flag), " symbols in schema order");

            fn accepts(ty: &ScalarType) -> bool {
                matches!(ty, ScalarType::Flags { values }
                    if values.iter().map(String::as_str).eq($flag::NAMES.iter().copied()))
            }

            fn read(table: &Table, bytes: &[u8]) -> Self {
                Self(FlagBits::read(table, bytes))
            }
        }
    };
}

table_enum!(Aim {
    SelfOnly = "self",
    Target = "target",
    FriendOrSelf = "friend_or_self",
    TargetOrSelf = "target_or_self",
    PartyPick = "party_pick",
    Ground = "ground",
    AroundSelf = "around_self",
    OwnStatus = "own_status",
});

table_enum!(Affects {
    SelfOnly = "self",
    Friends = "friends",
    FriendsOther = "friends_other",
    Party = "party",
    Clan = "clan",
    Npcs = "npcs",
    Enemies = "enemies",
    Everyone = "everyone",
    DeadFriends = "dead_friends",
    Owner = "owner",
});

table_enum!(RangeMode {
    Fixed = "fixed",
    Reach = "reach",
    Unlimited = "unlimited",
});

table_enum!(CastSlot {
    Main = "main",
    Background = "background",
});

table_enum!(WeaponHand {
    Either = "either",
    Right = "right",
    Left = "left",
    LeftFirst = "left_first",
});

skill_flags!(SkillFlags, SkillFlag {
    Hidden = "hidden",
    Fixed = "fixed",
    UsableSilenced = "usable_silenced",
    UsableDead = "usable_dead",
    NoQueue = "no_queue",
    NoBattleMusic = "no_battle_music",
    Extendable = "extendable",
    MeleeStrike = "melee_strike",
    LocksBackground = "locks_background",
    // SKS-035 (Q-1605): its hits roll the `hit` interruption under `strikes_and_flagged`.
    InterruptsCasts = "interrupts_casts",
});

table_enum!(Caster {
    SelfOnly = "self",
    Familiar = "familiar",
});

table_enum!(ProjectileMotion {
    Point = "point",
    Homing = "homing",
    Arc = "arc",
});

table_enum!(EffectKind {
    Strike = "strike",
    Spell = "spell",
    OverTime = "over_time",
    Status = "status",
    Cure = "cure",
    Resurrect = "resurrect",
    Warp = "warp",
    Transform = "transform",
    Taunt = "taunt",
    Wear = "wear",
    Script = "script",
    Extend = "extend",
    Familiar = "familiar",
    Summon = "summon",
    Choice = "choice",
});

table_enum!(EffectCenter {
    Aim = "aim",
    Caster = "caster",
});

table_enum!(HitMode {
    Relative = "relative",
    Absolute = "absolute",
    Always = "always",
});

table_enum!(EffectStat {
    Hp = "hp",
    Mp = "mp",
});

table_enum!(CureSide {
    Harmful = "harmful",
    Beneficial = "beneficial",
    Any = "any",
});

table_enum!(CureOverTime {
    Any = "any",
    Only = "only",
    None = "none",
});

table_enum!(SkillWarp {
    Home = "home",
    ToCaster = "to_caster",
    ToCasterAnyZone = "to_caster_any_zone",
    Jump = "jump",
});

table_enum!(FamiliarAction {
    Summon = "summon",
    Dismiss = "dismiss",
});

table_enum!(StatusRepeat {
    Replace = "replace",
    Refuse = "refuse",
    RefuseSameKind = "refuse_same_kind",
    Separate = "separate",
    KeepStronger = "keep_stronger",
});

skill_flags!(StatusStates, StatusState {
    Stunned = "stunned",
    Rooted = "rooted",
    Silenced = "silenced",
    Disarmed = "disarmed",
    Stealth = "stealth",
    Detect = "detect",
    NoCooldown = "no_cooldown",
    Invulnerable = "invulnerable",
    Blind = "blind",
    BlocksStealth = "blocks_stealth",
});

impl StatusState {
    pub(crate) fn symbol(self) -> &'static str {
        Self::NAMES.get(self as usize).copied().unwrap_or_default()
    }
}

impl StatusRepeat {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .position(|&symbol| symbol == name)
            .and_then(|index| Self::VALUES.get(index).copied())
    }
}

skill_flags!(StatusEnds, StatusEnd {
    Death = "death",
    ZoneChange = "zone_change",
    Attack = "attack",
    Cast = "cast",
    // SKS-059 (Q-1607): struck by a hostile player's strike or harmful skill.
    Struck = "struck",
    Damage = "damage",
    Move = "move",
});

table_enum!(StatusPersist {
    None = "none",
    Online = "online",
    Real = "real",
});

table_enum!(StatusCancellable {
    Never = "never",
    Beneficial = "beneficial",
    Always = "always",
});

shared_table!(Skills, Skill {
    id: u32 = "id",
    name: Str = "name",
    description: Nullable<Str> = "description",
    icon: Nullable<Str> = "icon",
    tree: Nullable<u32> = "tree",
    order: u16 = "order",
    classes: Elems<u16> = "classes",
    page: u8 = "page",
    required: u16 = "required",
    quest: Nullable<u32> = "quest",
    aim: Aim = "aim",
    affects: Affects = "affects",
    range: f32 = "range",
    range_mode: RangeMode = "range_mode",
    range_scale: f32 = "range_scale",
    aim_radius: f32 = "aim_radius",
    cast_time: f32 = "cast_time",
    cooldown: f32 = "cooldown",
    cooldown_group: u16 = "cooldown_group",
    cast_slot: CastSlot = "cast_slot",
    cast_keep: u8 = "cast_keep",
    cancel_on_move: bool = "cancel_on_move",
    mp_cost: u32 = "mp_cost",
    hp_cost: u32 = "hp_cost",
    item: Nullable<u32> = "item",
    item_count: u16 = "item_count",
    require_item: Nullable<u32> = "require_item",
    weapon: Elems<u16> = "weapon",
    weapon_any: bool = "weapon_any",
    weapon_hand: WeaponHand = "weapon_hand",
    forms: Elems<u32> = "forms",
    no_form: bool = "no_form",
    zones: Elems<u16> = "zones",
    max_targets: u16 = "max_targets",
    flight_speed: f32 = "flight_speed",
    projectile_count: u8 = "projectile_count",
    projectile_spread: f32 = "projectile_spread",
    cast_action: Nullable<Str> = "cast_action",
    release_action: Nullable<Str> = "release_action",
    stretch: bool = "stretch",
    flags: SkillFlags = "flags",
    caster: Caster = "caster",
    familiar_kinds: Elems<u16> = "familiar_kinds",
    familiar_auto: bool = "familiar_auto",
    cast_effect: Nullable<u32> = "cast_effect",
    cast_joints: Elems<i16> = "cast_joints",
    release_effect: Nullable<u32> = "release_effect",
    release_joint: i16 = "release_joint",
    projectile_effect: Nullable<u32> = "projectile_effect",
    projectile_joint: i16 = "projectile_joint",
    projectile_motion: ProjectileMotion = "projectile_motion",
    projectile_speed: f32 = "projectile_speed",
    target_effect: Nullable<u32> = "target_effect",
    target_joint: i16 = "target_joint",
    target_ground: bool = "target_ground",
    shakes: bool = "shakes",
});

shared_table!(SkillEffects, SkillEffect, composite {
    skill: u32 = "skill",
    order: u32 = "order",
    kind: EffectKind = "kind",
    after_hit: bool = "after_hit",
    radius: f32 = "radius",
    center: EffectCenter = "center",
    affects: Nullable<Affects> = "affects",
    amount: i32 = "amount",
    percent: u16 = "percent",
    hit_percent: u16 = "hit_percent",
    hit_mode: HitMode = "hit_mode",
    element: u8 = "element",
    stat: EffectStat = "stat",
    total: i32 = "total",
    duration: f32 = "duration",
    interval: f32 = "interval",
    status: Nullable<u32> = "status",
    beneficial: Nullable<bool> = "beneficial",
    form: Nullable<u32> = "form",
    cure_side: CureSide = "cure_side",
    cure_statuses: Elems<u16> = "cure_statuses",
    cure_over_time: CureOverTime = "cure_over_time",
    cure_max: u8 = "cure_max",
    hp_percent: u8 = "hp_percent",
    mp_percent: u8 = "mp_percent",
    experience_percent: u8 = "experience_percent",
    target_item: Nullable<u32> = "target_item",
    target_item_count: u16 = "target_item_count",
    min_level: u16 = "min_level",
    warp: SkillWarp = "warp",
    jump_radius: f32 = "jump_radius",
    rule: Nullable<Str> = "rule",
    familiar_action: Nullable<FamiliarAction> = "familiar_action",
    companion: Nullable<u16> = "companion",
    choice_list: Nullable<u16> = "choice_list",
});

shared_table!(Statuses, Status {
    id: u32 = "id",
    key: Str = "key",
    name: Nullable<Str> = "name",
    icon: Nullable<Str> = "icon",
    slot: Nullable<u16> = "slot",
    repeat: StatusRepeat = "repeat",
    repeat_friendly: Nullable<StatusRepeat> = "repeat_friendly",
    max_instances: u8 = "max_instances",
    states: StatusStates = "states",
    detect_range: f32 = "detect_range",
    ends_on: StatusEnds = "ends_on",
    persist: StatusPersist = "persist",
    cancellable: StatusCancellable = "cancellable",
    npc_effect: bool = "npc_effect",
    shown: bool = "shown",
    visible: bool = "visible",
    scale: f32 = "scale",
    scale_rate: f32 = "scale_rate",
    flicker: f32 = "flicker",
    effect: Nullable<u32> = "effect",
    effect_joint: i16 = "effect_joint",
    tint: Nullable<u32> = "tint",
    tint_fade: f32 = "tint_fade",
    hide_others: bool = "hide_others",
    hide_hands: bool = "hide_hands",
    start_message: Nullable<Str> = "start_message",
    end_message: Nullable<Str> = "end_message",
    layer: u8 = "layer",
});

shared_table!(SkillTrees, SkillTree {
    id: u32 = "id",
    label: Str = "label",
    description: Nullable<Str> = "description",
    classes: Elems<u16> = "classes",
    page: u8 = "page",
    button: u8 = "button",
    forms: Elems<u32> = "forms",
});

shared_table!(SkillPages, SkillPage {
    id: u32 = "id",
    key: Str = "key",
    classes: Elems<u16> = "classes",
    cap_level: bool = "cap_level",
    max: u16 = "max",
});

shared_table!(
    ClassChanges,
    ClassChange,
    composite {
        from: u32 = "from",
        to: u32 = "to",
        level: u16 = "level",
        money: u64 = "money",
        offered: bool = "offered",
        pages_reset: bool = "pages_reset",
    }
);

impl SkillEffects {
    pub fn get(&self, skill: u32, order: u8) -> Option<SkillEffect<'_>> {
        let index = self
            .table
            .find_tuple(&[KeyPart::U32(skill), KeyPart::U32(u32::from(order))])?;
        self.row(index)
    }

    /// Effects in ascending order, with an empty iterator for skills without effects.
    pub fn for_skill(&self, skill: u32) -> impl Iterator<Item = SkillEffect<'_>> {
        self.table
            .find_prefix(&[KeyPart::U32(skill)])
            .filter_map(|index| self.row(index))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusMod<'a> {
    pub value: &'a str,
    pub add: i32,
    pub percent: u16,
    pub overrides: bool,
}

impl<'a> SkillEffect<'a> {
    pub fn mods(&self) -> impl Iterator<Item = StatusMod<'a>> {
        let Some(Value::List(records)) = self.columns().get("mods") else {
            return Vec::new().into_iter().filter_map(status_mod);
        };
        records.into_iter().filter_map(status_mod)
    }
}

fn status_mod(record: Value<'_>) -> Option<StatusMod<'_>> {
    let mut fields = record.record_fields()?;
    // The engine schema fixes the field types and order. The CSTBL reader checks each cell.
    match (fields.next()?, fields.next()?, fields.next()?) {
        (("value", Value::Str(value)), ("add", Value::Int(add)), ("percent", Value::UInt(percent))) => {
            Some(StatusMod {
                value,
                add: i32::try_from(*add).ok()?,
                percent: u16::try_from(*percent).ok()?,
                overrides: matches!(fields.next(), Some(("override", Value::Bool(true)))),
            })
        }
        _ => None,
    }
}

impl Status<'_> {
    pub fn slot(&self) -> u16 {
        self.slot.unwrap_or(self.id as u16)
    }
}

impl ClassChanges {
    pub fn get(&self, from: u16, to: u16) -> Option<ClassChange<'_>> {
        let index = self
            .table
            .find_tuple(&[KeyPart::U32(u32::from(from)), KeyPart::U32(u32::from(to))])?;
        self.row(index)
    }

    pub fn from_class(&self, from: u16) -> impl Iterator<Item = ClassChange<'_>> {
        self.table
            .find_prefix(&[KeyPart::U32(u32::from(from))])
            .filter_map(|index| self.row(index))
    }
}

/// Immutable typed skill tables for one server release.
#[derive(Debug, Default)]
pub struct SkillTables {
    pub skills: Option<Skills>,
    pub effects: Option<SkillEffects>,
    pub statuses: Option<Statuses>,
    pub trees: Option<SkillTrees>,
    pub pages: Option<SkillPages>,
    pub class_changes: Option<ClassChanges>,
    /// `(skill, cooldown_group)` of every `locks_background` skill (SKS-031 step 5, Q-1262).
    pub locks_background: Vec<(u32, u16)>,
}

impl SkillTables {
    pub(crate) fn load(tables: &BTreeMap<String, Arc<Table>>, problems: &mut Vec<ContentProblem>) -> Self {
        use super::bind;
        let skills = bind(tables, SKILLS, Skills::bind, problems);
        let locks_background = skills.as_ref().map_or_else(Vec::new, |skills: &Skills| {
            skills
                .iter()
                .filter(|skill| skill.flags.contains(SkillFlag::LocksBackground))
                .map(|skill| (skill.id, skill.cooldown_group))
                .collect()
        });
        Self {
            skills,
            effects: bind(tables, SKILL_EFFECTS, SkillEffects::bind, problems),
            statuses: bind(tables, STATUSES, Statuses::bind, problems),
            trees: bind(tables, SKILL_TREES, SkillTrees::bind, problems),
            pages: bind(tables, SKILL_PAGES, SkillPages::bind, problems),
            class_changes: bind(tables, CLASS_CHANGES, ClassChanges::bind, problems),
            locks_background,
        }
    }

    pub fn status(&self, id: u16) -> Option<Status<'_>> {
        self.statuses.as_ref()?.get(u32::from(id))
    }

    pub(crate) fn status_by_key(&self, key: &str) -> Option<u16> {
        self.statuses
            .as_ref()?
            .iter()
            .find(|row| row.key == key)
            .and_then(|row| u16::try_from(row.id).ok())
    }

    pub fn page(&self, id: u8) -> Option<SkillPage<'_>> {
        self.pages.as_ref()?.get(u32::from(id))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) fn test_table(name: &str, source: &str) -> Arc<Table> {
    use cs_formats::table::{
        NoResolver,
        source::{SourceFormat, SourceOptions, compile_format},
    };

    let engine = cs_profile::engine::engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let bytes = compile_format(
        schema,
        &format!("tables/{name}.toml"),
        source.as_bytes(),
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes;
    Arc::new(Table::from_bytes_expecting(&bytes, schema).unwrap())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::content::ContentDiagnostics;
    use crate::data::validate;

    #[test]
    fn t_sks_01_checks_references_even_when_the_target_table_is_absent() {
        for (name, row, column, target) in [
            (
                SKILLS,
                "id=1\nname='skill.test'\nclasses=[7]",
                "classes[0]",
                "classes",
            ),
            (SKILLS, "id=1\nname='skill.test'\nforms=[7]", "forms[0]", "forms"),
            (
                SKILLS,
                "id=1\nname='skill.test'\ncast_effect=7",
                "cast_effect",
                "effects",
            ),
            (SKILLS, "id=1\nname='skill.test'\ntree=7", "tree", SKILL_TREES),
            (
                SKILL_TREES,
                "id=1\nlabel='tree.test'\nclasses=[7]",
                "classes[0]",
                "classes",
            ),
            (
                SKILL_TREES,
                "id=1\nlabel='tree.test'\nforms=[7]",
                "forms[0]",
                "forms",
            ),
            (
                SKILL_PAGES,
                "id=1\nkey='test'\nclasses=[7]",
                "classes[0]",
                "classes",
            ),
            (CLASS_CHANGES, "from=1\nto=7", "to", "classes"),
            (CLASS_CHANGES, "from=7\nto=1", "from", "classes"),
            (SKILL_EFFECTS, "skill=7\norder=2\nkind='strike'", "skill", SKILLS),
            (
                SKILL_EFFECTS,
                "skill=1\norder=2\nkind='status'\nstatus=7",
                "status",
                STATUSES,
            ),
            (
                SKILL_EFFECTS,
                "skill=1\norder=2\nkind='cure'\ncure_statuses=[7]",
                "cure_statuses[0]",
                STATUSES,
            ),
            (
                SKILL_EFFECTS,
                "skill=1\norder=2\nkind='transform'\nform=7",
                "form",
                "forms",
            ),
            (STATUSES, "id=1\nkey='test'\neffect=7", "effect", "effects"),
            ("npc_combat", "id=1\ncast_skill=7", "cast_skill", SKILLS),
            ("npc_combat", "id=1\nspecial_skill=7", "special_skill", SKILLS),
            ("npc_combat", "id=1\nheal_skill=7", "heal_skill", SKILLS),
        ] {
            let tables = BTreeMap::from([(name.to_owned(), test_table(name, &format!("[[row]]\n{row}\n")))]);
            let mut diagnostics = ContentDiagnostics::default();
            validate::check_table_references(&tables, &BTreeMap::new(), &mut diagnostics);
            assert!(
                diagnostics.problems.iter().any(|problem| {
                    let text = problem.to_string();
                    text.contains(&format!("tables/{name}.cstbl"))
                        && text.contains("row key ")
                        && text.contains(&format!(
                            "column {column}: missing key 7 in tables/{target}.cstbl"
                        ))
                }),
                "{name}.{column}: {:?}",
                diagnostics.problems,
            );
        }
    }

    #[test]
    fn t_sks_01_rejects_out_of_range_npc_skill_chance() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let engine = cs_profile::engine::engine_tables().unwrap();
        let profile = cs_profile::Profile::defaults(&schema, &engine);
        let tables = BTreeMap::from([(
            "npc_combat".to_owned(),
            test_table("npc_combat", "[[row]]\nid=10\nspecial_chance=10001"),
        )]);
        let mut diagnostics = ContentDiagnostics::default();
        validate::check_rows(&tables, &BTreeMap::new(), &profile, &mut diagnostics);
        assert_eq!(diagnostics.problems.len(), 1);
        let error = diagnostics.problems[0].to_string();
        assert!(error.contains("tables/npc_combat.cstbl"), "{error}");
        assert!(
            error.contains("10") && error.contains("special_chance"),
            "{error}"
        );
    }

    #[test]
    fn t_sks_01_rejects_required_effect_columns_and_duration_with_row_key() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let engine = cs_profile::engine::engine_tables().unwrap();
        let profile = cs_profile::Profile::defaults(&schema, &engine);
        for (kind, columns, expected) in [
            ("status", "", "status"),
            ("transform", "status=1", "form"),
            ("transform", "form=1", "status"),
            ("script", "", "rule"),
            ("over_time", "total=1\nduration=1", "status"),
            ("over_time", "total=1\nstatus=2\nduration=-1", "duration"),
            ("spell", "duration=-0.5", "duration"),
        ] {
            let source = format!("[[row]]\nskill=9\norder=2\nkind='{kind}'\n{columns}\n");
            let tables = BTreeMap::from([(SKILL_EFFECTS.to_owned(), test_table(SKILL_EFFECTS, &source))]);
            let mut diagnostics = ContentDiagnostics::default();
            validate::check_rows(&tables, &BTreeMap::new(), &profile, &mut diagnostics);
            assert_eq!(diagnostics.problems.len(), 1);
            let error = diagnostics.problems[0].to_string();
            assert!(error.contains("tables/skill_effects.cstbl"), "{error}");
            assert!(error.contains("(9, 2)") && error.contains(expected), "{error}");
        }
    }
}

#[cfg(test)]
mod limits {
    use super::*;
    use cs_formats::table::{
        NoResolver,
        source::{SourceFormat, SourceOptions, compile_format},
    };
    use std::fmt::Write as _;

    #[test]
    fn sks_130_effects_per_skill_are_limited_to_four() {
        let mut rows = String::new();
        for order in 0..4 {
            writeln!(rows, "[[row]]\nskill=1\norder={order}\nkind='spell'").unwrap();
        }
        assert_eq!(
            SkillEffects::bind(test_table(SKILL_EFFECTS, &rows))
                .unwrap()
                .for_skill(1)
                .count(),
            4
        );
        rows.push_str("[[row]]\nskill=1\norder=4\nkind='spell'\n");
        assert_rejected(SKILL_EFFECTS, &rows);
    }

    #[test]
    fn sks_130_skill_pages_are_limited_to_fifteen() {
        let mut rows = String::new();
        for page in 1..=15 {
            writeln!(rows, "[[row]]\nid={page}\nkey='page_{page}'").unwrap();
        }
        assert_eq!(
            SkillPages::bind(test_table(SKILL_PAGES, &rows)).unwrap().len(),
            15
        );
        rows.push_str("[[row]]\nid=16\nkey='page_16'\n");
        assert_rejected(SKILL_PAGES, &rows);
    }

    #[test]
    fn sks_130_page_maximum_is_a_u16() {
        let row = "[[row]]\nid=1\nkey='page'\n";
        let limit = test_table(SKILL_PAGES, &format!("{row}max=65535"));
        assert_eq!(SkillPages::bind(limit).unwrap().get(1).unwrap().max, u16::MAX);
        assert_rejected(SKILL_PAGES, &format!("{row}max=65536"));
    }

    fn assert_rejected(name: &str, rows: &str) {
        let engine = cs_profile::engine::engine_tables().unwrap();
        let error = compile_format(
            engine.get(name).unwrap(),
            name,
            rows.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap_err();
        assert!(
            error.iter().any(|error| error.to_string().contains(name)),
            "{error:?}"
        );
    }
}
