//! Clan point dialogs, donation confirmation and chief transfer.

use cs_ui::{
    UiEvent,
    controls::{ControlState, list::Row},
    tree::ButtonVisual,
};

use super::*;
use crate::session::social::ClanDonation;

const DONATION_COLUMNS: [&str; 2] = ["List_clan_ID", "List_clan_Point"];

impl FrontRuntime {
    pub(super) fn clan_open_points(&mut self, method: bool) {
        let dialog = if method {
            "clan_points_method"
        } else {
            "clan_points"
        };
        if self.clan_show(dialog, false) {
            if self.clan_gate("clan_points_request", 2.0) && self.clan_send(Request::ClanPointsRequest {}) {
                self.clan.points = None;
            }
            self.clan.method = self.clan.points.map(|(_, _, method)| method);
            self.clan_render_points();
            if !method {
                self.clan_prepare_entry(dialog, "edit_point", 20, true);
            }
        }
    }

    pub(super) fn clan_render_points(&mut self) {
        let profile = &self.content.profile;
        let fields: Vec<_> = records(profile, "clans.points.fields")
            .filter_map(|row| {
                let control = string_field(Some(row), "control")?;
                let id = string_field(Some(row), "text")?;
                let line = self.clan.points.and_then(|(counter, points, _)| {
                    let divisor = number(profile, "clans.points.divisor", 1).max(1);
                    self.clan_string(
                        id,
                        &[
                            ("counter", Value::UInt(counter)),
                            ("points", Value::UInt(points)),
                            ("points_div", Value::UInt(points / divisor)),
                        ],
                    )
                });
                Some((control.to_owned(), line.unwrap_or_default()))
            })
            .collect();
        for (control, line) in fields {
            self.clan_set_text("clan_points", &control, line);
        }
        let method = self.clan.method;
        self.clan_pressed(
            "clan_points_method",
            "btn_autosave",
            method == Some(ClanMethod::Auto),
            method.is_none(),
        );
        self.clan_pressed(
            "clan_points_method",
            "btn_freesave",
            method == Some(ClanMethod::Free),
            method.is_none(),
        );
        self.clan_pressed("clan_points_method", "btn_confirm", false, method.is_none());
    }

    fn clan_pressed(&mut self, window: &str, control: &str, selected: bool, disabled: bool) {
        if let Some(id) = self.clan_node(window, control)
            && let Some(node) = self.clan_tree(window).and_then(|tree| tree.node_mut(id))
        {
            node.disabled = disabled;
            if let ControlState::Button(button) = &mut node.control {
                button.set_checked(selected);
            }
            node.button_visual = if selected {
                ButtonVisual::Pressed
            } else {
                ButtonVisual::Normal
            };
        }
    }

    fn clan_check_donation(&mut self) {
        let Some(amount) = self
            .clan_entry("clan_points", "edit_point")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&amount| amount > 0)
        else {
            return;
        };
        let Some((counter, _, _)) = self.clan.points else {
            return;
        };
        let profile = &self.content.profile;
        let error = if counter < number(profile, "clans.donate_min_counter", 0) {
            Some(("clans.points.too_low_text", SocialCode::AmountTooLow))
        } else if amount > number(profile, "clans.donate_max", 1_000_000_000) {
            Some(("clans.points.too_high_text", SocialCode::AmountTooHigh))
        } else {
            None
        };
        if let Some((id, code)) = error {
            if !self.clan_box_string(POINT_ERROR, id, &[], MessageStyle::Ok) {
                self.clan_result(SocialAction::ClanDonate, code, None, Some(amount), None);
                self.clan_clear_entry("clan_points", "edit_point");
            }
        } else {
            self.clan_confirm_donation(amount, 0);
        }
    }

    pub(super) fn clan_confirm_donation(&mut self, amount: u64, step: usize) {
        if !self.clan_visible("clan_points") || self.clan.points.is_none() {
            return;
        }
        let profile = &self.content.profile;
        if let Some(id) = profile
            .list("clans.points.confirms")
            .and_then(|confirms| confirms.get(step))
            .and_then(clan::as_str)
            .map(str::to_owned)
        {
            let words = money_text(profile, &self.content.strings, &self.options.language, amount);
            self.clan_decision(
                DONATION,
                &id,
                &[
                    ("amount", Value::UInt(amount)),
                    ("amount_words", Value::Text(&words)),
                ],
                Decision::Donation {
                    amount,
                    step: step + 1,
                },
            );
        } else if self.clan_gate(
            "clan_donate",
            profile.float("clans.donate_interval").unwrap_or(5.0),
        ) {
            self.clan_send(Request::ClanDonate { amount });
        }
    }

    pub(super) fn clan_request_donations(&mut self) {
        if self.clan_window("clan_donations").is_some() && self.clan_gate("clan_donations_request", 2.0) {
            self.clan_send(Request::ClanDonationsRequest {});
        }
    }

    pub(super) fn clan_donation_list(&mut self, entries: &[ClanDonation]) {
        let colour = number(&self.content.profile, "clans.points.list_colour", 0xff00ff00) as u32;
        let mut columns: [Vec<Row>; 2] = Default::default();
        for entry in entries {
            for (column, text) in columns
                .iter_mut()
                .zip([entry.name.clone(), entry.donated.to_string()])
            {
                column.push(Row {
                    text,
                    colour,
                    tooltip: None,
                });
            }
        }
        self.clan_set_rows("clan_donations", &DONATION_COLUMNS, &columns);
        self.clan.donation_scroll = Scroll::default();
        self.clan_list_position("clan_donations", &DONATION_COLUMNS, None, 0);
        self.clan_show("clan_donations", true);
        let max = self.clan_scroll_limit("clan_donations", &DONATION_COLUMNS);
        self.clan_scrollbar("clan_donations", 0, max, true);
    }

    pub(super) fn clan_transfer_rows(&mut self, names: &[String]) {
        let rows = clan::transfer_rows(&self.content.profile);
        self.clan.transfer = names.iter().take(rows).cloned().collect();
        self.clan.transfer_selected = (!self.clan.transfer.is_empty()).then_some(0);
        for index in 0..rows {
            let name = self.clan.transfer.get(index).cloned();
            let present = name.is_some();
            let text = format!("text_{index}");
            let button = format!("btn_{index}");
            self.clan_set_text("clan_transfer", &text, name.unwrap_or_default());
            self.clan_control_show("clan_transfer", &text, present);
            self.clan_control_show("clan_transfer", &button, present);
        }
        let clan = self.clan.record.as_ref().map(|record| record.name.as_str());
        let own = self.world_entities().and_then(|store| store.own_entity());
        let id = if names.is_empty() {
            "clans.transfer.none"
        } else {
            "clans.transfer.info"
        };
        let info = self
            .clan_string(
                id,
                &[
                    ("clan", optional_text(clan)),
                    ("name", optional_text(own.map(|own| own.name.as_str()))),
                ],
            )
            .unwrap_or_default();
        self.clan_set_text("clan_transfer", "text_info", info);
        self.clan_transfer_buttons();
        self.clan_show("clan_transfer", false);
    }

    fn clan_transfer_buttons(&mut self) {
        for index in 0..clan::transfer_rows(&self.content.profile) {
            self.clan_pressed(
                "clan_transfer",
                &format!("btn_{index}"),
                self.clan.transfer_selected == Some(index),
                false,
            );
        }
        let valid = self
            .clan
            .transfer_selected
            .is_some_and(|index| self.clan_node("clan_transfer", &format!("btn_{index}")).is_some());
        self.clan_pressed("clan_transfer", "btn_confirm", false, !valid);
    }

    pub(super) fn clan_points_input(&mut self, frame: &UiFrame) {
        if self.clan_visible("clan_donations") {
            let max = self.clan_scroll_limit("clan_donations", &DONATION_COLUMNS);
            self.clan.donation_scroll =
                self.clan_scrolling(frame, "clan_donations", &self.clan.donation_scroll, max);
            let first = self.clan.donation_scroll.first;
            self.clan_scrollbar("clan_donations", first, max, true);
            self.clan_list_position("clan_donations", &DONATION_COLUMNS, None, first);
        }
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            for window in [
                "clan_points",
                "clan_points_method",
                "clan_transfer",
                "clan_donations",
            ] {
                if self.clan_hit(window, "btn_close", node) {
                    self.clan_hide(window);
                }
            }
            if self.clan_hit("clan_points", "btn_save", node) {
                self.clan_check_donation();
            } else if self.clan_hit("clan_points_menu", "btn_cancel", node) {
                self.clan_hide("clan_points_menu");
            } else if self.clan_hit("clan_points_menu", "btn_method", node) {
                self.clan_hide("clan_points_menu");
                self.clan_open_points(true);
            } else if self.clan_hit("clan_points_menu", "btn_list", node) {
                self.clan_request_donations();
                self.clan_hide("clan_points_menu");
            } else if self.clan_hit("clan_donations", "btn_confirm", node) {
                self.clan_hide("clan_donations");
            } else if self.clan_hit("clan_points_method", "btn_autosave", node) {
                self.clan.method = Some(ClanMethod::Auto);
                self.clan_render_points();
            } else if self.clan_hit("clan_points_method", "btn_freesave", node) {
                self.clan.method = Some(ClanMethod::Free);
                self.clan_render_points();
            } else if self.clan_hit("clan_points_method", "btn_confirm", node) {
                let interval = self.content.profile.float("clans.method_interval").unwrap_or(5.0);
                if let Some(method) = self.clan.method
                    && self.clan_gate("clan_method", interval)
                    && self.clan_send(Request::ClanMethodSet { method })
                {
                    self.clan.pending_method = Some(method);
                }
            } else if self.clan_hit("clan_transfer", "btn_confirm", node) {
                if let Some(name) = self
                    .clan
                    .transfer_selected
                    .and_then(|index| self.clan.transfer.get(index))
                    .cloned()
                    && self.clan_gate("clan_transfer_submit", 0.0)
                {
                    self.clan_send(Request::ClanTransfer { name });
                    self.clan_hide("clan_transfer");
                }
            } else if let Some(index) = (0..self.clan.transfer.len())
                .find(|index| self.clan_hit("clan_transfer", &format!("btn_{index}"), node))
            {
                self.clan.transfer_selected = Some(index);
                self.clan_transfer_buttons();
            }
        }
    }
}

/// `{amount_words}`: the amount in the item tooltip's money text (IWN-008 `iwn.money_text`, a string ID: Q-1556), as
/// 2E's bills use it.
fn money_text(
    profile: &cs_profile::Profile,
    catalog: &cs_formats::strings::Catalog,
    language: &str,
    amount: u64,
) -> String {
    let template = cs_profile::engine::items_ui::money_template(profile, catalog, language);
    cs_formats::strings::format::Formatter::new(language).format(&template.text, |name| {
        (name == "money").then_some(cs_formats::strings::format::Value::UInt(amount))
    })
}
