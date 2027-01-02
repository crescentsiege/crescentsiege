use cs_formats::zone_server::WarpTrigger;

use super::Placement;

pub(super) fn contains(trigger: &WarpTrigger, [x, _, z]: [f32; 3]) -> bool {
    match trigger {
        WarpTrigger::Rects { rects } => rects
            .iter()
            .any(|&[xmin, zmin, xmax, zmax]| (xmin..=xmax).contains(&x) && (zmin..=zmax).contains(&z)),
        WarpTrigger::Circle {
            circle: [cx, cz, radius],
        } => (f64::from(x) - f64::from(*cx)).hypot(f64::from(z) - f64::from(*cz)) <= f64::from(*radius),
        WarpTrigger::Object { .. } => false,
    }
}

// SplitMix64 for gameplay offsets, seeded before the tick task starts.
pub(super) fn offset(seed: &mut u64, spread: f32) -> f32 {
    *seed = seed.wrapping_add(0x9e3779b97f4a7c15);
    let z = (*seed ^ (*seed >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    let unit = ((z ^ (z >> 31)) >> 40) as f32 / 16_777_215.0;
    (unit * 2.0 - 1.0) * spread
}

pub(super) fn destination(warp: &cs_formats::zone_server::Warp, heading: f32, seed: &mut u64) -> Placement {
    let [x, y, z] = warp.to_position;
    Placement {
        room: None,
        zone: warp.to_zone,
        position: [x + offset(seed, warp.spread), y, z + offset(seed, warp.spread)],
        heading: warp.to_heading.unwrap_or(heading),
    }
}

/// WLD-102, used by walked-into warp areas and skill travel. `pays`: whether the move pays the
/// castle entry fee (WAR-103, Q-2410: a walked-into area does, a skill's landing does not), so
/// whether a purse short of it refuses the move here.
pub(super) fn allowed(
    zone: &super::Zone,
    id: cs_proto::EntityId,
    warp: &cs_formats::zone_server::Warp,
    pays: bool,
) -> bool {
    if let Some(player) = zone.residents.get(&id)
        && let Some(refusal) = war_refusal(zone, player, warp.to_zone, u64::from(warp.price), pays)
    {
        refusal.send(&player.output);
        return false;
    }
    rule_refusal(zone, id, warp).is_none()
}

pub(super) fn refusal(
    zone: &super::Zone,
    id: cs_proto::EntityId,
    warp: &cs_formats::zone_server::Warp,
) -> Option<(cs_proto::WarpCode, Vec<String>)> {
    if let Some(player) = zone.residents.get(&id)
        && let Some(refusal) = war_refusal(zone, player, warp.to_zone, u64::from(warp.price), true)
    {
        return Some(refusal.warp());
    }
    rule_refusal(zone, id, warp)
}

fn war_refusal(
    zone: &super::Zone,
    player: &super::Resident,
    to: cs_storage::ZoneId,
    price: u64,
    pays: bool,
) -> Option<crate::war::EntryRefusal> {
    let wars = &zone.simulation.wars;
    wars.check_entry(
        zone.world,
        zone.war_traveller(player),
        to,
        &zone.simulation.world_sessions(zone.world),
    )
    .and_then(|()| {
        if !pays {
            return Ok(());
        }
        let price = if zone.simulation.objects.price == Price::Charged {
            price
        } else {
            0
        };
        // Report the warp's own unaffordable price through the normal warp price check.
        let money = player.character.state.money.saturating_sub(price);
        wars.check_castle_fee(zone.simulation.clans(zone.world), &player.character, to, money)
    })
    .err()
}

fn rule_refusal(
    zone: &super::Zone,
    id: cs_proto::EntityId,
    warp: &cs_formats::zone_server::Warp,
) -> Option<(cs_proto::WarpCode, Vec<String>)> {
    use super::rules::M6Call;
    use cs_script::{Value, View};
    let character = zone
        .entity_view(id)
        .inspect_err(|error| tracing::warn!(%error, "warp character view failed"))
        .ok()
        .flatten()?;
    let vector =
        |values: &[f32]| Value::List(values.iter().map(|&value| Value::Real(value.into())).collect());
    let trigger = match &warp.trigger {
        Some(WarpTrigger::Rects { rects }) => Value::record([(
            "rects",
            Value::List(rects.iter().map(|rect| vector(rect)).collect()),
        )]),
        Some(WarpTrigger::Circle { circle }) => Value::record([("circle", vector(circle))]),
        Some(WarpTrigger::Object { object }) => Value::record([("object", Value::Int((*object).into()))]),
        None => Value::Nil,
    };
    let warp = Value::View(View::new([
        ("id", Value::Int(warp.id.into())),
        ("group", Value::Int(warp.group.into())),
        ("price", Value::Int(warp.price.into())),
        ("to_zone", Value::Int(warp.to_zone.into())),
        ("spread", Value::Real(warp.spread.into())),
        ("min_level", Value::Int(warp.min_level.into())),
        ("trigger", trigger),
        ("name", warp.name.as_deref().map_or(Value::Nil, Value::str)),
        ("notice", warp.notice.as_deref().map_or(Value::Nil, Value::str)),
        ("to_position", vector(&warp.to_position)),
        (
            "to_heading",
            warp.to_heading
                .map_or(Value::Nil, |heading| Value::Real(heading.into())),
        ),
        (
            "nations",
            Value::List(
                warp.nations
                    .iter()
                    .map(|&nation| Value::Int(nation.into()))
                    .collect(),
            ),
        ),
    ]));
    let result = zone
        .call_rule(M6Call::WarpAllowed {
            character: &character,
            warp,
        })
        .inspect_err(|error| tracing::warn!(%error, "warp_allowed failed"))
        .ok()
        .flatten();
    let result = result?;
    let kind = result.field("kind")?;
    let kind = kind.as_str()?;
    let args = match result.field("args") {
        Some(Value::List(args)) => Some(
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_owned))
                .collect::<Vec<_>>(),
        ),
        _ => None,
    };
    if !cs_profile::rules::check_warp_allowed_shape(kind, args.as_deref()) {
        return None;
    }
    let code = match kind {
        "ok" => return None,
        "level" => WarpCode::Level,
        "level_range" => WarpCode::LevelRange,
        "money" => WarpCode::Money,
        "nation" => WarpCode::Nation,
        "war" => WarpCode::War,
        "siege" => WarpCode::Siege,
        "points" => WarpCode::Points,
        "not_allowed" => WarpCode::NotAllowed,
        "closed" => WarpCode::Closed,
        "busy" => WarpCode::Busy,
        "cooldown" => WarpCode::Cooldown,
        "too_far" => WarpCode::TooFar,
        "full" => WarpCode::Full,
        _ => WarpCode::Other,
    };
    Some((code, args.unwrap_or_default()))
}

use std::time::Duration;

use cs_formats::zone_server::Warp;
use cs_proto::{
    EntityId, Role, ServerMessage, WarpChoose, WarpCode, WarpEntry, WarpList, WarpResult, WarpSource,
};
use tokio::time::Instant;

use super::{Resident, Zone};

#[derive(Clone, Copy)]
pub(super) enum Source {
    Object(u32),
    Npc(EntityId, u32),
}

pub(super) struct Offer {
    pub(super) source: Source,
    pub(super) deadline: Instant,
    token: u32,
    ids: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Price {
    Shown,
    Required,
    Charged,
}

pub(super) struct Commit {
    pub(super) entity: EntityId,
    pub(super) destination: Placement,
    pub(super) result: WarpResult,
    pub(super) place: Option<std::sync::Arc<crate::war::Place>>,
}

fn conditions(player: &Resident, warp: &Warp) -> Option<(WarpCode, Vec<String>)> {
    if player.character.state.level < warp.min_level {
        Some((WarpCode::Level, vec![warp.min_level.to_string()]))
    } else if !warp.nations.is_empty() && !warp.nations.contains(&player.character.nation) {
        Some((WarpCode::Nation, Vec::new()))
    } else {
        None
    }
}

fn name(warp: &Warp) -> String {
    warp.name.clone().unwrap_or_else(|| warp.id.to_string())
}

impl Zone {
    pub(super) fn offer_warps(&mut self, entity: EntityId, source: Source) -> bool {
        let Some(player) = self.residents.get(&entity) else {
            return false;
        };
        let settings = &self.simulation.objects;
        let mut choices: Vec<_> = self
            .map
            .server
            .data
            .warps
            .iter()
            .filter(|warp| match source {
                Source::Object(id) => {
                    matches!(warp.trigger, Some(WarpTrigger::Object { object }) if object == id)
                }
                Source::Npc(_, group) => warp.group == group,
            })
            .filter(|warp| settings.list_all || conditions(player, warp).is_none())
            .collect();
        choices.sort_unstable_by_key(|warp| warp.id);
        choices.truncate(64);
        if !settings.always_list
            && let [warp] = choices.as_slice()
        {
            let warp = (*warp).clone();
            if let Some(player) = self.residents.get_mut(&entity) {
                player.close_npc_window(None);
            }
            self.fire_warp(entity, &warp);
            return true;
        }
        let entries: Vec<_> = choices
            .into_iter()
            .map(|warp| WarpEntry {
                id: warp.id,
                name: name(warp),
                notice: warp.notice.clone(),
                price: warp.price.into(),
                zone: warp.to_zone,
                min_level: warp.min_level,
            })
            .collect();
        if entries.is_empty() {
            return false;
        }
        let deadline = self.protection_clock() + settings.warp_timeout;
        let Some(player) = self.residents.get_mut(&entity) else {
            return false;
        };
        let Some(token) = player.output.next_interaction_token() else {
            return false;
        };
        let (kind, source_id) = match source {
            Source::Object(id) => (WarpSource::Object, id),
            Source::Npc(id, _) => (WarpSource::Npc, id),
        };
        player.replace_npc_window(source_id, cs_proto::NpcWindow::Warp);
        player.warp_offer = Some(Offer {
            source,
            deadline,
            token,
            ids: entries.iter().map(|warp| warp.id).collect(),
        });
        player.output.send(
            Role::World,
            ServerMessage::WarpList(WarpList {
                token,
                source: kind,
                source_id,
                entries,
            }),
        );
        true
    }

    /// NQS-104: a live choice fires its warp. A stale, expired (NQS-011), unlisted or out-of-range
    /// choice, or a dead chooser's, is dropped; a trading chooser's is not: [`Self::fire_warp`]
    /// answers it `busy` and it stays as it is (ZON-103, Q-2393).
    pub(super) fn warp_choose(&mut self, entity: EntityId, input: WarpChoose) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let valid = player.warp_offer.as_ref().is_some_and(|offer| {
            offer.token == input.token
                && offer.deadline > self.protection_clock()
                && offer.ids.contains(&input.id)
                && self.warp_in_range(player, offer.source)
        }) && player.alive();
        if !valid {
            player.output.count_interaction_drop();
            return;
        }
        if let Some(player) = self.residents.get_mut(&entity) {
            player.clear_npc_window();
        }
        if let Some(warp) = self
            .map
            .server
            .data
            .warps
            .iter()
            .find(|warp| warp.id == input.id)
            .cloned()
        {
            self.fire_warp(entity, &warp);
        }
    }

    pub(super) fn warp_in_range(&self, player: &Resident, source: Source) -> bool {
        match source {
            Source::Object(id) => self.object_in_range(player, id),
            Source::Npc(id, _) => self.npc_in_range(player, id),
        }
    }

    pub(super) fn fire_warp(&mut self, entity: EntityId, warp: &Warp) -> bool {
        let Some(player) = self.residents.get(&entity) else {
            return false;
        };
        let mode = self.simulation.objects.price;
        let price = u64::from(warp.price);
        let mut result = WarpResult {
            id: warp.id,
            name: Some(name(warp)),
            code: WarpCode::Ok,
            args: Vec::new(),
            detail: None,
        };
        let failure = conditions(player, warp)
            .or_else(|| refusal(self, entity, warp))
            .or_else(|| {
                (mode != Price::Shown && player.character.state.money < price)
                    .then_some((WarpCode::Money, Vec::new()))
            })
            .or_else(|| {
                // ZON-103 (Q-2393): already warping, an item write pending, a trade open or in a
                // chat room; a `WarpChoose` included.
                (player.warping
                    || player.inventory.transfer_pending
                    || player.inventory.trading()
                    || player.locks.in_room)
                    .then_some((WarpCode::Busy, Vec::new()))
            });
        if let Some((code, args)) = failure {
            result.code = code;
            result.args = args;
            player.output.send(Role::World, ServerMessage::WarpResult(result));
            return false;
        }
        let mut destination = destination(warp, player.spawn.heading, &mut self.seed);
        // ROM-023: a warp out of a playing room is refused.
        if self.leaving_refused(player.character.id, &destination) {
            result.code = WarpCode::NotAllowed;
            player.output.send(Role::World, ServerMessage::WarpResult(result));
            return false;
        }
        // ROM-004 (Q-2651): a warp does not enter room 0 of an event zone.
        if self.room_zero_closed(&destination) {
            result.code = WarpCode::Closed;
            player.output.send(Role::World, ServerMessage::WarpResult(result));
            return false;
        }
        let position = self.maps.get(&destination.zone).and_then(|map| {
            self.simulation
                .zone_at(self.world, self.target_key(&destination))
                .filter(super::ZoneHandle::available)?;
            map.correct_arrival(destination.position, destination.heading)
        });
        let Some(position) = position else {
            result.code = WarpCode::Other;
            player.output.send(Role::World, ServerMessage::WarpResult(result));
            return false;
        };
        destination.position = position;
        let place = match self.war_reserve(player, destination.zone) {
            Ok(place) => place,
            Err(refusal) => {
                (result.code, result.args) = refusal.warp();
                player.output.send(Role::World, ServerMessage::WarpResult(result));
                return false;
            }
        };
        let fee = if mode == Price::Charged { price } else { 0 };
        let commit = Commit {
            entity,
            destination,
            result,
            place,
        };
        // NQS-104, WAR-103 (Q-2398, Q-2410, Q-2417): a warp pays its price and fee, and writes its
        // new place, at the end of its teleport's or zone change's checks, after the familiar's
        // dismissal record, so a refused one costs and moves nothing; a warp without a price as
        // well. It waits for the zone's next transfer step (`warping` meanwhile: another warp is
        // answered `busy` and move reports are held, ZON-103).
        if let Some(player) = self.residents.get_mut(&entity) {
            player.warping = true;
        }
        self.queued_warps.push((commit, fee));
        true
    }

    pub(super) async fn finish_queued_warps(&mut self) {
        // A held item write (test hooks) holds a queued warp as well: the warp's own write.
        #[cfg(feature = "test-hooks")]
        if self.hold_item_transfer_replies {
            return;
        }
        for (commit, fee) in std::mem::take(&mut self.queued_warps) {
            let available = self
                .residents
                .get(&commit.entity)
                .is_some_and(|player| player.alive() && !player.frozen && !player.inventory.transfer_pending);
            if available {
                self.apply_warp(commit, fee).await;
            } else {
                self.fail_warp(commit);
            }
        }
    }

    async fn apply_warp(&mut self, commit: Commit, fee: u64) {
        let Commit {
            entity,
            destination,
            mut result,
            place,
        } = commit;
        if let Some(player) = self.residents.get_mut(&entity) {
            player.warping = false;
        }
        match self
            .place_warp(entity, destination, result.clone(), Some(fee), place)
            .await
        {
            Ok(()) => {}
            Err(super::ZoneError::CastleFee(cs_proto::WkcCode::NotEnoughMoney)) => {
                (result.code, result.args) = crate::war::fee_refusal().warp();
                if let Some(player) = self.residents.get(&entity) {
                    player.output.send(Role::World, ServerMessage::WarpResult(result));
                }
            }
            Err(super::ZoneError::WarpPrice(code)) => {
                result.code = code;
                if let Some(player) = self.residents.get(&entity) {
                    player.output.send(Role::World, ServerMessage::WarpResult(result));
                }
            }
            Err(_) => self.fail_warp_result(entity, result),
        }
    }

    pub(super) fn fail_warp(&mut self, commit: Commit) {
        if let Some(player) = self.residents.get_mut(&commit.entity) {
            player.warping = false;
        }
        self.fail_warp_result(commit.entity, commit.result);
    }

    fn fail_warp_result(&self, entity: EntityId, mut result: WarpResult) {
        result.code = WarpCode::Other;
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(Role::World, ServerMessage::WarpResult(result));
        }
    }
}

pub(super) fn timeout(profile: &cs_profile::Profile) -> Duration {
    Duration::from_secs_f64(profile.float("dialogue.timeout").unwrap_or(600.0))
}
