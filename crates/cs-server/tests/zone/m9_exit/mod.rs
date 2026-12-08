//! T-SKS-16, M9 and TST-004. Three bots use the ordinary TLS world session.

#![allow(
    clippy::panic,
    reason = "the failure should identify the session step or malformed fixture"
)]

mod fixture;
mod npc;
mod oracle;

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
};

use cs_bot::{Bot, proto::*};
use cs_formats::table::{KeyRef, RowRef, Value as Cell};
use cs_script::Rng;
use cs_server::{
    content::ContentBundle,
    data::skills::{
        Affects, Aim, Caster, EffectKind, RangeMode, Skill, SkillEffect as EffectRow, StatusCancellable,
        WeaponHand,
    },
    server::{CombatTestCommand as Command, CombatTestReply as Reply, Server},
};
use cs_storage::GmLevel;
use tokio::time::timeout;

use super::{
    BuiltRelease, WAIT, login_network,
    m6_exit::{JoinCharacter, join_as, profile_release},
    m8_exit::{
        drops::{Draws, DropTables, initial_placement},
        rules::Rules,
    },
    network_support::recv_without_server_clock,
};
use fixture::Scenario;
use oracle::{Actor, Calls, Landing, Oracle, distance, pop, seconds, stat_change, unsigned};

const WORLD: u16 = 1;
const A: &str = "SkillAlpha";
const B: &str = "SkillBeta";
const GM: &str = "SkillGuide";

const KINDS: [(EffectKind, &str); 12] = [
    (EffectKind::Strike, "strike"),
    (EffectKind::Spell, "spell"),
    (EffectKind::OverTime, "over_time"),
    (EffectKind::Status, "status"),
    (EffectKind::Cure, "cure"),
    (EffectKind::Resurrect, "resurrect"),
    (EffectKind::Warp, "warp"),
    (EffectKind::Transform, "transform"),
    (EffectKind::Taunt, "taunt"),
    (EffectKind::Wear, "wear"),
    (EffectKind::Script, "script"),
    (EffectKind::Extend, "extend"),
];

type Stream = [Vec<(u64, ServerMessage)>; 3];

struct Peer {
    bot: Bot,
    id: EntityId,
    trace: Vec<(u64, ServerMessage)>,
    items: Vec<ItemSlot>,
}

impl Peer {
    async fn receive<T>(&mut self, tick: u64, mut select: impl FnMut(&ServerMessage) -> Option<T>) -> T {
        timeout(WAIT, async {
            loop {
                let message = recv_without_server_clock(&mut self.bot).await.unwrap();
                if let ServerMessage::InventoryUpdate(update) = &message {
                    for change in &update.changes {
                        self.items.retain(|slot| slot.pos != change.pos);
                        if let Some(inst) = &change.inst {
                            self.items.push(ItemSlot {
                                pos: change.pos.clone(),
                                inst: inst.clone(),
                            });
                        }
                    }
                }
                let found = select(&message);
                self.trace.push((tick, message));
                if let Some(found) = found {
                    return found;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "entity {} at tick {tick}: waiting for {}",
                self.id,
                std::any::type_name::<T>()
            )
        })
    }

    // A read-only class query for a player ID produces a reliable zone-actor
    // reply even while the requesting character is dead.
    async fn drain(&mut self, tick: u64) {
        let id = self.id;
        self.bot.class_change_query(id).unwrap();
        self.receive(tick, |message| match message {
            ServerMessage::ClassChangeOffer(offer) if offer.npc == id => Some(()),
            _ => None,
        })
        .await;
        self.trace.pop();
    }

    async fn drain_login_events(&mut self, unused_quest: u32) {
        // A quest check queues behind the login event and the automatic quest
        // offer on this character. An unused quest ID keeps the check read-only.
        self.bot
            .quest_request(QuestRequest {
                seq: 0,
                action: QuestAction::Check,
                quest: unused_quest,
                npc: None,
                pick: None,
            })
            .unwrap();
        self.receive(0, |message| match message {
            ServerMessage::QuestResult(result) if result.seq == Some(0) && result.quest == unused_quest => {
                Some(())
            }
            _ => None,
        })
        .await;
        self.trace.pop();
    }
}

#[derive(Clone, Copy)]
struct Learn {
    class: u16,
    level: u16,
}

#[derive(Clone, Copy)]
struct Transform {
    skill: u32,
    form: u32,
    status: u16,
    learn: Learn,
}

fn affects_self(affects: Affects) -> bool {
    matches!(
        affects,
        Affects::SelfOnly | Affects::Friends | Affects::Party | Affects::Clan | Affects::Everyone
    )
}

fn skill_allows_zone(skill: &Skill<'_>, zone: u16) -> bool {
    skill.zones.is_empty() || skill.zones.iter().any(|allowed| allowed == zone)
}

fn status_can_reach_peer(skill: &Skill<'_>, effect: &EffectRow<'_>) -> bool {
    let affects_peer = |affects| {
        matches!(
            affects,
            Affects::Friends | Affects::FriendsOther | Affects::Everyone
        ) || (affects == Affects::Party && skill.aim == Aim::PartyPick)
    };
    affects_peer(effect.affects.unwrap_or(skill.affects))
        && (effect.radius > 0.0
            || (matches!(
                skill.aim,
                Aim::Target | Aim::FriendOrSelf | Aim::TargetOrSelf | Aim::PartyPick
            ) && affects_peer(skill.affects)))
}

fn check_skill_zone(content: &ContentBundle, zone: u16, id: u32, source: &str) {
    let skill = content
        .server_data
        .skills
        .skills
        .as_ref()
        .and_then(|skills| skills.get(id))
        .unwrap_or_else(|| panic!("{source} names missing skills row {id}"));
    assert!(
        skill_allows_zone(&skill, zone),
        "{source} names skills row {id}, whose zones exclude session zone {zone}"
    );
}

fn validate_skill_configuration(content: &ContentBundle, scenario: &Scenario) {
    let configured_npc_skills = [
        ("CS_M9_EXIT_RANGED_SKILL", scenario.ranged.1),
        ("CS_M9_EXIT_SPECIAL_SKILL", scenario.special.1),
        ("CS_M9_EXIT_HEALER_SKILL", scenario.healer_skill),
    ];
    for (name, id) in scenario
        .cast_probes()
        .chain(
            configured_npc_skills
                .into_iter()
                .filter_map(|(name, id)| Some((name, id?))),
        )
        .chain(
            scenario
                .kind_skills
                .values()
                .map(|&id| ("CS_M9_EXIT_KIND_SKILLS", id)),
        )
    {
        check_skill_zone(content, scenario.zone, id, name);
    }
}

struct Session<'a> {
    server: &'a Server,
    scenario: &'a Scenario,
    a: Peer,
    b: Peer,
    helper: Peer,
    oracle: Oracle,
    actors: BTreeSet<EntityId>,
    monster: Option<EntityId>,
    site: [f32; 3],
    tick: u64,
    seq: u16,
    own_status: Option<u32>,
    cooldowns: BTreeMap<(bool, u32), u64>,
    party: Option<[EntityId; 2]>,
    gm_cast: bool,
    external: bool,
    visible_checks: usize,
    periodic_checks: usize,
}

impl Session<'_> {
    fn content(&self) -> &ContentBundle {
        self.server.content()
    }

    fn skill(&self, id: u32) -> Skill<'_> {
        self.content()
            .server_data
            .skills
            .skills
            .as_ref()
            .unwrap()
            .get(id)
            .unwrap()
    }

    async fn command(&self, command: Command) -> Option<Reply> {
        timeout(WAIT, self.server.test_combat(WORLD, self.scenario.zone, command))
            .await
            .unwrap()
    }

    async fn applied(&self, command: Command) {
        assert!(matches!(self.command(command).await, Some(Reply::Applied)));
    }

    async fn batch(&mut self) {
        self.a.drain(self.tick).await;
        self.b.drain(self.tick).await;
        self.helper.drain(self.tick).await;
    }

    async fn watch(&self) {
        let mut rules: Vec<_> = [
            "npc_action",
            "hit_chance",
            "damage",
            "skill_hit",
            "skill_damage",
            "skill_heal",
            "skill_over_time",
            "skill_cost",
            "skill_timing",
            "status_values",
            "status_repeat",
            "resurrect_vitals",
            "warp_home",
            "warp_allowed",
            "drop_money",
            "wear_amount",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        rules.extend(
            self.content().tables["skill_effects"]
                .rows()
                .filter_map(|row| match row.get("rule") {
                    Some(Cell::Str(rule)) => Some(rule.to_owned()),
                    _ => None,
                }),
        );
        self.applied(Command::WatchRuleInputs(rules)).await;
    }

    async fn inputs(&self) -> Calls {
        let Some(Reply::RuleInputs(calls)) = self.command(Command::TakeRuleInputs).await else {
            panic!("missing rule inputs");
        };
        calls
            .into_iter()
            .map(|(key, calls)| (key, calls.into()))
            .collect()
    }

    async fn advance(&mut self, count: u64, quiet_monster: bool) {
        if quiet_monster && let Some(monster) = self.monster {
            for _ in 0..count {
                // Isolate the rules under test from an unrelated NPC think or attack.
                self.applied(Command::SleepNpc(monster)).await;
                self.advance_ticks(1).await;
            }
        } else {
            self.advance_ticks(count).await;
        }
        self.batch().await;
    }

    async fn advance_ticks(&mut self, mut count: u64) {
        while count > 0 {
            let step = count.min(10_000);
            assert!(matches!(
                self.command(Command::AdvanceTicks(step)).await,
                Some(Reply::TickTimes { .. })
            ));
            self.tick += step;
            count -= step;
        }
    }

    async fn try_gm(&mut self, command: &str) -> GmResult {
        self.helper.bot.gm_command(command).unwrap();
        self.helper
            .receive(self.tick, |message| match message {
                ServerMessage::GmResult(result) => Some(result.clone()),
                _ => None,
            })
            .await
    }

    async fn gm(&mut self, command: &str) {
        let result = self.try_gm(command).await;
        assert!(result.ok, "{command}: {result:?}");
    }

    async fn actor(&self, id: EntityId) -> Actor {
        let Some(Reply::RuleEntity(view)) = self.command(Command::RuleEntity(id)).await else {
            panic!("missing entity {id}");
        };
        let vitals = if view.field("kind").unwrap().as_str() == Some("player") {
            self.command(Command::PlayerVitals(id)).await
        } else {
            self.command(Command::Inspect(id)).await
        };
        let (hp, mp) = match vitals {
            Some(Reply::PlayerVitals { hp, mp, .. } | Reply::Npc { hp, mp, .. }) => (hp, mp),
            other => panic!("missing vitals for {id}: {other:?}"),
        };
        Actor { id, hp, mp, view }
    }

    async fn snapshot(&self) -> BTreeMap<EntityId, Actor> {
        let mut snapshot = BTreeMap::new();
        for &id in &self.actors {
            snapshot.insert(id, self.actor(id).await);
        }
        snapshot
    }

    async fn ground(&self, at: [f32; 3]) -> [f32; 3] {
        match self.command(Command::GroundPoint(at)).await {
            Some(Reply::GroundPoint(point)) => point,
            other => panic!("no walkable ground at {at:?}: {other:?}"),
        }
    }

    async fn goto(&mut self, at: [f32; 3]) {
        let [x, _, z] = self.ground(at).await;
        self.gm(&format!("goto {} {x} {z}", self.scenario.zone)).await;
    }

    async fn spawn(&mut self, template: u32, at: [f32; 3]) -> EntityId {
        self.goto(at).await;
        let cursor = self.a.trace.len();
        self.gm(&format!("spawn {template}")).await;
        self.batch().await;
        let spawn = self.a.trace[cursor..]
            .iter()
            .find_map(|(_, message)| match message {
                ServerMessage::EntitySpawn(spawn)
                    if spawn.template == template
                        && matches!(spawn.kind, EntityKind::Monster | EntityKind::Npc) =>
                {
                    Some(spawn)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("A did not see GM spawn template {template} at {at:?}"));
        let heading =
            ((self.oracle.rng.real() * std::f64::consts::TAU) as f32).min(std::f32::consts::TAU.next_down());
        assert_eq!(
            spawn.heading, heading,
            "GM spawn {template} and replica RNG position"
        );
        self.actors.insert(spawn.id);
        spawn.id
    }

    async fn despawn(&mut self, id: EntityId) {
        self.applied(Command::DespawnNpc(id)).await;
        self.actors.remove(&id);
    }

    async fn ensure_monster(&mut self) -> EntityId {
        if let Some(id) = self.monster {
            if self.actor(id).await.hp > 0 {
                return id;
            }
            self.despawn(id).await;
        }
        let id = self.spawn(self.scenario.monster, self.site).await;
        self.monster = Some(id);
        id
    }

    fn picks(
        &self,
        transforms: &BTreeMap<u32, Transform>,
    ) -> (BTreeMap<&'static str, u32>, BTreeMap<u32, Option<Learn>>) {
        let mut candidates = BTreeMap::<_, BTreeSet<_>>::new();
        let mut all = BTreeMap::new();
        let data = &self.content().server_data.skills;
        for skill in data.skills.as_ref().unwrap().iter() {
            let learn = self.learn_setup(&skill, None);
            all.insert(skill.id, learn);
            for effect in data.effects.as_ref().unwrap().for_skill(skill.id) {
                let Some((_, name)) = KINDS.iter().find(|(kind, _)| *kind == effect.kind) else {
                    continue;
                };
                let ranked = candidates.entry(*name).or_default();
                if skill_allows_zone(&skill, self.scenario.zone) {
                    ranked.insert((learn.is_none(), skill.id));
                }
            }
        }
        for (name, id) in &self.scenario.kind_skills {
            assert_eq!(
                candidates[name.as_str()].first(),
                Some(&(false, *id)),
                "lowest learnable skill for {name}"
            );
        }
        let by_kind = candidates
            .into_iter()
            .map(|(name, ranked)| {
                let &(gm_only, lowest) = ranked.first().unwrap_or_else(|| {
                    panic!(
                        "T-SKS-16 {name}: no skills row allows session zone {}",
                        self.scenario.zone
                    )
                });
                if gm_only {
                    return (name, lowest);
                }
                let id = ranked
                    .into_iter()
                    .take_while(|(gm_only, _)| !gm_only)
                    .map(|(_, id)| id)
                    .find(|&id| match self.cast_form(&self.skill(id), transforms) {
                        Ok(_) => true,
                        Err(reason) => {
                            eprintln!("T-SKS-16 {name}: skipping skills row {id} because {reason}");
                            false
                        }
                    })
                    .unwrap_or_else(|| {
                        panic!("T-SKS-16 {name}: no learnable skill with usable prerequisites")
                    });
                if id != lowest {
                    eprintln!("T-SKS-16 {name}: falling back from skills row {lowest} to {id}");
                }
                (name, id)
            })
            .collect();
        (by_kind, all)
    }

    fn training_level_cap(&self) -> u16 {
        let content = self.content();
        content
            .profile
            .int("level.max")
            .and_then(|level| u16::try_from(level).ok())
            .filter(|&level| level != 0)
            .unwrap_or_else(|| {
                content
                    .tables
                    .get("levels")
                    .and_then(|table| table.rows().last())
                    .map_or(1, |row| {
                        let KeyRef::U32(level) = row.key() else {
                            unreachable!("levels key must be a level")
                        };
                        u16::try_from(level + 1).unwrap()
                    })
            })
    }

    fn learn_setup(&self, skill: &Skill<'_>, form: Option<RowRef<'_>>) -> Option<Learn> {
        let nation = u64::from(self.scenario.nation);
        let allows_nation = |row: RowRef<'_>| !matches!(row.get("nation"), Some(Cell::UInt(required)) if required != 0 && required != nation);
        if !skill_allows_zone(skill, self.scenario.zone)
            || skill.quest.is_some()
            || form.is_some_and(|form| !allows_nation(form))
        {
            return None;
        }
        let data = &self.content().server_data.skills;
        let max_level = self.training_level_cap();
        self.content().tables["classes"].rows().find_map(|row| {
            let Some(Cell::UInt(class)) = row.get("id") else {
                return None;
            };
            let form_classes = form.and_then(|form| form.get("classes"));
            if !allows_nation(row)
                || matches!(form_classes, Some(Cell::List(classes)) if !classes.is_empty()
                    && !classes.iter().any(|cell| matches!(cell, Cell::UInt(id) if *id == class)))
            {
                return None;
            }
            let class = u16::try_from(class).ok()?;
            if !skill.classes.is_empty() && !skill.classes.iter().any(|id| id == class) {
                return None;
            }
            let required_level = if skill.page == 0 {
                skill.required
            } else {
                let page = data.page(skill.page)?;
                if !page.classes.iter().any(|id| id == class) || (page.max != 0 && skill.required > page.max)
                {
                    return None;
                }
                if page.cap_level { skill.required } else { 1 }
            };
            let level = self.scenario.level.max(required_level);
            (level <= max_level).then_some(Learn { class, level })
        })
    }

    fn transforms(&self) -> BTreeMap<u32, Transform> {
        let mut transforms = BTreeMap::new();
        let data = &self.content().server_data.skills;
        let Some(forms) = self.content().tables.get("forms") else {
            return transforms;
        };
        let effects = data.effects.as_ref().unwrap();
        for skill in data.skills.as_ref().unwrap().iter() {
            let area = matches!(skill.aim, Aim::Ground | Aim::AroundSelf);
            if skill.caster != Caster::SelfOnly
                || !skill.forms.is_empty()
                || !skill_allows_zone(&skill, self.scenario.zone)
                || !self.skill_items_available(&skill)
                || matches!(skill.aim, Aim::PartyPick | Aim::OwnStatus)
                || (!area && !affects_self(skill.affects))
            {
                continue;
            }
            for effect in effects.for_skill(skill.id).filter(|effect| {
                effect.kind == EffectKind::Transform
                    && affects_self(effect.affects.unwrap_or(skill.affects))
                    && (!area || effect.radius > 0.0)
            }) {
                let (Some(form), Some(status)) =
                    (effect.form, effect.status.and_then(|id| u16::try_from(id).ok()))
                else {
                    continue;
                };
                if let Some(learn) = forms
                    .get(form)
                    .and_then(|row| self.learn_setup(&skill, Some(row)))
                {
                    transforms.entry(form).or_insert(Transform {
                        skill: skill.id,
                        form,
                        status,
                        learn,
                    });
                }
            }
        }
        transforms
    }

    fn skill_items_available(&self, skill: &Skill<'_>) -> bool {
        [skill.item, skill.require_item]
            .into_iter()
            .flatten()
            .all(|item| {
                self.content()
                    .tables
                    .get("items")
                    .is_some_and(|items| items.get(item).is_some())
            })
    }

    fn cast_form(
        &self,
        skill: &Skill<'_>,
        transforms: &BTreeMap<u32, Transform>,
    ) -> Result<Option<Transform>, &'static str> {
        if !skill_allows_zone(skill, self.scenario.zone) {
            return Err("its zones exclude the session zone");
        }
        if !self.skill_items_available(skill) {
            return Err("its reagent or required item is missing");
        }
        if skill.forms.is_empty() {
            return Ok(None);
        }
        skill
            .forms
            .iter()
            .filter_map(|form| transforms.get(&form).copied())
            .min_by_key(|transform| transform.skill)
            .map(Some)
            .ok_or("no learnable self-transform grants a required form in this zone")
    }

    async fn apply_transform(&mut self, transform: Transform) {
        if unsigned(&self.actor(self.a.id).await.view, "form").is_some() {
            self.clear_forms().await;
        }
        self.train(transform.skill, transform.learn).await;
        let (target, point) = match self.skill(transform.skill).aim {
            Aim::Ground => (None, Some(self.actor(self.a.id).await.pos())),
            Aim::SelfOnly | Aim::AroundSelf => (None, None),
            _ => (Some(self.a.id), None),
        };
        let request = self.request(transform.skill, target, point);
        self.cast(request, false, false).await;
        assert_eq!(
            unsigned(&self.actor(self.a.id).await.view, "form"),
            Some(transform.form),
            "skills row {} did not apply the required form",
            transform.skill
        );
    }

    async fn clear_incompatible_form(&mut self, id: u32) {
        let Some(form) = unsigned(&self.actor(self.a.id).await.view, "form") else {
            return;
        };
        let listed = self
            .content()
            .tables
            .get("forms")
            .and_then(|forms| forms.get(form))
            .and_then(|row| row.get("skill_mode"))
            .is_some_and(|mode| matches!(mode, Cell::Enum { name: "listed", .. }));
        if self.skill(id).no_form || listed {
            self.clear_forms().await;
        }
    }

    async fn end_form_status(&mut self, id: u16) {
        let key = self.content().server_data.skills.status(id).unwrap().key;
        self.gm(&format!("unstatus {key} {A}")).await;
    }

    fn held_forms(&self) -> BTreeMap<u32, (u64, StatusEntry)> {
        let mut forms = BTreeMap::new();
        for (tick, message) in &self.a.trace {
            if let ServerMessage::StatusUpdate(update) = message {
                if update.full {
                    forms.clear();
                }
                for instance in &update.removed {
                    forms.remove(instance);
                }
                for entry in &update.set {
                    if entry.form.is_some() {
                        forms.insert(entry.instance, (*tick, entry.clone()));
                    }
                }
            }
        }
        forms
    }

    async fn clear_forms(&mut self) {
        self.a.drain(self.tick).await;
        // Removing the newest form can expose an older one.
        let statuses: BTreeSet<_> = self
            .held_forms()
            .into_values()
            .map(|(_, entry)| entry.status)
            .collect();
        for id in statuses {
            self.end_form_status(id).await;
        }
        assert_eq!(unsigned(&self.actor(self.a.id).await.view, "form"), None);
        self.batch().await;
    }

    async fn prepare_equipped_weapon(&mut self, request: &mut SkillCast) {
        let skill = self.skill(request.skill);
        if !skill.forms.is_empty() || (!skill.weapon_any && skill.weapon.is_empty()) {
            return;
        }
        let caster = self.actor(self.a.id).await;
        let Some(form) = unsigned(&caster.view, "form") else {
            return;
        };
        let row = self.content().tables["forms"].get(form).unwrap();
        if !matches!(row.get("keep_animations"), Some(Cell::Bool(false))) {
            return;
        }
        let has_right = matches!(row.get("right_hand"), Some(Cell::UInt(_)));
        let has_left = matches!(row.get("left_hand"), Some(Cell::UInt(_)));
        let empty_required_hands = if skill.weapon.is_empty() {
            !has_right && !has_left
        } else {
            match skill.weapon_hand {
                WeaponHand::Either | WeaponHand::LeftFirst => !has_right && !has_left,
                WeaponHand::Right => !has_right,
                WeaponHand::Left => !has_left,
            }
        };
        let form_allowed =
            !skill.no_form && !matches!(row.get("skill_mode"), Some(Cell::Enum { name: "listed", .. }));
        let state_blocks_weapon_check = matches!(caster.view.field("states"), Some(cs_script::Value::Flags(flags))
            if flags.contains("stunned") || flags.contains("silenced") || flags.contains("disarmed"));
        if empty_required_hands && form_allowed && !state_blocks_weapon_check {
            self.refusal(request.clone(), SkillCode::Weapon).await;
            self.seq += 1;
            request.seq = self.seq;
            eprintln!("T-SKS-16 verified Weapon refusal with empty form hands");
        }

        let mut expiry = self.tick;
        let forms = self.held_forms();
        assert!(
            !forms.is_empty(),
            "the caster's active form must have a status instance"
        );
        for (observed, entry) in forms.into_values() {
            let row = self.content().server_data.skills.status(entry.status).unwrap();
            let cancellable = match row.cancellable {
                StatusCancellable::Never => false,
                StatusCancellable::Beneficial => entry.beneficial,
                StatusCancellable::Always => true,
            };
            if cancellable {
                self.a.bot.status_cancel(entry.instance).unwrap();
            } else if let Some(remaining) = entry.remaining {
                expiry = expiry.max(observed + seconds(f64::from(remaining)));
            } else {
                self.end_form_status(entry.status).await;
            }
        }
        self.batch().await;
        if expiry > self.tick {
            self.advance(expiry - self.tick, true).await;
        }
        assert_eq!(unsigned(&self.actor(self.a.id).await.view, "form"), None);
    }

    async fn train(&mut self, id: u32, learn: Learn) {
        let skill = self.skill(id);
        let (page, required, reagent, count, required_item) = (
            skill.page,
            skill.required,
            skill.item,
            skill.item_count,
            skill.require_item,
        );
        if let Some(&(hint_page, hint_points)) = self.scenario.page_spends.get(&id) {
            assert_eq!(
                (page, required),
                (hint_page, hint_points),
                "fixture points for skill {id}"
            );
        }
        self.gm(&format!("class {} {A}", learn.class)).await;
        self.gm(&format!("level {} {A}", learn.level)).await;
        if page != 0 && required > 0 {
            self.gm(&format!("skillreset {A}")).await;
            self.gm(&format!("skillpoints {required} {A}")).await;
            let mut total = 0;
            while total < required {
                let points = (required - total).min(100);
                self.a.bot.skill_point_spend(page, points as u8).unwrap();
                let reply = self
                    .a
                    .receive(self.tick, |message| match message {
                        ServerMessage::SkillPoints(reply)
                            if matches!(
                                reply.reason,
                                SkillPointsReason::Spend | SkillPointsReason::Refused
                            ) =>
                        {
                            Some(reply.clone())
                        }
                        _ => None,
                    })
                    .await;
                total += points;
                assert_eq!(reply.reason, SkillPointsReason::Spend);
                assert_eq!(reply.free, required - total);
                assert_eq!(
                    reply
                        .pages
                        .iter()
                        .find(|entry| entry.page == page)
                        .unwrap()
                        .points,
                    total
                );
            }
        }
        if let Some(item) = self.scenario.class_items.get(&learn.class) {
            let tables = &self.content().tables;
            let slot = tables.get("equipment_slots").map_or("right_hand", |table| {
                table
                    .rows()
                    .filter(|row| {
                        matches!(
                            row.get("role"),
                            Some(Cell::Enum {
                                name: "right_hand",
                                ..
                            })
                        )
                    })
                    .find_map(|row| match row.get("key") {
                        Some(Cell::Str(key)) => Some(key),
                        _ => None,
                    })
                    .expect("class items require a right-hand equipment slot")
            });
            self.gm(&format!("equip {slot} {item} {A}")).await;
        } else if self.skill(id).weapon_any && self.skill(id).weapon.is_empty() {
            self.equip_any_weapon().await;
        }
        if let Some(item) = reagent {
            self.gm(&format!("give {item} {count} {A}")).await;
        }
        if let Some(item) = required_item.filter(|item| Some(*item) != reagent) {
            self.gm(&format!("give {item} 1 {A}")).await;
        }
        self.gm(&format!("heal {A}")).await;
    }

    async fn equip_any_weapon(&mut self) {
        let tables = &self.content().tables;
        let hands =
            tables["equipment_slots"]
                .rows()
                .filter_map(|row| match (row.get("id"), row.get("role")) {
                    (
                        Some(Cell::UInt(id)),
                        Some(Cell::Enum {
                            name: "right_hand" | "left_hand",
                            ..
                        }),
                    ) => Some(id),
                    _ => None,
                });
        // The profile's compiled item rows are ordered by item number.
        let candidates: Vec<_> = hands
            .flat_map(|slot| {
                tables["items"]
                    .rows()
                    .filter_map(move |row| match (row.get("id"), row.get("slots")) {
                        (Some(Cell::UInt(item)), Some(Cell::List(slots)))
                            if item != 0 && slots.contains(&Cell::UInt(slot)) =>
                        {
                            Some((slot, item))
                        }
                        _ => None,
                    })
            })
            .collect();
        for (slot, item) in candidates {
            if self.try_gm(&format!("equip {slot} {item} {A}")).await.ok {
                return;
            }
        }
        panic!("weapon_any probe has no equippable hand item; set CS_M9_EXIT_CLASS_ITEMS");
    }

    fn request(&mut self, skill: u32, target: Option<EntityId>, point: Option<[f32; 3]>) -> SkillCast {
        check_skill_zone(self.content(), self.scenario.zone, skill, "M9 cast");
        self.seq += 1;
        SkillCast {
            seq: self.seq,
            skill,
            target,
            point,
            status: self
                .own_status
                .filter(|_| self.skill(skill).aim == Aim::OwnStatus),
            power: None,
            familiar: None,
        }
    }

    async fn aim(&mut self, id: u32, monster: EntityId) -> SkillCast {
        let skill = self.skill(id);
        let aim = skill.aim;
        let target = match skill.affects {
            Affects::SelfOnly | Affects::Clan => self.a.id,
            Affects::Party if aim != Aim::PartyPick => self.a.id,
            Affects::Enemies | Affects::Npcs => monster,
            _ => self.b.id,
        };
        let (target, point) = match aim {
            Aim::Ground => (None, Some(self.actor(target).await.pos())),
            Aim::AroundSelf | Aim::SelfOnly | Aim::OwnStatus => (None, None),
            _ => (Some(target), None),
        };
        self.request(id, target, point)
    }

    async fn start_party(&mut self) {
        self.a.bot.party_invite(PartyInvite { name: B.into() }).unwrap();
        let from = self
            .b
            .receive(self.tick, |message| match message {
                ServerMessage::PartyInvited(invite) => Some(invite.from),
                _ => None,
            })
            .await;
        self.b
            .bot
            .party_answer(PartyAnswer {
                from,
                accept: true,
                blocked: false,
            })
            .unwrap();
        for peer in [&mut self.a, &mut self.b] {
            peer.receive(self.tick, |message| {
                matches!(message, ServerMessage::PartyInfo(_)).then_some(())
            })
            .await;
        }
        self.party = Some([self.a.id, self.b.id]);
        self.advance(1, true).await;
    }

    async fn end_party(&mut self) {
        self.a.bot.party_disband().unwrap();
        for peer in [&mut self.a, &mut self.b] {
            peer.receive(self.tick, |message| {
                matches!(message, ServerMessage::PartyDisbanded(_)).then_some(())
            })
            .await;
        }
        self.party = None;
        self.advance(1, true).await;
    }

    async fn wait_cooldown(&mut self, id: u32) {
        let group = self.skill(id).cooldown_group;
        let key = if group == 0 {
            (false, id)
        } else {
            (true, group.into())
        };
        let until = self.cooldowns.get(&key).copied().unwrap_or(0);
        let global = self
            .content()
            .profile
            .float("skills.global_cooldown")
            .unwrap_or(0.0);
        let gap = until.saturating_sub(self.tick).max(seconds(global));
        if gap > 0 {
            self.advance(gap, true).await;
        }
    }

    async fn refusal(&mut self, request: SkillCast, code: SkillCode) {
        let (skill, seq) = (request.skill, request.seq);
        let start = self.a.trace.len();
        self.a.bot.skill_cast(request).unwrap();
        self.batch().await;
        let replies: Vec<_> = self.a.trace[start..]
            .iter()
            .filter_map(|(_, message)| match message {
                ServerMessage::SkillFailed(failed) => Some((failed.skill, failed.seq, failed.code)),
                ServerMessage::SkillCastStart(start) => panic!("refused cast started: {start:?}"),
                ServerMessage::SkillFire(fire) => panic!("refused cast fired: {fire:?}"),
                _ => None,
            })
            .collect();
        assert_eq!(replies, [(skill, Some(seq), code)]);
    }

    async fn cast(&mut self, mut request: SkillCast, gm: bool, retry: bool) {
        self.wait_cooldown(request.skill).await;
        if !gm {
            self.prepare_equipped_weapon(&mut request).await;
        }
        let gm_target = if gm {
            if let Some(point) = request.point {
                self.goto(point).await;
            }
            match request.target {
                Some(target) if target == self.a.id => Some(A),
                Some(target) if target == self.b.id => Some(B),
                Some(other) => panic!(
                    "GM cast {} requires a player name for target {other}",
                    request.skill
                ),
                None => None,
            }
        } else {
            None
        };
        let caster = if gm { self.helper.id } else { self.a.id };
        let mut prepared_mp = false;
        let (cursor, b_cursor, mut pre, actor, inventory, mut calls) = loop {
            self.batch().await;
            self.watch().await;
            let cursor = self.a.trace.len();
            let b_cursor = self.b.trace.len();
            // Capture the live form, equipment and stats for this attempt.
            let pre = self.snapshot().await;
            let actor = pre[&caster].clone();
            let inventory = if gm {
                self.helper.items.clone()
            } else {
                self.a.items.clone()
            };
            if gm {
                let skill = request.skill;
                let command =
                    gm_target.map_or_else(|| format!("cast {skill}"), |name| format!("cast {skill} {name}"));
                self.gm(&command).await;
            } else {
                self.a.bot.skill_cast(request.clone()).unwrap();
            }
            self.batch().await;
            let mut calls = self.inputs().await;
            let no_mp = !gm && self.a.trace[cursor..].iter().any(|(_, message)| matches!(message,
                ServerMessage::SkillFailed(failed) if failed.skill == request.skill
                    && failed.seq == Some(request.seq) && failed.cast.is_none() && failed.code == SkillCode::NoMp));
            if !no_mp {
                break (cursor, b_cursor, pre, actor, inventory, calls);
            }
            assert!(
                self.a.trace[cursor..]
                    .iter()
                    .all(|(_, message)| !matches!(message,
                    ServerMessage::SkillCastStart(start) if start.caster == caster)
                        && !matches!(message, ServerMessage::SkillFire(fire) if fire.caster == caster)),
                "a cast refused for MP must stop before starting"
            );

            let skill = self.skill(request.skill);
            let cost = self
                .oracle
                .cost(self.content(), &skill, &actor, pop(&mut calls, "skill_cost"));
            assert!(
                actor.mp < cost.mp,
                "skills row {} refused MP the caster can pay",
                request.skill
            );
            assert!(
                !prepared_mp,
                "skills row {} still exceeds available MP after preparation",
                request.skill
            );
            if cost.mp > actor.maximum("mp_max") {
                let cap = self.training_level_cap();
                assert!(
                    unsigned(&actor.view, "level").unwrap() < u32::from(cap),
                    "skills row {} exceeds the caster's MP cap at maximum level",
                    request.skill
                );
                self.gm(&format!("level {cap} {A}")).await;
            }
            self.gm(&format!("heal {A}")).await;
            self.seq += 1;
            request.seq = self.seq;
            prepared_mp = true;
        };
        let (duration, cooldown) = self.oracle.timing(
            self.content(),
            &self.skill(request.skill),
            &actor,
            pop(&mut calls, "skill_timing"),
        );
        let start_tick = self.tick;
        let starts: Vec<_> = self.a.trace[cursor..]
            .iter()
            .filter_map(|(tick, message)| match message {
                ServerMessage::SkillCastStart(start) if start.caster == caster => {
                    Some((*tick, start.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            starts.len(),
            usize::from(duration > 0.0),
            "skill {} at tick {}: {:?}",
            request.skill,
            self.tick,
            &self.a.trace[cursor..]
        );
        let delay = seconds(duration);
        if delay != 0 {
            let (tick, start) = &starts[0];
            assert_eq!(
                (*tick, start.skill, start.cast_time),
                (start_tick, request.skill, duration as f32)
            );
            assert_eq!(start.seq, (!gm).then_some(request.seq));
            self.advance(delay - 1, true).await;
            assert!(
                self.find_fire(cursor, caster, request.skill).is_none(),
                "skill fired before its deadline"
            );
            pre = self.snapshot().await;
            self.advance(1, true).await;
            calls = self.inputs().await;
        }
        let (fire_tick, fire) = self.find_fire(cursor, caster, request.skill).unwrap_or_else(|| {
            panic!(
                "skill {} did not fire: {:?}",
                request.skill,
                &self.a.trace[cursor..]
            );
        });
        assert_eq!(
            fire_tick,
            start_tick + delay,
            "skill {} fire deadline",
            request.skill
        );
        if let Some((_, start)) = starts.first() {
            assert_eq!(fire.cast, start.cast);
        }
        if !gm {
            assert_eq!(fire.seq, (delay == 0).then_some(request.seq));
        }
        let skill = self.skill(fire.skill);
        let expected_target = match skill.aim {
            Aim::SelfOnly | Aim::OwnStatus => Some(caster),
            Aim::AroundSelf | Aim::Ground => None,
            _ => request.target,
        };
        assert_eq!(
            (fire.target, fire.point),
            (expected_target, request.point),
            "skill {} aim",
            fire.skill
        );
        let group = skill.cooldown_group;
        let cost_args = calls.get_mut("skill_cost").and_then(|calls| calls.pop_back());
        if !gm && self.oracle.rules.is_scripted("skill_cost") {
            assert!(
                cost_args.is_some(),
                "skill {} did not evaluate skill_cost",
                fire.skill
            );
        }
        let cost = self.oracle.cost(self.content(), &skill, &pre[&caster], cost_args);
        let cost = if gm {
            oracle::Cost {
                hp: 0,
                mp: 0,
                item: None,
                count: 0,
            }
        } else {
            cost
        };
        if !gm {
            assert_eq!(
                fire.cooldown.unwrap_or_default(),
                cooldown as f32,
                "skill {} cooldown",
                fire.skill
            );
        }
        if cooldown > 0.0 {
            let key = if group == 0 {
                (false, fire.skill)
            } else {
                (true, group.into())
            };
            self.cooldowns.insert(key, fire_tick + seconds(cooldown));
        }
        if retry {
            assert!(cooldown >= 2.0, "cooldown probe needs at least two seconds");
            let retry_request = self.request(fire.skill, request.target, request.point);
            self.refusal(retry_request, SkillCode::Cooldown).await;
        }
        let count_before = |item| count_item(&inventory, item);
        if let Some(item) = cost.item {
            assert_eq!(
                count_item(&self.a.items, item) + u32::from(cost.count),
                count_before(item),
                "skill {} reagent cost",
                fire.skill
            );
        }
        pre.get_mut(&caster)
            .unwrap()
            .change(-i64::from(cost.hp), -i64::from(cost.mp));
        if fire.landing > 0.0 {
            assert!(
                self.find_effect(cursor, fire.cast).is_none(),
                "projectile landed before flight time"
            );
            let paid = self.actor(caster).await;
            assert_eq!(
                (paid.hp, paid.mp),
                (pre[&caster].hp, pre[&caster].mp),
                "skill {} projectile cost",
                fire.skill
            );
            let flight = (f64::from(fire.landing) * 20.0).round() as u64;
            self.advance(flight - 1, true).await;
            assert!(
                self.find_effect(cursor, fire.cast).is_none(),
                "projectile landed early"
            );
            pre = self.snapshot().await;
            self.advance(1, true).await;
            calls = self.inputs().await;
        }
        let (land_tick, message) = self
            .find_effect(cursor, fire.cast)
            .unwrap_or_else(|| panic!("missing result for {fire:?}"));
        let (periodic, statuses) = self.check_landing(&fire, &message, pre, calls).await;
        self.check_periodic(&fire, land_tick, periodic).await;
        for status in statuses {
            if status.target == self.a.id
                && self
                    .skill(fire.skill)
                    .flags
                    .contains(cs_server::data::skills::SkillFlag::Extendable)
            {
                self.own_status = self.a.trace[cursor..]
                    .iter()
                    .find_map(|(_, message)| status_entry(message, fire.skill, status.id))
                    .map(|entry| entry.instance);
            }
            let visible = self
                .content()
                .server_data
                .skills
                .status(status.id)
                .unwrap()
                .visible;
            if visible && status.target == self.b.id && status.duration > 0.0 {
                self.visible_status(fire.skill, status, land_tick, cursor, b_cursor)
                    .await;
            }
        }
    }

    fn find_fire(&self, cursor: usize, caster: EntityId, skill: u32) -> Option<(u64, SkillFire)> {
        self.a.trace[cursor..]
            .iter()
            .find_map(|(tick, message)| match message {
                ServerMessage::SkillFire(fire) if fire.skill == skill && fire.caster == caster => {
                    Some((*tick, fire.clone()))
                }
                _ => None,
            })
    }

    fn find_effect(&self, cursor: usize, cast: u32) -> Option<(u64, SkillEffect)> {
        self.a.trace[cursor..]
            .iter()
            .find_map(|(tick, message)| match message {
                ServerMessage::SkillEffect(effect) if effect.cast == cast => Some((*tick, effect.clone())),
                _ => None,
            })
    }

    async fn check_landing(
        &mut self,
        fire: &SkillFire,
        actual: &SkillEffect,
        actors: BTreeMap<EntityId, Actor>,
        calls: Calls,
    ) -> (Vec<oracle::Periodic>, Vec<oracle::Status>) {
        assert_eq!(
            (actual.skill, actual.caster, actual.blocked),
            (fire.skill, Some(fire.caster), false)
        );
        let skill = self.skill(fire.skill);
        let mut plan = Landing {
            oracle: &self.oracle,
            content: self.content(),
            skill: &skill,
            caster: fire.caster,
            target: fire.target,
            point: fire.point,
            party: self.party,
            actors,
            calls,
            periodic: Vec::new(),
            statuses: Vec::new(),
        };
        let expected = plan.entries();
        self.replay_deaths(&mut plan.calls);
        while let Some(args) = pop(&mut plan.calls, "wear_amount") {
            if args[0].as_str() == Some("skill") {
                let target = unsigned(&args[1], "id").unwrap_or(self.b.id);
                let item = unsigned(&args[2], "id").unwrap();
                let before = unsigned(&args[2], "durability").unwrap();
                let loss = self.oracle.call("wear_amount", args, false).as_int().unwrap() as u32;
                let peer = if target == self.a.id { &self.a } else { &self.b };
                let actual = peer.items.iter().find(|slot| slot.inst.item == item).unwrap();
                assert_eq!(
                    actual.inst.durability,
                    before.saturating_sub(loss),
                    "skill {} wear",
                    fire.skill
                );
            }
        }
        assert_eq!(
            actual.entries, expected,
            "skill {} at tick {}",
            actual.skill, self.tick
        );
        let targets = expected
            .iter()
            .map(|hit| hit.target)
            .chain([fire.caster])
            .collect::<BTreeSet<_>>();
        // SKS-051 reports the landing before WLD-093 experience awards. Check end
        // vitals against any level increase announced after this cast's effect.
        let post_landing = self
            .a
            .trace
            .iter()
            .rev()
            .take_while(|(tick, _)| *tick == self.tick)
            .take_while(|(_, message)| {
                !matches!(message, ServerMessage::SkillEffect(effect) if effect.cast == actual.cast)
            });
        let no_corpse = self.content().profile.float("npc.corpse_time").unwrap_or(5.0) == 0.0;
        let mut removed = Vec::new();
        for id in targets {
            let expected = &plan.actors[&id];
            if expected.npc() && expected.hp == 0 && no_corpse {
                // WLD-090: a fatal hit announces death even when the NPC leaves no server corpse.
                assert!(
                    self.a
                        .trace
                        .iter()
                        .rev()
                        .take_while(|(tick, _)| *tick == self.tick)
                        .any(|(_, reply)| matches!(reply, ServerMessage::Death(death) if death.id == id)),
                    "skill {} did not announce the death of NPC {id}",
                    actual.skill
                );
                assert!(
                    self.command(Command::Inspect(id)).await.is_none(),
                    "skill {} left NPC {id} in a zone with zero corpse time",
                    actual.skill
                );
                removed.push(id);
                continue;
            }
            let after = self.actor(id).await;
            let mut expected_vitals = (expected.hp, expected.mp);
            if !expected.npc()
                && let Some(level) = post_landing.clone().find_map(|(_, message)| match message {
                    ServerMessage::LevelChange(change) if change.id == id => Some(u32::from(change.level)),
                    _ => None,
                })
                && level > unsigned(&expected.view, "level").unwrap()
            {
                assert_eq!(unsigned(&after.view, "level"), Some(level));
                let hp_max = after.maximum("hp_max");
                let mp_max = after.maximum("mp_max");
                let profile = &self.content().profile;
                expected_vitals = if expected.hp > 0 && profile.bool("level.refill").unwrap_or(true) {
                    (hp_max, mp_max)
                } else {
                    let hp_floor = profile
                        .int("stats.hp_floor")
                        .and_then(|floor| u32::try_from(floor).ok())
                        .unwrap_or(1);
                    (
                        expected.hp.min(hp_max).max(expected.hp.min(hp_floor)),
                        expected.mp.min(mp_max),
                    )
                };
            }
            assert_eq!(
                (after.hp, after.mp),
                expected_vitals,
                "skill {} actual vitals for {id}",
                actual.skill
            );
        }
        let checks = (plan.periodic, plan.statuses);
        for id in removed {
            self.actors.remove(&id);
            if self.monster == Some(id) {
                self.monster = None;
            }
        }
        checks
    }

    fn replay_deaths(&self, calls: &mut Calls) {
        while let Some(args) = pop(calls, "drop_money") {
            let [npc, owner, rng]: [_; 3] = args.try_into().unwrap();
            assert_eq!(rng, cs_script::Value::Nil);
            let template = unsigned(&npc.field("template").unwrap(), "id").unwrap();
            let npc_row = self.content().server_data.npc(template).unwrap();
            let tables = DropTables::read(self.content());
            let mut draws = Draws::new(
                &self.oracle.rng,
                1.0,
                npc_row.template.level,
                self.scenario.nation,
                &self.oracle.rules,
            );
            draws.source = Some((npc, owner));
            draws.roll_death(&tables, npc_row);
        }
    }

    async fn check_periodic(&mut self, fire: &SkillFire, start: u64, periodic: Vec<oracle::Periodic>) {
        if periodic.is_empty() {
            return;
        }
        self.periodic_checks += 1;
        let mut schedule = BTreeMap::<u64, Vec<_>>::new();
        let mut extra_tick = 0;
        for period in periodic {
            extra_tick = extra_tick
                .max(start + (period.interval * 20.0 * f64::from(period.count + 1) - 1e-10).ceil() as u64);
            // SKS-055: the NPC holds the status, so observe its schedule without expecting hits.
            if !period.affects_vitals {
                continue;
            }
            for n in 1..=period.count {
                schedule
                    .entry(start + (period.interval * 20.0 * f64::from(n) - 1e-10).ceil() as u64)
                    .or_default()
                    .push(period);
            }
        }
        let mut cursor = self.a.trace.len();
        for (tick, periods) in schedule {
            assert!(tick > self.tick, "over-time tick already passed");
            self.advance(tick - self.tick - 1, true).await;
            assert!(
                self.find_effect(cursor, fire.cast).is_none(),
                "periodic effect before its deadline"
            );
            let before = self.snapshot().await;
            self.advance(1, true).await;
            self.replay_deaths(&mut self.inputs().await);
            for period in periods {
                let (at, effect) = self
                    .find_effect(cursor, fire.cast)
                    .expect("missing periodic effect");
                assert_eq!(at, tick);
                let initial = &before[&period.target];
                let mut after = initial.clone();
                let (hp, mp) = stat_change(period.stat, i64::from(period.change));
                after.change(hp, mp);
                assert_eq!(effect.entries, [initial.hit(&after, SkillHitResult::Hit)]);
                cursor += self.a.trace[cursor..]
                    .iter()
                    .position(|(_, msg)| {
                        matches!(msg,
                    ServerMessage::SkillEffect(effect) if effect.cast == fire.cast)
                    })
                    .unwrap()
                    + 1;
            }
        }
        self.advance(extra_tick.saturating_sub(self.tick), true).await;
        assert!(
            self.find_effect(cursor, fire.cast).is_none(),
            "unexpected periodic effect"
        );
    }

    async fn visible_status(
        &mut self,
        skill: u32,
        status: oracle::Status,
        start: u64,
        a_cursor: usize,
        b_cursor: usize,
    ) {
        self.visible_checks += 1;
        let entries = &self.b.trace[b_cursor..];
        let entry = entries
            .iter()
            .filter(|(tick, _)| *tick == start)
            .find_map(|(_, message)| status_entry(message, skill, status.id))
            .expect("StatusUpdate setting B's visible status at landing");
        let instance = entry.instance;
        assert_eq!(entry.total, Some(status.duration as f32));
        let visible = |message: &ServerMessage| match message {
            ServerMessage::EntityStatuses(update) if update.id == status.target => Some(
                update
                    .statuses
                    .iter()
                    .any(|entry| entry.status == status.id && entry.skill == Some(skill)),
            ),
            _ => None,
        };
        assert!(
            self.a.trace[a_cursor..]
                .iter()
                .any(|(tick, msg)| *tick == start && visible(msg) == Some(true)),
            "A missed EntityStatuses setting B's visible status"
        );
        let end = start + seconds(status.duration);
        let mut cursor = self.a.trace.len();
        let owner_cursor = self.b.trace.len();
        if end > self.tick {
            self.advance(end - self.tick - 1, true).await;
            assert!(
                !self.a.trace[cursor..]
                    .iter()
                    .any(|(_, msg)| visible(msg) == Some(false)),
                "early visible expiry"
            );
            cursor = self.a.trace.len();
            self.advance(1, true).await;
        }
        assert!(
            self.a.trace[cursor..]
                .iter()
                .any(|(tick, msg)| *tick == end && visible(msg) == Some(false)),
            "A missed EntityStatuses clearing B at tick {end}"
        );
        assert!(
            self.b.trace[owner_cursor..].iter().any(|(tick, msg)| *tick == end
                && matches!(msg, ServerMessage::StatusUpdate(update) if update.removed.contains(&instance))),
            "B missed StatusUpdate clearing instance {instance} at tick {end}"
        );
    }

    async fn scenario(&mut self) {
        let transforms = self.transforms();
        let (kinds, learn) = self.picks(&transforms);
        if !self.external {
            assert_eq!(
                kinds.len(),
                KINDS.len(),
                "synthetic release must cover every M9 effect kind"
            );
        }
        let monster = self.ensure_monster().await;
        let helper = self.try_gm("help").await;
        self.gm_cast = helper.text.split(", ").any(|word| word == "cast");
        let mut skipped = Vec::new();
        let mut covered = BTreeSet::new();
        let mut ran = BTreeSet::new();

        // Extend while the source status still runs, then cover the other profile
        // kinds and published probes. Resurrect after the friendly casts.
        let mut steps: Vec<_> = ["status", "extend"]
            .into_iter()
            .filter_map(|name| kinds.get(name).copied())
            .collect();
        steps.extend(
            kinds
                .iter()
                .filter(|(name, _)| !matches!(**name, "status" | "extend" | "resurrect"))
                .map(|(_, &id)| id),
        );
        steps.extend(self.scenario.cast_probes().map(|(_, id)| id));
        if !self.external && self.gm_cast {
            let gm_only = fixture::GM_ONLY_SCRIPT;
            assert!(learn[&gm_only].is_none());
            steps.push(gm_only);
        } else if !self.external {
            eprintln!(
                "T-SKS-16 synthetic GM-only script probe skipped: wave 4b GM cast unavailable on this base"
            );
        }
        steps.extend(kinds.get("resurrect").copied());

        for id in steps {
            if !ran.insert(id) {
                continue;
            }
            let effects: Vec<_> = self
                .content()
                .server_data
                .skills
                .effects
                .as_ref()
                .unwrap()
                .for_skill(id)
                .map(|effect| effect.kind)
                .collect();
            let names: Vec<_> = kinds
                .iter()
                .filter(|(_, picked)| **picked == id)
                .map(|(name, _)| *name)
                .collect();
            let mut transform = None;
            if let Some(setup) = learn[&id] {
                transform = self
                    .cast_form(&self.skill(id), &transforms)
                    .unwrap_or_else(|reason| panic!("skills row {id} cannot be prepared because {reason}"));
                if let Some(required) = transform {
                    self.apply_transform(required).await;
                } else {
                    self.clear_incompatible_form(id).await;
                }
                self.train(id, setup).await;
            } else if !self.gm_cast {
                skipped.extend(names.into_iter().map(|name| (name, id, "wave 4b GM cast")));
                continue;
            }
            let monster = self.ensure_monster().await;
            if effects.contains(&EffectKind::Wear) && !self.external {
                self.gm(&format!("equip exit_armour 1002 {B}")).await;
            }
            let to_cure = if effects.contains(&EffectKind::Cure) {
                self.seed_cure(monster).await
            } else {
                None
            };
            if Some(id) == self.scenario.heal {
                self.wound_peer(monster).await;
            }
            let resurrect_reagents = if effects.contains(&EffectKind::Resurrect) {
                self.prepare_resurrection(id).await
            } else {
                BTreeMap::new()
            };
            let party_pick = learn[&id].is_some() && self.skill(id).aim == Aim::PartyPick;
            if party_pick {
                self.start_party().await;
            }
            let request = self.aim(id, monster).await;
            if learn[&id].is_none() {
                self.refusal(request.clone(), SkillCode::NotKnown).await;
            }
            let before_b = self.b.trace.len();
            let before_a = self.a.trace.len();
            let retry = id == self.scenario.cooldown_probe || self.scenario.instant == Some(id);
            self.cast(request.clone(), learn[&id].is_none(), retry).await;
            self.check_side_effects(id, &effects, monster, before_a, before_b)
                .await;
            for (item, (before, cost)) in resurrect_reagents {
                assert_eq!(
                    count_item(&self.b.items, item) + cost,
                    before,
                    "skill {id} did not take the resurrection reagent from B"
                );
            }
            if let Some(instance) = to_cure {
                assert!(
                    self.b.trace[before_b..].iter().any(|(_, msg)| matches!(msg,
                    ServerMessage::StatusUpdate(update) if update.removed.contains(&instance))),
                    "skill {id} did not cure B's instance {instance}"
                );
            }
            if id == self.scenario.cooldown_probe {
                self.range_probe(&request, monster).await;
            }
            if let Some(transform) = transform {
                self.end_form_status(transform.status).await;
                self.batch().await;
            }
            if party_pick {
                self.end_party().await;
            }
            covered.extend(names);
        }
        for (name, id, missing) in &skipped {
            eprintln!("T-SKS-16 skipped {name} (skill {id}): {missing} unavailable on this base");
        }
        assert_eq!(
            covered.len() + skipped.len(),
            kinds.len(),
            "unaccounted profile effect kind"
        );
        eprintln!("T-SKS-16 checked effects: {covered:?}");
        if self.visible_checks == 0 {
            // SKS-055 coverage requires a visible, timed buff that A can put on B in this session.
            let skills = &self.content().server_data.skills;
            let candidate = skills.effects.as_ref().is_some_and(|effects| {
                effects.iter().any(|effect| {
                    let skill = self.skill(effect.skill);
                    effect.kind == EffectKind::Status
                        && effect.duration > 0.0
                        && effect.beneficial != Some(false)
                        && status_can_reach_peer(&skill, &effect)
                        && learn[&skill.id].is_some()
                        && self.cast_form(&skill, &transforms).is_ok()
                        && effect
                            .status
                            .and_then(|id| u16::try_from(id).ok())
                            .and_then(|id| skills.status(id))
                            .is_some_and(|status| status.visible)
                })
            });
            assert!(
                !candidate,
                "configure CS_M9_EXIT_BUFF to use an eligible visible, timed buff on B"
            );
            eprintln!(
                "T-SKS-16 skipped the visible-status check: no eligible visible, timed buff can target B"
            );
        }
        if covered.contains("over_time") {
            assert!(
                self.periodic_checks > 0,
                "over_time must produce a scheduled status"
            );
        }
        // The monster must have been spawned with the GM command even if the ranged
        // or area probes later required a fresh target.
        assert!(monster != self.a.id);
        npc::exercise(self).await;
    }

    async fn seed_cure(&mut self, monster: EntityId) -> Option<u32> {
        let cursor = self.b.trace.len();
        if !self.external {
            let request = self.aim(16, monster).await;
            self.cast(request, false, false).await;
        } else {
            let status = self
                .scenario
                .debuff
                .and_then(|id| {
                    self.content()
                        .server_data
                        .skills
                        .effects
                        .as_ref()?
                        .for_skill(id)
                        .filter(|effect| effect.kind != EffectKind::Transform)
                        .find_map(|effect| {
                            effect.status.and_then(|status| {
                                self.content().server_data.skills.status(status.try_into().ok()?)
                            })
                        })
                })
                .map(|status| status.key.to_owned());
            let Some(status) = status.filter(|_| self.gm_cast) else {
                eprintln!("T-SKS-16 packaged cure setup skipped: needs a debuff row and GM status");
                return None;
            };
            self.gm(&format!("status {status} -1 {B}")).await;
            self.batch().await;
        }
        Some(
            self.b.trace[cursor..]
                .iter()
                .find_map(|(_, msg)| match msg {
                    ServerMessage::StatusUpdate(update) => update
                        .set
                        .iter()
                        .find(|entry| !entry.beneficial)
                        .map(|entry| entry.instance),
                    _ => None,
                })
                .expect("cure setup should apply a harmful status to B"),
        )
    }

    async fn prepare_resurrection(&mut self, skill: u32) -> BTreeMap<u32, (u32, u32)> {
        // SKS-061 checks the corpse's level and takes the reagent from the recipient.
        let mut minimum_level = 0;
        let mut reagents = BTreeMap::<u32, u32>::new();
        let effects = self.content().server_data.skills.effects.as_ref().unwrap();
        for effect in effects
            .for_skill(skill)
            .filter(|row| row.kind == EffectKind::Resurrect)
        {
            minimum_level = minimum_level.max(effect.min_level);
            if let Some(item) = effect.target_item.filter(|_| effect.target_item_count > 0) {
                *reagents.entry(item).or_default() += u32::from(effect.target_item_count);
            }
        }
        if unsigned(&self.actor(self.b.id).await.view, "level").unwrap() < u32::from(minimum_level) {
            self.gm(&format!("level {minimum_level} {B}")).await;
        }
        self.batch().await;
        for (&item, &cost) in &reagents {
            let deficit = cost.saturating_sub(count_item(&self.b.items, item));
            if deficit > 0 {
                self.gm(&format!("give {item} {deficit} {B}")).await;
            }
        }
        self.gm(&format!("kill {B}")).await;
        self.batch().await;
        let corpse = self.actor(self.b.id).await;
        assert_eq!(corpse.hp, 0);
        assert!(
            unsigned(&corpse.view, "level").unwrap() >= u32::from(minimum_level),
            "skill {skill} requires a higher-level corpse"
        );
        reagents
            .into_iter()
            .map(|(item, cost)| (item, (count_item(&self.b.items, item), cost)))
            .collect()
    }

    async fn wound_peer(&self, monster: EntityId) {
        let before = self.actor(self.b.id).await.hp;
        self.watch().await;
        for _ in 0..12 {
            self.applied(Command::NpcStrike {
                attacker: monster,
                target: self.b.id,
                skill: None,
            })
            .await;
            self.oracle.strike(&mut self.inputs().await);
            let hp = self.actor(self.b.id).await.hp;
            assert!(hp > 0, "healing setup must leave B alive");
            if hp < before {
                return;
            }
        }
        panic!("monster did not wound B for the friendly heal probe");
    }

    async fn range_probe(&mut self, request: &SkillCast, monster: EntityId) {
        assert_eq!(
            request.target,
            Some(monster),
            "range probe must address the monster"
        );
        let skill = self.skill(request.skill);
        let profile = &self.content().profile;
        let actor = self.actor(self.a.id).await;
        let range = match skill.range_mode {
            RangeMode::Fixed => f64::from(skill.range),
            RangeMode::Reach => {
                actor.view.field("reach").and_then(|v| v.as_real()).unwrap_or(2.0)
                    * f64::from(skill.range_scale)
            }
            RangeMode::Unlimited => panic!("range probe must be bounded"),
        };
        let mut limit = range
            + profile.float("skills.range_tolerance").unwrap_or(1.0)
            + profile.float("skills.range_margin").unwrap_or_default();
        if profile.bool("skills.range_target_radius").unwrap_or(true) {
            let target = self.content().server_data.npc(self.scenario.monster).unwrap();
            limit += f64::from(target.template.body_radius);
        }
        if profile.bool("skills.range_caster_radius").unwrap_or(false) {
            limit += profile.float("combat.player_radius").unwrap_or(0.5);
        }
        self.wait_cooldown(request.skill).await;
        let monster = self.ensure_monster().await;
        let mut far = actor.pos();
        far[0] += self.scenario.far.unwrap_or((limit + 2.0).max(16.0) as f32);
        let far = self.ground(far).await;
        assert!(
            distance(actor.pos(), far) > limit + 1.0,
            "CS_M9_EXIT_FAR_DISTANCE_M must exceed the effective target range by more than 1 m"
        );
        self.applied(Command::MoveNpc(monster, far)).await;
        let far_request = self.request(request.skill, Some(monster), None);
        self.refusal(far_request, SkillCode::TooFar).await;
        self.applied(Command::MoveNpc(monster, self.site)).await;
    }

    async fn check_side_effects(&self, id: u32, kinds: &[EffectKind], monster: EntityId, a: usize, b: usize) {
        if kinds.contains(&EffectKind::Wear) && !self.external {
            assert!(
                self.b.trace[b..].iter().any(|(_, msg)| matches!(msg,
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Wear)),
                "skill {id} did not wear B's armour"
            );
        }
        if kinds.contains(&EffectKind::Resurrect) {
            assert!(
                self.b.trace[b..].iter().any(|(_, msg)| matches!(msg,
                ServerMessage::Respawn(respawn) if respawn.zone == self.scenario.zone && respawn.hp > 0)),
                "skill {id} did not resurrect B in the session zone"
            );
        }
        if kinds.contains(&EffectKind::Transform) {
            assert!(
                self.b.trace[b..].iter().any(|(_, msg)| matches!(msg,
                ServerMessage::EntityLooks(looks) if looks.id == self.a.id)),
                "skill {id} did not broadcast the form"
            );
        }
        if kinds.contains(&EffectKind::Warp) {
            assert!(
                self.a.trace[a..]
                    .iter()
                    .chain(&self.b.trace[b..])
                    .any(|(_, msg)| matches!(msg, ServerMessage::Teleport(_))),
                "skill {id} did not teleport its target"
            );
        }
        if kinds.contains(&EffectKind::Taunt) {
            assert!(
                matches!(self.command(Command::InspectBrain(monster)).await,
                Some(Reply::Brain { target: Some(target), .. }) if target == self.a.id),
                "skill {id} did not taunt the monster"
            );
        }
        if kinds.contains(&EffectKind::Extend) {
            assert!(self.a.trace[a..].iter().any(|(_, msg)| matches!(msg,
                ServerMessage::StatusUpdate(update) if update.set.iter().any(|entry| entry.extended && Some(entry.instance) == self.own_status))),
                "skill {id} did not extend the selected status");
        }
    }
}

fn count_item(inventory: &[ItemSlot], item: u32) -> u32 {
    inventory
        .iter()
        .filter(|slot| slot.inst.item == item)
        .map(|slot| slot.inst.count)
        .sum()
}

fn status_entry(message: &ServerMessage, skill: u32, status: u16) -> Option<&StatusEntry> {
    match message {
        ServerMessage::StatusUpdate(update) => update
            .set
            .iter()
            .find(|entry| entry.status == status && entry.skill == Some(skill)),
        _ => None,
    }
}

pub(super) fn starting_character<'a>(
    content: &ContentBundle,
    zone: u16,
    nation: u8,
    name: &'a str,
    gm: GmLevel,
    position: [f32; 3],
) -> JoinCharacter<'a> {
    let creation = &content.profile.front_data().creation;
    let (race, class, base) = creation.race_ids().into_iter().find_map(|race| {
        let race_nation = creation.table("races")?.get(race)?.get("nation");
        if matches!(race_nation, Some(Cell::UInt(row_nation)) if row_nation != 0 && row_nation != u64::from(nation)) {
            return None;
        }
        let class = creation.default_class(race)?;
        Some((race, class, creation.creation(race, class)?.base))
    }).unwrap_or((1, 1, Vec::new()));
    let mut stats: Vec<_> = creation
        .table("creation_stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .map(|row| {
            let int = |field| match row.get(field) {
                Some(Cell::UInt(value)) => value,
                _ => unreachable!(),
            };
            (int("order"), int("id"))
        })
        .collect();
    stats.sort_unstable();
    let stats = stats
        .into_iter()
        .zip(base)
        .map(|((_, id), value)| cs_storage::StatValue {
            id: id.try_into().unwrap(),
            value,
        })
        .collect();
    JoinCharacter {
        name,
        gm,
        nation,
        zone,
        position,
        race: race.try_into().unwrap(),
        class: class.try_into().unwrap(),
        stats,
        standing: Default::default(),
    }
}

async fn run(release: &BuiltRelease, external: Option<&Path>, scenario: &Scenario) -> Stream {
    let (_work, _, mut config, tls) = login_network::fixture(release);
    if let Some(root) = external {
        profile_release(&mut config.content, root);
        if config.content.realm_file.is_some() {
            // The exact signed-directory loader verifies the signature without
            // updating an operator's release history during either replay.
            config.content.release_dir = Some(root.to_owned());
        }
    }
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(scenario.seed);
    config.worlds[0].outbound_capacity = 4096;
    config.limits.rate_gm_burst = 2048;
    config.limits.rate_items_burst = 8192;
    config.limits.rate_other_burst = 8192;
    config.limits.rate_combat_burst = 4096;
    let server = Server::start(config).await.unwrap();
    let content = server.content();
    let zone = scenario.zone;
    validate_skill_configuration(content, scenario);
    let origin = content.hosted_zones[&zone].data.start.position;
    let mut site = scenario.site.unwrap_or(origin);
    if let Some((trainer, at)) = scenario.trainer {
        assert!(
            content.server_data.npc(trainer).is_some(),
            "missing trainer {trainer}"
        );
        site = scenario.site.or(at).unwrap_or(origin);
    }
    let server_ref = &server;
    let ground = |point| async move {
        match server_ref
            .test_combat(WORLD, zone, Command::GroundPoint(point))
            .await
        {
            Some(Reply::GroundPoint(point)) => point,
            other => panic!("no ground at {point:?}: {other:?}"),
        }
    };
    let site = ground(site).await;
    let [x, y, z] = site;
    let a_pos = ground([x - 1.5, y, z]).await;
    let b_pos = ground([x - 1.5, y, z + 2.0]).await;
    let rng = Rng::seeded(scenario.seed ^ (u64::from(WORLD) << 16) ^ u64::from(zone));
    initial_placement(&server, zone, &rng).await;

    // Ambient actors would insert unrelated actions/draws between the skill steps.
    // Their initial placement still consumes the original release's draws.
    let templates: BTreeSet<_> = content
        .server_data
        .spawns(zone)
        .map(|row| row.npc.template.id)
        .collect();
    for template in templates {
        while let Some(Reply::NpcSpawn { id, .. }) = server
            .test_combat(WORLD, zone, Command::SpawnedNpc(template))
            .await
        {
            assert!(matches!(
                server.test_combat(WORLD, zone, Command::DespawnNpc(id)).await,
                Some(Reply::Applied)
            ));
        }
    }
    let mut peers = Vec::new();
    let quests = content.tables.get("quests");
    let has_login_events = content.profile.int("events.on_login").unwrap_or_default() != 0
        || quests.is_some_and(|quests| quests.rows().next().is_some());
    let login_barrier = has_login_events.then(|| {
        (0_u32..=u32::MAX)
            .find(|&id| quests.is_none_or(|quests| quests.get(id).is_none()))
            .expect("there is an unused quest ID")
    });
    let helper_nation = content
        .profile
        .front_data()
        .creation
        .table("nations")
        .and_then(|table| {
            table.rows().find_map(|row| match row.get("id") {
                Some(Cell::UInt(nation)) if nation != u64::from(scenario.nation) => u8::try_from(nation).ok(),
                _ => None,
            })
        })
        .unwrap_or(scenario.nation);
    for (name, gm, at) in [
        (A, GmLevel::Player, a_pos),
        (B, GmLevel::Player, b_pos),
        (GM, GmLevel::Administrator, site),
    ] {
        let nation = if gm == GmLevel::Administrator {
            helper_nation
        } else {
            scenario.nation
        };
        let setup = starting_character(content, zone, nation, name, gm, at);
        let (bot, entered, entry) = join_as(&server, &tls, setup).await;
        let mut peer = Peer {
            bot,
            id: entered.entity,
            trace: Vec::new(),
            items: entry.inventory.unwrap().slots,
        };
        if let Some(unused_quest) = login_barrier {
            peer.drain_login_events(unused_quest).await;
        }
        peers.push(peer);
    }
    let [a, b, helper]: [Peer; 3] = peers.try_into().ok().unwrap();
    let actors = BTreeSet::from([a.id, b.id, helper.id]);
    let mut session = Session {
        server: &server,
        a,
        b,
        helper,
        actors,
        scenario,
        site,
        oracle: Oracle {
            rules: Rules::load(content),
            rng,
        },
        seq: 0,
        tick: 0,
        monster: None,
        own_status: None,
        cooldowns: BTreeMap::new(),
        party: None,
        gm_cast: false,
        external: external.is_some(),
        visible_checks: 0,
        periodic_checks: 0,
    };
    for (id, level) in [(session.a.id, 0), (session.b.id, 0), (session.helper.id, 3)] {
        assert_eq!(unsigned(&session.actor(id).await.view, "gm"), Some(level));
    }
    let a = session.actor(session.a.id).await;
    let b = session.actor(session.b.id).await;
    assert_eq!(session.oracle.relation(content, &a, &b), "friend");
    assert_eq!(session.oracle.relation(content, &b, &a), "friend");
    session.gm(&format!("level {} {B}", scenario.level)).await;
    session.scenario().await;
    session.batch().await;
    let Session { a, b, helper, .. } = session;
    let stream = [a.trace, b.trace, helper.trace];
    drop((a.bot, b.bot, helper.bot));
    server.shutdown().await.unwrap();
    stream
}

async fn replay(release: &BuiltRelease, external: Option<&Path>, scenario: &Scenario) {
    let first = run(release, external, scenario).await;
    let second = run(release, external, scenario).await;
    for (peer, (first, second)) in [A, B, GM].into_iter().zip(first.iter().zip(&second)) {
        for (index, (left, right)) in first.iter().zip(second).enumerate() {
            assert_eq!(left, right, "{peer} seeded world message {index}");
        }
        assert_eq!(first.len(), second.len(), "{peer} seeded stream length");
    }
}

#[tokio::test]
async fn t_sks_16_replay_ignores_hourly_server_clock() {
    async fn query(peer: &mut Peer, npc: EntityId) -> Vec<(u64, ServerMessage)> {
        peer.bot.class_change_query(npc).unwrap();
        peer.receive(0, |message| {
            assert!(
                matches!(message, ServerMessage::ClassChangeOffer(offer) if offer.npc == npc),
                "expected the next packet to be the class offer, got {message:?}"
            );
            Some(())
        })
        .await;
        std::mem::take(&mut peer.trace)
    }

    let release = super::build_synthetic_release(Default::default());
    let (_work, _, mut config, tls) = login_network::fixture(&release);
    config.manual_zone_ticks_for_test = true;
    let clock = config.war.set_clock_for_test(3_599);
    let server = Server::start(config).await.unwrap();
    let (bot, entered, entry) =
        super::m6_exit::join(&server, &tls, A, GmLevel::Player, 1, 1, [4.0, 0.0, 4.0]).await;
    let (mut observer, observed, _) =
        super::m6_exit::join(&server, &tls, B, GmLevel::Player, 1, 1, [5.0, 0.0, 4.0]).await;
    let id = entered.entity;
    let mut peer = Peer {
        bot,
        id,
        trace: Vec::new(),
        items: entry.inventory.unwrap().slots,
    };
    peer.drain(0).await;
    peer.trace.clear();
    let first = query(&mut peer, id).await;

    // The world actor queues the resend for both residents before the observer receives it.
    clock.set(3_600);
    super::network_support::receive_matching(
        &mut observer,
        "hourly ServerClock",
        |message| matches!(message, ServerMessage::ServerClock(clock) if clock.utc == 3_600),
    )
    .await;

    assert_eq!(first, query(&mut peer, id).await);
    assert_ne!(first, query(&mut peer, observed.entity).await);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_16_m9_exit_bot_session() {
    let synthetic = fixture::release(false);
    replay(&synthetic, None, &Scenario::synthetic()).await;
    if let Some(root) = env::var_os("CS_M9_EXIT_RELEASE") {
        replay(&synthetic, Some(Path::new(&root)), &Scenario::external()).await;
    } else {
        eprintln!("T-SKS-16 packaged profile skipped: CS_M9_EXIT_RELEASE is unset");
    }
}

#[tokio::test]
async fn t_sks_16_transform_prerequisite_replays_rng_and_cast_speed() {
    let synthetic = fixture::release(true);
    replay(&synthetic, None, &Scenario::synthetic()).await;
}

#[tokio::test]
async fn t_sks_16_inert_npc_status_has_no_periodic_effect_messages() {
    let synthetic = fixture::release_with_inert_npc_status();
    replay(&synthetic, None, &Scenario::synthetic()).await;
}

#[tokio::test]
async fn t_sks_16_fatal_cast_refills_vitals_on_level_up() {
    let synthetic = fixture::release_with_level_up();
    let mut scenario = Scenario::synthetic();
    scenario.area = Some(fixture::LEVEL_UP_SKILL);
    let [a, ..] = run(&synthetic, None, &scenario).await;
    let (index, (tick, ServerMessage::SkillEffect(effect))) = a
        .iter()
        .enumerate()
        .find(|(_, (_, message))| {
            matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == fixture::LEVEL_UP_SKILL)
        })
        .unwrap()
    else {
        unreachable!();
    };
    assert!(
        a[index + 1..]
            .iter()
            .take_while(|(at, _)| at == tick)
            .any(|(_, message)| matches!(message,
                ServerMessage::LevelChange(change) if Some(change.id) == effect.caster
                    && change.level > scenario.level)),
        "the lethal cast must level up its caster after the skill result"
    );
}

#[tokio::test]
async fn t_sks_16_picks_skill_allowed_in_the_session_zone() {
    let synthetic = fixture::release_with_zone_restrictions();
    let [a, ..] = run(&synthetic, None, &Scenario::synthetic()).await;
    assert!(a.iter().any(|(_, message)| matches!(message,
            ServerMessage::SkillEffect(effect) if effect.skill == fixture::ZONE_WARP)));
}

#[tokio::test]
#[should_panic(expected = "CS_M9_EXIT_SPECIAL_SKILL names skills row 7, whose zones exclude session zone 1")]
async fn t_sks_16_names_the_zone_restricted_skill_setting() {
    let synthetic = fixture::release_with_zone_restrictions();
    let mut scenario = Scenario::synthetic();
    scenario.special.1 = Some(fixture::RESTRICTED_WARP);
    run(&synthetic, None, &scenario).await;
}
