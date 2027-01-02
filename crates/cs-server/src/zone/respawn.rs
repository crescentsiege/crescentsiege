use std::time::Duration;

use cs_profile::{Profile, ProfileValue};
use cs_proto::{
    EntityDespawnReason, EntityId, Respawn, Role, ServerMessage,
    entity_state_bits::{DEAD, PROTECTED},
};
use cs_script::{Value, View};
use cs_storage::ZoneId;
use tokio::time::Instant;
use tracing::warn;

use crate::{net::LandingReplies, world::CharacterView};

use super::{
    Placement, Resident, Zone, ZoneHandle, ZoneMap,
    npc::placement::{disc, rect_point},
    rules::{DeathCause, M6Call, Rules, player_view},
};

#[derive(Clone, Copy)]
pub(super) struct LastDeath {
    loss: u64,
    source_kind: Option<&'static str>,
}

impl LastDeath {
    pub(super) fn from_saved(state: &cs_storage::CharacterState) -> Option<Self> {
        (state.hp == 0 && (state.last_death_loss != 0 || state.last_killer_player)).then_some(Self {
            loss: state.last_death_loss,
            source_kind: state.last_killer_player.then_some("player"),
        })
    }

    fn value(self) -> Value {
        Value::record([
            (
                "experience_loss",
                Value::Int(i64::try_from(self.loss).unwrap_or(i64::MAX)),
            ),
            (
                "source_kind",
                self.source_kind.map_or(Value::Nil, Value::enum_name),
            ),
        ])
    }
}

#[derive(Debug)]
pub(super) struct Settings {
    sources: Vec<Source>,
    protect_time: f64,
    protect_on: ProtectOn,
}

/// WLD-097 `respawn.protect_on` (Q-1468): the arrivals that protect a player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ProtectOn {
    pub(super) respawn: bool,
    pub(super) enter: bool,
    pub(super) zone_change: bool,
}

impl ProtectOn {
    fn load(profile: &Profile) -> Self {
        let Some(values) = profile.list("respawn.protect_on") else {
            return Self {
                respawn: true,
                ..Self::default()
            };
        };
        let mut on = Self::default();
        for value in values {
            match value {
                ProfileValue::Str(name) if name == "respawn" => on.respawn = true,
                ProfileValue::Str(name) if name == "enter" => on.enter = true,
                ProfileValue::Str(name) if name == "zone_change" => on.zone_change = true,
                _ => {}
            }
        }
        on
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Source {
    Table,
    SavedBind,
    InvadedHome,
    Bind,
    Start,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let mut sources = Source::load(profile, "respawn.sources", &[Source::Bind, Source::Start]);
        if !matches!(
            profile.origin("respawn.sources"),
            Some(cs_profile::Origin::File(_))
        ) && !sources.iter().any(|source| matches!(source, Source::SavedBind))
        {
            sources.insert(0, Source::SavedBind);
        }
        Self {
            sources,
            protect_time: profile.float("respawn.protect_time").unwrap_or(0.0),
            protect_on: ProtectOn::load(profile),
        }
    }

    /// The protection of a respawn or resurrection, none unless `respawn.protect_on` holds `respawn`.
    fn respawn_protection(&self, seconds: f64) -> Duration {
        if self.protect_on.respawn {
            Duration::try_from_secs_f64(seconds).unwrap_or_default()
        } else {
            Duration::ZERO
        }
    }
}

impl Source {
    pub(super) fn load(profile: &Profile, key: &str, default: &[Self]) -> Vec<Self> {
        profile.list(key).map_or_else(
            || default.to_vec(),
            |values| {
                values
                    .iter()
                    .filter_map(|value| match value {
                        ProfileValue::Str(name) => match name.as_str() {
                            "table" => Some(Self::Table),
                            "saved_bind" => Some(Self::SavedBind),
                            "invaded_home" => Some(Self::InvadedHome),
                            "bind" => Some(Self::Bind),
                            "start" => Some(Self::Start),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect()
            },
        )
    }
}

#[derive(Debug)]
pub(crate) struct RespawnArrival {
    pub(crate) view: CharacterView,
    pub(crate) protection: Duration,
}

impl RespawnArrival {
    fn message(&self, zone: ZoneId) -> Respawn {
        Respawn {
            zone,
            position: self.view.spawn.position,
            heading: self.view.spawn.heading,
            hp: self.view.stats.hp,
            mp: self.view.stats.mp,
        }
    }
}

pub(super) fn protected_until(now: Instant, time: Duration) -> Option<Instant> {
    (!time.is_zero())
        .then_some(time)
        .and_then(|time| now.checked_add(time))
}

/// `respawn_vitals`' `protect_seconds`, else `respawn.protect_time`.
fn protect_seconds(result: Option<&Value>, protect_time: f64) -> f64 {
    result
        .and_then(|value| value.field("protect_seconds"))
        .and_then(|value| value.as_real())
        .unwrap_or(protect_time)
}

/// The entry that placed a player in a zone (SES-014, SES-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Arrival {
    Enter,
    ZoneChange,
}

impl Zone {
    /// WLD-097 arrival protection (Q-1468): the time `respawn_vitals` gives for the character in this zone (its hp
    /// and mp are not applied), else `respawn.protect_time`; none when `respawn.protect_on` lacks the arrival.
    pub(super) fn arrival_protection(
        &self,
        arrival: Arrival,
        character: &super::rules::EntityView,
    ) -> Duration {
        let settings = &self.simulation.respawn;
        let on = match arrival {
            Arrival::Enter => settings.protect_on.enter,
            Arrival::ZoneChange => settings.protect_on.zone_change,
        };
        if !on {
            return Duration::ZERO;
        }
        let result = self
            .rules
            .call(M6Call::RespawnVitals(character), &self.npcs.rng)
            .inspect_err(|error| warn!(%error, "respawn_vitals failed"))
            .ok()
            .flatten();
        let seconds = protect_seconds(result.as_ref(), settings.protect_time);
        Duration::try_from_secs_f64(seconds).unwrap_or_default()
    }
}

impl Zone {
    /// WAR-081: a duelist sent back to where it fought from, free (WAR-103). Its hp and mp are
    /// refilled, and a dead one revived, only once every check of the placement has passed
    /// (Q-2410, [`super::ZoneEntry::DuelReturn`]): a refused return leaves it as it was, to be
    /// tried again.
    pub(super) async fn return_duelist(&mut self, id: cs_storage::CharId, destination: Placement) -> bool {
        let Ok(player) = self.resident_mut(id) else {
            return false;
        };
        if player.frozen || player.inventory.transfer_pending {
            return false;
        }
        let entity = player.spawn.id;
        self.place_checked(entity, destination, true, super::ZoneEntry::DuelReturn)
            .await
            .is_ok()
    }

    /// A returning duelist's refill (WAR-081), once its placement's checks have passed: full hp
    /// and mp, the last death cleared, a dead one revived (`Respawn` where it stands).
    pub(super) fn refill_returning_duelist(&mut self, entity: EntityId) {
        let zone = self.map.server.id;
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let was_dead = !player.alive();
        player.refill_vitals();
        player.clear_last_death();
        player.spawn.state &= !DEAD;
        player.publish_snapshot();
        player.send_vitals(None);
        if was_dead {
            player.output.send(
                Role::World,
                ServerMessage::Respawn(Respawn {
                    zone,
                    position: player.spawn.position,
                    heading: player.spawn.heading,
                    hp: player.character.state.hp,
                    mp: player.character.state.mp,
                }),
            );
        }
        let position = player.spawn.position;
        self.publish_state_at(entity, position);
    }

    pub(super) fn protection_clock(&self) -> Instant {
        if self.simulation.manual_ticks() {
            self.tick_at
        } else {
            Instant::now()
        }
    }

    pub(super) fn expire_protection(&mut self) {
        let expired: Vec<_> = self
            .residents
            .iter_mut()
            .filter_map(|(&id, player)| {
                if player.protected_until.is_some_and(|until| self.tick_at >= until) {
                    player.protected_until = None;
                    player.spawn.state &= !PROTECTED;
                    Some((id, player.spawn.position))
                } else {
                    None
                }
            })
            .collect();
        for (id, position) in expired {
            self.publish_state_at(id, position);
        }
    }

    pub(super) fn apply_death_penalty(
        &mut self,
        id: EntityId,
        killer: Option<EntityId>,
        cause: DeathCause,
        source: Option<&super::skills::statuses::EffectSource>,
        needs_vitals: bool,
    ) {
        let killer_view = killer
            .and_then(|id| self.entity_view(id).ok().flatten())
            .or_else(|| source.and_then(|source| source.view.clone()));
        let kind = killer_view.as_ref().map(|view| view.value());
        let kind = kind.as_ref().and_then(|view| view.field("kind"));
        let source_kind = match kind.as_ref().and_then(Value::as_str) {
            Some("player") => Some("player"),
            Some("monster") => Some("monster"),
            Some("npc") => Some("npc"),
            _ if source.is_some_and(|source| source.character.is_some()) => Some("player"),
            _ => None,
        };
        let Some(player) = self.residents.get_mut(&id) else {
            return;
        };
        let before = player.current_stats();
        player.rederive(&self.simulation.stats, &self.rules);
        let amount = self
            .entity_view(id)
            .ok()
            .flatten()
            .and_then(|victim| {
                self.call_rule(M6Call::DeathPenalty {
                    victim: &victim,
                    killer: killer_view.as_ref(),
                    cause,
                })
                .inspect_err(|error| warn!(%error, "death_penalty failed"))
                .ok()
                .flatten()
            })
            .and_then(|amount| amount.as_int())
            .and_then(|amount| u64::try_from(amount).ok())
            .unwrap_or_default();

        let Some(player) = self.residents.get_mut(&id) else {
            return;
        };
        let previous = player.character.state.level;
        let loss = self
            .simulation
            .stats
            .lose_experience(&mut player.character.state, amount);
        player.character.state.last_death_loss = loss;
        player.character.state.last_killer_player = source_kind == Some("player");
        player.session.live().last_death = Some(LastDeath { loss, source_kind });
        let level_changed = player.character.state.level != previous;
        if level_changed {
            player.rederive(&self.simulation.stats, &self.rules);
        }
        player.publish_snapshot();
        if level_changed {
            self.publish_level(id);
        }
        self.refresh_inventory_capacity(id);
        if let Some(player) = self.residents.get(&id)
            && (needs_vitals || level_changed || before != player.current_stats())
        {
            player.send_vitals(killer);
        }
    }

    pub(super) fn resurrect(
        &mut self,
        entity: EntityId,
        effect: &crate::data::skills::SkillEffect<'_>,
        [caster, target, skill, row]: [Value; 4],
    ) -> Result<(), cs_proto::SkillCode> {
        use super::inventory::{ConsumeSource, Edit};
        use cs_proto::SkillCode;

        let Some(player) = self
            .residents
            .get(&entity)
            .filter(|p| !p.frozen && p.spawn.state & DEAD != 0)
        else {
            return Err(SkillCode::BadTarget);
        };
        if self
            .simulation
            .wars
            .battle_protects_dead(self.world, player.character.id)
            || self
                .simulation
                .wars
                .duel_protects_dead(self.world, player.character.id)
            || self
                .simulation
                .wars
                .arena_protects_dead(self.world, player.character.id)
            || player.character.state.level < effect.min_level
        {
            return Err(SkillCode::BadTarget);
        }
        let last_death = player.session.live().last_death;
        let character = player.character.id;
        let target = with_view_field(
            target,
            "last_death",
            last_death.map_or(Value::Nil, LastDeath::value),
        );

        if let Some(item) = effect.target_item.filter(|_| effect.target_item_count != 0) {
            self.edit_inventory(
                character,
                Edit::TakeNumber {
                    item,
                    count: effect.target_item_count.into(),
                    source: ConsumeSource::Skill,
                    from: None,
                },
            )
            .map_err(|_| SkillCode::NoItem)?;
        }
        let allowed = self
            .rules
            .call_override("resurrect_experience", std::slice::from_ref(&target))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let output = self
            .rules
            .call_override("resurrect_vitals", &[target, caster, skill, row]);
        let field = |name| output.as_ref()?.field(name)?.as_int();
        let loss = last_death.map_or(0, |death| death.loss);
        let experience = if allowed {
            field("experience")
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or_else(|| (u128::from(loss) * u128::from(effect.experience_percent) / 100) as u64)
        } else {
            0
        };

        let now = self.protection_clock();
        let Some(player) = self.residents.get_mut(&entity) else {
            return Err(SkillCode::BadTarget);
        };
        let vital = |name, max, percent| {
            field(name).and_then(|v| u32::try_from(v).ok()).map_or_else(
                || (u64::from(max) * u64::from(percent) / 100) as u32,
                |v| v.min(max),
            )
        };
        player.character.state.hp = vital("hp", player.rule_stats.hp_max, effect.hp_percent).max(1);
        player.character.state.mp = vital("mp", player.rule_stats.mp_max, effect.mp_percent);
        player.spawn.state &= !(DEAD | PROTECTED);
        let respawn = &self.simulation.respawn;
        let protection = respawn.respawn_protection(respawn.protect_time);
        player.protected_until = protected_until(now, protection);
        if player.protected_until.is_some() {
            player.spawn.state |= PROTECTED;
        }
        player.spawn.hp_pct = player.vitals().hp_percent();
        player.movement.place(self.tick, now);
        player.inbox.discard();
        let position = player.spawn.position;
        let ((), experience_replies) = LandingReplies::collect(|| {
            if experience > 0 {
                self.restore_experience(entity, experience);
            }
        });
        if let Some(player) = self.residents.get_mut(&entity) {
            player.clear_last_death();
            player.publish_snapshot();
            player.output.send(
                Role::World,
                ServerMessage::Respawn(Respawn {
                    zone: self.map.server.id,
                    position,
                    heading: player.spawn.heading,
                    hp: player.character.state.hp,
                    mp: player.character.state.mp,
                }),
            );
            if experience == 0 {
                player.send_vitals(None);
            }
        }
        experience_replies.send();
        // SKS-061 resurrection is not the player's own respawn: no arrival (Q-1473).
        self.move_interest_after_respawn(entity, position, None);
        self.publish_state_at(entity, position);
        Ok(())
    }

    pub(super) async fn respawn(&mut self, id: EntityId) {
        let Some(player) = self.residents.get(&id).filter(|p| !p.frozen && !p.alive()) else {
            tracing::debug!(entity = id, "ignored RespawnRequest without a dead resident");
            return;
        };
        // ROM-022: in an event room the dead respawn at their team's arrival, not before `respawn_seconds`; an
        // earlier request is kept and carried out then, without a reply (Q-2677).
        let destination = match self.room_respawn(player) {
            super::event_rooms::RoomRespawn::TooEarly => {
                tracing::debug!(entity = id, "kept a RespawnRequest until the room's respawn time");
                self.room_respawn_requests.insert(id);
                return;
            }
            super::event_rooms::RoomRespawn::At(destination, host) => Some((destination, host, true)),
            super::event_rooms::RoomRespawn::NotSeated => self.war_respawn_destination(player),
        };
        let Some((destination, host, sent_home)) = destination else {
            tracing::debug!(entity = id, "ignored RespawnRequest without a destination");
            return;
        };
        // ROM-004 (Q-2651): a respawn does not enter room 0 of an event zone.
        if self.room_zero_closed(&destination) {
            self.refuse_room_zero(player.character.id);
            return;
        }
        let Some(arrival) = self.prepare_respawn(player, destination, &host.rules) else {
            tracing::debug!(
                entity = id,
                "ignored RespawnRequest because respawn preparation failed"
            );
            return;
        };

        let place = if sent_home {
            None
        } else {
            match self.war_reserve(player, destination.zone) {
                Ok(place) => place,
                Err(refusal) => {
                    refusal.send(&player.output);
                    return;
                }
            }
        };
        if self.target_key(&destination) != self.key() {
            // WAR-103 (Q-2394, Q-2398): a respawn in another zone pays no entry fee, and its new hp
            // and mp and its cleared last death are set only once the change's checks have passed
            // (`transfer_admitted`); a refused one leaves the character dead as it was.
            let _ = self
                .transfer_admitted(
                    id,
                    destination,
                    EntityDespawnReason::Left,
                    super::ZoneEntry::Respawn(Box::new(arrival)),
                    None,
                    place,
                )
                .await;
            return;
        }
        let now = self.protection_clock();
        let Some(player) = self.residents.get_mut(&id) else {
            return;
        };
        player.respawn_vitals(&arrival);

        let before = player.spawn.position;
        let message = arrival.message(destination.zone);
        player.install_stats(arrival.view);
        player.spawn.state &= !DEAD;
        player.protected_until = protected_until(now, arrival.protection);
        if player.protected_until.is_some() {
            player.spawn.state |= PROTECTED;
        }
        player.move_to(destination.position, destination.heading);
        player.movement.place(self.tick, now);
        player.inbox.discard();
        player.output.send(Role::World, ServerMessage::Respawn(message));
        player.send_vitals(None);
        player.refresh_inventory_capacity(&self.simulation.inventory, &self.rules);
        self.move_interest_after_respawn(id, before, Some(cs_proto::ArrivalKind::Respawn));
        self.publish_state_at(id, destination.position);
    }

    fn prepare_respawn(
        &self,
        player: &Resident,
        destination: Placement,
        rules: &Rules,
    ) -> Option<RespawnArrival> {
        let mut character = player.character.clone();
        character.state.zone = destination.zone;
        character.state.position = destination.position;
        character.state.heading = destination.heading;
        let stats = &self.simulation.stats;
        let mut spawn = player.spawn.clone();
        spawn.position = destination.position;
        spawn.heading = destination.heading;
        let before = stats
            .live_view(
                &character,
                spawn.id,
                spawn.form,
                spawn.state,
                rules,
                &player.status_effects,
            )
            .ok()?;
        character.state.hp = before.stats.hp;
        character.state.mp = before.stats.mp;
        let input = player_view(
            &character,
            &spawn,
            &before.rule_stats,
            player.gm_level,
            "standing",
        );
        let result = rules
            .call(M6Call::RespawnVitals(&input), &self.npcs.rng)
            .inspect_err(|error| warn!(%error, "respawn_vitals failed"))
            .ok()
            .flatten();
        let vital = |key, max| {
            result
                .as_ref()
                .and_then(|value| value.field(key))
                .and_then(|value| value.as_int())
                .and_then(|value| u32::try_from(value).ok())
                .map_or(max, |value| value.min(max))
        };
        character.state.hp = vital("hp", before.rule_stats.hp_max).max(1);
        character.state.mp = vital("mp", before.rule_stats.mp_max);
        let respawn = &self.simulation.respawn;
        let protection = respawn.respawn_protection(protect_seconds(result.as_ref(), respawn.protect_time));
        let view = stats
            .live_view(
                &character,
                spawn.id,
                spawn.form,
                spawn.state & !DEAD,
                rules,
                &player.status_effects,
            )
            .ok()?;
        Some(RespawnArrival { view, protection })
    }

    fn respawn_zone(&self, zone: ZoneId) -> Option<(&ZoneMap, ZoneHandle)> {
        // ROM-001: a respawn within the zone stays in its room; another zone is its room 0.
        let key = self.target_key(&Placement::new(zone, [0.0; 3], 0.0));
        let host = self
            .simulation
            .zone_at(self.world, key)
            .filter(ZoneHandle::available)?;
        Some((self.maps.get(&zone)?.as_ref(), host))
    }

    pub(super) fn checked_arrival(&self, destination: Placement) -> Option<(Placement, ZoneHandle)> {
        let (map, host) = self.respawn_zone(destination.zone)?;
        let position = map.arrival(destination.position, destination.heading)?;
        Some((
            Placement {
                position,
                ..destination
            },
            host,
        ))
    }

    pub(super) fn respawn_destination(&self, player: &Resident) -> Option<(Placement, ZoneHandle)> {
        let zone = self.map.server.id;
        let redirect = self
            .entity_view(player.spawn.id)
            .ok()
            .flatten()
            .and_then(|character| {
                self.call_rule(M6Call::RespawnRedirect(&character))
                    .inspect_err(|error| warn!(%error, "respawn_redirect failed"))
                    .ok()
                    .flatten()
            })
            .and_then(|value| value.as_int())
            .and_then(|value| ZoneId::try_from(value).ok());

        if let Some(redirect) = redirect.filter(|&redirect| redirect != zone)
            && self.respawn_zone(redirect).is_some()
        {
            return self.zone_arrival(redirect, player);
        }
        self.default_home(player)
    }

    /// WLD-097's arrival in another zone without a given point, as its redirect places a player: the
    /// `table` source of `zone` for the player's nation (else nation 0), else the zone's start, through
    /// the arrival check (ZON-050). The capture replay's arrival (REF-030) uses it too. `None` for a
    /// zone that is not available or when neither point passes the check.
    pub(super) fn zone_arrival(&self, zone: ZoneId, player: &Resident) -> Option<(Placement, ZoneHandle)> {
        let (map, _) = self.respawn_zone(zone)?;
        self.table_source(zone, player)
            .and_then(|point| self.checked_arrival(point))
            .or_else(|| self.checked_arrival(start(map)))
    }

    pub(super) fn default_home(&self, player: &Resident) -> Option<(Placement, ZoneHandle)> {
        self.first_arrival(player, &self.simulation.respawn.sources)
    }

    pub(super) fn first_arrival(
        &self,
        player: &Resident,
        sources: &[Source],
    ) -> Option<(Placement, ZoneHandle)> {
        let zone = self.map.server.id;
        sources.iter().find_map(|source| {
            let point = match source {
                Source::Table => self.table_source(zone, player),
                Source::SavedBind => player
                    .character
                    .state
                    .events
                    .bind
                    .map(|(zone, id)| cs_storage::world::SavedBind { zone, id })
                    .filter(|bind| bind.zone == zone)
                    .and_then(|bind| self.saved_bind(bind.id, player.character.nation))
                    .map(|bind| self.bind_placement(bind)),
                Source::InvadedHome => {
                    self.simulation
                        .wars
                        .invaded_home(self.world, player.character.nation, zone, &self.maps)
                }
                Source::Bind => self.bind_source(player),
                Source::Start => Some(start(&self.map)),
            }?;
            self.checked_arrival(point)
        })
    }

    fn table_source(&self, zone: ZoneId, player: &Resident) -> Option<Placement> {
        let row = self
            .simulation
            .data
            .respawn_point(zone, player.character.nation)?;
        let mut bounds = row.area.iter();
        let rect = [bounds.next()?, bounds.next()?, bounds.next()?, bounds.next()?];
        self.draw_arrival(
            rect,
            row.whole_metres,
            row.to_zone
                .map_or(Some(zone), |zone| ZoneId::try_from(zone).ok())?,
            row.heading.unwrap_or(player.spawn.heading),
        )
    }

    pub(super) fn draw_arrival(
        &self,
        rect: [f32; 4],
        whole_metres: bool,
        zone: ZoneId,
        heading: f32,
    ) -> Option<Placement> {
        let [x, z] = rect_point(rect, self.simulation.npc.min_span, whole_metres, &self.npcs.rng)?;
        Some(Placement {
            room: None,
            zone,
            position: [x, f32::MIN, z],
            heading,
        })
    }

    fn nearest_bind(&self, player: &Resident) -> Option<&cs_formats::zone_server::Bind> {
        let [x, _, z] = player.spawn.position.map(f64::from);
        let distance = |[bx, _, bz]: [f32; 3]| (f64::from(bx) - x).hypot(f64::from(bz) - z);
        self.map
            .server
            .data
            .binds
            .iter()
            .filter(|bind| bind.nation == player.character.nation)
            .min_by(|a, b| distance(a.position).total_cmp(&distance(b.position)))
    }

    pub(super) fn home_view(&self, player: &Resident) -> Value {
        let centre = |[x, _, z]: [f32; 3]| {
            Value::record([
                ("zone", Value::Int(self.map.server.id.into())),
                ("x", Value::Real(x.into())),
                ("z", Value::Real(z.into())),
            ])
        };
        Value::record([
            ("start", centre(self.map.server.data.start.position)),
            (
                "bind",
                self.nearest_bind(player)
                    .map_or(Value::Nil, |bind| centre(bind.position)),
            ),
        ])
    }

    fn bind_source(&self, player: &Resident) -> Option<Placement> {
        self.nearest_bind(player).map(|bind| self.bind_placement(bind))
    }

    fn bind_placement(&self, bind: &cs_formats::zone_server::Bind) -> Placement {
        let [x, y, z] = bind.position;
        let [x, z] = disc([x, z], bind.radius, &self.npcs.rng);
        Placement {
            room: None,
            zone: self.map.server.id,
            position: [x, y, z],
            heading: bind.heading,
        }
    }
}

fn start(map: &ZoneMap) -> Placement {
    Placement {
        room: None,
        zone: map.server.id,
        position: map.server.data.start.position,
        heading: map.server.data.start.heading,
    }
}

impl Resident {
    fn clear_last_death(&mut self) {
        self.session.live().last_death = None;
        self.character.state.last_death_loss = 0;
        self.character.state.last_killer_player = false;
    }

    /// A respawn's arrival hp and mp, with the last death cleared.
    pub(super) fn respawn_vitals(&mut self, arrival: &RespawnArrival) {
        self.clear_last_death();
        self.character.state.hp = arrival.view.stats.hp;
        self.character.state.mp = arrival.view.stats.mp;
    }
}

pub(super) fn with_view_field(view: Value, name: &str, field: Value) -> Value {
    if let Value::View(view) = view {
        Value::View(View::new(
            view.fields()
                .filter(|(key, _)| *key != name)
                .map(|(key, value)| (key, value.clone()))
                .chain([(name, field)]),
        ))
    } else {
        view
    }
}
