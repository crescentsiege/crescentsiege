use cs_proto::{EntityId, ItemCode, SaleKind, ServerMessage};
use cs_script::Value;
use cs_storage::{CharId, ItemLogEntry, ItemLogKind, ItemParty, ItemTransfer};
use tokio::sync::oneshot;

use crate::inventory::{ItemError, ItemOutcome, log};
use crate::login::now;
use crate::world::board::Request;
use crate::zone::{Resident, Zone, ZoneSession};

use super::{TransferReply, trade::remote, windows::Window};

pub(in crate::zone) type Routed = Result<Option<Box<remote::Ask>>, ItemCode>;
pub(in crate::zone) type Reply = oneshot::Sender<Routed>;

pub(super) struct Write {
    entity: EntityId,
    seq: u16,
    kind: SaleKind,
    post: u32,
    register: bool,
    done: Reply,
}

pub(super) fn audit(player: &Resident, post: u32, fee: u64) -> ItemLogEntry {
    let mut row = log(&player.character, ItemLogKind::Fee, None, fee, false, now());
    row.to = Some(ItemParty::SalePost(u64::from(post)));
    row
}

impl Zone {
    pub(super) fn open_sale_board(&mut self, entity: EntityId, npc: EntityId, kind: SaleKind) {
        let Some(board) = self.simulation.board(self.world) else {
            return;
        };
        let online = self.simulation.board_sessions(self.world);
        let list = {
            let mut posts = board.posts();
            posts.prune(|id| online.contains_key(&id));
            posts.page(&self.simulation.board_settings, kind, 0, true, Some(npc))
        };
        // The menu choice replaces the menu in the client.
        if let Some(player) = self.residents.get_mut(&entity) {
            player.clear_npc_window();
        }
        self.set_npc_window(
            entity,
            npc,
            Window::SaleBoard,
            0,
            ServerMessage::SaleBoardList(list),
        );
    }

    pub(in crate::zone) fn sale_board_request(&mut self, character: CharId, request: Request, done: Reply) {
        let Some(player) = self.resident_in_zone(character) else {
            let _ = done.send(Err(ItemCode::NotAllowed));
            return;
        };
        let entity = player.spawn.id;
        let seq = request.seq();
        let npc = match self.check_sale_board(entity, &request) {
            Ok(npc) => npc,
            Err(code) => {
                self.send_item_result(entity, seq, code, None);
                let _ = done.send(Ok(None));
                return;
            }
        };
        let result = self.plan_board_request(entity, request, npc);
        match result {
            Ok(Action::Write {
                plan,
                kind,
                post,
                register,
            }) => {
                self.begin_item_transfer_with(
                    plan,
                    TransferReply::Board(Write {
                        entity,
                        seq,
                        kind,
                        post,
                        register,
                        done,
                    }),
                );
            }
            Ok(Action::Trade(ask)) => {
                let _ = done.send(Ok(Some(ask)));
            }
            outcome => {
                self.send_item_result(entity, seq, outcome.err().unwrap_or(ItemCode::Ok), None);
                let _ = done.send(Ok(None));
            }
        }
    }

    fn check_sale_board(
        &mut self,
        entity: EntityId,
        request: &Request,
    ) -> Result<Option<EntityId>, ItemCode> {
        let settings = &self.simulation.board_settings;
        if !settings.enabled {
            return Err(ItemCode::Unavailable);
        }
        let player = self.residents.get(&entity).ok_or(ItemCode::Unavailable)?;
        let npc = sale_window(player);
        let dead_trade = matches!(request, Request::Trade(_)) && !player.alive();
        let invalid = npc.and_then(|npc| {
            if !player.alive() {
                Some(ItemCode::Dead)
            } else if player.inventory.trading() {
                Some(ItemCode::Trading)
            } else if !self.npc_in_range(player, npc) {
                Some(ItemCode::TooFar)
            } else {
                None
            }
        });
        if let Some(code) = invalid
            && let Some(player) = self.residents.get_mut(&entity)
        {
            player.close_npc_window(Some(code));
        }
        if dead_trade {
            return Err(ItemCode::Dead);
        }
        let npc = npc.filter(|_| invalid.is_none());
        if npc.is_none() && !settings.anywhere {
            return Err(ItemCode::NotAllowed);
        }
        let player = self.residents.get(&entity).ok_or(ItemCode::Unavailable)?;
        let character = crate::zone::rules::CharacterRuleInput::live(
            &player.character,
            &player.rule_stats.base,
            player.spawn.form,
            player.spawn.state,
            player.rule_stats.equipment.clone(),
            player.rule_stats.inventory_profile.as_deref(),
        )
        .for_player_rule(&player.rule_stats)
        .into_value();
        let args = [character, Value::enum_name(request.name())];
        if !crate::zone::rules::item_rule(Some(&self.rules), "sale_board_allowed", &args)
            .and_then(|value| value.as_bool().or_else(|| value.field("allowed")?.as_bool()))
            .unwrap_or(false)
        {
            return Err(ItemCode::NotAllowed);
        }
        Ok(npc)
    }

    fn plan_board_request(
        &self,
        entity: EntityId,
        request: Request,
        npc: Option<EntityId>,
    ) -> Result<Action, ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Unavailable)?;
        let board = self.simulation.board(self.world).ok_or(ItemCode::Unavailable)?;
        let settings = &self.simulation.board_settings;
        let online = self.simulation.board_sessions(self.world);
        let mut posts = board.posts();
        let trade_post = if let Request::Trade(value) = &request {
            Some(
                posts.trade_target(value.kind, value.post, player.character.id, |id| {
                    online.contains_key(&id)
                }),
            )
        } else {
            posts.prune(|id| online.contains_key(&id));
            None
        };
        match request {
            Request::Query(value) => {
                player.session.send_party(ServerMessage::SaleBoardList(
                    posts.page(settings, value.kind, value.page, value.open, npc),
                ));
                Ok(Action::Query)
            }
            Request::Register(value) => {
                let kind = value.kind;
                let fee = settings.fee(kind);
                let post = posts.reserve(
                    settings,
                    value,
                    player.character.id,
                    player.character.name.clone(),
                    player.character.state.money,
                )?;
                if fee
                    > player
                        .character
                        .state
                        .money
                        .saturating_sub(player.inventory.reserved_money())
                {
                    posts.remove(kind, post);
                    return Err(ItemCode::Busy);
                }
                let plan = self.world_fee(player, fee, Some(audit(player, post, fee)));
                Ok(Action::Write {
                    plan,
                    kind,
                    post,
                    register: true,
                })
            }
            Request::Remove(value) => {
                let post = posts.get(value.kind, value.post).ok_or(ItemCode::Stale)?;
                if post.owner != player.character.id.0 && player.gm_level.as_u8() < settings.gm_level {
                    return Err(ItemCode::NotAllowed);
                }
                let plan = ItemTransfer {
                    quests: Default::default(),
                    characters: Vec::new(),
                    storage: None,
                    log: vec![audit(player, value.post, 0)],
                };
                Ok(Action::Write {
                    plan,
                    kind: value.kind,
                    post: value.post,
                    register: false,
                })
            }
            Request::Trade(value) => {
                let owner = trade_post.ok_or(ItemCode::Stale)??;
                let target = online.get(&owner).ok_or(ItemCode::Unavailable)?;
                if value.fee != settings.trade_fee {
                    return Err(ItemCode::PriceChanged);
                }
                if player.character.state.money < value.fee {
                    return Err(ItemCode::NotEnoughMoney);
                }
                Ok(Action::Trade(Box::new(remote::Ask {
                    asker: player.session.clone(),
                    target: target.clone(),
                    fee: value.fee,
                    post: value.post,
                    npc,
                })))
            }
        }
    }

    pub(super) fn finish_board_write(&mut self, write: Write, outcome: ItemOutcome<()>) {
        let Write {
            entity,
            seq,
            kind,
            post,
            register,
            done,
        } = write;
        let code = match (self.simulation.board(self.world), outcome) {
            (Some(board), Ok(())) => {
                let settings = &self.simulation.board_settings;
                let mut posts = board.posts();
                let page = if register {
                    posts.publish(settings, kind, post)
                } else {
                    posts.remove(kind, post);
                    0
                };
                if let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) {
                    let npc = sale_window(player);
                    player.session.send_party(ServerMessage::SaleBoardList(
                        posts.page(settings, kind, page, false, npc),
                    ));
                }
                ItemCode::Ok
            }
            (Some(board), Err(error)) => {
                if register {
                    board.posts().remove(kind, post);
                }
                error.into()
            }
            (None, _) => ItemError::Other.into(),
        };
        self.send_item_result(entity, seq, code, None);
        let _ = done.send(Ok(None));
    }
}

/// The NPC of the character's board session, if it has one.
pub(in crate::zone::inventory) fn sale_window(player: &Resident) -> Option<EntityId> {
    player
        .inventory
        .window
        .as_ref()
        .filter(|window| window.window == Window::SaleBoard)
        .map(|window| window.npc)
}

enum Action {
    Query,
    Write {
        plan: ItemTransfer,
        kind: SaleKind,
        post: u32,
        register: bool,
    },
    Trade(Box<remote::Ask>),
}

pub(crate) async fn dispatch(
    simulation: &crate::zone::Simulation,
    world: cs_storage::WorldId,
    player: &ZoneSession,
    request: Request,
) -> Option<ItemCode> {
    let Some(board) = simulation.board(world) else {
        return Some(ItemCode::Unavailable);
    };
    // Registers, removals and remote trades keep their world-wide order across their fee writes. A query is
    // built from the in-memory board with no storage I/O (BLS-008), so it never waits behind another player's
    // pending write: reserved posts stay hidden from pages until their fee write publishes them.
    let _order = if matches!(request, Request::Query(_)) {
        None
    } else {
        Some(board.requests.lock().await)
    };
    let Some(zone) = player
        .resident_key()
        .and_then(|zone| simulation.zone_at(world, zone))
    else {
        return Some(ItemCode::NotAllowed);
    };
    match zone.sale_board_request(player.char_id, request).await {
        Ok(Ok(Some(ask))) => Some(remote::ask(simulation, world, *ask).await),
        Ok(Ok(None)) => None,
        Ok(Err(code)) => Some(code),
        Err(_) => Some(ItemCode::NotAllowed),
    }
}
