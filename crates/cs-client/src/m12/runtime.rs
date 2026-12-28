//! Session and HUD lifecycle for the war status surfaces.

use cs_formats::strings::format::Value;
use cs_ui::{UiEvent, UiFrame, windows::WindowId};

use super::{FrontRuntime, Screen};
use crate::{
    hud::{Line, Text},
    m10::{field, profile_str},
    session::{messages::ServerMessage, scenes::WkcCode},
};

#[path = "competition.rs"]
pub(super) mod competition;

#[path = "board_runtime.rs"]
mod board_runtime;

#[path = "cloaks_runtime.rs"]
mod cloaks_runtime;
#[path = "dialogs.rs"]
mod dialogs;
#[path = "rulers_runtime.rs"]
mod rulers_runtime;
#[path = "siege_runtime.rs"]
mod siege_runtime;

#[path = "overlay.rs"]
mod overlay;

#[derive(Default)]
pub(super) struct State {
    pub(super) status: crate::m12::war_status::Status,
    pub(super) marks: crate::m12::event_marks::Marks,
    pub(super) board: crate::m12::board::Board,
    dialogs: dialogs::Dialogs,
    rulers: rulers_runtime::Rulers,
    siege: siege_runtime::Siege,
    cloaks: cloaks_runtime::Cloaks,
    sounds: Vec<u32>,
    pub(super) result_window: Option<WindowId>,
    pub(super) competition: competition::State,
}

impl FrontRuntime {
    pub fn world_flag_emblems(&self) -> Vec<(std::num::NonZeroU8, cs_world::zone::Emblem)> {
        let mut emblems = self.top_clan_emblems();
        if let Some(player) = &self.player {
            emblems.extend(self.war.status.emblems(&self.content.profile, player.zone));
            emblems.extend(self.castle_emblem(player.zone));
        }
        emblems
    }

    pub(super) fn observe_war(&mut self, message: &ServerMessage) {
        if matches!(message, ServerMessage::EnterWorld { .. }) {
            self.war = State::default();
        }
        self.war.marks.observe(message);
        self.war.status.observe(message, self.time.now, &self.content);
        self.observe_war_competition(message);
        self.observe_war_board(message);
        self.observe_war_dialogs(message);
        self.observe_rulers(message);
        self.observe_siege(message);
        self.observe_cloaks(message);
        match message {
            ServerMessage::WarObjectiveChange { war, index, owner } => {
                self.war_objective_changed(*war, *index, *owner);
            }
            ServerMessage::WarCounts { zone, counts, .. } => self.war_counts(*zone, counts),
            ServerMessage::EventJoinResult { code, .. } => {
                self.war_result("EventJoinResult", None, *code);
            }
            _ => {}
        }
    }

    pub(super) fn advance_war(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        if self.screen != Screen::World {
            return;
        }
        self.advance_war_competition(frame, escape, modal);
        self.war_expire_waits();
        let in_lobby = self.arena_lobby_active();
        if !in_lobby {
            self.advance_war_timers();
        }
        if let Some(id) = self.war.result_window {
            let close = self
                .hud
                .as_ref()
                .and_then(|hud| hud.m12_control("ruler_box", "btn_ok"));
            if escape == Some(id)
                || (!modal && close.is_some_and(|node| frame.events.contains(&UiEvent::Click { node })))
            {
                self.ui.windows.hide_immediately(id);
                self.war.result_window = None;
                return;
            }
        }
        // The lobby temporarily hides world windows and restores them on exit.
        if in_lobby {
            return;
        }
        self.advance_rulers(frame, escape, modal);
        self.advance_siege(frame, escape, modal);
        self.advance_cloaks(frame, escape, modal);
        self.war_prune_dialogs();
        self.advance_war_board(
            frame,
            escape.is_some() && escape == self.war_window("vote_board"),
            modal,
        );
    }

    pub(super) fn war_sounds(&mut self, frame: &mut UiFrame) {
        for sound in std::mem::take(&mut self.war.sounds) {
            if let Some(cs_formats::table::Value::Asset(asset)) = self
                .content
                .tables
                .get("sound")
                .and_then(|table| table.get(sound))
                .and_then(|row| row.get("asset"))
            {
                frame.events.push(UiEvent::PlaySound { asset: asset.into() });
            }
        }
    }

    pub(super) fn war_window(&self, name: &str) -> Option<WindowId> {
        self.hud.as_ref()?.m12_window(name)
    }

    pub(super) fn war_line(&mut self, text: String, colour: u32, chat: bool) {
        if !text.is_empty()
            && let Some(hud) = &mut self.hud
        {
            let strings = Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            };
            let line = Line { text, colour };
            if chat {
                hud.war_chat(&self.ui.windows, line);
            } else {
                hud.information(&mut self.ui.windows, strings, line);
            }
        }
    }

    pub(super) fn war_format(&self, key: &str, args: &[(&str, Value<'_>)]) -> String {
        self.content
            .profile
            .str(key)
            .map_or_else(String::new, |id| self.war_text(id, args))
    }

    fn war_text(&self, id: &str, args: &[(&str, Value<'_>)]) -> String {
        let text = Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        text.optional_format(id, args).unwrap_or_default()
    }

    fn war_result(&mut self, message: &str, op: Option<&str>, code: WkcCode) {
        self.war_result_to(message, op, code, &[], false);
    }

    fn war_result_to(
        &mut self,
        message: &str,
        op: Option<&str>,
        code: WkcCode,
        fields: &[(&str, Value<'_>)],
        arena: bool,
    ) {
        let name = crate::m12::code_name(code);
        let mut args = vec![("code", Value::Text(&name))];
        args.extend_from_slice(fields);
        let entry = self
            .content
            .profile
            .get("wkc.codes")
            .and_then(|all| field(all, message));
        let entry = match op {
            Some(op) => entry.and_then(|entry| field(entry, op)),
            None => entry,
        };
        let own = entry.and_then(|entry| field(entry, &name));
        // WKC-002 (Q-2510): the code `ok` never uses `other`; without a row of its own it shows nothing.
        if own.is_none() && code == WkcCode::Ok {
            return;
        }
        let entry = own.or_else(|| entry.and_then(|entry| field(entry, "other")));
        let text = match entry {
            Some(entry) => field(entry, "text")
                .and_then(profile_str)
                .map_or_else(String::new, |id| self.war_text(id, &args)),
            None => self.war_format("wkc.unknown_result", &args),
        };
        match entry.and_then(|entry| field(entry, "show")).and_then(profile_str) {
            Some("none") => {}
            Some("info") => {
                let colour = entry
                    .and_then(|entry| crate::m12::integer(entry, "colour"))
                    .unwrap_or(u32::MAX.into()) as u32;
                self.war_line(text, colour, false);
            }
            Some("ruler_box") => self.war_ruler_result(text),
            _ if arena => self.arena_notice(text),
            _ => self.war_box(text),
        }
    }

    fn war_ruler_result(&mut self, text: String) {
        if text.is_empty()
            || self.war_control("ruler_box", "btn_ok").is_none()
            || self.war_control("ruler_box", "text_msg").is_none()
        {
            return;
        }
        let npc = self
            .ui
            .windows
            .focused_target()
            .and_then(|id| self.ui.windows.window(id))
            .and_then(|window| self.war_npc(window.name()));
        if self.war_show("ruler_box", npc) {
            self.war_text_set("ruler_box", "text_msg", text);
            self.war.result_window = self.war_window("ruler_box");
        }
    }

    pub(super) fn war_box(&mut self, text: String) {
        if !text.is_empty() {
            self.post_resolved_box(crate::front::roles::PostedBox {
                role: "wkc".into(),
                text,
                text_id: "wkc".into(),
                title_id: None,
                title: None,
                style: cs_profile::engine::front::MessageStyle::Ok,
                behaviour: cs_profile::engine::front::MessageBehaviour::None,
            });
        }
    }
}

impl FrontRuntime {
    fn advance_war_timers(&mut self) {
        use crate::m10::map;
        use crate::m12::{Kind, Lookup};
        use cs_formats::layout::TextValue;

        let Some(base) = self.war_window("war_timer") else {
            return;
        };
        let Some(hud) = &self.hud else { return };
        let profile = &self.content.profile;
        let slots = profile.int("wkc.timer.slots").unwrap_or(5) as usize;
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.nation);
        let zone = self.player.as_ref().map_or(0, |player| player.zone);
        let windows = &mut self.ui.windows;
        let anchor = profile.str("wkc.timer.anchor").and_then(|path| {
            let (window, control) = path.split_once('/')?;
            let tree = &windows.window(windows.named_window(window)?)?.tree;
            let [left, _, _, bottom] = tree.node(tree.find(control.split('/'))?)?.rect;
            Some([left, bottom])
        });
        let [left, top, _, bottom] = windows.placement_for("war_timer", nation.into(), true);
        let [left, top] = anchor.unwrap_or([left, top]);
        let height = windows.window(base).map_or(bottom - top, |w| {
            let [_, top, _, bottom] = w.rect();
            bottom - top
        });
        let rises = profile.list("wkc.timer.rise").unwrap_or_default();
        let kinds = self.content.tables.get("timer_kinds");
        let inventory = &hud.item_core().copy;
        let options = cs_profile::engine::items_ui::Options::from_profile(profile);
        let data = crate::front::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let storage = inventory
            .areas(&data)
            .into_iter()
            .filter(|area| {
                matches!(
                    area.kind,
                    crate::items::moves::AreaKind::Bag | crate::items::moves::AreaKind::Extra
                )
            })
            .map(|area| (area.id, area.size))
            .collect::<std::collections::BTreeMap<_, _>>();
        let items = || {
            inventory.slots.iter().filter_map(|(&(area, slot), item)| {
                storage
                    .get(&area)
                    .is_some_and(|size| slot < *size)
                    .then_some(item)
            })
        };

        let mut displays: Vec<_> = self
            .war
            .status
            .timers
            .iter()
            .take(slots)
            .map(|slot| {
                let timer = slot.as_ref()?;
                let row = kinds?.get(u32::from(timer.kind))?;
                if matches!(row.get("hide_outside"), Some(cs_formats::table::Value::List(zones))
                if !zones.is_empty() && !zones.contains(&cs_formats::table::Value::UInt(zone.into())))
                {
                    return None;
                }
                let is_open = |name: &str| {
                    windows
                        .named_window(name)
                        .and_then(|id| windows.window(id))
                        .is_some_and(|w| w.visible())
                };
                let hidden = match row.get("hidden_by") {
                    Some(cs_formats::table::Value::List(names)) => names
                        .iter()
                        .any(|name| map::column(Some(name.clone())).is_some_and(is_open)),
                    _ => is_open("world_map"),
                };
                if hidden {
                    return None;
                }
                let text = timer.text(row, self.time.now, items(), |id, args| {
                    self.content.format(&self.options.language, id, args)
                })?;
                Some((row, text))
            })
            .collect();
        let shown = crate::m12::war_status::visible_slots(
            displays
                .iter()
                .map(|display| display.as_ref().map(|(row, _)| *row)),
        );
        for (index, (display, copy)) in displays.drain(..).zip(&mut self.war.status.copies).enumerate() {
            if copy.is_some_and(|id| windows.window(id).is_none()) {
                *copy = None;
            }
            let display = display.filter(|_| shown & (1 << index) != 0);
            let Some((_, text)) = display else {
                if let Some(id) = *copy {
                    windows.set_restore_eligible(id, false);
                    windows.hide_immediately(id);
                } else if index == 0 {
                    // UIS-023 with WKC-020: slot 0 uses the template's own window, which exists from the start. Until
                    // a timer shows in it, its behaviour keeps it hidden, so a restore of an explicit
                    // `ui.hide_all.restore` list naming `war_timer` (as closing the world map does, HLP-068) must not
                    // show it as an empty frame at its unplaced position.
                    windows.set_restore_eligible(base, false);
                    if windows.window(base).is_some_and(|window| window.visible()) {
                        windows.hide_immediately(base);
                    }
                }
                continue;
            };
            let id = match *copy {
                Some(id) => id,
                None if index == 0 => {
                    *copy = Some(base);
                    base
                }
                None => {
                    let Some(id) = windows.instantiate_copy("war_timer", nation.into()) else {
                        continue;
                    };
                    *copy = Some(id);
                    self.windows.push(id);
                    crate::m12::nation_images(windows, id, profile, "war_timer", nation.into());
                    id
                }
            };
            let rise = match rises.get(index) {
                Some(cs_profile::ProfileValue::Int(rise)) => *rise as i32,
                _ => [0, 2, 4, 3, 2].get(index).copied().unwrap_or(index as i32),
            };
            windows.set_restore_eligible(id, true);
            windows.show_managed(id);
            windows.move_to(id, [left, top - if index == 0 { 0 } else { height * rise }]);
            if let Some(window) = windows.window_mut(id) {
                let tree = &mut window.tree;
                let binding_tree = crate::hud::windows::BindingTree(tree);
                let Some(lookup) = Lookup::new(&binding_tree, profile, "war_timer") else {
                    continue;
                };
                let time = lookup.find("str_time");
                let note = lookup.find("str_note");
                for (node, value) in [(time, Some(text.time)), (note, text.note)] {
                    if let Some(node) = node.and_then(|id| tree.node_mut(id))
                        && Kind::Text.matches(&node.kind)
                        && node.text != value
                    {
                        node.text = value;
                    }
                }
                if let Some(root) = tree.root().and_then(|id| tree.node_mut(id)) {
                    root.tooltip = text.tooltip.map(TextValue::Literal);
                }
            }
        }
    }

    fn war_objective_changed(&mut self, war: u16, index: u8, owner: u8) {
        use crate::m12::{integer, war_status::objectives};
        let Some(old) = self.war.status.changed.take() else {
            return;
        };
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.nation);
        let profile = &self.content.profile;
        if old.is_some_and(|old| old != owner)
            && let Some(sound) = profile
                .list("wkc.objective_sound")
                .unwrap_or_default()
                .iter()
                .find(|row| {
                    matches!(integer(row, "war"), Some(id) if id == 0 || id == i64::from(war))
                        && (integer(row, "owner") == Some(i64::from(owner))
                            || match field(row, "owner").and_then(profile_str) {
                                Some("own") => owner == nation && owner != 0,
                                Some("other") => owner != nation,
                                _ => false,
                            })
                })
                .and_then(|row| integer(row, "sound"))
        {
            self.war.sounds.push(sound as u32);
        }
        let name = objectives(&self.content, war)
            .find(|row| crate::m10::map::number(row.get("index")) == Some(index.into()))
            .and_then(|row| crate::m10::map::column(row.get("name")))
            .map(|id| self.content.format(&self.options.language, id, &[]))
            .unwrap_or_default();
        let key = if owner == nation && owner != 0 {
            "wkc.objective_own"
        } else {
            "wkc.objective_other"
        };
        let text = self.war_format(key, &[("objective", Value::Text(&name))]);
        let colour = profile.int("wkc.objective_colour").unwrap_or(u32::MAX.into()) as u32;
        self.war_line(text, colour, profile.str("wkc.objective_route") != Some("info"));
    }

    fn war_counts(&mut self, zone: u16, counts: &[crate::session::war::NationCount]) {
        let name = self
            .content
            .tables
            .get("zones")
            .and_then(|table| table.get(u32::from(zone)))
            .and_then(|row| {
                crate::m10::map::column(row.get("label")).or_else(|| crate::m10::map::column(row.get("name")))
            })
            .map(|id| self.content.format(&self.options.language, id, &[]))
            .unwrap_or_default();
        let total = counts.iter().map(|row| u64::from(row.players)).sum();
        let fields: Vec<_> = (0..=u8::MAX).map(|nation| format!("count.{nation}")).collect();
        let mut args = vec![("zone", Value::Text(&name)), ("total", Value::UInt(total))];
        args.extend(fields.iter().zip(0..=u8::MAX).map(|(field, nation)| {
            let count = counts
                .iter()
                .find(|row| row.nation == nation)
                .map_or(0, |row| row.players);
            (field.as_str(), Value::UInt(count.into()))
        }));
        let text = self.war_format("wkc.counts_line", &args);
        let colour = self
            .content
            .profile
            .int("wkc.counts_colour")
            .unwrap_or(u32::MAX.into()) as u32;
        self.war_line(text, colour, false);
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{MemorySource, Profile, engine};

    use crate::{
        front::{FrontOptions, FrontRuntime, roles::FrontContent, stub::StubConfig},
        session::{
            messages::ServerMessage,
            war::{ObjectiveOwner, WarPhase},
        },
    };

    // WKC-025: `wkc.objective_sound` plays the first row in list order whose war (0 = any) and owner match, once
    // per `WarObjectiveChange` that changes a known owner; a `WarObjectives` snapshot never plays a cue.
    #[test]
    fn t_wkc_025_objective_sound_plays_the_first_matching_row_once_per_owner_change() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['wkc']",
            )
            .with(
                "profile/wkc.toml",
                "[wkc]\nobjective_sound=[\
                 {war=2,owner=1,sound=11},{war=0,owner=1,sound=12},\
                 {war=0,owner='other',sound=13},{war=0,owner=0,sound=14}]",
            );
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let content = FrontContent::empty(profile.clone()).unwrap();
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        let snapshot = |war| ServerMessage::WarObjectives {
            war,
            owners: vec![ObjectiveOwner { index: 0, owner: 0 }],
        };
        let change = |war, owner| ServerMessage::WarObjectiveChange { war, index: 0, owner };
        for message in [
            ServerMessage::WarState {
                war: 1,
                state: WarPhase::Open,
                zones: vec![10],
                seconds: None,
                winner: None,
                last_winner: None,
            },
            snapshot(1),
            snapshot(1),
        ] {
            front.observe_war(&message);
        }
        assert!(front.war.sounds.is_empty());
        for message in [
            change(1, 1),
            change(1, 1),
            change(1, 2),
            change(1, 0),
            snapshot(2),
            change(2, 1),
            change(3, 1),
        ] {
            front.observe_war(&message);
        }
        assert_eq!(front.war.sounds, [12, 13, 14, 11]);
    }
}
