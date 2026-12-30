//! The load bots' optional repair step (`--repair`, engine #240): after some strikes of its own a
//! bot walks to a repair NPC, opens its repair window through the NPC's menu and repairs each
//! item its copy shows worn, at the price it works out from that copy as a client does (ISV-064,
//! ISV-140's default `repair_price`). The server tells the owner the exact durability before
//! `RepairOpen` (ISV-041, Q-2590), so every repair should be `ok`; refusals are counted by code.
//! Off by default: without `--repair` nothing here runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{
    ClientMessage, EntityId, Interact, ItemCode, ItemInst, NpcMenuChoice, NpcWindow, NpcWindowClose, Pos,
    Repair, ServerMessage,
};

use crate::walk::Tally;

/// How near the bot walks to the repair NPC before it asks for the menu: within the smallest
/// `npc.window_range` (1 m).
pub const REPAIR_REACH: f32 = 0.8;
/// How long the bot waits for each answer of the step before it gives the repair up.
pub const REPAIR_WAIT: Duration = Duration::from_secs(10);

/// `--repair <strikes>:<template>:<choice>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairPlan {
    /// Strikes of its own between repairs.
    pub strikes: u64,
    /// The template of the NPC whose menu opens the repair window.
    pub npc: u32,
    /// The zero-based index of the menu choice that opens it (hidden rows count, ISV-060).
    pub choice: u8,
}

/// The inputs of ISV-140's default `repair_price` from the release: per item number its `price`
/// and `durability_max` as the server's catalog resolves them, and `repair.divisor`.
pub struct RepairBook {
    divisor: u64,
    items: Box<dyn Fn(u32) -> Option<(u64, u32)> + Send + Sync>,
}

impl std::fmt::Debug for RepairBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepairBook")
            .field("divisor", &self.divisor)
            .finish_non_exhaustive()
    }
}

impl RepairBook {
    /// A book with `repair.divisor` (0 is taken as the default 2, as the server does) and `items`
    /// giving an item number's price and durability maximum.
    pub fn new(divisor: u64, items: impl Fn(u32) -> Option<(u64, u32)> + Send + Sync + 'static) -> Self {
        Self {
            divisor: if divisor == 0 { 2 } else { divisor },
            items: Box::new(items),
        }
    }

    /// ⌈price × (M − durability) ÷ M × percent ÷ 100 ÷ divisor⌉ for `item` as the bot holds it.
    /// `None` when there is nothing to pay for: an unknown item, no durability maximum, at or
    /// above it, a price of 0 (the client sends nothing then) or one too large for the request.
    pub fn quote(&self, item: &ItemInst, percent: u16) -> Option<u64> {
        let (price, max) = (self.items)(item.item)?;
        let missing = max.checked_sub(item.durability).filter(|&missing| missing > 0)?;
        let numerator = u128::from(price) * u128::from(missing) * u128::from(percent);
        let denominator = u128::from(max) * 100 * u128::from(self.divisor);
        u64::try_from(numerator.div_ceil(denominator))
            .ok()
            .filter(|&price| price > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// Striking until the plan's strikes have landed.
    Striking,
    /// Walking to the NPC.
    Walking(EntityId),
    /// `Interact` sent; waiting for the NPC's menu.
    Asked(EntityId),
    /// The repair choice sent; waiting for `RepairOpen`.
    Chosen(EntityId),
    /// `Repair` requests sent and not yet answered, by `seq`.
    Repairing(EntityId, BTreeSet<u16>),
}

/// What the walker does for the repair step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Nothing: it fights as without `--repair`.
    Nothing,
    /// A repair is due: it walks to the nearest NPC of this template it sees.
    Find(u32),
    /// It walks to this NPC, and asks it once within [`REPAIR_REACH`] ([`Repairer::reached`]).
    Walk(EntityId),
    /// It stands and waits for the server's answer.
    Wait,
}

/// One bot's repair step and its copy of its items.
#[derive(Debug)]
pub struct Repairer {
    plan: RepairPlan,
    book: Option<Arc<RepairBook>>,
    strikes: u64,
    /// The bot's carried places as the server last sent them.
    copy: BTreeMap<(u8, u16), ItemInst>,
    stage: Stage,
    /// When the stage began.
    since: Duration,
    seq: u16,
}

impl Repairer {
    pub fn new(plan: RepairPlan) -> Self {
        Self {
            plan,
            book: None,
            strikes: 0,
            copy: BTreeMap::new(),
            stage: Stage::Striking,
            since: Duration::ZERO,
            seq: 0,
        }
    }

    pub fn set_book(&mut self, book: Arc<RepairBook>) {
        self.book = Some(book);
    }

    /// The bot's copy of the item at `place`.
    pub fn held(&self, place: (u8, u16)) -> Option<&ItemInst> {
        self.copy.get(&place)
    }

    /// What the walker does now, after giving up a stage that has waited [`REPAIR_WAIT`].
    pub fn need(&mut self, now: Duration, tally: &mut Tally) -> Need {
        if self.stage != Stage::Striking && now.saturating_sub(self.since) >= REPAIR_WAIT {
            self.give_up(tally, "no answer in time");
        }
        match &self.stage {
            Stage::Striking if self.strikes >= self.plan.strikes => Need::Find(self.plan.npc),
            Stage::Striking => Need::Nothing,
            Stage::Walking(npc) => Need::Walk(*npc),
            _ => Need::Wait,
        }
    }

    /// Starts walking to `npc` for a due repair.
    pub fn walk(&mut self, npc: EntityId, now: Duration) {
        self.stage = Stage::Walking(npc);
        self.since = now;
    }

    /// The bot stands within reach of `npc`: it asks for the NPC's menu.
    pub fn reached(&mut self, npc: EntityId, now: Duration, out: &mut Vec<ClientMessage>) {
        out.push(ClientMessage::Interact(Interact { target: npc }));
        self.stage = Stage::Asked(npc);
        self.since = now;
    }

    /// Ends the step with an error: the bot fights again and tries after its next strikes.
    pub fn give_up(&mut self, tally: &mut Tally, why: &str) {
        tally.errors.push(format!("repair: {why}"));
        self.reset();
    }

    fn reset(&mut self) {
        self.stage = Stage::Striking;
        self.strikes = 0;
    }

    fn close(&mut self, npc: EntityId, out: &mut Vec<ClientMessage>) {
        out.push(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::Repair,
            code: None,
            detail: None,
        }));
        self.reset();
    }

    /// Applies one server message at `now`: the copy, its own strikes, and the step's answers.
    pub fn apply(
        &mut self,
        me: EntityId,
        message: &ServerMessage,
        now: Duration,
        out: &mut Vec<ClientMessage>,
        tally: &mut Tally,
    ) {
        match message {
            ServerMessage::Inventory(inventory) => {
                self.copy = inventory
                    .slots
                    .iter()
                    .map(|slot| ((slot.pos.area, slot.pos.index), slot.inst.clone()))
                    .collect();
            }
            ServerMessage::InventoryUpdate(update) => {
                for change in &update.changes {
                    let place = (change.pos.area, change.pos.index);
                    match &change.inst {
                        Some(item) => self.copy.insert(place, item.clone()),
                        None => self.copy.remove(&place),
                    };
                }
            }
            ServerMessage::AttackResult(result) if result.attacker == me => self.strikes += 1,
            // The server ends the session on these (ISV-060): the bot tries again later.
            ServerMessage::Death(death) if death.id == me => self.stage = Stage::Striking,
            ServerMessage::ZoneChange(_) | ServerMessage::Teleport(_) => self.stage = Stage::Striking,
            ServerMessage::NpcMenu(menu) if self.stage == Stage::Asked(menu.npc) => {
                out.push(ClientMessage::NpcMenuChoice(NpcMenuChoice {
                    npc: menu.npc,
                    menu: menu.menu,
                    choice: self.plan.choice,
                }));
                self.stage = Stage::Chosen(menu.npc);
                self.since = now;
            }
            ServerMessage::RepairOpen(open) if self.stage == Stage::Chosen(open.npc) => {
                self.repair_all(open.npc, open.price_percent, now, out);
            }
            ServerMessage::ItemResult(result) => {
                let Stage::Repairing(npc, pending) = &mut self.stage else {
                    return;
                };
                if !pending.remove(&result.seq) {
                    return;
                }
                if result.code == ItemCode::Ok {
                    tally.repairs += 1;
                } else {
                    tally.errors.push(format!("repair refused: {:?}", result.code));
                }
                if pending.is_empty() {
                    let npc = *npc;
                    self.close(npc, out);
                }
            }
            ServerMessage::NpcWindowClose(close) => {
                let npc = match &self.stage {
                    Stage::Asked(npc) | Stage::Chosen(npc) | Stage::Repairing(npc, _) => *npc,
                    Stage::Striking | Stage::Walking(_) => return,
                };
                if close.npc == npc {
                    self.give_up(tally, &format!("the window closed ({:?})", close.code));
                }
            }
            _ => {}
        }
    }

    /// `Repair` for each item of the copy below its maximum, at the price worked out from the copy.
    fn repair_all(&mut self, npc: EntityId, percent: u16, now: Duration, out: &mut Vec<ClientMessage>) {
        let mut pending = BTreeSet::new();
        if let Some(book) = &self.book {
            for (&(area, index), item) in &self.copy {
                let Some(price) = book.quote(item, percent) else {
                    continue;
                };
                self.seq = self.seq.wrapping_add(1);
                out.push(ClientMessage::Repair(Repair {
                    seq: self.seq,
                    npc,
                    at: Pos { area, index },
                    serial: item.serial,
                    price,
                }));
                pending.insert(self.seq);
            }
        }
        if pending.is_empty() {
            self.close(npc, out);
        } else {
            self.stage = Stage::Repairing(npc, pending);
            self.since = now;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn isv_064_the_default_repair_price_from_the_copy() {
        let book = RepairBook::new(2, |item| (item == 7).then_some((51, 100)));
        let item = |item, durability| ItemInst {
            serial: 1,
            item,
            count: 1,
            durability,
            state: 0,
            expires: None,
            props: Vec::new(),
        };
        // ⌈51 × 40 ÷ 100 × 150 ÷ 100 ÷ 2⌉ = ⌈15.3⌉, as the server's default (ISV-064).
        assert_eq!(book.quote(&item(7, 60), 150), Some(16));
        assert_eq!(book.quote(&item(7, 0), 150), Some(39));
        // Nothing to pay for: at or above the maximum, an unknown item.
        assert_eq!(book.quote(&item(7, 100), 150), None);
        assert_eq!(book.quote(&item(7, 140), 150), None);
        assert_eq!(book.quote(&item(8, 10), 150), None);
        // A divisor of 0 is the default 2.
        assert_eq!(
            RepairBook::new(0, |_| Some((51, 100))).quote(&item(7, 60), 150),
            Some(16)
        );
    }
}
