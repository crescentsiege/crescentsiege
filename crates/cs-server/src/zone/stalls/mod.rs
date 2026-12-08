mod sales;

pub(super) use sales::Sale;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_formats::strings::player::TextLimits;
use cs_profile::{Profile, ProfileValue};
use cs_proto::{
    ChatReceive, ClientMessage, DialogCloseReason, EntityId, ItemCode, ItemDetail, Pos, Role, ServerMessage,
    StallAdd, StallBrowse, StallBuy, StallContents, StallOwnPlace, StallPlace, StallPlaces, StallSign,
    StallStart, StallState,
};
use cs_script::Value;
use cs_storage::{CharId, ItemInstance, ItemPlace, ZoneId};
use tokio::time::Instant;

use crate::inventory::{InventoryProfile, from_slots, wire_item, wire_place};

use super::rules::{item_rule, item_rule_code};
use super::{Command, Resident, Zone, ZoneError, ZoneHandle};

const STALLS_MAX: usize = 4096;
const BROWSE_CHECK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub(super) struct Settings {
    pub(super) enabled: bool,
    places: usize,
    title_max: usize,
    price_max: u64,
    forbidden_zones: BTreeSet<ZoneId>,
    spacing: f64,
    move_tolerance: f64,
    close_when_empty: bool,
    setup_timeout: Duration,
    range: f64,
    browsers_max: usize,
    styles: BTreeMap<u8, usize>,
    zone_adverts: bool,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let number = |key, default| profile.int(key).unwrap_or(default);
        let metres = |key, default| profile.float(key).unwrap_or(default);
        let styles = profile
            .list("stall.styles")
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let ProfileValue::Int(style) = fields.get("style")? else {
                    return None;
                };
                let ProfileValue::Int(board) = fields.get("board")? else {
                    return None;
                };
                Some((u8::try_from(*style).ok()?, usize::try_from(*board).ok()?))
            })
            .collect();
        Self {
            enabled: profile.bool("stall.enabled").unwrap_or(true),
            places: number("stall.places", 12) as usize,
            title_max: number("stall.title_max", 48) as usize,
            price_max: number("stall.price_max", 999_999_999) as u64,
            forbidden_zones: profile
                .list("stall.forbidden_zones")
                .into_iter()
                .flatten()
                .filter_map(|zone| match zone {
                    ProfileValue::Int(zone) => ZoneId::try_from(*zone).ok(),
                    _ => None,
                })
                .collect(),
            spacing: metres("stall.spacing", 0.0),
            move_tolerance: metres("stall.move_tolerance", 0.5),
            close_when_empty: profile.bool("stall.close_when_empty").unwrap_or(true),
            setup_timeout: Duration::from_secs_f64(metres("stall.setup_timeout", 0.0)),
            range: metres("stall.range", 10.0),
            browsers_max: number("stall.browsers_max", 8) as usize,
            styles,
            zone_adverts: profile.str("stall.advert_scope") == Some("zone"),
        }
    }
}

#[derive(Default)]
pub(super) struct Market {
    owners: BTreeSet<EntityId>,
    browsers: BTreeSet<EntityId>,
    next_browse_check: Option<Instant>,
    sales: sales::Sales,
}

pub(super) struct Stall {
    anchor: [f32; 3],
    opened_at: Instant,
    listings: Vec<Option<Listing>>,
    invalidated: BTreeSet<u8>,
    sign: Option<StallSign>,
    browsers: BTreeSet<EntityId>,
}

#[derive(Clone)]
struct Listing {
    at: ItemPlace,
    item: ItemInstance,
    count: u32,
    price: u64,
}

impl Stall {
    pub(super) fn locks(&self, place: ItemPlace) -> bool {
        self.listings.iter().flatten().any(|listing| listing.at == place)
    }

    fn state(&self) -> StallState {
        if self.sign.is_some() {
            StallState::Open
        } else {
            StallState::SettingUp
        }
    }

    fn entries(&self) -> impl Iterator<Item = (u8, &Listing)> {
        self.listings
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((u8::try_from(index).ok()?, entry.as_ref()?)))
    }

    fn places(&self) -> StallPlaces {
        StallPlaces {
            state: self.state(),
            places: self
                .entries()
                .map(|(place, listing)| StallOwnPlace {
                    place,
                    at: wire_place(listing.at),
                    serial: listing.item.serial,
                    count: listing.count,
                    price: listing.price,
                })
                .collect(),
        }
    }

    fn contents(&self) -> Option<StallContents> {
        let sign = self.sign.as_ref()?;
        Some(StallContents {
            owner: sign.owner,
            open: true,
            code: ItemCode::Ok,
            title: sign.title.clone(),
            places: self
                .entries()
                .map(|(place, listing)| {
                    let mut inst = wire_item(&listing.item);
                    inst.count = listing.count;
                    StallPlace {
                        place,
                        inst,
                        price: listing.price,
                    }
                })
                .collect(),
        })
    }
}

pub(crate) enum Request {
    Open(u16),
    Add(StallAdd),
    Remove(u16, u8),
    Start(StallStart),
    Close,
    Browse(StallBrowse),
    Buy(StallBuy),
    Leave,
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        use ClientMessage as C;
        Some(match message {
            C::StallOpen(request) => Self::Open(request.seq),
            C::StallAdd(request) => Self::Add(request.clone()),
            C::StallRemove(request) => Self::Remove(request.seq, request.place),
            C::StallStart(request) => Self::Start(request.clone()),
            C::StallClose(_) => Self::Close,
            C::StallBrowse(request) => Self::Browse(request.clone()),
            C::StallBuy(request) => Self::Buy(request.clone()),
            C::StallLeave(_) => Self::Leave,
            _ => return None,
        })
    }
}

impl ZoneHandle {
    pub(crate) async fn stall_request(&self, character: CharId, request: Request) -> bool {
        self.request(|done| Command::StallRequest(character, request, done))
            .await
            .is_ok()
    }

    pub(crate) async fn stall_advert(
        &self,
        character: CharId,
        advert: Option<ChatReceive>,
    ) -> Result<bool, ZoneError> {
        self.request(|reply| Command::StallAdvert(character, advert, reply))
            .await
    }

    pub(crate) async fn stalls(&self) -> Result<Vec<String>, ZoneError> {
        self.request(Command::Stalls).await
    }

    pub(crate) async fn gm_close_stall(&self, character: CharId) -> Result<bool, ZoneError> {
        self.request(|reply| Command::CloseStall(character, reply)).await
    }
}

#[derive(Debug)]
struct Refusal {
    code: ItemCode,
    detail: Option<ItemDetail>,
    refresh_listing: bool,
}

impl From<ItemCode> for Refusal {
    fn from(code: ItemCode) -> Self {
        Self {
            code,
            detail: None,
            refresh_listing: false,
        }
    }
}

impl Zone {
    pub(super) fn stall_request(
        &mut self,
        character: CharId,
        request: Request,
        done: tokio::sync::oneshot::Sender<()>,
    ) {
        if let Ok(entity) = self.entity(character)
            && self.residents.get(&entity).is_some_and(|player| !player.frozen)
        {
            let (seq, result) = match request {
                Request::Open(seq) => (seq, self.open_stall(entity)),
                Request::Add(request) => (request.seq, self.add_to_stall(entity, &request)),
                Request::Remove(seq, place) => {
                    (seq, self.remove_from_stall(entity, place).map_err(Into::into))
                }
                Request::Start(request) => {
                    (request.seq, self.start_stall(entity, request).map_err(Into::into))
                }
                Request::Browse(request) => (
                    request.seq,
                    self.browse_stall(entity, request.owner).map_err(Into::into),
                ),
                Request::Buy(request) => return self.request_stall_sale(entity, request, done),
                Request::Close => {
                    self.close_stall(entity);
                    let _ = done.send(());
                    return;
                }
                Request::Leave => {
                    self.leave_stall(entity, None);
                    let _ = done.send(());
                    return;
                }
            };
            let result = result.err().unwrap_or_else(|| ItemCode::Ok.into());
            self.send_item_result(entity, seq, result.code, result.detail);
        }
        // Acknowledges processing to the session. Close and Leave have no wire acknowledgement.
        let _ = done.send(());
    }

    fn stall_player(&self, entity: EntityId) -> Result<&Resident, ItemCode> {
        self.residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::Stale)
    }

    fn open_stall(&mut self, entity: EntityId) -> Result<(), Refusal> {
        let settings = &self.stall_settings;
        let player = self.stall_player(entity)?;
        if !settings.enabled {
            return Err(ItemCode::Unavailable.into());
        }
        check_alive_and_trade(player)?;
        if player.inventory.remote.seat().is_some() {
            return Err(ItemCode::Busy.into());
        }
        if player.inventory.stall.is_some() {
            return Err(ItemCode::WrongState.into());
        }
        if player.browsing.is_some() {
            return Err(ItemCode::Busy.into());
        }
        if settings.forbidden_zones.contains(&self.map.server.id) {
            return Err(ItemCode::NotAllowed.into());
        }
        if self.stalls.owners.len() >= STALLS_MAX
            || (settings.spacing > 0.0
                && self.stalls.owners.iter().any(|id| {
                    self.residents.get(id).is_some_and(|owner| {
                        within(player.spawn.position, owner.spawn.position, settings.spacing)
                    })
                }))
        {
            return Err(ItemCode::Busy.into());
        }
        let result = item_rule(
            Some(&self.rules),
            "stall_allowed",
            &[player.inventory_rule_view()],
        );
        let code = item_rule_code(result.as_ref().and_then(|value| value.field("code")).as_ref());
        if code != ItemCode::Ok {
            return Err(Refusal {
                code,
                detail: result
                    .and_then(|value| value.field("detail"))
                    .and_then(rule_detail),
                refresh_listing: false,
            });
        }
        let stall = Stall {
            anchor: player.spawn.position,
            opened_at: self.tick_at,
            listings: vec![None; settings.places],
            invalidated: BTreeSet::new(),
            sign: None,
            browsers: BTreeSet::new(),
        };
        // CSS-133: starting a stall removes the character from its chat room.
        self.leave_room(entity);
        self.cancel_trade(entity, cs_proto::TradeReason::Busy);
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        player.close_stall_incompatible_windows();
        player.inventory.stall = Some(stall);
        self.stalls.owners.insert(entity);
        self.send_stall_places(entity);
        Ok(())
    }

    fn add_to_stall(&mut self, entity: EntityId, request: &StallAdd) -> Result<(), Refusal> {
        let player = self.stall_player(entity)?;
        let profile = &self.simulation.inventory;
        let places = from_slots(&player.character.state.inventory);
        let at = carried_place(&request.at);
        let item = places
            .get(&at)
            .filter(|item| item.serial == request.serial && profile.exists(at, &places, false))
            .ok_or(ItemCode::Stale)?;
        check_alive_and_trade(player)?;
        if player.inventory.transfer_pending || player.inventory.other_place_locked(at) {
            return Err(ItemCode::Busy.into());
        }
        let stall = player
            .inventory
            .stall
            .as_ref()
            .filter(|stall| stall.sign.is_none())
            .ok_or(ItemCode::WrongState)?;
        if stall
            .listings
            .get(usize::from(request.place))
            .ok_or(ItemCode::NotAllowed)?
            .is_some()
        {
            return Err(ItemCode::Busy.into());
        }
        if !profile.visible(at.area)
            || !profile
                .areas
                .get(&at.area)
                .is_some_and(|area| area.trade && !area.locked_out)
            || profile.has_flag(item, "no_trade")
        {
            return Err(ItemCode::NotAllowed.into());
        }
        crate::inventory::check_familiar(Some(&player.familiar), item).map_err(|detail| Refusal {
            code: ItemCode::NotAllowed,
            detail: Some(detail),
            refresh_listing: false,
        })?;
        if profile.is_familiar_item(item.item) && !player.familiar.records.contains_key(&item.serial) {
            return Err(ItemCode::NotAllowed.into());
        }
        if self.rules.is_scripted("stall_item_allowed") {
            let item_view = profile.catalog.resolve(item.item).ok_or(ItemCode::NotAllowed)?;
            let combined = profile.item_view(item_view, item);
            let instance = profile.instance_view(item);
            let result = item_rule(
                Some(&self.rules),
                "stall_item_allowed",
                &[player.inventory_rule_view(), combined, instance],
            );
            let code = item_rule_code(result.as_ref());
            if code != ItemCode::Ok {
                return Err(code.into());
            }
        }
        let reserved = stall
            .listings
            .iter()
            .flatten()
            .filter(|listing| listing.item.serial == item.serial)
            .map(|listing| u64::from(listing.count))
            .sum::<u64>();
        if request.count == 0 || reserved + u64::from(request.count) > u64::from(item.count) {
            return Err(ItemCode::Stale.into());
        }
        if request.price == 0 || request.price > self.stall_settings.price_max {
            return Err(ItemCode::NotAllowed.into());
        }
        let listing = Listing {
            at,
            item: item.clone(),
            count: request.count,
            price: request.price,
        };
        let stall = self
            .residents
            .get_mut(&entity)
            .and_then(|player| player.inventory.stall.as_mut())
            .ok_or(ItemCode::WrongState)?;
        *stall
            .listings
            .get_mut(usize::from(request.place))
            .ok_or(ItemCode::NotAllowed)? = Some(listing);
        stall.invalidated.remove(&request.place);
        self.send_stall_places(entity);
        Ok(())
    }

    fn remove_from_stall(&mut self, entity: EntityId, place: u8) -> Result<(), ItemCode> {
        if !self.stall_player(entity)?.alive() {
            return Err(ItemCode::Dead);
        }
        let stall = self
            .residents
            .get_mut(&entity)
            .and_then(|player| player.inventory.stall.as_mut())
            .filter(|stall| stall.sign.is_none())
            .ok_or(ItemCode::WrongState)?;
        stall
            .listings
            .get_mut(usize::from(place))
            .and_then(Option::take)
            .ok_or(ItemCode::Stale)?;
        self.send_stall_places(entity);
        Ok(())
    }

    fn start_stall(&mut self, entity: EntityId, request: StallStart) -> Result<(), ItemCode> {
        let player = self.stall_player(entity)?;
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        let stall = player
            .inventory
            .stall
            .as_ref()
            .filter(|stall| stall.sign.is_none())
            .ok_or(ItemCode::WrongState)?;
        if stall.entries().next().is_none() && stall.invalidated.is_empty() {
            return Err(ItemCode::WrongState);
        }
        let title = TextLimits {
            max_bytes: usize::MAX,
            max_graphemes: usize::MAX,
            allow_line_breaks: false,
        }
        .sanitize(&request.title);
        if title.len() > self.stall_settings.title_max {
            return Err(ItemCode::NotAllowed);
        }
        self.sync_stall_items(entity);
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        let stall = player.inventory.stall.as_mut().ok_or(ItemCode::WrongState)?;
        if !std::mem::take(&mut stall.invalidated).is_empty() {
            return Err(ItemCode::Stale);
        }
        let style = self
            .rules
            .call_override("stall_style", &[player.inventory_rule_view()])
            .and_then(|value| value.as_int())
            .and_then(|id| u8::try_from(id).ok())
            .unwrap_or(0);
        let style = if style != 0 && !self.stall_settings.styles.contains_key(&style) {
            tracing::warn!(%entity, style, "unknown stall style");
            0
        } else {
            style
        };
        let board = compute_board(
            &self.rules,
            &self.simulation.inventory,
            &self.stall_settings,
            player,
            style,
        );
        let sign = StallSign {
            owner: entity,
            open: true,
            style,
            title,
            board,
        };
        if let Some(stall) = player.inventory.stall.as_mut() {
            stall.sign = Some(sign.clone());
        }
        self.send_stall_places(entity);
        self.send_stall_sign(entity, sign, None);
        Ok(())
    }

    fn browse_stall(&mut self, entity: EntityId, owner: EntityId) -> Result<(), ItemCode> {
        let player = self.stall_player(entity)?;
        check_alive_and_trade(player)?;
        if player.inventory.stall.is_some() {
            return Err(ItemCode::Busy);
        }
        let seller = self.stall_player(owner)?;
        let stall = seller
            .inventory
            .stall
            .as_ref()
            .filter(|stall| stall.sign.is_some())
            .ok_or(ItemCode::WrongState)?;
        if owner == entity {
            return Err(ItemCode::NotAllowed);
        }
        if !within(
            player.spawn.position,
            seller.spawn.position,
            self.stall_settings.range,
        ) {
            return Err(ItemCode::TooFar);
        }
        let args = [player.inventory_rule_view(), seller.inventory_rule_view()];
        let allowed = self
            .rules
            .call_override("stall_buy_allowed", &args)
            .or_else(|| item_rule(Some(&self.rules), "trade_allowed", &args))
            .and_then(|value| value.as_bool().or_else(|| value.field("allowed")?.as_bool()))
            .unwrap_or(false);
        if !allowed {
            return Err(ItemCode::NotAllowed);
        }
        if stall.browsers.len() >= self.stall_settings.browsers_max {
            return Err(ItemCode::Busy);
        }
        self.leave_stall(entity, None);
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        player.close_stall_incompatible_windows();
        player.browsing = Some(owner);
        let stall = self
            .residents
            .get_mut(&owner)
            .and_then(|player| player.inventory.stall.as_mut())
            .ok_or(ItemCode::WrongState)?;
        stall.browsers.insert(entity);
        self.stalls.browsers.insert(entity);
        self.stalls
            .next_browse_check
            .get_or_insert_with(|| self.tick_at + BROWSE_CHECK);
        self.send_stall_contents(entity, owner);
        Ok(())
    }

    pub(super) fn leave_stall(&mut self, entity: EntityId, code: Option<ItemCode>) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let Some(owner) = player.browsing.take() else {
            return;
        };
        self.stalls.browsers.remove(&entity);
        if let Some(code) = code {
            player.output.send(
                Role::World,
                ServerMessage::StallContents(StallContents {
                    owner,
                    open: false,
                    code,
                    title: String::new(),
                    places: Vec::new(),
                }),
            );
        } else {
            // No closing contents tell the session the stall is gone, so drop it from the seal view (IXS-047).
            player.output.leave_stall_seals();
        }
        if let Some(stall) = self
            .residents
            .get_mut(&owner)
            .and_then(|player| player.inventory.stall.as_mut())
        {
            stall.browsers.remove(&entity);
        }
    }

    pub(super) fn close_stall(&mut self, entity: EntityId) -> bool {
        self.close_stall_at(entity, None)
    }

    fn close_stall_at(&mut self, entity: EntityId, before: Option<[f32; 3]>) -> bool {
        let Some(stall) = self
            .residents
            .get_mut(&entity)
            .and_then(|player| player.inventory.stall.take())
        else {
            return false;
        };
        self.stalls.owners.remove(&entity);
        self.send_stall_places(entity);
        if let Some(mut sign) = stall.sign {
            sign.open = false;
            sign.title.clear();
            sign.board.fill(0);
            self.send_stall_sign(entity, sign, before);
        }
        for browser in stall.browsers {
            self.leave_stall(browser, Some(ItemCode::WrongState));
        }
        true
    }

    pub(super) fn stall_moved(&mut self, entity: EntityId, before: [f32; 3]) {
        if self.residents.get(&entity).is_some_and(|player| {
            player.inventory.stall.as_ref().is_some_and(|stall| {
                !within(
                    stall.anchor,
                    player.spawn.position,
                    self.stall_settings.move_tolerance,
                )
            })
        }) {
            self.close_stall_at(entity, Some(before));
        }
    }

    /// Counts placeholder owners (ids no entity uses, from the top of the id space down) as open
    /// stalls until the zone holds `total`, at most `STALLS_MAX` (MCS-111). Returns the count.
    #[cfg(feature = "test-hooks")]
    pub(super) fn fill_stalls_for_test(&mut self, total: usize) -> usize {
        let mut placeholder = EntityId::MAX;
        while self.stalls.owners.len() < total.min(STALLS_MAX) {
            if !self.residents.contains_key(&placeholder) && !self.npcs.entities.contains_key(&placeholder) {
                self.stalls.owners.insert(placeholder);
            }
            placeholder -= 1;
        }
        self.stalls.owners.len()
    }

    pub(super) fn set_stall_enabled(&mut self, enabled: bool) {
        self.stall_settings.enabled = enabled;
        if !enabled {
            for owner in self.stalls.owners.clone() {
                self.close_stall(owner);
            }
        }
    }

    pub(super) fn tick_stalls(&mut self) {
        let now = self.tick_at;
        let timeout = self.stall_settings.setup_timeout;
        if !timeout.is_zero() {
            let expired: Vec<_> = self
                .stalls
                .owners
                .iter()
                .copied()
                .filter(|owner| {
                    self.residents
                        .get(owner)
                        .and_then(|player| player.inventory.stall.as_ref())
                        .is_some_and(|stall| {
                            stall.sign.is_none() && now.duration_since(stall.opened_at) >= timeout
                        })
                })
                .collect();
            for owner in expired {
                self.close_stall(owner);
            }
        }
        if self.stalls.next_browse_check.is_none_or(|next| now < next) {
            return;
        }
        let failures: Vec<_> = self
            .stalls
            .browsers
            .iter()
            .filter_map(|&entity| {
                let player = self.residents.get(&entity)?;
                let owner = player.browsing.and_then(|id| self.residents.get(&id));
                let code = if !player.alive() {
                    ItemCode::Dead
                } else if let Some(owner) = owner.filter(|owner| owner.open_stall()) {
                    if within(
                        player.spawn.position,
                        owner.spawn.position,
                        self.stall_settings.range * 1.5,
                    ) {
                        return None;
                    }
                    ItemCode::TooFar
                } else {
                    ItemCode::WrongState
                };
                Some((entity, code))
            })
            .collect();
        for (browser, code) in failures {
            self.leave_stall(browser, Some(code));
        }
        self.stalls.next_browse_check = (!self.stalls.browsers.is_empty()).then_some(now + BROWSE_CHECK);
    }

    pub(super) fn flush_stall_changes(&mut self) {
        let changed: Vec<_> = self
            .stalls
            .owners
            .iter()
            .copied()
            .filter(|owner| {
                self.residents
                    .get(owner)
                    .is_some_and(|player| player.stall_items_changed)
            })
            .collect();
        for owner in changed {
            self.sync_stall_items(owner);
        }
    }

    fn sync_stall_items(&mut self, owner: EntityId) {
        let Some(player) = self.residents.get_mut(&owner) else {
            return;
        };
        player.stall_items_changed = false;
        let Some(stall) = player.inventory.stall.as_mut() else {
            return;
        };
        let places = from_slots(&player.character.state.inventory);
        let now = u64::try_from(self.simulation.item_expiry_time()).unwrap_or_default();
        let mut changed = false;
        for (index, slot) in stall.listings.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|entry| {
                places.get(&entry.at) != Some(&entry.item)
                    || entry.item.expires.is_some_and(|until| until <= now)
            }) {
                *slot = None;
                changed = true;
                if stall.sign.is_none()
                    && let Ok(index) = u8::try_from(index)
                {
                    stall.invalidated.insert(index);
                }
            }
        }
        if changed {
            self.send_stall_places(owner);
            self.refresh_stall_browsers(owner);
            self.refresh_stall_board(owner);
            self.close_empty_stall(owner);
        }
    }

    fn close_empty_stall(&mut self, owner: EntityId) {
        if self.stall_settings.close_when_empty
            && self
                .residents
                .get(&owner)
                .and_then(|player| player.inventory.stall.as_ref())
                .is_some_and(|stall| stall.sign.is_some() && stall.entries().next().is_none())
        {
            self.close_stall(owner);
        }
    }

    fn send_stall_places(&self, entity: EntityId) {
        if let Ok(player) = self.stall_player(entity) {
            let places = player.inventory.stall.as_ref().map_or(
                StallPlaces {
                    state: StallState::None,
                    places: Vec::new(),
                },
                Stall::places,
            );
            player
                .output
                .send(Role::World, ServerMessage::StallPlaces(places));
        }
    }

    fn send_stall_contents(&self, entity: EntityId, owner: EntityId) {
        if let Ok(player) = self.stall_player(entity)
            && let Some(seller) = self.residents.get(&owner)
            && let Some(contents) = seller.inventory.stall.as_ref().and_then(Stall::contents)
        {
            let records = contents
                .places
                .iter()
                .filter_map(|entry| seller.familiar.records.get(&entry.inst.serial))
                .map(|record| self.wire_familiar_record(record));
            for message in super::familiars::record_messages(records, false, &[]) {
                player.output.send(Role::World, message);
            }
            player
                .output
                .send(Role::World, ServerMessage::StallContents(contents));
        }
    }

    fn refresh_stall_browsers(&self, owner: EntityId) {
        if let Some(stall) = self
            .residents
            .get(&owner)
            .and_then(|player| player.inventory.stall.as_ref())
        {
            for &browser in &stall.browsers {
                self.send_stall_contents(browser, owner);
            }
        }
    }

    pub(super) fn stall_sign(&self, entity: EntityId) -> Option<ServerMessage> {
        let sign = self
            .residents
            .get(&entity)?
            .inventory
            .stall
            .as_ref()?
            .sign
            .as_ref()?;
        Some(ServerMessage::StallSign(sign.clone()))
    }

    fn send_stall_sign(&self, owner: EntityId, sign: StallSign, before: Option<[f32; 3]>) {
        let message = ServerMessage::StallSign(sign);
        if let Ok(player) = self.stall_player(owner) {
            player.output.send(Role::World, message.clone());
        }
        let viewers = before.map_or_else(
            || self.neighbours(owner),
            |position| self.player_regions.nearby(self.regions.at(position), owner),
        );
        self.send_entity_update(owner, &viewers, &message);
    }

    fn refresh_stall_board(&mut self, owner: EntityId) {
        let Some(player) = self.residents.get_mut(&owner) else {
            return;
        };
        let Some(sign) = player
            .inventory
            .stall
            .as_ref()
            .and_then(|stall| stall.sign.as_ref())
        else {
            return;
        };
        let board = compute_board(
            &self.rules,
            &self.simulation.inventory,
            &self.stall_settings,
            player,
            sign.style,
        );
        if board != sign.board
            && let Some(sign) = player
                .inventory
                .stall
                .as_mut()
                .and_then(|stall| stall.sign.as_mut())
        {
            sign.board = board;
            let sign = sign.clone();
            self.send_stall_sign(owner, sign, None);
        }
    }

    pub(super) fn route_stall_advert(&self, character: CharId, advert: Option<ChatReceive>) -> bool {
        let Some(owner) = self
            .resident_in_zone(character)
            .filter(|owner| owner.open_stall())
        else {
            return false;
        };
        if let Some(advert) = advert {
            let entity = owner.spawn.id;
            let interested = self.neighbours(entity);
            let send = |player: &Resident| {
                let mut line = advert.clone();
                line.from_id = (player.spawn.id == entity || self.in_interest(player.spawn.id, entity))
                    .then_some(entity);
                player.output.send(Role::World, ServerMessage::ChatReceive(line));
            };
            if self.stall_settings.zone_adverts {
                for player in self.residents.values().filter(|player| !player.frozen) {
                    send(player);
                }
            } else {
                send(owner);
                for id in interested {
                    if let Ok(player) = self.stall_player(id) {
                        send(player);
                    }
                }
            }
        }
        true
    }

    pub(super) fn list_stalls(&self) -> Vec<String> {
        let mut rows = Vec::new();
        for owner in &self.stalls.owners {
            let Some(player) = self.residents.get(owner) else {
                continue;
            };
            let Some(stall) = player.inventory.stall.as_ref() else {
                continue;
            };
            rows.push(format!(
                "{} {:?} places={}/{} browsers={}",
                player.character.name,
                stall.state(),
                stall.entries().count(),
                stall.listings.len(),
                stall.browsers.len()
            ));
            rows.extend(stall.entries().map(|(place, entry)| {
                format!(
                    "  {place}: item {} x{} at {} each",
                    entry.item.item, entry.count, entry.price
                )
            }));
        }
        if rows.is_empty() {
            rows.push("No stalls".into());
        }
        rows
    }
}

impl Resident {
    fn close_stall_incompatible_windows(&mut self) {
        self.close_npc_window(Some(ItemCode::Busy));
        self.close_dialogue_session(Some(DialogCloseReason::Closed));
        self.close_mall(Some(ItemCode::Busy));
    }

    fn open_stall(&self) -> bool {
        self.inventory
            .stall
            .as_ref()
            .is_some_and(|stall| stall.sign.is_some())
    }
}

fn check_alive_and_trade(player: &Resident) -> Result<(), ItemCode> {
    if !player.alive() {
        Err(ItemCode::Dead)
    } else if player.inventory.trading() {
        Err(ItemCode::Trading)
    } else {
        Ok(())
    }
}

fn carried_place(pos: &Pos) -> ItemPlace {
    ItemPlace {
        area: pos.area,
        index: pos.index,
    }
}

fn within(a: [f32; 3], b: [f32; 3], range: f64) -> bool {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        <= range * range
}

fn exact(number: u64) -> Value {
    if number <= cs_script::MAX_SAFE_INTEGER as u64 {
        Value::Int(number as i64)
    } else {
        Value::Str(number.to_string())
    }
}

fn rule_detail(value: Value) -> Option<ItemDetail> {
    let text = value.field("text")?.as_str()?.to_owned();
    let args = match value.field("args")? {
        Value::List(args) => args
            .into_iter()
            .filter_map(|arg| Some(arg.as_str()?.to_owned()))
            .collect(),
        _ => return None,
    };
    Some(ItemDetail { text, args })
}

fn compute_board(
    rules: &super::Rules,
    profile: &InventoryProfile,
    settings: &Settings,
    player: &Resident,
    style: u8,
) -> Vec<u32> {
    let Some(stall) = &player.inventory.stall else {
        return Vec::new();
    };
    let length = settings.styles.get(&style).copied().unwrap_or(4);
    let custom = rules
        .is_scripted("stall_board")
        .then(|| {
            let places = stall
                .listings
                .iter()
                .map(|listing| {
                    listing.as_ref().map_or(Value::Nil, |entry| {
                        let mut item = entry.item.clone();
                        item.count = entry.count;
                        Value::record([
                            ("inst", profile.instance_view(&item)),
                            ("count", Value::Int(entry.count.into())),
                            ("price", exact(entry.price)),
                        ])
                    })
                })
                .collect();
            rules.call_override(
                "stall_board",
                &[player.inventory_rule_view(), Value::List(places)],
            )
        })
        .flatten();
    let mut board = if let Some(Value::List(items)) = custom {
        items
            .into_iter()
            .filter_map(|item| u32::try_from(item.as_int()?).ok())
            .take(length)
            .collect()
    } else {
        stall
            .listings
            .iter()
            .take(length)
            .map(|entry| entry.as_ref().map_or(0, |entry| entry.item.item))
            .collect::<Vec<_>>()
    };
    board.resize(length, 0);
    board
}
