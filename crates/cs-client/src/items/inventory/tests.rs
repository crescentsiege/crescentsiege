#![allow(clippy::unwrap_used)]

//! IWN-021 (Q-1557): the extra panel grows the inventory's region; nothing on screen moves.

use std::{collections::BTreeMap, time::Duration};

use cs_formats::{
    layout::{self, registry},
    strings::Catalog,
};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{
        engine_tables,
        items_ui::{Options, Rows, layouts::Layouts},
        profile_schema,
    },
};
use cs_ui::{
    CursorShape, ImePurpose, UiPlatform, UiRuntime,
    input::{InputSampler, MouseButtonState, UiInput},
    placement::UiScale,
};

use super::*;

const ASSET: &str = "ui/inventory-fixture.cslayout";
/// The window's layout rectangle, which is also its drag area.
const REGION: Rect = [300, 100, 500, 400];

/// A synthetic inventory whose extra panel (given in screen pixels) lies left of the window's region, or
/// inside it. Child rectangles are written relative to their parent.
fn layout_text(panel: Rect, extra: &str) -> String {
    let [x, y, _, _] = REGION;
    let [l, t, r, b] = panel;
    let panel = [l - x, t - y, r - x, b - y];
    let cos = [10, 10, 50.min(r - l), 50.min(b - t)];
    format!(
        r"format=1
design_size=[800,600]
[root]
kind='window'
rect={REGION:?}
drag={REGION:?}
[[root.children]]
id='bag0'
kind='static'
rect=[10,50,50,90]
[[root.children]]
id='btn_open_cos'
kind='button'
rect=[170,5,190,25]
[[root.children]]
id='btn_close_cos'
kind='button'
rect=[170,5,190,25]
[[root.children]]
id='base_cos'
kind='window'
rect={panel:?}
[[root.children.children]]
id='cos0'
kind='static'
rect={cos:?}
{extra}"
    )
}

/// Two bag buttons, authored as toggles, and one grid cell in the extra panel that they switch (IWN-021).
const BAG_LAYOUT: &str = r"[[root.children.children]]
id='btn_bag1'
kind='button'
mode='toggle'
rect=[60,10,80,25]
[[root.children.children]]
id='btn_bag2'
kind='button'
mode='toggle'
rect=[85,10,105,25]
[[root.children.children]]
id='grid0'
kind='area'
area_kind='bag_grid'
rect=[60,30,100,70]
";
const BAG_PROFILE: &str = r"[iwn]
area_kinds = [{kind='bag_grid', role='inv', area='bag_a', window='inventory'}]
[iwn.inventory]
bag_buttons = [{control='btn_bag1', area='bag_a'}, {control='btn_bag2', area='bag_b'}]
";

struct Platform;

impl UiPlatform for Platform {
    fn set_ime_allowed(&mut self, _allowed: bool) {}
    fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _rect: Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _text: &str) {}
    fn set_cursor_shape(&mut self, _shape: CursorShape) {}
}

struct Fixture {
    profile: Profile,
    /// The item tables' profile, when the fixture has item tables (IWN-021, IWN-022).
    item_profile: Option<cs_profile::engine::items::ItemProfile>,
    rows: Rows,
    catalog: Catalog,
    tables: BTreeMap<String, cs_formats::table::Table>,
    player: core::Player,
    ui: UiRuntime,
    windows: Windows,
    inventory: Inventory,
    core: Core,
    id: WindowId,
}

/// Where everything in the window is: its region, its root drag area and each control's rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shape {
    region: Rect,
    drag: Option<Rect>,
    controls: Vec<(String, Rect)>,
}

impl Shape {
    fn moved(&self, [x, y]: [i32; 2]) -> Self {
        let shift = |[l, t, r, b]: Rect| [l + x, t + y, r + x, b + y];
        Self {
            region: shift(self.region),
            drag: self.drag.map(shift),
            controls: self
                .controls
                .iter()
                .map(|(id, rect)| (id.clone(), shift(*rect)))
                .collect(),
        }
    }

    fn control(&self, id: &str) -> Rect {
        self.controls.iter().find(|(control, _)| control == id).unwrap().1
    }
}

impl Fixture {
    fn new(panel: Rect, registry_extra: &str) -> Self {
        Self::with_profile(panel, registry_extra, "[iwn]\n")
    }

    /// The fixture with `items` as `profile/ui/items.toml`.
    fn with_profile(panel: Rect, registry_extra: &str, items: &str) -> Self {
        Self::build(panel, registry_extra, items, "")
    }

    /// The fixture with two bag buttons and a grid cell they switch (IWN-021).
    fn with_bags() -> Self {
        Self::build([150, 140, 290, 300], "", BAG_PROFILE, BAG_LAYOUT)
    }

    fn build(panel: Rect, registry_extra: &str, items: &str, layout_extra: &str) -> Self {
        let schema = profile_schema().unwrap();
        let definitions = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='inventory-fixture'\nversion='1.0.0'\nprofile_api='3.0'")
            .with("profile/ui/items.toml", items)
            .with(
                "strings/en/items.toml",
                "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\nitems.bag_confirm = 'Equip this bag?'\n[items.count]\nquantity = 'Quantity'",
            );
        let profile = Profile::load(&source, &schema, &definitions).unwrap();
        let registry = registry::read(
            format!("[inventory]\nplace='file'\nlayout={ASSET:?}\n{registry_extra}").as_bytes(),
        )
        .unwrap();
        let mut manager = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
        let layout = layout::read(layout_text(panel, layout_extra).as_bytes()).unwrap();
        manager.insert_layout(
            ASSET.into(),
            layout::read(layout::write(&layout).unwrap().as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.register(&mut manager, Layouts::new(&profile, |_| None), 1, &registry);
        let id = windows.id(NAME).unwrap();
        assert!(manager.show(id, true));
        let mut fixture = Self {
            rows: Rows::from_profile(&profile),
            profile,
            item_profile: None,
            catalog: Catalog::new("en").unwrap(),
            tables: BTreeMap::new(),
            player: core::Player {
                hp: 1,
                ..Default::default()
            },
            ui: UiRuntime::new(manager, InputSampler::new(Duration::from_millis(500), 5)),
            windows,
            inventory: Inventory::default(),
            core: Core::default(),
            id,
        };
        fixture.frame(None);
        fixture
    }

    /// One client frame of the inventory: before input, an optional click on a control, then refresh.
    fn frame(&mut self, click: Option<&str>) {
        let options = Options::from_profile(&self.profile);
        let data = Data {
            profile: &self.profile,
            item_profile: self.item_profile.as_ref(),
            tables: &self.tables,
            catalog: &self.catalog,
            language: "en",
            player: &self.player,
            rows: &self.rows,
            options: &options,
        };
        let ui = &mut self.ui.windows;
        self.inventory
            .before_input(&mut self.core, ui, &self.windows, &data);
        let events = click
            .map(|role| UiEvent::Click {
                node: self.windows.control(ui, NAME, role).unwrap(),
            })
            .into_iter()
            .collect();
        let frame = UiFrame {
            events,
            ..UiFrame::default()
        };
        let merchants = Merchants::new(&self.profile);
        let input = Input {
            frame: &frame,
            target: None,
            merchants: &merchants,
        };
        self.inventory
            .input(&mut self.core, ui, &self.windows, &data, input);
        self.inventory.refresh(&self.core, ui, &self.windows, &data);
    }

    /// The `window:inventory` action (IWN-020).
    fn toggle(&mut self) {
        let options = Options::from_profile(&self.profile);
        let data = Data {
            profile: &self.profile,
            item_profile: self.item_profile.as_ref(),
            tables: &self.tables,
            catalog: &self.catalog,
            language: "en",
            player: &self.player,
            rows: &self.rows,
            options: &options,
        };
        let effects = self
            .inventory
            .toggle(&mut self.core, &mut self.ui.windows, &self.windows, &data, true);
        assert!(effects.is_empty());
    }

    fn shown(&self, id: WindowId) -> bool {
        self.ui.windows.window(id).unwrap().visible()
    }

    fn open(&mut self) {
        self.frame(Some("btn_open_cos"));
        assert!(self.visible("base_cos"), "btn_open_cos shows the panel");
    }

    fn close(&mut self) {
        self.frame(Some("btn_close_cos"));
        assert!(!self.visible("base_cos"), "btn_close_cos hides the panel");
    }

    fn visible(&self, role: &str) -> bool {
        let ui = &self.ui.windows;
        let node = self.windows.control(ui, NAME, role).unwrap();
        ui.window(self.id).unwrap().tree.is_visible(node)
    }

    /// Whether a button, not held, draws down: it is checked or keeps the pressed look (UIS-030).
    fn checked(&self, role: &str) -> bool {
        let ui = &self.ui.windows;
        let node = self
            .windows
            .control(ui, NAME, role)
            .or_else(|| ui.window(self.id)?.tree.find([role]))
            .unwrap();
        let node = ui.window(self.id).unwrap().tree.node(node).unwrap();
        match &node.control {
            cs_ui::controls::ControlState::Button(button) => {
                button.checked() || node.button_visual == cs_ui::tree::ButtonVisual::Pressed
            }
            other => panic!("{role} is not a button: {other:?}"),
        }
    }

    /// Presses and releases the left button on a control through the UI's control walk (UIS-030) and
    /// returns the events.
    fn press(&mut self, role: &str) -> Vec<UiEvent> {
        let [l, t, r, b] = self.shape().control(role);
        let point = CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        };
        let text = cs_ui::text::TextEngine::new(Default::default(), |_| None).unwrap();
        let mut controls = cs_ui::controls::Controls::new(text, Default::default());
        let press = MouseButtonState {
            press: true,
            held: true,
            ..MouseButtonState::default()
        };
        let release = MouseButtonState {
            release: true,
            ..MouseButtonState::default()
        };
        let mut events = Vec::new();
        for left in [press, release] {
            let input = UiInput {
                cursor: Some(point),
                left,
                ..UiInput::default()
            };
            events.extend(
                self.ui
                    .frame_sampled(input, Duration::ZERO, &mut Platform, &mut controls)
                    .events,
            );
        }
        events
    }

    /// The pair (bag 1 down, bag 2 down).
    fn bags(&self) -> (bool, bool) {
        (self.checked("btn_bag1"), self.checked("btn_bag2"))
    }

    /// The area the extra panel's grid cell shows.
    fn grid_area(&self) -> Option<String> {
        let bindings = self.windows.bindings(NAME).unwrap();
        let cell = bindings.cells.iter().find(|cell| cell.area == "bag_a").unwrap();
        self.inventory
            .cell_area(&self.ui.windows, &self.windows, cell)
            .map(str::to_owned)
    }

    fn shape(&self) -> Shape {
        let window = self.ui.windows.window(self.id).unwrap();
        let tree = &window.tree;
        let root = tree.node(tree.root().unwrap()).unwrap();
        let mut controls = Vec::new();
        let mut stack = root.children().to_vec();
        while let Some(node) = stack.pop() {
            let node = tree.node(node).unwrap();
            controls.push((node.control_id.clone(), node.rect));
            stack.extend_from_slice(node.children());
        }
        controls.sort();
        assert_eq!(root.rect, window.rect(), "the root follows the window's region");
        Shape {
            region: window.rect(),
            drag: root.drag,
            controls,
        }
    }

    /// One sampled mouse frame through the UI's window walk (UIS-020, UIS-021); true when a window used it.
    fn mouse(&mut self, [x, y]: [i32; 2], left: MouseButtonState) -> bool {
        let input = UiInput {
            cursor: Some(CursorPosition {
                x: f64::from(x),
                y: f64::from(y),
            }),
            left,
            ..UiInput::default()
        };
        self.ui
            .frame_sampled(input, Duration::ZERO, &mut Platform, &mut ())
            .mouse_used
    }

    /// Presses at `from`, drags by `delta` and releases; true when the window took the press.
    fn drag(&mut self, from: [i32; 2], [dx, dy]: [i32; 2]) -> bool {
        let used = self.mouse(
            from,
            MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
        );
        let to = [from[0] + dx, from[1] + dy];
        self.mouse(
            to,
            MouseButtonState {
                held: true,
                ..MouseButtonState::default()
            },
        );
        self.mouse(
            to,
            MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
        );
        used
    }

    /// The window that the item windows' own hit test (cells, drops) finds at a point.
    fn item_window_at(&self, [x, y]: [i32; 2]) -> Option<WindowId> {
        let point = CursorPosition {
            x: f64::from(x),
            y: f64::from(y),
        };
        core::window_at(&self.ui.windows, point, |_| true)
    }
}

/// A point inside the panel's live rectangle, away from its controls.
fn panel_point(shape: &Shape) -> [i32; 2] {
    let [l, _, _, b] = shape.control("base_cos");
    [l + 5, b - 5]
}

// Opening the panel moves neither the window nor any control: only the region and the drag area grow
// left, exactly to the panel's left edge.
#[test]
fn t_iwn_021_opening_the_extra_panel_moves_nothing() {
    let mut fixture = Fixture::new([150, 140, 290, 300], "");
    let closed = fixture.shape();
    assert_eq!(closed.region, REGION);
    assert!(!fixture.visible("base_cos"));

    fixture.open();
    let open = fixture.shape();
    assert_eq!(
        open.controls, closed.controls,
        "every control, the panel's included, stays where the layout put it"
    );
    assert_eq!(
        open.region,
        [150, 100, 500, 400],
        "the region grows left to the panel"
    );
    assert_eq!(
        open.drag,
        Some([150, 100, 500, 400]),
        "the drag area grows with it"
    );
    assert!(fixture.visible("btn_close_cos") && !fixture.visible("btn_open_cos"));
}

// While the panel is open, the pointer on it reaches the window: the item hit test finds the window, the
// UI's window walk uses the press, and a press there drags the whole window. Closing after the drag takes
// off the same growth at the new place.
#[test]
fn t_iwn_021_open_panel_area_hits_and_drags_the_window() {
    let mut fixture = Fixture::new([150, 140, 290, 300], "");
    let closed = fixture.shape();
    let outside = panel_point(&closed);
    assert_eq!(
        fixture.item_window_at(outside),
        None,
        "closed: the panel area is outside the region"
    );
    assert!(!fixture.mouse(outside, MouseButtonState::default()));

    fixture.open();
    let open = fixture.shape();
    let point = panel_point(&open);
    assert_eq!(point, outside, "the panel did not move");
    assert_eq!(
        fixture.item_window_at(point),
        Some(fixture.id),
        "the panel area hits the window"
    );
    assert!(
        fixture.mouse(point, MouseButtonState::default()),
        "the window uses the mouse there"
    );

    assert!(
        fixture.drag(point, [12, 7]),
        "a press on the panel area is the window's"
    );
    assert_eq!(fixture.ui.windows.dragged_window(), None);
    assert_eq!(
        fixture.shape(),
        open.moved([12, 7]),
        "the press dragged the whole window"
    );
    assert!(fixture.visible("base_cos"));

    fixture.close();
    assert_eq!(
        fixture.shape(),
        closed.moved([12, 7]),
        "closing restores the region at the new place"
    );
}

// Close restores the region, the drag area and every position exactly; repeated open and close cycles
// do not drift. Hiding the window with the panel open also gives the region back.
#[test]
fn t_iwn_021_close_restores_the_region_without_drift() {
    let mut fixture = Fixture::new([150, 140, 290, 300], "");
    let closed = fixture.shape();
    fixture.open();
    let open = fixture.shape();
    let grown = [150, 100, 500, 400];
    assert_eq!(
        open,
        Shape {
            region: grown,
            drag: Some(grown),
            controls: closed.controls.clone(),
        }
    );
    for _ in 0..3 {
        fixture.close();
        assert_eq!(fixture.shape(), closed);
        fixture.frame(None);
        assert_eq!(fixture.shape(), closed, "a later frame keeps the closed region");
        fixture.open();
        assert_eq!(fixture.shape(), open);
        fixture.frame(None);
        assert_eq!(fixture.shape(), open, "a later frame keeps the open region");
    }

    fixture.ui.windows.hide(fixture.id);
    fixture.frame(None);
    assert_eq!(
        fixture.shape(),
        closed,
        "hiding the window closes the panel and its region"
    );
    assert!(fixture.ui.windows.show(fixture.id, true));
    fixture.frame(None);
    assert!(
        !fixture.visible("base_cos"),
        "opening the window resets the panel to closed"
    );
    assert_eq!(fixture.shape(), closed);
}

// A panel already inside the region changes neither the region nor the drag area.
#[test]
fn t_iwn_021_panel_inside_the_region_leaves_it_alone() {
    let mut fixture = Fixture::new([320, 200, 460, 360], "");
    let closed = fixture.shape();
    for _ in 0..2 {
        fixture.open();
        assert_eq!(fixture.shape(), closed);
        fixture.close();
        assert_eq!(fixture.shape(), closed);
    }
}

// A viewport change while the panel is open places the window from its saved position, not from the
// grown region, and the region grows again afterwards (UIS-025, UIS-026).
#[test]
fn t_iwn_021_resize_with_the_panel_open_keeps_the_saved_position() {
    let mut fixture = Fixture::new([150, 140, 290, 300], "save_position=true");
    let ui = &mut fixture.ui.windows;
    assert!(ui.restore_fields(
        fixture.id,
        cs_ui::windows::SavedWindowFields {
            x: Some(320),
            y: Some(110),
            ..Default::default()
        },
    ));
    let closed = fixture.shape();
    fixture.open();
    let open = fixture.shape();
    assert_eq!(fixture.inventory.region_growth(), 150);

    fixture
        .inventory
        .before_resize(&mut fixture.ui.windows, &fixture.windows);
    fixture.ui.resize([1024, 768], UiScale::default());
    fixture.windows.rebind(&fixture.ui.windows);
    fixture.inventory.resized();
    assert_eq!(
        fixture.shape(),
        closed,
        "the window was placed again at its saved position"
    );
    fixture.frame(None);
    assert_eq!(fixture.shape(), open, "the open panel grows the new region again");
    fixture.close();
    assert_eq!(fixture.shape(), closed);
}

// IWN-020 (Q-1583): with `skills` visible, `window:inventory` shows the inventory and hides the windows
// listed in `iwn.inventory.closes`.
#[test]
fn t_iwn_020_opening_the_inventory_hides_its_closes_windows() {
    let mut fixture = Fixture::with_profile(
        [150, 140, 290, 300],
        &format!("\n[skills]\nplace='file'\nlayout={ASSET:?}\n"),
        "[iwn.inventory]\ncloses = ['skills']\n",
    );
    assert_eq!(
        Options::from_profile(&fixture.profile).inventory_closes,
        ["skills"]
    );
    let skills = fixture.ui.windows.create("skills", 1).unwrap();
    fixture.ui.windows.hide(fixture.id);
    assert!(fixture.ui.windows.show(skills, true));
    fixture.frame(None);
    assert!(!fixture.shown(fixture.id) && fixture.shown(skills));

    fixture.toggle();
    assert!(fixture.shown(fixture.id), "window:inventory shows the inventory");
    assert!(!fixture.shown(skills), "and hides skills");

    // Closing the inventory leaves skills hidden; the default list hides nothing.
    fixture.toggle();
    assert!(!fixture.shown(fixture.id) && !fixture.shown(skills));
    let mut plain = Fixture::new(
        [150, 140, 290, 300],
        &format!("\n[skills]\nplace='file'\nlayout={ASSET:?}\n"),
    );
    let skills = plain.ui.windows.create("skills", 1).unwrap();
    plain.ui.windows.hide(plain.id);
    assert!(plain.ui.windows.show(skills, true));
    plain.toggle();
    assert!(plain.shown(plain.id) && plain.shown(skills));
}

// IWN-057, IWN-064, ISV-140 (Q-1965): the repair tooltip's price and the price `Repair` sends are the shared
// `repair_price` rule's with the window's percent; without a scripted rule, ISV-140's default.
#[test]
fn iwn_064_isv_140_repair_quotes_the_shared_repair_price() {
    use crate::items::prices::tests::{BAG, Fixture, ITEM, RULES, inst};

    for (script, expected) in [(Some(RULES), 300), (None, 90)] {
        let fixture = Fixture::new(script);
        let options = Options::from_profile(fixture.profile.profile());
        let data = fixture.data(&options);
        let price = repair_price(&data, &fixture.copy, (BAG, 0), &inst(19, ITEM, 2, 40), 50);
        assert_eq!(price, Some(expected), "scripted {}", script.is_some());
    }
}

// IWN-064 (Q-2025): a press on an item whose repair price is 0 or below (a durability at or above the maximum) does
// nothing: no `Repair`, no line. A positive price above the money prints `items.repair.no_money`; otherwise
// `Repair` carries the price.
#[test]
fn iwn_064_q2025_repair_does_nothing_for_a_price_of_zero_or_below() {
    use crate::items::prices::tests::{BAG, Fixture, ITEM, inst};

    let fixture = Fixture::new(None);
    let options = Options::from_profile(fixture.profile.profile());
    let data = fixture.data(&options);
    // ⌈600 × (100 − 133) ÷ 100 × 50 ÷ 100 ÷ 2⌉ = −49.
    let price = repair_price(&data, &fixture.copy, (BAG, 0), &inst(19, ITEM, 2, 133), 50).unwrap();
    assert_eq!(price, -49);
    assert_eq!(repair_press(price, 5_000), RepairPress::Nothing);
    assert_eq!(repair_press(0, 5_000), RepairPress::Nothing);
    assert_eq!(repair_press(i64::MIN, 0), RepairPress::Nothing);
    assert_eq!(repair_press(90, 5_000), RepairPress::Send(90));
    assert_eq!(repair_press(90, 90), RepairPress::Send(90));
    assert_eq!(repair_press(91, 90), RepairPress::NoMoney);
}

// IWN-021 (51m §2.3): the bag buttons are a radio group. Opening the inventory selects the first bag, and its
// button shows down from the first frame of the open panel; the others show up.
#[test]
fn t_iwn_021_opening_shows_the_first_bag_down() {
    let mut fixture = Fixture::with_bags();
    fixture.open();
    assert_eq!(fixture.bags(), (true, false), "bag 1 is down, bag 2 up");
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_a"));
    fixture.frame(None);
    assert_eq!(fixture.bags(), (true, false), "a later frame keeps them");
}

// A click on another bag moves the down state to it and the grid shows its area; a click on the selected
// bag keeps it down.
#[test]
fn t_iwn_021_bag_click_moves_the_down_state() {
    let mut fixture = Fixture::with_bags();
    fixture.open();
    fixture.frame(Some("btn_bag2"));
    assert_eq!(fixture.bags(), (false, true), "bag 2 is down, bag 1 up");
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_b"));
    for _ in 0..2 {
        fixture.frame(Some("btn_bag2"));
        assert_eq!(fixture.bags(), (false, true), "the selected bag stays down");
        assert_eq!(fixture.grid_area().as_deref(), Some("bag_b"));
    }
    fixture.frame(Some("btn_bag1"));
    assert_eq!(fixture.bags(), (true, false));
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_a"));
}

// A real press and release on the selected bag through the UI's button walk (UIS-030) does not flip it up,
// though the layout authors it as a toggle.
#[test]
fn t_iwn_021_pressing_the_selected_bag_keeps_it_down() {
    let mut fixture = Fixture::with_bags();
    fixture.open();
    assert_eq!(fixture.bags(), (true, false));
    let bag1 = fixture
        .windows
        .control(&fixture.ui.windows, NAME, "btn_bag1")
        .unwrap();
    let events = fixture.press("btn_bag1");
    assert!(
        events.contains(&UiEvent::Click { node: bag1 }),
        "the release clicks bag 1: {events:?}"
    );
    assert!(fixture.checked("btn_bag1"), "the release leaves bag 1 down");
    fixture.frame(Some("btn_bag1"));
    assert_eq!(fixture.bags(), (true, false));

    // Pressing the other bag moves the down look: bag 1 keeps no pressed look from the earlier press.
    let bag2 = fixture
        .windows
        .control(&fixture.ui.windows, NAME, "btn_bag2")
        .unwrap();
    assert!(fixture.press("btn_bag2").contains(&UiEvent::Click { node: bag2 }));
    fixture.frame(Some("btn_bag2"));
    assert_eq!(fixture.bags(), (false, true), "bag 2 is down, bag 1 up");
}

// Closing and opening the inventory again selects the first bag again (IWN-020's reset on opening).
#[test]
fn t_iwn_021_reopening_the_inventory_shows_the_first_bag_down() {
    let mut fixture = Fixture::with_bags();
    fixture.open();
    fixture.frame(Some("btn_bag2"));
    assert_eq!(fixture.bags(), (false, true));
    fixture.ui.windows.hide(fixture.id);
    fixture.frame(None);
    assert!(fixture.ui.windows.show(fixture.id, true));
    fixture.frame(None);
    fixture.open();
    assert_eq!(fixture.bags(), (true, false), "bag 1 is down again");
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_a"));
}

// IWN-021 (51m §2.3): opening the panel again while the window stays open selects the first bag again, and the
// grid shows its area.
#[test]
fn t_iwn_021_reopening_the_panel_shows_the_first_bag_down() {
    let mut fixture = Fixture::with_bags();
    fixture.open();
    fixture.frame(Some("btn_bag2"));
    assert_eq!(fixture.bags(), (false, true));
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_b"));
    fixture.close();
    assert!(fixture.shown(fixture.id), "the window stays open");
    fixture.open();
    assert_eq!(fixture.bags(), (true, false), "bag 1 is down again");
    assert_eq!(fixture.grid_area().as_deref(), Some("bag_a"));
}

// Opening the panel changes the bag only when another one was selected; only then does a hand taken from
// this window go back, as on a bag button's switch.
#[test]
fn t_iwn_021_opening_the_panel_returns_a_hand_only_on_a_change_of_bag() {
    let mut fixture = Fixture::with_bags();
    let node = fixture
        .windows
        .control(&fixture.ui.windows, NAME, "btn_bag1")
        .unwrap();
    let hand = Hand {
        cell: Cell {
            window: fixture.id,
            node,
            count: None,
            role: CellRole::Inv,
            source: Source::Place((4, 0)),
        },
        item: ItemInst {
            serial: 7,
            item: 1,
            count: 1,
            durability: 1,
            state: 0,
            expires: None,
            props: vec![],
        },
        size: [40, 40],
    };

    fixture.core.hand = Some(hand.clone());
    fixture.open();
    assert!(
        fixture.core.hand.is_some(),
        "bag 1 was already selected: the hand stays"
    );

    fixture.frame(Some("btn_bag2"));
    fixture.close();
    fixture.core.hand = Some(hand);
    fixture.open();
    assert_eq!(fixture.bags(), (true, false));
    assert!(
        fixture.core.hand.is_none(),
        "the switch to bag 1 returns the hand"
    );
}

// IWN-026 (Q-2076): the destroy panel parks the dropped icon on `area_samma` and draws above the window's other
// controls and icons; `base_bag` draws above it (IWN-022).

/// A bag cell with its count string, the destroy area with its panel, then a coin button and `base_bag`, both
/// listed after the destroy area. Rectangles are relative to the parent.
const DESTROY_LAYOUT: &str = r"[[root.children]]
id='cell0'
kind='area'
area_kind='bag_cells'
rect=[10,100,50,140]
[[root.children]]
id='cnt0'
kind='text'
font={role='ui',size=10}
rect=[10,125,50,140]
[[root.children]]
id='area_samma'
kind='area'
area_kind='destroy'
rect=[140,100,183,143]
[[root.children.children]]
id='img_Destroy_top'
kind='image'
texture='ui/destroy_back.ktx2'
rect=[-100,40,40,100]
[[root.children.children]]
id='btn_Destroy_ok'
kind='button'
rect=[-90,80,-60,95]
[[root.children.children]]
id='btn_Destroy_cancel'
kind='button'
rect=[-50,80,-20,95]
[[root.children]]
id='btn_gold'
kind='button'
rect=[60,150,90,180]
[[root.children.children]]
kind='image'
texture='ui/coin.ktx2'
rect=[0,0,30,30]
[[root.children]]
id='base_bag'
kind='window'
rect=[20,140,170,200]
[[root.children.children]]
kind='image'
texture='ui/bag_back.ktx2'
rect=[0,0,150,60]
";
const DESTROY_PROFILE: &str = r"[iwn]
area_kinds = [{kind='bag_cells', role='inv', area='bag', window='inventory'}]
count_rules = [{when='', show='count'}]
";
const ICON: &str = "icons/item.ktx2";
/// The bag place cell0 shows.
const PLACE: Place = (1, 0);

/// A press of a named key.
fn key(named: NamedKey) -> KeyboardEvent {
    KeyboardEvent::Key(cs_ui::input::KeyEvent {
        physical: cs_ui::input::PhysicalKey::Unidentified(None),
        logical: LogicalKey::Named(named),
        location: cs_platform::input::KeyLocation::Standard,
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    })
}

fn stack() -> ItemInst {
    ItemInst {
        serial: 7,
        item: 100,
        count: 5,
        durability: 0,
        state: 0,
        expires: None,
        props: Vec::new(),
    }
}

impl Fixture {
    /// An inventory holding a stack of five in cell0, with the destroy panel and the controls listed after it.
    fn destroying() -> Self {
        Self::destroying_with(DESTROY_LAYOUT)
    }

    /// As [Self::destroying], with `layout` as the window's controls.
    fn destroying_with(layout: &str) -> Self {
        let mut fixture = Self::build([150, 140, 290, 300], "", DESTROY_PROFILE, layout);
        fixture.core.copy.areas.insert(PLACE.0, 4);
        fixture.core.copy.slots.insert(PLACE, stack());
        fixture.frame(None);
        fixture
    }

    /// Runs `f` with the fixture's item data; any item without its own icon draws [ICON].
    fn with_data<T>(&mut self, f: impl FnOnce(&mut Self, &Data<'_>) -> T) -> T {
        let profile = self.profile.clone();
        let rows = Rows::from_profile(&profile);
        let tables = std::mem::take(&mut self.tables);
        let item_profile = self.item_profile.take();
        let catalog = std::mem::replace(&mut self.catalog, Catalog::new("en").unwrap());
        let player = std::mem::take(&mut self.player);
        let mut options = Options::from_profile(&profile);
        options.icon_missing = Some(ICON);
        let data = Data {
            profile: &profile,
            item_profile: item_profile.as_ref(),
            tables: &tables,
            catalog: &catalog,
            language: "en",
            player: &player,
            rows: &rows,
            options: &options,
        };
        let result = f(self, &data);
        self.tables = tables;
        self.item_profile = item_profile;
        self.catalog = catalog;
        self.player = player;
        result
    }

    /// One client frame with the mouse at `point` and the left button in `left`, or a click on `click`; returns
    /// the inventory's effects.
    fn step(&mut self, pointer: Option<([i32; 2], MouseButtonState)>, click: Option<&str>) -> Vec<Effect> {
        let events = click
            .map(|role| UiEvent::Click {
                node: self.windows.control(&self.ui.windows, NAME, role).unwrap(),
            })
            .into_iter()
            .collect();
        self.step_with(pointer, events)
    }

    /// As [Self::step], with the UI's events of the frame given.
    fn step_with(
        &mut self,
        pointer: Option<([i32; 2], MouseButtonState)>,
        events: Vec<UiEvent>,
    ) -> Vec<Effect> {
        self.with_data(|fixture, data| {
            let ui = &mut fixture.ui.windows;
            let mut effects = fixture
                .inventory
                .before_input(&mut fixture.core, ui, &fixture.windows, data);
            let frame = UiFrame {
                events,
                input: UiInput {
                    cursor: pointer.map(|([x, y], _)| CursorPosition {
                        x: f64::from(x),
                        y: f64::from(y),
                    }),
                    left: pointer.map(|(_, left)| left).unwrap_or_default(),
                    ..UiInput::default()
                },
                ..UiFrame::default()
            };
            let merchants = Merchants::new(&fixture.profile);
            let input = Input {
                frame: &frame,
                target: None,
                merchants: &merchants,
            };
            effects.extend(
                fixture
                    .inventory
                    .input(&mut fixture.core, ui, &fixture.windows, data, input),
            );
            fixture
                .inventory
                .refresh(&fixture.core, ui, &fixture.windows, data);
            effects
        })
    }

    /// The centre of a control, in screen pixels.
    fn centre(&self, role: &str) -> [i32; 2] {
        let [l, t, r, b] = self.shape().control(role);
        [(l + r) / 2, (t + b) / 2]
    }

    /// Presses the left button on one control and releases it on another.
    fn drag_icon(&mut self, from: &str, to: &str) {
        let press = MouseButtonState {
            press: true,
            held: true,
            ..MouseButtonState::default()
        };
        let release = MouseButtonState {
            release: true,
            ..MouseButtonState::default()
        };
        let (from, to) = (self.centre(from), self.centre(to));
        self.step(Some((from, press)), None);
        self.step(Some((to, release)), None);
    }

    /// Drops cell0's icon on `area_samma`, opening the destroy panel.
    fn park(&mut self) {
        self.drag_icon("cell0", "area_samma");
        assert!(self.visible("btn_Destroy_ok"), "the destroy panel shows");
        assert!(self.core.hand.is_none(), "the icon left the hand");
    }

    /// The text of cell0's count string.
    fn count_text(&self) -> String {
        let ui = &self.ui.windows;
        let bindings = self.windows.bindings(NAME).unwrap();
        let path = bindings
            .cells
            .iter()
            .find_map(|cell| cell.count.as_ref())
            .unwrap();
        let node = self.windows.node(ui, NAME, path).unwrap();
        ui.window(self.id)
            .unwrap()
            .tree
            .node(node)
            .unwrap()
            .text
            .clone()
            .unwrap_or_default()
    }

    /// The window's draw list as (texture asset, rectangle) pairs, glyphs left out.
    fn drawn(&mut self) -> Vec<(String, Rect)> {
        self.quads()
            .iter()
            .filter_map(|quad| {
                let id = quad.texture.asset_id()?;
                Some((id.to_owned(), quad.rect.map(|n| n as i32)))
            })
            .collect()
    }

    /// The window's draw list.
    fn quads(&mut self) -> Vec<cs_ui::draw::UiQuad> {
        let font = std::sync::Arc::<[u8]>::from(
            &include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf")[..],
        );
        let roles = cs_formats::font::roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'").unwrap();
        let text = cs_ui::text::TextEngine::new(roles, |_| Some(font.clone())).unwrap();
        let mut controls = cs_ui::controls::Controls::new(text, Default::default());
        let mut list = cs_ui::draw::UiDrawList::default();
        self.with_data(|fixture, data| {
            let ui = &fixture.ui.windows;
            let tree = &ui.window(fixture.id).unwrap().tree;
            fixture
                .inventory
                .draw(
                    &fixture.core,
                    (ui, &fixture.windows),
                    data,
                    &mut controls,
                    tree,
                    &mut list,
                )
                .unwrap();
        });
        list.quads
    }

    /// Sends the pending destroy request as the host does: it locks the window until the reply.
    fn send(&mut self, effects: Vec<Effect>) -> u16 {
        let sent: Vec<_> = effects
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Request {
                    message: message @ ClientMessage::ItemDestroy { .. },
                    seq,
                    ..
                } => Some((message, seq)),
                _ => None,
            })
            .collect();
        let [(ClientMessage::ItemDestroy { at, serial, .. }, seq)] = sent.as_slice() else {
            panic!("one ItemDestroy: {sent:?}");
        };
        assert_eq!((core::place(*at), *serial), (PLACE, 7));
        let ui = &mut self.ui.windows;
        self.core
            .lock(ui, *seq, vec![self.id], 10.0, Changes::new(), None);
        *seq
    }

    /// A server message, observed as the session does: the shared copy first, then the inventory.
    fn receive(&mut self, message: ServerMessage) {
        self.with_data(|fixture, data| {
            let ui = &mut fixture.ui.windows;
            fixture.core.observe(ui, data, &message, Some("item_destroy"));
            fixture
                .inventory
                .observe(&mut fixture.core, ui, &fixture.windows, data, &message);
            fixture
                .inventory
                .refresh(&fixture.core, ui, &fixture.windows, data);
        });
    }

    /// The icons drawn at cell0 and at `area_samma`.
    fn icons(&mut self) -> (usize, usize) {
        let (cell, area) = (self.shape().control("cell0"), self.shape().control("area_samma"));
        let drawn = self.drawn();
        let at = |rect| drawn.iter().filter(|(id, at)| id == ICON && *at == rect).count();
        (at(cell), at(area))
    }
}

#[test]
fn q2076_iwn_026_dropped_icon_is_parked_on_the_destroy_area() {
    let mut fixture = Fixture::destroying();
    assert_eq!(fixture.icons(), (1, 0), "before: the icon is in its cell");
    fixture.park();
    assert_eq!(
        fixture.icons(),
        (0, 1),
        "the icon draws in area_samma's rectangle and its source cell draws none"
    );
    // The parked icon and its source cell cannot be picked up.
    for role in ["area_samma", "cell0"] {
        let point = fixture.centre(role);
        fixture.step(
            Some((
                point,
                MouseButtonState {
                    press: true,
                    held: true,
                    ..MouseButtonState::default()
                },
            )),
            None,
        );
        assert!(fixture.core.hand.is_none(), "a press on {role} picks nothing up");
    }
    assert_eq!(fixture.icons(), (0, 1), "still parked");
}

#[test]
fn q2076_iwn_006_count_string_shows_while_its_icon_is_parked() {
    let mut fixture = Fixture::destroying();
    assert_eq!(fixture.count_text(), "5");
    let press = MouseButtonState {
        press: true,
        held: true,
        ..MouseButtonState::default()
    };
    let point = fixture.centre("cell0");
    fixture.step(Some((point, press)), None);
    assert!(fixture.core.hand.is_some());
    assert_eq!(fixture.count_text(), "", "hidden while the icon is in the hand");
    let point = fixture.centre("area_samma");
    fixture.step(
        Some((
            point,
            MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
        )),
        None,
    );
    assert!(fixture.visible("btn_Destroy_ok"));
    assert_eq!(
        fixture.count_text(),
        "5",
        "a parked icon leaves its count showing"
    );
}

#[test]
fn q2076_iwn_026_ok_keeps_the_icon_parked_until_a_success_reply() {
    let mut fixture = Fixture::destroying();
    fixture.park();
    let effects = fixture.step(None, Some("btn_Destroy_ok"));
    assert!(!fixture.visible("btn_Destroy_ok"), "OK closes the panel at once");
    let seq = fixture.send(effects);
    fixture.step(None, None);
    assert_eq!(fixture.icons(), (0, 1), "parked until the reply");
    assert_eq!(
        fixture.count_text(),
        "5",
        "the count string stays until the reply"
    );
    fixture.receive(ServerMessage::InventoryUpdate {
        reason: crate::session::messages::InventoryReason::Destroy,
        changes: vec![crate::session::messages::SlotChange {
            pos: pos(PLACE),
            inst: None,
        }],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    });
    assert_eq!(
        fixture.icons(),
        (0, 1),
        "parked until the reply, after the place's update too"
    );
    fixture.receive(ServerMessage::ItemResult {
        seq,
        code: ItemCode::Ok,
        detail: None,
    });
    fixture.step(None, None);
    assert_eq!(fixture.icons(), (0, 0), "1: the item is removed");
    assert_eq!(fixture.count_text(), "");
}

#[test]
fn q2076_iwn_026_enter_and_a_refusal_return_the_icon_to_its_cell() {
    let mut fixture = Fixture::destroying();
    fixture.park();
    let ui = &mut fixture.ui.windows;
    let mut effects = Vec::new();
    assert!(fixture.inventory.key(
        &mut fixture.core,
        ui,
        &fixture.windows,
        &key(NamedKey::Enter),
        &mut effects,
    ));
    let effects = fixture.step(None, None);
    assert!(
        !fixture.visible("btn_Destroy_ok"),
        "Enter closes the panel at once"
    );
    let seq = fixture.send(effects);
    fixture.step(None, None);
    assert_eq!(fixture.icons(), (0, 1), "parked until the reply");
    assert_eq!(fixture.count_text(), "5");
    fixture.receive(ServerMessage::ItemResult {
        seq,
        code: ItemCode::NotAllowed,
        detail: None,
    });
    fixture.step(None, None);
    assert_eq!(fixture.icons(), (1, 0), "0: the icon returns to its cell");
    assert_eq!(fixture.count_text(), "5");
    assert!(fixture.core.hand.is_none());
}

#[test]
fn q2076_iwn_026_cancel_returns_the_icon() {
    let mut fixture = Fixture::destroying();
    fixture.park();
    let effects = fixture.step(None, Some("btn_Destroy_cancel"));
    assert!(effects.is_empty(), "cancel sends nothing: {effects:?}");
    assert!(!fixture.visible("btn_Destroy_ok"), "cancel closes the panel");
    assert_eq!(fixture.icons(), (1, 0), "the icon is back in its cell");
    assert!(fixture.core.hand.is_none());
    // Escape does the same.
    fixture.park();
    let ui = &mut fixture.ui.windows;
    let mut effects = Vec::new();
    assert!(fixture.inventory.key(
        &mut fixture.core,
        ui,
        &fixture.windows,
        &key(NamedKey::Escape),
        &mut effects,
    ));
    fixture.step(None, None);
    assert!(!fixture.visible("btn_Destroy_ok"));
    assert_eq!(fixture.icons(), (1, 0), "Escape returns the icon too");
}

#[test]
fn q2076_iwn_026_destroy_panel_draws_above_later_controls_and_icons() {
    let mut fixture = Fixture::destroying();
    fixture.park();
    let area = fixture.shape().control("area_samma");
    let drawn = fixture.drawn();
    let index = |what: &str, rect: Option<Rect>| {
        drawn
            .iter()
            .position(|(id, at)| id == what && rect.is_none_or(|rect| *at == rect))
            .unwrap_or_else(|| panic!("{what} is drawn: {drawn:?}"))
    };
    let coin = index("ui/coin.ktx2", None);
    let parked = index(ICON, Some(area));
    let panel = index("ui/destroy_back.ktx2", None);
    assert!(
        coin < panel && parked < panel,
        "btn_gold, listed after area_samma, and the parked icon draw before the panel: {drawn:?}"
    );
}

#[test]
fn q2076_iwn_022_base_bag_draws_above_the_destroy_panel() {
    let mut fixture = Fixture::destroying();
    fixture.park();
    // Both groups shown at once, so their order shows.
    let ui = &mut fixture.ui.windows;
    let bag = fixture.windows.control(ui, NAME, "base_bag").unwrap();
    ui.window_mut(fixture.id).unwrap().tree.set_hidden(bag, false);
    let drawn = fixture.drawn();
    let index = |what: &str| drawn.iter().position(|(id, _)| id == what).unwrap();
    let (coin, panel, back) = (
        index("ui/coin.ktx2"),
        index("ui/destroy_back.ktx2"),
        index("ui/bag_back.ktx2"),
    );
    assert!(
        coin < panel && panel < back,
        "base_bag draws after the panel and after the controls listed before it: {drawn:?}"
    );
    let icon = drawn.iter().rposition(|(id, _)| id == ICON).unwrap();
    assert!(icon < back, "base_bag draws above the icons: {drawn:?}");
}

// IWN-026 (Q-2085): while the destroy panel shows, `img_Destroy_middle` stretches from `img_Destroy_top`'s top to
// `img_Destroy_bottom`'s bottom, and that span is the panel's hit area.

/// The destroy panel's three images, text and buttons; the span they make reaches left of the window's region.
/// `btn_gold`, listed after the destroy area, lies inside the span and under both panel buttons; `btn_toggle` lies
/// outside the span. Rectangles are relative to the parent.
const PANEL_LAYOUT: &str = r"[[root.children]]
id='cell0'
kind='area'
area_kind='bag_cells'
rect=[10,100,50,140]
[[root.children]]
id='cnt0'
kind='text'
font={role='ui',size=10}
rect=[10,125,50,140]
[[root.children]]
id='btn_toggle'
kind='button'
mode='toggle'
rect=[130,30,160,50]
[[root.children]]
id='area_samma'
kind='area'
area_kind='destroy'
rect=[140,100,183,143]
[[root.children.children]]
id='img_Destroy_bottom'
kind='image'
texture='ui/destroy_bottom.ktx2'
uv=[0,40,64,48]
rect=[-160,75,4,85]
[[root.children.children]]
id='img_Destroy_middle'
kind='image'
texture='ui/destroy_middle.ktx2'
uv=[0,8,64,40]
rect=[-160,2,4,75]
[[root.children.children]]
id='img_Destroy_top'
kind='image'
texture='ui/destroy_top.ktx2'
uv=[0,0,64,8]
rect=[-160,-11,4,2]
[[root.children.children]]
id='string_Destroy'
kind='text'
font={role='ui',size=10}
rect=[-140,10,-20,25]
[[root.children.children]]
id='btn_Destroy_ok'
kind='button'
rect=[-100,50,-70,65]
[[root.children.children]]
id='btn_Destroy_cancel'
kind='button'
rect=[-60,50,-30,65]
[[root.children]]
id='btn_gold'
kind='button'
rect=[60,150,90,180]
";
/// Screen points: inside the span but left of the window's region; on `btn_Destroy_ok` and on
/// `btn_Destroy_cancel` where `btn_gold` lies under them; in the window, outside the span and every control.
const LEFT_OF_REGION: [i32; 2] = [290, 230];
const ON_OK: [i32; 2] = [365, 257];
const ON_CANCEL: [i32; 2] = [385, 257];
const BARE: [i32; 2] = [490, 380];
const PRESS: MouseButtonState = MouseButtonState {
    press: true,
    release: false,
    held: true,
    double: false,
};
const HELD: MouseButtonState = MouseButtonState {
    press: false,
    release: false,
    held: true,
    double: false,
};
const RELEASE: MouseButtonState = MouseButtonState {
    press: false,
    release: true,
    held: false,
    double: false,
};

impl Fixture {
    /// A control by its role, or by its layout id for one the profile does not name.
    fn node(&self, role: &str) -> NodeId {
        let ui = &self.ui.windows;
        self.windows
            .control(ui, NAME, role)
            .or_else(|| ui.window(self.id)?.tree.find([role]))
            .unwrap()
    }

    /// Mouse frames through the UI's window walk with the control behaviour (UIS-020, UIS-030): the events of
    /// all of them and whether a window used any.
    fn walk(&mut self, frames: &[([i32; 2], MouseButtonState)]) -> (Vec<UiEvent>, bool) {
        let text = cs_ui::text::TextEngine::new(Default::default(), |_| None).unwrap();
        let mut controls = cs_ui::controls::Controls::new(text, Default::default());
        let mut events = Vec::new();
        let mut used = false;
        for &([x, y], left) in frames {
            let input = UiInput {
                cursor: Some(CursorPosition {
                    x: f64::from(x),
                    y: f64::from(y),
                }),
                left,
                ..UiInput::default()
            };
            let frame = self
                .ui
                .frame_sampled(input, Duration::ZERO, &mut Platform, &mut controls);
            used |= frame.mouse_used;
            events.extend(frame.events);
        }
        (events, used)
    }

    /// A left click at `point` through the UI's walk, its events then given to the inventory; returns the UI's
    /// events, whether a window used the mouse and the inventory's effects.
    fn click_at(&mut self, point: [i32; 2]) -> (Vec<UiEvent>, bool, Vec<Effect>) {
        // The cursor moves there first: the window it left keeps the frame it leaves in (UIS-020).
        self.walk(&[(point, MouseButtonState::default())]);
        let (events, used) = self.walk(&[(point, PRESS), (point, RELEASE)]);
        let effects = self.step_with(Some((point, RELEASE)), events.clone());
        (events, used, effects)
    }

    /// Whether `events` hold a click, press or right click on `role`.
    fn acted(&self, events: &[UiEvent], role: &str) -> bool {
        let node = self.node(role);
        events.iter().any(|event| {
            matches!(event, UiEvent::Click { node: at } | UiEvent::Down { node: at } | UiEvent::RightClick { node: at }
                if *at == node)
        })
    }

    /// Presses at `from`, drags by `delta` and releases; returns the window's region afterwards.
    fn drag_window(&mut self, from: [i32; 2], [dx, dy]: [i32; 2]) -> Rect {
        let to = [from[0] + dx, from[1] + dy];
        self.walk(&[(from, MouseButtonState::default())]);
        self.walk(&[(from, PRESS), (to, HELD), (to, RELEASE)]);
        self.step(None, None);
        self.shape().region
    }
}

#[test]
fn q2085_iwn_026_middle_image_stretches_from_top_to_bottom() {
    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    fixture.park();
    let shape = fixture.shape();
    let (top, middle, bottom) = (
        shape.control("img_Destroy_top"),
        shape.control("img_Destroy_middle"),
        shape.control("img_Destroy_bottom"),
    );
    let quads = fixture.quads();
    let index = |asset: &str| {
        quads
            .iter()
            .position(|quad| quad.texture.asset_id() == Some(asset))
            .unwrap_or_else(|| panic!("{asset} is drawn: {quads:?}"))
    };
    let (b, m, t) = (
        index("ui/destroy_bottom.ktx2"),
        index("ui/destroy_middle.ktx2"),
        index("ui/destroy_top.ktx2"),
    );
    assert!(
        b < m && m < t,
        "drawn in layout order bottom, middle, top: {quads:?}"
    );
    let rect = |quad: &cs_ui::draw::UiQuad| quad.rect.map(|n| n as i32);
    assert_eq!(
        rect(&quads[m]),
        [middle[0], top[1], middle[2], bottom[3]],
        "the middle spans from the top image's top to the bottom image's bottom"
    );
    assert_eq!(
        (rect(&quads[t]), rect(&quads[b])),
        (top, bottom),
        "top and bottom keep their rectangles"
    );
    let tree = &fixture.ui.windows.window(fixture.id).unwrap().tree;
    let authored = tree
        .image_quad(fixture.node("img_Destroy_middle"), quads[m].colour)
        .unwrap();
    assert_eq!(quads[m].uv, authored.uv, "the same texture rectangle, stretched");
    assert_eq!(quads[m].texture, authored.texture);
}

#[test]
fn q2085_iwn_026_inside_the_span_only_the_panel_takes_the_mouse() {
    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    fixture.park();
    let point = fixture.centre("btn_gold");
    let (events, used, effects) = fixture.click_at(point);
    assert!(used, "the panel takes the click");
    assert!(
        !fixture.acted(&events, "btn_gold"),
        "btn_gold, under the panel's span, takes no click: {events:?}"
    );
    assert!(effects.is_empty(), "{effects:?}");
    let point = fixture.centre("cell0");
    let (events, used, effects) = fixture.click_at(point);
    assert!(used && effects.is_empty());
    assert!(!fixture.acted(&events, "cell0"), "{events:?}");
    let (events, used, effects) = fixture.click_at(LEFT_OF_REGION);
    assert!(
        used,
        "the span left of the window's region is the panel's hit area too"
    );
    assert!(effects.is_empty(), "{effects:?} {events:?}");
    assert!(fixture.visible("btn_Destroy_ok"), "the panel still shows");
    assert_eq!(fixture.icons(), (0, 1), "the icon stays parked");
    assert!(fixture.core.hand.is_none());
}

#[test]
fn q2085_iwn_026_outside_the_span_the_window_swallows_the_mouse() {
    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    fixture.park();
    let point = fixture.centre("btn_toggle");
    let (events, used, effects) = fixture.click_at(point);
    assert!(used, "the window takes the click");
    assert!(!fixture.acted(&events, "btn_toggle"), "{events:?}");
    assert!(!fixture.checked("btn_toggle"), "the toggle does not change");
    assert!(effects.is_empty(), "{effects:?}");
    let region = fixture.shape().region;
    fixture.walk(&[(BARE, MouseButtonState::default())]);
    let (_, used) = fixture.walk(&[(BARE, PRESS), (BARE, RELEASE)]);
    assert!(used, "a press on the window's bare background is swallowed");
    assert_eq!(
        fixture.drag_window(BARE, [30, 20]),
        region,
        "the window does not move"
    );
    assert!(fixture.visible("btn_Destroy_ok"), "the panel still shows");
    assert_eq!(fixture.icons(), (0, 1));
}

#[test]
fn q2085_iwn_026_panel_buttons_take_the_mouse_over_later_controls() {
    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    fixture.park();
    let (events, _, effects) = fixture.click_at(ON_OK);
    assert!(
        fixture.acted(&events, "btn_Destroy_ok"),
        "OK takes the click: {events:?}"
    );
    assert!(!fixture.acted(&events, "btn_gold"), "{events:?}");
    assert!(!fixture.visible("btn_Destroy_ok"), "OK closes the panel");
    fixture.send(effects);

    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    fixture.park();
    let (events, _, effects) = fixture.click_at(ON_CANCEL);
    assert!(
        fixture.acted(&events, "btn_Destroy_cancel"),
        "cancel takes the click: {events:?}"
    );
    assert!(!fixture.acted(&events, "btn_gold"), "{events:?}");
    assert!(effects.is_empty(), "{effects:?}");
    assert!(!fixture.visible("btn_Destroy_ok"), "cancel closes the panel");
    assert_eq!(fixture.icons(), (1, 0), "the icon is back in its cell");
}

#[test]
fn q2085_iwn_026_hidden_panel_changes_nothing() {
    fn unchanged(fixture: &mut Fixture, when: &str) {
        assert!(
            !fixture.visible("img_Destroy_middle"),
            "{when}: the panel is hidden"
        );
        let point = fixture.centre("btn_gold");
        let (events, _, _) = fixture.click_at(point);
        assert!(
            fixture.acted(&events, "btn_gold"),
            "{when}: btn_gold takes its click: {events:?}"
        );
        let (_, used, _) = fixture.click_at(LEFT_OF_REGION);
        assert!(
            !used,
            "{when}: left of the window's region nothing takes the mouse"
        );
        let point = fixture.centre("btn_toggle");
        fixture.click_at(point);
        assert!(fixture.checked("btn_toggle"), "{when}: the toggle toggles");
        fixture.click_at(point);
        assert!(!fixture.checked("btn_toggle"), "{when}: and back");
        let region = fixture.shape().region;
        let moved = fixture.drag_window(BARE, [30, 20]);
        assert_eq!(
            moved,
            Fixture::shift(region, [30, 20]),
            "{when}: the window drags"
        );
        let back = [BARE[0] + 30, BARE[1] + 20];
        assert_eq!(fixture.drag_window(back, [-30, -20]), region, "{when}: and back");
        let tree = &fixture.ui.windows.window(fixture.id).unwrap().tree;
        let middle = tree.node(fixture.node("img_Destroy_middle")).unwrap();
        assert_eq!(
            (middle.hit, middle.click_on_press, middle.right_click),
            (None, false, false),
            "{when}: the middle image keeps its authored hit"
        );
        assert_eq!(
            fixture.shape().control("img_Destroy_middle"),
            Fixture::shift(
                tree.layout_rect(fixture.node("img_Destroy_middle")).unwrap(),
                [region[0], region[1]]
            ),
            "{when}: the middle image keeps its rectangle"
        );
    }
    let mut fixture = Fixture::destroying_with(PANEL_LAYOUT);
    unchanged(&mut fixture, "never shown");
    fixture.park();
    fixture.step(None, Some("btn_Destroy_cancel"));
    unchanged(&mut fixture, "after a cancel");
    fixture.park();
    let effects = fixture.step(None, Some("btn_Destroy_ok"));
    let seq = fixture.send(effects);
    fixture.receive(ServerMessage::ItemResult {
        seq,
        code: ItemCode::NotAllowed,
        detail: None,
    });
    fixture.step(None, None);
    unchanged(&mut fixture, "after a refused destroy");
}

impl Fixture {
    fn shift([l, t, r, b]: Rect, [x, y]: [i32; 2]) -> Rect {
        [l + x, t + y, r + x, b + y]
    }
}

// IWN-006 (Q-2247): a count row with `opening = true` matches a bag cell only until the window itself changes it.

/// Three bag cells with their count strings. Rectangles are relative to the parent.
const OPENING_LAYOUT: &str = r"[[root.children]]
id='cell0'
kind='area'
area_kind='bag_cells'
rect=[10,100,50,140]
[[root.children]]
id='cnt0'
kind='text'
font={role='ui',size=10}
rect=[10,125,50,140]
[[root.children]]
id='cell1'
kind='area'
area_kind='bag_cells'
rect=[60,100,100,140]
[[root.children]]
id='cnt1'
kind='text'
font={role='ui',size=10}
rect=[60,125,100,140]
[[root.children]]
id='cell2'
kind='area'
area_kind='bag_cells'
rect=[110,100,150,140]
[[root.children]]
id='cnt2'
kind='text'
font={role='ui',size=10}
rect=[110,125,150,140]
";
const OPENING_PROFILE: &str = r"[iwn]
area_kinds = [{kind='bag_cells', role='inv', area='bag', window='inventory'}]
count_rules = [
    {when='', show='count', windows=['inventory'], hide_at_most=0, opening=true},
    {when='', show='count', hide_at_most=1},
]
";

impl Fixture {
    /// The texts of the three count strings of [OPENING_LAYOUT].
    fn opening_counts(&self) -> [String; 3] {
        let tree = &self.ui.windows.window(self.id).unwrap().tree;
        ["cnt0", "cnt1", "cnt2"].map(|id| {
            tree.node(tree.find([id]).unwrap())
                .unwrap()
                .text
                .clone()
                .unwrap_or_default()
        })
    }
}

#[test]
fn q2247_iwn_006_an_inventory_move_falls_through_until_the_inventory_opens_again() {
    let mut fixture = Fixture::build([150, 140, 290, 300], "", OPENING_PROFILE, OPENING_LAYOUT);
    fixture.core.copy.areas.insert(1, 4);
    fixture
        .core
        .copy
        .slots
        .insert((1, 0), ItemInst { count: 1, ..stack() });
    fixture.core.copy.slots.insert(
        (1, 1),
        ItemInst {
            serial: 8,
            count: 1,
            ..stack()
        },
    );
    fixture.step(None, None);
    assert_eq!(
        fixture.opening_counts(),
        ["1", "1", ""],
        "the opening row shows 1"
    );
    let (from, to) = (fixture.centre("cell0"), fixture.centre("cell2"));
    fixture.step(
        Some((
            from,
            MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
        )),
        None,
    );
    let effects = fixture.step(
        Some((
            to,
            MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
        )),
        None,
    );
    let [
        Effect::Request {
            message: ClientMessage::ItemMove { .. },
            window,
            seq,
            preview,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("one move: {effects:?}");
    };
    let seq = *seq;
    // The host sends the move and locks the window with the plan's preview.
    fixture.core.lock(
        &mut fixture.ui.windows,
        seq,
        vec![*window],
        10.0,
        preview.clone(),
        None,
    );
    fixture.step(None, None);
    assert_eq!(
        fixture.opening_counts(),
        ["", "1", ""],
        "the placed unit falls through to the general row; the cell the move left alone keeps its opening"
    );
    fixture.receive(ServerMessage::InventoryUpdate {
        reason: crate::session::messages::InventoryReason::Move,
        changes: vec![
            crate::session::messages::SlotChange {
                pos: pos((1, 0)),
                inst: None,
            },
            crate::session::messages::SlotChange {
                pos: pos((1, 2)),
                inst: Some(ItemInst { count: 1, ..stack() }),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    });
    fixture.receive(ServerMessage::ItemResult {
        seq,
        code: ItemCode::Ok,
        detail: None,
    });
    fixture.step(None, None);
    assert_eq!(
        fixture.opening_counts(),
        ["", "1", ""],
        "after the server's update"
    );
    fixture.toggle();
    fixture.step(None, None);
    assert!(!fixture.shown(fixture.id), "the inventory closes");
    fixture.toggle();
    fixture.step(None, None);
    assert!(fixture.shown(fixture.id), "the inventory opens again");
    assert_eq!(
        fixture.opening_counts(),
        ["", "1", "1"],
        "a new opening shows 1 again"
    );
}

/// IWN-021A (Q-2538): the optional search button, beside the window's own controls.
const SEARCH_LAYOUT: &str = r"[[root.children]]
id='btn_search'
kind='button'
rect=[120,5,140,25]
";

impl Fixture {
    /// One frame with a click on `role`, returning the effects of the inventory's input.
    fn click_effects(&mut self, role: &str) -> Vec<Effect> {
        let options = Options::from_profile(&self.profile);
        let data = Data {
            profile: &self.profile,
            item_profile: self.item_profile.as_ref(),
            tables: &self.tables,
            catalog: &self.catalog,
            language: "en",
            player: &self.player,
            rows: &self.rows,
            options: &options,
        };
        let ui = &mut self.ui.windows;
        self.inventory
            .before_input(&mut self.core, ui, &self.windows, &data);
        let frame = UiFrame {
            events: vec![UiEvent::Click {
                node: self.windows.control(ui, NAME, role).unwrap(),
            }],
            ..UiFrame::default()
        };
        let merchants = Merchants::new(&self.profile);
        let input = Input {
            frame: &frame,
            target: None,
            merchants: &merchants,
        };
        self.inventory
            .input(&mut self.core, ui, &self.windows, &data, input)
    }
}

/// IWN-021A (Q-2538): `btn_search` posts an `ok` box with an entry, its text `iwn.inventory.search_text` and title
/// `iwn.inventory.search_title`, both empty when unset. A layout without the button binds as before.
#[test]
fn iwn_021a_q2538_btn_search_posts_the_search_box() {
    let keys = "[iwn.inventory]\nsearch_text='items.search.text'\nsearch_title='items.search.title'";
    let mut fixture = Fixture::build([150, 140, 290, 300], "", keys, SEARCH_LAYOUT);
    let table = cs_formats::strings::parse_source(
        "en",
        "items",
        b"items.search.text = 'Find items'\nitems.search.title = 'Search'",
    )
    .unwrap();
    fixture
        .catalog
        .insert(
            "strings/en/items.csstr",
            cs_formats::strings::write(&table).unwrap(),
        )
        .unwrap();
    let effects = fixture.click_effects("btn_search");
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::EntryBox { id: SEARCH_BOX, text, title: Some(title) }]
                if text == "Find items" && title == "Search"
        ),
        "{effects:?}"
    );
    let mut fixture = Fixture::build([150, 140, 290, 300], "", "[iwn]\n", SEARCH_LAYOUT);
    let effects = fixture.click_effects("btn_search");
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::EntryBox { id: SEARCH_BOX, text, title: None }] if text.is_empty()
        ),
        "{effects:?}"
    );
    assert!(
        !fixture
            .windows
            .missing()
            .any(|(_, control)| control == "btn_search")
    );
    let without = Fixture::new([150, 140, 290, 300], "");
    assert!(
        without
            .windows
            .control(&without.ui.windows, NAME, "btn_search")
            .is_none()
    );
    let missing: Vec<_> = without.windows.missing().collect();
    assert_eq!(missing, fixture.windows.missing().collect::<Vec<_>>());
}

// IWN-021 (Q-2607), IWN-022 (Q-2606): the costume panel holds a shared grid that the bag buttons switch between two
// extra areas, two costume slots of the worn area (cells 0 and 1 mapped to slots 20 and 21) and the two slots of
// area 2 that hold the bags; the window's own bag cells lie outside the panel. Rectangles are relative to the parent.
const COSTUME_LAYOUT: &str = r"[[root.children.children]]
id='btn_bag1'
kind='button'
mode='toggle'
rect=[60,10,80,25]
[[root.children.children]]
id='btn_bag2'
kind='button'
mode='toggle'
rect=[85,10,105,25]
[[root.children.children]]
id='grid0'
kind='area'
area_kind='bag_grid'
rect=[10,60,40,90]
[[root.children.children]]
id='grid1'
kind='area'
area_kind='bag_grid'
rect=[45,60,75,90]
[[root.children.children]]
id='cos_0'
kind='area'
area_kind='cos_slot'
rect=[10,100,40,130]
[[root.children.children]]
id='cos_1'
kind='area'
area_kind='cos_slot'
rect=[45,100,75,130]
[[root.children.children]]
id='hold_0'
kind='area'
area_kind='holder'
rect=[80,100,105,130]
[[root.children.children]]
id='hold_1'
kind='area'
area_kind='holder'
rect=[110,100,135,130]
[[root.children]]
id='bag_0'
kind='area'
area_kind='bag_cells'
rect=[10,100,40,130]
[[root.children]]
id='bag_1'
kind='area'
area_kind='bag_cells'
rect=[45,100,75,130]
[[root.children]]
id='bag_2'
kind='area'
area_kind='bag_cells'
rect=[80,100,110,130]
[[root.children]]
id='bag_3'
kind='area'
area_kind='bag_cells'
rect=[115,100,145,130]
[[root.children]]
id='base_bag'
kind='window'
rect=[10,200,190,280]
[[root.children.children]]
id='string_Bag'
kind='text'
font={role='ui',size=10}
rect=[10,10,170,30]
[[root.children.children]]
id='btn_bag_ok'
kind='button'
rect=[20,40,60,60]
[[root.children.children]]
id='btn_bag_cancel'
kind='button'
rect=[100,40,140,60]
";
const COSTUME_PROFILE: &str = r"[iwn]
area_kinds = [
    {kind='bag_grid', role='inv', area='cos_a', window='inventory'},
    {kind='cos_slot', role='inv', area=0, slots={'0'=20, '1'=21}, count_offset='none', window='inventory'},
    {kind='holder', role='inv', area=2, window='inventory'},
    {kind='bag_cells', role='inv', area='bag', window='inventory'},
]
count_rules = [{when='', show='count'}]
[iwn.inventory]
bag_buttons = [{control='btn_bag1', area='cos_a'}, {control='btn_bag2', area='cos_b'}]
bag_confirm = true
";
/// The costume panel's tables: area 2 holds the bags that enable the extra areas 3 and 4; the worn area has the two
/// hands and two costume slots; a costume for each slot and a bag.
const COSTUME_TABLES: [(&str, &str); 3] = [
    (
        "inventory_areas",
        r"[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 4
[[row]]
id = 2
key = 'holders'
kind = 'extra'
size = 2
[[row]]
id = 3
key = 'cos_a'
kind = 'extra'
size = 4
enabled_by = { area = 2, index = 0 }
[[row]]
id = 4
key = 'cos_b'
kind = 'extra'
size = 4
enabled_by = { area = 2, index = 1 }
",
    ),
    (
        "equipment_slots",
        r"[[row]]
id = 0
key = 'right_hand'
role = 'right_hand'
[[row]]
id = 1
key = 'left_hand'
role = 'left_hand'
[[row]]
id = 20
key = 'costume_upper'
role = 'costume'
[[row]]
id = 21
key = 'costume_head'
role = 'costume'
",
    ),
    (
        "items",
        r"[[row]]
id = 200
name = 'item.costume_upper'
slots = [20]
[[row]]
id = 300
name = 'item.costume_head'
slots = [21]
[[row]]
id = 400
name = 'item.bag'
capacity = 4
",
    ),
];

impl Fixture {
    /// The costume panel, open: an upper costume worn in slot 20, a head costume in bag place 0 and a bag in bag
    /// place 2; both extra areas are enabled and empty.
    fn costume_panel() -> Self {
        let mut fixture = Self::build([150, 140, 290, 300], "", COSTUME_PROFILE, COSTUME_LAYOUT);
        for (name, rows) in COSTUME_TABLES {
            let schema = fixture.profile.tables().schema(name).unwrap();
            let compiled = cs_formats::table::compile_with_schema(
                schema,
                &format!("tables/{name}.toml"),
                rows.as_bytes(),
                &cs_formats::table::NoResolver,
                &cs_formats::table::SourceOptions::default(),
            )
            .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
            let table = fixture.profile.tables().open(name, &compiled.bytes).unwrap();
            fixture.tables.insert(name.to_owned(), table);
        }
        let definitions = engine_tables().unwrap();
        let item_profile =
            cs_profile::engine::items::ItemProfile::from_profile(fixture.profile.clone(), &definitions);
        fixture.item_profile = Some(item_profile.unwrap());
        let text = b"items.bag_confirm = 'Equip this bag?'";
        let strings = cs_formats::strings::parse_source("en", "items", text).unwrap();
        fixture
            .catalog
            .insert(
                "strings/en/items.csstr",
                cs_formats::strings::write(&strings).unwrap(),
            )
            .unwrap();
        for (area, size) in [(0, 32), (1, 4), (2, 2), (3, 4), (4, 4)] {
            fixture.core.copy.areas.insert(area, size);
        }
        for (place, item, serial) in [((0, 20), 200, 1), ((1, 0), 300, 2), ((1, 2), 400, 3)] {
            fixture.core.copy.slots.insert(
                place,
                ItemInst {
                    serial,
                    item,
                    count: 1,
                    ..stack()
                },
            );
        }
        fixture.step(None, None);
        fixture.step(None, Some("btn_open_cos"));
        assert!(fixture.visible("base_cos"), "btn_open_cos shows the panel");
        fixture
    }

    /// Each inventory cell the window shows, by control ID, with the place it shows, sorted by ID.
    fn cell_places(&mut self) -> Vec<(String, Place)> {
        let cells = self.with_data(|fixture, data| {
            fixture
                .inventory
                .cells(&fixture.ui.windows, &fixture.windows, data, &fixture.core)
        });
        let tree = &self.ui.windows.window(self.id).unwrap().tree;
        let mut places: Vec<_> = cells
            .iter()
            .map(|cell| {
                let Source::Place(place) = cell.source else {
                    panic!("an inventory cell shows a place");
                };
                (tree.node(cell.node).unwrap().control_id.clone(), place)
            })
            .collect();
        places.sort();
        places
    }

    /// Presses the left button on one control and releases it on another, returning the inventory's effects.
    fn drag_effects(&mut self, from: &str, to: &str) -> Vec<Effect> {
        let press = MouseButtonState {
            press: true,
            held: true,
            ..MouseButtonState::default()
        };
        let release = MouseButtonState {
            release: true,
            ..MouseButtonState::default()
        };
        let (from, to) = (self.centre(from), self.centre(to));
        let mut effects = self.step(Some((from, press)), None);
        effects.extend(self.step(Some((to, release)), None));
        effects
    }

    /// The text a text control shows.
    fn text(&self, role: &str) -> String {
        let ui = &self.ui.windows;
        let node = self.windows.control(ui, NAME, role).unwrap();
        let tree = &ui.window(self.id).unwrap().tree;
        tree.node(node).unwrap().text.clone().unwrap_or_default()
    }
}

/// The (from, to) places of the `ItemMove` requests among `effects`.
fn item_moves(effects: &[Effect]) -> Vec<(Place, Place)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Request {
                message: ClientMessage::ItemMove { from, to, .. },
                ..
            } => Some((core::place(*from), core::place(*to))),
            _ => None,
        })
        .collect()
}

// IWN-021 (Q-2607): with the panel open and each bag chosen in turn, only the shared grid's cells follow the bag
// buttons; the costume slots keep their worn slots and the holders their places of area 2. A closed panel shows none.
#[test]
fn q2607_iwn_021_only_the_shared_grid_follows_the_bag_buttons() {
    let mut fixture = Fixture::costume_panel();
    let bag_cells: [(String, Place); 4] = [
        ("bag_0".to_owned(), (1, 0)),
        ("bag_1".to_owned(), (1, 1)),
        ("bag_2".to_owned(), (1, 2)),
        ("bag_3".to_owned(), (1, 3)),
    ];
    for (button, grid) in [("btn_bag1", 3), ("btn_bag2", 4), ("btn_bag1", 3)] {
        fixture.step(None, Some(button));
        let mut expected = bag_cells.to_vec();
        expected.extend([
            ("cos_0".to_owned(), (0, 20)),
            ("cos_1".to_owned(), (0, 21)),
            ("grid0".to_owned(), (grid, 0)),
            ("grid1".to_owned(), (grid, 1)),
            ("hold_0".to_owned(), (2, 0)),
            ("hold_1".to_owned(), (2, 1)),
        ]);
        assert_eq!(fixture.cell_places(), expected, "after {button}");
    }
    fixture.step(None, Some("btn_close_cos"));
    assert_eq!(fixture.cell_places(), bag_cells);
}

// IWN-021 (Q-2607): with the panel open on the second bag, the worn costume shows in its slot and can be taken off,
// a costume dropped on a costume slot is worn there, and a bag dropped on a holder goes there once confirmed.
#[test]
fn q2607_iwn_021_costume_slots_and_holders_show_and_take_items() {
    let mut fixture = Fixture::costume_panel();
    fixture.step(None, Some("btn_bag2"));
    let slot = fixture.shape().control("cos_0");
    assert!(
        fixture.drawn().iter().any(|(id, at)| id == ICON && *at == slot),
        "the worn costume shows in its slot"
    );
    assert_eq!(
        item_moves(&fixture.drag_effects("cos_0", "bag_1")),
        [((0, 20), (1, 1))]
    );
    assert_eq!(
        item_moves(&fixture.drag_effects("bag_0", "cos_1")),
        [((1, 0), (0, 21))]
    );
    assert!(item_moves(&fixture.drag_effects("bag_2", "hold_1")).is_empty());
    assert!(fixture.visible("btn_bag_ok"), "the bag question shows (IWN-022)");
    assert_eq!(
        item_moves(&fixture.step(None, Some("btn_bag_ok"))),
        [((1, 2), (2, 1))]
    );
}

// IWN-022 (Q-2606): with `items.bag_confirm` defined, a bag dropped on the slot that holds it posts the yes/no group
// `base_bag` with the text and sends nothing until the answer; cancelling hides it and sends nothing.
#[test]
fn q2606_iwn_022_a_bag_dropped_on_its_holder_asks_first() {
    let mut fixture = Fixture::costume_panel();
    assert!(!fixture.visible("base_bag"));
    assert!(
        item_moves(&fixture.drag_effects("bag_2", "hold_1")).is_empty(),
        "nothing is sent before the answer"
    );
    for role in ["base_bag", "string_Bag", "btn_bag_ok", "btn_bag_cancel"] {
        assert!(fixture.visible(role), "{role}");
    }
    assert_eq!(fixture.text("string_Bag"), "Equip this bag?");
    assert!(item_moves(&fixture.step(None, Some("btn_bag_cancel"))).is_empty());
    assert!(!fixture.visible("base_bag"));
}
