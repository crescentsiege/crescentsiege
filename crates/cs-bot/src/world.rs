use cs_proto::{
    AttackResult, AttackStart, AttackStop, CharId, CharacterList, ClientMessage, CreateCharacter,
    CreateCharacterResult, Death, DeleteCharacter, DeleteCharacterResult, DisconnectReason, EnterWorld,
    EntityDespawn, EntityId, EntityKind, EntityMove, EntitySpawn, Logout, LogoutCountdown, MoveCorrection,
    MoveInput, Respawn, RespawnRequest, ReturnToCharacterSelect, SelectCharacter, SelfStats, ServerMessage,
    Target, TargetHp, TargetHpRequest, Teleport, Ticket, TimeOfDay, ZoneChange, ZoneEntered, ZoneId,
    ZoneReady,
};

use crate::{Bot, BotError};

/// Events delivered to the loading client before zone admission finishes.
#[derive(Debug)]
pub struct ZoneEntry {
    pub time: Option<TimeOfDay>,
    pub rules: Option<cs_proto::ZoneRules>,
    pub stats: Option<SelfStats>,
    pub inventory: Option<cs_proto::Inventory>,
    pub inventory_updates: Vec<cs_proto::InventoryUpdate>,
    /// Companion snapshots and lifecycle messages received before ZoneEntered.
    pub companion_state: Vec<ServerMessage>,
    /// Character seal records received while the zone was loading.
    pub seal_records: Vec<cs_proto::SealRecords>,
    pub entities: Vec<EntitySpawn>,
    /// Open stall signs in the initial interest snapshot.
    pub stall_signs: Vec<cs_proto::StallSign>,
    pub loot: Vec<cs_proto::LootAvailable>,
    /// The owner's skill snapshots in wire order, including any extra status chunks.
    pub skill_state: Vec<ServerMessage>,
    pub cooldowns: Option<cs_proto::Cooldowns>,
    pub statuses: Option<cs_proto::StatusUpdate>,
    /// Party and board events received while the zone was loading, in arrival order.
    pub party_events: Vec<ServerMessage>,
    /// Trade state and offers can arrive during a remote trade's zone transition.
    pub trade_events: Vec<ServerMessage>,
    /// The login quest snapshot, in the order received before ZoneEntered.
    pub quest_lists: Vec<cs_proto::QuestList>,
    /// Clan and social events received while the zone was loading, in arrival order.
    pub social_events: Vec<ServerMessage>,
    /// War updates received before the loading handshake completed, in wire order.
    pub war_events: Vec<ServerMessage>,
    /// A warp can reply while the destination zone is loading.
    pub warp_results: Vec<cs_proto::WarpResult>,
    pub entity_statuses: Vec<cs_proto::EntityStatuses>,
    /// Every other world message received while the zone was loading (a `Notice`, a strike seen, a result), in
    /// arrival order, for the caller to take after the load.
    pub others: Vec<ServerMessage>,
    pub entered: ZoneEntered,
}

/// Whether `message`, received while a zone loads, ends the load: a refusal of the connection, the server's
/// `Disconnect`, another zone change before this one completed, or a return to character select.
pub fn ends_load(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::HelloReject(_)
            | ServerMessage::Disconnect(_)
            | ServerMessage::ZoneChange(_)
            | ServerMessage::CharacterList(_)
    )
}

impl ZoneEntry {
    /// NPCs and monsters in the initial interest snapshot, in arrival order.
    pub fn npcs(&self) -> impl Iterator<Item = &EntitySpawn> {
        self.entities
            .iter()
            .filter(|spawn| matches!(spawn.kind, EntityKind::Npc | EntityKind::Monster))
    }
}

#[derive(Debug)]
pub enum LeaveAnswer {
    CharacterList(CharacterList),
    Countdown(LogoutCountdown),
    Disconnected(DisconnectReason),
}

/// Movement and placement messages received by a world client.
#[derive(Debug)]
pub enum Motion {
    Correction(MoveCorrection),
    ObserverMove(EntityMove),
    Teleport(Teleport),
    ZoneChange(ZoneChange),
}

impl Bot {
    pub async fn ticket(&mut self, token: &[u8]) -> Result<CharacterList, BotError> {
        self.send(ClientMessage::Ticket(Ticket {
            ticket: token.to_vec(),
        }))?;
        match self.recv().await? {
            ServerMessage::CharacterList(list) => {
                self.handle.set_limits_phase(cs_net::LimitsPhase::AfterLogin);
                Ok(list)
            }
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub async fn create_character(
        &mut self,
        request: CreateCharacter,
    ) -> Result<CreateCharacterResult, BotError> {
        self.send(ClientMessage::CreateCharacter(request))?;
        match self.recv_without_social_notices().await? {
            ServerMessage::CreateCharacterResult(result) => Ok(result),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub async fn delete_character(
        &mut self,
        id: CharId,
        confirm_name: &str,
    ) -> Result<DeleteCharacterResult, BotError> {
        self.send(ClientMessage::DeleteCharacter(DeleteCharacter {
            id,
            confirm_name: confirm_name.to_owned(),
        }))?;
        match self.recv().await? {
            ServerMessage::DeleteCharacterResult(result) => Ok(result),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub async fn select_character(&mut self, id: CharId) -> Result<EnterWorld, BotError> {
        self.send(ClientMessage::SelectCharacter(SelectCharacter { id }))?;
        match self.recv().await? {
            ServerMessage::EnterWorld(enter) => Ok(enter),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Report a movement sample. Accepted input has no acknowledgement to the mover.
    pub fn move_input(&self, input: MoveInput) -> Result<(), BotError> {
        self.send(ClientMessage::MoveInput(input))
    }

    pub fn target(&self, target: Option<EntityId>) -> Result<(), BotError> {
        self.send(ClientMessage::Target(Target { target }))
    }

    pub fn attack_start(&self, target: EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::AttackStart(AttackStart { target }))
    }

    pub fn attack_stop(&self) -> Result<(), BotError> {
        self.send(ClientMessage::AttackStop(AttackStop {}))
    }

    pub fn respawn_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::RespawnRequest(RespawnRequest {}))
    }

    /// Receive the next respawn. Use `recv` for mixed world traffic.
    pub async fn respawn(&mut self) -> Result<Respawn, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::Respawn(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub fn target_hp(&self, target: EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::TargetHpRequest(TargetHpRequest { target }))
    }

    /// Receive the next HP reply. Use `recv` for mixed world traffic.
    pub async fn target_hp_reply(&mut self) -> Result<TargetHp, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::TargetHp(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Receive the next strike result. Use `recv` for mixed world traffic.
    pub async fn attack_result(&mut self) -> Result<AttackResult, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::AttackResult(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Receive the next death. Use `recv` for mixed world traffic.
    pub async fn death(&mut self) -> Result<Death, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::Death(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Receive a movement update or server placement. Use `recv` for mixed world traffic.
    pub async fn motion(&mut self) -> Result<Motion, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::MoveCorrection(value) => Ok(Motion::Correction(value)),
            ServerMessage::EntityMove(value) => Ok(Motion::ObserverMove(value)),
            ServerMessage::Teleport(value) => Ok(Motion::Teleport(value)),
            ServerMessage::ZoneChange(value) => Ok(Motion::ZoneChange(value)),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Receive the next entity entering interest. Use `recv` for mixed world traffic.
    pub async fn entity_spawn(&mut self) -> Result<EntitySpawn, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::EntitySpawn(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    /// Receive the next entity leaving interest. Use `recv` for mixed world traffic.
    pub async fn entity_despawn(&mut self) -> Result<EntityDespawn, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::EntityDespawn(value) => Ok(value),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub fn move_item(&self, request: cs_proto::ItemMove) -> Result<(), BotError> {
        self.send(ClientMessage::ItemMove(request))
    }

    pub fn move_money(&self, request: cs_proto::MoneyMove) -> Result<(), BotError> {
        self.send(ClientMessage::MoneyMove(request))
    }

    pub fn ask_trade(&self, target: cs_proto::EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::TradeAsk(cs_proto::TradeAsk { target }))
    }

    pub fn answer_trade(&self, accept: bool) -> Result<(), BotError> {
        self.send(ClientMessage::TradeAnswer(cs_proto::TradeAnswer { accept }))
    }

    pub fn offer_trade(&self, request: cs_proto::TradeOffer) -> Result<(), BotError> {
        self.send(ClientMessage::TradeOffer(request))
    }

    pub fn decide_trade(&self) -> Result<(), BotError> {
        self.send(ClientMessage::TradeDecide(cs_proto::TradeDecide {}))
    }

    pub fn cancel_trade(&self) -> Result<(), BotError> {
        self.send(ClientMessage::TradeCancel(cs_proto::TradeCancel {}))
    }

    pub fn destroy_item(&self, request: cs_proto::ItemDestroy) -> Result<(), BotError> {
        self.send(ClientMessage::ItemDestroy(request))
    }

    pub fn use_item(&self, request: cs_proto::ItemUse) -> Result<(), BotError> {
        self.send(ClientMessage::ItemUse(request))
    }

    pub fn spend_stat_point(&self, request: cs_proto::SpendStatPoint) -> Result<(), BotError> {
        self.send(ClientMessage::SpendStatPoint(request))
    }

    pub fn skill_cast(&self, request: cs_proto::SkillCast) -> Result<(), BotError> {
        self.send(ClientMessage::SkillCast(request))
    }

    pub fn skill_cancel(&self) -> Result<(), BotError> {
        self.send(ClientMessage::SkillCancel(cs_proto::SkillCancel {}))
    }

    pub fn projectile_hit(&self, request: cs_proto::ProjectileHit) -> Result<(), BotError> {
        self.send(ClientMessage::ProjectileHit(request))
    }

    pub fn status_cancel(&self, instance: u32) -> Result<(), BotError> {
        self.send(ClientMessage::StatusCancel(cs_proto::StatusCancel { instance }))
    }

    pub fn skill_point_spend(&self, page: u8, points: u8) -> Result<(), BotError> {
        self.send(ClientMessage::SkillPointSpend(cs_proto::SkillPointSpend {
            page,
            points,
        }))
    }

    pub fn skill_reset(&self, request: cs_proto::SkillReset) -> Result<(), BotError> {
        self.send(ClientMessage::SkillReset(request))
    }

    pub fn query_skill_reset(&self, npc: EntityId) -> Result<(), BotError> {
        self.skill_reset(cs_proto::SkillReset {
            npc,
            query: true,
            price: 0,
        })
    }

    pub fn class_change_query(&self, npc: EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::ClassChangeQuery(cs_proto::ClassChangeQuery {
            npc,
        }))
    }

    pub fn class_change(&self, npc: EntityId, class: u16) -> Result<(), BotError> {
        self.send(ClientMessage::ClassChange(cs_proto::ClassChange { npc, class }))
    }

    /// Receive the next skills message. Use `recv` to collect mixed world traffic.
    pub async fn skill_message(&mut self) -> Result<ServerMessage, BotError> {
        let message = self.recv().await?;
        if (0x0810..=0x081C).contains(&message.id()) {
            Ok(message)
        } else {
            Err(BotError::UnexpectedMessage(message.id()))
        }
    }

    /// Receive the next casting or cooldown message, skipping other world traffic.
    pub async fn casting_message(&mut self) -> Result<ServerMessage, BotError> {
        loop {
            let message = self.recv().await?;
            match message {
                ServerMessage::SkillCastStart(_)
                | ServerMessage::SkillFire(_)
                | ServerMessage::SkillEffect(_)
                | ServerMessage::SkillFailed(_)
                | ServerMessage::SkillInterrupted(_)
                | ServerMessage::Cooldowns(_) => return Ok(message),
                ServerMessage::Disconnect(_) => return Err(BotError::UnexpectedMessage(message.id())),
                _ => {}
            }
        }
    }

    pub fn interact(&self, target: EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::Interact(cs_proto::Interact { target }))
    }

    pub fn npc_menu_choice(&self, npc: EntityId, menu: u16, choice: u8) -> Result<(), BotError> {
        self.send(ClientMessage::NpcMenuChoice(cs_proto::NpcMenuChoice {
            npc,
            menu,
            choice,
        }))
    }

    pub fn npc_answer(&self, request: cs_proto::NpcAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::NpcAnswer(request))
    }

    pub fn npc_prompt_answer(&self, request: cs_proto::NpcPromptAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::NpcPromptAnswer(request))
    }

    pub fn npc_dialog_close(&self, request: cs_proto::NpcDialogClose) -> Result<(), BotError> {
        self.send(ClientMessage::NpcDialogClose(request))
    }

    pub fn npc_quest_choose(&self, request: cs_proto::NpcQuestChoose) -> Result<(), BotError> {
        self.send(ClientMessage::NpcQuestChoose(request))
    }

    pub fn stat_reset(&self, request: cs_proto::StatReset) -> Result<(), BotError> {
        self.send(ClientMessage::StatReset(request))
    }

    pub fn warp_choose(&self, request: cs_proto::WarpChoose) -> Result<(), BotError> {
        self.send(ClientMessage::WarpChoose(request))
    }

    pub fn object_use(&self, request: cs_proto::ObjectUse) -> Result<(), BotError> {
        self.send(ClientMessage::ObjectUse(request))
    }

    pub fn quest_request(&self, request: cs_proto::QuestRequest) -> Result<(), BotError> {
        self.send(ClientMessage::QuestRequest(request))
    }

    pub fn party_invite(&self, request: cs_proto::PartyInvite) -> Result<(), BotError> {
        self.send(ClientMessage::PartyInvite(request))
    }

    pub fn party_answer(&self, request: cs_proto::PartyAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::PartyAnswer(request))
    }

    pub fn party_leave(&self) -> Result<(), BotError> {
        self.send(ClientMessage::PartyLeave(cs_proto::PartyLeave {}))
    }

    pub fn party_kick(&self, request: cs_proto::PartyKick) -> Result<(), BotError> {
        self.send(ClientMessage::PartyKick(request))
    }

    pub fn party_disband(&self) -> Result<(), BotError> {
        self.send(ClientMessage::PartyDisband(cs_proto::PartyDisband {}))
    }

    pub fn party_promote(&self, request: cs_proto::PartyPromote) -> Result<(), BotError> {
        self.send(ClientMessage::PartyPromote(request))
    }

    pub fn party_loot(&self, request: cs_proto::PartyLoot) -> Result<(), BotError> {
        self.send(ClientMessage::PartyLoot(request))
    }

    pub fn board_query(&self, request: cs_proto::BoardQuery) -> Result<(), BotError> {
        self.send(ClientMessage::BoardQuery(request))
    }

    pub fn board_register(&self, request: cs_proto::BoardRegister) -> Result<(), BotError> {
        self.send(ClientMessage::BoardRegister(request))
    }

    pub fn board_remove(&self) -> Result<(), BotError> {
        self.send(ClientMessage::BoardRemove(cs_proto::BoardRemove {}))
    }

    pub fn board_join_ask(&self, request: cs_proto::BoardJoinAsk) -> Result<(), BotError> {
        self.send(ClientMessage::BoardJoinAsk(request))
    }

    pub fn board_join_answer(&self, request: cs_proto::BoardJoinAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::BoardJoinAnswer(request))
    }

    pub fn town_return(&self, request: cs_proto::TownReturn) -> Result<(), BotError> {
        self.send(ClientMessage::TownReturn(request))
    }

    pub fn recommend(&self, request: cs_proto::Recommend) -> Result<(), BotError> {
        self.send(ClientMessage::Recommend(request))
    }

    pub fn request_inventory(&mut self) -> Result<(), BotError> {
        self.send(ClientMessage::InventoryRequest(cs_proto::InventoryRequest {}))
    }

    pub async fn inventory(&mut self) -> Result<cs_proto::Inventory, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::Inventory(inventory) => Ok(inventory),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub async fn inventory_update(&mut self) -> Result<cs_proto::InventoryUpdate, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::InventoryUpdate(update) => Ok(update),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub async fn item_result(&mut self) -> Result<cs_proto::ItemResult, BotError> {
        match self.recv_without_social_notices().await? {
            ServerMessage::ItemResult(result) => Ok(result),
            message => Err(BotError::UnexpectedMessage(message.id())),
        }
    }

    pub fn drop_item(&self, request: cs_proto::ItemDrop) -> Result<(), BotError> {
        self.send(ClientMessage::ItemDrop(request))
    }

    pub fn open_loot(&self, bundle: EntityId) -> Result<(), BotError> {
        self.send(ClientMessage::LootOpen(cs_proto::LootOpen { bundle }))
    }

    pub fn take_loot(&self, seq: u16, bundle: EntityId, index: Option<u8>) -> Result<(), BotError> {
        self.send(ClientMessage::LootTake(cs_proto::LootTake { seq, bundle, index }))
    }

    /// Sends `ZoneReady` and collects what the server sends until `ZoneEntered`. An ordinary world message that comes
    /// meanwhile is kept for after the load ([`ZoneEntry::others`] and the lists by kind); only a message that ends
    /// the load ([`ends_load`]) is an error.
    pub async fn zone_ready(&mut self, zone: ZoneId) -> Result<ZoneEntry, BotError> {
        self.send(ClientMessage::ZoneReady(ZoneReady { zone }))?;
        let mut time = None;
        let mut rules = None;
        let mut stats = None;
        let mut inventory = None;
        let mut inventory_updates = Vec::new();
        let mut companion_state = Vec::new();
        let mut seal_records = Vec::new();
        let mut entities = Vec::new();
        let mut stall_signs = Vec::new();
        let mut loot = Vec::new();
        let mut skill_state = Vec::new();
        let mut cooldowns = None;
        let mut statuses = None;
        let mut entity_statuses = Vec::new();
        let mut party_events = Vec::new();
        let mut trade_events = Vec::new();
        let mut quest_lists = Vec::new();
        let mut social_events = Vec::new();
        let mut war_events = Vec::new();
        let mut warp_results = Vec::new();
        let mut others = Vec::new();
        loop {
            match self.recv().await? {
                ServerMessage::TimeOfDay(value) => time = Some(value),
                ServerMessage::ZoneRules(value) => rules = Some(value),
                ServerMessage::WarpResult(value) => warp_results.push(value),
                ServerMessage::SelfStats(value) => stats = Some(value),
                ServerMessage::Inventory(value) => inventory = Some(value),
                ServerMessage::SealRecords(value) => seal_records.push(value),
                ServerMessage::InventoryUpdate(value) => inventory_updates.push(value),
                message @ (ServerMessage::FamiliarRecords(_)
                | ServerMessage::CompanionInfo(_)
                | ServerMessage::CompanionGone(_)
                | ServerMessage::CompanionVitals(_)
                | ServerMessage::FamiliarProgress(_)
                | ServerMessage::CompanionStanceChanged(_)
                | ServerMessage::CompanionTarget(_)
                | ServerMessage::CompanionSpeech(_)) => companion_state.push(message),
                ServerMessage::EntitySpawn(value) => entities.push(value),
                ServerMessage::StallSign(value) => stall_signs.push(value),
                ServerMessage::LootAvailable(value) => loot.push(value),
                ServerMessage::Cooldowns(value) => {
                    cooldowns = Some(value.clone());
                    skill_state.push(ServerMessage::Cooldowns(value));
                }
                ServerMessage::StatusUpdate(value) => {
                    statuses = Some(value.clone());
                    skill_state.push(ServerMessage::StatusUpdate(value));
                }
                ServerMessage::EntityStatuses(value) => entity_statuses.push(value),
                ServerMessage::QuestList(value) => quest_lists.push(value),
                message @ ServerMessage::SkillPoints(_) => skill_state.push(message),
                message @ (ServerMessage::PartyInvited(_)
                | ServerMessage::PartyRefused(_)
                | ServerMessage::PartyMember(_)
                | ServerMessage::PartyRemoved(_)
                | ServerMessage::PartyDisbanded(_)
                | ServerMessage::PartyLeader(_)
                | ServerMessage::PartyVitals(_)
                | ServerMessage::PartyMemberInfo(_)
                | ServerMessage::PartyStatus(_)
                | ServerMessage::PartyPositions(_)
                | ServerMessage::PartyInfo(_)
                | ServerMessage::PartyResult(_)
                | ServerMessage::BoardList(_)
                | ServerMessage::BoardResult(_)
                | ServerMessage::BoardJoinAsked(_)
                | ServerMessage::BoardJoinDeclined(_)) => party_events.push(message),
                message @ (ServerMessage::TradeState(_)
                | ServerMessage::TradeAsked(_)
                | ServerMessage::TradeOffers(_)) => trade_events.push(message),
                message if (0x0b00..0x0d00).contains(&message.id()) => social_events.push(message),
                message if (0x0d00..0x0e00).contains(&message.id()) => war_events.push(message),
                ServerMessage::ZoneEntered(entered) => {
                    return Ok(ZoneEntry {
                        time,
                        rules,
                        stats,
                        inventory,
                        inventory_updates,
                        companion_state,
                        seal_records,
                        entities,
                        stall_signs,
                        loot,
                        skill_state,
                        cooldowns,
                        statuses,
                        entity_statuses,
                        party_events,
                        trade_events,
                        quest_lists,
                        social_events,
                        war_events,
                        warp_results,
                        others,
                        entered,
                    });
                }
                message if ends_load(&message) => return Err(BotError::UnexpectedMessage(message.id())),
                message => others.push(message),
            }
        }
    }

    pub async fn return_to_character_select(&mut self) -> Result<LeaveAnswer, BotError> {
        self.send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))?;
        self.leave_answer().await
    }

    pub async fn logout(&mut self) -> Result<LeaveAnswer, BotError> {
        self.send(ClientMessage::Logout(Logout {}))?;
        self.leave_answer().await
    }

    /// Read a world message, skipping unsolicited friend, block and mailbox notifications.
    pub async fn recv_without_social_notices(&mut self) -> Result<ServerMessage, BotError> {
        loop {
            match self.recv().await? {
                ServerMessage::FriendStatus(_)
                | ServerMessage::BlockList(_)
                | ServerMessage::MailNotify(_) => {}
                message => return Ok(message),
            }
        }
    }

    /// Read the result once a countdown has completed or been cancelled.
    pub async fn leave_answer(&mut self) -> Result<LeaveAnswer, BotError> {
        match self.recv_without_social_notices().await {
            Ok(ServerMessage::CharacterList(list)) => Ok(LeaveAnswer::CharacterList(list)),
            Ok(ServerMessage::LogoutCountdown(countdown)) => Ok(LeaveAnswer::Countdown(countdown)),
            Err(BotError::Disconnected(reason)) => Ok(LeaveAnswer::Disconnected(reason)),
            Ok(message) => Err(BotError::UnexpectedMessage(message.id())),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use cs_net::Event;
    use cs_net::testing::{MemoryPair, memory_pair};
    use cs_proto::{Notice, RoomEventPhase, RoomEventState, WkcCode};

    use super::*;

    fn notice() -> ServerMessage {
        ServerMessage::Notice(Notice {
            kind: "war".to_owned(),
            text: None,
            args: Vec::new(),
            literal: Some("room.start".to_owned()),
            from: None,
        })
    }

    /// A hand-driven world end: answers `ZoneReady` with `before`, then `ZoneEntered`.
    async fn serve(incoming: cs_net::Incoming, before: Vec<ServerMessage>) {
        let (handle, mut inbound) = incoming.split();
        while let Some(Event::Message(message)) = inbound.recv().await {
            if let ClientMessage::ZoneReady(ready) = message {
                for message in before.iter().cloned() {
                    handle.try_send(message).unwrap();
                }
                handle
                    .try_send(ServerMessage::ZoneEntered(ZoneEntered { zone: ready.zone }))
                    .unwrap();
            }
        }
    }

    /// Engine #261: a `Notice` and a room-event state that come while the zone loads are kept for after the load,
    /// in order, instead of ending it; another zone change before `ZoneEntered` ends it.
    #[tokio::test(start_paused = true)]
    async fn engine_261_ordinary_messages_while_loading_are_kept_for_after_the_load() {
        let state = ServerMessage::RoomEventState(RoomEventState {
            event: 4,
            phase: RoomEventPhase::Playing,
            code: WkcCode::Ok,
            joined: 0,
            scores: Vec::new(),
            winner: None,
            seconds: Some(60),
        });
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        tokio::spawn(serve(incoming, vec![notice(), state.clone(), notice()]));
        let mut bot = Bot::from_connection(client);
        let entry = bot.zone_ready(7).await.unwrap();
        assert_eq!(entry.entered.zone, 7);
        assert_eq!(entry.others, [notice(), notice()]);
        assert_eq!(entry.war_events, [state]);

        let change = ServerMessage::ZoneChange(ZoneChange {
            zone: 8,
            position: [0.0; 3],
            heading: 0.0,
        });
        assert!(ends_load(&change));
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        tokio::spawn(serve(incoming, vec![notice(), change]));
        let mut bot = Bot::from_connection(client);
        match bot.zone_ready(7).await {
            Err(BotError::UnexpectedMessage(0x0307)) => {}
            other => panic!("{other:?}"),
        }
    }
}
