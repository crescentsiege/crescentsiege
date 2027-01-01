use std::sync::Arc;
use std::time::Duration;

use cs_proto as proto;
use cs_proto::{
    ChatFail, ChatFailReason, ClientMessage, CreateCharacterReason, CreateCharacterResult,
    DeleteCharacterReason, DeleteCharacterResult, DisconnectReason, EnterWorld, EntityId, GmResult, ItemCode,
    ItemResult, LogoutCountdown, LootCloseReason, LootClosed, MoveMode, NpcWindow, NpcWindowClose, Role,
    ServerMessage, ServiceResult, StateCheck, TradePhase, TradeReason, TradeState, ZoneChange,
};
use cs_storage::{
    AccountId, CharId, Character, CharacterState, EnqueueError, ReplyError, StorageHandle, ZoneId,
};
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, sleep_until, timeout_at};
use tracing::{debug, error, info, warn};

use crate::chat::RateReply;
use crate::config::SaveRetryConfig;
use crate::gm;
use crate::login::{BanEvent, SessionLease, now};
use crate::net::{HostedWorld, SessionOutput};
use crate::zone::{
    Admission, Admitted, Combat, CombatRequest, MoveReports, MovementLocks, PopulationSlot, SpeedHistory,
    TransferMovement, WorldPresence, ZoneHandle,
};

use super::{CharacterError, WorldData, stats::CharacterView};

#[derive(Clone, Copy)]
pub(crate) struct WorldContext<'a> {
    pub(crate) data: &'a WorldData,
    pub(crate) world: &'a HostedWorld,
    pub(crate) output: &'a SessionOutput,
    pub(crate) storage: &'a StorageHandle,
    pub(crate) account: AccountId,
    /// Whether the server is stopping (SRV-003).
    pub(crate) shutdown: &'a watch::Receiver<bool>,
    /// The session's login lease, once it has one: a kick or a newer login ends it (SES-006).
    pub(crate) lease: Option<&'a SessionLease>,
    /// Bans as they are made (GM-010).
    pub(crate) bans: &'a broadcast::Sender<BanEvent>,
}

impl WorldContext<'_> {
    pub(crate) fn send(&self, message: ServerMessage) -> bool {
        self.output.send(Role::World, message)
    }

    /// SRV-010A: hands a request to the zone, waiting while the zone is behind rather than ending
    /// the session for it. The wait gives up when the connection closes (false: the session
    /// ends), or with true, leaving the request, when the server begins to stop, the session's
    /// lease is asked to end (a kick, a newer login) or its account is banned: the session's
    /// own arms for those act next, at once rather than once the zone has caught up. A zone
    /// that has stopped or become unavailable closes the session, as before.
    pub(crate) async fn hand_to_zone(&self, request: impl Future<Output = bool>) -> bool {
        let mut request = std::pin::pin!(request);
        // Most requests find room at once: no watch is set up for them.
        tokio::select! {
            biased;
            queued = &mut request => return queued || self.close(DisconnectReason::Other),
            () = std::future::ready(()) => {}
        }
        let mut shutdown = self.shutdown.clone();
        let mut bans = self.bans.subscribe();
        let account = self.account;
        let banned = async move {
            loop {
                match bans.recv().await {
                    Ok(event) if event.account != account => {}
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return,
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                }
            }
        };
        let ending = async {
            match self.lease {
                Some(lease) => lease.ending().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            queued = request => queued || self.close(DisconnectReason::Other),
            () = self.output.closing() => false,
            _ = shutdown.wait_for(|stopping| *stopping) => true,
            () = ending => true,
            () = banned => true,
        }
    }

    fn close(&self, reason: DisconnectReason) -> bool {
        self.output.close(reason);
        false
    }

    fn ignore(&self, message: &ClientMessage, reason: &'static str) -> bool {
        debug!(account = %self.account, message_id = message.id(), reason, "ignored world session request");
        true
    }

    fn refuse_unavailable(&self, message: &ClientMessage, reason: &'static str) -> bool {
        let item_result = |seq| {
            ServerMessage::ItemResult(ItemResult {
                seq,
                code: ItemCode::WrongState,
                detail: None,
            })
        };
        let reply = match message {
            ClientMessage::CreateCharacter(_) => {
                ServerMessage::CreateCharacterResult(CreateCharacterResult {
                    result: CreateCharacterReason::NotAllowed,
                    summary: None,
                })
            }
            ClientMessage::DeleteCharacter(_) => {
                ServerMessage::DeleteCharacterResult(DeleteCharacterResult {
                    result: DeleteCharacterReason::NotAllowed,
                })
            }
            ClientMessage::ChatSend(_) => ServerMessage::ChatFail(ChatFail {
                reason: ChatFailReason::NoChannel,
            }),
            ClientMessage::GmCommand(_) => ServerMessage::GmResult(GmResult {
                ok: false,
                text: reason.to_owned(),
            }),
            ClientMessage::ItemMove(request) => item_result(request.seq),
            ClientMessage::ItemDestroy(request) => item_result(request.seq),
            ClientMessage::ItemUse(request) => item_result(request.seq),
            ClientMessage::ItemDrop(request) => item_result(request.seq),
            ClientMessage::MoneyMove(request) => item_result(request.seq),
            ClientMessage::LootTake(request) => item_result(request.seq),
            ClientMessage::ShopBuy(request) => item_result(request.seq),
            ClientMessage::ShopSell(request) => item_result(request.seq),
            ClientMessage::Repair(request) => item_result(request.seq),
            ClientMessage::TradeOffer(request) => item_result(request.seq),
            ClientMessage::SpendStatPoint(request) => item_result(request.seq),
            ClientMessage::LootOpen(request) => ServerMessage::LootClosed(LootClosed {
                bundle: request.bundle,
                reason: LootCloseReason::NotAllowed,
            }),
            ClientMessage::NpcMenuChoice(request) => ServerMessage::NpcWindowClose(NpcWindowClose {
                npc: request.npc,
                window: NpcWindow::Menu,
                code: Some(ItemCode::WrongState),
                detail: None,
            }),
            ClientMessage::TradeAsk(_) => ServerMessage::TradeState(TradeState {
                state: TradePhase::None,
                partner: None,
                decided_self: false,
                decided_partner: false,
                reason: Some(TradeReason::NotAllowed),
                detail: None,
            }),
            ClientMessage::ServiceRequest(request) => ServerMessage::ServiceResult(ServiceResult {
                seq: request.seq,
                service: request.service,
                action: request.action,
                code: ItemCode::WrongState,
                outcome: 0,
                result: None,
                detail: None,
            }),
            _ => {
                if let Some(request) = crate::zone::inventory::rulers::Request::from_client(message) {
                    request.refusal(proto::WkcCode::NotAllowed)
                } else {
                    return self.ignore(message, reason);
                }
            }
        };
        self.send(reply)
    }

    fn stub_m13_request(&self, message: ClientMessage, dead: bool) -> bool {
        use ClientMessage as C;
        use ServerMessage as S;

        let item = |seq, allowed_while_dead: bool| {
            S::ItemResult(ItemResult {
                seq,
                code: if dead && !allowed_while_dead {
                    ItemCode::Dead
                } else {
                    ItemCode::Unavailable
                },
                detail: None,
            })
        };
        let reply = match message {
            C::MallRequest(proto::MallRequest { seq }) | C::MallBuy(proto::MallBuy { seq, .. }) => {
                item(seq, false)
            }
            _ => return self.ignore(&message, "M13 gameplay is unavailable"),
        };
        self.send(reply)
    }

    fn stub_war_request(&self, message: ClientMessage) -> bool {
        use ClientMessage as C;
        use ServerMessage as S;
        let code = proto::WkcCode::Unavailable;

        let reply = match message {
            C::ElectionRequest(request) => S::ElectionReply(proto::ElectionReply {
                op: request.op,
                code,
                phase: None,
                starts: None,
                ends: None,
                nominees: Vec::new(),
                text: None,
            }),
            C::ImpeachRequest(request) => {
                use proto::{ImpeachReplyOp as Reply, ImpeachRequestOp as Request};
                let op = match request.op {
                    Request::Propose => Reply::Propose,
                    Request::SenateVote => Reply::SenateVote,
                    Request::PublicVote => Reply::PublicVote,
                    Request::Status => Reply::Status,
                    Request::Supporters => Reply::Supporters,
                };
                S::ImpeachReply(proto::ImpeachReply {
                    op,
                    code,
                    phase: None,
                    ends: None,
                    names: Vec::new(),
                })
            }
            C::RulerCommand(request) => S::RulerCommandResult(proto::RulerCommandResult {
                command: request.command,
                code,
            }),
            C::TreasuryRequest(request) => S::TreasuryReply(proto::TreasuryReply {
                op: request.op,
                code,
                amount: None,
                rate: None,
                text: None,
            }),
            C::MapVoteRequest(request) => {
                use proto::{MapVoteReplyOp as Reply, MapVoteRequestOp as Request};
                let op = match request.op {
                    Request::Time => Reply::Time,
                    Request::Maps => Reply::Maps,
                    Request::Vote => Reply::Vote,
                };
                S::MapVoteReply(proto::MapVoteReply {
                    npc: request.npc,
                    op,
                    code,
                    closes_in: None,
                    zones: Vec::new(),
                    voted: None,
                })
            }
            _ => return self.ignore(&message, "war request has no stub reply"),
        };
        self.send(reply)
    }

    pub(crate) async fn list(&self) -> Result<bool, CharacterError> {
        let world = self.world.config.id;
        let last_winner = self.data.simulation.wars.realm_last_winner(world);
        let list = self
            .data
            .characters
            .list(self.storage, self.account, world, last_winner)
            .await?;
        Ok(self.send(ServerMessage::CharacterList(list)))
    }
}

#[derive(Default)]
pub(crate) struct WorldSession {
    loading: Option<Loading>,
    online: Option<Online>,
    departure: DepartureState,
    chat_rate: RateReply,
    /// GM-013: when the last `rate limited` answer to a GM command went.
    gm_rate: RateReply,
    next_inventory_request: Option<Instant>,
    next_war_info: Option<Instant>,
    presence: Option<WorldPresence>,
}

struct Loading {
    character: Character,
    /// The event room of the zone being loaded (ROM-001); 0 for the ordinary zone.
    room: u16,
    view: Option<CharacterView>,
    transfer: Option<Transfer>,
    deadline: Instant,
    expired: Vec<cs_storage::InventorySlot>,
}

struct Transfer {
    entity: EntityId,
    slot: Arc<PopulationSlot>,
    movement: Arc<TransferMovement>,
    save: Option<FinalSave>,
}

struct Online {
    character: Character,
    slot: Arc<PopulationSlot>,
    reports: MoveReports,
    id: CharId,
    entity: EntityId,
    zone: ZoneHandle,
    combat: watch::Receiver<Combat>,
    last_hit: u64,
    snapshot: watch::Receiver<CharacterState>,
    save_due: Instant,
    save_backoff: Backoff,
}

#[derive(Clone, Copy)]
enum Departure {
    CharacterSelect,
    Logout,
}

#[derive(Default)]
enum DepartureState {
    #[default]
    None,
    Countdown {
        action: Departure,
        deadline: Instant,
    },
    Saving {
        action: Departure,
        retry: FinalSave,
    },
}

struct Backoff {
    delay: Duration,
    max: Duration,
}

impl Backoff {
    fn new(config: SaveRetryConfig) -> Self {
        Self {
            delay: config.initial,
            max: config.max,
        }
    }

    fn next(&mut self) -> Duration {
        let delay = self.delay;
        self.delay = self.delay.saturating_mul(2).min(self.max);
        delay
    }
}

struct FinalSave {
    deadline: Instant,
    attempt_at: Instant,
    backoff: Backoff,
}

impl FinalSave {
    fn new(config: SaveRetryConfig) -> Self {
        let now = Instant::now();
        Self {
            deadline: now + config.budget,
            attempt_at: now,
            backoff: Backoff::new(config),
        }
    }

    /// Returns true when the session can release its resident and account lease.
    async fn attempt(&mut self, id: CharId, state: CharacterState, storage: &StorageHandle) -> bool {
        if Instant::now() >= self.deadline {
            Self::log_timeout(id, &state);
            return true;
        }
        match timeout_at(self.deadline, save_state(storage, id, state.clone())).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) if retryable(&error) => {
                let delay = self.backoff.next();
                self.attempt_at = (Instant::now() + delay).min(self.deadline);
                warn!(character = %id, %error, ?delay, "retrying departure save");
                false
            }
            Ok(Err(error)) => {
                error!(character = %id, %error, "departure save failed permanently");
                true
            }
            Err(_) => {
                Self::log_timeout(id, &state);
                true
            }
        }
    }

    fn log_timeout(id: CharId, state: &CharacterState) {
        // This snapshot contains gameplay state, with no account credentials or tickets.
        error!(character = %id, last_state = ?state, "departure save budget expired");
    }
}

async fn persist_entry_expiry(
    storage: &StorageHandle,
    character: &mut cs_storage::Character,
    expired: &[cs_storage::InventorySlot],
    time: i64,
) -> Result<(), CharacterError> {
    let log = crate::inventory::expiry_log(character, expired, time);
    crate::inventory::remove_expired(&mut character.state, expired);
    storage
        .commit_character_items(
            character.id,
            cs_storage::ItemHoldings {
                slots: character.state.inventory.to_vec(),
                money: character.state.money,
                revision: character.state.item_revision,
            },
            log,
            None,
        )?
        .await?;
    character.state.item_revision += 1;
    Ok(())
}

fn retryable(error: &CharacterError) -> bool {
    match error {
        CharacterError::Enqueue(EnqueueError::QueueFull) => true,
        CharacterError::Storage(ReplyError::Storage(error)) => error.is_retryable(),
        _ => false,
    }
}

impl WorldSession {
    /// WLD-098 (Q-2008): a message from the client arrived; with `regen.check = client` every one
    /// counts, whatever its fate. Q-2171: the count goes through the zone's command queue, behind
    /// any command the message sent there, so the zone has handled the message before a
    /// regeneration tick sees it; straight to the counter when the queue can't take it.
    pub(crate) fn client_message(&self) {
        if let Some(presence) = &self.presence {
            let queued = self
                .online
                .as_ref()
                .is_some_and(|online| online.zone.client_message(&presence.session));
            if !queued {
                presence.session.client_message();
            }
        }
    }

    pub(crate) async fn dispatch(&mut self, ctx: WorldContext<'_>, message: ClientMessage) -> bool {
        // ARCH-082 (Q-2329): an ordered request is followed by its fence, so the move reports sent
        // after it wait for it, at the tick too.
        let ordered = crate::zone::moves_first(&message);
        if !self.dispatch_message(ctx, message).await {
            return false;
        }
        match &self.online {
            Some(online) if ordered => {
                ctx.hand_to_zone(online.zone.fence(online.id, online.reports.fence()))
                    .await
            }
            _ => true,
        }
    }

    async fn dispatch_message(&mut self, ctx: WorldContext<'_>, message: ClientMessage) -> bool {
        // A TownReturn received while still in_world can race an accepted transfer.
        // Let the zone return Busy in that case, before announcing the pending ZoneChange.
        if !matches!(&message, ClientMessage::TownReturn(_)) && !self.receive_transfer(&ctx) {
            return false;
        }
        match ctx.output.check_world_request(&message) {
            StateCheck::Accept => {}
            StateCheck::DropAndCount => return true,
            StateCheck::ProtocolError => return ctx.close(DisconnectReason::ProtocolError),
        }
        if matches!(self.departure, DepartureState::Saving { .. }) {
            // Character selection opens when the refreshed list has been sent.
            return ctx.refuse_unavailable(&message, "character is saving");
        }
        // WLD-032. The actor also rejects commands queued before the death.
        let dead = self
            .online
            .as_ref()
            .is_some_and(|online| online.snapshot.borrow().hp == 0);
        if dead
            && matches!(
                &message,
                ClientMessage::MoveInput(_)
                    | ClientMessage::Interact(_)
                    | ClientMessage::Emote(_)
                    | ClientMessage::Posture(_)
                    | ClientMessage::Target(_)
                    | ClientMessage::AttackStart(_)
                    | ClientMessage::AttackStop(_)
                    | ClientMessage::TargetHpRequest(_)
            )
        {
            return ctx.ignore(&message, "character_dead");
        }
        let result = match message {
            ClientMessage::CreateCharacter(message) => {
                let result = ctx
                    .data
                    .characters
                    .create(ctx.data, ctx.storage, ctx.account, ctx.world, message)
                    .await
                    .unwrap_or_else(|error| {
                        warn!(account = %ctx.account, %error, "character creation failed");
                        cs_proto::CreateCharacterResult {
                            result: cs_proto::CreateCharacterReason::NotAllowed,
                            summary: None,
                        }
                    });
                return ctx.send(ServerMessage::CreateCharacterResult(result));
            }
            ClientMessage::DeleteCharacter(message) => {
                let id = CharId(message.id);
                ctx.data
                    .characters
                    .delete(
                        ctx.storage,
                        ctx.account,
                        ctx.world,
                        ctx.data.simulation.clans(ctx.world.config.id),
                        message,
                    )
                    .await
                    .map(|result| {
                        if result == cs_proto::DeleteCharacterReason::Ok {
                            ctx.data.simulation.remove_board_posts(ctx.world.config.id, id);
                            if let Some(social) = ctx.data.simulation.social(ctx.world.config.id) {
                                social.deleted(id);
                            }
                        }
                        ctx.send(ServerMessage::DeleteCharacterResult(DeleteCharacterResult {
                            result,
                        }))
                    })
            }
            ClientMessage::SelectCharacter(message) => self.select(&ctx, CharId(message.id)).await,
            ClientMessage::ZoneReady(message) => return self.ready(&ctx, message.zone).await,
            ClientMessage::ReturnToCharacterSelect(_) => {
                return self.request_leave(&ctx, Departure::CharacterSelect).await;
            }
            ClientMessage::Logout(_) => return self.request_leave(&ctx, Departure::Logout).await,
            ClientMessage::WhisperBlock(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(
                        online
                            .zone
                            .social_request(online.id, crate::zone::social::Request::Whisper(input.blocked)),
                    )
                    .await;
            }
            ClientMessage::ChatSend(input) if let Some(online) = &self.online => {
                if let Some(presence) = &self.presence {
                    return self
                        .chat_rate
                        .send(&ctx, &presence.session, &online.zone, input)
                        .await;
                }
                if input.channel == proto::ChatChannel::Stall {
                    ctx.output.count_interaction_drop();
                    return true;
                }
                return ctx.send(ServerMessage::ChatFail(ChatFail {
                    reason: ChatFailReason::NoChannel,
                }));
            }
            ClientMessage::GmCommand(input) if let Some(online) = &self.online => {
                if let Some(presence) = &self.presence
                    && presence.session.resident_zone().is_some()
                {
                    return gm::dispatch(&ctx, &presence.session, &online.zone, &input.line).await;
                }
                return gm::absent(
                    &ctx,
                    &online.character,
                    self.presence.as_ref().map(|presence| &presence.session),
                    &input.line,
                );
            }
            ClientMessage::MoveInput(input) if let Some(online) = &self.online => {
                let moving = input.mode != MoveMode::Stop;
                if !ctx
                    .hand_to_zone(async {
                        online.reports.send(input).await;
                        true
                    })
                    .await
                {
                    return false;
                }
                return !moving || self.cancel_leave(&ctx);
            }
            ClientMessage::Posture(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(online.zone.posture(online.id, input.sitting))
                    .await;
            }
            ClientMessage::Emote(input) if let Some(online) = &self.online => {
                return ctx.hand_to_zone(online.zone.emote(online.id, input)).await;
            }
            ClientMessage::ItemDrop(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(
                        online
                            .zone
                            .ground_request(online.id, crate::zone::GroundRequest::Drop(input)),
                    )
                    .await;
            }
            ClientMessage::LootOpen(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(
                        online
                            .zone
                            .ground_request(online.id, crate::zone::GroundRequest::Open(input)),
                    )
                    .await;
            }
            ClientMessage::LootTake(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(
                        online
                            .zone
                            .ground_request(online.id, crate::zone::GroundRequest::Take(input)),
                    )
                    .await;
            }
            ClientMessage::ServiceRequest(input) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(online.zone.service_request(online.id, input))
                    .await;
            }
            message @ ClientMessage::InventoryRequest(_) if let Some(online) = &self.online => {
                let now = Instant::now();
                if self.next_inventory_request.is_some_and(|next| now < next) {
                    return ctx.ignore(&message, "inventory was requested recently");
                }
                self.next_inventory_request = Some(now + Duration::from_secs(5));
                return ctx.hand_to_zone(online.zone.request_inventory(online.id)).await;
            }
            ClientMessage::TownReturn(request)
                if let (Some(online), Some(presence)) = (&self.online, &self.presence) =>
            {
                return if online
                    .zone
                    .town_return(presence.session.clone(), request.seq)
                    .await
                {
                    self.receive_transfer(&ctx)
                } else {
                    ctx.close(DisconnectReason::Other)
                };
            }
            ClientMessage::Recommend(request) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(online.zone.recommend(online.id, request.target))
                    .await;
            }
            message @ (ClientMessage::PartyInvite(_)
            | ClientMessage::PartyAnswer(_)
            | ClientMessage::PartyLeave(_)
            | ClientMessage::PartyKick(_)
            | ClientMessage::PartyDisband(_)
            | ClientMessage::PartyPromote(_)
            | ClientMessage::PartyLoot(_)
            | ClientMessage::BoardQuery(_)
            | ClientMessage::BoardRegister(_)
            | ClientMessage::BoardRemove(_)
            | ClientMessage::BoardJoinAsk(_)
            | ClientMessage::BoardJoinAnswer(_))
                if self.online.is_some() =>
            {
                if let Some(presence) = &self.presence
                    && let Some(parties) = ctx.data.simulation.parties(ctx.world.config.id)
                {
                    parties
                        .request(
                            &ctx.data.simulation,
                            ctx.world.config.id,
                            &presence.session,
                            message,
                        )
                        .await;
                }
                return true;
            }
            ClientMessage::QuestRequest(request) if let Some(online) = &self.online => {
                return ctx
                    .hand_to_zone(online.zone.quest_request(online.id, request))
                    .await;
            }
            message
                if (0x0b00..=0x0bff).contains(&message.id())
                    || matches!(message, ClientMessage::RankingRequest(_)) =>
            {
                if let (Some(online), Some(request)) =
                    (&self.online, crate::clans::Request::from_client(&message))
                {
                    return ctx
                        .hand_to_zone(online.zone.clan_request(online.id, request))
                        .await;
                }
                return ctx.ignore(&message, "character has not entered the zone");
            }
            message if crate::zone::social::Request::is_social(&message) => {
                if matches!(message, ClientMessage::RoomSay(_))
                    && self
                        .online
                        .as_ref()
                        .is_some_and(|online| ctx.world.chat.muted(online.id))
                {
                    return ctx.send(crate::social::result(
                        cs_proto::SocialAction::RoomSay,
                        cs_proto::SocialCode::TooSoon,
                        Vec::new(),
                    ));
                }
                if let Some(online) = &self.online
                    && let Some(request) = crate::zone::social::Request::from_client(message)
                {
                    return ctx
                        .hand_to_zone(online.zone.social_request(online.id, request))
                        .await;
                }
                return true;
            }
            ClientMessage::NameChange(request) => {
                if let Some(online) = &self.online {
                    return ctx
                        .hand_to_zone(online.zone.name_change(online.id, request))
                        .await;
                }
                return true;
            }
            ClientMessage::WarInfoRequest(request) if let Some(online) = &self.online => {
                let now = ctx.data.simulation.wars.instant();
                if self.next_war_info.is_some_and(|next| now < next) {
                    return true;
                }
                self.next_war_info = Some(now + Duration::from_secs(2));
                return ctx
                    .data
                    .simulation
                    .wars
                    .info(ctx.world.config.id, online.id, request.war)
                    .into_iter()
                    .all(|message| ctx.send(message));
            }
            ClientMessage::EventJoin(request)
                if self.online.is_some()
                    && let Some(presence) = &self.presence =>
            {
                return ctx.send(ctx.data.simulation.wars.event_join(
                    ctx.world.config.id,
                    &presence.session,
                    request,
                ));
            }
            ClientMessage::RoomEventJoin(request)
                if self.online.is_some()
                    && let Some(presence) = &self.presence =>
            {
                // ROM-042: always one `RoomEventState` in reply.
                return ctx.send(crate::event_rooms::join(
                    &ctx.data.simulation,
                    ctx.world.config.id,
                    &presence.session,
                    &request,
                ));
            }
            ClientMessage::SiegeRequest(request) if let Some(online) = &self.online => {
                use crate::zone::castle_npcs::{Request, Response};
                return match online
                    .zone
                    .castle_npc_request(online.id, Request::Siege(request.clone()))
                    .await
                {
                    Ok(Response::Reply(message)) => {
                        if matches!(&*message, ServerMessage::SiegeReply(reply) if reply.op == proto::SiegeOp::SetRate && reply.code == proto::WkcCode::Ok)
                        {
                            ctx.data
                                .simulation
                                .wars
                                .castle_rates_changed(&ctx.data.simulation, request.castle)
                                .await;
                        }
                        ctx.send(*message)
                    }
                    Ok(Response::Assault { request, clan }) => {
                        let code = ctx
                            .data
                            .simulation
                            .wars
                            .assault(
                                &crate::war::Context {
                                    world: ctx.world.config.id,
                                    storage: ctx.storage,
                                    simulation: &ctx.data.simulation,
                                    maps: &ctx.data.maps,
                                },
                                request.castle,
                                clan,
                            )
                            .await
                            .unwrap_or_else(|error| {
                                warn!(%error, "assault could not open a siege");
                                proto::WkcCode::Failed
                            });
                        ctx.send(ServerMessage::SiegeReply(crate::war::siege::reply(
                            &request, code,
                        )))
                    }
                    Err(_) => ctx.send(ServerMessage::SiegeReply(crate::war::siege::reply(
                        &request,
                        proto::WkcCode::Failed,
                    ))),
                };
            }
            ClientMessage::CloakBuy(request) if let Some(online) = &self.online => {
                use crate::zone::castle_npcs::{Request, Response};
                let cloak = request.cloak;
                return match online
                    .zone
                    .castle_npc_request(online.id, Request::Cloak(request))
                    .await
                {
                    Ok(Response::Reply(message)) => ctx.send(*message),
                    _ => ctx.send(ServerMessage::CloakResult(proto::CloakResult {
                        cloak,
                        code: proto::WkcCode::Failed,
                    })),
                };
            }
            message
                if let Some(request) = crate::zone::inventory::rulers::Request::from_client(&message)
                    && let Some(online) = &self.online
                    && let Some(presence) = &self.presence =>
            {
                return super::ruler_requests::dispatch(&ctx, &presence.session, &online.zone, request).await;
            }
            message
                if self.online.is_some()
                    && (0x0d00..=0x0dff).contains(&message.id())
                    && let Some(presence) = &self.presence =>
            {
                let simulation = &ctx.data.simulation;
                let wars = &simulation.wars;
                let war = crate::war::Context {
                    world: ctx.world.config.id,
                    storage: ctx.storage,
                    simulation,
                    maps: &ctx.data.maps,
                };
                let player = &presence.session;
                let reply = match message {
                    ClientMessage::DuelChallenge(request) => {
                        wars.duel_challenge(&war, player, request.target).await
                    }
                    ClientMessage::DuelAnswer(request) => {
                        wars.duel_answer(&war, player, request.accept).await
                    }
                    ClientMessage::ArenaListRequest(request) => {
                        Some(wars.arena_page(&war, player, request).await)
                    }
                    ClientMessage::ArenaCreate(request) => wars.arena_create(&war, player, request).await,
                    ClientMessage::ArenaJoin(request) => wars.arena_join(&war, player, request).await,
                    ClientMessage::LobbyAction(request) => {
                        wars.lobby_action(&war, player, request.action).await
                    }
                    ClientMessage::LobbyChat(request) => {
                        if !ctx.world.chat.muted(player.char_id) {
                            wars.lobby_chat(war.world, player, request);
                        }
                        None
                    }
                    ClientMessage::LobbyBet(request) => wars.lobby_bet(&war, player, request).await,
                    ClientMessage::Report(request) => Some(wars.report(&war, player, request).await),
                    ClientMessage::ReportListRequest(request) => {
                        Some(wars.report_list(&war, player, request).await)
                    }
                    ClientMessage::ReportVote(request) => Some(wars.report_vote(&war, player, request).await),
                    ClientMessage::Question(request) => wars.question(&war, player, request).await,
                    other => return ctx.stub_war_request(other),
                };
                return reply.is_none_or(|message| ctx.send(message));
            }
            message if let Some(request) = crate::zone::stalls::Request::from_client(&message) => {
                if let Some(online) = &self.online {
                    return ctx
                        .hand_to_zone(online.zone.stall_request(online.id, request))
                        .await;
                }
                return ctx.close(DisconnectReason::ProtocolError);
            }
            message if let Some(request) = crate::zone::familiars::Request::from_client(&message) => {
                if let Some(online) = &self.online {
                    return ctx
                        .hand_to_zone(online.zone.companion_request(online.id, request))
                        .await;
                }
                return ctx.close(DisconnectReason::ProtocolError);
            }
            message if let Some(request) = super::board::Request::from_client(&message) => {
                let seq = request.seq();
                let code = if !ctx.data.simulation.board_settings.enabled {
                    Some(ItemCode::Unavailable)
                } else if let Some(presence) = &self.presence {
                    crate::zone::inventory::board::dispatch(
                        &ctx.data.simulation,
                        ctx.world.config.id,
                        &presence.session,
                        request,
                    )
                    .await
                } else {
                    Some(ItemCode::NotAllowed)
                };
                return code.is_none_or(|code| {
                    ctx.send(ServerMessage::ItemResult(ItemResult {
                        seq,
                        code,
                        detail: None,
                    }))
                });
            }
            message
                if self.online.is_some()
                    && matches!(
                        message,
                        ClientMessage::MallRequest(_)
                            | ClientMessage::MallBuy(_)
                            | ClientMessage::MallClose(_)
                    ) =>
            {
                let Some(online) = &self.online else { return false };
                if let Some(request) = crate::zone::mall::Request::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.mall_request(online.id, request))
                        .await;
                }
                return false;
            }
            message if matches!(message.id(), 0x0f00..=0x11ff) => {
                if let Some(online) = &self.online
                    && let Some(request) = crate::zone::item_extras::Request::from_client(&message)
                {
                    return ctx
                        .hand_to_zone(online.zone.item_extra_request(online.id, request))
                        .await;
                }
                if let Some(online) = &self.online
                    && let Some(request) = crate::zone::inventory::seals::Request::from_client(&message)
                {
                    return ctx
                        .hand_to_zone(online.zone.seal_request(online.id, request))
                        .await;
                }
                return ctx.stub_m13_request(message, dead);
            }
            message if let Some(online) = &self.online => {
                if let Some(request) = crate::zone::skills::PointAndClassRequest::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.point_and_class_request(online.id, request))
                        .await;
                }
                if let Some(request) = crate::zone::skills::Request::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.skill_request(online.id, request))
                        .await;
                }
                if let Some(request) = crate::zone::inventory::TransferRequest::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.transfer_request(online.id, request))
                        .await;
                }
                if let Some(request) = crate::zone::inventory::Request::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.item_request(online.id, request))
                        .await;
                }
                if let Some(request) = crate::zone::inventory::WindowRequest::from_client(&message) {
                    return ctx
                        .hand_to_zone(online.zone.npc_window_request(online.id, request))
                        .await;
                }
                let Some(request) = CombatRequest::from_client(&message) else {
                    return ctx.refuse_unavailable(&message, "request is not implemented");
                };
                return ctx
                    .hand_to_zone(online.zone.combat_request(online.id, request))
                    .await;
            }
            message => return ctx.refuse_unavailable(&message, "character has not entered the zone"),
        };
        result.unwrap_or_else(|error| {
            warn!(account = %ctx.account, %error, "world session operation failed");
            ctx.close(DisconnectReason::Other)
        })
    }

    async fn select(&mut self, ctx: &WorldContext<'_>, id: CharId) -> Result<bool, CharacterError> {
        let Some(account) = ctx.storage.get_account_by_id(ctx.account)?.await? else {
            return Ok(ctx.close(DisconnectReason::Other));
        };
        if account.is_banned_at(now()) {
            return Ok(ctx.close(DisconnectReason::Banned));
        }
        // SES-014: a character that is not one of the account's listed ones is refused before it
        // is marked as being selected, so that the request neither holds up its owner's own
        // selection nor is handed the character's waiting war awards (WAR-042, Q-1671). The load
        // under the entry lock below is still the authoritative read.
        if ctx
            .data
            .characters
            .listed(ctx.storage, ctx.account, ctx.world.config.id, id)
            .await?
            .is_none()
        {
            return Ok(ctx.close(DisconnectReason::Other));
        }
        let simulation = &ctx.data.simulation;
        let selection = simulation
            .begin_character_selection(ctx.world.config.id, id)
            .await;
        let mut character = {
            let entry = simulation.wars.character_entry(id);
            let _offline_payout = entry.lock().await;
            let Some(mut character) = ctx
                .data
                .characters
                .listed(ctx.storage, ctx.account, ctx.world.config.id, id)
                .await?
            else {
                return Ok(ctx.close(DisconnectReason::Other));
            };
            #[cfg(feature = "test-hooks")]
            if simulation.award_race.fails_selection(id) {
                return Ok(ctx.close(DisconnectReason::Other));
            }
            simulation
                .wars
                .normalise_month(ctx.world.config.id, &mut character.state.standing);
            character
        };
        let previous_inventory = character.state.inventory.clone();
        let previous_money = character.state.money;
        let checked_at = simulation.item_expiry_time();
        let expired = crate::inventory::expired_slots(&character.state.inventory, checked_at);
        if !expired.is_empty() {
            persist_entry_expiry(ctx.storage, &mut character, &expired, checked_at).await?;
        }
        let items = &ctx.data.simulation.inventory;
        if character.state.money > items.money_max {
            warn!(character = %id, money = character.state.money, max = items.money_max, "clamping loaded carried money");
            character.state.money = items.money_max;
        }
        let quest_changed = (!expired.is_empty() || previous_money != character.state.money)
            && !crate::zone::quest_updates_after_load(
                &ctx.data.simulation,
                &mut character.state,
                &previous_inventory,
                previous_money,
            )
            .is_empty();
        let battle_return = simulation.wars.battle_return_at_entry(&mut character);
        let duel_return = simulation.wars.duel_return_at_entry(&mut character);
        let sent_home = ctx.data.simulation.wars.place_at_entry(
            &mut character,
            account.gm_level,
            simulation.clans(ctx.world.config.id),
            &ctx.data.maps,
        );
        let detained = simulation.wars.detention_at_entry(&mut character);
        let changed = ctx
            .data
            .place(character.nation, &mut character.state, &ctx.world.zones)
            .ok_or(CharacterError::Preparation)?;
        // ROM-005: a character seated in a room that still plays, with `rejoin`, loads back into it at its team's
        // arrival; else where it is stored, its return place (the seat is settled once it is in).
        let entry_room = rejoin_room(ctx, &mut character);
        if duel_return {
            let view = ctx.data.stats.view(&character, 0).await?;
            character.state.hp = view.stats.hp_max;
            character.state.mp = view.stats.mp_max;
        }
        if changed || quest_changed || sent_home || detained || duel_return || battle_return.is_some() {
            ctx.storage
                .save_character_state(id, character.state.clone())?
                .await?;
        }
        if duel_return {
            simulation.wars.acknowledge_duel_return(ctx.world.config.id, id);
        }
        if let Some(conflict) = battle_return {
            simulation
                .wars
                .acknowledge_battle_return(ctx.storage, ctx.world.config.id, id, conflict)
                .await;
        }
        let player_entity = ctx.world.entity().ok_or(CharacterError::Preparation)?;
        let entity = player_entity.id();
        let presence = ctx.data.simulation.register_session(
            selection,
            &mut character,
            player_entity,
            account.gm_level,
            ctx.output.clone(),
        );
        let mut view = ctx.data.stats.view(&character, entity).await?;
        let clans = ctx.data.simulation.clans(ctx.world.config.id);
        if let Some(clans) = clans {
            view.state.social = Some(clans.tag(id));
            view.rule_stats.clan_ranking = clans.ranking(id);
        }
        let current_tick = ctx
            .world
            .zone(crate::zone::ZoneKey::new(character.state.zone, entry_room))
            .map_or(0, |zone| zone.tick());
        let enter = EnterWorld {
            zone: character.state.zone,
            position: character.state.position,
            heading: character.state.heading,
            self_state: view.state.clone(),
            tick: current_tick as u32,
            tick_rate: ctx.world.config.tick_rate_hz,
            time_of_day: ctx.world.clock.hours(character.state.zone),
            entity,
        };
        let social = ctx.data.simulation.social(ctx.world.config.id);
        let whisper_block = if let Some(social) = social.filter(|s| s.settings.whisper_persist) {
            matches!(
                social
                    .read(cs_storage::social::Request::WhisperPreference(id))
                    .await,
                Some(cs_storage::social::Response::WhisperPreference(true))
            )
        } else {
            false
        };
        ctx.output.set_whisper_block(whisper_block);
        if !ctx.send(ServerMessage::EnterWorld(enter))
            || !ctx
                .data
                .simulation
                .wars
                .on_enter_world(ctx.world.config.id, |message| ctx.send(message))
            || !simulation.wars.castle_owners(
                simulation,
                ctx.world.config.id,
                character.state.zone,
                |message| ctx.send(message),
            )
            || !simulation.wars.send_entry_notices(|message| ctx.send(message))
        {
            return Ok(false);
        }
        if let Some(clans) = clans {
            clans.entered(&presence.session);
        }
        if let Some(parties) = ctx.data.simulation.parties(ctx.world.config.id) {
            presence
                .session
                .set_party_vitals(super::party::Vitals::new(&character, &view.stats));
            let fallback = crate::zone::rules::player_view(
                &character,
                &view.spawn,
                &view.rule_stats,
                account.gm_level,
                "standing",
            )
            .value();
            parties.connected(&presence.session, &character, fallback);
        }
        self.presence = Some(presence);
        self.loading = Some(Loading {
            character,
            room: entry_room,
            view: Some(view),
            transfer: None,
            expired,
            deadline: Instant::now() + ctx.world.config.load_timeout,
        });
        Ok(true)
    }

    async fn ready(&mut self, ctx: &WorldContext<'_>, zone: ZoneId) -> bool {
        let Some(mut loading) = self.loading.take() else {
            debug!(account = %ctx.account, %zone, "ignored ZoneReady without a pending zone");
            return true;
        };
        if Instant::now() >= loading.deadline {
            self.loading = Some(loading);
            return ctx.close(DisconnectReason::Timeout);
        }
        if loading.character.state.zone != zone {
            debug!(
                account = %ctx.account,
                %zone,
                expected = loading.character.state.zone,
                "ignored ZoneReady for a different zone"
            );
            self.loading = Some(loading);
            return true;
        }
        let Some(target) = ctx.world.zone(crate::zone::ZoneKey::new(zone, loading.room)) else {
            self.loading = Some(loading);
            return ctx.close(DisconnectReason::Other);
        };
        // The movement clock and sequence history start fresh on admission in the new zone.
        let (slot, speed, base_speed, gm_revocations, locks, view) =
            if let Some(transfer) = &mut loading.transfer {
                if let Some(retry) = &mut transfer.save {
                    if timeout_at(
                        loading.deadline,
                        finish_save(retry, ctx.storage, loading.character.id, &loading.character.state),
                    )
                    .await
                    .is_err()
                    {
                        self.loading = Some(loading);
                        return ctx.close(DisconnectReason::Timeout);
                    }
                    transfer.save = None;
                }
                if Instant::now() >= loading.deadline {
                    return ctx.close(DisconnectReason::Timeout);
                }
                let view = if let Some(respawn) = &transfer.movement.respawn {
                    respawn.view.clone()
                } else {
                    let Ok(view) = ctx.data.stats.view(&loading.character, transfer.entity).await else {
                        return ctx.close(DisconnectReason::Other);
                    };
                    view
                };
                (
                    Some(transfer.slot.clone()),
                    transfer.movement.speed.clone(),
                    transfer.movement.base_speed,
                    transfer.movement.gm_revocations,
                    transfer.movement.locks,
                    view,
                )
            } else {
                let Some(view) = loading.view else {
                    return ctx.close(DisconnectReason::Other);
                };
                (
                    None,
                    SpeedHistory::new(1.0),
                    1.0,
                    0,
                    MovementLocks::default(),
                    view,
                )
            };
        let checked_at = ctx.data.simulation.item_expiry_time();
        let expired = crate::inventory::expired_slots(&loading.character.state.inventory, checked_at);
        let mut quest_updates = Vec::new();
        let view = if expired.is_empty() {
            view
        } else {
            let previous = loading.character.state.inventory.clone();
            let money = loading.character.state.money;
            if persist_entry_expiry(ctx.storage, &mut loading.character, &expired, checked_at)
                .await
                .is_err()
            {
                return ctx.close(DisconnectReason::Other);
            }
            loading.expired.extend(expired);
            quest_updates = crate::zone::quest_updates_after_load(
                &ctx.data.simulation,
                &mut loading.character.state,
                &previous,
                money,
            );
            if !quest_updates.is_empty() {
                let Ok(write) = ctx
                    .storage
                    .save_character_state(loading.character.id, loading.character.state.clone())
                else {
                    return ctx.close(DisconnectReason::Other);
                };
                if write.await.is_err() {
                    return ctx.close(DisconnectReason::Other);
                }
            }

            let Ok(view) = ctx.data.stats.view(&loading.character, view.spawn.id).await else {
                return ctx.close(DisconnectReason::Other);
            };
            view
        };
        let movement = loading.transfer.as_ref().map(|transfer| &transfer.movement);
        let (send, combat) = watch::channel(Combat::default());
        let Some(presence) = &self.presence else {
            return ctx.close(DisconnectReason::Other);
        };
        let snapshot = presence.session.state.clone();
        let (id, entity) = (loading.character.id, view.spawn.id);
        let first = loading.transfer.is_none();
        if first {
            ctx.output
                .init_seal_records(ctx.data.simulation.seal_records.clone());
        }
        if first && ctx.data.simulation.item_extras.fortune_enabled {
            use cs_storage::world::{WorldRequest, WorldResponse};
            let day = ctx
                .data
                .simulation
                .fortune_time()
                .div_euclid(cs_storage::SECS_PER_DAY);
            match ctx.storage.world_request(WorldRequest::FortuneCount(id, day)) {
                Ok(reply) => match reply.await {
                    Ok(WorldResponse::FortuneCount(count)) => presence.session.set_fortune_count(day, count),
                    _ => return ctx.close(DisconnectReason::Other),
                },
                Err(_) => return ctx.close(DisconnectReason::Other),
            }
        }
        let clans = ctx.data.simulation.clans(ctx.world.config.id);
        // Queue entry reads before publishing ZoneEntered so new input can be
        // dispatched immediately once the client receives the acknowledgement.
        let social_entry = if let Some(clans) = clans {
            Some(clans.social().entry(id, first).await)
        } else {
            None
        };
        if first && !ctx.send(ctx.data.simulation.wars.server_clock()) {
            return false;
        }
        let admitted = target
            .enter(Admission {
                follow_familiar: movement.and_then(|movement| movement.follow_familiar),
                familiar_loot_filter: movement.and_then(|movement| movement.familiar_loot_filter.clone()),
                last_familiar_speech: movement.and_then(|movement| movement.last_familiar_speech),
                character: loading.character.clone(),
                expired: loading.expired,
                quest_updates,
                previous_inventory: movement.map(|movement| movement.previous_inventory.clone()),
                told_durability: movement
                    .map(|movement| movement.told_durability.clone())
                    .unwrap_or_default(),
                ended_fortunes: movement
                    .map(|movement| movement.ended_fortunes.clone())
                    .unwrap_or_default(),
                item_cooldowns: movement
                    .map(|movement| movement.item_cooldowns.clone())
                    .unwrap_or_default(),
                next_trade_ask: movement.and_then(|movement| movement.next_trade_ask),
                spawn: view.spawn,
                stats: view.stats,
                rule_stats: view.rule_stats,
                move_speed_stat: ctx.data.stats.move_speed_stat(),
                base_speed,
                gm_revocations,
                session: presence.session.clone(),
                output: ctx.output.clone(),
                combat: send,
                speed,
                locks,
                slot,
                protection: movement.and_then(|movement| movement.protection),
                respawn_protection: movement
                    .and_then(|movement| movement.respawn.as_ref())
                    .map(|respawn| respawn.protection),
            })
            .await;
        let Admitted { slot, reports } = match admitted {
            Ok(admitted) => admitted,
            Err(error) => {
                warn!(%id, %zone, %error, "zone entry failed");
                return ctx.close(DisconnectReason::Other);
            }
        };
        if let (Some(clans), Some(entry)) = (clans, social_entry) {
            let social = clans.social();
            let session = &presence.session;
            if let Some(contacts) = entry.friends {
                let party = ctx
                    .data
                    .simulation
                    .parties(ctx.world.config.id)
                    .is_some_and(|parties| parties.party_id(id).is_some());
                social.entered(session, contacts, party);
            }
            if let Some(contacts) = entry.blocks {
                session.set_block_contacts(contacts.clone());
                session.send_clan(crate::zone::social::block_list(contacts));
            }
            if let Some(mailbox) = entry.mailbox {
                let view = if social.custom_capacity() {
                    target.party_rule_view(id).await
                } else {
                    None
                };
                social.notify(session, mailbox, social.capacity(view.as_ref()), false);
            }
            if first {
                clans.deliver_pending(session).await;
            }
        }
        self.departure = DepartureState::None;
        self.online = Some(Online {
            id,
            entity,
            slot,
            character: loading.character,
            reports,
            zone: target.clone(),
            combat,
            last_hit: 0,
            snapshot,
            save_backoff: Backoff::new(ctx.world.config.save_retry),
            save_due: Instant::now() + ctx.world.config.save_interval,
        });
        true
    }

    /// GM-010 (Q-1700): the account was banned; the departure that follows takes the character
    /// out of its party at once, with no disconnect grace.
    pub(crate) fn banned(&mut self) {
        if let Some(presence) = &mut self.presence {
            presence.without_grace();
        }
    }

    /// GM-013 (Q-1700): a GM command over the GM bucket is audited, and answered `rate limited`
    /// at most once a second; a session with no character in the world has no caller to name.
    pub(crate) fn gm_rate_limited(&mut self, ctx: &WorldContext<'_>, line: &str) -> bool {
        let Some(online) = &self.online else {
            return true;
        };
        let name = self.presence.as_ref().map_or_else(
            || online.character.name.clone(),
            |presence| presence.session.name(),
        );
        gm::rate_limited(ctx, online.id, &name, line, self.gm_rate.due())
    }

    /// GM-013, MSG-031 (Q-1705): a GM's `Question` over the GM bucket does not run; a request
    /// is audited and answered as a GM command over it is, sharing its once-a-second answer.
    pub(crate) fn question_rate_limited(
        &mut self,
        ctx: &WorldContext<'_>,
        request: &proto::Question,
    ) -> bool {
        let Some(online) = &self.online else {
            return true;
        };
        let name = self.presence.as_ref().map_or_else(
            || online.character.name.clone(),
            |presence| presence.session.name(),
        );
        match crate::war::question_rate_limited(online.id, &name, request) {
            Some(reply) if self.gm_rate.due() => ctx.send(reply),
            _ => true,
        }
    }

    pub(crate) fn chat_bucket_drop(&mut self, ctx: WorldContext<'_>) -> bool {
        self.online.is_none() || self.chat_rate.limited(&ctx)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let periodic = self.online.as_ref().map(|online| online.save_due);
        match self.departure {
            DepartureState::None => self
                .loading
                .as_ref()
                .map(|load| {
                    load.transfer
                        .as_ref()
                        .and_then(|t| t.save.as_ref())
                        .map_or(load.deadline, |retry| load.deadline.min(retry.attempt_at))
                })
                .or(periodic),
            DepartureState::Countdown { deadline, .. } => {
                Some(periodic.map_or(deadline, |save| save.min(deadline)))
            }
            DepartureState::Saving { ref retry, .. } => Some(retry.attempt_at),
        }
    }

    pub(crate) fn has_resident(&self) -> bool {
        self.online.is_some()
            || self.loading.as_ref().is_some_and(|load| {
                matches!(self.departure, DepartureState::Saving { .. })
                    || load
                        .transfer
                        .as_ref()
                        .is_some_and(|transfer| transfer.save.is_some())
            })
    }

    /// The resident character, if any. Read-only hook for SRV-003: a shutdown whose saves
    /// time out names the characters still saving.
    pub(crate) fn resident(&self) -> Option<CharId> {
        self.online.as_ref().map(|online| online.id)
    }

    pub(crate) fn zone_health(&self) -> Option<watch::Receiver<bool>> {
        // An ongoing departure already persists the snapshot and completes its requested reply.
        if matches!(self.departure, DepartureState::Saving { .. }) {
            return None;
        }
        self.online.as_ref().map(|online| online.zone.health())
    }

    pub(crate) async fn timer(&mut self, ctx: WorldContext<'_>) -> bool {
        let now = Instant::now();
        // A departure from `zone_loading` (Q-1684) saves while the load is still recorded; its
        // retries come before the load's own deadline, which no longer applies.
        match self.departure {
            DepartureState::Countdown { action, deadline } if deadline <= now => {
                return self.leave(&ctx, action).await;
            }
            DepartureState::Saving { .. } => return self.retry_leave(&ctx).await,
            _ => {}
        }
        if let Some(loading) = &mut self.loading {
            if loading.deadline <= now {
                info!(character = %loading.character.id, "zone load timed out");
                return ctx.close(DisconnectReason::Timeout);
            }
            if let Some(transfer) = &mut loading.transfer
                && let Some(retry) = &mut transfer.save
                && retry.attempt_at <= now
                && let Ok(true) = timeout_at(
                    loading.deadline,
                    retry.attempt(loading.character.id, loading.character.state.clone(), ctx.storage),
                )
                .await
            {
                transfer.save = None;
            }
            return true;
        }
        if let Some(online) = &mut self.online {
            let interval = match online.save(ctx.storage).await {
                Err(error) if retryable(&error) => {
                    let delay = online.save_backoff.next();
                    warn!(character = %online.id, %error, ?delay, "retrying periodic character save");
                    delay
                }
                result => {
                    if let Err(error) = result {
                        error!(character = %online.id, %error, "periodic character save failed");
                    }
                    online.save_backoff = Backoff::new(ctx.world.config.save_retry);
                    ctx.world.config.save_interval
                }
            };
            online.save_due = Instant::now() + interval;
        }
        true
    }

    pub(crate) async fn combat_event(&mut self) -> bool {
        let Some(online) = &mut self.online else {
            return std::future::pending().await;
        };
        if online.combat.changed().await.is_err() {
            return std::future::pending().await;
        }
        let hit = online.combat.borrow_and_update().hit_sequence;
        std::mem::replace(&mut online.last_hit, hit) != hit
    }

    pub(crate) fn on_hit(&mut self, ctx: WorldContext<'_>, hit: bool) -> bool {
        self.receive_transfer(&ctx) && (!hit || self.cancel_leave(&ctx))
    }

    // Actor notifications and combat use the same session wake-up. The actor publishes the
    // destination only after detaching the character, so no old-zone messages follow ZoneChange.
    fn receive_transfer(&mut self, ctx: &WorldContext<'_>) -> bool {
        #[cfg(feature = "test-hooks")]
        if ctx
            .data
            .simulation
            .hold_zone_changes
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return true;
        }
        let Some(movement) = self
            .online
            .as_ref()
            .and_then(|online| online.combat.borrow().transfer.clone())
        else {
            return true;
        };
        let Some(mut online) = self.online.take() else {
            return true;
        };
        if !self.cancel_leave(ctx) {
            self.online = Some(online);
            return false;
        }
        let from = online.character.state.zone;
        online.character.state = online.snapshot.borrow().clone();
        online.character.class = movement.class;
        if let Some(presence) = &self.presence {
            online.character.name = presence.session.name();
        }
        let state = &online.character.state;
        let sent = ctx.send(ServerMessage::ZoneChange(ZoneChange {
            zone: state.zone,
            position: state.position,
            heading: state.heading,
        })) && movement
            .placement_reply
            .as_ref()
            .is_none_or(|result| ctx.send(result.clone().message()));
        let sent = sent
            && ctx.data.simulation.wars.castle_owners(
                &ctx.data.simulation,
                ctx.world.config.id,
                state.zone,
                |message| ctx.send(message),
            )
            && ctx
                .data
                .simulation
                .wars
                .on_zone_departure(ctx.world.config.id, from, state.zone, |message| ctx.send(message));
        self.departure = DepartureState::None;
        self.loading = Some(Loading {
            room: movement.room,
            character: online.character,
            view: None,
            expired: Vec::new(),
            deadline: Instant::now() + ctx.world.config.load_timeout,
            transfer: Some(Transfer {
                entity: online.entity,
                slot: online.slot,
                movement,
                save: Some(FinalSave::new(ctx.world.config.save_retry)),
            }),
        });
        sent
    }

    async fn request_leave(&mut self, ctx: &WorldContext<'_>, action: Departure) -> bool {
        let Some(online) = &self.online else {
            // MSG-003, ZON-091 (Q-1684, Q-1686): while a zone loads, the character is released as
            // from the world. It is in no zone and leaves no combat behind (SES-015 sends no
            // countdown during `entering` or `zone_loading`), so it leaves at once. In `entering`
            // (the first zone, no transfer) the load holds no population slot or war place yet:
            // the zone admits the character only on `ZoneReady`. The final save writes the state
            // `select` prepared, so the character is saved unmoved.
            if self.loading.is_some() && matches!(self.departure, DepartureState::None) {
                return self.leave(ctx, action).await;
            }
            debug!(account = %ctx.account, "ignored departure request without a resident");
            return true;
        };
        if !matches!(self.departure, DepartureState::None) {
            debug!(character = %online.id, "ignored repeated departure request");
            return true;
        }
        if online.combat.borrow().active
            && online.snapshot.borrow().hp != 0
            && !ctx.data.combat_delay.is_zero()
        {
            self.departure = DepartureState::Countdown {
                action,
                deadline: Instant::now() + ctx.data.combat_delay,
            };
            return ctx.send(ServerMessage::LogoutCountdown(LogoutCountdown {
                seconds: u16::try_from(ctx.data.combat_delay.as_secs()).unwrap_or(u16::MAX),
            }));
        }
        self.leave(ctx, action).await
    }

    fn cancel_leave(&mut self, ctx: &WorldContext<'_>) -> bool {
        if matches!(self.departure, DepartureState::Countdown { .. }) {
            self.departure = DepartureState::None;
            return ctx.send(ServerMessage::LogoutCountdown(LogoutCountdown { seconds: 0 }));
        }
        true
    }

    async fn leave(&mut self, ctx: &WorldContext<'_>, action: Departure) -> bool {
        ctx.output.begin_world_departure();
        if let Some(online) = &self.online {
            online.zone.freeze(online.id).await;
        }
        if self
            .online
            .as_ref()
            .is_some_and(|online| online.combat.borrow().transfer.is_some())
        {
            return self.receive_transfer(ctx);
        }
        if let Some(presence) = &mut self.presence {
            presence.departing();
        }
        // A character still loading a zone has no resident to remove: the old zone detached it
        // and the new one has not admitted it. The departure's save writes the state the
        // transfer's pending save would have written, and replaces it.
        if let Some(transfer) = self
            .loading
            .as_mut()
            .and_then(|loading| loading.transfer.as_mut())
        {
            transfer.save = None;
        }
        self.departure = DepartureState::Saving {
            action,
            retry: FinalSave::new(ctx.world.config.save_retry),
        };
        self.retry_leave(ctx).await
    }

    /// The departing character and the state its final save writes: the resident's live
    /// snapshot, or, while a zone loads, the state the character is to enter it with (Q-1684): the
    /// transfer's destination in `zone_loading`, or where it was in `entering` (Q-1686).
    fn departing_state(&self) -> Option<(CharId, CharacterState)> {
        match (&self.online, &self.loading) {
            (Some(online), _) => Some((online.id, online.state())),
            (None, Some(loading)) => Some((loading.character.id, loading.character.state.clone())),
            (None, None) => None,
        }
    }

    async fn retry_leave(&mut self, ctx: &WorldContext<'_>) -> bool {
        let (Some((id, state)), DepartureState::Saving { action, retry }) =
            (self.departing_state(), &mut self.departure)
        else {
            error!("departure save has no resident");
            return ctx.close(DisconnectReason::Other);
        };
        if !retry.attempt(id, state, ctx.storage).await {
            return true;
        }
        let action = *action;
        if let Some(online) = self.online.take() {
            online.remove().await;
        }
        // Dropping the load releases what the transfer held: the destination's population slot
        // and any war place.
        self.loading = None;
        self.presence.take();
        self.departure = DepartureState::None;
        match action {
            Departure::CharacterSelect => ctx.list().await.unwrap_or_else(|error| {
                warn!(account = %ctx.account, %error, "could not refresh the character list");
                ctx.close(DisconnectReason::Other)
            }),
            Departure::Logout => {
                ctx.output.close_after_flush(DisconnectReason::Other);
                false
            }
        }
    }

    /// Retain the lease through the final save after a transport or zone failure.
    pub(crate) async fn finish(&mut self, storage: &StorageHandle, config: SaveRetryConfig) {
        let mut presence = self.presence.take();
        if let Some(presence) = &mut presence {
            presence.departing();
        }
        if let Some(online) = self.online.take() {
            online.zone.freeze(online.id).await;
            let mut retry = match std::mem::take(&mut self.departure) {
                DepartureState::Saving { retry, .. } => retry,
                _ => FinalSave::new(config),
            };
            finish_save(&mut retry, storage, online.id, &online.state()).await;
            if online.combat.borrow().transfer.is_none() {
                online.remove().await;
            }
        } else if let Some(loading) = self.loading.take() {
            // A departure from `zone_loading` (Q-1684) has replaced the transfer's own save.
            let retry = match std::mem::take(&mut self.departure) {
                DepartureState::Saving { retry, .. } => Some(retry),
                _ => loading.transfer.and_then(|transfer| transfer.save),
            };
            if let Some(mut retry) = retry {
                finish_save(
                    &mut retry,
                    storage,
                    loading.character.id,
                    &loading.character.state,
                )
                .await;
            }
        }
    }
}

impl Online {
    fn state(&self) -> CharacterState {
        self.snapshot.borrow().clone()
    }

    async fn save(&self, storage: &StorageHandle) -> Result<(), CharacterError> {
        save_state(storage, self.id, self.state()).await
    }

    async fn remove(&self) {
        if let Err(error) = self.zone.remove(self.id).await {
            error!(character = %self.id, %error, "could not remove departing resident from zone");
        }
    }
}

async fn save_state(
    storage: &StorageHandle,
    id: CharId,
    state: CharacterState,
) -> Result<(), CharacterError> {
    storage.save_character_state(id, state)?.await?;
    Ok(())
}

async fn finish_save(retry: &mut FinalSave, storage: &StorageHandle, id: CharId, state: &CharacterState) {
    loop {
        sleep_until(retry.attempt_at).await;
        if retry.attempt(id, state.clone(), storage).await {
            break;
        }
    }
}

/// ROM-005: the room a loading character goes back into, with its state moved to its team's arrival there; 0 when it
/// has no seat, its room is not ready or its event has no `rejoin`.
fn rejoin_room(ctx: &WorldContext<'_>, character: &mut Character) -> u16 {
    let Some(rooms) = ctx.data.simulation.rooms(ctx.world.config.id) else {
        return 0;
    };
    let Some(mut seat) = rooms.seat(character.id) else {
        return 0;
    };
    if !seat.rejoin || rooms.handle(seat.key).is_none() {
        return 0;
    }
    let Some((position, heading)) = ctx
        .data
        .maps
        .get(&seat.key.zone)
        .and_then(|map| crate::zone::room_arrival(map, seat.nation))
    else {
        return 0;
    };
    character.state.zone = seat.key.zone;
    character.state.position = position;
    character.state.heading = heading;
    seat.arriving = true;
    rooms.set_seat(character.id, seat);
    seat.key.room
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_backoff_doubles_and_caps_without_changing_the_budget() {
        let config = SaveRetryConfig {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(30),
            budget: Duration::from_secs(60),
        };
        let mut retry = FinalSave::new(config);
        assert_eq!(retry.deadline - retry.attempt_at, config.budget);
        let delays: Vec<_> = (0..8).map(|_| retry.backoff.next().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30, 30]);
        let mut custom = Backoff::new(SaveRetryConfig {
            initial: Duration::from_millis(20),
            max: Duration::from_millis(30),
            ..config
        });
        assert_eq!(custom.next(), Duration::from_millis(20));
        assert_eq!(custom.next(), Duration::from_millis(30));
    }
}
