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
fn layout_text(panel: Rect) -> String {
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
"
    )
}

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
        let schema = profile_schema().unwrap();
        let definitions = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='inventory-fixture'\nversion='1.0.0'\nprofile_api='1.14'")
            .with("profile/ui/items.toml", items)
            .with(
                "strings/en/items.toml",
                "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
            );
        let profile = Profile::load(&source, &schema, &definitions).unwrap();
        let registry = registry::read(
            format!("[inventory]\nplace='file'\nlayout={ASSET:?}\n{registry_extra}").as_bytes(),
        )
        .unwrap();
        let mut manager = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
        let layout = layout::read(layout_text(panel).as_bytes()).unwrap();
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
            item_profile: None,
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
            message_box: false,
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
            item_profile: None,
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
