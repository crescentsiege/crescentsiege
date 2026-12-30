use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use cs_formats::{
    layout::{self, Layout, LayoutNode, NodeKind, registry},
    strings::{self, Catalog},
    table::Table,
};
use cs_profile::{
    MemorySource, Profile,
    engine::{
        engine_tables,
        items::ItemProfile,
        items_ui::{Options, Rows},
        profile_schema,
    },
};
use cs_ui::{
    CursorShape, ImePurpose, UiEvent, UiFrame, UiPlatform, UiRuntime,
    controls::{ControlState, Controls},
    input::{CursorPosition, InputSampler, MouseButtonState, UiInput},
    text::TextEngine,
    tree::ButtonVisual,
    windows::WindowManager,
};

use crate::{
    items::{
        self,
        core::{Core, Data, Player},
    },
    session::messages::{ItemCode, ItemDetail},
};

use super::{Windows, merchant_ui::Ui};

pub(super) const REFUSALS: [ItemCode; 21] = [
    ItemCode::Stale,
    ItemCode::Busy,
    ItemCode::NotAllowed,
    ItemCode::Requirements,
    ItemCode::TooHeavy,
    ItemCode::NoSpace,
    ItemCode::StackLimit,
    ItemCode::NotEnoughMoney,
    ItemCode::MoneyLimit,
    ItemCode::TooFar,
    ItemCode::Dead,
    ItemCode::Trading,
    ItemCode::Cooldown,
    ItemCode::WrongState,
    ItemCode::NoTarget,
    ItemCode::PriceChanged,
    ItemCode::Declined,
    ItemCode::Failed,
    ItemCode::Unavailable,
    ItemCode::Other,
    ItemCode::Unknown(200),
];

pub(super) fn detail() -> ItemDetail {
    ItemDetail {
        text: "test.refusal".parse().unwrap(),
        args: vec!["17".into()],
    }
}

pub(super) struct Fixture {
    profile: Profile,
    catalog: Catalog,
    windows: WindowManager,
    bindings: Windows,
    item_windows: items::Windows,
    core: Core,
    pub(super) player: Player,
    rows: Rows,
    retired: VecDeque<u16>,
    pub(super) tables: BTreeMap<String, Table>,
    item_profile: Option<ItemProfile>,
    /// The controls of [`Self::pass`], kept from pass to pass as a client's are.
    controls: Option<Controls>,
}

impl Fixture {
    pub(super) fn new(layouts: &[(&str, &[&str])], edit: impl FnOnce(&mut MemorySource)) -> Self {
        let mut source = MemorySource::new().with(
            cs_profile::MANIFEST_ID,
            "name='m13-ui-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['boards','boards_ui','item_extras','item_extras_ui']",
        )
        .with("profile/boards.toml", "")
        .with("profile/ui/boards.toml", "")
        .with("profile/item_extras.toml", "")
        .with("profile/ui/item_extras.toml", "");
        let mut spec = String::new();
        for (name, _) in layouts {
            spec.push_str(&format!("[{name}]\nlayout='ui/{name}.cslayout'\n"));
        }
        source.insert(registry::ASSET_ID, spec.as_str());
        edit(&mut source);
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let mut registry = registry::read(spec.as_bytes()).unwrap();
        super::apply_window_layouts(&profile, &mut registry);
        let mut windows = WindowManager::new(registry, [640, 480], Default::default()).unwrap();
        for &(name, paths) in layouts {
            let mut root = node("root", 0);
            for (i, path) in paths.iter().enumerate() {
                let mut parent = &mut root;
                let mut steps = path.split('/').peekable();
                while let Some(step) = steps.next() {
                    if steps.peek().is_none() {
                        parent.children.push(node(step, i));
                    } else {
                        parent = parent.children.iter_mut().find(|node| node.id == step).unwrap();
                    }
                }
            }
            root.rect = [0, 0, 200, 300];
            windows.insert_layout(
                format!("ui/{name}.cslayout"),
                Layout {
                    format: layout::FORMAT_VERSION,
                    design_size: [640, 480],
                    root,
                },
            );
        }
        let mut bindings = Windows::default();
        bindings.register(&mut windows, &profile, 1);
        bindings.diagnose(&windows, &profile, &BTreeMap::new(), |_, _, _| {});
        let rows = Rows::from_profile(&profile);
        let mut result = Self {
            profile,
            catalog: Catalog::new("en").unwrap(),
            windows,
            bindings,
            item_windows: Default::default(),
            core: Core::default(),
            player: Player::default(),
            rows,
            retired: VecDeque::new(),
            tables: BTreeMap::new(),
            item_profile: None,
            controls: None,
        };
        let mut codes = String::from("\"items.fortune.used\"='Already served'\n");
        for code in REFUSALS.into_iter().filter_map(ItemCode::name) {
            codes.push_str(&format!("\"items.code.{code}\"='{code}'\n"));
        }
        result.strings("items", &codes);
        result.strings("test", "\"test.refusal\"='Detail {count}'");
        result
    }

    pub(super) fn strings(&mut self, namespace: &str, source: &str) {
        let table = strings::parse_source("en", namespace, source.as_bytes()).unwrap();
        self.catalog
            .insert(
                &strings::asset_path("en", namespace).unwrap(),
                strings::write(&table).unwrap(),
            )
            .unwrap();
    }

    /// Installs an `items` table compiled from TOML rows, with the item profile that reads it.
    pub(super) fn items(&mut self, rows: &str) {
        self.tables.insert("items".into(), table("items", rows));
        self.item_profile =
            Some(ItemProfile::from_profile(self.profile.clone(), &engine_tables().unwrap()).unwrap());
    }

    /// One frame's UI pass (UIS-020, UIS-030) with the cursor at `point` and the left button `left`, through the
    /// control walk a client frame runs before its windows' input; returns the frame for that input.
    pub(super) fn pass(&mut self, point: [f64; 2], left: MouseButtonState) -> UiFrame {
        let controls = self.controls.get_or_insert_with(|| {
            Controls::new(
                TextEngine::new(Default::default(), |_| None).unwrap(),
                Default::default(),
            )
        });
        let idle = WindowManager::new(Default::default(), [640, 480], Default::default()).unwrap();
        let windows = std::mem::replace(&mut self.windows, idle);
        let mut runtime = UiRuntime::new(windows, InputSampler::new(Duration::from_millis(500), 5));
        let input = UiInput {
            cursor: Some(CursorPosition {
                x: point[0],
                y: point[1],
            }),
            left,
            ..UiInput::default()
        };
        let frame = runtime.frame_sampled(input, Duration::ZERO, &mut Platform, controls);
        self.windows = runtime.windows;
        frame
    }

    pub(super) fn ui<R>(&mut self, now: f64, run: impl FnOnce(&mut Ui<'_, '_>) -> R) -> R {
        let options = Options::from_profile(&self.profile);
        run(&mut Ui {
            windows: &mut self.windows,
            bindings: &self.bindings,
            item_windows: &self.item_windows,
            core: &mut self.core,
            data: Data {
                profile: &self.profile,
                item_profile: self.item_profile.as_ref(),
                tables: &self.tables,
                catalog: &self.catalog,
                language: "en",
                player: &self.player,
                rows: &self.rows,
                options: &options,
            },
            own: Some(1),
            own_form: None,
            character: Some(1),
            gm: 0,
            preview_catalog: None,
            item_reply_name: None,
            name: "Viewer",
            now,
            retired: &mut self.retired,
            effects: Vec::new(),
        })
    }
}

fn node(id: &str, index: usize) -> LayoutNode {
    let kind = if id.starts_with("btn_") {
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        }
    } else if id.starts_with("img_") {
        NodeKind::Image {
            texture: None,
            uv: [0.0; 4],
            animated: false,
            fps: 0.0,
        }
    } else if id.starts_with("area_") {
        NodeKind::Area {
            area_kind: layout::AreaKind::Name("fixture".into()),
        }
    } else if id.starts_with("list_") {
        NodeKind::List {
            font: layout::Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            row_colour: u32::MAX,
        }
    } else if id.starts_with("edit_") {
        let bytes = b"format=1\ndesign_size=[640,480]\n[root]\nkind='window'\nrect=[0,0,100,100]\n[[root.children]]\nid='edit'\nkind='entry'\nrect=[0,0,10,10]\nfont={role='ui',size=12}";
        layout::read(bytes).unwrap().root.children.remove(0).kind
    } else if id.starts_with("base_") || id.starts_with("group_") || id == "root" {
        NodeKind::Window { styles: Vec::new() }
    } else {
        NodeKind::Text(layout::Text {
            font: layout::Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            colour: u32::MAX,
            text: None,
            line_spacing: 0,
            single_line: true,
            align: Default::default(),
            valign: Default::default(),
            shadow: false,
        })
    };
    let left = (index % 4) as i32 * 45;
    let top = (index / 4) as i32 * 20;
    LayoutNode {
        id: id.into(),
        kind,
        rect: [left, top, left + 40, top + 19],
        drag: None,
        // `img_state<N>` is a button's state picture of role N (0 normal, 1 pressed, 2 hover, 3 disabled).
        role: id
            .strip_prefix("img_state")
            .and_then(|role| role.parse().ok())
            .unwrap_or(0),
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: vec![],
    }
}

/// A table of the engine schema `name` compiled from TOML rows, as the packer compiles it.
pub(super) fn table(name: &str, rows: &str) -> Table {
    use cs_formats::table::{KeyRef, Lookup, source};
    let registry = engine_tables().unwrap();
    let schema = registry.get(name).unwrap();
    let table = source::compile_with_schema(
        schema,
        "fixture.toml",
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    Table::from_bytes_expecting(&table.bytes, schema).unwrap()
}

/// A left press at the centre of a control.
pub(super) fn press(ui: &Ui<'_, '_>, window: &str, path: &str) -> UiFrame {
    let [l, t, r, b] = ui.layout_rect(window, path).unwrap();
    let mut frame = UiFrame::default();
    frame.input.cursor = Some(cs_ui::input::CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    });
    frame.input.left = cs_ui::input::MouseButtonState {
        press: true,
        held: true,
        ..Default::default()
    };
    frame
}

/// An Escape key press.
pub(super) fn escape() -> UiFrame {
    use cs_platform::input::{KeyCode, KeyEvent, KeyLocation, PhysicalKey};
    use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
    let mut frame = UiFrame::default();
    frame.input.keyboard.push(KeyboardEvent::Key(KeyEvent {
        physical: PhysicalKey::Code(KeyCode::Escape),
        logical: LogicalKey::Named(NamedKey::Escape),
        location: KeyLocation::Standard,
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    }));
    frame
}

pub(super) fn click(ui: &Ui<'_, '_>, window: &str, path: &str) -> UiFrame {
    UiFrame {
        events: vec![UiEvent::Click {
            node: ui.control(window, path).unwrap(),
        }],
        ..Default::default()
    }
}

/// The caption of a button: the text of every text below it, those under its state pictures too and none below a
/// nested button, which must all read the same, so no state shows another text.
pub(super) fn caption(ui: &Ui<'_, '_>, window: &str, path: &str) -> String {
    let id = ui.id(window).unwrap();
    let tree = &ui.windows.window(id).unwrap().tree;
    let button = ui.control(window, path).unwrap();
    let mut texts = Vec::new();
    let mut pending = tree.node(button).unwrap().children().to_vec();
    while let Some(child) = pending.pop() {
        let node = tree.node(child).unwrap();
        match node.kind {
            NodeKind::Text(_) => texts.push(ui.value(id, child).to_owned()),
            NodeKind::Button { .. } => {}
            _ => pending.extend(node.children().iter().copied()),
        }
    }
    assert!(!texts.is_empty(), "{window}/{path} has no caption");
    assert!(
        texts.iter().all(|text| *text == texts[0]),
        "{window}/{path} shows different captions by state: {texts:?}"
    );
    texts.swap_remove(0)
}

/// The paths of a caption and its shadow under each of the four state pictures of `button`, as packages lay out
/// their buttons.
pub(super) fn state_captions(button: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for role in 0..4 {
        let image = format!("{button}/img_state{role}");
        let texts = [format!("{image}/str_state"), format!("{image}/str_shadow")];
        paths.push(image);
        paths.extend(texts);
    }
    paths
}

struct Platform;

impl UiPlatform for Platform {
    fn set_ime_allowed(&mut self, _allowed: bool) {}
    fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _rect: cs_formats::layout::Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _text: &str) {}
    fn set_cursor_shape(&mut self, _shape: CursorShape) {}
}

/// Makes the group `path` of `window` as large as the window, so the pointer's walk reaches what it holds (UIS-021):
/// the fixture gives every control, a group too, its own 40 by 19 cell.
pub(super) fn open_group(ui: &mut Ui<'_, '_>, window: &str, path: &str) {
    let id = ui.id(window).unwrap();
    let tree = &ui.windows.window(id).unwrap().tree;
    let rect = tree.node(tree.root().unwrap()).unwrap().rect;
    ui.node_mut(window, path).unwrap().rect = rect;
}

/// Makes the buttons `paths` of `window` toggles, as a layout may author them (UIS-030).
pub(super) fn make_toggles(ui: &mut Ui<'_, '_>, window: &str, paths: &[String]) {
    for path in paths {
        let node = ui.node_mut(window, path).unwrap();
        let NodeKind::Button { mode, .. } = &mut node.kind else {
            panic!("{window}/{path} is not a button");
        };
        *mode = layout::ButtonMode::Toggle;
    }
}

/// The centre of a control as placed now, and a point of `window` on none of its controls (its bottom right corner).
pub(super) fn points(ui: &mut Ui<'_, '_>, window: &str, path: &str) -> ([f64; 2], [f64; 2]) {
    let [l, t, r, b] = ui.node_mut(window, path).unwrap().rect;
    let id = ui.id(window).unwrap();
    let tree = &ui.windows.window(id).unwrap().tree;
    let [_, _, right, bottom] = tree.node(tree.root().unwrap()).unwrap().rect;
    (
        [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0],
        [f64::from(right - 4), f64::from(bottom - 4)],
    )
}

/// UIS-030A (#234): of the toggles `paths` of `window`, exactly `chosen` is checked and drawn pressed; every other one
/// is cleared and drawn normal, the cursor being on none of them or on `chosen`.
pub(super) fn assert_one_down(ui: &mut Ui<'_, '_>, window: &str, paths: &[String], chosen: &str, step: &str) {
    for path in paths {
        let node = ui.node_mut(window, path).unwrap();
        let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
        let down = path == chosen;
        let visual = if down {
            ButtonVisual::Pressed
        } else {
            ButtonVisual::Normal
        };
        assert_eq!(
            (checked, node.button_visual),
            (down, visual),
            "{step}: {path} with {chosen} chosen"
        );
    }
}

/// A left press, then a release.
pub(super) const CLICK: [MouseButtonState; 2] = [
    MouseButtonState {
        press: true,
        held: true,
        release: false,
        double: false,
    },
    MouseButtonState {
        press: false,
        held: false,
        release: true,
        double: false,
    },
];

pub(super) fn label(ui: &Ui<'_, '_>, window: &str, path: &str) -> String {
    let id = ui.id(window).unwrap();
    ui.value(id, ui.control(window, path).unwrap()).to_owned()
}

#[test]
fn preview_builds_its_strip_and_writes_labels_through_a_button_and_image() {
    use super::item_extras::{PREVIEW, Preview, TABS};

    let mut fixture = Fixture::new(
        &[
            (
                "preview",
                &[
                    "btn_fixture",
                    "btn_fixture/img_label",
                    "btn_fixture/img_label/str_fixture",
                ],
            ),
            ("strip_fixture", &["btn_fixture", "btn_close"]),
        ],
        |source| {
            source.insert(
                "profile/ui/item_extras.toml",
                r#"
[ixc.preview]
tab_layout='ui/strip_fixture.cslayout'
subtab_label_controls=['img_label/str_label']
tabs=[{tab=0,kind='item',sub_tabs=[{sub_tab=0,label='test.subtab'}]}]
[ixc.windows.preview.ids]
btn_subtab_0='btn_fixture'
str_label='str_fixture'
[ixc.windows.preview_tabs.ids]
btn_tab_0='btn_fixture'
"#,
            );
        },
    );
    let mut authored = registry::read(
        b"
[preview]
layout='ui/preview.cslayout'
[preview_tabs]
layout='ui/stale_fixture.cslayout'
template=true
",
    )
    .unwrap();
    super::apply_window_layouts(&fixture.profile, &mut authored);
    let strip = &authored[TABS];
    assert_eq!(
        strip.layout.as_ref().and_then(|layout| layout.for_nation(1)),
        Some("ui/strip_fixture.cslayout")
    );
    assert!(!strip.template);
    fixture.strings("test", "'test.subtab'='Fixture label'");
    fixture.ui(0.0, |ui| {
        assert!(ui.id(TABS).is_some());
        assert!(!ui.visible(TABS));
        let mut preview = Preview::default();
        preview.open(ui, None);
        assert!(ui.visible(PREVIEW) && ui.visible(TABS));
        assert!(ui.control(TABS, "btn_tab_0").is_some());
        assert_eq!(
            label(ui, PREVIEW, "btn_subtab_0/img_label/str_label"),
            "Fixture label"
        );
        preview.close(ui);
        assert!(!ui.visible(PREVIEW) && !ui.visible(TABS));
    });
}

// HUD-002: an item-cell area and its count text share the ID "5". The cell binding finds the area and the count
// binding the text, each keeping its own node in the window's control map.
#[test]
fn hud_002_item_cell_area_and_count_text_sharing_an_id_resolve_by_required_kind() {
    use cs_profile::engine::ui_bindings::Kind as BindingKind;

    const ITEMS: &str = "char_seal_items";
    let mut fixture = Fixture::new(&[(ITEMS, &["5", "5"])], |source| {
        source.insert(
            "profile/ui/item_extras.toml",
            "[ixc.cells.char_seal_items]\ncopy=['5']\ncopy_counts=['5']\n",
        );
    });
    // The fixture makes both digit IDs texts: the first becomes the cell area.
    let window = fixture.bindings.id(&fixture.windows, ITEMS).unwrap();
    let tree = &mut fixture.windows.window_mut(window).unwrap().tree;
    let [area, text] = tree.node(tree.root().unwrap()).unwrap().children().to_vec()[..] else {
        panic!("two root children");
    };
    tree.node_mut(area).unwrap().kind = NodeKind::Area {
        area_kind: layout::AreaKind::Name("fixture".into()),
    };
    fixture
        .bindings
        .diagnose(&fixture.windows, &fixture.profile, &fixture.tables, |_, _, _| {});
    assert_eq!(
        fixture.bindings.control_as(ITEMS, "5", BindingKind::Area),
        Some(area)
    );
    assert_eq!(
        fixture.bindings.control_as(ITEMS, "5", BindingKind::Text),
        Some(text)
    );
    assert_eq!(fixture.bindings.control_as(ITEMS, "5", BindingKind::Button), None);
    fixture.ui(0.0, |ui| {
        assert_eq!(ui.control_as(ITEMS, "5", BindingKind::Area), Some(area));
        ui.set_text(ITEMS, "5", "3".into());
        let tree = &ui.windows.window(window).unwrap().tree;
        assert_eq!(tree.node(text).unwrap().text.as_deref(), Some("3"));
        assert_eq!(tree.node(area).unwrap().text, None);
    });
}

#[test]
fn seal_uses_a_root_child_mapping_and_merchant_empty_ids_are_unused() {
    let mut fixture = Fixture::new(
        &[
            (
                "char_seal",
                &[
                    "base_fixture",
                    "base_fixture/str_fixture",
                    "base_pin",
                    "base_pin/edit_fixture",
                ],
            ),
            ("mall", &[]),
            ("stall_buy", &[]),
        ],
        |source| {
            source.insert(cs_profile::MANIFEST_ID, "name='ui-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['boards','boards_ui','item_extras','item_extras_ui','stalls_ui']");
            source.insert(
                "profile/ui/item_extras.toml",
                r#"
[ixc.windows.char_seal.ids]
base_start='base_fixture'
text_intro='base_fixture/str_fixture'
base_code='base_pin'
edit_code='base_pin/edit_fixture'
"#,
            );
            source.insert(
                "profile/ui/stalls.toml",
                r#"
[mch.windows.mall.ids]
btn_close=''
[mch.windows.stall_buy.ids]
btn_ok=''
"#,
            );
        },
    );
    fixture.ui(0.0, |ui| {
        assert!(ui.control("char_seal", "base_start/text_intro").is_some());
        assert!(ui.control("char_seal", "base_code/edit_code").is_some());
    });
    let mut missing = Vec::new();
    fixture.bindings.diagnose(
        &fixture.windows,
        &fixture.profile,
        &fixture.tables,
        |name, _, path| {
            missing.push((name.to_owned(), path.to_owned()));
        },
    );
    assert!(!missing.iter().any(|(name, path)| matches!(
        (name.as_str(), path.as_str()),
        ("mall", "btn_close") | ("stall_buy", "btn_ok")
    )));
}

#[test]
fn t_ixc_01_ixc_002_missing_windows_answer_form_choice_and_fortune_and_ignore_the_other_openings() {
    use super::{
        form_choice::FormChoice, fortune::Fortune, item_extras::Preview, merchant_ui::Effect, seal::Seal,
        showcase::Showcase,
    };
    use crate::session::{
        m13::{ClientMessage as Request, FeatureWindow, FormChoiceCloseReason, FortuneCloseReason},
        messages::ServerMessage,
    };

    // No item-extras window exists in this layout set.
    let mut fixture = Fixture::new(&[], |_| {});
    fixture.ui(0.0, |ui| {
        let mut form = FormChoice::default();
        let mut fortune = Fortune::default();
        let mut seal = Seal::default();
        let mut preview = Preview::default();
        // FormChoiceOpen for a missing window is answered FormChoiceClose { closed }.
        form.observe(
            ui,
            &ServerMessage::FormChoiceOpen {
                token: 22,
                list: 1,
                skill: 2,
                rows: vec![3],
            },
        );
        assert!(matches!(
            ui.effects.as_slice(),
            [Effect::Send(Request::FormChoiceClose {
                token: 22,
                reason: FormChoiceCloseReason::Closed
            })]
        ));
        ui.effects.clear();
        // FortuneOpen for a missing window is answered FortuneClose { closed }.
        fortune.observe(
            ui,
            &ServerMessage::FortuneOpen {
                npc: None,
                token: 23,
                cards: 4,
            },
        );
        assert!(matches!(
            ui.effects.as_slice(),
            [Effect::Send(Request::FortuneClose {
                token: 23,
                reason: FortuneCloseReason::Closed
            })]
        ));
        ui.effects.clear();
        // FeatureOpen (seal and preview), SealInfo and the `char_seal` menu choice are ignored.
        for window in [FeatureWindow::CharSeal, FeatureWindow::Preview] {
            let open = ServerMessage::FeatureOpen {
                window,
                npc: None,
                arg: 0,
            };
            seal.observe(ui, &open);
            if window == FeatureWindow::Preview {
                preview.open(ui, Some(0));
            }
        }
        seal.observe(
            ui,
            &ServerMessage::SealInfo {
                serial: 40,
                character: crate::front::messages::CharacterSummary {
                    id: 1,
                    name: "Candidate".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                },
                stats: vec![],
                free_stat_points: 0,
                free_skill_points: 0,
                pages: vec![],
                money: 0,
                places: vec![],
            },
        );
        seal.open(ui);
        let mut showcase = Showcase::default();
        assert!(showcase.observe(
            ui,
            &ServerMessage::ItemShowcase {
                item: 18,
                durability: None,
                delay: 0.0,
                text: None,
            },
        ));
        showcase.reconcile(ui);
        // Nothing is sent or asked (closing the seal only dismisses its own, absent, question).
        assert!(
            ui.effects
                .iter()
                .all(|effect| matches!(effect, Effect::Dismiss(_)))
        );
        for name in [
            "form_choice",
            "char_seal",
            "char_seal_items",
            "char_seal_info",
            "preview",
            "showcase",
            "fortune",
        ] {
            assert!(ui.id(name).is_none() && !ui.visible(name), "{name}");
        }
    });
}
