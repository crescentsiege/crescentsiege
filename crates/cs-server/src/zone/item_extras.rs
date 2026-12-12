pub(crate) mod records;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_formats::table::{RowRef, Value as Cell};
use cs_profile::Profile;
use cs_proto::{
    ClientMessage, EntityId, FeatureOpen, FeatureWindow, FormChoiceClose, FormChoiceCloseReason,
    FormChoiceOpen, FormChoose, FortuneAccept, FortuneCard, FortuneClose, FortuneCloseReason, FortuneDraw,
    FortuneOpen, ItemCode, ItemDetail, Role, ServerMessage,
};
use cs_script::{Rng, Value};
use cs_storage::{
    SECS_PER_DAY, StorageReply,
    world::{WorldRequest, WorldResponse},
};
use tokio::{sync::oneshot, time::Instant};

use super::{Resident, Zone, ZoneSession, npc::combat, rules::item_rule_code, skills::row_view};

#[derive(Debug)]
pub(crate) struct Settings {
    form_timeout: Duration,
    pub(crate) fortune_enabled: bool,
    fortune_cards: u8,
    fortune_per_day: u8,
    fortune_timeout: Duration,
    fortune_cast_on_end: bool,
    pub(super) showcase_delay: f32,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let duration = |key, default| Duration::from_secs_f64(profile.float(key).unwrap_or(default));
        let byte = |key, default| {
            profile
                .int(key)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(default)
        };
        Self {
            form_timeout: duration("form_choice.timeout", 300.0),
            fortune_enabled: profile.bool("fortune.enabled").unwrap_or_default(),
            fortune_cards: byte("fortune.cards", 14),
            fortune_per_day: byte("fortune.per_day", 1),
            fortune_timeout: duration("fortune.timeout", 600.0),
            fortune_cast_on_end: profile.bool("fortune.cast_on_end").unwrap_or(true),
            showcase_delay: profile.float("showcase.delay").unwrap_or_default() as f32,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Request {
    Choose(FormChoose),
    FormClose(FormChoiceClose),
    Draw(FortuneDraw),
    Accept(FortuneAccept),
    FortuneClose(FortuneClose),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::FormChoose(input) => Self::Choose(input.clone()),
            ClientMessage::FormChoiceClose(input) => Self::FormClose(input.clone()),
            ClientMessage::FortuneDraw(input) => Self::Draw(input.clone()),
            ClientMessage::FortuneAccept(input) => Self::Accept(input.clone()),
            ClientMessage::FortuneClose(input) => Self::FortuneClose(input.clone()),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
struct FormRow {
    id: u32,
    group: u16,
    skill: u32,
    item: Option<u32>,
}

pub(super) struct FormChoice {
    token: u32,
    closes: Instant,
    rows: Vec<FormRow>,
}

pub(super) struct Fortune {
    token: u32,
    pub(super) npc: Option<EntityId>,
    closes: Instant,
    cards: u8,
    drawn: Option<u16>,
}

pub(super) struct PendingFortune {
    player: ZoneSession,
    token: u32,
    seq: u16,
    day: i64,
    fortune: u16,
    reply: StorageReply<WorldResponse>,
    done: oneshot::Sender<()>,
    dead: bool,
}

pub(super) type Refusal = (ItemCode, Option<ItemDetail>);

pub(super) fn refusal(code: ItemCode, text: &str) -> Refusal {
    (
        code,
        Some(ItemDetail {
            text: text.to_owned(),
            args: Vec::new(),
        }),
    )
}

pub(super) fn script_refusal(output: &Value) -> Result<(), Refusal> {
    let code = item_rule_code(output.field("code").as_ref());
    if code == ItemCode::Ok {
        return Ok(());
    }
    let detail = output.field("detail").and_then(|detail| {
        let text = detail.field("text")?.as_str()?.to_owned();
        let args = match detail.field("args") {
            Some(Value::List(values)) => values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        Some(ItemDetail { text, args })
    });
    Err((code, detail))
}

pub(super) fn uint(row: RowRef<'_>, column: &str) -> Option<u32> {
    match row.get(column)? {
        Cell::UInt(n) => u32::try_from(n).ok(),
        _ => None,
    }
}

impl Resident {
    fn end_form_choice(&mut self, reason: Option<FormChoiceCloseReason>) {
        if let Some(form) = self.form_choice.take()
            && let Some(reason) = reason
        {
            self.output.send(
                Role::World,
                ServerMessage::FormChoiceClose(FormChoiceClose {
                    token: form.token,
                    reason,
                }),
            );
        }
    }

    pub(in crate::zone) fn end_fortune(&mut self, reason: Option<FortuneCloseReason>) {
        if let Some(fortune) = self.fortune.take() {
            if let Some(reason) = reason {
                self.output.send(
                    Role::World,
                    ServerMessage::FortuneClose(FortuneClose {
                        token: fortune.token,
                        reason,
                    }),
                );
            }
            if let Some(drawn) = fortune.drawn {
                self.ended_fortunes.push(drawn);
            }
        }
    }

    pub(super) fn close_item_extras_silently(&mut self) {
        self.end_form_choice(None);
        self.end_fortune(None);
    }

    pub(in crate::zone) fn end_item_extras_on_death(&mut self) {
        self.end_form_choice(Some(FormChoiceCloseReason::Dead));
        self.end_fortune(Some(FortuneCloseReason::Dead));
        for fortune in self.ended_fortunes.drain(..) {
            tracing::debug!(character = %self.character.id, fortune, "unaccepted fortune effect lost");
        }
    }
}

impl Zone {
    pub(super) fn seal_locations(&self, serials: &BTreeSet<u64>) -> BTreeMap<u64, String> {
        let mut locations = self
            .ground
            .seal_locations(serials)
            .map(|(serial, bundle)| (serial, format!("ground:{}/{bundle}", self.map.server.id)))
            .collect::<BTreeMap<_, _>>();
        for player in self.residents.values() {
            for slot in &*player.character.state.inventory {
                if serials.contains(&slot.item.serial) {
                    locations.insert(
                        slot.item.serial,
                        format!(
                            "inventory:{}/{}/{}",
                            player.character.id, slot.place.area, slot.place.index
                        ),
                    );
                }
            }
        }
        locations
    }

    pub(super) fn feature_open(
        &self,
        entity: EntityId,
        npc: Option<EntityId>,
        window: FeatureWindow,
        arg: u32,
    ) {
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(
                Role::World,
                ServerMessage::FeatureOpen(FeatureOpen {
                    window,
                    npc,
                    arg: u8::try_from(arg).unwrap_or_default(),
                }),
            );
        }
    }

    pub(super) fn open_form_choice(&mut self, entity: EntityId, skill: u32, list: u16) {
        let Some(character) = combat::view(self, entity).map(|view| view.value()) else {
            return;
        };
        let mut rows = Vec::new();
        for row in self
            .simulation
            .data
            .form_choices
            .iter()
            .flat_map(|table| table.rows())
        {
            if uint(row, "list") != Some(u32::from(list)) {
                continue;
            }
            let Some((id, skill)) = uint(row, "id").zip(uint(row, "skill")) else {
                continue;
            };
            let allowed = self
                .rules
                .call_override("form_choice_allowed", &[character.clone(), row_view(row)])
                .and_then(|result| result.as_bool())
                .unwrap_or(true);
            if !allowed {
                continue;
            }
            if rows.len() == 256 {
                tracing::warn!(entity, list, "form choice list exceeded 256 offered rows");
                break;
            }
            rows.push(FormRow {
                id,
                skill,
                group: uint(row, "group")
                    .and_then(|n| u16::try_from(n).ok())
                    .unwrap_or_default(),
                item: uint(row, "cast_item"),
            });
        }
        if let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) {
            player.end_form_choice(Some(FormChoiceCloseReason::Replaced));
            let Some(token) = player.output.next_interaction_token() else {
                return;
            };
            player.output.send(
                Role::World,
                ServerMessage::FormChoiceOpen(FormChoiceOpen {
                    token,
                    list,
                    skill,
                    rows: rows.iter().map(|row| row.id).collect(),
                }),
            );
            player.form_choice = Some(FormChoice {
                token,
                closes: self.tick_at + self.simulation.item_extras.form_timeout,
                rows,
            });
        }
    }

    async fn choose_form(&mut self, entity: EntityId, request: FormChoose) -> Result<(), Refusal> {
        let player = self.residents.get_mut(&entity).ok_or((ItemCode::Stale, None))?;
        if !player.alive() {
            return Err((ItemCode::Dead, None));
        }
        let form = player
            .form_choice
            .as_ref()
            .filter(|form| form.token == request.token)
            .ok_or((ItemCode::Stale, None))?;
        let row = form
            .rows
            .iter()
            .find(|row| row.id == request.row)
            .copied()
            .ok_or((ItemCode::NotAllowed, None))?;
        if player.spawn.form.is_some_and(|form| form != 0) {
            return Err(refusal(ItemCode::WrongState, "items.form.in_form"));
        }
        if player.character.state.level < row.group {
            return Err(refusal(ItemCode::Requirements, "items.form.too_low"));
        }
        let form = player.form_choice.take();
        if self.cast_form_choice(entity, row.skill, row.item).await {
            return Ok(());
        }
        if let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) {
            player.form_choice = form;
        }
        Err((ItemCode::Failed, None))
    }

    fn fortune_allowed(&self, entity: EntityId, time: i64) -> Result<u8, Refusal> {
        let player = self.residents.get(&entity).ok_or((ItemCode::Stale, None))?;
        if let Some(character) = combat::view(self, entity)
            && let Some(output) = self.rules.call_override("fortune_allowed", &[character.value()])
        {
            return script_refusal(&output).map(|()| 0);
        }
        let limit = self.simulation.item_extras.fortune_per_day;
        if limit > 0 && player.session.fortune_count(time.div_euclid(SECS_PER_DAY)) >= u32::from(limit) {
            return Err(refusal(ItemCode::NotAllowed, "items.fortune.used"));
        }
        Ok(limit)
    }

    pub(super) fn check_fortune_open(&self, entity: EntityId) -> Result<(), Refusal> {
        if !self.simulation.item_extras.fortune_enabled {
            return Err((ItemCode::Unavailable, None));
        }
        let player = self.residents.get(&entity).ok_or((ItemCode::Stale, None))?;
        if !player.alive() {
            return Err((ItemCode::Dead, None));
        }
        if player.inventory.trading() {
            return Err((ItemCode::Trading, None));
        }
        self.fortune_allowed(entity, self.simulation.fortune_time())
            .map(|_| ())
    }

    pub(super) fn open_fortune(&mut self, entity: EntityId, npc: Option<EntityId>) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.end_fortune(Some(FortuneCloseReason::Replaced));
            if npc.is_some() {
                player.clear_npc_window();
                player.close_dialogue_session(Some(cs_proto::DialogCloseReason::Closed));
            }
            let Some(token) = player.output.next_interaction_token() else {
                return;
            };
            let cards = self.simulation.item_extras.fortune_cards;
            player.fortune = Some(Fortune {
                token,
                npc,
                cards,
                drawn: None,
                closes: self.tick_at + self.simulation.item_extras.fortune_timeout,
            });
            player.output.send(
                Role::World,
                ServerMessage::FortuneOpen(FortuneOpen { npc, token, cards }),
            );
        }
    }

    fn fortune_skill(&self, id: u16) -> Option<u32> {
        let row = self
            .simulation
            .data
            .fortune_weights
            .as_ref()?
            .get(u32::from(id))?;
        uint(row, "skill")
    }

    fn draw_fortune(&self, entity: EntityId, pick: u8) -> Option<u16> {
        let rng = &self.fortune_rng;
        if let Some(character) = combat::view(self, entity)
            && let Some(output) = self.rules.call_override(
                "fortune_draw",
                &[
                    character.value(),
                    Value::Int(i64::from(pick)),
                    Value::Rng(rng.clone()),
                ],
            )
        {
            let chosen = output.as_int().and_then(|id| u16::try_from(id).ok())?;
            self.simulation.data.fortunes.as_ref()?.get(u32::from(chosen))?;
            return Some(chosen);
        }
        let weights = self.simulation.data.fortune_weights.as_ref()?;
        weighted_fortune(rng, || {
            weights
                .rows()
                .filter_map(|row| Some((u16::try_from(uint(row, "fortune")?).ok()?, uint(row, "weight")?)))
        })
    }

    fn start_fortune_draw(
        &mut self,
        entity: EntityId,
        request: &FortuneDraw,
    ) -> Result<(i64, u16, StorageReply<WorldResponse>), Refusal> {
        let player = self.residents.get(&entity).ok_or((ItemCode::Stale, None))?;
        if !player.alive() {
            return Err((ItemCode::Dead, None));
        }
        let fortune = player
            .fortune
            .as_ref()
            .filter(|f| f.token == request.token)
            .ok_or((ItemCode::Stale, None))?;
        if request.pick >= fortune.cards {
            return Err((ItemCode::NotAllowed, None));
        }
        if fortune.drawn.is_some()
            || self
                .pending_fortunes
                .iter()
                .any(|pending| pending.player.char_id == player.character.id)
        {
            return Err((ItemCode::WrongState, None));
        }
        let time = self.simulation.fortune_time();
        let limit = self.fortune_allowed(entity, time)?;
        let fortune = self
            .draw_fortune(entity, request.pick)
            .ok_or((ItemCode::Unavailable, None))?;
        let reply = self
            .simulation
            .storage
            .world_request(WorldRequest::RecordFortune {
                character: player.character.id,
                time,
                fortune,
                limit,
            })
            .map_err(|_| (ItemCode::Busy, None))?;
        Ok((time.div_euclid(SECS_PER_DAY), fortune, reply))
    }

    async fn accept_fortune(&mut self, entity: EntityId, request: FortuneAccept) -> Result<(), Refusal> {
        let player = self.residents.get_mut(&entity).ok_or((ItemCode::Stale, None))?;
        if !player.alive() {
            return Err((ItemCode::Dead, None));
        }
        let fortune = player
            .fortune
            .as_ref()
            .filter(|f| f.token == request.token)
            .ok_or((ItemCode::Stale, None))?;
        let fortune = fortune.drawn.ok_or((ItemCode::WrongState, None))?;
        player.fortune = None;
        if let Some(skill) = self.fortune_skill(fortune) {
            self.cast_fortune(entity, skill).await;
        }
        Ok(())
    }

    pub(super) async fn item_extra_request(
        &mut self,
        entity: EntityId,
        request: Request,
        done: oneshot::Sender<()>,
    ) {
        let (seq, result) = match request {
            Request::Choose(request) => (request.seq, self.choose_form(entity, request).await),
            Request::Accept(request) => (request.seq, self.accept_fortune(entity, request).await),
            Request::Draw(request) => match self.start_fortune_draw(entity, &request) {
                Ok((day, fortune, reply)) => {
                    if let Some(player) = self.residents.get(&entity) {
                        self.pending_fortunes.push(PendingFortune {
                            player: player.session.clone(),
                            token: request.token,
                            seq: request.seq,
                            day,
                            fortune,
                            reply,
                            done,
                            dead: false,
                        });
                    }
                    return;
                }
                Err(refusal) => (request.seq, Err(refusal)),
            },
            Request::FormClose(request) => {
                if let Some(player) = self.residents.get_mut(&entity)
                    && player
                        .form_choice
                        .as_ref()
                        .is_some_and(|form| form.token == request.token)
                {
                    player.end_form_choice(None);
                }
                let _ = done.send(());
                return;
            }
            Request::FortuneClose(request) => {
                if let Some(player) = self.residents.get_mut(&entity)
                    && player
                        .fortune
                        .as_ref()
                        .is_some_and(|fortune| fortune.token == request.token)
                {
                    player.end_fortune(None);
                }
                self.cast_ended_fortunes(entity).await;
                let _ = done.send(());
                return;
            }
        };
        let (code, detail) = result.err().unwrap_or((ItemCode::Ok, None));
        self.send_item_result(entity, seq, code, detail);
        let _ = done.send(());
    }

    pub(super) fn finish_fortune_draws(&mut self) {
        let mut pending = std::mem::take(&mut self.pending_fortunes);
        for mut draw in pending.drain(..) {
            let result = match draw.reply.try_recv() {
                Ok(None) => {
                    self.pending_fortunes.push(draw);
                    continue;
                }
                Ok(Some(WorldResponse::FortuneCount(count))) => {
                    draw.player.set_fortune_count(draw.day, count);
                    Ok(())
                }
                Ok(Some(WorldResponse::FortuneLimit)) => {
                    Err(refusal(ItemCode::NotAllowed, "items.fortune.used"))
                }
                _ => Err((ItemCode::Other, None)),
            };
            let entity = draw.player.entity;
            let result = result.and_then(|()| {
                let Some(player) = self
                    .residents
                    .get_mut(&entity)
                    .filter(|p| p.character.id == draw.player.char_id)
                else {
                    let mut live = draw.player.live();
                    if !draw.dead && live.is_loading() {
                        live.transfer_fortunes.push(draw.fortune);
                    } else {
                        tracing::debug!(entity, fortune = draw.fortune, "unaccepted fortune effect lost");
                    }
                    return Err((ItemCode::Stale, None));
                };
                let Some(fortune) = player.fortune.as_mut().filter(|f| f.token == draw.token) else {
                    if draw.dead {
                        tracing::debug!(entity, fortune = draw.fortune, "unaccepted fortune effect lost");
                    } else {
                        player.ended_fortunes.push(draw.fortune);
                    }
                    return Err((ItemCode::Stale, None));
                };
                fortune.drawn = Some(draw.fortune);
                player.output.send(
                    Role::World,
                    ServerMessage::FortuneCard(FortuneCard {
                        token: draw.token,
                        fortune: draw.fortune,
                    }),
                );
                Ok(())
            });
            let (code, detail) = result.err().unwrap_or((ItemCode::Ok, None));
            draw.player.output.send(
                Role::World,
                ServerMessage::ItemResult(cs_proto::ItemResult {
                    seq: draw.seq,
                    code,
                    detail,
                }),
            );
            let _ = draw.done.send(());
        }
    }

    async fn cast_ended_fortunes(&mut self, entity: EntityId) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let draws = std::mem::take(&mut player.ended_fortunes);
        for id in draws {
            if self.simulation.item_extras.fortune_cast_on_end
                && self.residents.get(&entity).is_some_and(|player| player.alive())
            {
                if let Some(skill) = self.fortune_skill(id) {
                    self.cast_fortune(entity, skill).await;
                }
            } else {
                tracing::debug!(entity, fortune = id, "unaccepted fortune effect lost");
            }
        }
    }

    pub(in crate::zone) fn mark_pending_fortune_dead(&mut self, entity: EntityId) {
        for draw in &mut self.pending_fortunes {
            if draw.player.entity == entity {
                draw.dead = true;
            }
        }
    }

    pub(super) async fn end_item_extras_silently(&mut self, entity: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.close_item_extras_silently();
        }
        self.cast_ended_fortunes(entity).await;
    }

    pub(super) async fn tick_item_extras(&mut self, check_range: bool) {
        let mut close = Vec::new();
        for (&entity, player) in &self.residents {
            let mut reason = None;
            if let Some(fortune) = &player.fortune {
                reason = if !player.alive() {
                    Some(FortuneCloseReason::Dead)
                } else if fortune.closes <= self.tick_at {
                    Some(FortuneCloseReason::Timeout)
                } else if check_range && fortune.npc.is_some_and(|npc| !self.npc_in_range(player, npc)) {
                    Some(FortuneCloseReason::TooFar)
                } else {
                    None
                };
            }
            let timed_out = player
                .form_choice
                .as_ref()
                .is_some_and(|form| form.closes <= self.tick_at);
            if timed_out || reason.is_some() || !player.ended_fortunes.is_empty() {
                close.push((entity, timed_out, reason));
            }
        }
        for (entity, timed_out, reason) in close {
            if let Some(player) = self.residents.get_mut(&entity) {
                if timed_out {
                    player.end_form_choice(Some(FormChoiceCloseReason::Timeout));
                }
                if reason.is_some() {
                    player.end_fortune(reason);
                }
            }
            self.cast_ended_fortunes(entity).await;
        }
    }
}

fn weighted_fortune<I: Iterator<Item = (u16, u32)>>(rng: &Rng, weights: impl Fn() -> I) -> Option<u16> {
    let total: i64 = weights().map(|(_, weight)| i64::from(weight)).sum();
    let mut roll = rng.int_in(1, total)?;
    weights().find_map(|(id, weight)| {
        roll -= i64::from(weight);
        (roll <= 0).then_some(id)
    })
}

pub(super) fn gain_source(reason: cs_proto::InventoryReason) -> Option<&'static str> {
    use cs_proto::InventoryReason as R;
    Some(match reason {
        R::PickUp => "pick_up",
        R::Buy => "buy",
        R::Trade => "trade",
        R::Mail => "mail",
        R::Quest => "quest",
        R::Script => "script",
        R::Service => "service",
        R::Gm => "gm",
        R::Mall => "mall",
        R::Stall => "stall",
        R::War => "war",
        R::Seal => "seal",
        _ => return None,
    })
}

impl Zone {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn showcase_effects(
        &self,
        entity: EntityId,
        item: u32,
        durability: Option<u32>,
        delay: Option<f32>,
        text: Option<ItemDetail>,
        showcase: bool,
        announce: Option<&toml::Table>,
    ) -> Vec<super::events::Effect> {
        use super::events::{Audience, Effect};
        let mut effects = Vec::with_capacity(2);
        if showcase {
            effects.push(Effect::Message(
                Audience::SelfOnly,
                ServerMessage::ItemShowcase(cs_proto::ItemShowcase {
                    item,
                    durability,
                    text,
                    delay: delay.unwrap_or(self.simulation.item_extras.showcase_delay),
                }),
            ));
        }
        if let Some(announce) = announce
            && let Some(player) = self.residents.get(&entity)
        {
            let lookup = |key| announce.get(key).and_then(toml::Value::as_str);
            let audience = match lookup("to") {
                Some("world") => Audience::World,
                Some("nation") => Audience::Nation,
                Some("zone") => Audience::Zone,
                Some("party") => Audience::Party,
                _ => Audience::SelfOnly,
            };
            let item_name = match self
                .simulation
                .inventory
                .catalog
                .resolve(item)
                .and_then(|item| item.get("name"))
            {
                Some(cs_world::items::ItemValue::Text(name)) => crate::notice_args::string_id_arg(name),
                _ => item.to_string(),
            };
            if item_name.len() > 64 {
                return effects;
            }
            effects.push(Effect::Message(
                audience,
                ServerMessage::Notice(cs_proto::Notice {
                    kind: lookup("kind").unwrap_or_default().to_owned(),
                    text: lookup("text").map(str::to_owned),
                    args: vec![crate::notice_args::plain_arg(&player.character.name), item_name],
                    literal: None,
                    from: None,
                }),
            ));
        }
        effects
    }

    pub(super) fn flush_item_gains(&mut self) {
        if !self.rules.is_scripted("item_gained") {
            return;
        }
        let mut gains = Vec::new();
        for (&entity, player) in &mut self.residents {
            gains.extend(
                std::mem::take(&mut player.item_gains)
                    .into_iter()
                    .map(|gain| (entity, gain)),
            );
        }
        for (entity, (instance, source)) in gains {
            if let Some(character) = combat::view(self, entity)
                && let Some(view) = self.simulation.inventory.catalog.resolve(instance.item)
                && let Some(output) = self.rules.call_override(
                    "item_gained",
                    &[
                        character.value(),
                        self.simulation.inventory.item_view(view, &instance),
                        Value::Enum(source.to_owned()),
                    ],
                )
            {
                let showcase = output
                    .field("showcase")
                    .and_then(|value| value.as_bool())
                    .unwrap_or_default();
                let announcement = output.field("announce").and_then(|value| {
                    let mut fields = toml::Table::new();
                    for key in ["kind", "text", "to"] {
                        let value = value.field(key)?.as_str()?.to_owned();
                        fields.insert(key.to_owned(), toml::Value::String(value));
                    }
                    Some(fields)
                });
                let effects = self.showcase_effects(
                    entity,
                    instance.item,
                    Some(instance.durability),
                    None,
                    None,
                    showcase,
                    announcement.as_ref(),
                );
                self.publish_event_effects(entity, effects);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_ixs_03_weighted_fortune_draws_match_weights_in_one_hundred_thousand_draws() {
        let rng = Rng::seeded(1234);
        let mut counts = [0_u32; 3];
        for _ in 0..100_000 {
            let draw = weighted_fortune(&rng, || [(0, 0), (1, 3), (2, 7)].into_iter()).unwrap();
            counts[usize::from(draw)] += 1;
        }
        assert_eq!(counts[0], 0);
        assert!((29_000..=31_000).contains(&counts[1]), "{counts:?}");
        assert!((69_000..=71_000).contains(&counts[2]), "{counts:?}");
        assert_eq!(weighted_fortune(&rng, || [(0, 0)].into_iter()), None);
    }

    /// IXS-022: `source` is the string value of the gain's `InventoryUpdate` reason; other reasons
    /// (moves, uses, a companion's places) are not gains.
    #[test]
    fn ixs_022_each_gain_reason_names_its_source() {
        use cs_proto::InventoryReason as R;
        for (reason, source) in [
            (R::PickUp, "pick_up"),
            (R::Buy, "buy"),
            (R::Trade, "trade"),
            (R::Mail, "mail"),
            (R::Quest, "quest"),
            (R::Script, "script"),
            (R::Service, "service"),
            (R::Gm, "gm"),
            (R::Mall, "mall"),
            (R::Stall, "stall"),
            (R::War, "war"),
            (R::Seal, "seal"),
        ] {
            assert_eq!(gain_source(reason), Some(source), "{reason:?}");
        }
        assert_eq!(gain_source(R::Use), None);
    }
}
