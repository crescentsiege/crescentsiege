//! Adapts the world session and profile to the entity simulation.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_engine::{assets::Result, scene::WorldScene};
use cs_formats::{
    table::{RowRef, Value},
    zone::Area,
};
use cs_profile::{
    Profile,
    engine::{
        hud::{self, RelationUse},
        items::EQUIPMENT_SLOTS,
        looks::LOOKS,
        npcs::NPC_TEMPLATES,
    },
};
use cs_world::{
    collision::{Hit, Ray},
    entities::{self, EntityId, EntityStore, Kind, MoveSample, Spawn, Speeds, Traits},
    items::{EquipmentSlots, outfit::WearBands},
    looks::LookDimensions,
    movement::{CharacterContact, Form, Mode, MovementSettings, MovementWorld, Vec2, Vec3},
};

use crate::{
    front::roles::FrontContent,
    session::{messages as wire, messages::ServerMessage},
};

use super::hostility::{Hostility, ZoneRules};

#[derive(Debug)]
pub(crate) struct WorldEntities {
    pub store: EntityStore,
    pub selected: Option<EntityId>,
    pub skills: crate::skills::cast::Casts,
    pub hide_other_characters: bool,
    pub targeting: super::pick::Targeting,
    pub hostility_areas: Option<Arc<[Area]>>,
    zone: u16,
    server_zone_rules: Option<ZoneRules>,
    own_nation: u8,
    pub(crate) clan_relations: Arc<[crate::session::social::ClanRelation]>,
    max_hp: u32,
    player_speeds: Speeds,
    defaults: LookDimensions,
    neutral_nations: Vec<u8>,
    neutral_types: Vec<hud::NeutralType>,
    missing_templates: BTreeSet<u32>,
    pending_corpses: BTreeMap<EntityId, EntityId>,
    /// The `detect_range` of each held own status instance whose `states` include `detect`.
    own_detect: BTreeMap<u32, f32>,
    /// The last `SelfStats.attack_interval` (ENT-060), kept through zone changes; INP-063's stall span counts it.
    pub(crate) attack_interval: Option<f32>,
    /// The last `SelfStats.attack_reach`, kept until another arrives; INP-064's server reach clamp uses it in place
    /// of the weapon's `reach` (Q-1753).
    pub(crate) attack_reach: Option<f32>,
    /// The last `SelfStats.attack_centre_limit` (0 = off), kept until another arrives; INP-064's server reach clamp
    /// also keeps the approach inside a positive one (Q-1780).
    pub(crate) attack_centre_limit: Option<f32>,
    /// The own entity's repeating swing (ENT-060, Q-2289).
    own_swing: entities::strike::OwnSwingChain,
    /// TST-050 (sequence trace): what the last frame gave the own swings, for [`Self::own_swing_trace`].
    #[cfg(feature = "dev")]
    last_swing_frame: Option<entities::strike::OwnSwingFrame>,
}

impl WorldEntities {
    /// [`Self::with_seed`] with the presentation seed 0.
    #[cfg(test)]
    pub(crate) fn new(profile: &Profile, zone: u16) -> Self {
        Self::with_seed(profile, zone, 0)
    }

    /// The entities of `zone`, whose presentation choices (specs/2A) draw from ENG-100's entity stream seeded with
    /// `seed`, the presentation random source's seed.
    pub fn with_seed(profile: &Profile, zone: u16, seed: u64) -> Self {
        let movement = MovementSettings::from_profile(profile);
        Self {
            store: EntityStore::with_profile(profile, seed),
            selected: None,
            skills: Default::default(),
            hide_other_characters: false,
            targeting: Default::default(),
            hostility_areas: None,
            zone,
            server_zone_rules: None,
            own_nation: 0,
            clan_relations: Arc::default(),
            max_hp: 0,
            player_speeds: Speeds {
                walk: movement.walk_speed,
                run: movement.run_speed,
                back: movement.back_speed,
            },
            defaults: LookDimensions::defaults(profile),
            neutral_nations: hud::neutral_nations(profile),
            neutral_types: hud::neutral_types(profile),
            missing_templates: BTreeSet::new(),
            pending_corpses: BTreeMap::new(),
            own_detect: BTreeMap::new(),
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
            own_swing: Default::default(),
            #[cfg(feature = "dev")]
            last_swing_frame: None,
        }
    }

    pub fn change_zone(&mut self, zone: u16) {
        self.zone = zone;
        self.server_zone_rules = None;
        self.hostility_areas = None;
        self.selected = None;
        self.targeting.change_zone();
        self.skills = Default::default();
        self.store.change_zone();
        self.pending_corpses.clear();
        self.own_swing = Default::default();
    }

    /// ENT-060 (Q-2289): the own entity's swings of this frame, after its movement and before its animation.
    pub(crate) fn update_own_swing(&mut self, now: f64, frame: entities::strike::OwnSwingFrame) {
        #[cfg(feature = "dev")]
        {
            self.last_swing_frame = Some(frame);
        }
        self.store.update_own_swing(now, &mut self.own_swing, frame);
    }

    /// TST-050 (sequence trace): the own swing's state after this frame, as one line without its time: the own
    /// overlay (serial, `repeat`, `interval`), the chain, what the frame gave the swings (`armed`: auto-attack may
    /// swing, `own_swing_armed`; `cut`: auto-attack went off or on, `swing_cut`), whether the interval has passed at
    /// `now`, and the last model attach (ENT-091's `preserve`). `None` without an own entity.
    #[cfg(feature = "dev")]
    pub(crate) fn own_swing_trace(&self, now: f64) -> Option<String> {
        let own = self.store.own_entity()?;
        let frame = self.last_swing_frame.unwrap_or_default();
        Some(format!(
            "swing {} chain {} armed {} attackable {} cut {} command {} ready {} {}",
            own.overlay_trace(),
            self.own_swing.repeating(),
            frame.armed,
            frame.attackable,
            frame.cut,
            frame.command.is_some(),
            self.store.own_swing_ready(now),
            own.redress_trace(),
        ))
    }

    /// SKC-057 (Q-2289): the player's command ends the own main skill action at once
    /// ([`crate::skills::cast::Casts::end_own_action`]); the cast lock on `controls` follows on this frame, so a
    /// swing can start and a further main trigger is accepted. Returns whether an action ended.
    pub(crate) fn end_own_skill_action(
        &mut self,
        controls: &mut super::controls::WorldControls,
        profile: &Profile,
        now: f64,
    ) -> bool {
        if !self.skills.end_own_action(&mut self.store, profile, now) {
            return false;
        }
        controls.mover.locks.casting = self.skills.refresh_lock(&mut self.store, profile);
        true
    }

    /// SKC-057 (Q-2289, Q-2384): auto-attack switching off, or on against an attackable target, before the fire of the
    /// own main cast with a cast time fails it ([`crate::skills::cast::Casts::cancel_own_before_fire`]): `SkillCancel`
    /// goes to the server (SKS-041) and the cast lock on `controls` follows on this frame. Returns the cast's token,
    /// whose aim [`crate::front::FrontRuntime::finish_own_cast_cancel`] ends after the frame's input.
    pub(crate) fn cancel_own_cast_before_fire(
        &mut self,
        controls: &mut super::controls::WorldControls,
        profile: &Profile,
        messages: &mut Vec<wire::ClientMessage>,
    ) -> Option<u32> {
        let token = self.skills.cancel_own_before_fire(&mut self.store, profile)?;
        controls.mover.locks.casting = self.skills.refresh_lock(&mut self.store, profile);
        messages.push(wire::ClientMessage::SkillCancel);
        Some(token)
    }

    pub fn zone(&self) -> u16 {
        self.zone
    }

    /// Begins the frame on the store's fade clock: entity fades integrate the clamped dt (ENG-022, Q-1678).
    pub fn begin_frame(&mut self, time: cs_engine::clock::FrameTime) {
        self.store.begin_frame(time.now, time.dt, time.clamped);
    }

    pub fn zone_rules(&self, content: &FrontContent) -> ZoneRules {
        self.server_zone_rules
            .unwrap_or_else(|| ZoneRules::from_zone(content, self.zone))
    }

    pub fn bind_hostility_areas(&mut self, zone: u16, areas: &[Area]) {
        if zone == self.zone && self.hostility_areas.is_none() {
            self.hostility_areas = Some(Arc::from(areas));
        }
    }

    pub fn hostility<'a>(&'a self, content: &'a FrontContent) -> Hostility<'a> {
        Hostility::new(
            content,
            self.zone,
            self.zone_rules(content),
            self.hostility_areas.as_deref().unwrap_or_default(),
        )
        .with_relations(&self.clan_relations)
    }

    /// Whether `caster` may attack `target` by the zone's hostility, as the stances judge it (SKS-038, Q-2661: only
    /// such a cast's shot flies straight).
    pub(crate) fn may_attack(&self, content: &FrontContent, caster: EntityId, target: EntityId) -> bool {
        let (Some(caster), Some(target)) = (self.store.get(caster), self.store.get(target)) else {
            return false;
        };
        self.hostility(content).hostile_between(
            caster,
            target,
            self.store.own_entity(),
            &self.targeting.party,
        )
    }

    pub fn judge_stances(&mut self, content: &FrontContent) {
        let hostility = Hostility::new(
            content,
            self.zone,
            self.zone_rules(content),
            self.hostility_areas.as_deref().unwrap_or_default(),
        )
        .with_relations(&self.clan_relations);
        let party = &self.targeting.party;
        self.store
            .judge_stance_targets(self.selected, |player, target, own| {
                target.life != entities::Life::Removing
                    && !target.hidden_enemy()
                    && !(self.hide_other_characters
                        && target.kind == Kind::Player
                        && own.is_none_or(|own| own.id != target.id))
                    && hostility.hostile_between(player, target, own, party)
            });
    }

    pub fn observe(&mut self, message: &ServerMessage, content: &FrontContent, now: f64) -> bool {
        let own_gm_changed = matches!(message, ServerMessage::EntityState { id, state, .. }
            if self.store.own_entity().is_some_and(|own| own.id == *id && (own.state ^ state) & wire::state_bits::GM != 0));
        if let Err(error) = self.apply(message, content, now) {
            tracing::warn!(%error, "discarding invalid entity data");
            return false;
        }
        match message {
            ServerMessage::EntitySpawn { id, .. } | ServerMessage::EntityLooks { id, .. } => {
                let form = self.store.get(*id).and_then(|entity| entity.outfit.form);
                let row = form.and_then(|form| content.tables.get("forms")?.get(form));
                use crate::skills::buffs::real;
                self.store.set_form_scale(
                    *id,
                    real(row, "grow_from").unwrap_or(1.0),
                    real(row, "scale").unwrap_or(1.0),
                    real(row, "grow_rate").unwrap_or(0.0),
                    now,
                );
            }
            ServerMessage::EnterWorld { character, .. } => self.apply_attack_rate(content, &character.stats),
            ServerMessage::SelfStats { stats, .. } => self.apply_attack_rate(content, stats),
            _ => {}
        }
        match message {
            ServerMessage::EntityState { .. } if own_gm_changed => {
                let ids: Vec<_> = self
                    .store
                    .entities()
                    .filter(|entity| entity.kind == Kind::Player)
                    .map(|entity| entity.id)
                    .collect();
                for id in ids {
                    self.refresh_back(content, id, now);
                }
            }
            ServerMessage::EntitySpawn { id, .. }
            | ServerMessage::EntityState { id, .. }
            | ServerMessage::EntityLooks { id, .. }
            | ServerMessage::EntityStanding { id, .. }
            | ServerMessage::EntitySocial { id, .. } => self.refresh_back(content, *id, now),
            ServerMessage::EnterWorld { entity, .. } => self.refresh_back(content, *entity, now),
            _ => {}
        }
        true
    }

    fn refresh_back(&mut self, content: &FrontContent, id: EntityId, now: f64) {
        let Some(entity) = self.store.get(id) else { return };
        let back = self
            .store
            .own_entity()
            .and_then(|own| crate::m11::clan::cloak::outfit(content, entity, own, self.zone));
        self.store.set_back_override(id, back, now);
    }

    pub fn set_own_clan(&mut self, content: &FrontContent, clan: Option<&wire::SocialClan>, now: f64) {
        if let Some(own) = self.store.own_entity() {
            let mut tag = own.social.clone().unwrap_or_default();
            tag.clan = clan.map(social_clan);
            let id = own.id;
            self.store.set_social_tag(id, tag, now);
            self.refresh_back(content, id, now);
        }
    }

    fn apply_attack_rate(&mut self, content: &FrontContent, stats: &[wire::StatValue]) {
        let table = content.tables.get(cs_profile::engine::server::STATS);
        if let Some(stat) = stats.iter().find(|stat| {
            matches!(
                table
                    .and_then(|table| table.get(u32::from(stat.id)))
                    .and_then(|row| row.get("key")),
                Some(Value::Str("attack_speed"))
            )
        }) {
            self.store.set_own_attack_rate(stat.value.max(0) as f32 / 100.0);
        }
    }

    fn apply(
        &mut self,
        message: &ServerMessage,
        content: &FrontContent,
        now: f64,
    ) -> std::result::Result<(), entities::InvalidEntity> {
        match message {
            ServerMessage::EnterWorld {
                entity,
                zone,
                position,
                heading,
                character,
                ..
            } => {
                self.zone = *zone;
                self.server_zone_rules = None;
                self.hostility_areas = None;
                self.clan_relations = Arc::default();
                self.own_nation = character.nation;
                self.max_hp = character.hp_max;
                self.attack_interval = None;
                self.attack_reach = None;
                self.attack_centre_limit = None;
                if let Some(items) = &content.item_profile {
                    let slots = EquipmentSlots::from_table(content.tables.get(EQUIPMENT_SLOTS));
                    self.store
                        .set_wear_bands(WearBands::new(items.wear_overlays(), &slots));
                }
                let spawn = Spawn {
                    id: *entity,
                    kind: Kind::Player,
                    template: 0,
                    name: character.name.clone(),
                    position: (*position).into(),
                    heading: *heading,
                    nation: character.nation,
                    level: character.level,
                    hp_pct: hp_percent(character.hp, self.max_hp),
                    state: character.flags,
                    outfit: outfit(&character.appearance, &character.equipment, None, None),
                    player: Some(entities::Player {
                        race: character.race,
                        class: character.class,
                    }),
                    social: Some(
                        character
                            .social
                            .as_ref()
                            .map_or_else(Default::default, social_tag),
                    ),
                    standing: None,
                    companion: None,
                    zone_object: None,
                    arrival: None,
                };
                let traits = self.resolve(&spawn, content, None, None);
                self.store.enter(spawn, traits, now)
            }
            ServerMessage::ZoneEntered { zone } if *zone == self.zone => {
                self.store.entered();
                Ok(())
            }
            ServerMessage::ClanRelations { relations } => {
                self.clan_relations = Arc::from(relations.as_slice());
                Ok(())
            }
            ServerMessage::ZoneRules {
                zone,
                hostility,
                trade_other_nations,
                talk_other_nations,
                tax_percent,
                flags,
            } if *zone == self.zone => {
                self.server_zone_rules = Some(ZoneRules {
                    hostility: *hostility,
                    trade_other_nations: *trade_other_nations,
                    talk_other_nations: *talk_other_nations,
                    tax_percent: *tax_percent,
                    flags: *flags,
                });
                Ok(())
            }
            ServerMessage::EntitySpawn {
                id,
                kind,
                template,
                name,
                position,
                heading,
                nation,
                level,
                hp_pct,
                state,
                appearance,
                equipment,
                zone_object,
                form,
                player,
                wear,
                social,
                standing,
                companion,
                reach_radius,
                arrival,
                npc_type,
            } if Some(*id) != self.store.own() => {
                let spawn = Spawn {
                    id: *id,
                    kind: match kind {
                        wire::EntityKind::Player => Kind::Player,
                        wire::EntityKind::Npc => Kind::Npc,
                        wire::EntityKind::Monster => Kind::Monster,
                        wire::EntityKind::Item => Kind::Item,
                    },
                    template: *template,
                    name: name.clone(),
                    position: (*position).into(),
                    heading: *heading,
                    nation: *nation,
                    level: *level,
                    hp_pct: *hp_pct,
                    state: *state,
                    outfit: outfit(appearance, equipment, *form, wear.as_deref()),
                    player: player.map(|player| entities::Player {
                        race: player.race,
                        class: player.class,
                    }),
                    social: social.as_ref().map(social_tag),
                    standing: standing.map(|standing| entities::Standing {
                        title: standing.title,
                        flags: standing.flags,
                    }),
                    companion: companion.map(|companion| entities::Companion {
                        owner: companion.owner,
                        role: match companion.role {
                            wire::CompanionRole::Familiar => entities::CompanionRole::Familiar,
                            wire::CompanionRole::Guard => entities::CompanionRole::Guard,
                        },
                        kind: companion.kind,
                    }),
                    zone_object: *zone_object,
                    arrival: *arrival,
                };
                // Q-1749: the spawn's assigned NPC type; a spawn without one resets the entity to its template's
                // (ENT-014).
                let npc_type = *npc_type;
                let traits = self.resolve(&spawn, content, *reach_radius, npc_type);
                self.store.spawn(spawn, traits, now)?;
                self.store.set_npc_type(*id, npc_type);
                if let Some(corpse) = self.pending_corpses.remove(id) {
                    self.store.set_bundle_corpse(*id, corpse);
                }
                Ok(())
            }
            ServerMessage::LootAvailable {
                bundle,
                corpse: Some(corpse),
            } => {
                if self.store.get(*bundle).is_some() {
                    self.store.set_bundle_corpse(*bundle, *corpse);
                } else {
                    self.pending_corpses.insert(*bundle, *corpse);
                }
                Ok(())
            }
            ServerMessage::LootClosed {
                bundle,
                reason: wire::LootCloseReason::Gone | wire::LootCloseReason::Empty,
            } => {
                self.pending_corpses.remove(bundle);
                Ok(())
            }
            ServerMessage::EntityMove {
                id,
                tick,
                position,
                heading,
                mode,
                speed,
            } => self.store.move_remote(
                *id,
                MoveSample {
                    tick: *tick,
                    position: (*position).into(),
                    heading: *heading,
                    mode: match mode {
                        wire::MoveMode::Stop => Mode::Stopped,
                        wire::MoveMode::Walk => Mode::Walk,
                        wire::MoveMode::Run => Mode::Run,
                        wire::MoveMode::Back => Mode::Back,
                    },
                    speed: *speed,
                },
            ),
            ServerMessage::EntityStatuses { id, statuses } if Some(*id) != self.store.own() => {
                let table = content.tables.get("statuses");
                let npc = self
                    .store
                    .get(*id)
                    .is_some_and(|entity| matches!(entity.kind, Kind::Npc | Kind::Monster));
                let mut occurrences = BTreeMap::<u16, u16>::new();
                let visuals = crate::skills::buffs::visuals(statuses.iter().filter_map(|status| {
                    let row = table?.get(u32::from(status.status))?;
                    if npc && matches!(row.get("npc_effect"), Some(Value::Bool(false))) {
                        return None;
                    }
                    let ordinal = occurrences.entry(status.status).or_default();
                    let instance = u32::from(status.status) << 16 | u32::from(*ordinal);
                    *ordinal = ordinal.saturating_add(1);
                    Some((instance, row))
                }));
                self.store.set_status_visuals(*id, visuals, now);
                Ok(())
            }
            ServerMessage::EntityState { id, hp_pct, state } => {
                self.store.update_state(*id, *state, *hp_pct, now)
            }
            ServerMessage::StatusUpdate { full, set, removed } => {
                self.observe_detect(content, *full, set, removed);
                Ok(())
            }
            ServerMessage::EntityStanding { id, standing } => {
                self.store.set_standing(
                    *id,
                    entities::Standing {
                        title: standing.title,
                        flags: standing.flags,
                    },
                    now,
                );
                Ok(())
            }
            ServerMessage::EntitySocial { id, social } => {
                self.store.set_social_tag(*id, social_tag(social), now);
                Ok(())
            }
            ServerMessage::EntityLooks {
                id,
                appearance,
                equipment,
                form,
                wear,
            } => {
                let outfit = outfit(appearance, equipment, Some(*form), wear.as_deref());
                let form = resolve_form(content, outfit.form);
                let speeds = self
                    .store
                    .get(*id)
                    .filter(|record| record.kind == Kind::Player)
                    .map(|_| self.player_speeds(form.as_ref()));
                self.store.replace_outfit(*id, outfit, speeds, now)?;
                self.store
                    .set_platform(*id, form.is_some_and(|form| form.platform));
                Ok(())
            }
            ServerMessage::EntityDespawn { id, reason } => {
                self.pending_corpses.remove(id);
                self.store.despawn(
                    *id,
                    match reason {
                        wire::DespawnReason::OutOfRange => entities::Despawn::OutOfRange,
                        wire::DespawnReason::Left => entities::Despawn::Left,
                        wire::DespawnReason::Died => entities::Despawn::Died,
                        wire::DespawnReason::Zone => entities::Despawn::Zone,
                    },
                    now,
                );
                Ok(())
            }
            ServerMessage::LevelChange { id, level, .. } => {
                self.store.set_level(*id, *level);
                Ok(())
            }
            ServerMessage::EntityAction { id, action, target } => {
                self.store.mapped_action(*id, *action, *target);
                Ok(())
            }
            ServerMessage::AttackResult {
                attacker,
                target,
                target_hp_pct,
                result,
                kind,
                ..
            } => {
                use entities::strike::{Attack, AttackKind, Outcome};
                let own = Some(*attacker) == self.store.own();
                let show_swing = !own || !self.skills.main_locked(&self.store, &content.profile);
                self.store.attack_with_swing(
                    Attack {
                        attacker: *attacker,
                        target: *target,
                        hp: *target_hp_pct,
                        kind: match kind {
                            Some(wire::AttackKind::Ranged) => AttackKind::Ranged,
                            Some(wire::AttackKind::Special) => AttackKind::Special,
                            _ => AttackKind::Strike,
                        },
                        result: match result {
                            wire::AttackOutcome::Hit => Outcome::Hit,
                            wire::AttackOutcome::Miss => Outcome::Miss,
                            wire::AttackOutcome::Critical => Outcome::Critical,
                            wire::AttackOutcome::Block => Outcome::Block,
                        },
                    },
                    now,
                    show_swing,
                    self.skills.preparing_main(*target),
                )?;
                if own {
                    // INP-063 (Q-1753): an own result restarts the auto-attack stall span.
                    self.targeting.own_attack_result(now);
                }
                Ok(())
            }
            ServerMessage::Death { id, .. } => {
                self.store.death(*id, now);
                Ok(())
            }
            ServerMessage::Respawn { hp, .. } => {
                self.store.respawn(hp_percent(*hp, self.max_hp));
                Ok(())
            }
            ServerMessage::SelfStats {
                hp,
                hp_max,
                attack_interval,
                attack_reach,
                attack_centre_limit,
                ..
            } => {
                self.max_hp = *hp_max;
                if let Some(id) = self.store.own() {
                    self.store.set_hp(id, hp_percent(*hp, *hp_max))?;
                }
                if let Some(interval) = attack_interval {
                    self.store.set_own_attack_interval(*interval);
                    self.attack_interval = Some(*interval);
                }
                if attack_reach.is_some() {
                    self.attack_reach = *attack_reach;
                }
                if attack_centre_limit.is_some() {
                    self.attack_centre_limit = *attack_centre_limit;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// ENT-080 (Q-1584): the player sees hidden enemies within the largest `detect_range` of its
    /// held statuses whose `states` include `detect`.
    fn observe_detect(
        &mut self,
        content: &FrontContent,
        full: bool,
        set: &[crate::session::skills::StatusEntry],
        removed: &[u32],
    ) {
        if full {
            self.own_detect.clear();
        }
        for instance in removed {
            self.own_detect.remove(instance);
        }
        let table = content.tables.get("statuses");
        for entry in set {
            let row = table.and_then(|table| table.get(u32::from(entry.status))).filter(
                |row| matches!(row.get("states"), Some(Value::Flags(flags)) if flags.contains("detect")),
            );
            match row {
                Some(row) => self
                    .own_detect
                    .insert(entry.instance, real(Some(row), "detect_range", 0.0)),
                None => self.own_detect.remove(&entry.instance),
            };
        }
        let range = self.own_detect.values().copied().reduce(f32::max);
        let gm_level = self.store.viewer_gm_level();
        self.store.set_viewer(range, gm_level);
    }

    fn player_speeds(&self, form: Option<&Form>) -> Speeds {
        form.filter(|form| form.speed > 0.0)
            .map_or(self.player_speeds, |form| Speeds {
                walk: form.speed,
                run: form.speed,
                back: form.speed,
            })
    }

    /// `npc_type`: the type the spawn assigned (Q-1749), which the neutral name test prefers to the template's.
    fn resolve(
        &mut self,
        spawn: &Spawn,
        content: &FrontContent,
        reach_radius: Option<f32>,
        npc_type: Option<u8>,
    ) -> Traits {
        let form = resolve_form(content, spawn.outfit.form);
        let npc = matches!(spawn.kind, Kind::Npc | Kind::Monster);
        let template = if npc {
            let row = content
                .tables
                .get(NPC_TEMPLATES)
                .and_then(|table| table.get(spawn.template));
            if row.is_none() && self.missing_templates.insert(spawn.template) {
                tracing::warn!(template = spawn.template, "entity template is missing");
            }
            row
        } else {
            None
        };
        let walk = real(template, "walk_speed", 0.0);
        let speeds = if spawn.kind == Kind::Player {
            self.player_speeds(form.as_ref())
        } else {
            Speeds {
                walk,
                back: walk,
                run: real(template, "run_speed", 0.0),
            }
        };
        let look = spawn
            .player
            .and_then(|player| {
                form.as_ref().and_then(|form| form.look).or_else(|| {
                    content
                        .profile
                        .front_data()
                        .creation
                        .looks(u32::from(player.race), u32::from(player.class))
                })
            })
            .or_else(|| uint(template, "look"));
        let row = look.and_then(|id| content.tables.get(LOOKS)?.get(id));
        let neutral = npc
            && (self.neutral_nations.contains(&spawn.nation)
                || crate::hud::effective_npc_type(npc_type, template).is_some_and(|kind| {
                    self.neutral_types.iter().any(|rule| {
                        rule.uses.contains(&RelationUse::Name)
                            && (rule.zones.is_empty() || rule.zones.contains(&self.zone))
                            && (rule.nations.is_empty() || rule.nations.contains(&spawn.nation))
                            && kind >= rule.min_type
                    })
                }));
        let scale = real(template, "scale", 1.0);
        let entity_scale = if spawn.kind == Kind::Player {
            let form_row = spawn
                .outfit
                .form
                .and_then(|id| content.tables.get("forms")?.get(id));
            real(form_row, "scale", 1.0)
        } else {
            scale
        };
        let look_height = optional_real(row, "height");
        let look_radius = optional_real(row, "radius");
        Traits {
            speeds,
            template_object: uint(template, "zone_object"),
            turns: !matches!(row.and_then(|row| row.get("turns")), Some(Value::Bool(false))),
            look,
            model: match row.and_then(|row| row.get("character")) {
                Some(Value::Asset(id) | Value::Str(id)) => Some(id.to_owned()),
                _ => None,
            },
            scale,
            height: look_height.map_or(self.defaults.height, |height| height * entity_scale),
            look_height,
            look_radius,
            radius: look_radius.map_or(self.defaults.radius, |radius| radius * entity_scale),
            reach_radius,
            death_effect: uint(row, "death_effect"),
            remove_on_death: flag(row, "remove_on_death"),
            sounds: cs_world::items::outfit::OutfitSounds {
                movement: uint(row, "sound_move").unwrap_or_default(),
                struck: uint(row, "sound_struck").unwrap_or_default(),
                breathe: uint(row, "sound_breathe").unwrap_or_default(),
                attack: uint(row, "sound_attack").unwrap_or_default(),
                blow: content
                    .profile
                    .int("audio.blow_sound")
                    .and_then(|id| u32::try_from(id).ok())
                    .unwrap_or_default(),
                death: [
                    uint(row, "sound_death_a").unwrap_or_default(),
                    uint(row, "sound_death_b").unwrap_or_default(),
                ],
                ..Default::default()
            },
            look_opacity: real(row, "opacity", 1.0),
            hostile: !neutral && spawn.nation != self.own_nation,
            platform: form.is_some_and(|form| form.platform),
        }
    }
}

fn resolve_form(content: &FrontContent, id: Option<u32>) -> Option<Form> {
    content.tables.get("forms")?.get(id?).map(Form::from_row)
}

fn hp_percent(hp: u32, maximum: u32) -> u8 {
    (u64::from(hp) * 100 / u64::from(maximum.max(1))).min(100) as u8
}

fn outfit(
    appearance: &[u16],
    equipment: &[wire::EquippedItem],
    form: Option<u32>,
    wear: Option<&[wire::SlotWear]>,
) -> entities::Outfit {
    entities::Outfit {
        appearance: appearance.to_vec(),
        equipment: equipment.iter().map(|entry| (entry.slot, entry.item)).collect(),
        form: form.filter(|&id| id != 0),
        wear: wear.map(|wear| wear.iter().map(|entry| (entry.slot, entry.percent)).collect()),
    }
}

pub(crate) fn social_tag(social: &wire::SocialTag) -> entities::SocialTag {
    entities::SocialTag {
        clan: social.clan.as_ref().map(social_clan),
        mark: social.mark,
        room: social.room.as_ref().map(|room| entities::SocialRoom {
            room: room.room,
            title: room.title.clone(),
            locked: room.locked,
        }),
    }
}

fn flag(row: Option<RowRef<'_>>, key: &str) -> bool {
    matches!(row.and_then(|row| row.get(key)), Some(Value::Bool(true)))
}

fn uint(row: Option<RowRef<'_>>, key: &str) -> Option<u32> {
    match row?.get(key)? {
        Value::UInt(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

fn real(row: Option<RowRef<'_>>, key: &str, default: f32) -> f32 {
    optional_real(row, key).unwrap_or(default)
}

fn optional_real(row: Option<RowRef<'_>>, key: &str) -> Option<f32> {
    match row?.get(key)? {
        Value::F32(value) => Some(value),
        _ => None,
    }
}

/// Keep the caller's geometry and use the displayed poses for character collision.
pub(crate) struct EntityGeometry<'a, W> {
    pub world: &'a W,
    pub contacts: Vec<CharacterContact<'a>>,
}

impl<W: MovementWorld> MovementWorld for EntityGeometry<'_, W> {
    fn inside(&self, point: Vec2) -> bool {
        self.world.inside(point)
    }
    fn terrain_height(&self, point: Vec2) -> Option<f32> {
        self.world.terrain_height(point)
    }
    fn terrain_allows(&self, from: Vec2, to: Vec2) -> bool {
        self.world.terrain_allows(from, to)
    }
    fn surface(&self, point: Vec2, reference_y: f32) -> Option<Hit> {
        self.world.surface(point, reference_y)
    }
    fn surface_between(&self, point: Vec2, reference_y: f32, lower: f32, upper: f32) -> Option<Hit> {
        self.world.surface_between(point, reference_y, lower, upper)
    }
    fn probe(&self, from: Vec3, direction: Vec3, metres: f32, height: Option<f32>) -> Option<Hit> {
        self.world.probe(from, direction, metres, height)
    }
    fn line_of_sight(
        &self,
        from: Vec3,
        to: Vec3,
        objects: bool,
    ) -> Option<(Hit, Option<cs_world::collision::SightSource>)> {
        self.world.line_of_sight(from, to, objects)
    }
    fn cover(&self, point: Vec2, lower: f32, upper: f32) -> Option<f32> {
        self.world.cover(point, lower, upper)
    }
    fn probe_height(&self) -> f32 {
        self.world.probe_height()
    }
    fn characters(&self) -> &[CharacterContact<'_>] {
        &self.contacts
    }
    fn npc_other_nation_only(&self) -> bool {
        self.world.npc_other_nation_only()
    }
    fn ground_pick(&self, ray: Ray) -> Option<Vec3> {
        self.world.ground_pick(ray)
    }
    fn camera_eye(&self, anchor: Vec3, eye: Vec3, near: f32) -> Vec3 {
        self.world.camera_eye(anchor, eye, near)
    }
}

pub(crate) fn sync_links(scene: &mut WorldScene, front: &mut crate::front::FrontRuntime) -> Result<()> {
    use crate::session::messages::state_bits::OPEN;
    let links = front
        .world_entities()
        .map_or_else(BTreeMap::new, EntityStore::object_links);
    let motions = front.nqp_object_motions();
    let indoors = front.world_player().is_some_and(|player| {
        front.content.profile.list("move.indoor.zones").unwrap_or_default().iter()
            .any(|entry| matches!(entry, cs_profile::ProfileValue::Int(zone) if *zone == i64::from(player.zone)))
    });
    let mut reported = BTreeSet::new();
    let changed: Vec<_> = scene
        .zone_objects()
        .placements()
        .objects()
        .iter()
        .filter_map(|object| {
            let prior = object.link()?;
            let placement = object.placement();
            let next = links.get(&placement.event_id)?;
            if prior.entity != next.entity
                || (prior.state ^ next.state) & OPEN == 0
                || !reported.insert((placement.event_id, placement.event_kind))
            {
                return None;
            }
            motions
                .text(placement.event_kind, next.state & OPEN != 0, indoors)
                .map(|(text, colour)| (text.to_owned(), colour))
        })
        .collect();
    scene.sync_entity_object_motions(links, |kind, state| motions.for_state(kind, state))?;
    for (text, colour) in changed {
        front.nqp_object_motion_line(&text, colour);
    }
    Ok(())
}

fn social_clan(clan: &wire::SocialClan) -> entities::SocialClan {
    entities::SocialClan {
        id: clan.id,
        name: clan.name.clone(),
        duty: clan.duty,
        tier: clan.tier,
        grade: clan.grade,
        alliance: clan.alliance,
        symbol: clan.symbol,
        cloak: clan.cloak,
        cloak_colour: clan.cloak_colour,
        place: clan.place,
    }
}

#[cfg(test)]
mod npc_type_tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    use super::*;

    /// Q-1749: the neutral name test that decides whether an NPC of another nation counts as hostile reads the
    /// type its spawn assigned before its template's.
    #[test]
    fn q_1749_spawn_traits_prefer_the_assigned_npc_type() {
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='type-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with(
                "profile/hud.toml",
                "relation.neutral_types = [{ zones = [], uses = ['name'], min_type = 5 }]\n",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &tables).unwrap();
        let mut content = FrontContent::empty(profile).unwrap();
        let mut templates = TableBuilder::new(tables.get(NPC_TEMPLATES).unwrap());
        assert!(templates.push_row(RowInput::new(()).with("id", 1u32).with("type", 0u8)));
        content.tables.insert(
            NPC_TEMPLATES.into(),
            Table::from_bytes(templates.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        let mut world = WorldEntities::new(&content.profile, 1);
        world.own_nation = 1;
        let spawn = Spawn {
            id: 5,
            kind: Kind::Npc,
            template: 1,
            name: String::new(),
            position: [0.0; 3].into(),
            heading: 0.0,
            nation: 2,
            level: 1,
            hp_pct: 100,
            state: 0,
            outfit: outfit(&[], &[], None, None),
            player: None,
            social: None,
            standing: None,
            companion: None,
            zone_object: None,
            arrival: None,
        };
        assert!(world.resolve(&spawn, &content, None, None).hostile);
        assert!(world.resolve(&spawn, &content, None, Some(4)).hostile);
        assert!(!world.resolve(&spawn, &content, None, Some(5)).hostile);
    }
}
