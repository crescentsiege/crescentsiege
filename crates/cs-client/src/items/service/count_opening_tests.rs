#![allow(clippy::unwrap_used)]

//! IWN-006 (Q-2247): a count row with `opening = true` matches a copy cell of the item service window only as the
//! window's opening filled it; once the window itself changes the cell, the cell falls through to the next row
//! until the window opens again.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use cs_formats::{
    font::roles,
    layout::{self, registry},
    strings::Catalog,
    table::{NoResolver, SourceOptions, Table, compile_with_schema},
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
    controls::Controls,
    input::{CursorPosition, InputSampler, MouseButtonState, UiInput},
    placement::UiScale,
    text::TextEngine,
};

use super::*;
use crate::{
    items::core::{Changes, Player},
    session::messages::{InventoryReason, SlotChange},
};

const WINDOW: &str = "item_service";
const ASSET: &str = "ui/count-opening-fixture.cslayout";
const NPC: EntityId = 41;
const SERVICE: u16 = 1;
/// A single unit in the first bag place, shown by `a_slot_0`.
const ONE: Place = (1, 0);
/// Two units in the second bag place, shown by `a_slot_1`.
const TWO: Place = (1, 1);

const SERVICES: &str = r#"
[[row]]
id = 1
key = "fixture_exchange"
inputs = [{ role = 0, key = "piece", slots = 1, required = 1, accept = "true" }]
outcomes = [{ id = 1, key = "done", animation = "none" }]
"#;

/// The window's own row shows a count of 1 from its opening; the general row hides it after a change.
const OPENING_ROWS: &str = "{when='', show='count', windows=['item_service'], hide_at_most=0, opening=true},";

const LAYOUT: &str = r"format=1
design_size=[800,600]
[root]
kind='window'
rect=[100,100,300,250]
[[root.children]]
id='a_slot_0'
kind='area'
area_kind='service_copy'
rect=[10,10,40,40]
[[root.children]]
id='s_count_0'
kind='text'
rect=[10,30,40,40]
font={role='ui',size=10}
[[root.children]]
id='a_slot_1'
kind='area'
area_kind='service_copy'
rect=[50,10,80,40]
[[root.children]]
id='s_count_1'
kind='text'
rect=[50,30,80,40]
font={role='ui',size=10}
[[root.children]]
id='area_upgrade'
kind='area'
area_kind='service_input'
rect=[100,10,130,40]
[[root.children]]
id='btn_ok'
kind='button'
rect=[10,110,60,130]
[[root.children]]
id='btn_cancel'
kind='button'
rect=[70,110,120,130]
";

struct Platform;

impl UiPlatform for Platform {
    fn set_ime_allowed(&mut self, _allowed: bool) {}
    fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _rect: [i32; 4]) {}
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
    tables: BTreeMap<String, Table>,
    player: Player,
    ui: UiRuntime,
    controls: Controls,
    random: Pcg32,
    windows: Windows,
    service: Service,
    core: Core,
}

macro_rules! data {
    ($fixture:expr, $options:expr) => {
        Data {
            profile: &$fixture.profile,
            item_profile: None,
            tables: &$fixture.tables,
            catalog: &$fixture.catalog,
            language: "en",
            player: &$fixture.player,
            rows: &$fixture.rows,
            options: &$options,
        }
    };
}

fn stack(serial: u64, count: u32) -> ItemInst {
    ItemInst {
        serial,
        item: 100,
        count,
        durability: 0,
        state: 0,
        expires: None,
        props: Vec::new(),
    }
}

impl Fixture {
    /// The service window open, with one unit in [ONE] and two in [TWO]; `rows` come before the general row
    /// that hides a count of 1.
    fn open(rows: &str) -> Self {
        Self::open_service(SERVICES, rows, &[(ONE, stack(9, 1)), (TWO, stack(10, 2))])
    }

    /// The service window open on `services`' row 1, with `slots` in the bag; `rows` come before the general count
    /// row.
    fn open_service(services: &str, rows: &str, slots: &[(Place, ItemInst)]) -> Self {
        let compiled = compile_with_schema(
            engine_tables().unwrap().get("item_services").unwrap(),
            "tables/item_services.toml",
            services.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        let items = format!(
            "[iwn]\narea_kinds = [{{kind='service_copy', role='copy', window='item_service'}}]\n\
             count_rules = [{rows}{{when='', show='count', hide_at_most=1}}]\n\
             [iwn.services.fixture_exchange]\ncells = [{{role=0, controls=['area_upgrade']}}]\n"
        );
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='count-opening'\nversion='1.0.0'\nprofile_api='3.0'")
            .with("profile/ui/items.toml", items)
            .with(
                "strings/en/items.toml",
                "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
            )
            .with(cs_profile::compiled_table_id("item_services"), compiled.bytes.clone());
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let mut tables = BTreeMap::new();
        tables.insert(
            "item_services".to_owned(),
            Table::from_bytes(&compiled.bytes).unwrap(),
        );
        let registry =
            registry::read(format!("[{WINDOW}]\nplace='file'\nlayout={ASSET:?}").as_bytes()).unwrap();
        let mut manager = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
        let layout = layout::read(LAYOUT.as_bytes()).unwrap();
        manager.insert_layout(
            ASSET.into(),
            layout::read(layout::write(&layout).unwrap().as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.register(
            &mut manager,
            Layouts::new(&profile, |name| tables.get(name)),
            1,
            &registry,
        );
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'").unwrap();
        let mut core = Core::default();
        core.copy.areas.insert(1, 4);
        core.copy.slots.extend(slots.iter().cloned());
        let mut fixture = Self {
            rows: Rows::from_profile(&profile),
            profile,
            catalog: Catalog::new("en").unwrap(),
            tables,
            player: Player {
                hp: 1,
                ..Default::default()
            },
            ui: UiRuntime::new(manager, InputSampler::new(Duration::from_millis(500), 5)),
            controls: Controls::new(
                TextEngine::new(font_roles, |_| Some(font.clone())).unwrap(),
                Default::default(),
            ),
            random: Pcg32::new(7, 1),
            windows,
            service: Service::default(),
            core,
        };
        fixture.receive(&ServerMessage::ServiceOpen {
            npc: NPC,
            service: SERVICE,
        });
        assert!(fixture.service.session.is_some(), "the service opens");
        fixture.frame(UiInput::default());
        fixture
    }

    /// A server message, observed as the session does: the shared copy first, then the service window.
    fn receive(&mut self, message: &ServerMessage) {
        let options = Options::from_profile(&self.profile);
        let data = data!(self, options);
        let ui = &mut self.ui.windows;
        self.core.observe(ui, &data, message, None);
        self.service
            .observe(&mut self.core, ui, &self.windows, &data, message, 0.0);
    }

    /// One client frame: the service's reconcile and refresh, the UI's input, then the service's input.
    fn frame(&mut self, input: UiInput) -> Vec<Effect> {
        let options = Options::from_profile(&self.profile);
        let data = data!(self, options);
        let ui = &mut self.ui.windows;
        let mut effects =
            self.service
                .reconcile(&mut self.core, ui, &self.windows, &data, (0.0, &mut self.random));
        self.service.refresh(&self.core, ui, &self.windows, &data);
        let frame = self.ui.frame_sampled(
            input,
            Duration::from_millis(16),
            &mut Platform,
            &mut self.controls,
        );
        effects.extend(
            self.service
                .input(
                    &mut self.core,
                    &mut self.ui.windows,
                    &self.windows,
                    &data,
                    &frame,
                    (0.0, self.controls.text_metrics(), &mut self.random),
                )
                .unwrap_or_default(),
        );
        let ui = &mut self.ui.windows;
        self.service.refresh(&self.core, ui, &self.windows, &data);
        effects
    }

    /// Stages one unit of the bag place `at` as the piece (IWN-087), as a right click on its copy cell would.
    fn stage(&mut self, at: Place) {
        let options = Options::from_profile(&self.profile);
        let data = data!(self, options);
        let serial = self.core.copy.slots[&at].serial;
        let session = self.service.session.as_mut().unwrap();
        session.stage(
            &mut self.core,
            &self.ui.windows,
            &data,
            at,
            serial,
            std::iter::once(RoleCell { role: 0, index: 0 }),
        );
        assert_eq!(session.staged.len(), 1, "the unit is staged");
        self.frame(UiInput::default());
    }

    /// Tries to stage the bag place `at` in a cell of `role`, as a drop on that role's cell would; true when it was
    /// staged.
    fn stage_in(&mut self, at: Place, role: u8) -> bool {
        let options = Options::from_profile(&self.profile);
        let data = data!(self, options);
        let serial = self.core.copy.slots[&at].serial;
        let session = self.service.session.as_mut().unwrap();
        let before = session.staged.len();
        session.stage(
            &mut self.core,
            &self.ui.windows,
            &data,
            at,
            serial,
            std::iter::once(RoleCell { role, index: 0 }),
        );
        session.staged.len() > before
    }

    fn window(&self) -> WindowId {
        self.service.window().unwrap()
    }

    /// The text of a control, found by its layout ID.
    fn text(&self, id: &str) -> String {
        let tree = &self.ui.windows.window(self.window()).unwrap().tree;
        let node = tree.find([id]).unwrap();
        tree.node(node).unwrap().text.clone().unwrap_or_default()
    }

    /// The two copy cells' count strings.
    fn counts(&self) -> [String; 2] {
        ["s_count_0", "s_count_1"].map(|id| self.text(id))
    }

    /// A left press and release at the centre of the control `id`; the effects of both frames.
    fn click(&mut self, id: &str) -> Vec<Effect> {
        let tree = &self.ui.windows.window(self.window()).unwrap().tree;
        let [l, t, r, b] = tree.node(tree.find([id]).unwrap()).unwrap().rect;
        let cursor = Some(CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        });
        let mut effects = self.frame(UiInput {
            cursor,
            left: MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        });
        effects.extend(self.frame(UiInput {
            cursor,
            left: MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        }));
        effects
    }

    /// Performs the staged piece as the host does: the request locks the window, then the server delivers the
    /// changes and the reply (ISV-024). The piece in [ONE] is used up and the result is one unit in [TWO].
    fn perform(&mut self) {
        let effects = self.click("btn_ok");
        let [Effect::WindowRequest { seq, windows, .. }] = effects.as_slice() else {
            panic!("one service request: {effects:?}");
        };
        let seq = *seq;
        self.core.lock(
            &mut self.ui.windows,
            seq,
            windows.clone(),
            10.0,
            Changes::new(),
            None,
        );
        self.receive(&ServerMessage::InventoryUpdate {
            reason: InventoryReason::Service,
            changes: vec![
                SlotChange {
                    pos: pos(ONE),
                    inst: None,
                },
                SlotChange {
                    pos: pos(TWO),
                    inst: Some(stack(10, 1)),
                },
            ],
            money: None,
            weight: None,
            areas: None,
            notice: None,
        });
        self.receive(&ServerMessage::ServiceResult {
            seq,
            service: SERVICE,
            action: ServiceAction::Perform,
            code: ItemCode::Ok,
            outcome: 1,
            result: Some(ServiceItem {
                pos: Some(pos(TWO)),
                inst: stack(10, 1),
            }),
            detail: None,
        });
        self.frame(UiInput::default());
    }
}

#[test]
fn q2247_iwn_006_an_opening_row_shows_a_count_of_one_as_the_window_opens() {
    let fixture = Fixture::open(OPENING_ROWS);
    assert_eq!(fixture.counts(), ["1", "2"], "the opening row shows 1");
}

#[test]
fn q2247_iwn_006_staging_falls_through_only_in_the_cell_it_changed() {
    let mut fixture = Fixture::open(OPENING_ROWS);
    fixture.stage(TWO);
    assert_eq!(
        fixture.counts(),
        ["1", ""],
        "the staged cell's last unit falls through to the general row; the other cell keeps its opening"
    );
    let effects = fixture.click("btn_cancel");
    assert!(effects.is_empty(), "{effects:?}");
    assert!(fixture.service.session.as_ref().unwrap().staged.is_empty());
    assert_eq!(fixture.counts(), ["1", "2"], "the unit returns");
}

#[test]
fn q2247_iwn_006_a_returned_unit_falls_through_until_the_window_opens_again() {
    let mut fixture = Fixture::open(OPENING_ROWS);
    fixture.stage(ONE);
    assert_eq!(fixture.counts(), ["", "2"], "the only unit is staged");
    fixture.click("btn_cancel");
    assert!(fixture.service.session.as_ref().unwrap().staged.is_empty());
    assert_eq!(
        fixture.counts(),
        ["", "2"],
        "returned to its cell, the unit falls through to the general row"
    );
    fixture.receive(&ServerMessage::ServiceOpen {
        npc: NPC,
        service: SERVICE,
    });
    fixture.frame(UiInput::default());
    assert_eq!(
        fixture.counts(),
        ["1", "2"],
        "the window opens again: the opening row"
    );
}

#[test]
fn q2247_iwn_006_a_service_result_falls_through_and_other_changes_do_not() {
    let mut fixture = Fixture::open(OPENING_ROWS);
    // A change that is not the window's own (no request of it is pending) keeps the opening row.
    fixture.receive(&ServerMessage::InventoryUpdate {
        reason: InventoryReason::Use,
        changes: vec![SlotChange {
            pos: pos(TWO),
            inst: Some(stack(10, 1)),
        }],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    });
    fixture.frame(UiInput::default());
    assert_eq!(fixture.counts(), ["1", "1"], "a change from elsewhere");
    fixture.receive(&ServerMessage::InventoryUpdate {
        reason: InventoryReason::Use,
        changes: vec![SlotChange {
            pos: pos(TWO),
            inst: Some(stack(10, 2)),
        }],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    });
    fixture.stage(ONE);
    fixture.perform();
    assert_eq!(
        fixture.counts(),
        ["", ""],
        "the result shows in the result cell, not its copy cell"
    );
    // IWN-089: the next press in the window returns the result to the copy.
    fixture.click("area_upgrade");
    assert_eq!(
        fixture.counts(),
        ["", ""],
        "the result's cell falls through to the general row"
    );
}

#[test]
fn q2247_iwn_006_rows_without_opening_match_after_a_change() {
    for rows in [
        "{when='', show='count', windows=['item_service'], hide_at_most=0},",
        "{when='', show='count', windows=['item_service'], hide_at_most=0, opening=false},",
    ] {
        let mut fixture = Fixture::open(rows);
        assert_eq!(fixture.counts(), ["1", "2"], "{rows}");
        fixture.stage(TWO);
        assert_eq!(fixture.counts(), ["1", "1"], "{rows}: the row still matches");
        fixture.click("btn_cancel");
        fixture.stage(ONE);
        fixture.perform();
        fixture.click("area_upgrade");
        assert_eq!(fixture.counts(), ["", "1"], "{rows}: after a service result");
    }
}

// ISV-080, IWN-011 (Q-2608): roles with the same `same_divisor` and `same_modulus` are tested together, as an accessory
// compound's three accessories are: an input agrees with every staged input of those roles, not only its own role's.
// A role with the same divisor but another modulus is tested apart.
const COMPOUND: &str = r#"
[[row]]
id = 1
key = "fixture_exchange"
inputs = [
    { role = 0, key = "first", slots = 1, required = 1, accept = "true", same_divisor = 100, same_modulus = 10 },
    { role = 1, key = "second", slots = 1, required = 1, accept = "true", same_divisor = 100, same_modulus = 10 },
    { role = 2, key = "third", slots = 1, required = 1, accept = "true", same_divisor = 100, same_modulus = 10 },
    { role = 3, key = "charm", slots = 1, required = 0, accept = "true", same_divisor = 100, same_modulus = 7 },
]
outcomes = [{ id = 1, key = "done", animation = "none" }]
"#;

#[test]
fn q2608_isv_080_roles_with_the_same_test_agree_with_each_other() {
    let item = |serial, number| ItemInst {
        item: number,
        ..stack(serial, 1)
    };
    let mut fixture = Fixture::open_service(
        COMPOUND,
        "",
        &[
            ((1, 0), item(1, 1203)),
            ((1, 1), item(2, 1213)),
            ((1, 2), item(3, 1214)),
            ((1, 3), item(4, 1303)),
        ],
    );
    assert!(fixture.stage_in((1, 0), 0));
    assert!(
        fixture.stage_in((1, 1), 1),
        "the same quotient and remainder in another role of the group is accepted"
    );
    assert!(
        !fixture.stage_in((1, 2), 2),
        "a remainder that differs from the other roles' inputs is refused"
    );
    assert!(
        !fixture.stage_in((1, 3), 2),
        "a quotient that differs from the other roles' inputs is refused"
    );
    assert!(
        fixture.stage_in((1, 2), 3),
        "a role with another modulus is tested apart"
    );
}
