//! The token-scoped form chooser (IXC-010 to IXC-015).

use std::collections::BTreeMap;

use cs_formats::{
    strings::format::Value,
    table::{self, KeyRef},
};
use cs_profile::engine::front::MessageStyle;
use cs_ui::{
    BoxAnswer, UiEvent, UiFrame,
    controls::{
        ControlState,
        list::{List, Row},
    },
    input::NamedKey,
};

use crate::session::{
    m13::{ClientMessage as Request, FormChoiceCloseReason},
    messages::{ItemCode, ServerMessage},
};

use super::merchant_ui::{Effect, Ui, key};

pub(super) const NAME: &str = "form_choice";
/// The Yes/No box role of `ixc.form.confirm` (IXC-013).
pub(super) const CONFIRM: &str = "ixc.form.confirm";
/// The OK box role of `ixc.form.in_form_text` and `ixc.form.level_text` (IXC-013).
pub(super) const NOTICE: &str = "ixc.form.notice";

const TABLE: &str = "form_choices";
const GROUPS: &str = "list_group";
const FORMS: &str = "list_form";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    level: u16,
    /// The offered `form_choices` row IDs of this group, in `id` order.
    rows: Vec<u32>,
}

#[derive(Debug)]
struct Session {
    token: u32,
    groups: Vec<Group>,
    group: Option<usize>,
    form: Option<usize>,
    forms_focused: bool,
    /// The row waiting for the Yes/No answer.
    asking: Option<u32>,
    /// The sequence of the sent `FormChoose`, locked until its reply or `iwn.reply_timeout`.
    pending: Option<u16>,
}

impl Session {
    fn row(&self) -> Option<(u16, u32)> {
        let group = self.groups.get(self.group?)?;
        Some((group.level, *group.rows.get(self.form?)?))
    }
}

#[derive(Debug, Default)]
pub(super) struct FormChoice {
    session: Option<Session>,
}

impl FormChoice {
    pub(super) fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        match message {
            ServerMessage::FormChoiceOpen {
                token, list, rows, ..
            } => self.open(ui, *token, *list, rows),
            ServerMessage::FormChoiceClose { token, .. }
                if self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.token == *token) =>
            {
                self.close(ui, false, true);
            }
            ServerMessage::Death { id, .. } if ui.own == Some(*id) => self.close(ui, false, true),
            ServerMessage::ZoneChange { .. } => self.close(ui, false, true),
            ServerMessage::ItemResult { seq, code, detail }
                if self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.pending == Some(*seq)) =>
            {
                ui.core.finish_merchant_request(ui.windows, *seq);
                if let Some(session) = self.session.as_mut() {
                    session.pending = None;
                }
                match code {
                    // IXC-014: the form arrives by the skill messages; nothing is printed.
                    ItemCode::Ok => self.close(ui, false, false),
                    // The skill refusal (`SkillFailed`) has printed it.
                    ItemCode::Failed => {}
                    ItemCode::Stale => {
                        ui.code(*code, detail.as_ref());
                        self.close(ui, false, false);
                    }
                    _ => ui.code(*code, detail.as_ref()),
                }
                return true;
            }
            _ => {}
        }
        false
    }

    fn open(&mut self, ui: &mut Ui<'_, '_>, token: u32, list: u16, offered: &[u32]) {
        // A second opening replaces the first, whose token is forgotten without an answer.
        self.forget(ui);
        if !ui.show(NAME) {
            // IXC-002: a missing window answers the opening.
            send_close(ui, token);
            return;
        }
        let groups = groups(ui, list, offered);
        self.session = Some(Session {
            token,
            group: (!groups.is_empty()).then_some(0),
            groups,
            form: None,
            forms_focused: false,
            asking: None,
            pending: None,
        });
        self.fill_groups(ui);
        self.fill_forms(ui);
        self.mark_focus(ui);
    }

    /// Drops the session, its lock and its question without touching the window.
    fn forget(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some(session) = self.session.take() {
            if let Some(seq) = session.pending {
                ui.core.finish_merchant_request(ui.windows, seq);
                ui.retire(seq);
            }
            if session.asking.is_some() {
                ui.effects.push(Effect::Dismiss(CONFIRM));
            }
        }
    }

    /// Hides the window: sliding out (the registry's `slide`) or at once, sending `FormChoiceClose` when asked.
    fn close(&mut self, ui: &mut Ui<'_, '_>, send: bool, at_once: bool) {
        let token = self.session.as_ref().map(|session| session.token);
        self.forget(ui);
        if let Some(token) = token.filter(|_| send) {
            send_close(ui, token);
        }
        if let Some(id) = ui.id(NAME) {
            if at_once {
                ui.windows.hide_immediately(id);
            } else {
                ui.windows.hide(id);
            }
        }
    }

    pub(super) fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if let Some(seq) = session.pending
            && !ui.core.pending(seq)
        {
            // IWN-013: the timeout unlocks; the window stays open.
            session.pending = None;
            ui.retire(seq);
        }
        if !ui.visible(NAME) {
            // Hidden by something other than this chooser (hide-all, a style): the server keeps no window.
            self.close(ui, true, true);
        }
    }

    pub(super) fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let Some(id) = ui.id(NAME) else { return };
        if session.pending.is_some() || ui.core.locked(id) {
            // IWN-013: a locked window takes no input; Escape does not close it.
            return;
        }
        let focused = ui.windows.focused_target() == Some(id);
        if ui.clicked(frame, NAME, "btn_close") || focused && key(frame, NamedKey::Escape) {
            self.close(ui, true, false);
            return;
        }
        self.sync(ui);
        if frame.input.left.press
            && let Some(point) = frame.input.cursor
        {
            for (path, forms) in [(GROUPS, false), (FORMS, true)] {
                if ui
                    .node_mut(NAME, path)
                    .is_some_and(|node| !node.disabled && cs_ui::placement::contains(node.rect, point))
                    && let Some(session) = self.session.as_mut()
                {
                    session.forms_focused = forms;
                }
            }
        }
        if focused
            && key(frame, NamedKey::Tab)
            && let Some(session) = self.session.as_mut()
        {
            session.forms_focused = !session.forms_focused;
        }
        if focused {
            let steps =
                isize::from(key(frame, NamedKey::ArrowDown)) - isize::from(key(frame, NamedKey::ArrowUp));
            if steps != 0 {
                self.step(ui, steps);
            }
        }
        self.wheel(ui, frame);
        self.mark_focus(ui);
        let double = ui.control(NAME, FORMS).is_some_and(|forms| {
            frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::RowDoubleClick { node, .. } if *node == forms))
        });
        if ui.clicked(frame, NAME, "btn_ok") || focused && key(frame, NamedKey::Enter) || double {
            self.choose(ui);
        }
    }

    /// Takes the selections the list controls made from clicks and the wheel.
    fn sync(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if let Some(list) = list(ui, GROUPS) {
            let selected = list.selected();
            if selected != session.group {
                session.group = selected;
                session.form = None;
                self.fill_forms(ui);
            }
        }
        if let Some(session) = self.session.as_mut()
            && let Some(list) = list(ui, FORMS)
        {
            session.form = list.selected();
        }
    }

    /// Up and Down move the focused list's selection; a group change refills the forms with none selected.
    fn step(&mut self, ui: &mut Ui<'_, '_>, steps: isize) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let (path, current, count) = if session.forms_focused {
            let count = session
                .group
                .and_then(|group| session.groups.get(group))
                .map_or(0, |group| group.rows.len());
            (FORMS, session.form, count)
        } else {
            (GROUPS, session.group, session.groups.len())
        };
        if count == 0 {
            return;
        }
        let next = current.map_or(0, |index| index.saturating_add_signed(steps).min(count - 1));
        if session.forms_focused {
            session.form = Some(next);
        } else if current != Some(next) {
            session.group = Some(next);
            session.form = None;
        }
        let forms = session.forms_focused;
        if let Some(list) = list(ui, path) {
            list.set_selected(Some(next));
        }
        if !forms && current != Some(next) {
            self.fill_forms(ui);
        }
    }

    /// The wheel scrolls the focused list; the list under the pointer is scrolled by the control itself.
    fn wheel(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) {
        let wheel = frame.input.wheel[1];
        if wheel == 0.0 || !wheel.is_finite() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let path = if session.forms_focused { FORMS } else { GROUPS };
        let under = frame.input.cursor.is_some_and(|point| {
            ui.node_mut(NAME, path)
                .is_some_and(|node| cs_ui::placement::contains(node.rect, point))
        });
        if under {
            return;
        }
        if let Some(list) = list(ui, path) {
            let first = if wheel > 0.0 {
                list.first_row().saturating_sub(1)
            } else {
                list.first_row()
                    .saturating_add(1)
                    .min(list.rows().len().saturating_sub(1))
            };
            list.set_first_row(first);
        }
    }

    fn mark_focus(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let forms = session.forms_focused;
        let profile = ui.data.profile;
        let colour = profile.int("ixc.form.focus_colour").unwrap_or(0xffffff00) as u32;
        let margin = profile.int("ixc.form.focus_margin").unwrap_or(2) as i32;
        for (path, focus) in [(GROUPS, !forms), (FORMS, forms)] {
            if let Some(list) = list(ui, path) {
                list.focus_outline = focus.then_some(colour);
                list.focus_margin = Some(margin);
            }
        }
    }

    fn fill_groups(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let profile = ui.data.profile;
        let template = profile.str("ixc.form.group_text").unwrap_or("ixc.form.group");
        let high = profile.int("ixc.form.group_colour").unwrap_or(0xffffffff) as u32;
        let low = profile.int("ixc.form.group_colour_low").unwrap_or(0xff808080) as u32;
        let level = ui.data.player.level;
        let rows = session
            .groups
            .iter()
            .map(|group| Row {
                text: ui
                    .data
                    .text(template, &[("level", Value::UInt(group.level.into()))])
                    .unwrap_or_default(),
                colour: if level >= group.level { high } else { low },
                tooltip: None,
            })
            .collect();
        let selected = session.group;
        if let Some(list) = list(ui, GROUPS) {
            list.set_rows(rows);
            list.set_first_row(0);
            list.set_selected(selected);
        }
    }

    fn fill_forms(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let colour = ui.data.profile.int("ixc.form.row_colour").unwrap_or(0xffffffff) as u32;
        let offered = session
            .group
            .and_then(|group| session.groups.get(group))
            .map_or(&[][..], |group| group.rows.as_slice());
        let resolve = |row: table::RowRef<'_>, column| match row.get(column) {
            Some(table::Value::Text(id)) => ui.data.text(id, &[]).unwrap_or_default(),
            _ => String::new(),
        };
        let (rows, notes): (Vec<_>, Vec<_>) = offered
            .iter()
            .map(|&id| {
                let row = ui
                    .data
                    .tables
                    .get(TABLE)
                    .and_then(|table| table.get(KeyRef::U32(id)));
                (
                    Row {
                        text: row.map(|row| resolve(row, "name")).unwrap_or_default(),
                        colour,
                        tooltip: None,
                    },
                    row.map(|row| resolve(row, "note")).unwrap_or_default(),
                )
            })
            .unzip();
        if let Some(list) = list(ui, FORMS) {
            list.set_rows(rows);
            list.set_row_notes(notes);
            list.set_first_row(0);
            list.set_selected(None);
        }
    }

    /// IXC-013, `btn_ok`.
    fn choose(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let profile = ui.data.profile;
        if ui.own_form.is_some() {
            notice(
                ui,
                profile.str("ixc.form.in_form_text").unwrap_or("ixc.form.in_form"),
            );
            return;
        }
        let Some((level, row)) = session.row() else {
            return;
        };
        if ui.data.player.level < level {
            notice(
                ui,
                profile.str("ixc.form.level_text").unwrap_or("ixc.form.too_low"),
            );
            return;
        }
        let text = ui.data.text(
            profile.str("ixc.form.confirm").unwrap_or("ixc.form.confirm_text"),
            &[],
        );
        session.asking = Some(row);
        if !ui.question(CONFIRM, text) {
            session.asking = None;
        }
    }

    /// The Yes/No answer: Yes returns the row and its skill for SKC-040's checks, then [`Self::send`].
    pub(super) fn answer(&mut self, ui: &Ui<'_, '_>, answer: BoxAnswer) -> Option<(u32, u32)> {
        let session = self.session.as_mut()?;
        let row = session.asking.take()?;
        if answer != BoxAnswer::Yes || session.pending.is_some() || !ui.visible(NAME) {
            return None;
        }
        let skill = match ui.data.tables.get(TABLE)?.get(KeyRef::U32(row))?.get("skill")? {
            table::Value::UInt(skill) => u32::try_from(skill).ok()?,
            _ => return None,
        };
        Some((row, skill))
    }

    /// Sends `FormChoose` for `row` after the checks passed, locking the window until the reply.
    pub(super) fn send(&mut self, ui: &mut Ui<'_, '_>, row: u32) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let Some(window) = ui.id(NAME) else { return };
        if session.pending.is_some() || !ui.visible(NAME) {
            return;
        }
        let seq = ui.core.sequence();
        ui.core.lock(
            ui.windows,
            seq,
            vec![window],
            ui.now + ui.data.profile.float("iwn.reply_timeout").unwrap_or(10.0),
            BTreeMap::new(),
            None,
        );
        session.pending = Some(seq);
        ui.effects.push(Effect::Send(Request::FormChoose {
            seq,
            token: session.token,
            row,
        }));
    }
}

/// IXC-010: the groups of `list` in order of first appearance by `id`, each with its offered rows.
fn groups(ui: &Ui<'_, '_>, list: u16, offered: &[u32]) -> Vec<Group> {
    let Some(table) = ui.data.tables.get(TABLE) else {
        return Vec::new();
    };
    let number = |value: Option<table::Value<'_>>| match value {
        Some(table::Value::UInt(value)) => Some(value),
        Some(table::Value::Int(value)) => u64::try_from(value).ok(),
        _ => None,
    };
    let mut rows: Vec<(u32, u16)> = table
        .rows()
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            (number(row.get("list")) == Some(list.into())).then(|| {
                (
                    id,
                    number(row.get("group"))
                        .and_then(|g| u16::try_from(g).ok())
                        .unwrap_or(0),
                )
            })
        })
        .collect();
    rows.sort_unstable();
    let empty = ui.data.profile.bool("ixc.form.empty_groups").unwrap_or(false);
    let mut groups: Vec<Group> = Vec::new();
    for &(id, level) in &rows {
        if !groups.iter().any(|group| group.level == level) {
            groups.push(Group {
                level,
                rows: Vec::new(),
            });
        }
        if offered.contains(&id)
            && let Some(group) = groups.iter_mut().find(|group| group.level == level)
        {
            group.rows.push(id);
        }
    }
    groups.retain(|group| empty || !group.rows.is_empty());
    groups
}

fn list<'a>(ui: &'a mut Ui<'_, '_>, path: &str) -> Option<&'a mut List> {
    match &mut ui.node_mut(NAME, path)?.control {
        ControlState::List(list) => Some(list),
        _ => None,
    }
}

fn notice(ui: &mut Ui<'_, '_>, id: &str) {
    if let Some(text) = ui.data.text(id, &[]).filter(|text| !text.is_empty()) {
        ui.effects.push(Effect::Box(NOTICE, text, MessageStyle::Ok));
    }
}

fn send_close(ui: &mut Ui<'_, '_>, token: u32) {
    ui.effects.push(Effect::Send(Request::FormChoiceClose {
        token,
        reason: FormChoiceCloseReason::Closed,
    }));
}

#[cfg(test)]
mod tests {
    use cs_platform::input::{KeyCode, KeyEvent, KeyLocation, PhysicalKey};
    use cs_ui::input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey};

    use super::*;
    use crate::m13::tests::{Fixture, REFUSALS, click, detail, escape, press, table};

    const CHOICES: &str = r#"
[[row]]
id = 1
list = 3
name = "fx.form_a"
group = 10
skill = 501
[[row]]
id = 2
list = 3
name = "fx.form_b"
note = "fx.note_b"
group = 10
skill = 502
[[row]]
id = 3
list = 3
name = "fx.form_c"
group = 20
skill = 503
[[row]]
id = 4
list = 3
name = "fx.form_d"
group = 1000
skill = 504
[[row]]
id = 5
list = 4
name = "fx.other"
group = 10
skill = 505
"#;

    fn chooser(ui_profile: &str) -> Fixture {
        let ui_profile = ui_profile.to_owned();
        let mut fixture = Fixture::new(
            &[(NAME, &["list_group", "list_form", "btn_ok", "btn_close"])],
            move |source| {
                source.insert("profile/ui/item_extras.toml", ui_profile.as_str());
            },
        );
        fixture.strings(
            "ixc",
            "\"ixc.form.group\"='Level {level}'\n\"ixc.form.in_form\"='In form'\n\
             \"ixc.form.too_low\"='Too low'\n\"ixc.form.confirm_text\"='Sure?'",
        );
        fixture.strings(
            "fx",
            "\"fx.form_a\"='Form A'\n\"fx.form_b\"='Form B'\n\"fx.note_b\"='Note B'\n\
             \"fx.form_c\"='Form C'\n\"fx.form_d\"='Form D'\n\"fx.other\"='Other'",
        );
        fixture.tables.insert(TABLE.into(), table(TABLE, CHOICES));
        fixture.player.level = 20;
        fixture
    }

    fn open(form: &mut FormChoice, ui: &mut Ui<'_, '_>, token: u32, rows: &[u32]) {
        form.observe(
            ui,
            &ServerMessage::FormChoiceOpen {
                token,
                list: 3,
                skill: 9,
                rows: rows.to_vec(),
            },
        );
    }

    fn texts(ui: &mut Ui<'_, '_>, path: &str) -> Vec<(String, u32)> {
        list(ui, path)
            .unwrap()
            .rows()
            .iter()
            .map(|row| (row.text.clone(), row.colour))
            .collect()
    }

    fn selected(ui: &mut Ui<'_, '_>, path: &str) -> Option<usize> {
        list(ui, path).unwrap().selected()
    }

    fn outline(ui: &mut Ui<'_, '_>, path: &str) -> (Option<u32>, Option<i32>) {
        let list = list(ui, path).unwrap();
        (list.focus_outline, list.focus_margin)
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

    fn boxes(ui: &Ui<'_, '_>) -> Vec<(&'static str, String, MessageStyle)> {
        ui.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Box(role, text, style) => Some((*role, text.clone(), *style)),
                _ => None,
            })
            .collect()
    }

    /// A press of `name` that no control handled.
    fn named(name: NamedKey) -> UiFrame {
        let event = KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(KeyCode::Tab),
            logical: LogicalKey::Named(name),
            location: KeyLocation::Standard,
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        });
        let mut frame = UiFrame::default();
        frame.input.keyboard.push(event.clone());
        frame.unhandled_keyboard.push(event);
        frame
    }

    fn select_form(form: &mut FormChoice, ui: &mut Ui<'_, '_>, group: usize, row: usize) {
        list(ui, GROUPS).unwrap().set_selected(Some(group));
        form.input(ui, &UiFrame::default());
        list(ui, FORMS).unwrap().set_selected(Some(row));
        form.input(ui, &UiFrame::default());
    }

    #[test]
    fn t_ixc_02_ixc_010_opening_builds_the_groups_selects_the_first_and_replaces_an_earlier_opening() {
        let mut fixture = chooser("");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            // Row 5 belongs to another list, row 3's group has no offered row.
            open(&mut form, ui, 6, &[5, 4, 2, 1]);
            assert!(ui.visible(NAME));
            assert_eq!(ui.windows.focused_target(), ui.id(NAME));
            let session = form.session.as_ref().unwrap();
            assert_eq!(
                session.groups,
                [
                    Group {
                        level: 10,
                        rows: vec![1, 2]
                    },
                    Group {
                        level: 1000,
                        rows: vec![4]
                    }
                ]
            );
            assert!(!session.forms_focused);
            let names = |rows: Vec<(String, u32)>| rows.into_iter().map(|row| row.0).collect::<Vec<_>>();
            assert_eq!(names(texts(ui, GROUPS)), ["Level 10", "Level 1000"]);
            assert_eq!(selected(ui, GROUPS), Some(0));
            assert_eq!(names(texts(ui, FORMS)), ["Form A", "Form B"]);
            assert_eq!(selected(ui, FORMS), None);
            assert!(outline(ui, GROUPS).0.is_some() && outline(ui, FORMS).0.is_none());
            assert!(ui.effects.is_empty());

            // A second opening replaces the first without answering it; its token is forgotten.
            open(&mut form, ui, 7, &[3]);
            assert!(ui.effects.is_empty());
            assert_eq!(names(texts(ui, GROUPS)), ["Level 20"]);
            assert_eq!(names(texts(ui, FORMS)), ["Form C"]);
            form.observe(
                ui,
                &ServerMessage::FormChoiceClose {
                    token: 6,
                    reason: FormChoiceCloseReason::Replaced,
                },
            );
            assert!(ui.visible(NAME));
            form.input(ui, &click(ui, NAME, "btn_close"));
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::FormChoiceClose {
                    token: 7,
                    reason: FormChoiceCloseReason::Closed
                }]
            ));
        });

        // With `empty_groups` a group without offered rows is listed with an empty form list.
        let mut fixture = chooser("[ixc.form]\nempty_groups=true\n");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            open(&mut form, ui, 6, &[4, 2, 1]);
            let levels: Vec<_> = form
                .session
                .as_ref()
                .unwrap()
                .groups
                .iter()
                .map(|group| (group.level, group.rows.len()))
                .collect();
            assert_eq!(levels, [(10, 2), (20, 0), (1000, 1)]);
        });
    }

    #[test]
    fn t_ixc_02_ixc_011_group_and_form_lines_take_their_text_colours_and_columns() {
        let mut fixture = chooser(
            "[ixc.form]\nempty_groups=true\ngroup_colour=0xff112233\ngroup_colour_low=0xff445566\n\
             row_colour=0xff778899\n",
        );
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            open(&mut form, ui, 6, &[1, 2, 4]);
            // The player (level 20) is at least groups 10 and 20 and below 1000; 1000 is ungrouped.
            assert_eq!(
                texts(ui, GROUPS),
                [
                    ("Level 10".to_owned(), 0xff112233),
                    ("Level 20".to_owned(), 0xff112233),
                    ("Level 1000".to_owned(), 0xff445566)
                ]
            );
            assert_eq!(
                texts(ui, FORMS),
                [
                    ("Form A".to_owned(), 0xff778899),
                    ("Form B".to_owned(), 0xff778899)
                ]
            );
            assert_eq!(list(ui, FORMS).unwrap().row_notes(), ["", "Note B"]);
            // A listed group with no offered forms clears the form list and its selection.
            list(ui, FORMS).unwrap().set_selected(Some(1));
            form.input(ui, &UiFrame::default());
            list(ui, GROUPS).unwrap().set_selected(Some(1));
            form.input(ui, &UiFrame::default());
            assert!(texts(ui, FORMS).is_empty());
            assert_eq!(selected(ui, FORMS), None);
            assert_eq!(form.session.as_ref().unwrap().form, None);
        });
        // No groups leaves both lists empty.
        let mut fixture = chooser("");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            open(&mut form, ui, 6, &[]);
            assert!(ui.visible(NAME));
            assert!(texts(ui, GROUPS).is_empty() && texts(ui, FORMS).is_empty());
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(ui.effects.is_empty());
        });
    }

    #[test]
    fn t_ixc_02_ixc_012_focus_frame_tab_clicks_arrows_wheel_enter_escape_and_double_click() {
        let mut fixture = chooser("[ixc.form]\nfocus_colour=0xff00ff00\nfocus_margin=-3\n");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            open(&mut form, ui, 6, &[1, 2, 4]);
            assert_eq!(outline(ui, GROUPS), (Some(0xff00ff00), Some(-3)));
            assert_eq!(outline(ui, FORMS), (None, Some(-3)));
            form.input(ui, &named(NamedKey::Tab));
            assert_eq!(outline(ui, GROUPS).0, None);
            assert_eq!(outline(ui, FORMS).0, Some(0xff00ff00));
            // A click inside a list focuses it.
            form.input(ui, &press(ui, NAME, GROUPS));
            assert!(!form.session.as_ref().unwrap().forms_focused);
            assert_eq!(outline(ui, GROUPS).0, Some(0xff00ff00));
            // Down on the groups changes the group and refills the forms with none selected.
            form.input(ui, &named(NamedKey::ArrowDown));
            assert_eq!(selected(ui, GROUPS), Some(1));
            assert_eq!(texts(ui, FORMS).len(), 1);
            assert_eq!(selected(ui, FORMS), None);
            form.input(ui, &named(NamedKey::ArrowDown));
            assert_eq!(selected(ui, GROUPS), Some(1));
            form.input(ui, &named(NamedKey::ArrowUp));
            assert_eq!(selected(ui, GROUPS), Some(0));
            assert_eq!(texts(ui, FORMS).len(), 2);
            form.input(ui, &press(ui, NAME, FORMS));
            assert!(form.session.as_ref().unwrap().forms_focused);
            form.input(ui, &named(NamedKey::ArrowDown));
            assert_eq!(selected(ui, FORMS), Some(0));
            form.input(ui, &named(NamedKey::ArrowDown));
            assert_eq!(selected(ui, FORMS), Some(1));
            assert_eq!(form.session.as_ref().unwrap().row(), Some((10, 2)));
            // The wheel scrolls the focused list.
            let mut wheel = UiFrame::default();
            wheel.input.cursor = Some(CursorPosition { x: 190.0, y: 290.0 });
            wheel.input.wheel = [0.0, -1.0];
            form.input(ui, &wheel);
            assert_eq!(list(ui, FORMS).unwrap().first_row(), 1);
            assert_eq!(list(ui, GROUPS).unwrap().first_row(), 0);
            wheel.input.wheel = [0.0, 1.0];
            form.input(ui, &wheel);
            assert_eq!(list(ui, FORMS).unwrap().first_row(), 0);
            // Enter and a double click on a form line act as `btn_ok`.
            form.input(ui, &named(NamedKey::Enter));
            assert!(
                matches!(boxes(ui).as_slice(), [(CONFIRM, text, MessageStyle::YesNo)] if text == "Sure?")
            );
            ui.effects.clear();
            let double = UiFrame {
                events: vec![UiEvent::RowDoubleClick {
                    node: ui.control(NAME, FORMS).unwrap(),
                    row: 1,
                }],
                ..Default::default()
            };
            form.input(ui, &double);
            assert_eq!(boxes(ui).len(), 1);
            ui.effects.clear();
            // Escape acts as `btn_close`.
            form.input(ui, &escape());
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::FormChoiceClose { token: 6, .. }]
            ));
            assert!(!ui.visible(NAME));
        });
    }

    #[test]
    fn ixc_013_choosing_checks_the_form_level_and_answer_before_sending_locked() {
        let mut fixture = chooser("");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            open(&mut form, ui, 6, &[1, 2, 4]);
            // In a form: the OK box, even with nothing selected.
            ui.own_form = Some(3);
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(boxes(ui), [(NOTICE, "In form".to_owned(), MessageStyle::Ok)]);
            ui.effects.clear();
            ui.own_form = None;
            // No form selected: nothing.
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(ui.effects.is_empty());
            // Below the group's level (20 < 1000): the OK box.
            select_form(&mut form, ui, 1, 0);
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(boxes(ui), [(NOTICE, "Too low".to_owned(), MessageStyle::Ok)]);
            ui.effects.clear();
            // Otherwise the Yes/No box; No sends nothing.
            select_form(&mut form, ui, 0, 1);
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(boxes(ui), [(CONFIRM, "Sure?".to_owned(), MessageStyle::YesNo)]);
            ui.effects.clear();
            assert_eq!(form.answer(ui, BoxAnswer::No), None);
            assert_eq!(form.answer(ui, BoxAnswer::Yes), None);
            // Yes hands the row's skill to SKC-040's checks; a refused check sends nothing.
            form.input(ui, &click(ui, NAME, "btn_ok"));
            ui.effects.clear();
            assert_eq!(form.answer(ui, BoxAnswer::Yes), Some((2, 502)));
            assert!(ui.effects.is_empty() && ui.visible(NAME));
            // Passed checks send the token and row, locked; the window stays open until the reply.
            form.input(ui, &click(ui, NAME, "btn_ok"));
            ui.effects.clear();
            let (row, _) = form.answer(ui, BoxAnswer::Yes).unwrap();
            form.send(ui, row);
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::FormChoose {
                    seq: 0,
                    token: 6,
                    row: 2
                }]
            ));
            let window = ui.id(NAME).unwrap();
            assert!(ui.core.locked(window) && ui.visible(NAME));
            ui.effects.clear();
            // Locked: Escape and the buttons do nothing.
            form.input(ui, &escape());
            form.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(ui.effects.is_empty() && ui.visible(NAME));
        });
        // The lock times out and the window stays open.
        fixture.ui(11.0, |ui| {
            let expired = ui.core.expire(ui.windows, ui.now);
            assert!(expired.is_some());
            form.reconcile(ui);
            assert!(!ui.core.locked(ui.id(NAME).unwrap()) && ui.visible(NAME));
            assert!(form.session.as_ref().unwrap().pending.is_none());
        });
    }

    #[test]
    fn ixc_014_results_hide_on_ok_and_stale_and_print_every_other_code_but_failed() {
        let mut fixture = chooser("");
        fixture.ui(0.0, |ui| {
            for code in std::iter::once(ItemCode::Ok).chain(REFUSALS) {
                for detail in [None, Some(detail())] {
                    let mut form = FormChoice::default();
                    open(&mut form, ui, 6, &[1, 2]);
                    select_form(&mut form, ui, 0, 0);
                    form.send(ui, 1);
                    let seq = form.session.as_ref().unwrap().pending.unwrap();
                    ui.effects.clear();
                    ui.core.notices.clear();
                    assert!(form.observe(
                        ui,
                        &ServerMessage::ItemResult {
                            seq,
                            code,
                            detail: detail.clone()
                        }
                    ));
                    let window = ui.id(NAME).unwrap();
                    assert!(!ui.core.locked(window));
                    assert!(ui.effects.is_empty(), "{code:?}");
                    let printed = ui.core.notices.last().map(|notice| notice.text.clone());
                    match code {
                        ItemCode::Ok | ItemCode::Failed => assert_eq!(printed, None, "{code:?}"),
                        _ if detail.is_some() => assert_eq!(printed.as_deref(), Some("Detail 17")),
                        _ => assert_eq!(printed.as_deref(), code.name(), "{code:?}"),
                    }
                    let hides = matches!(code, ItemCode::Ok | ItemCode::Stale);
                    assert_eq!(ui.visible(NAME), !hides, "{code:?}");
                    assert_eq!(form.session.is_none(), hides);
                    // Hiding after a result sends nothing.
                    form.reconcile(ui);
                    assert!(sent(ui).is_empty());
                    if !hides {
                        ui.hide(NAME);
                        form.session = None;
                    }
                }
            }
        });
    }

    #[test]
    fn ixc_015_closing_sends_once_and_server_close_death_and_zone_change_send_nothing() {
        let mut fixture = chooser("");
        let mut form = FormChoice::default();
        fixture.ui(0.0, |ui| {
            for closing in ["btn_close", "escape"] {
                open(&mut form, ui, 6, &[1]);
                let frame = if closing == "escape" {
                    escape()
                } else {
                    click(ui, NAME, "btn_close")
                };
                form.input(ui, &frame);
                form.reconcile(ui);
                form.input(ui, &frame);
                assert!(matches!(
                    sent(ui).as_slice(),
                    [Request::FormChoiceClose {
                        token: 6,
                        reason: FormChoiceCloseReason::Closed
                    }]
                ));
                assert!(!ui.visible(NAME) && form.session.is_none());
                ui.effects.clear();
            }
            let closings = [
                ServerMessage::FormChoiceClose {
                    token: 6,
                    reason: FormChoiceCloseReason::Timeout,
                },
                ServerMessage::Death { id: 1, killer: None },
                ServerMessage::ZoneChange {
                    zone: 2,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ];
            for message in closings {
                open(&mut form, ui, 6, &[1]);
                // Another token's close and another entity's death leave it open.
                form.observe(
                    ui,
                    &ServerMessage::FormChoiceClose {
                        token: 5,
                        reason: FormChoiceCloseReason::Closed,
                    },
                );
                form.observe(ui, &ServerMessage::Death { id: 2, killer: None });
                assert!(ui.visible(NAME));
                // A pending question is dismissed with the window.
                select_form(&mut form, ui, 0, 0);
                form.input(ui, &click(ui, NAME, "btn_ok"));
                ui.effects.clear();
                form.observe(ui, &message);
                let window = ui.windows.window(ui.id(NAME).unwrap()).unwrap();
                assert!(!window.visible() && !window.sliding(), "{message:?}");
                assert!(matches!(ui.effects.as_slice(), [Effect::Dismiss(CONFIRM)]));
                form.reconcile(ui);
                assert!(sent(ui).is_empty());
                ui.effects.clear();
            }
        });
    }
}
