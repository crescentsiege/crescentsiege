//! Siege registration, schedules, castle administration and the catapult bar.

use std::{collections::BTreeMap, num::NonZeroU8};

use cs_formats::{layout::NodeKind, strings::format::Value, table::Value as Column};
use cs_profile::{ProfileValue, engine::front::MessageStyle};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    input::{NamedKey, UiInput},
    message_box::BoxAnswer,
    windows::WindowId,
};
use cs_world::{entities::Life, zone::Emblem};

use super::{
    FrontRuntime,
    dialogs::key,
    rulers_runtime::{parse_wire, wire_names},
};
use crate::{
    m10::{field, profile_str},
    m12::{integer, list},
    session::{messages::ServerMessage, war::*},
};

wire_names!(SiegeOp: Apply => "apply", Cancel => "cancel", Schedule => "schedule", Assault => "assault",
    Challengers => "challengers", Defenders => "defenders", Collect => "collect", Tariff => "tariff",
    SetRate => "set_rate", SetFee => "set_fee");
wire_names!(SiegeScheduleKind: RegisterFrom => "register_from", RegisterUntil => "register_until", Siege => "siege");

pub(super) const FEE_PROMPT: &str = "wkc.siege.fee_prompt";
const FEE_DIGITS: u16 = 19;

const GUARD: &[(&str, &str)] = &[
    ("btn_request", "request:challengers"),
    ("btn_schedule", "request:schedule"),
    ("btn_sudden", "request:assault"),
    ("btn_close", "close"),
];
const CLAN_COLUMNS: [&str; 3] = ["list_nation", "list_number", "list_knights"];
const SCHEDULE_COLUMNS: [&str; 3] = ["list_warfare", "list_day", "list_time"];
const TABLES: [(&str, [&str; 3]); 3] = [
    ("siege_applicants", CLAN_COLUMNS),
    ("siege_defenders", CLAN_COLUMNS),
    ("siege_schedule", SCHEDULE_COLUMNS),
];

#[derive(Default)]
pub(super) struct Siege {
    castle: Option<u8>,
    tax: Option<u64>,
    registration_fee: Option<u64>,
    own_listed: bool,
    rates: BTreeMap<u8, u8>,
    rate: Option<Rate>,
    pending_rate: Option<Rate>,
    owners: BTreeMap<u8, ClanTag>,
    catapult_form: Option<u32>,
}

#[derive(Clone, Copy)]
struct Rate {
    town: u8,
    initial: u8,
    value: u8,
}

enum SiegeEdit {
    Rate(Rate),
    Fee(u64),
}

impl FrontRuntime {
    pub(super) fn observe_siege(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ZoneChange { .. } => {
                self.close_box(FEE_PROMPT);
                self.war.siege = Siege::default();
            }
            ServerMessage::CastleOwner { castle, owner } => {
                if let Some(owner) = owner {
                    self.war.siege.owners.insert(*castle, owner.clone());
                    if owner.clan != 0 && owner.symbol != 0 {
                        self.advertise_symbol(owner.clan, owner.symbol, false);
                    }
                } else {
                    self.war.siege.owners.remove(castle);
                }
            }
            ServerMessage::SiegeOpen {
                npc,
                window,
                castle,
                tax,
            } => {
                self.close_box(FEE_PROMPT);
                for name in super::dialogs::CASTLE_WINDOWS
                    .iter()
                    .take_while(|name| **name != "cloak_list")
                {
                    if *name != "confirm_box" || self.war_npc(name).is_some() {
                        self.war_dismiss(name);
                    }
                }
                let owners = std::mem::take(&mut self.war.siege.owners);
                let catapult_form = self.war.siege.catapult_form;
                self.war.siege = Siege {
                    castle: Some(*castle),
                    tax: *tax,
                    owners,
                    catapult_form,
                    ..Siege::default()
                };
                let name = match window {
                    SiegeWindow::Guard => "castle_guard",
                    SiegeWindow::Administration => "castle_admin",
                };
                self.war_show(name, Some(*npc));
                if let Some(button) = self.war_node_mut("castle_admin", "btn_taxcollection") {
                    button.disabled = tax.is_none();
                }
            }
            ServerMessage::SiegeReply {
                op,
                code,
                castle,
                clans,
                applicants,
                chosen,
                fee,
                schedule,
                rates,
                collected,
                own_listed,
            } if self.war.siege.castle == Some(*castle) => {
                let Some(source) = self.war_reply("SiegeReply", op.wire()) else {
                    return;
                };
                let Some(npc) = self.war_npc(source) else { return };
                let success = *code == WkcCode::Ok;
                let mut changed = None;
                match op {
                    SiegeOp::Challengers | SiegeOp::Defenders if success => {
                        let target = if *op == SiegeOp::Challengers {
                            "siege_applicants"
                        } else {
                            "siege_defenders"
                        };
                        if self.war_show(target, Some(npc)) {
                            if source != target {
                                self.war_hide(source);
                            }
                            self.siege_clans(target, clans);
                            if *op == SiegeOp::Challengers {
                                self.siege_applicants(*applicants, *chosen, *fee, *own_listed, schedule);
                            }
                        }
                    }
                    SiegeOp::Schedule if success => {
                        if self.war_show("siege_schedule", Some(npc)) {
                            if source != "siege_schedule" {
                                self.war_hide(source);
                            }
                            self.siege_schedule(schedule);
                        }
                    }
                    SiegeOp::Apply | SiegeOp::Cancel => {
                        self.siege_send(source, SiegeOp::Challengers, None);
                    }
                    SiegeOp::Tariff if success => {
                        self.war.siege.rates = rates.iter().map(|rate| (rate.town, rate.rate)).collect();
                        self.war_show("castle_tariff", Some(npc));
                        let unavailable = self.content.profile.str("wkc.siege.fee_button")
                            == Some("request:set_fee")
                            && self.content.profile.str(FEE_PROMPT).is_none();
                        if unavailable && let Some(button) = self.war_node_mut("castle_tariff", "btn_fee") {
                            button.disabled = true;
                        }
                    }
                    SiegeOp::SetFee if success => {
                        if let Some(fee) = fee {
                            let grouped = self.war_grouped(*fee);
                            let fee = Value::Shown {
                                text: &grouped,
                                number: *fee,
                            };
                            let line = self.war_format("wkc.siege.fee_changed", &[("fee", fee)]);
                            self.siege_info_line(line);
                        }
                        return;
                    }
                    SiegeOp::Collect if success => {
                        self.war.siege.tax = Some(0);
                    }
                    SiegeOp::SetRate => {
                        if let Some(rate) = self.war.siege.pending_rate.take()
                            && success
                        {
                            let value = rates
                                .iter()
                                .find(|entry| entry.town == rate.town)
                                .map_or(rate.value, |entry| entry.rate);
                            self.war.siege.rates.insert(rate.town, value);
                            changed = Some((rate.town, value));
                        }
                    }
                    _ => {}
                }
                let grouped = collected.map(|a| self.war_grouped(a)).unwrap_or_default();
                let amount = collected.map_or(Value::Blank, |number| Value::Shown {
                    text: &grouped,
                    number,
                });
                self.war_result_to("SiegeReply", Some(op.wire()), *code, &[("amount", amount)], false);
                if let Some((town, value)) = changed {
                    let line = self.siege_town_text(town, "changed", value).unwrap_or_default();
                    self.siege_info_line(line);
                }
            }
            _ => {}
        }
    }

    fn siege_info_line(&mut self, line: String) {
        let colour = self
            .content
            .profile
            .int("wkc.siege.info_colour")
            .unwrap_or(u32::MAX.into()) as u32;
        self.war_line(line, colour, false);
    }

    fn siege_castle(&self, castle: u8) -> Option<&ProfileValue> {
        self.content
            .profile
            .list("castle.definitions")?
            .iter()
            .find(|row| integer(row, "id") == Some(i64::from(castle)))
    }

    pub(super) fn castle_emblem(&self, zone: u16) -> Option<(NonZeroU8, Emblem)> {
        let slot = NonZeroU8::new(self.content.profile.int("wkc.siege.flag_slot")? as u8)?;
        let zone_id = ProfileValue::Int(i64::from(zone));
        let castles = self.content.profile.list("castle.definitions")?;
        let castle = castles.iter().find(|castle| {
            let in_town = list(castle, "towns")
                .iter()
                .any(|town| matches!(town, ProfileValue::List(zones) if zones.contains(&zone_id)));
            in_town
                || integer(castle, "war").is_some_and(|war| {
                    self.war
                        .status
                        .war_has_zone(&self.content.profile, war as u16, zone)
                })
        })?;
        let owner = self.war.siege.owners.get(&(integer(castle, "id")? as u8));
        let texture = owner.and_then(|owner| self.plate_symbol(owner.clan, owner.symbol));
        Some((slot, texture.map_or(Emblem::Hidden, Emblem::Texture)))
    }

    fn siege_send(&mut self, source: &'static str, op: SiegeOp, edit: Option<SiegeEdit>) -> bool {
        let (Some(npc), Some(castle)) = (self.war_npc(source), self.war.siege.castle) else {
            return false;
        };
        let (town, rate, fee) = match (op, edit) {
            (SiegeOp::SetRate, Some(SiegeEdit::Rate(rate))) => (Some(rate.town), Some(rate.value), None),
            (SiegeOp::SetFee, Some(SiegeEdit::Fee(fee))) => (None, None, Some(fee)),
            (SiegeOp::SetRate | SiegeOp::SetFee, _) | (_, Some(_)) => return false,
            (_, None) => (None, None, None),
        };
        self.war_request(
            source,
            "SiegeReply",
            op.wire(),
            ClientMessage::SiegeRequest {
                npc,
                castle,
                op,
                town,
                rate,
                fee,
            },
        )
    }

    fn open_siege_fee(&mut self) {
        let text = self.war_format(FEE_PROMPT, &[]);
        if !text.is_empty()
            && self.competition_box(FEE_PROMPT, text, None, MessageStyle::OkCancel, Some(FEE_DIGITS))
            && let Some(box_) = self.ui.messages.focused_mut()
            && let Some(entry) = box_.tree.focused_entry().and_then(|id| box_.tree.node_mut(id))
            && let NodeKind::Entry(spec) = &mut entry.kind
        {
            spec.digits = true;
        }
    }

    pub(super) fn siege_box_answer(&mut self, role: &str, answer: BoxAnswer, text: Option<&str>) -> bool {
        if role != FEE_PROMPT {
            return false;
        }
        let tariff = "castle_tariff";
        if answer == BoxAnswer::Ok
            && self.war_active(tariff)
            && let Some(text) = text.filter(|text| {
                text.len() <= usize::from(FEE_DIGITS) && text.bytes().all(|byte| byte.is_ascii_digit())
            })
            && let Ok(fee) = text.parse::<u64>()
            && fee <= i64::MAX as u64
        {
            self.siege_send(tariff, SiegeOp::SetFee, Some(SiegeEdit::Fee(fee)));
        }
        true
    }

    fn siege_action(&mut self, source: &'static str, action: &str) {
        if action == "close" {
            self.war_hide(source);
        } else if let Some(op) = action.strip_prefix("request:").and_then(parse_wire::<SiegeOp>) {
            self.siege_send(source, op, None);
        }
    }

    fn siege_day(&self, row: &SiegeSchedule) -> String {
        self.siege_label("wkc.siege.day", &(u16::from(row.weekday) + 1).to_string())
    }

    fn siege_label(&self, key: &str, entry: &str) -> String {
        self.content
            .profile
            .get(key)
            .and_then(|value| field(value, entry))
            .and_then(profile_str)
            .map_or_else(String::new, |id| self.war_text(id, &[]))
    }

    fn siege_clans(&mut self, window: &str, rows: &[SiegeClan]) {
        let columns = [
            rows.iter()
                .map(|row| {
                    let nation = self
                        .content
                        .tables
                        .get("nations")
                        .and_then(|table| table.get(u32::from(row.nation)));
                    match nation.and_then(|row| row.get("name")) {
                        Some(Column::Text(id)) => self.war_text(id, &[]),
                        _ => self.war_format("wkc.siege.no_nation", &[]),
                    }
                })
                .collect(),
            rows.iter().map(|row| row.members.to_string()).collect(),
            rows.iter().map(|row| row.clan.name.clone()).collect(),
        ];
        self.siege_list(window, CLAN_COLUMNS, columns);
    }

    fn siege_applicants(
        &mut self,
        applicants: u16,
        chosen: u8,
        fee: Option<u64>,
        listed: bool,
        schedule: &[SiegeSchedule],
    ) {
        let window = "siege_applicants";
        self.war.siege.registration_fee = fee;
        self.war.siege.own_listed = listed;
        if self.war_npc("confirm_box").is_some() {
            self.war_hide("confirm_box");
        }
        self.war_hidden(window, "btn_application", listed);
        self.war_hidden(window, "btn_application_cancel", !listed);
        let fee = fee.map(|fee| (self.war_grouped(fee), fee));
        let applicants = u64::from(applicants);
        let chosen = u64::from(chosen);
        for (control, key, arg, value) in [
            (
                "text_applicationcount",
                "wkc.siege.applicants_text",
                "count",
                Some((applicants.to_string(), applicants)),
            ),
            (
                "text_challengercount",
                "wkc.siege.chosen_text",
                "count",
                Some((chosen.to_string(), chosen)),
            ),
            ("text_money", "wkc.siege.fee_text", "fee", fee),
        ] {
            let value = value.as_ref().map(|(text, number)| (text.as_str(), *number));
            self.war_text_set(window, control, self.war_value(key, arg, value));
        }
        let from = schedule
            .iter()
            .find(|row| row.kind == SiegeScheduleKind::RegisterFrom);
        let until = schedule
            .iter()
            .find(|row| row.kind == SiegeScheduleKind::RegisterUntil);
        let date = if let (Some(from), Some(until)) = (from, until) {
            self.war_format(
                "wkc.siege.dates",
                &[
                    ("from_day", Value::Text(&self.siege_day(from))),
                    ("from_time", Value::Text(&siege_time(from))),
                    ("until_day", Value::Text(&self.siege_day(until))),
                    ("until_time", Value::Text(&siege_time(until))),
                ],
            )
        } else {
            self.war_format("wkc.siege.dates_none", &[])
        };
        self.war_text_set(window, "text_date", date);
    }

    fn siege_schedule(&mut self, rows: &[SiegeSchedule]) {
        self.siege_list(
            "siege_schedule",
            SCHEDULE_COLUMNS,
            [
                rows.iter()
                    .map(|row| self.siege_label("wkc.siege.kind", row.kind.wire()))
                    .collect(),
                rows.iter().map(|row| self.siege_day(row)).collect(),
                rows.iter().map(siege_time).collect(),
            ],
        );
    }

    fn siege_list(&mut self, window: &str, controls: [&str; 3], columns: [Vec<String>; 3]) {
        let Some(id) = self.war_window(window) else { return };
        let nodes = controls.map(|control| self.war_control(window, control));
        let Some(tree) = self.ui.windows.window_mut(id).map(|window| &mut window.tree) else {
            return;
        };
        let scale = tree.scale();
        let metrics = self.controls.text_metrics();
        use cs_ui::text::TextMetrics;
        let mut range = 0;
        for (id, column) in nodes.into_iter().zip(columns) {
            if let Some(node) = id.and_then(|id| tree.node_mut(id))
                && let (NodeKind::List { font, .. }, ControlState::List(list)) =
                    (&node.kind, &mut node.control)
            {
                let line = metrics
                    .measure(font, scale.factor() as f32, "")
                    .line_height
                    .round()
                    .max(1.0) as i32;
                let advance = line.saturating_add(scale.pixels(list.spacing)).max(1);
                let [_, top, _, bottom] = node.rect;
                let room = bottom.saturating_sub(top).saturating_sub(line).saturating_sub(1);
                let visible = if room >= 0 { 1 + room / advance } else { 0 };
                range = range.max(column.len().saturating_sub(visible as usize) as i32);
                list.set_rows(column.into_iter().map(Row::new).collect());
                list.set_first_row(0);
                list.set_selected(None);
                node.disabled = true;
            }
        }
        self.war_scrollbar(window, "scrollbar", range, 0, false);
    }

    fn war_scrollbar(&mut self, name: &str, control: &str, max: i32, value: i32, hide_arrows: bool) {
        let (Some(window), Some(bar)) = (self.war_window(name), self.war_control(name, control)) else {
            return;
        };
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let Some(node) = tree.node(bar) else { return };
        for id in node.children().to_vec() {
            let Some(node) = tree.node_mut(id) else { continue };
            if let ControlState::Slider(slider) = &mut node.control
                && node.role == 0
            {
                slider.set(0, max, value);
            }
            if hide_arrows && matches!(node.kind, NodeKind::Button { .. }) && node.role <= 1 {
                tree.set_hidden(id, true);
            }
        }
    }

    pub(in crate::front) fn war_siege_wheel(&self, input: &mut UiInput) {
        if input.wheel == [0.0; 2] || self.ui.messages.focused().is_some() {
            return;
        }
        // UIS-020 (Q-2594): the window under the cursor is the front-most one holding it by the mouse walk's test.
        if let Some(point) = input.cursor
            && self
                .ui
                .windows
                .window_at(point, |_| true)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| TABLES.iter().any(|(name, _)| *name == window.name()))
        {
            input.wheel = [0.0; 2];
        }
    }

    fn siege_scroll_input(&mut self, frame: &UiFrame) {
        for (window, columns) in TABLES {
            let bar = self.war_control(window, "scrollbar");
            if let Some(value) = frame.events.iter().find_map(|event| match event {
                UiEvent::ValueChanged { node, value } if Some(*node) == bar => Some(*value),
                _ => None,
            }) {
                for control in columns {
                    if let Some(node) = self.war_node_mut(window, control)
                        && let ControlState::List(list) = &mut node.control
                    {
                        list.set_selected(None);
                        list.set_first_row(value.max(0) as usize);
                    }
                }
            }
        }
    }

    fn open_siege_confirmation(&mut self) {
        let Some(fee) = self.war.siege.registration_fee else {
            return;
        };
        let Some(npc) = self.war_npc("siege_applicants") else {
            return;
        };
        let grouped = self.war_grouped(fee);
        let line = self.war_format(
            "wkc.siege.cancel_confirm",
            &[(
                "fee",
                Value::Shown {
                    text: &grouped,
                    number: fee,
                },
            )],
        );
        if !line.is_empty()
            && self.war_control("confirm_box", "text_msg").is_some()
            && self.war_control("confirm_box", "btn_ok").is_some()
            && self.war_show("confirm_box", Some(npc))
        {
            self.war_text_set("confirm_box", "text_msg", line);
        }
    }

    fn siege_town(&self, town: u8) -> Option<&ProfileValue> {
        self.content
            .profile
            .list("wkc.siege.towns")?
            .iter()
            .find(|row| integer(row, "town") == Some(i64::from(town)))
    }

    fn siege_town_text(&self, town: u8, key: &str, rate: u8) -> Option<String> {
        let id = field(self.siege_town(town)?, key).and_then(profile_str)?;
        Some(if key == "prompt" {
            self.war_text(id, &[])
        } else {
            self.war_text(id, &[("rate", Value::UInt(rate.into()))])
        })
    }

    fn open_siege_town(&mut self, town: u8) {
        let Some(&value) = self.war.siege.rates.get(&town) else {
            return;
        };
        if self.war_show("castle_rate_message", self.war_npc("castle_tariff")) {
            let message = self
                .siege_town_text(town, "message", value)
                .unwrap_or_else(|| format!("{value}%"));
            self.war_text_set("castle_rate_message", "text_warfareTax", message);
            self.war.siege.rate = Some(Rate {
                town,
                initial: value,
                value,
            });
        }
    }

    pub(super) fn advance_siege(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        self.advance_catapult();
        if modal {
            return;
        }
        if let Some(name) = super::dialogs::CASTLE_WINDOWS
            .iter()
            .copied()
            .take_while(|name| *name != "cloak_list")
            .find(|name| escape.is_some() && self.war_window(name) == escape && self.war_npc(name).is_some())
        {
            self.war_hide(name);
            return;
        }
        self.siege_scroll_input(frame);
        for child in [
            "confirm_box",
            "castle_collect",
            "castle_rate_message",
            "castle_rate",
        ] {
            if self.war_visible(child) && self.war_npc(child).is_some() {
                if self.war_active(child) {
                    self.siege_child_input(frame, child);
                }
                return;
            }
        }
        if self.war_active("castle_guard")
            && let Some(&(path, default)) = GUARD
                .iter()
                .find(|(path, _)| self.war_pressed(frame, "castle_guard", path))
        {
            let action = self
                .content
                .profile
                .get("wkc.siege.guard")
                .and_then(|row| field(row, path))
                .and_then(profile_str)
                .unwrap_or(default)
                .to_owned();
            self.siege_action("castle_guard", &action);
        }
        for (window, buttons) in [
            (
                "siege_applicants",
                &[
                    ("btn_application", SiegeOp::Apply),
                    ("btn_castlekeep", SiegeOp::Defenders),
                ][..],
            ),
            (
                "siege_defenders",
                &[
                    ("btn_refresh", SiegeOp::Defenders),
                    ("btn_application", SiegeOp::Challengers),
                ][..],
            ),
            ("siege_schedule", &[("btn_refresh", SiegeOp::Schedule)][..]),
        ] {
            if !self.war_active(window) {
                continue;
            }
            if self.war_pressed(frame, window, "btn_close") || self.war_pressed(frame, window, "btn_ok") {
                self.war_hide(window);
            } else if self.war_pressed(frame, window, "btn_application_cancel") {
                self.open_siege_confirmation();
            } else if let Some(&(_, op)) = buttons
                .iter()
                .find(|(path, _)| self.war_pressed(frame, window, path))
            {
                self.siege_send(window, op, None);
            }
        }
        self.siege_admin_input(frame);
    }

    fn siege_admin_input(&mut self, frame: &UiFrame) {
        let admin = "castle_admin";
        if self.war_active(admin) && !self.war_visible("castle_tariff") {
            if self.war_pressed(frame, admin, "btn_close") {
                self.war_hide(admin);
            } else if self.war_pressed(frame, admin, "btn_taxchange") {
                self.siege_send(admin, SiegeOp::Tariff, None);
            } else if self.war_pressed(frame, admin, "btn_administration") {
                let action = self
                    .content
                    .profile
                    .str("wkc.siege.maintenance")
                    .unwrap_or("close")
                    .to_owned();
                self.siege_action(admin, &action);
            } else if self.war_pressed(frame, admin, "btn_taxcollection")
                && let Some(tax) = self.war.siege.tax
            {
                if tax == 0 {
                    self.war_box(self.war_format("wkc.siege.no_tax", &[]));
                } else if self.war_control("castle_collect", "text_tax").is_some()
                    && self.war_control("castle_collect", "btn_levy").is_some()
                    && self.war_show("castle_collect", self.war_npc(admin))
                {
                    let grouped = self.war_grouped(tax);
                    let amount = Value::Shown {
                        text: &grouped,
                        number: tax,
                    };
                    let text = self.war_format("wkc.siege.collect_text", &[("amount", amount)]);
                    self.war_text_set("castle_collect", "text_tax", text);
                }
            }
        }
        let tariff = "castle_tariff";
        if self.war_active(tariff) {
            if self.war_pressed(frame, tariff, "btn_close") {
                self.war_hide(tariff);
            } else if self.war_pressed(frame, tariff, "btn_fee") {
                let action = self
                    .content
                    .profile
                    .str("wkc.siege.fee_button")
                    .unwrap_or("none")
                    .to_owned();
                if action == "request:set_fee" {
                    self.open_siege_fee();
                } else {
                    self.siege_action(tariff, &action);
                }
            } else if let Some(town) = self
                .content
                .profile
                .list("wkc.siege.towns")
                .unwrap_or_default()
                .iter()
                .find_map(|row| {
                    let path = field(row, "control").and_then(profile_str)?;
                    self.war_pressed(frame, tariff, path)
                        .then(|| integer(row, "town").map(|n| n as u8))
                        .flatten()
                })
            {
                self.open_siege_town(town);
            }
        }
    }

    fn siege_child_input(&mut self, frame: &UiFrame, child: &'static str) {
        let pressed = |path| self.war_pressed(frame, child, path);
        let enter = self.war_focused(child) && key(frame, NamedKey::Enter);
        if pressed("btn_cancel") {
            self.war_hide(child);
            return;
        }
        match child {
            "confirm_box"
                if pressed("btn_ok")
                    && self.war.siege.own_listed
                    && self.war.siege.registration_fee.is_some() =>
            {
                self.war_hide(child);
                self.siege_send("siege_applicants", SiegeOp::Cancel, None);
            }
            "castle_collect"
                if pressed("btn_levy") || (enter && self.war_control(child, "btn_levy").is_some()) =>
            {
                self.war_hide(child);
                self.siege_send("castle_admin", SiegeOp::Collect, None);
            }
            "castle_rate_message" if pressed("btn_ok") => self.war_hide(child),
            "castle_rate_message"
                if pressed("btn_alteration")
                    || (enter && self.war_control(child, "btn_alteration").is_some()) =>
            {
                if let Some(rate) = self.war.siege.rate
                    && self.war_show("castle_rate", self.war_npc(child))
                {
                    self.war_hide(child);
                    let prompt = self
                        .siege_town_text(rate.town, "prompt", rate.value)
                        .unwrap_or_default();
                    self.war_text_set("castle_rate", "text_message", prompt);
                    self.war_text_set("castle_rate", "text_money", format!("{}%", rate.value));
                }
            }
            "castle_rate" => {
                let Some(mut rate) = self.war.siege.rate else {
                    return;
                };
                if pressed("btn_ok") || (enter && self.war_control(child, "btn_ok").is_some()) {
                    self.war_hide(child);
                    if rate.value != rate.initial
                        && self.war_control(child, "text_money").is_some()
                        && self.siege_send(child, SiegeOp::SetRate, Some(SiegeEdit::Rate(rate)))
                    {
                        self.war.siege.pending_rate = Some(rate);
                    }
                } else {
                    let keys = |keys: &[NamedKey]| {
                        self.war_focused(child) && keys.iter().any(|named| key(frame, *named))
                    };
                    let max = self
                        .war
                        .siege
                        .castle
                        .and_then(|castle| self.siege_castle(castle))
                        .and_then(|row| integer(row, "rate_max"))
                        .unwrap_or(20) as u8;
                    if pressed("btn_up") || keys(&[NamedKey::ArrowUp, NamedKey::ArrowRight, NamedKey::PageUp])
                    {
                        rate.value = rate.value.saturating_add(1).min(max);
                    } else if pressed("btn_down")
                        || keys(&[NamedKey::ArrowDown, NamedKey::ArrowLeft, NamedKey::PageDown])
                    {
                        rate.value = rate.value.saturating_sub(1).min(max);
                    }
                    self.war.siege.rate = Some(rate);
                    self.war_text_set(child, "text_money", format!("{}%", rate.value));
                }
            }
            _ => {}
        }
    }

    fn catapult_form(&self) -> Option<u32> {
        let own = self.world_entities.as_ref()?.store.own_entity()?;
        let form = own.outfit.form?;
        (own.life == Life::Alive
            && self
                .content
                .profile
                .list("wkc.catapult.forms")?
                .contains(&ProfileValue::Int(form.into())))
        .then_some(form)
    }

    fn advance_catapult(&mut self) {
        let form = self.catapult_form();
        if let Some(form) = form {
            let suppressed = self
                .war_window("catapult")
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(cs_ui::windows::UiWindow::hidden_by_hide_all);
            if (self.war.siege.catapult_form != Some(form) || (!suppressed && !self.war_visible("catapult")))
                && self.war_show("catapult", None)
                && let Some(id) = self.war_window("catapult")
            {
                self.war_scrollbar("catapult", "scroll_bar", 100, 100, true);
                let y = self.content.profile.int("wkc.catapult.y").unwrap_or(80) as i32;
                let scaled = (f64::from(y) * self.ui.windows.scale().factor()).round() as i32;
                self.war_centre(id, Some(scaled));
            }
        } else if self.war.siege.catapult_form.is_some() {
            self.war_hide("catapult");
        }
        self.war.siege.catapult_form = form;
    }

    pub(crate) fn catapult_power(&self, skill: u32) -> Option<u8> {
        let form = self.catapult_form()?;
        let row = self.content.tables.get("skills")?.get(skill)?;
        if !matches!(row.get("forms"), Some(Column::List(forms)) if forms.contains(&Column::UInt(u64::from(form))))
        {
            return None;
        }
        let window = self.ui.windows.window(self.war_window("catapult")?)?;
        let bar = self.war_node("catapult", "scroll_bar")?;
        bar.children()
            .iter()
            .filter_map(|&node: &NodeId| window.tree.node(node))
            .find_map(|node| match &node.control {
                ControlState::Slider(state) if node.role == 0 => u8::try_from(state.value()).ok(),
                _ => None,
            })
    }
}

fn siege_time(row: &SiegeSchedule) -> String {
    format!("{:02}:{:02}", row.minute / 60, row.minute % 60)
}
