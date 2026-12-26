//! Controls and placement rules shared by the NPC item windows.

use cs_formats::{strings::format::Value as Format, table::Value as Column};
use cs_profile::engine::items_ui::{CellRole, layouts::Cell as BoundCell};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    windows::{WindowId, WindowManager},
};

use crate::session::messages::{
    ClientMessage, EntityId, ItemCode, ItemDetail, ItemInst, NpcWindow, TradePhase,
};

use super::super::{
    Windows,
    core::{Cell, Core, Data, Notice, Place, Source},
    inventory::Effect,
    moves::{self, AreaKind},
};

pub(in crate::items) fn clicked(frame: &UiFrame, node: Option<NodeId>) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node: id } if Some(*id) == node))
}

pub(in crate::items) fn showing(ui: &WindowManager, id: WindowId) -> bool {
    ui.window(id).is_some_and(|window| window.accepts_input())
}

pub(in crate::items) fn close(core: &mut Core, ui: &mut WindowManager, id: WindowId, related_hand: bool) {
    core.cancel_window(ui, id);
    if core.count.as_ref().is_some_and(|count| count.owner == id) {
        core.close_count(ui, true);
    }
    if related_hand || core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
        core.return_hand();
    }
    ui.hide(id);
}

pub(in crate::items) fn close_message(npc: EntityId, window: NpcWindow) -> Effect {
    Effect::Send(ClientMessage::NpcWindowClose {
        npc,
        window,
        code: None,
        detail: None,
    })
}

/// IWN-065: a server close's refusal text, through IWN-014's lookup with the window's name in
/// place of the request (Q-1032).
pub(in crate::items) fn refusal_text(
    data: &Data<'_>,
    window: NpcWindow,
    code: Option<ItemCode>,
    detail: Option<&ItemDetail>,
) -> Option<String> {
    let code = code.filter(|code| *code != ItemCode::Ok)?;
    data.failure_text(window_name(window), code, detail)
}

/// The `NpcWindow` value in snake case, as IWN-065 scopes `items.code.<window>` (Q-1032).
pub(in crate::items) fn window_name(window: NpcWindow) -> Option<&'static str> {
    Some(match window {
        NpcWindow::Menu => "menu",
        NpcWindow::Shop => "shop",
        NpcWindow::Repair => "repair",
        NpcWindow::Storage => "storage",
        NpcWindow::Service => "service",
        NpcWindow::Quests => "quests",
        NpcWindow::StatReset => "stat_reset",
        NpcWindow::Warp => "warp",
        NpcWindow::War => "war",
        NpcWindow::SaleBoard => "sale_board",
        _ => return None,
    })
}

pub(in crate::items) fn notice(core: &mut Core, text: Option<String>, colour: u32) {
    if let Some(text) = text {
        core.notices.push(Notice { text, colour });
    }
}

pub(in crate::items) fn page(
    windows: &Windows,
    ui: &mut WindowManager,
    data: &Data<'_>,
    name: &str,
    index: u8,
    total: u8,
) {
    let args = [
        ("page", Format::UInt(u64::from(index) + 1)),
        ("pages", Format::UInt(total.into())),
    ];
    windows.set_text(
        ui,
        name,
        "string_page",
        data.text("items.shop.page", &args)
            .unwrap_or_else(|| format!("{} / {total}", u16::from(index) + 1)),
    );
}

pub(in crate::items) fn page_button(
    windows: &Windows,
    ui: &WindowManager,
    frame: &UiFrame,
    name: &str,
) -> i16 {
    i16::from(clicked(frame, windows.control(ui, name, "btn_page_down")))
        - i16::from(clicked(frame, windows.control(ui, name, "btn_page_up")))
}

pub(in crate::items) fn step(page: &mut u8, total: u8, delta: i16, core: &mut Core, id: WindowId) {
    let next = (i16::from(*page).saturating_add(delta)).clamp(0, i16::from(total.saturating_sub(1))) as u8;
    if next != *page {
        *page = next;
        if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
            core.return_hand();
        }
    }
}

pub(in crate::items) fn cells(
    ui: &WindowManager,
    windows: &Windows,
    data: &Data<'_>,
    core: &Core,
    name: &str,
    source: impl Fn(&BoundCell) -> Option<Source>,
) -> Vec<Cell> {
    let Some(window) = windows.id(name) else {
        return Vec::new();
    };
    let Some(bindings) = windows.bindings(name) else {
        return Vec::new();
    };
    let areas = core.copy.areas(data);
    bindings
        .cells
        .iter()
        .filter_map(|cell| {
            let source = if cell.role == CellRole::Inv {
                let area = areas
                    .iter()
                    .find(|area| area.kind == AreaKind::Bag && area.matches_reference(&cell.area))?;
                area.has_place(data, cell.index)
                    .then_some(Source::Place((area.id, cell.index)))?
            } else {
                source(cell)?
            };
            Some(Cell {
                window,
                node: windows.node(ui, name, &cell.control)?,
                count: cell.count.as_ref().and_then(|path| windows.node(ui, name, path)),
                source,
                role: cell.role,
            })
        })
        .collect()
}

pub(in crate::items) fn target(
    core: &Core,
    data: &Data<'_>,
    area: u8,
    hovered: Option<u16>,
    item: &ItemInst,
    allow_merge: bool,
) -> Option<Place> {
    let areas = core.copy.areas(data);
    let area = areas.iter().find(|candidate| candidate.id == area)?;
    let places = &core.copy.slots;
    let in_area = |index| (area.id, index);
    if allow_merge
        && moves::stack_max(data, item) > 1
        && !(area.kind == AreaKind::Storage && data.context(item, "storage").flagged("no_store_merge"))
        && let Some((&at, _)) = places
            .range(in_area(0)..in_area(area.size))
            .find(|(_, other)| moves::same_item(item, other))
    {
        return Some(at);
    }
    let empty = |at: &Place| !places.contains_key(at);
    hovered
        .filter(|&index| area.has_place(data, index))
        .map(in_area)
        .filter(empty)
        .or_else(|| {
            (0..area.size)
                .map(in_area)
                .find(|at| empty(at) && moves::accepts(data, area, *at, item, places))
        })
}

pub(in crate::items) fn item_name(data: &Data<'_>, item: u32) -> String {
    if let Some(cs_world::items::ItemValue::Text(id)) = data.item(item).and_then(|view| view.get("name")) {
        data.text(id, &[]).unwrap_or_default()
    } else {
        String::new()
    }
}

pub(in crate::items) fn money_max(data: &Data<'_>) -> u64 {
    // TODO(engine #9, ISV-022): use the typed item-server option when available.
    data.profile
        .int("inventory.money_max")
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(1_000_000_000_000)
}

pub(in crate::items) fn ready(core: &mut Core, data: &Data<'_>) -> bool {
    let code = if data.player.dead {
        ItemCode::Dead
    } else if core.copy.trade_phase == Some(TradePhase::Open) {
        ItemCode::Trading
    } else {
        return true;
    };
    core.fail(data, code);
    false
}

pub(in crate::items) fn request(
    core: &mut Core,
    owner: WindowId,
    other: Option<WindowId>,
    sound: Option<String>,
    make: impl FnOnce(u16) -> ClientMessage,
) -> Effect {
    let seq = core.sequence();
    let windows = std::iter::once(owner)
        .chain(other.filter(|other| *other != owner))
        .collect();
    Effect::WindowRequest {
        message: make(seq),
        windows,
        seq,
        sound,
    }
}

pub(in crate::items) fn currency_stat(data: &Data<'_>, currency: u8) -> Option<u16> {
    let row = data.tables.get("currencies")?.get(u32::from(currency))?;
    let Column::UInt(stat) = row.get("stat")? else {
        return None;
    };
    u16::try_from(stat).ok()
}

#[cfg(test)]
mod q1032_tests {
    use super::*;

    #[test]
    fn q1032_window_names_are_snake_case() {
        let windows = [
            NpcWindow::Menu,
            NpcWindow::Shop,
            NpcWindow::Repair,
            NpcWindow::Storage,
            NpcWindow::Service,
            NpcWindow::Quests,
            NpcWindow::StatReset,
            NpcWindow::Warp,
            NpcWindow::War,
            NpcWindow::SaleBoard,
        ];
        assert_eq!(
            windows.map(window_name),
            [
                "menu",
                "shop",
                "repair",
                "storage",
                "service",
                "quests",
                "stat_reset",
                "warp",
                "war",
                "sale_board"
            ]
            .map(Some)
        );
    }
}

#[cfg(test)]
mod hud_170_tests {
    use std::collections::BTreeMap;

    use cs_formats::strings::Catalog;
    use cs_profile::{
        Profile,
        engine::{
            engine_tables,
            items_ui::{Options, Rows},
            profile_schema,
        },
    };

    use super::*;
    use crate::items::core::Player;

    /// HUD-170 (Q-2308): an NPC item window refuses a dead character (`Dead`) whatever HP it was last told, and does
    /// not take a last-told HP of 0 for death.
    #[test]
    fn hud_170_q2308_a_dead_character_is_refused_whatever_hp_it_was_last_told() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let tables = BTreeMap::new();
        let catalog = Catalog::new("en").unwrap();
        let rows = Rows::from_profile(&profile);
        let options = Options::from_profile(&profile);
        let ready_with = |hp, dead| {
            let player = Player {
                hp,
                dead,
                ..Player::default()
            };
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            ready(&mut Core::default(), &data)
        };
        assert!(!ready_with(40, true), "dead, last told 40 HP");
        assert!(!ready_with(0, true), "dead, last told 0 HP");
        assert!(ready_with(40, false), "alive");
        assert!(ready_with(0, false), "alive, last told 0 HP");
    }
}
