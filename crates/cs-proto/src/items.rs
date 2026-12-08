use crate::{
    ClientMessage, ItemCode, ItemResult, LootCloseReason, LootClosed, NpcWindow, NpcWindowClose,
    ServerMessage, ServiceResult, TradePhase, TradeReason, TradeState,
};

/// What the item handler does when a request reaches its dead-character check.
#[derive(Debug, Clone, PartialEq)]
pub enum DeadItemRequest {
    /// Continue the ordinary request checks.
    Continue,
    /// Drop the request without replying or closing the connection.
    Drop,
    /// Send this refusal to the requester.
    Reply(Box<ServerMessage>),
}

/// Classify an item request from a dead character (MSG-004, MSG-024, ISV-030).
///
/// Apply this after the place and serial checks where ISV-030 requires them.
/// The handler supplies which areas are bags (including extra bags), and whether
/// the resolved source instance's item has `use_dead`. Other ranges return `None`.
pub fn check_dead_item_request(
    request: &ClientMessage,
    is_bag_area: impl Fn(u8) -> bool,
    use_dead: bool,
) -> Option<DeadItemRequest> {
    use ClientMessage as C;
    use DeadItemRequest::{Continue, Drop, Reply};

    let reply = |message| Reply(Box::new(message));
    let dead = |seq| {
        reply(ServerMessage::ItemResult(ItemResult {
            seq,
            code: ItemCode::Dead,
            detail: None,
        }))
    };
    Some(match request {
        C::ItemMove(value) if is_bag_area(value.from.area) && is_bag_area(value.to.area) => Continue,
        C::ItemUse(_) if use_dead => Continue,
        C::InventoryRequest(_) | C::NpcWindowClose(_) | C::TradeCancel(_) => Continue,
        C::ItemMove(value) => dead(value.seq),
        C::ItemDestroy(value) => dead(value.seq),
        C::ItemUse(value) => dead(value.seq),
        C::ItemDrop(value) => dead(value.seq),
        C::MoneyMove(value) => dead(value.seq),
        C::LootTake(value) => dead(value.seq),
        C::ShopBuy(value) => dead(value.seq),
        C::ShopSell(value) => dead(value.seq),
        C::Repair(value) => dead(value.seq),
        C::TradeOffer(value) => dead(value.seq),
        C::SpendStatPoint(value) => dead(value.seq),
        C::LootOpen(value) => reply(ServerMessage::LootClosed(LootClosed {
            bundle: value.bundle,
            reason: LootCloseReason::NotAllowed,
        })),
        C::NpcMenuChoice(value) => reply(ServerMessage::NpcWindowClose(NpcWindowClose {
            npc: value.npc,
            window: NpcWindow::Menu,
            code: Some(ItemCode::Dead),
            detail: None,
        })),
        C::TradeAsk(_) => reply(ServerMessage::TradeState(TradeState {
            state: TradePhase::None,
            partner: None,
            decided_self: false,
            decided_partner: false,
            reason: Some(TradeReason::NotAllowed),
            detail: None,
        })),
        C::TradeAnswer(_) | C::TradeDecide(_) => Drop,
        C::ServiceRequest(value) => reply(ServerMessage::ServiceResult(ServiceResult {
            seq: value.seq,
            service: value.service,
            action: value.action,
            code: ItemCode::Dead,
            outcome: 0,
            result: None,
            detail: None,
        })),
        _ => return None,
    })
}
