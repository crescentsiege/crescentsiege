//! Service help list and page (HLP-030 to HLP-036).

use cs_formats::{
    layout::{NodeKind, VerticalAlign},
    table::{KeyRef, Value},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    text::TextMetrics,
    tree::UiTree,
};

use crate::items::core::Data;

const NAME: &str = "help";
const PAGE: &str = "grp_page";
const LIST: &str = "grp_list";

#[derive(Debug)]
pub(crate) struct Help {
    page: Option<u32>,
    list_start: Option<u32>,
    first_line: usize,
}

pub(crate) enum HelpAction {
    None,
    Return,
    Close,
}

impl Help {
    pub(crate) fn new(page: u32, data: &Data<'_>) -> Option<Self> {
        data.tables.get("help_pages")?.get(page)?;
        Some(Self {
            page: Some(page),
            list_start: None,
            first_line: 0,
        })
    }

    pub(crate) fn update(
        &mut self,
        tree: &mut UiTree,
        data: &Data<'_>,
        metrics: &mut impl TextMetrics,
        frame: &UiFrame,
        focused: bool,
        return_target: bool,
    ) -> HelpAction {
        let (group, close) = if self.page.is_some() {
            (PAGE, "grp_page/btn_close")
        } else {
            (LIST, "grp_list/btn_close")
        };
        let nation = if data.player.nation == 0 {
            data.profile
                .front_data()
                .creation
                .default_nation(data.profile)
                .unwrap_or_default()
        } else {
            u32::from(data.player.nation)
        };
        let resolve = |tree: &UiTree, path: &str| {
            crate::m10::resolve_control_for_nation(data.profile, tree, NAME, path, nation)
        };
        let clicked = |tree: &UiTree, path: &str| {
            resolve(tree, path).is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
        };
        let pressed = |expected| {
            focused && frame.unhandled_keyboard.iter().any(|event| {
            matches!(event, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(expected))
        })
        };
        if clicked(tree, close) || pressed(NamedKey::Escape) {
            return HelpAction::Close;
        }
        if group == PAGE {
            if clicked(tree, "grp_page/btn_return") && return_target {
                return HelpAction::Return;
            }
            if clicked(tree, "grp_page/btn_list") {
                self.page = None;
                self.list_start = None;
            }
        }

        let resolve_text = |value| match value {
            Some(Value::Text(text)) => data.text(text, &[]).unwrap_or_default(),
            _ => String::new(),
        };
        let table = data.tables.get("help_pages");
        if self.page.is_none() {
            let rows: Vec<_> = (0..16)
                .filter(|i| resolve(tree, &format!("grp_list/btn_row_{i}")).is_some())
                .collect();
            let mut ids = table
                .into_iter()
                .flat_map(|table| table.rows())
                .filter_map(|row| match row.key() {
                    KeyRef::U32(id) => Some(id),
                    _ => None,
                });
            if let Some(low) = ids.next()
                && !rows.is_empty()
            {
                let high = ids.last().unwrap_or(low);
                let max = high.saturating_sub(rows.len() as u32 - 1).max(low);
                let step = data
                    .profile
                    .int("hlp.help.page_step")
                    .map_or((rows.len() as u32 - 1).max(1), |v| v as u32);
                let start = self.list_start.unwrap_or(low);
                let start = if clicked(tree, "grp_list/btn_prev") {
                    start.saturating_sub(step)
                } else if clicked(tree, "grp_list/btn_next") {
                    start.saturating_add(step)
                } else {
                    start
                }
                .clamp(low, max);
                self.list_start = Some(start);
                for (offset, index) in rows.into_iter().enumerate() {
                    let id = start.checked_add(offset as u32);
                    let row = id.and_then(|id| table?.get(id));
                    let text = resolve_text(row.and_then(|row| row.get("title")));
                    if let Some(label) = resolve(tree, &format!("grp_list/txt_row_{index}")) {
                        set_text(tree, label, text);
                    }
                    if row.is_some() && clicked(tree, &format!("grp_list/btn_row_{index}")) {
                        self.page = id;
                        self.first_line = 0;
                    }
                }
            }
            if let Some(node) = resolve(tree, "grp_list/txt_heading") {
                set_text(
                    tree,
                    node,
                    data.text("help.list_heading", &[]).unwrap_or_default(),
                );
            }
        }
        self.groups(tree, resolve);
        if let Some(node) = resolve(tree, "grp_page/btn_return") {
            tree.set_hidden(node, !return_target);
        }
        let Some(row) = self.page.and_then(|id| table?.get(id)) else {
            return HelpAction::None;
        };
        if let Some(node) = resolve(tree, "grp_page/txt_title") {
            set_text(tree, node, resolve_text(row.get("title")));
        }
        let Some(body) = resolve(tree, "grp_page/area_body") else {
            return HelpAction::None;
        };
        let Some(node) = tree.node(body) else {
            return HelpAction::None;
        };
        let NodeKind::Text(spec) = &node.kind else {
            return HelpAction::None;
        };
        let [l, t, r, b] = node.rect;
        let scale = tree.scale().factor() as f32;
        let gap = data.profile.int("hlp.help.line_gap").unwrap_or(3) as i32;
        let pitch = metrics.measure(&spec.font, scale, " ").line_height.max(1.0) + gap as f32 * scale;
        let rows = visible_rows((b - t) as f32, pitch, gap as f32 * scale);
        let text = resolve_text(row.get("body")).replace('|', "\n");
        let lines = wrap(&text, |part| {
            metrics.measure(&spec.font, scale, part).width <= (r - l) as f32
        });
        let max = lines.len().saturating_sub(rows);
        let bar = resolve(tree, "grp_page/scroll");
        let slide = bar.and_then(|id| scrollbar(tree, id));
        let changed = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if Some(*node) == bar || Some(*node) == slide => {
                Some((*value).max(0) as usize)
            }
            _ => None,
        });
        let wheel = if focused { frame.input.wheel[1] as isize } else { 0 };
        let delta =
            isize::from(pressed(NamedKey::ArrowDown)) - isize::from(pressed(NamedKey::ArrowUp)) - wheel;
        self.first_line = changed
            .unwrap_or_else(|| self.first_line.saturating_add_signed(delta))
            .min(max);
        let value = lines
            .into_iter()
            .skip(self.first_line)
            .take(rows)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(node) = tree.node_mut(body)
            && let NodeKind::Text(spec) = &mut node.kind
        {
            spec.single_line = false;
            spec.valign = VerticalAlign::Top;
            spec.line_spacing = gap;
            spec.colour = data.profile.int("hlp.help.colour").unwrap_or(i64::from(u32::MAX)) as u32;
            node.text = Some(value);
            if let ControlState::Text(state) = &mut node.control {
                state.first_line = 0;
            }
        }
        if let Some(node) = slide.and_then(|id| tree.node_mut(id))
            && let ControlState::Slider(state) = &mut node.control
        {
            state.set(0, max as i32, self.first_line as i32);
            state.page = rows as i32;
        }
        HelpAction::None
    }

    fn groups(&self, tree: &mut UiTree, resolve: impl Fn(&UiTree, &str) -> Option<NodeId>) {
        for (path, hidden) in [(PAGE, self.page.is_none()), (LIST, self.page.is_some())] {
            if let Some(node) = resolve(tree, path) {
                tree.set_hidden(node, hidden);
            }
        }
    }
}

fn set_text(tree: &mut UiTree, node: NodeId, value: String) {
    if let Some(node) = tree.node_mut(node) {
        node.text = Some(value);
    }
}

pub(crate) fn scrollbar(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    let control = tree.node(node)?;
    if matches!(control.control, ControlState::Slider(_)) {
        Some(node)
    } else {
        control
            .children()
            .iter()
            .find_map(|&child| scrollbar(tree, child))
    }
}

/// A line fits when its glyphs fit, even when there is no room for its following gap.
pub(crate) fn visible_rows(height: f32, pitch: f32, gap: f32) -> usize {
    ((height + gap) / pitch.max(1.0)).floor() as usize
}

/// Preserve explicit blank lines, prefer the last space and always consume one character.
pub(crate) fn wrap(text: &str, mut fits: impl FnMut(&str) -> bool) -> Vec<&str> {
    let mut lines = Vec::new();
    for mut rest in text.split_terminator('\n') {
        if rest.is_empty() {
            lines.push(rest);
            continue;
        }
        while !rest.is_empty() {
            if fits(rest) {
                lines.push(rest);
                break;
            }
            let mut end = 0;
            let mut space = None;
            for (index, ch) in rest.char_indices() {
                if ch == ' ' && index > 0 {
                    space = Some(index);
                }
                let next = index + ch.len_utf8();
                if !rest.get(..next).is_some_and(&mut fits) {
                    break;
                }
                end = next;
            }
            let (end, consumed) = if let Some(space) = space {
                (space, space + 1)
            } else {
                let end = if end == 0 {
                    rest.chars().next().map_or(0, char::len_utf8)
                } else {
                    end
                };
                (end, end)
            };
            lines.extend(rest.get(..end));
            rest = rest.get(consumed..).unwrap_or_default();
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_hlp_04_t_hlp_06_explicit_lines_and_overlong_words() {
        let lines = wrap("An ox by the sea\n\nabcdefghij\né\n", |line| line.len() <= 5);
        assert_eq!(lines, ["An ox", "by", "the", "sea", "", "abcde", "fghij", "é"]);
        assert_eq!(wrap("éx", |line| line.len() <= 1), ["é", "x"]);
        assert_eq!(visible_rows(42.0, 15.0, 3.0), 3);
    }

    use std::collections::BTreeMap;

    use cs_formats::{
        layout::Font,
        strings::{self, Catalog},
        table::{NoResolver, RowInput, Table, TableBuilder},
    };
    use cs_platform::input::{KeyEvent, PhysicalKey};
    use cs_profile::{
        Profile,
        engine::{
            engine_tables,
            items_ui::{Options, Rows},
            profile_schema,
        },
    };
    use cs_ui::{placement::UiScale, text::TextMeasurement};

    use crate::items::core::Player;

    /// Fixed-pitch text measurement: 6 px per character, 12 px lines.
    struct Mono;

    impl TextMetrics for Mono {
        fn measure(&mut self, _: &Font, _: f32, text: &str) -> TextMeasurement {
            TextMeasurement {
                width: text.chars().count() as f32 * 6.0,
                line_height: 12.0,
                ..Default::default()
            }
        }
    }

    struct Fixture {
        profile: Profile,
        tables: BTreeMap<String, Table>,
        catalog: Catalog,
        player: Player,
        rows: Rows,
    }

    impl Fixture {
        /// Pages with these IDs, titled `Page <id>`, and one help window with `rows` list rows.
        fn new(pages: &[u32]) -> Self {
            let schema = engine_tables().unwrap();
            let profile = Profile::defaults(&profile_schema().unwrap(), &schema);
            let mut table = TableBuilder::new(schema.get("help_pages").unwrap());
            let mut source = String::from(
                "'help.list_heading'='Pages'\n\"help.body\"=\"One two three|Second\\nThird||Overlongwordwithoutspaces\"\n",
            );
            for &id in pages {
                source.push_str(&format!("'help.title_{id}'='Page {id}'\n"));
                table.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("title", format!("help.title_{id}").as_str())
                        .with("body", "help.body"),
                );
            }
            let strings = strings::parse_source("en", "help", source.as_bytes()).unwrap();
            let mut catalog = Catalog::new("en").unwrap();
            catalog
                .insert("strings/en/help.csstr", strings::write(&strings).unwrap())
                .unwrap();
            let tables = [(
                "help_pages".to_owned(),
                Table::from_bytes(table.finish(&NoResolver).unwrap().bytes()).unwrap(),
            )]
            .into();
            Self {
                rows: Rows::from_profile(&profile),
                profile,
                tables,
                catalog,
                player: Player::default(),
            }
        }

        fn update(&self, help: &mut Help, tree: &mut UiTree, frame: &UiFrame, target: bool) -> HelpAction {
            let options = Options::from_profile(&self.profile);
            let data = Data {
                profile: &self.profile,
                item_profile: None,
                tables: &self.tables,
                catalog: &self.catalog,
                language: "en",
                player: &self.player,
                rows: &self.rows,
                options: &options,
            };
            help.update(tree, &data, &mut Mono, frame, true, target)
        }

        fn help(&self, page: u32) -> Option<Help> {
            let options = Options::from_profile(&self.profile);
            let data = Data {
                profile: &self.profile,
                item_profile: None,
                tables: &self.tables,
                catalog: &self.catalog,
                language: "en",
                player: &self.player,
                rows: &self.rows,
                options: &options,
            };
            Help::new(page, &data)
        }
    }

    fn window(rows: usize) -> UiTree {
        let mut layout = String::from(
            r#"format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[0,0,300,300]
[[root.children]]
id='grp_page'
kind='window'
rect=[0,0,300,300]
[[root.children.children]]
id='txt_title'
kind='text'
font={role='ui',size=12}
rect=[0,0,200,20]
[[root.children.children]]
id='area_body'
kind='text'
font={role='ui',size=12}
rect=[0,20,60,62]
[[root.children.children]]
id='btn_list'
kind='button'
rect=[0,250,40,270]
[[root.children.children]]
id='btn_return'
kind='button'
rect=[50,250,90,270]
[[root.children.children]]
id='btn_close'
kind='button'
rect=[100,250,140,270]
[[root.children]]
id='grp_list'
kind='window'
rect=[0,0,300,300]
[[root.children.children]]
id='txt_heading'
kind='text'
font={role='ui',size=12}
rect=[0,0,200,20]
[[root.children.children]]
id='btn_prev'
kind='button'
rect=[0,250,40,270]
[[root.children.children]]
id='btn_next'
kind='button'
rect=[50,250,90,270]
[[root.children.children]]
id='btn_close'
kind='button'
rect=[100,250,140,270]
"#,
        );
        for i in 0..rows {
            let top = 30 + 22 * i;
            layout.push_str(&format!(
                "[[root.children.children]]\nid='btn_row_{i}'\nkind='button'\nrect=[0,{top},200,{}]\n\
                 [[root.children.children]]\nid='txt_row_{i}'\nkind='text'\nfont={{role='ui',size=12}}\nrect=[0,{top},200,{}]\n",
                top + 20,
                top + 20
            ));
        }
        let layout = cs_formats::layout::read(layout.as_bytes()).unwrap();
        UiTree::new(&layout.root, UiScale::default())
    }

    fn node(tree: &UiTree, path: &str) -> NodeId {
        tree.find(path.split('/')).unwrap()
    }

    fn text(tree: &UiTree, path: &str) -> String {
        tree.node(node(tree, path))
            .unwrap()
            .text
            .clone()
            .unwrap_or_default()
    }

    fn click(tree: &UiTree, path: &str) -> UiFrame {
        let mut frame = UiFrame::default();
        frame.events.push(UiEvent::Click {
            node: node(tree, path),
        });
        frame
    }

    fn key(named: NamedKey) -> UiFrame {
        let mut frame = UiFrame::default();
        frame.unhandled_keyboard.push(KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Unidentified(None),
            logical: LogicalKey::Named(named),
            location: Default::default(),
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }));
        frame
    }

    #[test]
    fn hlp_031_help_opens_only_on_an_existing_page_in_page_mode() {
        let fixture = Fixture::new(&[3, 4]);
        assert!(fixture.help(5).is_none());
        let mut help = fixture.help(4).unwrap();
        let mut tree = window(2);
        fixture.update(&mut help, &mut tree, &UiFrame::default(), true);
        assert!(tree.is_visible(node(&tree, "grp_page")));
        assert!(!tree.is_visible(node(&tree, "grp_list")));
        assert_eq!(text(&tree, "grp_page/txt_title"), "Page 4");
    }

    #[test]
    fn hlp_032_page_lines_break_wrap_and_scroll_by_line() {
        let fixture = Fixture::new(&[3]);
        let mut help = fixture.help(3).unwrap();
        let mut tree = window(0);
        fixture.update(&mut help, &mut tree, &UiFrame::default(), false);
        // 60 px fit 10 characters; a line ends at its last space or before the overflowing character.
        // Font height 12 + line_gap 3 gives three rows in 42 px.
        let body = node(&tree, "grp_page/area_body");
        assert_eq!(text(&tree, "grp_page/area_body"), "One two\nthree\nSecond");
        let NodeKind::Text(spec) = &tree.node(body).unwrap().kind else {
            panic!("area_body is a text control")
        };
        assert_eq!(
            (spec.colour, spec.line_spacing, spec.single_line),
            (0xffffffff, 3, false)
        );
        fixture.update(&mut help, &mut tree, &key(NamedKey::ArrowDown), false);
        assert_eq!(text(&tree, "grp_page/area_body"), "three\nSecond\nThird");
        let mut wheel = UiFrame::default();
        wheel.input.wheel = [0.0, -2.0];
        fixture.update(&mut help, &mut tree, &wheel, false);
        assert_eq!(text(&tree, "grp_page/area_body"), "Third\n\nOverlongwo");
        // The range ends at lines − visible: eight lines, three shown.
        wheel.input.wheel = [0.0, -9.0];
        fixture.update(&mut help, &mut tree, &wheel, false);
        assert_eq!(text(&tree, "grp_page/area_body"), "Overlongwo\nrdwithouts\npaces");
        fixture.update(&mut help, &mut tree, &key(NamedKey::ArrowUp), false);
        assert_eq!(text(&tree, "grp_page/area_body"), "\nOverlongwo\nrdwithouts");
    }

    #[test]
    fn hlp_033_list_pages_by_step_and_clamps_to_the_last_full_page() {
        let fixture = Fixture::new(&(3..=22).collect::<Vec<_>>());
        let mut help = fixture.help(3).unwrap();
        let mut tree = window(3);
        let mut press = |tree: &mut UiTree, path: &str| {
            let frame = click(tree, path);
            fixture.update(&mut help, tree, &frame, false);
            (0..3)
                .map(|i| text(tree, &format!("grp_list/txt_row_{i}")))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            press(&mut tree, "grp_page/btn_list"),
            ["Page 3", "Page 4", "Page 5"]
        );
        assert!(tree.is_visible(node(&tree, "grp_list")));
        assert!(!tree.is_visible(node(&tree, "grp_page")));
        assert_eq!(text(&tree, "grp_list/txt_heading"), "Pages");
        // The default step is max(1, R − 1) = 2.
        assert_eq!(
            press(&mut tree, "grp_list/btn_next"),
            ["Page 5", "Page 6", "Page 7"]
        );
        assert_eq!(
            press(&mut tree, "grp_list/btn_prev"),
            ["Page 3", "Page 4", "Page 5"]
        );
        assert_eq!(
            press(&mut tree, "grp_list/btn_prev"),
            ["Page 3", "Page 4", "Page 5"]
        );
        for _ in 0..12 {
            press(&mut tree, "grp_list/btn_next");
        }
        assert_eq!(
            press(&mut tree, "grp_list/btn_next"),
            ["Page 20", "Page 21", "Page 22"]
        );
        // A row click opens that page.
        press(&mut tree, "grp_list/btn_row_1");
        assert!(tree.is_visible(node(&tree, "grp_page")));
        assert_eq!(text(&tree, "grp_page/txt_title"), "Page 21");

        // Three pages and three rows: the list cannot move.
        let fixture = Fixture::new(&[3, 4, 5]);
        let mut help = fixture.help(3).unwrap();
        let mut tree = window(3);
        let mut press = |tree: &mut UiTree, path: &str| {
            let frame = click(tree, path);
            fixture.update(&mut help, tree, &frame, false);
            (0..3)
                .map(|i| text(tree, &format!("grp_list/txt_row_{i}")))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            press(&mut tree, "grp_page/btn_list"),
            ["Page 3", "Page 4", "Page 5"]
        );
        assert_eq!(
            press(&mut tree, "grp_list/btn_next"),
            ["Page 3", "Page 4", "Page 5"]
        );

        // A gap: F stops at highest − R + 1, and the missing ID leaves its row empty and inert.
        let fixture = Fixture::new(&[3, 4, 6]);
        let mut help = fixture.help(3).unwrap();
        let mut tree = window(3);
        let mut press = |tree: &mut UiTree, path: &str| {
            let frame = click(tree, path);
            fixture.update(&mut help, tree, &frame, false);
            (0..3)
                .map(|i| text(tree, &format!("grp_list/txt_row_{i}")))
                .collect::<Vec<_>>()
        };
        assert_eq!(press(&mut tree, "grp_page/btn_list"), ["Page 3", "Page 4", ""]);
        assert_eq!(press(&mut tree, "grp_list/btn_next"), ["Page 4", "", "Page 6"]);
        press(&mut tree, "grp_list/btn_row_1");
        assert!(tree.is_visible(node(&tree, "grp_list")));
        assert!(!tree.is_visible(node(&tree, "grp_page")));
    }

    #[test]
    fn hlp_034_list_return_and_close_buttons_and_escape() {
        let fixture = Fixture::new(&[3]);
        let mut help = fixture.help(3).unwrap();
        let mut tree = window(1);
        // Return is offered only with a return target.
        fixture.update(&mut help, &mut tree, &UiFrame::default(), false);
        assert!(!tree.is_visible(node(&tree, "grp_page/btn_return")));
        let frame = click(&tree, "grp_page/btn_return");
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &frame, false),
            HelpAction::None
        ));
        fixture.update(&mut help, &mut tree, &UiFrame::default(), true);
        assert!(tree.is_visible(node(&tree, "grp_page/btn_return")));
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &frame, true),
            HelpAction::Return
        ));
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &key(NamedKey::Escape), true),
            HelpAction::Close
        ));
        let frame = click(&tree, "grp_page/btn_close");
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &frame, true),
            HelpAction::Close
        ));
        // `btn_list` switches to list mode, where that mode's close button closes.
        let frame = click(&tree, "grp_page/btn_list");
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &frame, true),
            HelpAction::None
        ));
        assert!(tree.is_visible(node(&tree, "grp_list")));
        let frame = click(&tree, "grp_list/btn_close");
        assert!(matches!(
            fixture.update(&mut help, &mut tree, &frame, true),
            HelpAction::Close
        ));
    }
}
