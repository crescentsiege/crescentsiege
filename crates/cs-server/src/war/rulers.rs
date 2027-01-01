//! WAR-090 and shared state for national offices and their finances.

use std::{
    collections::BTreeMap,
    sync::{MutexGuard, PoisonError},
};

use cs_formats::{
    strings::player::{NameFilter, NameFilterCase, NameUse, TextLimits},
    table::{KeyRef, Value as Cell},
};
use cs_profile::ProfileValue;
use cs_proto::{EntityId, RulerOpen, RulerSummary, RulerWindow, ServerMessage, WkcCode};
use cs_script::Value;
use cs_storage::{
    CharId, Character, StorageHandle, WarPayout, WarStanding, WorldId, ZoneId,
    rulers::{Change, NationRows, Request, Snapshot},
    world::{WorldRequest, WorldResponse},
};

use crate::{
    content::{ContentBundle, ContentError},
    zone::Simulation,
};

use super::{Context, Error, Wars, World, map_vote};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Feature {
    Election,
    Treasury,
    MapVote,
}

impl Feature {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "election" => Some(Self::Election),
            "treasury" => Some(Self::Treasury),
            "map_vote" => Some(Self::MapVote),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Settings {
    pub title: u16,
    pub nominate_hours: i64,
    pub election_hours: i64,
    pub senators: usize,
    pub senator_ranking: Option<u8>,
    pub nominees: usize,
    pub plan_max: usize,
    pub vote_level: u16,
    pub blackout_days: i64,
    pub impeach_cost: u64,
    pub senate_hours: i64,
    pub public_hours: i64,
    pub reelect_hours: i64,
    pub coin_rates: Vec<u8>,
    pub exp_rates: Vec<u8>,
    pub weathers: Vec<u16>,
    pub event_minutes: i64,
    pub weather_minutes: i64,
    pub prize_max: u64,
    pub order_max: usize,
    pub tax_max: u8,
    pub tax_default: u8,
    pub fund_share: u8,
    pub treasury_max: u64,
    pub item: u32,
    pub item_limit_bag: bool,
    pub intro_max: usize,
    pub map_vote: Option<map_vote::Settings>,
    pub map_ranking: Option<u8>,
    npcs: BTreeMap<u32, Feature>,
    filter: Option<NameFilter>,
}

impl Settings {
    pub(super) fn validate_treasury_limits(profile: &cs_profile::Profile) -> Result<(), ContentError> {
        if let (Some(default), Some(max)) = (profile.int("ruler.tax_default"), profile.int("ruler.tax_max"))
            && default > max
        {
            return Err(ContentError::Profile(format!(
                "ruler.tax_default ({default}) exceeds ruler.tax_max ({max})"
            )));
        }
        Ok(())
    }

    pub(super) fn validate_ruler_limits(profile: &cs_profile::Profile) -> Result<(), ContentError> {
        // ElectionReply carries at most ten nominees (specs/32).
        if let Some(nominees) = profile.int("ruler.nominees")
            && nominees > 10
        {
            return Err(ContentError::Profile(format!(
                "ruler.nominees ({nominees}) exceeds the ElectionReply limit of 10"
            )));
        }
        Ok(())
    }

    pub(super) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let p = &content.profile;
        Self::validate_treasury_limits(p)?;
        Self::validate_ruler_limits(p)?;
        let int = |key| p.int(key).unwrap_or_default();
        let numbers = |key| {
            p.list(key)
                .unwrap_or_default()
                .iter()
                .filter_map(|value| match value {
                    ProfileValue::Int(n) => u16::try_from(*n).ok(),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let npcs = content
            .tables
            .get(cs_profile::engine::npcs::NPC_COMBAT)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| match (row.key(), row.get("feature")) {
                (KeyRef::U32(id), Some(Cell::Enum { name, .. })) => {
                    Feature::from_name(name).map(|feature| (id, feature))
                }
                _ => None,
            })
            .collect();
        let filter = content
            .tables
            .get(cs_profile::engine::fonts::CHAT_FILTER)
            .map(|table| {
                NameFilter::new(
                    NameFilterCase::Fold,
                    vec![NameUse::Room],
                    table.rows().filter_map(|row| match row.key() {
                        KeyRef::Str(word) => Some(word),
                        _ => None,
                    }),
                )
            });
        let map_vote = map_vote::Settings::load(p, content.tables.get("zones").map(std::sync::Arc::as_ref))?;
        Ok(Self {
            title: int("ruler.title") as u16,
            nominate_hours: int("ruler.nominate_hours"),
            election_hours: int("ruler.election_hours"),
            senators: int("ruler.senators") as usize,
            senator_ranking: p.int("ruler.senator_ranking").and_then(|n| n.try_into().ok()),
            nominees: int("ruler.nominees") as usize,
            plan_max: int("ruler.plan_max") as usize,
            vote_level: int("ruler.vote_min_level") as u16,
            blackout_days: int("ruler.impeach_blackout_days"),
            impeach_cost: int("ruler.impeach_cost") as u64,
            senate_hours: int("ruler.senate_hours"),
            public_hours: int("ruler.public_hours"),
            reelect_hours: int("ruler.reelect_after_hours"),
            coin_rates: numbers("ruler.coin_rates")
                .into_iter()
                .filter_map(|n| n.try_into().ok())
                .collect(),
            exp_rates: numbers("ruler.exp_rates")
                .into_iter()
                .filter_map(|n| n.try_into().ok())
                .collect(),
            weathers: numbers("ruler.weathers"),
            event_minutes: int("ruler.event_minutes"),
            weather_minutes: int("ruler.weather_minutes"),
            prize_max: int("ruler.prize_max") as u64,
            order_max: int("ruler.order_max") as usize,
            tax_max: int("ruler.tax_max") as u8,
            tax_default: int("ruler.tax_default") as u8,
            fund_share: int("ruler.fund_share") as u8,
            treasury_max: int("ruler.treasury_max") as u64,
            item: int("ruler.item") as u32,
            item_limit_bag: p.str("ruler.item_limit") == Some("bag"),
            intro_max: (int("ruler.intro_max") as usize).min(256),
            map_vote,
            map_ranking: p.int("ruler.map_vote_ranking").and_then(|n| n.try_into().ok()),
            npcs,
            filter,
        })
    }

    pub(super) fn clean(&self, text: Option<&str>, max: usize, lines: bool) -> Result<String, WkcCode> {
        let clean = TextLimits {
            max_bytes: usize::MAX,
            max_graphemes: usize::MAX,
            allow_line_breaks: lines,
        }
        .sanitize(text.unwrap_or_default());
        if !(1..=max).contains(&clean.len()) {
            return Err(WkcCode::TooLong);
        }
        if self
            .filter
            .as_ref()
            .is_some_and(|filter| filter.is_blocked(NameUse::Room, &clean))
        {
            return Err(WkcCode::Invalid);
        }
        Ok(clean)
    }
}

impl World {
    pub(super) fn ruler_state(&self) -> MutexGuard<'_, Snapshot> {
        self.rulers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ruler_names(&self) -> MutexGuard<'_, BTreeMap<CharId, String>> {
        self.ruler_names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Wars {
    pub(crate) fn ruler_feature(&self, template: u32) -> Option<Feature> {
        self.data.rulers.npcs.get(&template).copied()
    }

    pub(super) fn nation_rows(&self, world: &World, nation: u8) -> NationRows {
        world
            .ruler_state()
            .nations
            .get(&nation)
            .cloned()
            .unwrap_or_else(|| {
                let mut rows = NationRows::default();
                rows.nation.rate = self.data.rulers.tax_default;
                rows
            })
    }

    pub(super) async fn restore_rulers(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let reply = ctx
            .storage
            .world_request(WorldRequest::Rulers(Request::Load(ctx.world)))?
            .await?;
        let WorldResponse::Rulers(snapshot) = reply else {
            return Err(Error::RulerStorage);
        };
        let mut names = BTreeMap::new();
        for id in snapshot.nations.values().filter_map(|row| row.nation.ruler) {
            if let Some(character) = ctx
                .storage
                .load_character(id)?
                .await?
                .filter(|row| row.deleted_at.is_none())
            {
                names.insert(id, character.name);
            }
        }
        *world.ruler_names() = names;
        *world.ruler_state() = snapshot;
        Ok(())
    }

    pub(super) async fn write_rulers(
        &self,
        storage: &StorageHandle,
        world: WorldId,
        runtime: &World,
        change: Change,
    ) -> Result<(), Error> {
        let reply = storage
            .world_request(WorldRequest::Rulers(Request::Commit(
                world,
                Box::new(change.clone()),
            )))?
            .await?;
        if !matches!(reply, WorldResponse::Done) {
            return Err(Error::RulerStorage);
        }
        let mut state = runtime.ruler_state();
        if let Some((nation, rows)) = change.nation {
            state.nations.insert(nation, rows);
        }
        if let Some((war, vote)) = change.map {
            state.maps.insert(war, vote);
        }
        Ok(())
    }

    pub(crate) fn ruler(&self, world: WorldId, nation: u8) -> Option<CharId> {
        #[cfg(feature = "test-hooks")]
        if let Some(id) = self.replay_ruler(world, nation) {
            return Some(id);
        }
        self.elected_ruler(world, nation)
    }

    fn elected_ruler(&self, world: WorldId, nation: u8) -> Option<CharId> {
        self.worlds
            .get(&world)?
            .ruler_state()
            .nations
            .get(&nation)?
            .nation
            .ruler
    }

    pub(crate) fn ruler_standing(&self, character: &Character) -> WarStanding {
        let mut standing = character.state.standing;
        if self.elected_ruler(character.world, character.nation) == Some(character.id) {
            standing.title = self.data.rulers.title;
        }
        standing
    }

    pub(super) fn ruler_name(&self, world: WorldId, nation: u8) -> Option<String> {
        let runtime = self.worlds.get(&world)?;
        runtime.ruler_names().get(&self.ruler(world, nation)?).cloned()
    }

    pub(crate) async fn ruler_summaries(&self, storage: &StorageHandle) -> Vec<RulerSummary> {
        let mut rulers = Vec::new();
        for (&world, runtime) in &self.worlds {
            let rows: Vec<_> = runtime
                .ruler_state()
                .nations
                .iter()
                .filter_map(|(&nation, rows)| {
                    Some((nation, rows.nation.ruler?, rows.nation.introduction.clone()))
                })
                .collect();
            for (nation, id, introduction) in rows {
                let Ok(reply) = storage.load_character(id) else {
                    continue;
                };
                if let Ok(Some(row)) = reply.await
                    && row.deleted_at.is_none()
                    && row.world == world
                    && row.nation == nation
                    && introduction.len() <= 256
                {
                    runtime.ruler_names().insert(id, row.name.clone());
                    rulers.push(RulerSummary {
                        world,
                        nation,
                        name: row.name,
                        introduction,
                    });
                    if rulers.len() == 512 {
                        return rulers;
                    }
                }
            }
        }
        rulers
    }

    pub(crate) fn ruler_open(
        &self,
        world: WorldId,
        nation: u8,
        character: CharId,
        npc: EntityId,
        window: RulerWindow,
    ) -> ServerMessage {
        let is_ruler = self.ruler(world, nation) == Some(character);
        let (treasury, fund) = self
            .worlds
            .get(&world)
            .filter(|_| window == RulerWindow::Treasury && nation != 0)
            .map_or((None, None), |runtime| {
                let rows = self.nation_rows(runtime, nation);
                (Some(rows.nation.treasury), is_ruler.then_some(rows.nation.fund))
            });
        ServerMessage::RulerOpen(RulerOpen {
            npc,
            window,
            is_ruler,
            treasury,
            fund,
            ruler: self.ruler_name(world, nation),
        })
    }

    pub(super) fn nation_tax_rate(&self, world: WorldId, nation: u8) -> Option<u8> {
        let runtime = self.worlds.get(&world)?;
        if nation == 0 || !self.data.nations.contains_key(&nation) {
            return None;
        }
        Some(
            runtime
                .ruler_state()
                .nations
                .get(&nation)
                .map_or(self.data.rulers.tax_default, |row| row.nation.rate),
        )
    }

    pub(crate) fn taxed_zones(&self, nation: u8) -> impl Iterator<Item = ZoneId> + '_ {
        self.data
            .zones
            .iter()
            .filter_map(move |(&zone, row)| (row.tax_nation == nation).then_some(zone))
    }

    pub(super) fn publish_ruler(
        &self,
        simulation: &Simulation,
        world: WorldId,
        runtime: &World,
        previous: Option<CharId>,
        next: Option<&Character>,
    ) {
        if let Some(next) = next {
            runtime.ruler_names().insert(next.id, next.name.clone());
        }
        for player in simulation.world_sessions(world) {
            if (previous == Some(player.char_id) || next.is_some_and(|row| row.id == player.char_id))
                && let Some(zone) = player.resident_key().and_then(|id| simulation.zone_at(world, id))
            {
                zone.refresh_ruler_standing(player.char_id);
            }
        }
    }

    pub(super) fn ruler_notice(
        &self,
        simulation: &Simulation,
        world: WorldId,
        op: &str,
        nation: u8,
        args: Vec<String>,
    ) {
        for message in self.ruler_notice_messages(op, nation, &args, None) {
            self.send_ruler_notice(simulation, world, message, (op != "prize").then_some(nation));
        }
    }

    pub(super) fn ruler_notice_messages(
        &self,
        op: &str,
        nation: u8,
        args: &[String],
        literal: Option<&str>,
    ) -> Vec<cs_proto::Notice> {
        use super::data::Notice;
        self.data
            .definitions
            .values()
            .filter(|war| self.nations(war).contains(&nation))
            .filter_map(|war| {
                let (text, kind) = match war.notices.get(op)? {
                    Notice::Text(text) => (text, &self.data.notice_kind),
                    Notice::WithKind { text, kind } => (text, kind),
                };
                let mut notice = super::notices::announcement(&war.name, text, kind, args)?;
                notice.literal = literal.map(str::to_owned);
                Some(notice)
            })
            .collect()
    }

    pub(super) fn send_ruler_notice(
        &self,
        simulation: &Simulation,
        world: WorldId,
        message: cs_proto::Notice,
        nation: Option<u8>,
    ) {
        let message = ServerMessage::Notice(message);
        for player in simulation.world_sessions(world) {
            if nation.is_none_or(|nation| player.nation == nation) {
                player.send_war(message.clone());
            }
        }
    }

    fn event_rates(&self, world: WorldId, nation: u8) -> (Option<u8>, Option<u8>) {
        let time = self.wall_time();
        let rate = |event: Option<cs_storage::rulers::Event>| {
            event.filter(|row| time < row.until).map(|row| row.rate)
        };
        self.worlds
            .get(&world)
            .and_then(|runtime| {
                let state = runtime.ruler_state();
                let row = &state.nations.get(&nation)?.nation;
                Some((rate(row.coin), rate(row.experience)))
            })
            .unwrap_or_default()
    }

    pub(super) fn active_events(&self, world: WorldId, nation: u8) -> Value {
        let (coin, experience) = self.event_rates(world, nation);
        let value = |rate: Option<u8>| rate.map_or(Value::Nil, |rate| Value::Int(rate.into()));
        Value::record([("coin", value(coin)), ("experience", value(experience))])
    }

    pub(crate) fn ruler_gain(&self, world: WorldId, nation: u8, experience: bool, base: u64) -> u64 {
        let (coin, exp) = self.event_rates(world, nation);
        let rate = if experience { exp } else { coin }.unwrap_or_default();
        let gain = u128::from(base) * u128::from(rate) / 100;
        base.saturating_add(u64::try_from(gain).unwrap_or(u64::MAX))
    }

    pub(crate) fn royal_weather(&self, world: WorldId, zone: ZoneId) -> Option<cs_storage::rulers::Weather> {
        let nation = self.data.zones.get(&zone)?.home;
        self.worlds
            .get(&world)?
            .ruler_state()
            .nations
            .get(&nation)?
            .nation
            .weather
            .filter(|weather| self.wall_time() < weather.until)
    }
}

/// A payout of `money` (and `inventory`) to `character`, carrying its state as the pending state
/// (engine#216); `familiar_area` is the inventory profile's companion area.
pub(crate) fn payout(
    character: &Character,
    money: u64,
    inventory: Option<Vec<cs_storage::InventorySlot>>,
    familiar_area: Option<u8>,
) -> WarPayout {
    WarPayout {
        character: character.id,
        previous_revision: character.state.item_revision,
        previous_points: character.state.standing.points,
        clan_change: None,
        standing: character.state.standing,
        title_changed: false,
        money,
        inventory,
        requires_absent: Vec::new(),
        pending: crate::zone::pending_state(character, familiar_area),
    }
}

pub(super) fn failed(error: Error) -> WkcCode {
    tracing::warn!(%error, "ruler write failed");
    WkcCode::Failed
}
