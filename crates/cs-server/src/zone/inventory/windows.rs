//! NPC window dispatch and lifetime (ISV-060, NQS-002 and NQS-003).

use std::time::Duration;

use cs_formats::table::Value;
use cs_proto::{
    ClientMessage, EntityAction, EntityId, FeatureOpen, FeatureWindow, Interact, ItemCode, NpcMenu,
    NpcMenuChoice, NpcWindow, NpcWindowClose, RepairOpen, Role, ServerMessage,
};
use cs_storage::CharId;
use tokio::time::Instant;
use tracing::debug;

use super::{Resident, Zone};
use crate::zone::npc::navigation::distance;

#[derive(Debug)]
pub(crate) enum WindowRequest {
    Interact(Interact),
    Choose(NpcMenuChoice),
    Close(NpcWindowClose),
    StatReset(cs_proto::StatReset),
    WarpChoose(cs_proto::WarpChoose),
    ObjectUse(cs_proto::ObjectUse),
    Answer(cs_proto::NpcAnswer),
    PromptAnswer(cs_proto::NpcPromptAnswer),
    DialogueClose(cs_proto::NpcDialogClose),
    QuestChoose(cs_proto::NpcQuestChoose),
}

impl WindowRequest {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::Interact(value) => Self::Interact(value.clone()),
            ClientMessage::NpcMenuChoice(value) => Self::Choose(value.clone()),
            ClientMessage::NpcWindowClose(value) => Self::Close(value.clone()),
            ClientMessage::StatReset(value) => Self::StatReset(value.clone()),
            ClientMessage::WarpChoose(value) => Self::WarpChoose(value.clone()),
            ClientMessage::ObjectUse(value) => Self::ObjectUse(value.clone()),
            ClientMessage::NpcAnswer(value) => Self::Answer(value.clone()),
            ClientMessage::NpcPromptAnswer(value) => Self::PromptAnswer(value.clone()),
            ClientMessage::NpcDialogClose(value) => Self::DialogueClose(value.clone()),
            ClientMessage::NpcQuestChoose(value) => Self::QuestChoose(value.clone()),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::zone) enum Window {
    Menu(u16),
    War,
    Castle(crate::zone::castle_npcs::Feature),
    Ruler(crate::war::rulers::Feature),
    Arena,
    Shop(u32),
    Repair(u16),
    Service {
        id: u16,
        opened: Instant,
        object: Option<u32>,
        npc: Option<EntityId>,
    },
    StatReset(u16),
    SaleBoard,
}

impl Window {
    fn kind(self) -> NpcWindow {
        match self {
            Self::Menu(_) => NpcWindow::Menu,
            Self::War | Self::Castle(_) | Self::Arena | Self::Ruler(_) => NpcWindow::War,
            Self::Shop(_) => NpcWindow::Shop,
            Self::Repair(_) => NpcWindow::Repair,
            Self::Service { .. } => NpcWindow::Service,
            Self::StatReset(_) => NpcWindow::StatReset,
            Self::SaleBoard => NpcWindow::SaleBoard,
        }
    }
}

pub(super) struct WindowSession {
    pub(super) npc: EntityId,
    pub(super) window: Window,
    pub(super) stock_revision: u64,
    /// Q-2248 (REF-030): set only by `Server::open_service_anywhere_for_test`, which opens a
    /// service window the way a client select message does, with no NPC to stand by.
    #[cfg(feature = "test-hooks")]
    pub(super) anywhere: bool,
}

impl WindowSession {
    /// Whether this window was opened without a range check (Q-2248, REF-030): the periodic
    /// range check and its service requests skip the NPC's distance, and only for this window.
    /// Always false outside the test hooks.
    pub(super) fn anywhere(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        {
            self.anywhere
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            false
        }
    }
}

impl Resident {
    fn npc_window(&self) -> Option<(EntityId, NpcWindow)> {
        if let Some(offer) = &self.warp_offer {
            let id = match offer.source {
                crate::zone::warp::Source::Object(id) | crate::zone::warp::Source::Npc(id, _) => id,
            };
            return Some((id, NpcWindow::Warp));
        }
        self.inventory
            .window
            .as_ref()
            .map(|session| (session.npc, session.window.kind()))
            .or_else(|| {
                self.inventory
                    .storage
                    .as_ref()
                    .map(|storage| (storage.npc, NpcWindow::Storage))
                    .or_else(|| {
                        self.inventory
                            .storage_open
                            .as_ref()
                            .map(|read| (read.npc, NpcWindow::Storage))
                    })
            })
    }

    pub(in crate::zone) fn mall_menu_npc(&self) -> Option<EntityId> {
        self.npc_window()
            .filter(|(_, kind)| *kind == NpcWindow::Menu)
            .map(|(npc, _)| npc)
    }

    pub(in crate::zone) fn clear_npc_window(&mut self) {
        self.close_npc_fortune();
        self.warp_offer = None;
        self.inventory.window = None;
        self.inventory.storage = None;
        self.output.close_storage_seals();
        self.inventory.storage_open = None;
    }

    pub(in crate::zone) fn close_npc_window(&mut self, code: Option<ItemCode>) {
        self.close_npc_fortune();
        if let Some((npc, window)) = self.npc_window() {
            self.clear_npc_window();
            self.send_window_close(npc, window, code);
        }
    }

    fn close_npc_fortune(&mut self) {
        if self.fortune.as_ref().is_some_and(|fortune| fortune.npc.is_some()) {
            self.end_fortune(Some(cs_proto::FortuneCloseReason::Closed));
        }
    }

    pub(in crate::zone) fn replace_npc_window(&mut self, npc: EntityId, kind: NpcWindow) {
        self.close_mall(Some(ItemCode::Busy));
        self.close_dialogue_session(Some(cs_proto::DialogCloseReason::Closed));
        if self.npc_window() == Some((npc, kind)) {
            self.clear_npc_window();
        } else {
            self.close_npc_window(None);
        }
    }

    fn send_window_close(&self, npc: EntityId, window: NpcWindow, code: Option<ItemCode>) {
        self.output.send(
            Role::World,
            ServerMessage::NpcWindowClose(NpcWindowClose {
                npc,
                window,
                code,
                detail: None,
            }),
        );
    }
}

impl Zone {
    pub(in crate::zone) async fn npc_window_request(&mut self, character: CharId, request: WindowRequest) {
        let Some(player) = self.resident_in_zone(character) else {
            debug!(%character, "ignored NPC window request without a resident");
            return;
        };
        let entity = player.spawn.id;
        match request {
            WindowRequest::Interact(request) => self.interact(character, entity, request.target).await,
            WindowRequest::StatReset(request) => self.stat_reset(entity, request),
            WindowRequest::WarpChoose(request) => self.warp_choose(entity, request),
            WindowRequest::ObjectUse(request) => self.use_object(entity, request.event_id, None).await,
            WindowRequest::Choose(request) => self.choose_npc_menu(character, entity, request),
            WindowRequest::Answer(request) => self.dialogue_answer(entity, request),
            WindowRequest::PromptAnswer(request) => self.prompt_answer(entity, request),
            WindowRequest::DialogueClose(request) => self.dialogue_close(entity, request),
            WindowRequest::QuestChoose(request) => self.event_quest_choose(entity, request),
            WindowRequest::Close(request) => {
                if player.dialogue.npc == Some(request.npc)
                    && let Some(player) = self.residents.get_mut(&entity)
                {
                    let matching =
                        request.window == NpcWindow::Quests && player.dialogue.quest_list.is_some();
                    if matching {
                        player.close_dialogue_session(None);
                        return;
                    }
                }
                let Some(player) = self.residents.get(&entity) else {
                    return;
                };
                if player.npc_window() == Some((request.npc, request.window))
                    && let Some(player) = self.residents.get_mut(&entity)
                {
                    player.clear_npc_window();
                } else {
                    debug!(%character, npc = request.npc, window = ?request.window, "ignored close of an inactive NPC window");
                }
            }
        }
    }

    async fn interact(&mut self, character: CharId, entity: EntityId, id: EntityId) {
        if self.interact_war_switch(entity, id) {
            return;
        }
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let Some(npc) = self.npcs.entities.get(&id) else {
            debug!(%character, npc = id, "ignored Interact with a missing NPC");
            return;
        };
        if !player.alive()
            || player.inventory.trading()
            || !self.npc_in_range(player, id)
            || !npc.accepts_interact(player, &self.simulation.npc)
        {
            debug!(%character, npc = id, "ignored ineligible Interact");
            return;
        }
        if let Some(object) = self.npc_object_row(id) {
            self.use_object(entity, object, Some(id)).await;
            return;
        }
        if self.simulation.preview_npcs.contains(&npc.template) {
            player.output.send(
                Role::World,
                ServerMessage::FeatureOpen(FeatureOpen {
                    window: FeatureWindow::Preview,
                    npc: Some(id),
                    arg: 0,
                }),
            );
        }
        self.dispatch_npc_talk(character, entity, id, false);
    }

    pub(in crate::zone) fn dispatch_npc_talk(
        &mut self,
        character: CharId,
        entity: EntityId,
        id: EntityId,
        skip_quests: bool,
    ) {
        use crate::data::NpcTalk;
        let Some(template) = self.npcs.entities.get(&id).map(|npc| npc.template) else {
            return;
        };
        // Q-1749: the talk, menu, shop and service columns follow the NPC's effective type.
        let Some(routing) = self.routing_template(id) else {
            return;
        };
        let Some(npc) = self.simulation.data.npc(routing) else {
            return;
        };
        // Q-1940: a replay placement's service talks as the type's template would (`auto`, MAP-551).
        let talk = if self.replay_service(id).is_some() {
            NpcTalk::Auto
        } else {
            npc.combat.talk
        };
        if talk == NpcTalk::None {
            // An NPC that ignores talk reads as a bug in play; the log names the template to check.
            tracing::info!(%character, npc = id, template, routing, "npc talk is none: no reply");
            return;
        }
        // Q-1822: a routing feature a replay placement set (Q-1819) opens right after NQS-002's
        // case 2, before the NPC's quests; templates' own features stay in the `auto` case.
        if let Some(Some(feature)) = self.replay_feature(id) {
            self.open_npc_feature(entity, id, feature);
            return;
        }
        if !skip_quests && self.event_quest_list(entity, id, talk != NpcTalk::Quests) {
            return;
        }
        let Some(npc) = self.simulation.data.npc(routing) else {
            return;
        };
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        match talk {
            NpcTalk::None => return,
            NpcTalk::Auto => {
                if let Some(menu) = npc.combat.menu {
                    self.open_menu(entity, id, menu);
                    return;
                }
                use crate::{data::NpcFeature, war::rulers::Feature};
                // Q-1819: a replay placement's routing feature stands for the routing column and
                // the own template's ruler and board features.
                let (feature, ruler, board) = match self.replay_feature(id) {
                    Some(feature) => (
                        feature,
                        match feature {
                            Some(NpcFeature::Election) => Some(Feature::Election),
                            Some(NpcFeature::Treasury) => Some(Feature::Treasury),
                            Some(NpcFeature::MapVote) => Some(Feature::MapVote),
                            _ => None,
                        },
                        feature == Some(NpcFeature::Board),
                    ),
                    None => (
                        npc.combat.feature,
                        self.simulation.wars.ruler_feature(template),
                        self.simulation.wars.board_npc(template),
                    ),
                };
                if let Some(
                    feature @ (NpcFeature::CastleGuard | NpcFeature::CastleAdmin | NpcFeature::Cloaks),
                ) = feature
                {
                    self.open_castle_npc(entity, id, feature, 0);
                    return;
                }
                if let Some(feature) = ruler {
                    self.open_ruler_feature(entity, id, feature);
                    return;
                }
                if board {
                    self.open_war_board(entity, id);
                    return;
                }
                if feature == Some(NpcFeature::Arenas) {
                    self.open_arenas(entity, id);
                    return;
                }
                if let Some(shop) = npc.combat.shop {
                    self.open_shop_window(entity, id, shop);
                    return;
                }
                // Q-1940: a replay placement's service stands for the `service` routing column.
                if let Some(service) = self.replay_service(id).or(npc.combat.service) {
                    self.open_service_window(character, entity, id, Some(service));
                    return;
                }
            }
            NpcTalk::ClassChange => {
                self.open_event_session(entity, id);
                self.send_class_offer(entity, id);
                return;
            }
            NpcTalk::Event | NpcTalk::Quests => {
                // Q-2192: the spawn's own `talk_arg` replaces the template's; its 0 runs nothing.
                let own = self.spawn_talk_arg(id);
                let arg = own.unwrap_or(npc.combat.talk_arg);
                let explicit = npc.combat.talk == NpcTalk::Event && own != Some(0);
                self.open_event_session(entity, id);
                if explicit || arg != 0 {
                    self.start_event(entity, Some(id), arg, crate::zone::events::Trigger::Talk);
                } else {
                    // NQS-002 case 4: an empty quest list with no fallback event shows nothing.
                    tracing::info!(
                        %character,
                        npc = id,
                        template,
                        routing,
                        "npc talk has no quest to list and no event to run: no reply"
                    );
                }
                return;
            }
            NpcTalk::WarpList => {
                let group = match self.spawn_talk_arg(id) {
                    // Q-2192: a spawn's `talk_arg` of 0 runs nothing.
                    Some(0) => {
                        tracing::info!(%character, npc = id, template, routing, "npc spawn talk_arg is 0: no reply");
                        return;
                    }
                    own => own.unwrap_or(npc.combat.talk_arg),
                };
                self.offer_warps(entity, crate::zone::warp::Source::Npc(id, group));
                return;
            }
            NpcTalk::Action => {}
        }
        if talk == NpcTalk::Auto {
            tracing::info!(
                %character,
                npc = id,
                template,
                routing,
                "npc auto talk has no menu, feature, shop, service or quest: talk emote only"
            );
        }
        player.output.send(
            Role::World,
            ServerMessage::EntityAction(EntityAction {
                id,
                action: self.simulation.shops.talk_action,
                target: None,
            }),
        );
    }

    /// Q-1749 (SVD-010): the NPC template whose `npc_combat` columns route `npc`'s `Interact`, menu
    /// choices and menu services (`talk`, `talk_arg`, `menu`, `shop`, `service`, `feature`,
    /// `repair_percent`): its own template, or, when its effective type differs from its
    /// template's, the lowest-id template of that type; with no template of that type, its own
    /// (Q-1751). None for an unknown NPC.
    pub(in crate::zone) fn routing_template(&self, npc: EntityId) -> Option<u32> {
        let npc = self.npcs.entities.get(&npc)?;
        Some(
            npc.type_override()
                .and_then(|npc_type| self.simulation.data.type_template(npc_type))
                .unwrap_or(npc.template),
        )
    }

    /// NQS-002 (Q-2192): the `talk_arg` that `npc`'s zone spawn row gives its copies, replacing its routing template's
    /// (0: its talk runs nothing). None for an NPC without a spawn row, or whose row has none.
    pub(in crate::zone) fn spawn_talk_arg(&self, npc: EntityId) -> Option<u32> {
        let index = self.npcs.entities.get(&npc)?.spawn_index?;
        self.map.server.data.spawns.get(index)?.talk_arg
    }

    /// Opens WAR-007's `feature` window of NPC `id` for `entity`, as the `auto` case does for a
    /// template's own feature (Q-1822).
    fn open_npc_feature(&mut self, entity: EntityId, id: EntityId, feature: crate::data::NpcFeature) {
        use crate::{data::NpcFeature, war::rulers::Feature};
        match feature {
            NpcFeature::CastleGuard | NpcFeature::CastleAdmin | NpcFeature::Cloaks => {
                self.open_castle_npc(entity, id, feature, 0);
            }
            NpcFeature::Election => self.open_ruler_feature(entity, id, Feature::Election),
            NpcFeature::Treasury => self.open_ruler_feature(entity, id, Feature::Treasury),
            NpcFeature::MapVote => self.open_ruler_feature(entity, id, Feature::MapVote),
            NpcFeature::Board => self.open_war_board(entity, id),
            NpcFeature::Arenas => self.open_arenas(entity, id),
        }
    }

    /// Q-1819 (REF-020A): the routing feature a replay placement's `feature` gave `npc`
    /// (`Some(None)`: cleared), while its assigned type is one no template carries, so that
    /// `routing_template` keeps its own routing (Q-1751). None otherwise: no such feature, or a
    /// template of its type routes it.
    fn replay_feature(&self, npc: EntityId) -> Option<Option<crate::data::NpcFeature>> {
        #[cfg(feature = "test-hooks")]
        {
            let npc = self.npcs.entities.get(&npc)?;
            let feature = npc.replay_feature()?;
            let npc_type = npc.type_override()?;
            self.simulation
                .data
                .type_template(npc_type)
                .is_none()
                .then_some(feature)
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            let _ = npc;
            None
        }
    }

    /// Q-1940 (REF-020A): the service a replay placement's `service` gave `npc`, while its
    /// assigned type is one no template carries (as [`Self::replay_feature`]). None otherwise.
    fn replay_service(&self, npc: EntityId) -> Option<u16> {
        #[cfg(feature = "test-hooks")]
        {
            let npc = self.npcs.entities.get(&npc)?;
            let service = npc.replay_service()?;
            let npc_type = npc.type_override()?;
            self.simulation
                .data
                .type_template(npc_type)
                .is_none()
                .then_some(service)
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            let _ = npc;
            None
        }
    }

    fn choose_npc_menu(&mut self, character: CharId, entity: EntityId, request: NpcMenuChoice) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let npc = request.npc;
        let choice = self
            .simulation
            .data
            .npc_menus
            .as_ref()
            .and_then(|table| table.get(u32::from(request.menu)))
            .and_then(|row| match row.get("choices") {
                Some(Value::List(choices)) => choices.into_iter().nth(usize::from(request.choice)),
                _ => None,
            })
            .and_then(|choice| {
                let field = |name| {
                    choice
                        .record_fields()?
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| value)
                };
                let shown = field("shown") == Some(&Value::Bool(true));
                let enabled = field("enabled") == Some(&Value::Bool(true));
                let Value::Enum { name, .. } = field("action")? else {
                    return None;
                };
                let Value::UInt(arg) = field("arg")? else {
                    return None;
                };
                (shown && enabled).then_some((*name, u32::try_from(*arg).ok()?))
            });
        let state = if !player.alive() {
            Err(ItemCode::Dead)
        } else if player.inventory.trading() {
            Err(ItemCode::Trading)
        } else {
            self.checked_window(player, npc, |w| w == Window::Menu(request.menu))
                .map(|_| ())
        };
        if let Err(code) = state {
            let code =
                if matches!(choice, Some(("fortune", _))) && !self.simulation.item_extras.fortune_enabled {
                    ItemCode::Unavailable
                } else {
                    code
                };
            self.refuse_menu_choice(entity, npc, request.menu, code);
            return;
        }

        let Some((action, arg)) = choice else {
            self.refuse_menu_choice(entity, npc, request.menu, ItemCode::NotAllowed);
            return;
        };
        let Some(definition) = self
            .routing_template(npc)
            .and_then(|template| self.simulation.data.npc(template))
        else {
            self.refuse_menu_choice(entity, npc, request.menu, ItemCode::TooFar);
            return;
        };
        if let Some((code, detail)) = self.menu_refusal(entity, npc, request.menu, Some(request.choice)) {
            self.refuse_menu_rule(entity, npc, code, detail);
            return;
        }
        let combat = definition.combat;
        let shop = if arg == 0 { combat.shop } else { Some(arg) };
        let service = if arg == 0 {
            combat.service
        } else {
            u16::try_from(arg).ok()
        };
        let repair_percent = combat.repair_percent;
        match action {
            "menu" => {
                if let Ok(menu) = u16::try_from(arg) {
                    self.open_menu(entity, npc, menu);
                } else {
                    self.refuse_menu_choice(entity, npc, request.menu, ItemCode::Unavailable);
                }
            }
            // MallRequest opens the mall and checks the active menu's choice rule.
            "mall" => self.refuse_menu_choice(entity, npc, request.menu, ItemCode::NotAllowed),
            "sale_board" => match (self.simulation.board_settings.enabled, arg) {
                (true, 0) => self.open_sale_board(entity, npc, cs_proto::SaleKind::Buy),
                (true, 1) => self.open_sale_board(entity, npc, cs_proto::SaleKind::Sell),
                _ => self.refuse_menu_choice(entity, npc, request.menu, ItemCode::NotAllowed),
            },
            "shop" | "repair" | "storage" | "service" => {
                // The client dismisses the menu when it asks to open one of these windows.
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.clear_npc_window();
                }
                match action {
                    "shop" => match shop {
                        Some(shop) => self.open_shop_window(entity, npc, shop),
                        None => self.refuse_open(entity, npc, NpcWindow::Shop),
                    },
                    "repair" => self.set_npc_window(
                        entity,
                        npc,
                        Window::Repair(repair_percent),
                        0,
                        ServerMessage::RepairOpen(RepairOpen {
                            npc,
                            price_percent: repair_percent,
                        }),
                    ),
                    "storage" => self.open_storage(character, npc),
                    _ => self.open_service_window(character, entity, npc, service),
                }
            }
            "board" => self.open_war_board(entity, npc),
            "castle_guard" => self.open_castle_npc(entity, npc, crate::data::NpcFeature::CastleGuard, arg),
            "castle_admin" => self.open_castle_npc(entity, npc, crate::data::NpcFeature::CastleAdmin, arg),
            "cloaks" => self.open_castle_npc(entity, npc, crate::data::NpcFeature::Cloaks, arg),
            "election" | "treasury" | "map_vote" => {
                if let Some(feature) = crate::war::rulers::Feature::from_name(action) {
                    self.open_ruler_feature(entity, npc, feature);
                }
            }
            "arenas" => self.open_arenas(entity, npc),
            // ROM-012: the menu action `room_event` (`arg` = the event) joins as `RoomEventJoin` does.
            "room_event" => {
                let reply = u16::try_from(arg).map_or_else(
                    |_| crate::event_rooms::no_phase(0, cs_proto::WkcCode::NotOpen),
                    |event| {
                        crate::event_rooms::signup::join(
                            &self.simulation,
                            self.world,
                            &player.session,
                            event,
                            true,
                        )
                    },
                );
                player.output.send(Role::World, reply);
            }
            "clan_create" => {
                player.output.send(
                    Role::World,
                    ServerMessage::ClanCreateOpen(cs_proto::ClanCreateOpen {}),
                );
            }
            "warp_list" => {
                self.offer_warps(entity, crate::zone::warp::Source::Npc(npc, arg));
            }
            "close" => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.close_npc_window(None);
                }
            }
            "event" | "quests" => {
                let event = action == "event";
                self.open_event_session(entity, npc);
                if event {
                    self.start_event(entity, Some(npc), arg, crate::zone::events::Trigger::Menu);
                } else {
                    self.event_quest_list(entity, npc, false);
                }
            }
            "class_change" => {
                self.open_event_session(entity, npc);
                self.send_class_offer(entity, npc);
            }
            "fortune" => self.choose_fortune_menu(entity, npc),
            "preview" => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.clear_npc_window();
                }
                self.feature_open(entity, Some(npc), FeatureWindow::Preview, arg);
            }
            "char_seal" => {}
            "none" | "skill_reset" | "stat_reset" | "clan_symbol" => {
                self.refuse_menu_choice(entity, npc, request.menu, ItemCode::NotAllowed);
            }
            _ => self.refuse_menu_choice(entity, npc, request.menu, ItemCode::Unavailable),
        }
    }

    fn choose_fortune_menu(&mut self, entity: EntityId, npc: EntityId) {
        match self.check_fortune_open(entity) {
            Ok(()) => self.open_fortune(entity, Some(npc)),
            Err((code, detail)) => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.clear_npc_window();
                    player.output.send(
                        Role::World,
                        ServerMessage::NpcWindowClose(NpcWindowClose {
                            npc,
                            window: NpcWindow::Menu,
                            code: Some(code),
                            detail,
                        }),
                    );
                }
            }
        }
    }

    pub(in crate::zone) fn clan_npc_session(&self, player: &Resident) -> bool {
        player.inventory.window.as_ref().is_some_and(|session| {
            let Window::Menu(menu) = session.window else {
                return false;
            };
            self.checked_window(player, session.npc, |window| window == Window::Menu(menu))
                .is_ok()
                && self.menu_has_action(menu, "clan_create")
        })
    }

    fn open_arenas(&mut self, entity: EntityId, npc: EntityId) {
        let message = self.simulation.wars.arena_list(self.world, npc, 0);
        self.set_npc_window(entity, npc, Window::Arena, 0, message);
    }

    pub(in crate::zone) fn arena_window(&self, character: CharId, npc: EntityId) -> bool {
        let Some(player) = self.resident_in_zone(character) else {
            return false;
        };
        player.alive()
            && self
                .checked_window(player, npc, |window| window == Window::Arena)
                .is_ok()
    }

    pub(in crate::zone) fn menu_has_action(&self, menu: u16, action: &str) -> bool {
        self.simulation
            .data
            .npc_menus
            .as_ref()
            .and_then(|table| table.get(u32::from(menu)))
            .and_then(|row| match row.get("choices") {
                Some(Value::List(choices)) => Some(choices),
                _ => None,
            })
            .is_some_and(|choices| {
                choices.into_iter().any(|choice| {
                    let field = |key| {
                        choice
                            .record_fields()?
                            .find(|(name, _)| *name == key)
                            .map(|(_, value)| value)
                    };
                    field("shown") == Some(&Value::Bool(true))
                        && field("enabled") == Some(&Value::Bool(true))
                        && matches!(field("action"), Some(Value::Enum { name, .. }) if *name == action)
                })
            })
    }

    pub(in crate::zone) fn open_script_window(
        &mut self,
        entity: EntityId,
        npc: EntityId,
        window: crate::zone::events::Window,
        arg: u32,
    ) {
        use crate::zone::events::Window as Script;
        let Some(character) = self.residents.get(&entity).map(|player| player.character.id) else {
            return;
        };
        let combat = self
            .routing_template(npc)
            .and_then(|template| self.simulation.data.npc(template))
            .map(|npc| npc.combat);
        let repair_percent = combat.map_or(100, |combat| combat.repair_percent);
        match window {
            Script::Shop => self.open_shop_window(entity, npc, arg),
            Script::Repair => self.set_npc_window(
                entity,
                npc,
                Window::Repair(repair_percent),
                0,
                ServerMessage::RepairOpen(RepairOpen {
                    npc,
                    price_percent: repair_percent,
                }),
            ),
            Script::Storage => self.open_storage(character, npc),
            Script::Service => self.open_service_window(character, entity, npc, u16::try_from(arg).ok()),
            Script::Menu => {
                if let Ok(menu) = u16::try_from(arg) {
                    self.open_menu(entity, npc, menu);
                }
            }
            // SKS-024 (Q-2269): an event's class-change offer is NPC-less also when the event runs from an NPC's
            // dialogue or quest; the script grants it, whatever that NPC's talk and menu are.
            Script::ClassChange => self.send_npcless_class_offer(entity),
            Script::WarpList => {
                self.offer_warps(entity, crate::zone::warp::Source::Npc(npc, arg));
            }
            Script::Quests => {
                self.open_event_session(entity, npc);
                self.event_quest_list(entity, npc, false);
            }
        }
    }

    fn refuse_menu_choice(&mut self, entity: EntityId, npc: EntityId, menu: u16, code: ItemCode) {
        if let Some(player) = self.residents.get_mut(&entity) {
            if player
                .inventory
                .window
                .as_ref()
                .is_some_and(|session| session.npc == npc && session.window == Window::Menu(menu))
            {
                player.clear_npc_window();
            }
            player.send_window_close(npc, NpcWindow::Menu, Some(code));
        }
    }

    pub(in crate::zone) fn mall_menu_choice_refusal(
        &self,
        entity: EntityId,
    ) -> Option<(ItemCode, Option<cs_proto::ItemDetail>)> {
        let player = self.residents.get(&entity)?;
        let session = player.inventory.window.as_ref()?;
        let Window::Menu(menu) = session.window else {
            return None;
        };
        if !self.npc_in_range(player, session.npc) {
            return None;
        }
        let row = self.simulation.data.npc_menus.as_ref()?.get(u32::from(menu))?;
        let Value::List(choices) = row.get("choices")? else {
            return None;
        };
        let mut mall = choices.into_iter().enumerate().filter_map(|(index, choice)| {
            let fields = choice
                .record_fields()?
                .collect::<std::collections::BTreeMap<_, _>>();
            (matches!(fields.get("shown"), Some(Value::Bool(true)))
                && matches!(fields.get("enabled"), Some(Value::Bool(true)))
                && matches!(fields.get("action"), Some(Value::Enum { name: "mall", .. })))
            .then_some(index as u8)
        });
        // MallRequest has no menu ID or choice index. Use the first visible mall
        // choice when the request follows an active menu, as authored in the row.
        let choice = mall.next()?;
        self.menu_refusal(entity, session.npc, menu, Some(choice))
    }

    fn menu_refusal(
        &self,
        entity: EntityId,
        npc: EntityId,
        menu: u16,
        choice: Option<u8>,
    ) -> Option<(ItemCode, Option<cs_proto::ItemDetail>)> {
        use cs_script::{Value as RuleValue, View};
        if !self.rules.is_scripted("menu_allowed") {
            return None;
        }
        let row = self.simulation.data.npc_menus.as_ref()?.get(u32::from(menu))?;
        let mut fields = Vec::new();
        for column in row.table().schema().columns() {
            let Some(value) = row.get(&column.name).and_then(crate::zone::rules::cell_value) else {
                continue;
            };
            let value = match (column.name.as_str(), value) {
                ("choices", RuleValue::List(choices)) => RuleValue::List(
                    choices
                        .into_iter()
                        .filter_map(|choice| {
                            let RuleValue::Record(fields) = choice else {
                                return None;
                            };
                            Some(RuleValue::View(View::new(fields)))
                        })
                        .collect(),
                ),
                (_, value) => value,
            };
            fields.push((column.name.clone(), value));
        }
        let character = self.entity_view(entity).ok().flatten()?.value();
        let npc = self.entity_view(npc).ok().flatten()?.value();
        let value = self.rules.call_override(
            "menu_allowed",
            &[
                character,
                npc,
                RuleValue::View(View::new(fields)),
                choice.map_or(RuleValue::Nil, |index| RuleValue::Int(index.into())),
            ],
        )?;
        crate::mall::refusal(&value)
    }

    fn refuse_menu_rule(
        &mut self,
        entity: EntityId,
        npc: EntityId,
        code: ItemCode,
        detail: Option<cs_proto::ItemDetail>,
    ) {
        if let Some(player) = self.residents.get_mut(&entity) {
            if player.npc_window() == Some((npc, NpcWindow::Menu)) {
                player.clear_npc_window();
            }
            player.output.send(
                Role::World,
                ServerMessage::NpcWindowClose(NpcWindowClose {
                    npc,
                    window: NpcWindow::Menu,
                    code: Some(code),
                    detail,
                }),
            );
        }
    }

    fn open_menu(&mut self, entity: EntityId, npc: EntityId, menu: u16) {
        let Some(row) = self
            .simulation
            .data
            .npc_menus
            .as_ref()
            .and_then(|table| table.get(u32::from(menu)))
        else {
            if let Some(player) = self.residents.get_mut(&entity) {
                if player.npc_window() == Some((npc, NpcWindow::Menu)) {
                    player.clear_npc_window();
                }
                player.send_window_close(npc, NpcWindow::Menu, Some(ItemCode::Unavailable));
            }
            return;
        };
        if let Some((code, detail)) = self.menu_refusal(entity, npc, menu, None) {
            self.refuse_menu_rule(entity, npc, code, detail);
            return;
        }
        let has_mall = match row.get("choices") {
            Some(Value::List(choices)) => choices.iter().any(|choice| {
                choice.record_fields().is_some_and(|mut fields| {
                    fields.any(|(key, value)| {
                        key == "action" && matches!(value, Value::Enum { name: "mall", .. })
                    })
                })
            }),
            _ => false,
        };
        self.set_npc_window(
            entity,
            npc,
            Window::Menu(menu),
            0,
            ServerMessage::NpcMenu(NpcMenu {
                npc,
                menu,
                mall_shown: has_mall.then_some(self.simulation.mall.enabled()),
            }),
        );
    }

    pub(in crate::zone) fn set_npc_window(
        &mut self,
        entity: EntityId,
        npc: EntityId,
        window: Window,
        stock_revision: u64,
        message: ServerMessage,
    ) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.replace_npc_window(npc, window.kind());
            player.inventory.window = Some(WindowSession {
                npc,
                window,
                stock_revision,
                #[cfg(feature = "test-hooks")]
                anywhere: false,
            });
            if matches!(window, Window::Shop(_) | Window::Repair(_)) {
                // ISV-041 (Q-2590): exact durability first, then `ShopOpen` or `RepairOpen`.
                player.send_exact_wear(&self.simulation.inventory);
            }
            player.output.send(Role::World, message);
        }
    }

    pub(in crate::zone) fn refuse_open(&self, entity: EntityId, npc: EntityId, window: NpcWindow) {
        if let Some(player) = self.residents.get(&entity) {
            player.send_window_close(npc, window, Some(ItemCode::Unavailable));
        }
    }

    fn open_service_window(
        &mut self,
        character: CharId,
        entity: EntityId,
        npc: EntityId,
        service: Option<u16>,
    ) {
        let result = service.ok_or(ItemCode::Unavailable).and_then(|service| {
            self.open_service(character, npc, service, true)
                .map_err(Into::into)
        });
        if let Err(code) = result
            && let Some(player) = self.residents.get(&entity)
        {
            player.send_window_close(npc, NpcWindow::Service, Some(code));
        }
    }

    /// Whether `npc` is a live NPC of the zone, at any distance.
    pub(super) fn npc_live(&self, npc: EntityId) -> bool {
        self.npcs.entities.get(&npc).is_some_and(|npc| npc.alive())
    }

    pub(in crate::zone) fn npc_in_range(&self, player: &Resident, npc: EntityId) -> bool {
        self.npcs.entities.get(&npc).is_some_and(|npc| {
            npc.alive()
                && distance(npc.position, player.spawn.position) <= self.simulation.inventory.npc_window_range
        })
    }

    pub(in crate::zone) fn checked_window(
        &self,
        player: &Resident,
        npc: EntityId,
        matches: impl FnOnce(Window) -> bool,
    ) -> Result<Window, ItemCode> {
        let session = player
            .inventory
            .window
            .as_ref()
            .filter(|session| session.npc == npc && matches(session.window))
            .ok_or(ItemCode::WrongState)?;
        if !self.npc_in_range(player, npc) {
            return Err(ItemCode::TooFar);
        }
        Ok(session.window)
    }

    pub(in crate::zone) fn tick_npc_windows(&mut self) {
        let check_range = self.tick_at >= self.next_npc_window_check;
        if check_range {
            self.next_npc_window_check = self.tick_at + Duration::from_secs(1);
        }
        self.tick_dialogues(check_range);
        for (&id, player) in &self.residents {
            if !player.frozen
                && player
                    .inventory
                    .window
                    .as_ref()
                    .is_some_and(|s| matches!(s.window, Window::Shop(_)))
            {
                // Revisions are shared across zone actors; views are refreshed by the owning zone.
                self.shop_viewers.push(id);
            }
        }
        if check_range {
            for (&id, player) in &self.residents {
                let Some((npc, _)) = player.npc_window() else {
                    continue;
                };
                let code = if !player.alive() {
                    ItemCode::Dead
                } else if player.inventory.trading() {
                    ItemCode::Trading
                } else if let Some(offer) = &player.warp_offer {
                    if offer.deadline > self.protection_clock() && self.warp_in_range(player, offer.source) {
                        continue;
                    }
                    ItemCode::TooFar
                } else if let Some(Window::Service {
                    object: Some(object), ..
                }) = player.inventory.window.as_ref().map(|session| session.window)
                {
                    if self.object_in_range(player, object) {
                        continue;
                    }
                    ItemCode::TooFar
                } else if let Some(storage) = &player.inventory.storage {
                    let Err(code) = self.validate_storage_session(player, storage) else {
                        continue;
                    };
                    code
                } else if self.npc_in_range(player, npc) {
                    continue;
                } else if player
                    .inventory
                    .window
                    .as_ref()
                    .is_some_and(WindowSession::anywhere)
                    && self.npc_live(npc)
                {
                    // Q-2248: a window opened with no NPC to stand by stays open at any
                    // distance; it still closes when its NPC is gone.
                    continue;
                } else {
                    ItemCode::TooFar
                };
                self.npc_windows_to_close.push((id, code));
            }
            for (id, code) in self.npc_windows_to_close.drain(..) {
                if let Some(player) = self.residents.get_mut(&id) {
                    player.close_npc_window(Some(code));
                }
            }
        }
        while let Some(id) = self.shop_viewers.pop() {
            self.refresh_shop_window(id, false);
        }
    }

    pub(in crate::zone) fn initial_npc_window_check() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }
}
