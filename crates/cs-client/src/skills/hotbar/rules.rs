use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use cs_formats::table::{RowRef, Value as Column};
use cs_script::{ScriptHost, Value, View};
use cs_world::entities::{Entity, SocialClan};

use super::{contains, integer, nonempty, state};
use crate::{
    items::core::{Copy, Data},
    session::messages::{EntityId, ServerMessage, StatusEntry},
    skills::window::{rules as views, stat_values},
};

#[derive(Debug, Default)]
pub(crate) struct RuleContext {
    pub host: Option<Arc<Mutex<ScriptHost>>>,
    pub pages: BTreeMap<u8, u16>,
    free: u16,
    statuses: BTreeMap<u32, StatusEntry>,
    /// The local journal's completed quests, as the skill window holds them.
    pub quests: BTreeSet<u32>,
    pub state: u32,
    /// Whether the own entity moves (WLD-110 `posture`), as `follow` last saw it.
    pub moving: bool,
    /// The own entity's displayed position, as `follow` last saw it.
    pub position: Option<[f32; 3]>,
    pub mp: u32,
    pub mp_max: u32,
    pub hp_max: u32,
    pub own: Option<EntityId>,
    /// The own entity's name (WLD-110 `name`), as `follow` last saw it.
    pub name: Option<String>,
    /// The own entity's clan (WLD-110 `clan`), as `follow` last saw it.
    pub clan: Option<SocialClan>,
    pub zone: u16,
}

impl RuleContext {
    /// Follows the own entity: its ID, name, clan, state bits, movement and position, the sources the use check
    /// reads them from. The own entity's state and movement change with the local mover each frame, not only with
    /// server messages, so the front calls this both ways; the name and clan are copied only when they change.
    pub(crate) fn follow(&mut self, own: Option<&Entity>) {
        self.own = own.map(|own| own.id);
        self.state = own.map_or(0, |own| own.state);
        self.moving = own.is_some_and(views::moving);
        self.position = own.map(|own| own.motion.displayed.position.to_array());
        let name = own.map(|own| own.name.as_str());
        if self.name.as_deref() != name {
            self.name = name.map(str::to_owned);
        }
        let clan = own.and_then(views::entity_clan);
        if self.clan.as_ref() != clan {
            self.clan = clan.cloned();
        }
    }

    pub(crate) fn observe(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::SkillPoints { free, pages, .. } => {
                self.free = *free;
                self.pages = pages.iter().map(|page| (page.page, page.points)).collect();
            }
            ServerMessage::StatusUpdate { full, set, removed } => {
                if *full {
                    self.statuses.clear();
                }
                for instance in removed {
                    self.statuses.remove(instance);
                }
                self.statuses
                    .extend(set.iter().map(|entry| (entry.instance, *entry)));
            }
            ServerMessage::ZoneChange { .. } => self.statuses.clear(),
            ServerMessage::SelfStats {
                mp, mp_max, hp_max, ..
            } => {
                self.mp = *mp;
                self.mp_max = *mp_max;
                self.hp_max = *hp_max;
            }
            _ => {}
        }
    }

    pub(crate) fn has_status_state(
        &self,
        tables: &BTreeMap<String, cs_formats::table::Table>,
        name: &str,
    ) -> bool {
        tables.get("statuses").is_some_and(|table| {
            self.statuses.values().any(|entry| {
                matches!(table.get(u32::from(entry.status)).and_then(|row| row.get("states")),
                    Some(Column::Flags(flags)) if flags.contains(name))
            })
        })
    }

    /// WLD-110's character view for SKS-110's shared rules. `inventory` is the local copy where the caller has
    /// it; without it `equipment` and `carried_counts` are empty, as WLD-140 gives an unavailable collection.
    fn character(&self, data: &Data<'_>, inventory: Option<&Copy>) -> Value {
        let player = data.player;
        let empty = || Value::map(BTreeMap::<String, Value>::new());
        let (equipment, carried) = inventory.map_or_else(
            || (empty(), empty()),
            |copy| {
                (
                    views::equipment(data, views::worn(data, copy, |_| None)),
                    views::counts_value(&views::carried_counts(data, copy)),
                )
            },
        );
        Value::View(View::new([
            ("id", Value::Int(self.own.unwrap_or_default().into())),
            ("name", self.name.as_deref().map_or(Value::Nil, Value::str)),
            ("kind", Value::enum_name("player")),
            ("level", Value::Int(player.level.into())),
            ("nation", Value::Int(player.nation.into())),
            ("race", Value::Int(player.race.into())),
            ("class", Value::Int(player.class.into())),
            ("hp", Value::Int(player.hp.into())),
            ("hp_max", Value::Int(self.hp_max.max(player.hp).max(1).into())),
            ("mp", Value::Int(self.mp.into())),
            ("mp_max", Value::Int(self.mp_max.max(self.mp).into())),
            ("zone", Value::Int(self.zone.max(1).into())),
            ("position", self.position.map_or(Value::Nil, views::position)),
            ("gm", Value::Int(i64::from(self.state & state::GM != 0))),
            ("protected", Value::Bool(self.state & state::PROTECTED != 0)),
            ("posture", views::posture(self.state, self.moving)),
            ("stats", Value::map(stat_values(data))),
            ("base_stats", views::base_stats(self.free)),
            // WLD-110's pre-modifier `derive_stats` values never reach the client; `SelfStats` carries modified ones.
            ("base_values", Value::map(Vec::<(String, Value)>::new())),
            ("equipment", equipment),
            (
                "form",
                if player.form == 0 {
                    Value::Nil
                } else {
                    Value::Int(player.form.into())
                },
            ),
            (
                "skill_pages",
                views::skill_pages(self.pages.iter().map(|(&page, &points)| (page, points))),
            ),
            ("quest_events", views::quest_events(&self.quests)),
            ("states", views::states(data, self.statuses.values(), self.state)),
            ("statuses", views::statuses(data, self.statuses.values())),
            ("in_party", Value::Bool(self.state & state::IN_PARTY != 0)),
            ("party_leader", Value::Bool(self.state & state::PARTY_LEADER != 0)),
            ("clan", views::clan(self.clan.as_ref())),
            ("carried_counts", carried),
        ]))
    }

    fn scripted(&self, name: &str, inputs: impl FnOnce() -> Vec<Value>) -> Option<Value> {
        let mut host = self.host.as_ref()?.lock().ok()?;
        if !host.is_scripted(name) || host.is_disabled(name) {
            return None;
        }
        let output = host
            .call(name, &inputs())
            .map_err(|error| {
                tracing::debug!(%error, rule = name, "hotbar skill rule inputs rejected");
            })
            .ok()?;
        (host.consecutive_failures(name) == 0).then_some(output)
    }

    /// SKS-020 with the shared `skill_known` and `quest_done`. Without `copy`, the view's `equipment` and
    /// `carried_counts` are empty.
    pub(crate) fn known(&self, copy: Option<&Copy>, data: &Data<'_>, row: RowRef<'_>) -> bool {
        if let Some(known) = self
            .scripted("skill_known", || {
                vec![self.character(data, copy), views::skill_view(row)]
            })
            .and_then(|result| result.as_bool())
        {
            return known;
        }
        let page = integer(row.get("page"))
            .and_then(|page| u8::try_from(page).ok())
            .unwrap_or(0);
        let points = if page == 0 {
            data.player.level
        } else {
            self.pages.get(&page).copied().unwrap_or_default()
        };
        (!nonempty(row, "classes") || contains(row, "classes", data.player.class.into()))
            && u32::from(points) >= integer(row.get("required")).unwrap_or_default()
            && integer(row.get("quest")).is_none_or(|quest| {
                // The default: the local journal's record of the quest is `done` (SKS-020, NQS-044).
                self.scripted("quest_done", || {
                    vec![self.character(data, copy), Value::Int(quest.into())]
                })
                .and_then(|result| result.as_bool())
                .unwrap_or_else(|| self.quests.contains(&quest))
            })
    }

    pub(crate) fn cost(&self, copy: &Copy, data: &Data<'_>, row: RowRef<'_>) -> (u32, u32, Option<u32>, u32) {
        let mp = integer(row.get("mp_cost")).unwrap_or_default();
        let hp = integer(row.get("hp_cost")).unwrap_or_default();
        let item = integer(row.get("item"));
        let count = integer(row.get("item_count")).unwrap_or(1);
        let Some(cost) = self.scripted("skill_cost", || {
            vec![self.character(data, Some(copy)), views::skill_view(row)]
        }) else {
            return (mp, hp, item, count);
        };
        let number = |key| u32::try_from(cost.field(key)?.as_int()?).ok();
        (
            number("mp").unwrap_or(mp),
            number("hp").unwrap_or(hp),
            number("item"),
            number("item_count").unwrap_or(count),
        )
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::{
        strings::Catalog,
        table::{NoResolver, RowInput, Schema, Table, TableBuilder},
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{engine_tables, items::ItemProfile, items_ui, profile_schema},
    };
    use cs_script::{HostOptions, ScriptHost, Side, profile::engine_signatures};

    use super::*;
    use crate::{
        items::core::Player,
        session::messages::{ItemInst, SkillPagePoints, state_bits},
    };

    // WLD-110, SKS-110: the shared `skill_known` reads `character.stats` by the stats table's key, as on the
    // server, with the base and bonus rows apart; a numeric key would leave `stats.str` nil on the client.
    #[test]
    fn skc_101_hotbar_rules_read_stats_by_their_table_key() -> Result {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        assert!(skills.push_row(RowInput::new(()).with("id", 1u32).with("name", "skills.fixture")));
        let schema =
            Schema::from_toml("column=[{name='id',type='u32',key=true},{name='key',type='string'}]")?;
        let mut stats = TableBuilder::new(&schema);
        for (id, key) in [(1u32, "str"), (2, "str_bonus")] {
            assert!(stats.push_row(RowInput::<()>::new(()).with("id", id).with("key", key)));
        }
        let tables = BTreeMap::from([
            (
                "skills".into(),
                Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
            ),
            (
                "stats".into(),
                Table::from_bytes(stats.finish(&NoResolver)?.bytes())?,
            ),
        ]);
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name='hotbar-stats'\nversion='1.0.0'\nprofile_api='1.26'",
        );
        let profile = Profile::load(&source, &profile_schema()?, &definitions)?;
        let (catalog, rows, options) = (
            Catalog::new("en")?,
            items_ui::Rows::from_profile(&profile),
            items_ui::Options::from_profile(&profile),
        );
        let host = ScriptHost::load(
            &[(
                "known.luau",
                "return { skill_known = function(character, skill) \
                 return (character.stats.str or 0) >= 50 end }",
            )],
            engine_signatures()?,
            HostOptions::default().with_side(Side::Client),
        )?;
        let context = RuleContext {
            host: Some(Arc::new(Mutex::new(host))),
            ..RuleContext::default()
        };
        let row = tables["skills"].get(1u32).ok_or("missing skill")?;
        let known = |stats: [(u16, i32); 2]| {
            let player = Player {
                hp: 10,
                stats: stats.into_iter().collect(),
                ..Player::default()
            };
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            context.known(None, &data, row)
        };
        assert!(known([(1, 50), (2, 0)]), "base str 50 meets the rule");
        // The bonus row is its own entry: 40 base plus 20 bonus is still 40 `str`.
        assert!(!known([(1, 40), (2, 20)]), "base str 40 does not");
        Ok(())
    }

    type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// Synthetic tables for the view tests: skill 1 (`mp_cost` 50, unknown by SKS-020 at level 0), status 2
    /// `focus` (no states) and 3 `snare` (`disarmed`), item 70 and worn slot 6 `weapon`.
    struct Fixture {
        profile: ItemProfile,
        tables: BTreeMap<String, Table>,
        catalog: Catalog,
        rows: items_ui::Rows,
        player: Player,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let definitions = engine_tables()?;
            let builder = |name: &str| -> Result<TableBuilder> {
                Ok(TableBuilder::new(
                    definitions.get(name).ok_or(format!("missing {name} schema"))?,
                ))
            };
            let mut skills = builder("skills")?;
            assert!(
                skills.push_row(
                    RowInput::new(())
                        .with("id", 1u32)
                        .with("name", "skills.fixture")
                        .with("required", 99u16)
                        .with("mp_cost", 50u32)
                )
            );
            let mut statuses = builder("statuses")?;
            for row in [
                RowInput::new(()).with("id", 2u32).with("key", "focus"),
                RowInput::new(())
                    .with("id", 3u32)
                    .with("key", "snare")
                    .with("states", vec!["disarmed"]),
            ] {
                assert!(statuses.push_row(row));
            }
            let mut items = builder("items")?;
            assert!(
                items.push_row(
                    RowInput::new(())
                        .with("id", 70u32)
                        .with("name", "items.fixture")
                        .with("category", "weapon")
                )
            );
            let mut slots = builder("equipment_slots")?;
            assert!(
                slots.push_row(
                    RowInput::new(())
                        .with("id", 6u32)
                        .with("key", "weapon")
                        .with("role", "right_hand")
                )
            );
            let [skills, statuses, items, slots] =
                [skills, statuses, items, slots].map(|table| table.finish(&NoResolver));
            let (skills, statuses, items, slots) = (skills?, statuses?, items?, slots?);
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='hotbar-views'\nversion='1.0.0'\nprofile_api='1.26'",
                )
                .with("tables/items.cstbl", items.bytes())
                .with("tables/equipment_slots.cstbl", slots.bytes());
            let profile = ItemProfile::load(&source, &profile_schema()?, &definitions)?;
            let open = |name: &str, bytes: &[u8]| profile.profile().tables().open(name, bytes);
            let tables = BTreeMap::from([
                ("skills".into(), open("skills", skills.bytes())?),
                ("statuses".into(), open("statuses", statuses.bytes())?),
                ("items".into(), open("items", items.bytes())?),
                ("equipment_slots".into(), open("equipment_slots", slots.bytes())?),
            ]);
            Ok(Self {
                rows: items_ui::Rows::from_profile(profile.profile()),
                catalog: Catalog::new("en")?,
                tables,
                profile,
                player: Player {
                    hp: 10,
                    ..Player::default()
                },
            })
        }

        fn with_skill<R>(&self, f: impl FnOnce(&Data<'_>, RowRef<'_>) -> R) -> Result<R> {
            let options = items_ui::Options::from_profile(self.profile.profile());
            let data = Data {
                profile: self.profile.profile(),
                item_profile: Some(&self.profile),
                tables: &self.tables,
                catalog: &self.catalog,
                language: "en",
                player: &self.player,
                rows: &self.rows,
                options: &options,
            };
            let row = self.tables["skills"].get(1u32).ok_or("missing skill")?;
            Ok(f(&data, row))
        }

        fn known(&self, context: &RuleContext) -> Result<bool> {
            self.with_skill(|data, row| context.known(None, data, row))
        }

        fn known_carrying(&self, context: &RuleContext, copy: &Copy) -> Result<bool> {
            self.with_skill(|data, row| context.known(Some(copy), data, row))
        }

        fn mp_cost(&self, context: &RuleContext, copy: &Copy) -> Result<u32> {
            self.with_skill(|data, row| context.cost(copy, data, row).0)
        }
    }

    fn context(rules: &str) -> Result<RuleContext> {
        let host = ScriptHost::load(
            &[("rules.luau", rules)],
            engine_signatures()?,
            HostOptions::default().with_side(Side::Client),
        )?;
        Ok(RuleContext {
            host: Some(Arc::new(Mutex::new(host))),
            ..RuleContext::default()
        })
    }

    fn inventory(places: &[((u8, u16), u32)]) -> Copy {
        let mut copy = Copy::default();
        copy.areas.extend([(0, 16), (1, 4)]);
        for (serial, &(place, count)) in (1..).zip(places) {
            copy.slots.insert(
                place,
                ItemInst {
                    serial,
                    item: 70,
                    count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        copy
    }

    fn status(instance: u32, status: u16) -> StatusEntry {
        StatusEntry {
            instance,
            status,
            skill: None,
            item: None,
            beneficial: true,
            remaining: None,
            total: None,
            cancellable: false,
            form: None,
            extended: false,
        }
    }

    // WLD-110, SKS-110: `equipment` maps the worn slot's `equipment_slots.key` to the item's view.
    #[test]
    fn skc_101_hotbar_skill_cost_reads_worn_equipment() -> Result {
        let fixture = Fixture::new()?;
        let context = context(
            "return { skill_cost = function(caster, skill) \
             local weapon = caster.equipment.weapon \
             return { mp = if weapon and weapon.id == 70 then 0 else 100, hp = 0, item_count = 1 } end }",
        )?;
        assert_eq!(
            fixture.mp_cost(&context, &inventory(&[((0, 6), 1)]))?,
            0,
            "item 70 worn"
        );
        assert_eq!(
            fixture.mp_cost(&context, &inventory(&[((1, 0), 1)]))?,
            100,
            "item 70 in the bag"
        );
        Ok(())
    }

    // SKS-110: `carried_counts` totals the local inventory by item number (ISV-034).
    #[test]
    fn skc_101_hotbar_skill_cost_reads_carried_counts() -> Result {
        let fixture = Fixture::new()?;
        let context = context(
            "return { skill_cost = function(caster, skill) \
             local carried = caster.carried_counts[\"70\"] or 0 \
             return { mp = if carried >= 3 then 0 else 100, hp = 0, item_count = 1 } end }",
        )?;
        let three = inventory(&[((1, 0), 2), ((1, 1), 1)]);
        assert_eq!(fixture.mp_cost(&context, &three)?, 0, "3 of item 70 carried");
        assert_eq!(
            fixture.mp_cost(&context, &inventory(&[((1, 0), 2)]))?,
            100,
            "2 carried"
        );
        Ok(())
    }

    // WLD-110, SKS-057: `statuses` lists the held instances by status key.
    #[test]
    fn skc_101_hotbar_skill_known_reads_statuses() -> Result {
        let fixture = Fixture::new()?;
        let mut context = context(
            "return { skill_known = function(character, skill) \
             for _, held in ipairs(character.statuses) do \
             if held.status == \"focus\" then return true end end \
             return false end }",
        )?;
        context.observe(&ServerMessage::StatusUpdate {
            full: true,
            set: vec![status(9, 2)],
            removed: Vec::new(),
        });
        assert!(fixture.known(&context)?, "holding `focus`");
        context.observe(&ServerMessage::StatusUpdate {
            full: false,
            set: Vec::new(),
            removed: vec![9],
        });
        assert!(!fixture.known(&context)?, "`focus` removed");
        Ok(())
    }

    // WLD-110: `states` carries the SKS-058 flags of the held statuses, not only the own state bits.
    #[test]
    fn skc_101_hotbar_skill_known_reads_status_states() -> Result {
        let fixture = Fixture::new()?;
        let mut context = context(
            "return { skill_known = function(character, skill) \
             return character.states.disarmed == true end }",
        )?;
        context.observe(&ServerMessage::StatusUpdate {
            full: true,
            set: vec![status(9, 3)],
            removed: Vec::new(),
        });
        assert!(fixture.known(&context)?, "`snare` disarms");
        context.observe(&ServerMessage::StatusUpdate {
            full: true,
            set: vec![status(9, 2)],
            removed: Vec::new(),
        });
        assert!(!fixture.known(&context)?, "`focus` does not");
        Ok(())
    }

    // WLD-110, WLD-094: `base_stats` carries the free skill point pool.
    #[test]
    fn skc_101_hotbar_skill_known_reads_base_stats() -> Result {
        let fixture = Fixture::new()?;
        let mut context = context(
            "return { skill_known = function(character, skill) \
             return character.base_stats.free_skill_points >= 2 end }",
        )?;
        let points = |free| ServerMessage::SkillPoints {
            reason: crate::session::messages::SkillPointsReason::Enter,
            free,
            pages: vec![SkillPagePoints { page: 1, points: 4 }],
        };
        context.observe(&points(2));
        assert!(fixture.known(&context)?, "2 free points");
        context.observe(&points(1));
        assert!(!fixture.known(&context)?, "1 free point");
        Ok(())
    }

    // WLD-110: `quest_events` gives the local journal's completed quests by ID.
    #[test]
    fn skc_101_hotbar_skill_known_reads_quest_events() -> Result {
        let fixture = Fixture::new()?;
        let mut context = context(
            "return { skill_known = function(character, skill) \
             return character.quest_events[\"7\"] == \"done\" end }",
        )?;
        context.quests = BTreeSet::from([7]);
        assert!(fixture.known(&context)?, "quest 7 done");
        context.quests = BTreeSet::from([8]);
        assert!(!fixture.known(&context)?, "only quest 8 done");
        Ok(())
    }

    // WLD-110, NQS-069: `in_party` and `party_leader` come from the own state bits.
    #[test]
    fn skc_101_hotbar_skill_known_reads_party_flags() -> Result {
        let fixture = Fixture::new()?;
        let mut context = context(
            "return { skill_known = function(character, skill) \
             return character.in_party == true and character.party_leader == false end }",
        )?;
        context.state = state_bits::IN_PARTY;
        assert!(fixture.known(&context)?, "a party member");
        context.state = state_bits::IN_PARTY | state_bits::PARTY_LEADER;
        assert!(!fixture.known(&context)?, "the party leader");
        Ok(())
    }

    // SKS-110: `skill_known` sees the local inventory's worn items, as the skill window's does.
    #[test]
    fn skc_101_hotbar_skill_known_reads_worn_equipment() -> Result {
        let fixture = Fixture::new()?;
        let context = context(
            "return { skill_known = function(character, skill) \
             local weapon = character.equipment.weapon \
             return weapon ~= nil and weapon.id == 70 end }",
        )?;
        assert!(
            fixture.known_carrying(&context, &inventory(&[((0, 6), 1)]))?,
            "item 70 worn"
        );
        assert!(
            !fixture.known_carrying(&context, &inventory(&[((1, 0), 1)]))?,
            "item 70 in the bag"
        );
        Ok(())
    }

    // SKS-110: `skill_known` sees `carried_counts`.
    #[test]
    fn skc_101_hotbar_skill_known_reads_carried_counts() -> Result {
        let fixture = Fixture::new()?;
        let context = context(
            "return { skill_known = function(character, skill) \
             return (character.carried_counts[\"70\"] or 0) >= 3 end }",
        )?;
        let three = inventory(&[((1, 0), 2), ((1, 1), 1)]);
        assert!(fixture.known_carrying(&context, &three)?, "3 of item 70 carried");
        assert!(
            !fixture.known_carrying(&context, &inventory(&[((1, 0), 2)]))?,
            "2 carried"
        );
        Ok(())
    }

    // SKS-020: without a scripted `quest_done`, the default reads the local journal's record of the quest.
    #[test]
    fn skc_101_hotbar_default_quest_done_reads_the_journal() -> Result {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        assert!(
            skills.push_row(
                RowInput::new(())
                    .with("id", 1u32)
                    .with("name", "skills.fixture")
                    .with("quest", 7u32)
            )
        );
        let mut fixture = Fixture::new()?;
        let skills = skills.finish(&NoResolver)?;
        fixture.tables.insert(
            "skills".into(),
            fixture
                .profile
                .profile()
                .tables()
                .open("skills", skills.bytes())?,
        );
        let mut context = RuleContext::default();
        assert!(!fixture.known(&context)?, "no record of quest 7");
        context.quests = BTreeSet::from([7]);
        assert!(fixture.known(&context)?, "quest 7 done");
        Ok(())
    }
}
