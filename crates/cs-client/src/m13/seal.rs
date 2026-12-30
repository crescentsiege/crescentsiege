//! Character selection, item staging, and bound-item inspection (IXC-040 to IXC-051).

use std::collections::{BTreeMap, HashMap};

use cs_formats::{
    strings::format::{Formatter, Value},
    table,
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{items_ui::CellRole, ui_bindings::Kind as BindingKind},
};
use cs_ui::{
    BoxAnswer, UiFrame,
    input::{CursorPosition, NamedKey},
    windows::WindowId,
};

use crate::{
    items::{
        core::{self, Cell, Gesture, Place, Source},
        moves::AreaKind,
        tooltip::Kind,
    },
    session::{
        m13::{ClientMessage as Request, FeatureWindow, SealCandidate, SealMode, SealRecord},
        messages::{ClientMessage, ItemCode, ItemDetail, ItemInst, ServerMessage},
    },
};

use super::{
    field,
    merchant_ui::{Effect, Hovered, Ui, field_int, key, listing, submitted},
    paths, string,
};

pub(super) const NAME: &str = "char_seal";
pub(super) const ITEMS: &str = "char_seal_items";
pub(super) const INFO: &str = "char_seal_info";
/// The merchant icon index of the `ixc.seal.info.single_cell` control (Q-2010), past every `places` index.
const SINGLE_CELL: u16 = u16::MAX;
pub(super) const CONFIRM: &str = "ixc.seal.confirm";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    Start,
    Pick,
    Code,
    Release,
}

impl Panel {
    fn path(self) -> &'static str {
        match self {
            Self::Start => "base_start",
            Self::Pick => "base_pick",
            Self::Code => "base_code",
            Self::Release => "base_release",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputItem {
    at: Place,
    serial: u64,
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    List(SealMode, InputItem),
    Bind,
    Release,
    Info(u64),
}

#[derive(Debug, Default)]
pub(super) struct Seal {
    panel: Option<Panel>,
    mode: Option<SealMode>,
    staged: Option<InputItem>,
    listed: Option<InputItem>,
    candidates: Vec<SealCandidate>,
    selected: Option<u8>,
    pending: Option<(u16, Operation)>,
    info_pending: Option<(u16, Operation)>,
    info_serial: Option<u64>,
    info_after: f64,
    pub(super) records: HashMap<u64, SealRecord>,
    pub(super) item_cells: Vec<Cell>,
    pub(super) info_cells: Vec<Cell>,
}

impl Seal {
    pub(super) fn open(&mut self, ui: &mut Ui<'_, '_>) {
        self.close(ui);
        self.show_panel(ui, Panel::Start);
        let intro = ui
            .data
            .profile
            .str("ixc.seal.intro")
            .unwrap_or("ixc.seal.intro_text");
        if let Some(value) = ui.data.text(intro, &[]) {
            ui.set_text(NAME, "base_start/text_intro", value);
        }
    }

    fn show_panel(&mut self, ui: &mut Ui<'_, '_>, panel: Panel) {
        if ui.control(NAME, panel.path()).is_some() && ui.show(NAME) {
            self.panel = Some(panel);
            for other in [Panel::Start, Panel::Pick, Panel::Code, Panel::Release] {
                ui.set_shown(NAME, other.path(), panel == other);
            }
        }
    }

    fn close(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some((seq, _)) = self.pending.take() {
            ui.core.finish_merchant_request(ui.windows, seq);
            ui.retire(seq);
        }
        self.panel = None;
        self.listed = None;
        self.candidates.clear();
        self.selected = None;
        self.close_items(ui);
        if let (Some(window), Some(entry)) = (ui.id(NAME), ui.control(NAME, "base_code/edit_code")) {
            ui.edit(
                window,
                entry,
                String::new(),
                false,
                ui.data.profile.int("ixc.seal.code_max").unwrap_or(32) as u16,
            );
        }
        ui.hide(NAME);
    }

    fn close_items(&mut self, ui: &mut Ui<'_, '_>) {
        self.mode = None;
        self.staged = None;
        self.item_cells.clear();
        ui.hide(ITEMS);
        ui.effects.push(Effect::Dismiss(CONFIRM));
        if let Some(id) = ui.id(ITEMS) {
            if ui.core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
                ui.core.return_hand();
            }
            ui.core.set_merchant_icons(id, BTreeMap::new());
        }
    }

    fn start(&mut self, ui: &mut Ui<'_, '_>, mode: SealMode) {
        if ui.show(ITEMS) {
            ui.hide(NAME);
            self.panel = None;
            self.mode = Some(mode);
            self.staged = None;
            self.refresh_items(ui);
        }
    }

    pub(super) fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some((seq, operation)) = self.pending
            && !ui.core.pending(seq)
        {
            self.pending = None;
            ui.retire(seq);
            if let Operation::List(mode, _) = operation
                && self.panel.is_none()
            {
                self.start(ui, mode);
            }
        }
        if let Some((seq, _)) = self.info_pending
            && !ui.core.pending(seq)
        {
            self.info_pending = None;
            ui.retire(seq);
        }
        if self.panel.is_some() && !ui.visible(NAME) {
            self.close(ui);
        }
        if self.mode.is_some() {
            if ui.visible(ITEMS) {
                self.refresh_items(ui);
            } else {
                self.close_items(ui);
            }
        }
        self.mark_slot(ui);
    }

    fn refresh_items(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(window) = ui.id(ITEMS) else { return };
        let profile = ui.data.profile;
        let config = profile.get("ixc.cells.char_seal_items");
        let bag = ui
            .core
            .copy
            .areas(&ui.data)
            .into_iter()
            .find(|area| area.kind == AreaKind::Bag);
        self.staged = self.staged.filter(|item| carried(ui, *item).is_some());
        let config_paths = |role| paths(config.and_then(|row| field(row, role)), None);
        let counts: Vec<_> = config_paths("copy_counts").collect();
        self.item_cells = config_paths("copy")
            .enumerate()
            .filter_map(|(index, path)| {
                let index = index as u16;
                let area = bag.as_ref()?;
                let at = (area.id, index);
                Some(Cell {
                    window,
                    node: ui.control_as(ITEMS, path, BindingKind::Area)?,
                    count: counts
                        .get(usize::from(index))
                        .and_then(|path| ui.control_as(ITEMS, path, BindingKind::Text)),
                    role: CellRole::Copy,
                    source: if self.staged.is_some_and(|item| item.at == at) {
                        Source::Merchant(window, index)
                    } else {
                        Source::Place(at)
                    },
                })
            })
            .collect();
        let mut icons = BTreeMap::new();
        if let Some(node) = ui.control_as(ITEMS, "area_input", BindingKind::Area) {
            if let Some(item) = self.staged.and_then(|item| carried(ui, item)) {
                icons.insert(u16::MAX, item);
            }
            self.item_cells.push(Cell {
                window,
                node,
                count: None,
                role: CellRole::Copy,
                source: Source::Merchant(window, u16::MAX),
            });
        }
        ui.core.set_merchant_icons(window, icons);
        for cell in &self.item_cells {
            ui.core.refresh_cell(ui.windows, &ui.data, cell);
        }
        // IXC-042: `{money}` shows the bag copy's money grouped as IWN-008 does; a typed slot such as
        // `{money:int:grouped}` formats the number (STR-010).
        let format = profile.str("ixc.seal.money_format").unwrap_or("ixc.seal.money");
        let copy = &ui.core.copy;
        let shown = ui.data.carried_money(copy);
        let money = if copy.money_known {
            Value::Shown {
                text: &shown,
                number: copy.money,
            }
        } else {
            Value::Blank
        };
        ui.set_text(
            ITEMS,
            "text_money",
            ui.data.text(format, &[("money", money)]).unwrap_or_default(),
        );
    }

    fn place(&mut self, ui: &mut Ui<'_, '_>, at: Place, item: &ItemInst) {
        let Some(mode) = self.mode else { return };
        if let Some(row) = ui
            .data
            .profile
            .list("ixc.seal.refused_states")
            .unwrap_or_default()
            .iter()
            .find(|row| field_int(row, "state") == Some(item.state.into()))
        {
            if let Some(id) = field(row, "text").and_then(string) {
                ui.line(id, field_int(row, "colour").unwrap_or(0xffff0000) as u32);
            }
        } else if eligible(ui.data.profile, mode, item.item) {
            self.staged = Some(InputItem {
                at,
                serial: item.serial,
            });
            self.refresh_items(ui);
        }
    }

    pub(super) fn answer(&mut self, ui: &mut Ui<'_, '_>, answer: BoxAnswer) {
        if answer != BoxAnswer::Yes || !ui.visible(ITEMS) || self.pending.is_some() {
            return;
        }
        if let (Some(mode), Some(item), Some(window)) = (self.mode, self.staged, ui.id(ITEMS))
            && carried(ui, item).is_some()
        {
            self.request(ui, window, Operation::List(mode, item), |seq| Request::SealList {
                seq,
                mode,
                at: core::pos(item.at),
                serial: item.serial,
            });
            self.close_items(ui);
        }
    }

    fn request(
        &mut self,
        ui: &mut Ui<'_, '_>,
        window: WindowId,
        operation: Operation,
        request: impl FnOnce(u16) -> Request,
    ) {
        let seq = ui.core.sequence();
        lock(ui, window, seq);
        self.pending = Some((seq, operation));
        ui.effects.push(Effect::Send(request(seq)));
    }

    fn show_candidates(&mut self, ui: &mut Ui<'_, '_>, mode: SealMode, serial: u64, slots: &[SealCandidate]) {
        let Some((_, Operation::List(asked, item))) = self.pending else {
            return;
        };
        if mode != asked || serial != item.serial {
            return;
        }
        self.listed = Some(item);
        self.candidates = slots.to_vec();
        self.selected = None;
        let panel = if mode == SealMode::Seal {
            Panel::Pick
        } else {
            Panel::Release
        };
        self.show_panel(ui, panel);
        let profile = ui.data.profile;
        for slot in 0..16 {
            let path = format!("{}/btn_slot_{slot}", panel.path());
            let candidate = self.candidates.iter().find(|entry| entry.slot == slot);
            ui.set_shown(NAME, &path, candidate.is_some());
            if let Some(candidate) = candidate {
                let value = candidate.character.as_ref().map_or_else(
                    || {
                        ui.data.text(
                            profile.str("ixc.seal.slot_empty").unwrap_or("ixc.seal.empty"),
                            &[],
                        )
                    },
                    |character| {
                        let class = label(&ui.data, "classes", character.class);
                        ui.data.text(
                            profile.str("ixc.seal.slot_format").unwrap_or("ixc.seal.slot"),
                            &[
                                ("name", Value::Text(&character.name)),
                                ("level", Value::UInt(character.level.into())),
                                ("class", Value::Text(&class)),
                            ],
                        )
                    },
                );
                ui.set_caption(NAME, &path, value.unwrap_or_default());
                if let Some(node) = ui.node_mut(NAME, &path) {
                    node.disabled = !selectable(panel, candidate);
                }
            }
        }
        // The list reply and its result are separate messages.
        if let Some((seq, _)) = self.pending
            && let Some(window) = ui.id(NAME)
        {
            lock(ui, window, seq);
        }
        self.mark_slot(ui);
    }

    fn mark_slot(&self, ui: &mut Ui<'_, '_>) {
        let Some(panel @ (Panel::Pick | Panel::Release)) = self.panel else {
            return;
        };
        for entry in &self.candidates {
            let path = format!("{}/btn_slot_{}", panel.path(), entry.slot);
            // UIS-030A (#234): the selected slot is checked and every other one cleared, a slot authored as a toggle
            // that a click flipped included, so exactly the selected one draws pressed.
            if let Some(node) = ui.node_mut(NAME, &path) {
                node.set_checked(Some(entry.slot) == self.selected);
            }
        }
    }

    pub(super) fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        match message {
            ServerMessage::FeatureOpen {
                window: FeatureWindow::CharSeal,
                ..
            } => self.open(ui),
            ServerMessage::SealCandidates { mode, serial, slots } => {
                self.show_candidates(ui, *mode, *serial, slots)
            }
            ServerMessage::SealRecords {
                full,
                records,
                removed,
            } => {
                if *full {
                    self.records.clear()
                }
                self.records
                    .extend(records.iter().map(|record| (record.serial, record.clone())));
                for serial in removed {
                    self.records.remove(serial);
                }
                if self
                    .info_serial
                    .is_some_and(|serial| !self.records.contains_key(&serial))
                {
                    self.clear_info(ui);
                }
            }
            ServerMessage::SealInfo { serial, .. }
                if self.info_pending.is_some_and(
                    |(_, request)| matches!(request, Operation::Info(asked) if asked == *serial),
                ) =>
            {
                if self.records.contains_key(serial) {
                    self.render_info(ui, message);
                }
            }
            ServerMessage::ItemResult { seq, code, detail } => {
                let request = if self.pending.is_some_and(|(asked, _)| asked == *seq) {
                    self.pending.take()
                } else if self.info_pending.is_some_and(|(asked, _)| asked == *seq) {
                    self.info_pending.take()
                } else {
                    None
                };
                if let Some((seq, operation)) = request {
                    ui.core.finish_merchant_request(ui.windows, seq);
                    self.result(ui, operation, *code, detail.as_ref());
                    return true;
                }
            }
            ServerMessage::ZoneChange { .. } => {
                self.close(ui);
                self.clear_info(ui);
                if let Some((seq, _)) = self.info_pending.take() {
                    ui.core.finish_merchant_request(ui.windows, seq);
                    ui.retire(seq);
                }
            }
            _ => {}
        }
        false
    }

    fn result(
        &mut self,
        ui: &mut Ui<'_, '_>,
        operation: Operation,
        code: ItemCode,
        detail: Option<&ItemDetail>,
    ) {
        match operation {
            Operation::List(mode, _) if code != ItemCode::Ok => {
                ui.code(code, detail);
                self.start(ui, mode);
            }
            Operation::Bind | Operation::Release if code == ItemCode::Ok => {
                let (key, default) = if matches!(operation, Operation::Bind) {
                    ("ixc.seal.sealed", "ixc.seal.text.sealed")
                } else {
                    ("ixc.seal.released", "ixc.seal.text.released")
                };
                ui.line(
                    ui.data.profile.str(key).unwrap_or(default),
                    ui.data.profile.int("ixc.seal.ok_colour").unwrap_or(0xffffffff) as u32,
                );
                ui.core
                    .sounds
                    .extend(ui.data.profile.str("ixc.seal.sound").map(str::to_owned));
                self.close(ui);
            }
            _ if code != ItemCode::Ok => {
                if let Some((key, default)) = failure(operation) {
                    error(ui, key, default, detail);
                }
            }
            _ => {}
        }
    }

    pub(super) fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, name: &str) {
        let escape = ui.id(name) == ui.windows.focused_target() && key(frame, NamedKey::Escape);
        match name {
            ITEMS => self.items_input(ui, frame, escape),
            INFO => {
                if escape || ui.clicked(frame, INFO, "btn_close") {
                    ui.hide(INFO)
                }
            }
            NAME => self.panel_input(ui, frame, escape),
            _ => {}
        }
    }

    fn items_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, escape: bool) {
        if escape || ui.clicked(frame, ITEMS, "btn_close") || ui.clicked(frame, ITEMS, "btn_cancel") {
            self.close_items(ui);
            return;
        }
        if ui.clicked(frame, ITEMS, "btn_ok") {
            if self.staged.is_some() {
                let (key, default) = if self.mode == Some(SealMode::Seal) {
                    ("ixc.seal.confirm_seal", "ixc.seal.confirm_seal_text")
                } else {
                    ("ixc.seal.confirm_unseal", "ixc.seal.confirm_unseal_text")
                };
                ui.question(
                    CONFIRM,
                    ui.data.text(ui.data.profile.str(key).unwrap_or(default), &[]),
                );
            } else {
                self.close_items(ui);
            }
            return;
        }
        let Some(window) = ui.id(ITEMS) else { return };
        let cell = frame
            .input
            .cursor
            .filter(|&point| core::window_at(ui.windows, point, |_| true) == Some(window))
            .and_then(|point| hit(ui.windows, &self.item_cells, point))
            .cloned();
        let destination = cell.as_ref().map(|cell| cell.node);
        let pick = cell
            .as_ref()
            .is_some_and(|cell| matches!(cell.source, Source::Place(_)));
        let hand_cell = |_: &str, role| {
            self.item_cells
                .iter()
                .find(|cell| cell.role == role)
                .map(|cell| cell.node)
        };
        match ui
            .core
            .gesture(ui.windows, &ui.data, hand_cell, &frame.input, cell, pick)
        {
            Gesture::Right(
                Cell {
                    source: Source::Merchant(_, u16::MAX),
                    ..
                },
                _,
            ) => {
                self.staged = None;
                self.refresh_items(ui);
            }
            Gesture::Right(
                Cell {
                    source: Source::Place(at),
                    ..
                },
                item,
            ) => self.place(ui, at, &item),
            Gesture::Drop(hand)
                if destination == ui.control_as(ITEMS, "area_input", BindingKind::Area)
                    && destination.is_some() =>
            {
                if let Source::Place(at) = hand.cell.source {
                    self.place(ui, at, &hand.item);
                }
            }
            _ => {}
        }
    }

    fn panel_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, escape: bool) {
        let Some(panel) = self.panel else { return };
        let Some(window) = ui.id(NAME) else { return };
        if self.pending.is_some() {
            return;
        }
        let click = |path: &str| ui.clicked(frame, NAME, &format!("{}/{path}", panel.path()));
        if click("btn_close")
            || (escape || click("btn_cancel"))
                && (panel != Panel::Code || ui.data.profile.bool("ixc.seal.code_cancellable").unwrap_or(true))
        {
            self.close(ui);
            return;
        }
        match panel {
            Panel::Start => {
                if click("btn_seal") {
                    self.start(ui, SealMode::Seal)
                } else if click("btn_unseal") {
                    self.start(ui, SealMode::Unseal)
                }
            }
            Panel::Pick | Panel::Release => {
                if let Some(entry) = self
                    .candidates
                    .iter()
                    .find(|slot| selectable(panel, slot) && click(&format!("btn_slot_{}", slot.slot)))
                {
                    self.selected = Some(entry.slot);
                }
                if click("btn_ok") {
                    if panel == Panel::Pick
                        && self.selected.is_some()
                        && let Some(entry) = ui.control(NAME, "base_code/edit_code")
                        && ui.control(NAME, "base_code/btn_confirm").is_some()
                    {
                        self.show_panel(ui, Panel::Code);
                        ui.edit(
                            window,
                            entry,
                            String::new(),
                            false,
                            ui.data.profile.int("ixc.seal.code_max").unwrap_or(32) as u16,
                        );
                    } else if panel == Panel::Release {
                        if let (Some(item), Some(slot)) = (self.listed, self.selected) {
                            self.request(ui, window, Operation::Release, |seq| Request::UnsealCharacter {
                                seq,
                                at: core::pos(item.at),
                                serial: item.serial,
                                slot,
                            });
                        } else {
                            error(ui, "ixc.seal.no_slot", "ixc.seal.text.no_slot", None);
                        }
                    }
                }
            }
            Panel::Code => {
                if let Some(entry) = ui.control(NAME, "base_code/edit_code")
                    && (click("btn_confirm")
                        || ui.windows.focused_target() == Some(window) && submitted(frame, entry))
                {
                    let code = ui.value(window, entry).to_owned();
                    if code.is_empty() {
                        error(ui, "ixc.seal.code_missing", "ixc.seal.text.code_missing", None);
                    } else if let (Some(item), Some(character)) = (
                        self.listed,
                        self.candidates
                            .iter()
                            .find(|candidate| Some(candidate.slot) == self.selected && candidate.selectable)
                            .and_then(|candidate| candidate.character.clone()),
                    ) {
                        self.request(ui, window, Operation::Bind, |seq| Request::SealCharacter {
                            seq,
                            at: core::pos(item.at),
                            serial: item.serial,
                            character: character.id,
                            name: character.name,
                            code,
                        });
                    }
                }
            }
        }
    }

    pub(super) fn inspect(&mut self, ui: &mut Ui<'_, '_>, window: WindowId, serial: u64) {
        if ui.id(INFO).is_none() || !self.records.contains_key(&serial) {
            return;
        }
        if self.info_serial == Some(serial) {
            ui.show(INFO);
        } else if self.info_pending.is_none() && ui.now >= self.info_after {
            let seq = ui.core.sequence();
            self.info_after = ui.now + ui.data.profile.float("ixc.seal.info_interval").unwrap_or(1.0);
            self.info_pending = Some((seq, Operation::Info(serial)));
            lock(ui, window, seq);
            ui.effects
                .push(Effect::World(ClientMessage::SealInfoRequest { seq, serial }));
        }
    }

    fn clear_info(&mut self, ui: &mut Ui<'_, '_>) {
        self.info_serial = None;
        self.info_cells.clear();
        if let Some(id) = ui.id(INFO) {
            ui.core.set_merchant_icons(id, BTreeMap::new());
        }
        ui.hide(INFO);
    }

    fn render_info(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) {
        let ServerMessage::SealInfo {
            serial,
            character,
            stats,
            free_stat_points,
            free_skill_points,
            pages,
            money,
            places,
        } = message
        else {
            return;
        };
        let Some(window) = ui.id(INFO) else { return };
        if !ui.show(INFO) {
            return;
        }
        self.info_serial = Some(*serial);
        let profile = ui.data.profile;
        let class = label(&ui.data, "classes", character.class);
        let race = label(&ui.data, "races", character.race);
        let money_value = money;
        let money = ui.data.money(*money);
        let stat_table = ui
            .data
            .tables
            .get("stats")
            .or_else(|| profile.front_data().creation.table("stats"));
        let arg = |name: &str| -> Option<Value<'_>> {
            Some(match name {
                "name" => Value::Text(&character.name),
                "class" => Value::Text(&class),
                "race" => Value::Text(&race),
                "level" => Value::UInt(character.level.into()),
                "money" => Value::Shown {
                    text: &money,
                    number: *money_value,
                },
                "free_stat_points" => Value::UInt((*free_stat_points).into()),
                "free_skill_points" => Value::UInt((*free_skill_points).into()),
                _ if name.starts_with("stat.") => {
                    let name = name.strip_prefix("stat.")?;
                    let table::Value::UInt(id) = stat_table?
                        .rows()
                        .find(|row| row.get("key") == Some(table::Value::Str(name)))?
                        .get("id")?
                    else {
                        return None;
                    };
                    let row = stats.iter().find(|stat| u64::from(stat.id) == id)?;
                    Value::Int(row.value.into())
                }
                _ if name.starts_with("page.") => {
                    // Q-2012: a page with no row prints 0, as a present zero does.
                    let page: u8 = name.strip_prefix("page.")?.parse().ok()?;
                    Value::UInt(
                        pages
                            .iter()
                            .find(|row| row.page == page)
                            .map_or(0, |row| row.points.into()),
                    )
                }
                _ => return None,
            })
        };
        let values: Vec<_> = profile
            .list("ixc.seal.info.strings")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                let control = string(field(row, "control")?)?;
                let template = field(row, "text")?;
                let resolved = string(template).map(|id| ui.data.catalog.resolve(ui.data.language, id));
                let value = if let Some(resolved) = resolved {
                    format_info(resolved.language, &resolved.text, arg)
                } else {
                    format_info(ui.data.language, string(field(template, "literal")?)?, arg)
                };
                Some((control, value))
            })
            .collect();
        for (control, value) in values {
            ui.set_text(INFO, control, value);
        }
        let mut labels = BTreeMap::new();
        for row in profile.list("ixc.seal.info.page_labels").unwrap_or_default() {
            let shown = matches!(field(row, "classes"), Some(ProfileValue::List(classes)) if classes.contains(&ProfileValue::Int(character.class.into())));
            for id in paths(field(row, "controls"), None) {
                *labels.entry(id).or_insert(false) |= shown;
            }
        }
        for (id, shown) in labels {
            ui.set_shown(INFO, id, shown);
        }
        let config = profile.get("ixc.cells.char_seal_info");
        let counts: BTreeMap<_, _> = bindings(config, "place_counts")
            .filter_map(|(pos, path)| Some((pos, ui.control_as(INFO, path, BindingKind::Text)?)))
            .collect();
        let mut icons = BTreeMap::new();
        // Q-2010: with `ixc.seal.info.single_cell`, no place cell or count shows anything and that one control
        // shows the record's last item.
        let single = profile
            .str("ixc.seal.info.single_cell")
            .and_then(|id| ui.control_as(INFO, id, BindingKind::Area));
        let item_at = |pos| {
            places
                .iter()
                .find(|item| core::place(item.pos) == pos)
                .map(|item| {
                    let mut inst = listing(item.item, item.count, item.state);
                    inst.durability = item.durability;
                    inst
                })
        };
        self.info_cells = bindings(config, "places")
            .enumerate()
            .filter_map(|(index, (pos, path))| {
                let index = index as u16;
                let node = ui.control_as(INFO, path, BindingKind::Area)?;
                if Some(node) == single {
                    return None;
                }
                if single.is_none()
                    && let Some(inst) = item_at(pos)
                {
                    icons.insert(index, inst);
                }
                Some(Cell {
                    window,
                    node,
                    count: counts.get(&pos).copied().filter(|_| single.is_none()),
                    role: CellRole::Copy,
                    source: Source::Merchant(window, index),
                })
            })
            .collect();
        if let Some(node) = single {
            // Q-2010: the last item of the record in the order of the `places` bindings, which list the worn
            // places and then the bag places in the profile's slot order.
            if let Some(inst) = bindings(config, "places")
                .filter_map(|(pos, _)| item_at(pos))
                .last()
            {
                icons.insert(SINGLE_CELL, inst);
            }
            self.info_cells.push(Cell {
                window,
                node,
                count: None,
                role: CellRole::Copy,
                source: Source::Merchant(window, SINGLE_CELL),
            });
        }
        ui.core.set_merchant_icons(window, icons);
        for cell in &self.info_cells {
            ui.core.refresh_cell(ui.windows, &ui.data, cell);
        }
        for (pos, node) in counts {
            let shown = self.info_cells.iter().any(|cell| cell.count == Some(node))
                && places.iter().any(|item| core::place(item.pos) == pos);
            if !shown
                && let Some(layout) = ui.windows.window_mut(window)
                && let Some(node) = layout.tree.node_mut(node)
            {
                node.text = Some(String::new());
            }
        }
    }

    pub(super) fn hover(
        &self,
        core: &core::Core,
        ui: &cs_ui::windows::WindowManager,
        id: WindowId,
        point: CursorPosition,
    ) -> Option<Hovered> {
        let name = ui.window(id)?.name();
        let (cells, kind) = match name {
            ITEMS => (&self.item_cells, Kind::Inventory),
            INFO => (&self.info_cells, Kind::View),
            _ => return None,
        };
        let cell = hit(ui, cells, point)?;
        (cell.window == id && !core.icon_held(cell.node)).then_some(())?;
        Some(Hovered {
            item: core.item(cell.source)?,
            kind,
            fields: Default::default(),
            lifetime: 0,
        })
    }
}

fn selectable(panel: Panel, candidate: &SealCandidate) -> bool {
    candidate.selectable && (panel == Panel::Pick) == candidate.character.is_some()
}

fn format_info<'a>(language: &str, template: &str, mut arg: impl FnMut(&str) -> Option<Value<'a>>) -> String {
    // The generic formatter reserves a colon for a format specifier.
    let template = template.replace("{stat:", "{stat.").replace("{page:", "{page.");
    Formatter::new(language).format(&template, |key| arg(key).or(Some(Value::Blank)))
}

fn bindings<'a>(config: Option<&'a ProfileValue>, role: &str) -> impl Iterator<Item = (Place, &'a str)> {
    let rows = match config.and_then(|row| field(row, role)) {
        Some(ProfileValue::List(rows)) => rows.as_slice(),
        _ => &[],
    };
    rows.iter().filter_map(|row| {
        let pos = field(row, "pos")?;
        Some((
            (field_int(pos, "area")? as u8, field_int(pos, "index")? as u16),
            string(field(row, "control")?)?,
        ))
    })
}

fn hit<'a>(ui: &cs_ui::windows::WindowManager, cells: &'a [Cell], point: CursorPosition) -> Option<&'a Cell> {
    cells.iter().find(|cell| {
        ui.window(cell.window).is_some_and(|window| {
            window.tree.is_visible(cell.node)
                && window
                    .tree
                    .node(cell.node)
                    .is_some_and(|node| node.hit_test(point))
        })
    })
}

fn carried(ui: &Ui<'_, '_>, item: InputItem) -> Option<ItemInst> {
    ui.core
        .item(Source::Place(item.at))
        .filter(|inst| inst.serial == item.serial)
}

pub(crate) fn eligible(profile: &Profile, mode: SealMode, item: u32) -> bool {
    let id = if mode == SealMode::Seal {
        "char_seal.seal_items"
    } else {
        "char_seal.sealed_items"
    };
    profile
        .list(id)
        .is_some_and(|ids| ids.contains(&ProfileValue::Int(item.into())))
}

fn lock(ui: &mut Ui<'_, '_>, window: WindowId, seq: u16) {
    // A reply may show the candidates before its ItemResult. Move the lock to the new panel.
    ui.core.finish_merchant_request(ui.windows, seq);
    ui.core.lock(
        ui.windows,
        seq,
        vec![window],
        ui.now + ui.data.profile.float("iwn.reply_timeout").unwrap_or(10.0),
        BTreeMap::new(),
        None,
    );
}

fn failure(operation: Operation) -> Option<(&'static str, &'static str)> {
    Some(match operation {
        Operation::Bind => ("ixc.seal.seal_failed", "ixc.seal.text.seal_failed"),
        Operation::Release => ("ixc.seal.release_failed", "ixc.seal.text.release_failed"),
        Operation::Info(_) => ("ixc.seal.info_failed", "ixc.seal.text.info_failed"),
        Operation::List(..) => return None,
    })
}

fn error(ui: &mut Ui<'_, '_>, key: &str, default: &str, detail: Option<&ItemDetail>) {
    let colour = ui.data.profile.int("ixc.seal.error_colour").unwrap_or(0xffff0000) as u32;
    if let Some(detail) = detail {
        ui.core.detail(&ui.data, detail, colour);
    } else {
        ui.line(ui.data.profile.str(key).unwrap_or(default), colour);
    }
}

pub(crate) fn label(data: &core::Data<'_>, table: &str, id: u16) -> String {
    table_label(
        data.catalog,
        data.language,
        data.tables
            .get(table)
            .or_else(|| data.profile.front_data().creation.table(table)),
        id,
    )
}

pub(crate) fn table_label(
    catalog: &cs_formats::strings::Catalog,
    language: &str,
    table: Option<&table::Table>,
    id: u16,
) -> String {
    let Some(name) = table
        .and_then(|table| table.get(u32::from(id)))
        .and_then(|row| row.get("name"))
    else {
        return String::new();
    };
    match name {
        table::Value::Text(id) => catalog.resolve(language, id).text.into(),
        table::Value::Str(text) => text.into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::layout::NodeKind;
    use cs_ui::{input::MouseButtonState, tree::ButtonVisual};

    use super::*;
    use crate::{
        front::messages::CharacterSummary,
        m13::tests::{
            CLICK, Fixture, REFUSALS, assert_one_down, caption, click, detail, escape, label, make_toggles,
            open_group, points, state_captions,
        },
        session::{items::Pos, messages::StatValue},
    };

    fn character() -> CharacterSummary {
        CharacterSummary {
            id: 82,
            name: "Candidate".into(),
            nation: 1,
            race: 1,
            class: 1,
            level: 6,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
        }
    }

    const UI_PROFILE: &str = r#"
[ixc.cells.char_seal_items]
copy=['area_copy']
copy_counts=['text_count']
[ixc.seal]
refused_states=[{state=5,text='sl.refused_state',colour=0xffcc0000}]
[ixc.seal.info]
strings=[{control='text_info',text={literal='{name} {level} {stat:example} {page:4}'}},{control='text_page',text={literal='{page:6}'}}]
page_labels=[{classes=[1],controls=['text_page']}]
"#;

    fn fixture() -> Fixture {
        fixture_from(UI_PROFILE)
    }

    /// The fixture with `extra` keys under `[ixc.seal]`.
    fn fixture_with(extra: &str) -> Fixture {
        fixture_from(&UI_PROFILE.replace("[ixc.seal]\n", &format!("[ixc.seal]\n{extra}\n")))
    }

    fn fixture_from(ui_profile: &str) -> Fixture {
        fixture_info(ui_profile, &[])
    }

    /// The fixture with `ui_profile` and `extra` controls appended to the information window's layout.
    fn fixture_info(ui_profile: &str, extra: &[&str]) -> Fixture {
        let ui_profile = ui_profile.to_owned();
        let info: Vec<_> = [
            "text_info",
            "text_page",
            "btn_close",
            "text_label",
            "area_place0",
            "area_place1",
            "text_count0",
            "text_count1",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .collect();
        // IXC-044: each slot button also holds a caption and its shadow under each of its four state pictures.
        let seal: Vec<String> = [
            "base_start",
            "base_start/text_intro",
            "base_start/btn_seal",
            "base_start/btn_unseal",
            "base_pick",
            "base_pick/btn_slot_0",
            "base_pick/btn_slot_4",
            "base_pick/btn_ok",
            "base_code",
            "base_code/edit_code",
            "base_code/btn_confirm",
            "base_code/btn_cancel",
            "base_release",
            "base_release/btn_slot_6",
            "base_release/btn_ok",
            "base_pick/btn_slot_2",
            "base_pick/btn_slot_0/str_cap",
            "base_pick/btn_slot_4/str_cap",
            "base_release/btn_slot_6/str_cap",
            "base_start/btn_close",
            "base_code/btn_cancel",
        ]
        .into_iter()
        .map(String::from)
        .chain(
            [
                "base_pick/btn_slot_0",
                "base_pick/btn_slot_2",
                "base_pick/btn_slot_4",
                "base_release/btn_slot_6",
            ]
            .into_iter()
            .flat_map(state_captions),
        )
        .collect();
        let seal: Vec<&str> = seal.iter().map(String::as_str).collect();
        fixture_layout(ui_profile.as_str(), &seal, &info)
    }

    /// The fixture with `ui_profile`, the seal window's controls `seal` and the information window's `info`.
    fn fixture_layout(ui_profile: &str, seal: &[&str], info: &[&str]) -> Fixture {
        let ui_profile = ui_profile.to_owned();
        let mut fixture = Fixture::new(
            &[
                (NAME, seal),
                (
                    ITEMS,
                    &[
                        "area_input",
                        "area_copy",
                        "text_count",
                        "text_money",
                        "btn_ok",
                        "btn_close",
                        "btn_cancel",
                    ],
                ),
                (INFO, info),
            ],
            |source| {
                source.insert(
                    "profile/item_extras.toml",
                    "[char_seal]\nenabled=true\nseal_items=[31]\nsealed_items=[32]\nresult=32",
                );
                source.insert("profile/ui/item_extras.toml", ui_profile.as_str());
            },
        );
        fixture.strings(
            "ixc",
            r#"
"ixc.seal.intro_text"="Seal options"
"ixc.seal.money"="Carried {money}"
"ixc.seal.money_typed"="Carried {money:int:grouped}"
"ixc.seal.confirm_seal_text"="Bind?"
"ixc.seal.confirm_unseal_text"="Release?"
"ixc.seal.slot"="{name} {level} {class}"
"ixc.seal.empty"="Vacant"
"ixc.seal.text.code_missing"="Enter code"
"ixc.seal.text.no_slot"="Select slot"
"ixc.seal.text.sealed"="Bound"
"ixc.seal.text.released"="Released"
"ixc.seal.text.seal_failed"="Bind failed"
"ixc.seal.text.release_failed"="Release failed"
"ixc.seal.text.info_failed"="Inspection failed"
"#,
        );
        fixture.strings(
            "sl",
            "\"sl.class\"='Sample Class'\n\"sl.race\"='Sample Race'\n\"sl.refused_state\"='Not in this state'",
        );
        for (name, label) in [("classes", "sl.class"), ("races", "sl.race")] {
            use cs_formats::table::{NoResolver, RowInput, Schema, Table, TableBuilder};
            let schema =
                Schema::from_toml("column=[{name='id',type='u32',key=true},{name='name',type='text'}]")
                    .unwrap();
            let mut builder = TableBuilder::new(&schema);
            assert!(builder.push_row(RowInput::<()>::new(()).with("id", 1u32).with("name", label)));
            fixture.tables.insert(
                name.into(),
                Table::from_bytes(builder.finish(&NoResolver).unwrap().bytes()).unwrap(),
            );
        }
        fixture
    }

    fn sent<'a>(ui: &'a Ui<'_, '_>) -> Vec<&'a Request> {
        ui.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Send(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn shown(ui: &Ui<'_, '_>, window: &str, path: &str) -> bool {
        let tree = &ui.windows.window(ui.id(window).unwrap()).unwrap().tree;
        tree.is_visible(ui.control(window, path).unwrap())
    }

    fn candidate(slot: u8, character: bool, selectable: bool) -> SealCandidate {
        SealCandidate {
            slot,
            character: character.then(self::character),
            selectable,
        }
    }

    /// Opens the item panel in `mode` and stages `item` from bag place 0.
    fn stage(seal: &mut Seal, ui: &mut Ui<'_, '_>, mode: SealMode, item: &ItemInst) {
        seal.open(ui);
        let button = if mode == SealMode::Seal {
            "base_start/btn_seal"
        } else {
            "base_start/btn_unseal"
        };
        seal.input(ui, &click(ui, NAME, button), NAME);
        ui.core.copy.slots.insert((1, 0), item.clone());
        seal.place(ui, (1, 0), item);
    }

    /// Stages `item`, confirms, and answers the listing with `slots` and an `ok` result.
    fn list(
        seal: &mut Seal,
        ui: &mut Ui<'_, '_>,
        mode: SealMode,
        item: &ItemInst,
        slots: Vec<SealCandidate>,
    ) {
        stage(seal, ui, mode, item);
        seal.answer(ui, BoxAnswer::Yes);
        let Some((seq, _)) = seal.pending else {
            panic!("no listing request")
        };
        seal.observe(
            ui,
            &ServerMessage::SealCandidates {
                mode,
                serial: item.serial,
                slots,
            },
        );
        seal.observe(ui, &response(seq, ItemCode::Ok));
        seal.reconcile(ui);
    }

    fn item(code: u32, serial: u64, state: u8) -> ItemInst {
        ItemInst {
            serial,
            ..listing(code, 1, state)
        }
    }

    fn response(seq: u16, code: ItemCode) -> ServerMessage {
        ServerMessage::ItemResult {
            seq,
            code,
            detail: None,
        }
    }

    #[test]
    fn seal_stages_confirms_lists_sparse_slots_binds_and_releases() {
        let mut fixture = fixture();
        let mut seal = Seal::default();
        fixture.ui(0.0, |ui| {
            seal.observe(
                ui,
                &ServerMessage::FeatureOpen {
                    window: FeatureWindow::CharSeal,
                    npc: None,
                    arg: 0,
                },
            );
            assert_eq!(label(ui, NAME, "base_start/text_intro"), "Seal options");
            seal.input(ui, &click(ui, NAME, "base_start/btn_seal"), NAME);
            assert!(ui.visible(ITEMS));
            let blank = item(31, 17, 0);
            ui.core.copy.slots.insert((1, 0), blank.clone());
            ui.core.copy.slots.insert((1, 1), item(31, 18, 0));
            seal.place(ui, (1, 0), &item(31, 17, 5));
            assert!(seal.staged.is_none());
            assert_eq!(ui.core.notices.last().unwrap().colour, 0xffcc0000);
            seal.place(ui, (1, 0), &item(32, 17, 0));
            assert!(seal.staged.is_none());
            seal.place(ui, (1, 1), &item(31, 18, 0));
            seal.place(ui, (1, 0), &blank);
            assert_eq!(seal.staged.unwrap().serial, 17);
            seal.input(ui, &click(ui, ITEMS, "btn_ok"), ITEMS);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(CONFIRM, text, _)) if text == "Bind?"));
            seal.answer(ui, BoxAnswer::No);
            assert!(seal.pending.is_none());
            seal.answer(ui, BoxAnswer::Yes);
            assert!(!ui.visible(ITEMS));
            assert!(ui.effects.iter().any(|effect| matches!(
                effect,
                Effect::Send(Request::SealList {
                    seq: 0,
                    mode: SealMode::Seal,
                    serial: 17,
                    ..
                })
            )));
            seal.observe(ui, &response(0, ItemCode::Stale));
            assert!(ui.visible(ITEMS));
            assert!(seal.staged.is_none());
            seal.place(ui, (1, 0), &blank);
            seal.answer(ui, BoxAnswer::Yes);
            seal.observe(
                ui,
                &ServerMessage::SealCandidates {
                    mode: SealMode::Seal,
                    serial: 17,
                    slots: vec![
                        SealCandidate {
                            slot: 4,
                            character: Some(character()),
                            selectable: true,
                        },
                        SealCandidate {
                            slot: 0,
                            character: None,
                            selectable: false,
                        },
                    ],
                },
            );
            seal.observe(ui, &response(1, ItemCode::Ok));
            assert_eq!(seal.panel, Some(Panel::Pick));
            assert!(ui.node_mut(NAME, "base_pick/btn_slot_0").unwrap().disabled);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_4"), NAME);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_ok"), NAME);
            seal.input(ui, &click(ui, NAME, "base_code/btn_confirm"), NAME);
            assert_eq!(ui.core.notices.last().unwrap().text, "Enter code");
            ui.set_text(NAME, "base_code/edit_code", "test-code".into());
            seal.input(ui, &click(ui, NAME, "base_code/btn_confirm"), NAME);
            assert!(
                matches!(ui.effects.last(), Some(Effect::Send(Request::SealCharacter {
                seq: 2, serial: 17, character: 82, name, code, ..
            })) if name == "Candidate" && code == "test-code")
            );
            seal.input(ui, &click(ui, NAME, "base_code/btn_cancel"), NAME);
            assert_eq!(seal.panel, Some(Panel::Code));
            seal.observe(ui, &response(2, ItemCode::Requirements));
            assert_eq!(seal.panel, Some(Panel::Code));
            assert_eq!(ui.core.notices.last().unwrap().text, "Bind failed");
            seal.input(ui, &click(ui, NAME, "base_code/btn_confirm"), NAME);
            seal.observe(ui, &response(3, ItemCode::Ok));
            assert!(!ui.visible(NAME));
            assert_eq!(ui.core.notices.last().unwrap().text, "Bound");

            seal.open(ui);
            seal.input(ui, &click(ui, NAME, "base_start/btn_unseal"), NAME);
            let bound = item(32, 19, 0);
            ui.core.copy.slots.insert((1, 0), bound.clone());
            seal.place(ui, (1, 0), &bound);
            seal.answer(ui, BoxAnswer::Yes);
            seal.observe(
                ui,
                &ServerMessage::SealCandidates {
                    mode: SealMode::Unseal,
                    serial: 19,
                    slots: vec![SealCandidate {
                        slot: 6,
                        character: None,
                        selectable: true,
                    }],
                },
            );
            seal.observe(ui, &response(4, ItemCode::Ok));
            seal.input(ui, &click(ui, NAME, "base_release/btn_ok"), NAME);
            assert_eq!(ui.core.notices.last().unwrap().text, "Select slot");
            seal.input(ui, &click(ui, NAME, "base_release/btn_slot_6"), NAME);
            seal.input(ui, &click(ui, NAME, "base_release/btn_ok"), NAME);
            assert!(matches!(
                ui.effects.last(),
                Some(Effect::Send(Request::UnsealCharacter {
                    seq: 5,
                    serial: 19,
                    slot: 6,
                    ..
                }))
            ));
            seal.observe(ui, &response(5, ItemCode::Ok));
            assert_eq!(ui.core.notices.last().unwrap().text, "Released");
            assert!(!ui.visible(NAME));
        });
    }

    #[test]
    fn seal_records_inspection_rate_limit_and_missing_arguments() {
        let mut fixture = fixture();
        use cs_formats::table::{NoResolver, RowInput, Schema, Table, TableBuilder};
        let definition =
            Schema::from_toml("column=[{name='id',type='u32',key=true},{name='key',type='string'}]").unwrap();
        let mut stats = TableBuilder::new(&definition);
        assert!(stats.push_row(RowInput::<()>::new(()).with("id", 4u32).with("key", "example")));
        fixture.tables.insert(
            "stats".into(),
            Table::from_bytes(stats.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );

        let mut seal = Seal::default();
        let record = SealRecord {
            serial: 40,
            name: "Candidate".into(),
            nation: 1,
            race: 1,
            class: 1,
            level: 6,
            progress: 725,
        };
        fixture.ui(0.0, |ui| {
            seal.observe(
                ui,
                &ServerMessage::SealRecords {
                    full: true,
                    records: vec![record.clone()],
                    removed: vec![],
                },
            );
            seal.observe(
                ui,
                &ServerMessage::SealRecords {
                    full: false,
                    records: vec![SealRecord {
                        serial: 41,
                        ..record.clone()
                    }],
                    removed: vec![],
                },
            );
            assert_eq!(seal.records.len(), 2);
            let owner = ui.id(NAME).unwrap();
            seal.inspect(ui, owner, 40);
            assert!(matches!(
                ui.effects.last(),
                Some(Effect::World(ClientMessage::SealInfoRequest {
                    seq: 0,
                    serial: 40
                }))
            ));
            assert!(ui.core.locked(owner));
            seal.observe(
                ui,
                &ServerMessage::SealInfo {
                    serial: 40,
                    character: character(),
                    stats: vec![StatValue { id: 4, value: 0 }],
                    free_stat_points: 0,
                    free_skill_points: 0,
                    pages: vec![crate::session::m13::SealSkillPage { page: 4, points: 0 }],
                    money: 0,
                    places: vec![],
                },
            );
            seal.observe(ui, &response(0, ItemCode::Ok));
            assert_eq!(label(ui, INFO, "text_info"), "Candidate 6 0 0");
            // Q-2012: `{page:6}` has no row and prints 0.
            assert_eq!(label(ui, INFO, "text_page"), "0");
            assert!(!ui.core.locked(owner));
            seal.input(ui, &click(ui, INFO, "btn_close"), INFO);
            assert!(!ui.visible(INFO));
            ui.effects.clear();
            seal.inspect(ui, owner, 40);
            assert!(ui.visible(INFO));
            seal.inspect(ui, owner, 41);
            assert!(ui.effects.is_empty());
        });
        fixture.ui(1.1, |ui| {
            seal.inspect(ui, ui.id(NAME).unwrap(), 41);
            assert!(matches!(
                ui.effects.last(),
                Some(Effect::World(ClientMessage::SealInfoRequest { serial: 41, .. }))
            ));
            seal.observe(
                ui,
                &ServerMessage::SealRecords {
                    full: false,
                    records: vec![],
                    removed: vec![40],
                },
            );
            assert!(!ui.visible(INFO));
            assert_eq!(seal.records.len(), 1);
            seal.observe(
                ui,
                &ServerMessage::SealRecords {
                    full: true,
                    records: vec![],
                    removed: vec![],
                },
            );
            assert!(seal.records.is_empty());
        });
    }

    #[test]
    fn seal_refusal_text_for_every_code_and_operation() {
        fixture().ui(0.0, |ui| {
            let mut seal = Seal::default();
            for code in REFUSALS {
                for (operation, fallback) in [
                    (
                        Operation::List(
                            SealMode::Seal,
                            InputItem {
                                at: (1, 0),
                                serial: 1,
                            },
                        ),
                        code.name(),
                    ),
                    (Operation::Bind, Some("Bind failed")),
                    (Operation::Release, Some("Release failed")),
                    (Operation::Info(1), Some("Inspection failed")),
                ] {
                    for detail in [None, Some(detail())] {
                        ui.core.notices.clear();
                        seal.result(ui, operation, code, detail.as_ref());
                        let text = if detail.is_some() {
                            Some("Detail 17")
                        } else {
                            fallback
                        };
                        assert_eq!(ui.core.notices.last().map(|notice| notice.text.as_str()), text);
                        let colour = if matches!(operation, Operation::List(..)) {
                            ui.data.fail_colour()
                        } else {
                            0xffff0000
                        };
                        assert!(ui.core.notices.iter().all(|notice| notice.colour == colour));
                    }
                }
            }
        });
    }

    #[test]
    fn ixc_041_start_buttons_open_the_item_panel_in_their_mode() {
        fixture().ui(0.0, |ui| {
            let mut seal = Seal::default();
            for (button, mode) in [
                ("base_start/btn_seal", SealMode::Seal),
                ("base_start/btn_unseal", SealMode::Unseal),
            ] {
                seal.open(ui);
                assert!(ui.visible(NAME) && !ui.visible(ITEMS));
                seal.input(ui, &click(ui, NAME, button), NAME);
                assert!(ui.visible(ITEMS) && !ui.visible(NAME), "{button}");
                assert_eq!(seal.mode, Some(mode));
            }
            assert!(sent(ui).is_empty());
        });
    }

    // IXC-042, STR-010: a money format may type `{money}` (the legacy profile's `{money:int:grouped}`); it
    // formats the number, where the grouped text used to leave the placeholder raw. Unknown money stays blank
    // in either slot.
    #[test]
    fn ixc_042_money_format_may_type_the_staging_money() {
        fixture_with("money_format='ixc.seal.money_typed'").ui(0.0, |ui| {
            let mut seal = Seal::default();
            stage(&mut seal, ui, SealMode::Seal, &item(31, 17, 0));
            assert_eq!(label(ui, ITEMS, "text_money"), "Carried ");
            ui.core.copy.money_known = true;
            ui.core.copy.money = 1_234_567;
            stage(&mut seal, ui, SealMode::Seal, &item(31, 17, 0));
            assert_eq!(label(ui, ITEMS, "text_money"), "Carried 1,234,567");
        });
    }

    #[test]
    fn t_ixc_06_ixc_042_placing_qualifies_by_mode_refuses_states_with_their_text_and_replaces() {
        fixture().ui(0.0, |ui| {
            ui.core.copy.money_known = true;
            ui.core.copy.money = 1_234_567;
            let mut seal = Seal::default();
            stage(&mut seal, ui, SealMode::Seal, &item(31, 17, 0));
            assert_eq!(label(ui, ITEMS, "text_money"), "Carried 1,234,567");
            let input = Source::Merchant(ui.id(ITEMS).unwrap(), u16::MAX);
            assert_eq!(seal.staged.map(|item| item.serial), Some(17));
            assert_eq!(ui.core.item(input).map(|item| item.serial), Some(17));
            // A refused state prints its text in its colour and is not placed.
            ui.core.copy.slots.insert((1, 1), item(31, 18, 5));
            seal.place(ui, (1, 1), &item(31, 18, 5));
            assert_eq!(seal.staged.map(|item| item.serial), Some(17));
            assert_eq!(ui.core.notices.len(), 1);
            assert_eq!(ui.core.notices[0].text, "Not in this state");
            assert_eq!(ui.core.notices[0].colour, 0xffcc0000);
            // A sealed item does not qualify in seal mode and is refused silently.
            ui.core.copy.slots.insert((1, 2), item(32, 19, 0));
            seal.place(ui, (1, 2), &item(32, 19, 0));
            assert_eq!(seal.staged.map(|item| item.serial), Some(17));
            assert_eq!(ui.core.notices.len(), 1);
            // Another qualifying item replaces the placed one, which stays in the copy.
            ui.core.copy.slots.insert((1, 3), item(31, 20, 0));
            seal.place(ui, (1, 3), &item(31, 20, 0));
            assert_eq!(ui.core.item(input).map(|item| item.serial), Some(20));
            assert_eq!(
                ui.core.item(Source::Place((1, 0))).map(|item| item.serial),
                Some(17)
            );

            // Unseal mode takes only sealed items.
            stage(&mut seal, ui, SealMode::Unseal, &item(31, 17, 0));
            assert!(seal.staged.is_none());
            seal.place(ui, (1, 2), &item(32, 19, 0));
            assert_eq!(seal.staged.map(|item| item.serial), Some(19));
            assert_eq!(ui.core.notices.len(), 1);
        });
    }

    #[test]
    fn ixc_043_asking_confirms_sends_the_listing_and_reopens_after_a_refusal() {
        fixture().ui(0.0, |ui| {
            let mut seal = Seal::default();
            // OK with nothing placed clears the window.
            seal.open(ui);
            seal.input(ui, &click(ui, NAME, "base_start/btn_seal"), NAME);
            seal.input(ui, &click(ui, ITEMS, "btn_ok"), ITEMS);
            assert!(!ui.visible(ITEMS));
            assert!(!ui.effects.iter().any(|effect| matches!(effect, Effect::Box(..))));
            for (mode, question) in [(SealMode::Seal, "Bind?"), (SealMode::Unseal, "Release?")] {
                let code = if mode == SealMode::Seal { 31 } else { 32 };
                stage(&mut seal, ui, mode, &item(code, 17, 0));
                seal.input(ui, &click(ui, ITEMS, "btn_ok"), ITEMS);
                assert!(matches!(ui.effects.last(), Some(Effect::Box(CONFIRM, text, _)) if text == question));
            }
            seal.answer(ui, BoxAnswer::No);
            assert!(ui.visible(ITEMS) && sent(ui).is_empty());
            let window = ui.id(ITEMS).unwrap();
            seal.answer(ui, BoxAnswer::Yes);
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::SealList {
                    seq: 0,
                    mode: SealMode::Unseal,
                    at: Pos { area: 1, index: 0 },
                    serial: 17
                }]
            ));
            assert!(!ui.visible(ITEMS));
            assert!(ui.core.locked(window));
            // A refusal before any candidates prints its detail and reopens the empty item panel in its mode.
            seal.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::NotAllowed,
                    detail: Some(detail()),
                },
            );
            assert_eq!(ui.core.notices.last().unwrap().text, "Detail 17");
            assert!(ui.visible(ITEMS));
            assert_eq!(seal.mode, Some(SealMode::Unseal));
            assert!(seal.staged.is_none());
            assert!(ui.core.item(Source::Merchant(window, u16::MAX)).is_none());
            // Cancel, close and Escape hide the item panel.
            for frame in [
                click(ui, ITEMS, "btn_cancel"),
                click(ui, ITEMS, "btn_close"),
                escape(),
            ] {
                stage(&mut seal, ui, SealMode::Seal, &item(31, 17, 0));
                seal.input(ui, &frame, ITEMS);
                assert!(!ui.visible(ITEMS));
            }
            assert_eq!(sent(ui).len(), 1);
        });
    }

    #[test]
    fn ixc_044_candidates_label_disable_select_and_hide_slots() {
        fixture().ui(0.0, |ui| {
            let mut seal = Seal::default();
            list(
                &mut seal,
                ui,
                SealMode::Seal,
                &item(31, 17, 0),
                vec![candidate(4, true, true), candidate(0, true, true)],
            );
            assert_eq!(seal.panel, Some(Panel::Pick));
            assert!(shown(ui, NAME, "base_pick/btn_slot_0") && shown(ui, NAME, "base_pick/btn_slot_4"));
            assert!(!shown(ui, NAME, "base_pick/btn_slot_2"));
            assert_eq!(
                caption(ui, NAME, "base_pick/btn_slot_4"),
                "Candidate 6 Sample Class"
            );
            let visual = |ui: &mut Ui<'_, '_>, slot: u8| {
                ui.node_mut(NAME, &format!("base_pick/btn_slot_{slot}"))
                    .unwrap()
                    .button_visual
            };
            seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_4"), NAME);
            seal.reconcile(ui);
            assert_eq!(seal.selected, Some(4));
            assert_eq!(visual(ui, 4), ButtonVisual::Pressed);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_0"), NAME);
            seal.reconcile(ui);
            assert_eq!(seal.selected, Some(0));
            assert_eq!(visual(ui, 0), ButtonVisual::Pressed);
            assert_eq!(visual(ui, 4), ButtonVisual::Normal);

            // A new reply clears the selection; an unselectable slot is disabled and cannot be picked.
            list(
                &mut seal,
                ui,
                SealMode::Seal,
                &item(31, 17, 0),
                vec![candidate(0, false, false), candidate(4, true, true)],
            );
            assert_eq!(seal.selected, None);
            assert_eq!(caption(ui, NAME, "base_pick/btn_slot_0"), "Vacant");
            assert!(ui.node_mut(NAME, "base_pick/btn_slot_0").unwrap().disabled);
            assert!(!ui.node_mut(NAME, "base_pick/btn_slot_4").unwrap().disabled);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_0"), NAME);
            assert_eq!(seal.selected, None);

            // The release panel; an empty list hides every slot and selects none.
            list(
                &mut seal,
                ui,
                SealMode::Unseal,
                &item(32, 19, 0),
                vec![candidate(6, false, true)],
            );
            assert_eq!(seal.panel, Some(Panel::Release));
            assert_eq!(caption(ui, NAME, "base_release/btn_slot_6"), "Vacant");
            list(&mut seal, ui, SealMode::Unseal, &item(32, 19, 0), vec![]);
            assert!(!shown(ui, NAME, "base_release/btn_slot_6"));
            assert_eq!(seal.selected, None);
        });
    }

    // UIS-030A (#234): slots authored as toggles, clicked through the pointer's walk in turn, back and forth and twice
    // on one. After each click, on the click's frame, a frame with the cursor still on the slot and one with it away,
    // exactly the selected slot is checked and drawn pressed; a click on the selected slot keeps it selected.
    #[test]
    fn uis_030a_234_toggle_slots_show_only_the_selected_one_pressed() {
        let slots: Vec<String> = (0..4).map(|slot| format!("base_pick/btn_slot_{slot}")).collect();
        let mut seal_paths = vec!["base_pick", "base_start", "base_code", "base_release"];
        seal_paths.extend(slots.iter().map(String::as_str));
        seal_paths.extend(["base_pick/btn_ok", "base_start/btn_seal", "base_start/btn_unseal"]);
        let info = ["text_info", "text_page", "btn_close", "text_label"];
        let mut fixture = fixture_layout(UI_PROFILE, &seal_paths, &info);
        let mut seal = Seal::default();
        fixture.ui(0.0, |ui| {
            let candidates = (0..4).map(|slot| candidate(slot, true, true)).collect();
            list(&mut seal, ui, SealMode::Seal, &item(31, 17, 0), candidates);
            assert_eq!(seal.panel, Some(Panel::Pick));
            open_group(ui, NAME, "base_pick");
            make_toggles(ui, NAME, &slots);
        });
        for (step, slot) in [1_u8, 3, 1, 1, 0, 2, 2, 3].into_iter().enumerate() {
            let path = &slots[usize::from(slot)];
            let (on, away) = fixture.ui(0.0, |ui| points(ui, NAME, path));
            let still = MouseButtonState::default();
            let frames = [(on, CLICK[0]), (on, CLICK[1]), (on, still), (away, still)];
            for (index, (point, left)) in frames.into_iter().enumerate() {
                let frame = fixture.pass(point, left);
                fixture.ui(0.0, |ui| {
                    seal.input(ui, &frame, NAME);
                    seal.reconcile(ui);
                    if index > 0 {
                        assert_eq!(seal.selected, Some(slot), "click {step}");
                        assert_one_down(ui, NAME, &slots, path, &format!("click {step}, frame {index}"));
                    }
                });
            }
        }
    }

    #[test]
    fn ixc_045_sealing_asks_for_a_code_and_sends_the_selected_character() {
        fixture_with("code_max=8\nerror_colour=0xff00ff00").ui(0.0, |ui| {
            let mut seal = Seal::default();
            list(&mut seal, ui, SealMode::Seal, &item(31, 17, 0), vec![candidate(4, true, true)]);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_ok"), NAME);
            assert_eq!(seal.panel, Some(Panel::Pick));
            seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_4"), NAME);
            seal.input(ui, &click(ui, NAME, "base_pick/btn_ok"), NAME);
            assert_eq!(seal.panel, Some(Panel::Code));
            assert!(shown(ui, NAME, "base_code") && !shown(ui, NAME, "base_pick"));
            let window = ui.id(NAME).unwrap();
            let entry = ui.control(NAME, "base_code/edit_code").unwrap();
            let tree = &ui.windows.window(window).unwrap().tree;
            assert_eq!(tree.focused_entry(), Some(entry));
            assert!(matches!(&tree.node(entry).unwrap().kind, NodeKind::Entry(style) if style.max_bytes == 8));
            assert_eq!(ui.value(window, entry), "");
            seal.input(ui, &click(ui, NAME, "base_code/btn_confirm"), NAME);
            let notice = ui.core.notices.last().unwrap();
            assert_eq!((notice.text.as_str(), notice.colour), ("Enter code", 0xff00ff00));
            assert!(sent(ui).iter().all(|request| matches!(request, Request::SealList { .. })));
            ui.set_text(NAME, "base_code/edit_code", "pin".into());
            seal.input(ui, &click(ui, NAME, "base_code/btn_confirm"), NAME);
            assert!(matches!(
                sent(ui).last(),
                Some(Request::SealCharacter { seq: 1, at: Pos { area: 1, index: 0 }, serial: 17, character: 82, name, code })
                    if name == "Candidate" && code == "pin"
            ));
            assert!(ui.core.locked(window));
        });
    }

    #[test]
    fn ixc_045_code_panel_without_cancel_closes_only_by_the_window() {
        for (extra, cancellable) in [("", true), ("code_cancellable=false", false)] {
            fixture_with(extra).ui(0.0, |ui| {
                let mut seal = Seal::default();
                // Without a way out the code panel's cancel button is not bound at all.
                let cancel = ui.control(NAME, "base_code/btn_cancel");
                assert_eq!(cancel.is_some(), cancellable, "{extra}");
                let frames = if cancellable {
                    vec![click(ui, NAME, "base_code/btn_cancel"), escape()]
                } else {
                    vec![escape()]
                };
                for frame in frames {
                    list(
                        &mut seal,
                        ui,
                        SealMode::Seal,
                        &item(31, 17, 0),
                        vec![candidate(4, true, true)],
                    );
                    seal.input(ui, &click(ui, NAME, "base_pick/btn_slot_4"), NAME);
                    seal.input(ui, &click(ui, NAME, "base_pick/btn_ok"), NAME);
                    seal.input(ui, &frame, NAME);
                    assert_eq!(ui.visible(NAME), !cancellable, "{extra}");
                }
            });
        }
    }

    #[test]
    fn ixc_046_releasing_needs_a_selected_empty_slot() {
        fixture_with("error_colour=0xff00ff00").ui(0.0, |ui| {
            let mut seal = Seal::default();
            list(
                &mut seal,
                ui,
                SealMode::Unseal,
                &item(32, 19, 0),
                vec![candidate(6, false, true)],
            );
            seal.input(ui, &click(ui, NAME, "base_release/btn_ok"), NAME);
            let notice = ui.core.notices.last().unwrap();
            assert_eq!((notice.text.as_str(), notice.colour), ("Select slot", 0xff00ff00));
            assert_eq!(sent(ui).len(), 1);
            seal.input(ui, &click(ui, NAME, "base_release/btn_slot_6"), NAME);
            seal.input(ui, &click(ui, NAME, "base_release/btn_ok"), NAME);
            assert!(matches!(
                sent(ui).last(),
                Some(Request::UnsealCharacter {
                    seq: 1,
                    at: Pos { area: 1, index: 0 },
                    serial: 19,
                    slot: 6
                })
            ));
            assert!(ui.core.locked(ui.id(NAME).unwrap()));
        });
    }

    #[test]
    fn ixc_047_results_print_in_their_colour_play_the_sound_and_hide_or_stay() {
        fixture_with("ok_colour=0xff00ff00\nerror_colour=0xff0000ff\nsound='sound/fixture'").ui(0.0, |ui| {
            let mut seal = Seal::default();
            for (operation, text) in [(Operation::Bind, "Bound"), (Operation::Release, "Released")] {
                seal.open(ui);
                ui.core.sounds.clear();
                seal.result(ui, operation, ItemCode::Ok, None);
                let notice = ui.core.notices.last().unwrap();
                assert_eq!((notice.text.as_str(), notice.colour), (text, 0xff00ff00));
                assert_eq!(ui.core.sounds, ["sound/fixture"]);
                assert!(!ui.visible(NAME));
            }
            for (operation, text) in [
                (Operation::Bind, "Bind failed"),
                (Operation::Release, "Release failed"),
            ] {
                for detail in [None, Some(detail())] {
                    seal.open(ui);
                    ui.core.sounds.clear();
                    seal.result(ui, operation, ItemCode::Busy, detail.as_ref());
                    let notice = ui.core.notices.last().unwrap();
                    let expected = if detail.is_some() { "Detail 17" } else { text };
                    assert_eq!((notice.text.as_str(), notice.colour), (expected, 0xff0000ff));
                    assert!(ui.core.sounds.is_empty());
                    assert!(ui.visible(NAME));
                }
            }
        });
    }

    #[test]
    fn ixc_048_records_update_fully_partially_and_by_removal_for_the_session() {
        fixture().ui(0.0, |ui| {
            let mut seal = Seal::default();
            let record = |serial, level| SealRecord {
                serial,
                name: "Candidate".into(),
                nation: 1,
                race: 1,
                class: 1,
                level,
                progress: 0,
            };
            let update = |seal: &mut Seal, ui: &mut Ui<'_, '_>, full, records, removed| {
                seal.observe(
                    ui,
                    &ServerMessage::SealRecords {
                        full,
                        records,
                        removed,
                    },
                );
            };
            update(&mut seal, ui, true, vec![record(1, 5), record(2, 6)], vec![]);
            update(&mut seal, ui, false, vec![record(2, 7), record(3, 8)], vec![1]);
            let levels = |seal: &Seal| {
                let mut levels: Vec<_> = seal.records.values().map(|row| (row.serial, row.level)).collect();
                levels.sort_unstable();
                levels
            };
            assert_eq!(levels(&seal), [(2, 7), (3, 8)]);
            // Records are kept across a zone change; a full list replaces them all.
            seal.observe(
                ui,
                &ServerMessage::ZoneChange {
                    zone: 2,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            );
            assert_eq!(levels(&seal), [(2, 7), (3, 8)]);
            update(&mut seal, ui, true, vec![record(4, 9)], vec![]);
            assert_eq!(levels(&seal), [(4, 9)]);
        });
    }

    #[test]
    fn ixc_050_information_fills_every_placeholder_cell_and_page_label() {
        let profile = UI_PROFILE.replace(
            "[ixc.seal.info]",
            "[ixc.cells.char_seal_info]
places=[{control='area_place0',pos={area=1,index=0}},{control='area_place1',pos={area=1,index=1}}]
place_counts=[{control='text_count0',pos={area=1,index=0}},{control='text_count1',pos={area=1,index=1}}]
[ixc.seal.info]",
        )
        .replace(
            "{name} {level} {stat:example} {page:4}",
            "{name}|{level}|{race}|{class}|{money}|{money:int:grouped}|{free_stat_points}|{free_skill_points}|{stat:example}|{page:4}|{stat:missing}|{page:5}",
        )
        .replace(
            "page_labels=[{classes=[1],controls=['text_page']}]",
            "page_labels=[{classes=[1],controls=['text_page']},{classes=[2],controls=['text_label','text_page']}]",
        );
        let mut fixture = fixture_from(&profile);
        let stats = crate::m13::tests::table("stats", "[[row]]\nid = 4\nkey = 'example'\n");
        fixture.tables.insert("stats".into(), stats);
        let info = |serial| ServerMessage::SealInfo {
            serial,
            character: character(),
            stats: vec![StatValue { id: 4, value: 0 }],
            free_stat_points: 3,
            free_skill_points: 0,
            pages: vec![
                crate::session::m13::SealSkillPage { page: 4, points: 11 },
                crate::session::m13::SealSkillPage { page: 6, points: 0 },
            ],
            money: 1_234_567,
            places: vec![crate::session::m13::SealPlace {
                pos: core::pos((1, 0)),
                item: 31,
                count: 2,
                durability: 0,
                state: 0,
            }],
        };
        let mut seal = Seal::default();
        fixture.ui(0.0, |ui| {
            seal.observe(
                ui,
                &ServerMessage::SealRecords {
                    full: true,
                    records: vec![SealRecord {
                        serial: 40,
                        name: "Candidate".into(),
                        nation: 1,
                        race: 1,
                        class: 1,
                        level: 6,
                        progress: 0,
                    }],
                    removed: vec![],
                },
            );
            let owner = ui.id(ITEMS).unwrap();
            seal.inspect(ui, owner, 40);
            seal.observe(ui, &info(40));
            seal.observe(ui, &response(0, ItemCode::Ok));
            assert!(ui.visible(INFO));
            assert_eq!(
                label(ui, INFO, "text_info"),
                "Candidate|6|Sample Race|Sample Class|1,234,567|1,234,567|3|0|0|11||0"
            );
            // Q-2012: `{page:5}` has no row and prints 0; the unresolved `{stat:missing}` stays empty.
            assert_eq!(label(ui, INFO, "text_page"), "0");
            // A page label shows when any row for the class names it.
            assert!(shown(ui, INFO, "text_page") && !shown(ui, INFO, "text_label"));
            let window = ui.id(INFO).unwrap();
            assert_eq!(
                ui.core
                    .item(Source::Merchant(window, 0))
                    .map(|item| (item.item, item.count)),
                Some((31, 2))
            );
            // A missing place clears its icon and count.
            assert!(ui.core.item(Source::Merchant(window, 1)).is_none());
            assert_eq!(label(ui, INFO, "text_count1"), "");
            assert_eq!(
                seal.hover(ui.core, ui.windows, window, {
                    let [l, t, r, b] = ui.layout_rect(INFO, "area_place0").unwrap();
                    CursorPosition {
                        x: f64::from(l + r) / 2.0,
                        y: f64::from(t + b) / 2.0,
                    }
                })
                .map(|hovered| hovered.kind),
                Some(Kind::View)
            );
        });
    }

    /// Rebinds the windows after a test changed their trees, then runs `run` with those bindings.
    fn rebound<R>(ui: &mut Ui<'_, '_>, run: impl FnOnce(&mut Ui<'_, '_>) -> R) -> R {
        let mut bindings = crate::m13::Windows::default();
        bindings.register(ui.windows, ui.data.profile, 1);
        bindings.diagnose(ui.windows, ui.data.profile, ui.data.tables, |_, _, _| {});
        let data = &ui.data;
        run(&mut Ui {
            windows: &mut *ui.windows,
            bindings: &bindings,
            item_windows: ui.item_windows,
            core: &mut *ui.core,
            data: core::Data {
                profile: data.profile,
                item_profile: data.item_profile,
                tables: data.tables,
                catalog: data.catalog,
                language: data.language,
                player: data.player,
                rows: data.rows,
                options: data.options,
            },
            own: ui.own,
            own_form: ui.own_form,
            character: ui.character,
            gm: ui.gm,
            retired: &mut *ui.retired,
            name: ui.name,
            now: ui.now,
            preview_catalog: ui.preview_catalog,
            item_reply_name: ui.item_reply_name,
            effects: Vec::new(),
        })
    }

    #[test]
    fn ixc_050_information_resolves_cells_and_counts_sharing_an_id_by_kind() {
        // Worn cells are areas "5" to "9" bound to worn indices 13, 5, 6, 7 and 8; bag cells 5 to 9 are areas
        // "19" to "23" and their counts are texts "5" to "9", which share IDs with the worn areas (HUD-002).
        let worn = [("5", 13), ("6", 5), ("7", 6), ("8", 7), ("9", 8)];
        let mut places: Vec<_> = worn
            .iter()
            .map(|(control, index)| format!("{{control='{control}',pos={{area=0,index={index}}}}}"))
            .collect();
        places.extend((5..10).map(|bag| format!("{{control='{}',pos={{area=1,index={bag}}}}}", bag + 14)));
        let counts: Vec<_> = (5..10)
            .map(|bag| format!("{{control='{bag}',pos={{area=1,index={bag}}}}}"))
            .collect();
        let profile = UI_PROFILE.replace(
            "[ixc.seal.info]",
            &format!(
                "[ixc.cells.char_seal_info]\nplaces=[{}]\nplace_counts=[{}]\n[ixc.seal.info]",
                places.join(","),
                counts.join(",")
            ),
        );
        let mut fixture = fixture_info(
            &profile,
            &[
                "5", "6", "7", "8", "9", "19", "20", "21", "22", "23", "5", "6", "7", "8", "9",
            ],
        );
        let place = |index, item| crate::session::m13::SealPlace {
            pos: core::pos((0, index)),
            item,
            count: 1,
            durability: 0,
            state: 0,
        };
        let info = ServerMessage::SealInfo {
            serial: 40,
            character: character(),
            stats: vec![],
            free_stat_points: 0,
            free_skill_points: 0,
            pages: vec![],
            money: 0,
            places: vec![place(5, 31), place(6, 32), place(8, 33)],
        };
        fixture.ui(0.0, |ui| {
            // The fixture layout makes every digit ID a text: the first node with each ID becomes an area cell.
            let window = ui.id(INFO).unwrap();
            let tree = &mut ui.windows.window_mut(window).unwrap().tree;
            let root = tree.root().unwrap();
            let mut areas = BTreeMap::new();
            let mut texts = BTreeMap::new();
            for child in tree.node(root).unwrap().children().to_vec() {
                let node = tree.node_mut(child).unwrap();
                let Ok(id) = node.control_id.parse::<u16>() else {
                    continue;
                };
                if let std::collections::btree_map::Entry::Vacant(entry) = areas.entry(id) {
                    node.kind = NodeKind::Area {
                        area_kind: cs_formats::layout::AreaKind::Name("fixture".into()),
                    };
                    entry.insert(child);
                } else {
                    texts.insert(id, child);
                }
            }
            assert_eq!(texts.len(), 5);
            rebound(ui, |ui| {
                let mut seal = Seal::default();
                seal.observe(
                    ui,
                    &ServerMessage::SealRecords {
                        full: true,
                        records: vec![SealRecord {
                            serial: 40,
                            name: "Candidate".into(),
                            nation: 1,
                            race: 1,
                            class: 1,
                            level: 6,
                            progress: 0,
                        }],
                        removed: vec![],
                    },
                );
                let owner = ui.id(ITEMS).unwrap();
                seal.inspect(ui, owner, 40);
                seal.observe(ui, &info);
                seal.observe(ui, &response(0, ItemCode::Ok));
                assert!(ui.visible(INFO));
                let tree = &ui.windows.window(window).unwrap().tree;
                let drawn: Vec<_> = seal
                    .info_cells
                    .iter()
                    .filter_map(|cell| {
                        let item = ui.core.item(cell.source)?;
                        let node = tree.node(cell.node).unwrap();
                        let area = matches!(node.kind, NodeKind::Area { .. });
                        Some((node.control_id.clone(), area, item.item))
                    })
                    .collect();
                // Each worn item shows in its worn area, and no bag cell (or count text inside one) shows an item.
                assert_eq!(
                    drawn,
                    [
                        ("6".into(), true, 31),
                        ("7".into(), true, 32),
                        ("9".into(), true, 33)
                    ]
                );
                // Bag cell N's count is the text N, not the worn area sharing that ID.
                for bag in 5..10 {
                    let cell = seal
                        .info_cells
                        .iter()
                        .find(|cell| cell.node == areas[&(bag + 14)])
                        .unwrap();
                    assert!(ui.core.item(cell.source).is_none(), "bag cell {bag}");
                    assert_eq!(cell.count, Some(texts[&bag]), "bag cell {bag}");
                }
                for (control, _) in worn {
                    let cell = seal
                        .info_cells
                        .iter()
                        .find(|cell| cell.node == areas[&control.parse().unwrap()]);
                    assert_eq!(cell.unwrap().count, None, "worn cell {control}");
                }
            });
        });
    }

    #[test]
    fn ixc_050_q2010_single_cell_shows_only_the_record_s_last_item_in_binding_order() {
        // The places bindings list the shoulder (worn 13) before the hands (worn 5 and 7), as the profile's slot
        // order does; areas "19" to "23" are bag cells 5 to 9 and texts "5" to "9" their counts.
        let worn = [("5", 13), ("6", 5), ("7", 6), ("8", 7), ("9", 8)];
        let mut places: Vec<_> = worn
            .iter()
            .map(|(control, index)| format!("{{control='{control}',pos={{area=0,index={index}}}}}"))
            .collect();
        places.extend((5..10).map(|bag| format!("{{control='{}',pos={{area=1,index={bag}}}}}", bag + 14)));
        let counts: Vec<_> = (5..10)
            .map(|bag| format!("{{control='{bag}',pos={{area=1,index={bag}}}}}"))
            .collect();
        let profile = UI_PROFILE.replace(
            "[ixc.seal.info]",
            &format!(
                "[ixc.cells.char_seal_info]\nplaces=[{}]\nplace_counts=[{}]\n[ixc.seal.info]\nsingle_cell='9'",
                places.join(","),
                counts.join(",")
            ),
        );
        let mut fixture = fixture_info(
            &profile,
            &[
                "5", "6", "7", "8", "9", "19", "20", "21", "22", "23", "5", "6", "7", "8", "9",
            ],
        );
        let place = |area, index, item, count| crate::session::m13::SealPlace {
            pos: core::pos((area, index)),
            item,
            count,
            durability: 0,
            state: 0,
        };
        let info = |serial, places| ServerMessage::SealInfo {
            serial,
            character: character(),
            stats: vec![],
            free_stat_points: 0,
            free_skill_points: 0,
            pages: vec![],
            money: 0,
            places,
        };
        fixture.ui(0.0, |ui| {
            let window = ui.id(INFO).unwrap();
            let tree = &mut ui.windows.window_mut(window).unwrap().tree;
            let root = tree.root().unwrap();
            let mut areas = BTreeMap::new();
            let mut texts = BTreeMap::new();
            for child in tree.node(root).unwrap().children().to_vec() {
                let node = tree.node_mut(child).unwrap();
                let Ok(id) = node.control_id.parse::<u16>() else {
                    continue;
                };
                if let std::collections::btree_map::Entry::Vacant(entry) = areas.entry(id) {
                    node.kind = NodeKind::Area {
                        area_kind: cs_formats::layout::AreaKind::Name("fixture".into()),
                    };
                    entry.insert(child);
                } else {
                    texts.insert(id, child);
                }
            }
            rebound(ui, |ui| {
                let mut seal = Seal::default();
                seal.observe(
                    ui,
                    &ServerMessage::SealRecords {
                        full: true,
                        records: [40, 41]
                            .map(|serial| SealRecord {
                                serial,
                                name: "Candidate".into(),
                                nation: 1,
                                race: 1,
                                class: 1,
                                level: 6,
                                progress: 0,
                            })
                            .to_vec(),
                        removed: vec![],
                    },
                );
                let owner = ui.id(ITEMS).unwrap();
                let drawn = |seal: &Seal, ui: &Ui<'_, '_>| -> Vec<(String, u32)> {
                    let tree = &ui.windows.window(window).unwrap().tree;
                    seal.info_cells
                        .iter()
                        .filter_map(|cell| {
                            let item = ui.core.item(cell.source)?;
                            Some((tree.node(cell.node).unwrap().control_id.clone(), item.item))
                        })
                        .collect()
                };
                // The mace (worn 5), the shield (worn 7) and the shoulder (worn 13): by the bindings' order the
                // shield is last, though the shoulder has the highest index; it shows in area "9" alone.
                seal.inspect(ui, owner, 40);
                seal.observe(
                    ui,
                    &info(
                        40,
                        vec![place(0, 5, 31, 1), place(0, 7, 33, 1), place(0, 13, 35, 1)],
                    ),
                );
                seal.observe(ui, &response(0, ItemCode::Ok));
                assert!(ui.visible(INFO));
                assert_eq!(drawn(&seal, ui), [("9".to_owned(), 33)]);
                let single = seal
                    .info_cells
                    .iter()
                    .filter(|cell| cell.node == areas[&9])
                    .collect::<Vec<_>>();
                assert_eq!(single.len(), 1, "area 9 is one cell");
                assert_eq!(single[0].count, None);
                // A bag item comes after every worn item; no count string shows, even for a stack. A fresh window
                // state, since the request interval holds a second request back.
                let records = seal.records.clone();
                let mut seal = Seal {
                    records,
                    ..Seal::default()
                };
                seal.inspect(ui, owner, 41);
                seal.observe(ui, &info(41, vec![place(1, 6, 36, 4), place(0, 13, 35, 1)]));
                seal.observe(ui, &response(1, ItemCode::Ok));
                assert_eq!(drawn(&seal, ui), [("9".to_owned(), 36)]);
                let tree = &ui.windows.window(window).unwrap().tree;
                for bag in 5..10 {
                    let text = tree.node(texts[&bag]).unwrap().text.clone().unwrap_or_default();
                    assert_eq!(text, "", "count text {bag}");
                }
            });
        });
    }
}
