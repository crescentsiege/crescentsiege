//! Event strip item styles and shared panel (WKC-050 to WKC-052).

use std::collections::BTreeMap;

use cs_formats::layout::NodeKind;
use cs_ui::{UiEvent, UiFrame, windows::WindowId};

use crate::{
    front::FrontRuntime,
    m10::{STRIP_PREFIX, resolve_control},
    session::{
        m10::ClientMessage,
        messages::ServerMessage,
        scenes::{StripOp, Text, WarId, WkcCode},
    },
};

use super::quests::Notice;

#[derive(Debug)]
struct Entry {
    key: String,
    notice: Notice,
    serial: u64,
    local: bool,
    timed: Option<(Text, u32, f64)>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    entries: Vec<Entry>,
    windows: BTreeMap<String, WindowId>,
    spare: BTreeMap<u8, Vec<WindowId>>,
    serial: u64,
    panel: Option<String>,
    dirty: bool,
    folded: bool,
    clock: Option<(u64, i16, f64)>,
    join_results: BTreeMap<WarId, (bool, WkcCode)>,
}

impl FrontRuntime {
    /// Join or leave a war selected by a caller with an authoritative war ID.
    pub fn request_event_join(&mut self, war: WarId, join: bool) -> bool {
        self.nqp_send(ClientMessage::EventJoin { war, join })
    }

    pub fn event_join_result(&self, war: WarId) -> Option<(bool, WkcCode)> {
        self.nqp.notices.join_results.get(&war).copied()
    }

    pub(super) fn observe_nqp_notice_strip(&mut self, message: &ServerMessage) {
        if let ServerMessage::ServerClock { utc, offset_minutes } = message {
            self.nqp.notices.clock = Some((*utc, *offset_minutes, self.time.now));
            return;
        }
        if let ServerMessage::EventJoinResult { war, joined, code } = message {
            self.nqp.notices.join_results.insert(*war, (*joined, *code));
            return;
        }
        let ServerMessage::StripItems { op, items, keys } = message else {
            return;
        };
        match op {
            StripOp::Set => {
                for item in items {
                    let label = self.nqp_strip_text(&item.label);
                    let body = self.strip_body(&item.text, item.minutes);
                    let timed = item
                        .minutes
                        .map(|minutes| (item.text.clone(), minutes, self.time.now));
                    self.put_nqp_notice(
                        item.key.clone(),
                        Notice {
                            style: item.style,
                            order: u16::from(item.order),
                            label,
                            body,
                        },
                        false,
                        timed,
                    );
                }
            }
            StripOp::Remove => self.remove_nqp_notices(|entry| !entry.local && keys.contains(&entry.key)),
            StripOp::Clear => self.remove_nqp_notices(|entry| !entry.local),
        }
    }

    fn nqp_strip_text(&self, text: &Text) -> String {
        match text {
            Text::Str { id, args } => self.nqp_personal(id.as_str(), args),
            Text::Literal { text } => text.clone(),
        }
    }

    fn strip_body(&self, text: &Text, minutes: Option<u32>) -> String {
        use cs_formats::strings::format::Value;
        match text {
            Text::Literal { text } => text.clone(),
            Text::Str { id, args } => {
                let minutes = minutes.map_or(Value::Blank, |minutes| Value::UInt(minutes.into()));
                let mut args = self.nqp_args(args);
                args.push(("minutes", minutes));
                self.nqp_text(id.as_str(), &args)
            }
        }
    }

    fn active_strip_body(&self, entry: &Entry) -> String {
        self.strip_clock_body(&entry.notice.label)
            .or_else(|| {
                entry.timed.as_ref().map(|(text, minutes, at)| {
                    let elapsed = ((self.time.now - at) / 60.0).floor() as u32;
                    self.strip_body(text, Some(minutes.saturating_sub(elapsed)))
                })
            })
            .unwrap_or_else(|| entry.notice.body.clone())
            .replace('|', "\n")
    }

    fn strip_clock_body(&self, label: &str) -> Option<String> {
        use cs_formats::strings::format::Value;
        let (utc, offset, at) = self.nqp.notices.clock?;
        let profile = &self.content.profile;
        let title = profile.str("wkc.strip.clock_title").or_else(|| {
            self.worlds()
                .iter()
                .find(|world| Some(world.id) == self.settings_world)
                .map(|world| world.name.as_str())
        })?;
        if title != label {
            return None;
        }
        let format = profile.str("wkc.strip.clock")?;
        let twelve = profile.bool("wkc.strip.clock_12h").unwrap_or(true);
        let utc = i128::from(utc) + i128::from((self.time.now - at).floor() as u64);
        let local = (utc + i128::from(offset) * 60).rem_euclid(86_400);
        let hour = local / 3600;
        // Numbers for typed slots such as `{mm:int:02}`, with two-digit text for the untyped slots that profiles
        // already use (STR-010, Q-1570).
        let fields = [
            if twelve && hour > 12 { hour - 12 } else { hour },
            local / 60 % 60,
            local % 60,
        ]
        .map(|number| (format!("{number:02}"), number as u64));
        let [hh, mm, ss] = fields.each_ref().map(|(text, number)| Value::Shown {
            text,
            number: *number,
        });
        let ampm = if twelve {
            let id = if hour > 12 { "wkc.strip.pm" } else { "wkc.strip.am" };
            self.helper_optional_text(id).unwrap_or_default()
        } else {
            String::new()
        };
        Some(self.nqp_text(
            format,
            &[("hh", hh), ("mm", mm), ("ss", ss), ("ampm", Value::Text(&ampm))],
        ))
    }

    pub(in crate::front) fn set_clan_strip_notice(&mut self, notice: Option<(u8, String, String)>) {
        const KEY: &str = "clan_notice";
        if let Some((style, label, body)) = notice {
            self.put_nqp_notice(
                KEY.into(),
                Notice {
                    style,
                    order: 0,
                    label,
                    body,
                },
                true,
                None,
            );
        } else {
            self.remove_nqp_notices(|entry| entry.local && entry.key == KEY);
        }
    }

    pub(super) fn update_quest_strip(&mut self) {
        let notices = self.nqp_quest_notices();
        self.remove_nqp_notices(|entry| {
            entry.local && entry.key != "clan_notice" && !notices.contains_key(&entry.key)
        });
        for (key, notice) in notices {
            self.put_nqp_notice(key, notice, true, None);
        }
    }

    fn put_nqp_notice(&mut self, key: String, notice: Notice, local: bool, timed: Option<(Text, u32, f64)>) {
        let state = &mut self.nqp.notices;
        let existing = state.entries.iter_mut().find(|entry| entry.key == key);
        let added = existing.is_none();
        if let Some(entry) = existing {
            if entry.local && !local || entry.local == local && entry.notice == notice && entry.timed == timed
            {
                return;
            }
            if entry.notice.style != notice.style
                && let Some(window) = state.windows.remove(&key)
            {
                self.ui.windows.set_restore_eligible(window, false);
                self.ui.windows.hide_immediately(window);
                state.spare.entry(entry.notice.style).or_default().push(window);
            }
            entry.notice = notice;
            entry.local = local;
            entry.timed = timed;
        } else {
            state.entries.push(Entry {
                key,
                notice,
                serial: state.serial,
                local,
                timed,
            });
            state.serial = state.serial.wrapping_add(1);
        }
        state.dirty = true;
        if added {
            self.close_nqp_notice_panel();
        }
    }

    fn remove_nqp_notices(&mut self, remove: impl Fn(&Entry) -> bool) {
        let state = &mut self.nqp.notices;
        let previous = state.entries.len();
        state.entries.retain(|entry| {
            if !remove(entry) {
                return true;
            }
            if let Some(window) = state.windows.remove(&entry.key) {
                self.ui.windows.set_restore_eligible(window, false);
                self.ui.windows.hide_immediately(window);
                state.spare.entry(entry.notice.style).or_default().push(window);
            }
            state.dirty = true;
            false
        });
        if previous != state.entries.len() {
            self.close_nqp_notice_panel();
        }
    }

    pub(super) fn advance_nqp_notices(&mut self) {
        let dirty = std::mem::take(&mut self.nqp.notices.dirty);
        if dirty {
            self.nqp
                .notices
                .entries
                .sort_by_key(|entry| (entry.notice.order, entry.serial));
        }
        if let Some(key) = &self.nqp.notices.panel
            && let Some(entry) = self.nqp.notices.entries.iter().find(|entry| &entry.key == key)
        {
            let body = if dirty {
                Some(self.active_strip_body(entry))
            } else {
                self.strip_clock_body(&entry.notice.label)
                    .map(|body| body.replace('|', "\n"))
            };
            if let Some(body) = body {
                self.nqp_set_text("event_content", "text_content", body);
            }
        }
        let profile = &self.content.profile;
        let styles = profile.list("wkc.strip.styles").unwrap_or_default();
        let style_name = |style| styles.get(usize::from(style)).and_then(crate::m10::profile_str);
        let listed = |key, name| {
            profile
                .list(key)
                .unwrap_or_default()
                .iter()
                .any(|item| crate::m10::profile_str(item) == Some(name))
        };
        let registry = &profile.front_data().windows;
        let width = self.ui.windows.viewport()[0];
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| u32::from(player.character.summary.nation));
        let visible_entries: Vec<_> = self
            .nqp
            .notices
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let style = style_name(entry.notice.style)?;
                let name = format!("{STRIP_PREFIX}{style}");
                let template = registry.get(&name)?;
                let layout = cs_ui::placement::select_layout(template, width, nation)?;
                self.content
                    .layouts
                    .contains_key(layout)
                    .then_some((index, style, name))
            })
            .collect();
        let first_foldable = visible_entries
            .iter()
            .find_map(|(index, style, _)| listed("wkc.strip.foldable", style).then_some(*index));
        let show_fold = first_foldable.is_some()
            && visible_entries.len() > profile.int("wkc.strip.fold_min").unwrap_or(3) as usize;
        self.nqp.notices.folded &= show_fold;
        let folded = self.nqp.notices.folded;
        let hidden_by_fold =
            |index, style| folded && first_foldable != Some(index) && listed("wkc.strip.foldable", style);
        let carrier = visible_entries
            .iter()
            .find_map(|(index, style, _)| {
                (!hidden_by_fold(*index, style) && listed("wkc.strip.fold_carriers", style)).then_some(*index)
            })
            .or(first_foldable);
        let mut y = 0;
        for (index, style, name) in visible_entries {
            let Some(entry) = self.nqp.notices.entries.get(index) else {
                continue;
            };
            let key = &entry.key;
            let existing = self.nqp.notices.windows.get(key).copied();
            let id = existing
                .or_else(|| self.nqp.notices.spare.get_mut(&entry.notice.style)?.pop())
                .or_else(|| self.ui.windows.instantiate_copy(&name, nation));
            let Some(id) = id else { continue };
            self.nqp.notices.windows.insert(key.clone(), id);
            let shown = !hidden_by_fold(index, style);
            self.ui.windows.set_restore_eligible(id, shown);
            if !shown {
                self.ui.windows.hide_immediately(id);
                continue;
            }

            let Some(window) = self.ui.windows.window_mut(id) else {
                continue;
            };
            let [l, t, r, b] = window.rect();
            let tree = &mut window.tree;
            for role in [
                "btn_item/text_normal",
                "btn_item/text_down",
                "btn_item/text_on",
                "btn_item/text_disable",
            ] {
                if let Some(node) =
                    resolve_control(profile, tree, &name, role).and_then(|node| tree.node_mut(node))
                    && matches!(node.kind, NodeKind::Text(_))
                    && node.text.as_ref() != Some(&entry.notice.label)
                {
                    node.text = Some(entry.notice.label.clone());
                }
            }
            for (role, available) in [("btn_fold", !folded), ("btn_unfold", folded)] {
                if let Some(node) = resolve_control(profile, tree, &name, role) {
                    tree.set_hidden(node, !show_fold || Some(index) != carrier || !available);
                }
            }
            self.ui.windows.show_managed(id);
            self.ui.windows.move_to(id, [width as i32 - (r - l), y]);
            y += b - t;
        }
        self.place_nqp_notice_panel();
    }

    fn close_nqp_notice_panel(&mut self) {
        self.nqp.notices.panel = None;
        if let Some(window) = self.nqp_window("event_content") {
            self.ui.windows.hide_immediately(window);
        }
    }

    pub(super) fn nqp_notice_input(&mut self, frame: &mut UiFrame) {
        let fold = self.nqp.notices.windows.values().find_map(|&id| {
            let window = self
                .ui
                .windows
                .window(id)
                .filter(|window| window.accepts_input())?;
            [("btn_fold", true), ("btn_unfold", false)]
                .into_iter()
                .find_map(|(role, fold)| {
                    let node = resolve_control(&self.content.profile, &window.tree, window.name(), role)?;
                    if window.tree.node(node)?.hidden {
                        return None;
                    }
                    frame.events.contains(&UiEvent::Click { node }).then_some(fold)
                })
        });
        if let Some(fold) = fold {
            self.nqp.notices.folded = fold;
            self.close_nqp_notice_panel();
            self.advance_nqp_notices();
            return;
        }
        let selected = self.nqp.notices.windows.iter().find_map(|(key, id)| {
            let window = self
                .ui
                .windows
                .window(*id)
                .filter(|window| window.accepts_input())?;
            let node = resolve_control(&self.content.profile, &window.tree, window.name(), "btn_item")?;
            frame
                .events
                .contains(&UiEvent::Click { node })
                .then_some(key.clone())
        });
        if let Some(key) = selected {
            if self.nqp.notices.panel.as_ref() == Some(&key) {
                self.close_nqp_notice_panel();
                return;
            }
            let Some(panel) = self.nqp_window("event_content") else {
                return;
            };
            let Some(body) = self
                .nqp
                .notices
                .entries
                .iter()
                .find(|entry| entry.key == key)
                .map(|entry| self.active_strip_body(entry))
            else {
                return;
            };
            self.nqp_set_text("event_content", "text_content", body);
            self.ui.windows.show(panel, true);
            if let Some(node) = self.nqp_control("event_content", "text_content")
                && let Some(node) = self
                    .ui
                    .windows
                    .window_mut(panel)
                    .and_then(|w| w.tree.node_mut(node))
                && let NodeKind::Text(spec) = &mut node.kind
            {
                spec.single_line = false;
            }
            self.nqp.notices.panel = Some(key);
            self.place_nqp_notice_panel();
        } else if self.nqp.notices.panel.is_some() {
            let contains = |id| {
                self.ui.windows.window(id).is_some_and(|window| {
                    window.visible()
                        && frame
                            .input
                            .cursor
                            .is_some_and(|cursor| cs_ui::placement::contains(window.rect(), cursor))
                })
            };
            if !self.nqp.notices.windows.values().copied().any(contains)
                && !self.nqp_window("event_content").is_some_and(contains)
            {
                self.close_nqp_notice_panel();
            }
        }
        if self.nqp.notices.panel.is_some() {
            self.nqp_scroll("event_content", "text_content", "scroll", frame);
            if self
                .nqp_window("event_content")
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| {
                    frame
                        .input
                        .cursor
                        .is_some_and(|cursor| cs_ui::placement::contains(window.rect(), cursor))
                })
            {
                frame.camera_wheel = [0.0; 2];
                self.input.frame.mouse.wheel = [0.0; 2];
            }
        }
    }

    fn place_nqp_notice_panel(&mut self) {
        let Some(panel) = self.nqp_window("event_content") else {
            return;
        };
        let Some(key) = &self.nqp.notices.panel else {
            return;
        };
        let Some(window) = self
            .nqp
            .notices
            .windows
            .get(key)
            .and_then(|&id| self.ui.windows.window(id))
            .filter(|window| window.visible() && window.tree.root().is_some())
        else {
            self.close_nqp_notice_panel();
            return;
        };
        let [_, _, right, bottom] = window.rect();
        if let Some(window) = self.ui.windows.window(panel) {
            let [l, _, r, _] = window.rect();
            self.ui.windows.move_to(panel, [right - (r - l), bottom]);
        }
    }

    pub(super) fn drop_nqp_notice_windows(&mut self) {
        self.close_nqp_notice_panel();
        let state = &mut self.nqp.notices;
        for window in std::mem::take(&mut state.windows)
            .into_values()
            .chain(std::mem::take(&mut state.spare).into_values().flatten())
        {
            self.ui.windows.drop_window(window);
        }
    }

    pub(super) fn close_nqp_notices_for_zone(&mut self) {
        self.close_nqp_notice_panel();
    }
}
