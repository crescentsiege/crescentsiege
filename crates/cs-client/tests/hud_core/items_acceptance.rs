//! Headless item information through the normal UI frame and the scripted world port.

use cs_client::session::messages::{
    InventoryReason, ItemCode, ItemInst, ItemSlot, NpcWindow, Pos, ShopEntry, SlotChange, StatValue,
};
use cs_formats::{
    layout::NodeKind,
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_profile::{Entry, MANIFEST_ID, ProfileSource, ValueType};

use super::*;

const BAG: Pos = Pos { area: 1, index: 0 };
const WORN: Pos = Pos { area: 0, index: 0 };
const ITEM: u32 = 400;

fn test_layout(rect: Rect, children: &[(&str, Rect, &str)]) -> String {
    let mut layout = format!("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect={rect:?}\n");
    for (name, rect, body) in children {
        use std::fmt::Write;
        writeln!(layout, "[[root.children]]\nid={name:?}\nrect={rect:?}\n{body}").unwrap();
    }
    layout
}

fn locale() -> &'static str {
    r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy?"
"items.count.quantity" = "Quantity"
"items.name_fixture" = "Traveler's gear"
"items.stat_base" = "{stat.power.base:int}"
"items.stat_bonus" = "{stat.power.bonus:int}"
"items.stat_total" = "{stat.power:int}"
"items.stat_pair" = "{stat.power.base:int}(+{stat.power.bonus:int})"
"items.stat_missing" = "{stat.missing:int}"
"items.stat_title" = "Power|Increases force"
"items.stat_warning" = "Ready to raise a stat"
"items.points_box" = "No points left"
"items.repair.title" = "Repair"
"items.repair.max" = "Maximum {durability_max:int}"
"items.repair.current" = "Current {durability:int}"
"items.repair.price" = "Price {repair_price:int}"
"items.repair.cannot" = "Cannot repair"
"items.fixture_context" = "Context {ctx}"
"items.fixture_buy" = "Quote {buy_price:int} ({currency})"
"items.fixture_tail" = "Tail"
"#
}

fn win(source: &mut MemorySource, name: &str, rect: Rect, children: &[(&str, Rect, &str)]) {
    source.insert(format!("ui/hud/{name}.cslayout"), test_layout(rect, children));
}

const LABEL: &str = "kind='text'\nfont={role='ui', size=11}\ncolour=0xFFB0B0B0";
const BUTTON: &str = "kind='button'";
const IMAGE: &str = "kind='image'";

fn fixture_source(with_items: bool, config: &str) -> MemorySource {
    let mut source = fixture::source(fixture::HUD, false).unwrap();
    source.insert(
        MANIFEST_ID,
        "name='test-info'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects']\n",
    );
    source.insert(
        "fonts/hud-fixture.ttf",
        include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let mut registry =
        String::from_utf8(source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    for name in [
        "status_page",
        "other_page",
        "item_info",
        "repair_tip",
        "durability",
        "shop",
    ] {
        registry += &format!("\n[{name}]\nlayout='ui/hud/{name}.cslayout'\n");
    }
    source.insert(registry_id, registry);
    win(
        &mut source,
        "status",
        [0, 0, 180, 58],
        &[
            ("tab_stats", [0, 0, 45, 25], BUTTON),
            ("tab_other", [50, 0, 95, 25], BUTTON),
            ("tab_stats_active", [0, 0, 45, 25], BUTTON),
            ("btn_close", [140, 0, 170, 25], BUTTON),
        ],
    );
    win(
        &mut source,
        "status_page",
        [400, 460, 620, 650],
        &[
            ("base", [0, 0, 60, 20], LABEL),
            ("bonus", [0, 20, 60, 40], LABEL),
            ("total", [0, 40, 60, 60], LABEL),
            ("pair", [0, 60, 60, 80], LABEL),
            ("missing", [0, 80, 60, 100], LABEL),
            ("title", [75, 40, 130, 60], LABEL),
            ("raise", [135, 40, 170, 60], BUTTON),
            ("shown_title", [75, 80, 130, 100], LABEL),
            ("hidden_title", [75, 100, 130, 120], LABEL),
        ],
    );
    win(&mut source, "other_page", [400, 460, 620, 650], &[]);
    win(
        &mut source,
        "inventory",
        [0, 0, 160, 140],
        &[
            ("inv_worn_0", [15, 30, 45, 65], "kind='area'\narea_kind='cells'"),
            ("inv_bag_0", [55, 30, 85, 65], "kind='area'\narea_kind='cells'"),
            ("inv_bag_1", [95, 30, 125, 65], "kind='area'\narea_kind='cells'"),
        ],
    );
    win(
        &mut source,
        "shop",
        [725, 300, 850, 450],
        &[("shop_0", [15, 30, 45, 65], "kind='area'\narea_kind='cells'")],
    );
    let names: Vec<_> = (0..40).map(|index| format!("string_{index}")).collect();
    let mut lines = vec![("mins", [0, 0, 140, 140], IMAGE)];
    lines.extend(names.iter().enumerate().map(|(index, name)| {
        let top = index as i32 * 20 + 3;
        (name.as_str(), [4, top, 100, top + 17], LABEL)
    }));
    win(&mut source, "item_info", [0, 0, 140, 900], &lines);
    win(
        &mut source,
        "repair_tip",
        [0, 0, 130, 90],
        &[
            ("string_title", [4, 4, 110, 21], LABEL),
            ("string_dur_max", [4, 21, 110, 38], LABEL),
            ("string_dur_current", [4, 38, 110, 55], LABEL),
            ("string_repairgold", [4, 55, 110, 72], LABEL),
        ],
    );
    win(
        &mut source,
        "durability",
        [10, 540, 90, 620],
        &[
            ("durability_check_base", [0, 0, 80, 80], IMAGE),
            ("part_one", [0, 0, 24, 24], IMAGE),
            ("part_two", [25, 0, 50, 24], IMAGE),
        ],
    );

    let bindings_id = "profile/controls/bindings.toml";
    let mut bindings =
        String::from_utf8(source.read(bindings_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    for (key, action) in [("KeyH", "status"), ("KeyB", "inventory"), ("KeyP", "shop")] {
        bindings += &format!("\n[[bind]]\naction='window:{action}'\nkeys=['{key}']\n");
    }
    source.insert(bindings_id, bindings);
    source.insert("profile/ui/items.toml", config);
    source.insert("strings/en/items.toml", locale());
    let tables = engine::engine_tables().unwrap();
    let mut stats = TableBuilder::new(tables.get("stats").unwrap());
    for (id, key, bonus) in [
        (1u32, "power", Some(2u16)),
        (2, "extra_power", None),
        (3, "free_stat_points", None),
        (4, "missing", None),
        (5, "title", None),
        (6, "national_points", None),
    ] {
        let row = RowInput::new(()).with("id", id).with("key", key);
        stats.push_row(if let Some(bonus) = bonus {
            row.with("bonus", bonus)
        } else {
            row
        });
    }
    source.insert("tables/stats.cstbl", stats.finish(&NoResolver).unwrap().bytes());
    if with_items {
        let mut items = TableBuilder::new(tables.get("items").unwrap());
        items.push_row(
            RowInput::new(())
                .with("id", ITEM)
                .with("name", "items.name_fixture")
                .with("category", "armour")
                .with("price", 1000u64)
                .with("grade", 3u8)
                .with("durability_max", 100u32),
        );
        items.push_row(
            RowInput::new(())
                .with("id", ITEM + 1)
                .with("name", "items.name_fixture")
                .with("category", "other"),
        );
        source.insert("tables/items.cstbl", items.finish(&NoResolver).unwrap().bytes());
    }
    source
}

fn stats(values: &[(u16, i32)]) -> ServerMessage {
    ServerMessage::SelfStats {
        hp: 25,
        hp_max: 100,
        mp: 10,
        mp_max: 40,
        experience: 110,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
        stats: values
            .iter()
            .map(|&(id, value)| StatValue { id, value })
            .collect(),
    }
}

fn instance(pos: Pos, serial: u64, durability: u32) -> ItemSlot {
    ItemSlot {
        pos,
        inst: ItemInst {
            item: ITEM,
            serial,
            count: 1,
            durability,
            state: 0,
            expires: None,
            props: vec![],
        },
    }
}

fn inventory(durability: u32) -> ServerMessage {
    let mut unrepairable = instance(Pos { area: 1, index: 1 }, 13, 0);
    unrepairable.inst.item += 1;
    ServerMessage::Inventory {
        money: 100,
        weight: 9,
        capacity: 100,
        areas: vec![],
        slots: vec![
            instance(BAG, 11, 80),
            instance(WORN, 12, durability),
            unrepairable,
        ],
    }
}

fn patch_worn(inst: Option<ItemInst>) -> ServerMessage {
    ServerMessage::InventoryUpdate {
        reason: InventoryReason::Wear,
        changes: vec![SlotChange { pos: WORN, inst }],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    }
}

fn label<'a>(session: &'a Session, window: &str, node: &str) -> &'a str {
    session.node(window, &[node]).text.as_deref().unwrap_or_default()
}

fn colour(session: &Session, window: &str, node: &str) -> u32 {
    let NodeKind::Text(text) = &session.node(window, &[node]).kind else {
        panic!("expected a text control")
    };
    text.colour
}

fn hover(session: &mut Session, window: &str, node: &str) {
    let [l, t, r, b] = session.node(window, &[node]).rect;
    session
        .front()
        .queue_input(InputEvent::CursorMoved(CursorPosition {
            x: f64::from((l + r) / 2),
            y: f64::from((t + b) / 2),
        }));
    session.advance(1);
}

#[test]
fn t_iwn_05_status_tabs_pairs_titles_and_spend_lock() {
    let mut source = fixture_source(
        false,
        r#"
[iwn.status]
tabs=[{control='tab_stats',active='tab_stats_active',window='status_page'},{control='tab_other',window='other_page'}]
lines=[
  {control='base',text='items.stat_base'},
  {control='bonus',text='items.stat_bonus'},
  {control='total',text='items.stat_total'},
  {control='pair',text=[{when='stat.power.bonus > 0',text='items.stat_pair'},{when='true',text='items.stat_base'}],
   colours=[{when='stat.power.bonus > 0',colour=0xFFAABBCC}]},
  {control='missing',text='items.stat_missing'},
]
titles=[{control='title',tooltip='items.stat_title',when='class = 9',colour=0xFFFF9900}]
raise=[{control='raise',stat='power'}]
warnings=[{when='stat.free_stat_points > 0',text='items.stat_warning'}]
"#,
    );
    let mut schema = engine::profile_schema().unwrap();
    // The fixture publishes the ISV-150 selector before engine #9 lands.
    if schema.entry("stats.points_stat").is_none() {
        schema
            .register(Entry::binding(
                "stats.points_stat",
                ValueType::string(32),
                "free_stat_points",
                "Stat point selector",
            ))
            .unwrap();
    } else {
        source.insert(MANIFEST_ID, "name='test-info'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','items']\n");
        source.insert("profile/items.toml", "[stats]\npoints_stat='free_stat_points'\n");
    }
    let request = ClientMessage::SpendStatPoint {
        seq: 0,
        stat: 1,
        points: 1,
    };
    let script = WorldScript::new(OWN)
        .at(0, stats(&[(1, 12), (2, 3), (3, 1)]))
        .on_send(
            request.clone(),
            [
                (
                    1,
                    ServerMessage::ItemResult {
                        seq: 99,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
                (30, stats(&[(1, 13), (2, 0), (3, 0)])),
                (
                    31,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        );
    let mut session = Session::with_schema(&source, script, "en", schema);
    session.key(KeyCode::KeyH);
    assert!(session.window("status_page").visible());
    assert!(session.node("status", &["tab_stats"]).hidden);
    assert!(!session.node("status", &["tab_stats_active"]).hidden);
    for (node, text) in [
        ("base", "12"),
        ("bonus", "3"),
        ("total", "15"),
        ("pair", "12(+3)"),
        ("missing", "0"),
    ] {
        assert_eq!(label(&session, "status_page", node), text);
    }
    assert_eq!(colour(&session, "status_page", "pair"), 0xffaa_bbcc);
    assert_eq!(colour(&session, "status_page", "title"), 0xffff_9900);
    assert_eq!(
        session.node("status_page", &["raise"]).button_visual,
        ButtonVisual::Blinking
    );

    hover(&mut session, "status_page", "title");
    assert_eq!(label(&session, "item_info", "string_0"), "Power");
    assert_eq!(label(&session, "item_info", "string_1"), "  Increases force");
    // UIS-020: give the page a frame to take the mouse after the cursor leaves it.
    hover(&mut session, "status", "tab_other");
    session.button("status", &["tab_other"]);
    assert!(session.window("other_page").visible());
    assert!(!session.window("status_page").visible());
    session.button("status", &["tab_stats"]);
    assert!(session.window("status_page").visible());
    assert!(!session.window("other_page").visible());

    session.button("status_page", &["raise"]);
    assert!(session.node("status_page", &["raise"]).disabled);
    session.button("status_page", &["raise"]);
    let spends = session
        .recording
        .messages()
        .into_iter()
        .filter_map(|record| {
            matches!(record.message, ClientMessage::SpendStatPoint { .. }).then_some(record.message)
        })
        .collect::<Vec<_>>();
    assert_eq!(spends, [request]);
    assert!(session.node("status_page", &["raise"]).disabled);
    session.advance(22);
    assert_eq!(label(&session, "status_page", "pair"), "13");
    assert_eq!(colour(&session, "status_page", "pair"), 0xffb0_b0b0);
    assert!(session.node("status_page", &["raise"]).hidden);
    assert!(!session.node("status_page", &["raise"]).disabled);
    let lines = session.front().hud().unwrap().lines();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.text == "Ready to raise a stat")
            .count(),
        1
    );

    // UIS-020 also applies when moving from the raise button to the frame's close button.
    hover(&mut session, "status", "btn_close");
    session.button("status", &["btn_close"]);
    assert!(!session.window("status").visible());
    assert!(!session.window("status_page").visible());
}

// IWN-032 (Q-2056): a `show` row draws its control only while `when` holds, never recolours it, and with no
// tooltip shows none on hover.
#[test]
fn q2056_show_titles_draw_only_while_their_test_holds_without_recolour_or_tooltip() {
    let source = fixture_source(
        false,
        r#"
[iwn.status]
tabs=[{control='tab_stats',active='tab_stats_active',window='status_page'},{control='tab_other',window='other_page'}]
titles=[
  {control='shown_title',when='class = 9',show=true},
  {control='hidden_title',when='class = 8',show=true},
  {control='title',tooltip='items.stat_title',when='class = 8',colour=0xFFFF9900},
]
"#,
    );
    let mut session = Session::new(&source, WorldScript::new(OWN).at(0, stats(&[(1, 12)])));
    session.key(KeyCode::KeyH);
    assert!(session.window("status_page").visible());
    assert!(!session.node("status_page", &["shown_title"]).hidden);
    assert!(session.node("status_page", &["hidden_title"]).hidden);
    // Neither a shown row nor a recolouring row whose test fails changes the layout's colour.
    assert_eq!(colour(&session, "status_page", "shown_title"), 0xffb0_b0b0);
    assert_eq!(colour(&session, "status_page", "title"), 0xffb0_b0b0);
    hover(&mut session, "status_page", "shown_title");
    assert!(!session.window("item_info").visible());
}

const POINTS_BOX: &str = "No points left";

/// A T-IWN-05 source whose warnings are `rows`, with `wkc.zone_rule_not = [4]`.
fn warning_source(rows: &str) -> MemorySource {
    let mut source = fixture_source(false, &format!("[iwn.status]\nwarnings=[{rows}]\n"));
    source.insert(
        MANIFEST_ID,
        "name='test-info'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc']\n",
    );
    source.insert("profile/wkc.toml", "zone_rule_not=[4]\n");
    source
}

/// The open warning boxes with `POINTS_BOX`, checked against the shown UIS-051 boxes.
fn points_boxes(session: &Session) -> usize {
    let front = &session.host.front;
    let posted = front
        .state()
        .boxes
        .iter()
        .filter(|posted| posted.text == POINTS_BOX)
        .count();
    let shown = front
        .ui
        .messages
        .visible()
        .filter(|message| message.request().text == POINTS_BOX)
        .count();
    assert_eq!(posted, shown);
    posted
}

fn answer_points_box(session: &mut Session) {
    let posted = session.host.front.state().boxes;
    let posted = posted.iter().find(|posted| posted.text == POINTS_BOX).unwrap();
    assert_eq!(posted.style, cs_profile::engine::front::MessageStyle::Ok);
    let role = posted.role.clone();
    session.front().queue_action(ScreenAction::BoxAnswer {
        role,
        answer: BoxAnswer::Ok,
        text: None,
    });
    session.advance(1);
    assert_eq!(points_boxes(session), 0);
}

fn zone_rule(hostility: Option<u8>) -> ServerMessage {
    ServerMessage::ZoneRules {
        zone: 14,
        hostility,
        trade_other_nations: false,
        talk_other_nations: false,
        tax_percent: 0,
        flags: 0,
    }
}

#[test]
fn t_iwn_05_warning_box_returns_on_entry_level_class_and_named_stat_changes() {
    let source = warning_source(
        "{when='stat.national_points <= 0',text='items.points_box',box=true,zone_rule_not=true}",
    );
    let class = |class| ServerMessage::ClassChanged { id: OWN, class };
    let mut script = WorldScript::new(OWN).at(0, spawn());
    for (action, messages) in [
        (1, vec![level(OWN, 8, Some((0, 1000)))]),
        (
            2,
            vec![level(OWN, 9, Some((0, 1000))), level(OWN, 10, Some((0, 1000)))],
        ),
        (3, vec![class(10)]),
        (4, vec![level(OTHER, 9, None)]),
        (5, vec![zone_rule(Some(4)), level(OWN, 11, Some((0, 1000)))]),
        (6, vec![class(11)]),
        (7, vec![zone_rule(None), stats(&[(6, 5)])]),
        (8, vec![level(OWN, 12, Some((0, 1000))), class(12)]),
        (9, vec![stats(&[(6, 0)])]),
        (10, vec![stats(&[(6, 0), (1, 4)])]),
    ] {
        script = reply(script, action, messages);
    }
    let mut session = Session::new(&source, script);
    // Entering the world with no points opens one OK box.
    assert_eq!(points_boxes(&session), 1);
    answer_points_box(&mut session);
    // After OK, a level-up opens it again.
    session.trigger(1);
    assert_eq!(points_boxes(&session), 1);
    // Two level-ups while it is open leave one box.
    session.trigger(2);
    assert_eq!(points_boxes(&session), 1);
    answer_points_box(&mut session);
    session.trigger(3);
    assert_eq!(points_boxes(&session), 1, "an own ClassChanged tests the row");
    answer_points_box(&mut session);
    session.trigger(4);
    assert_eq!(
        points_boxes(&session),
        0,
        "another player's level change does not"
    );
    // In a zone whose rule is excluded, neither event opens a box.
    session.trigger(5);
    assert_eq!(points_boxes(&session), 0);
    session.trigger(6);
    assert_eq!(points_boxes(&session), 0);
    // With 5 points nothing opens.
    session.trigger(7);
    assert_eq!(points_boxes(&session), 0);
    session.trigger(8);
    assert_eq!(points_boxes(&session), 0);
    // A SelfStats that changes the named stat tests the row; one that leaves it alone does not.
    session.trigger(9);
    assert_eq!(points_boxes(&session), 1);
    answer_points_box(&mut session);
    session.trigger(10);
    assert_eq!(points_boxes(&session), 0);
}

/// The zero-points row as a box, as MAP-408 writes it (Q-1600).
const POINTS_ROW: &str =
    "{when='stat.national_points <= 0',text='items.points_box',box=true,zone_rule_not=true}";

/// IWN-033: the entry test runs on the first world frame, before any input or interaction.
#[test]
fn iwn_033_entry_box_opens_on_the_first_world_frame_without_input() {
    let source = warning_source(POINTS_ROW);
    let script = WorldScript::new(OWN).at(0, spawn());
    // Stops on the first frame whose screen is the world; nothing is queued after the start.
    let session = Session::at_world(&source, script, "en", engine::profile_schema().unwrap());
    assert_eq!(session.host.front.screen(), Screen::World);
    assert_eq!(points_boxes(&session), 1);
}

/// IWN-033: once answered, the entry box stays closed on later frames until an event tests the row
/// again; while it is open, later frames add no second box.
#[test]
fn iwn_033_entry_box_does_not_return_without_a_trigger() {
    let source = warning_source(POINTS_ROW);
    let script = reply(
        WorldScript::new(OWN).at(0, spawn()),
        1,
        vec![level(OTHER, 9, None), stats(&[(1, 4)])],
    );
    let mut session = Session::new(&source, script);
    session.advance(20);
    assert_eq!(points_boxes(&session), 1);
    assert_eq!(session.host.front.state().boxes.len(), 1);
    answer_points_box(&mut session);
    session.advance(20);
    assert_eq!(points_boxes(&session), 0);
    // Another player's level change and a stat the row does not name are no test.
    session.trigger(1);
    session.advance(20);
    assert_eq!(points_boxes(&session), 0);
}

/// IWN-033: a `SelfStats` that changes the stat a row's `when` names tests the row again; one that
/// repeats its value does not.
#[test]
fn iwn_033_self_stats_changing_the_named_stat_tests_the_row() {
    let source = warning_source(POINTS_ROW);
    let mut script = WorldScript::new(OWN).at(0, spawn());
    for (action, messages) in [
        (1, vec![stats(&[(6, 3)])]),
        (2, vec![stats(&[(6, 0)])]),
        (3, vec![stats(&[(6, 0)])]),
    ] {
        script = reply(script, action, messages);
    }
    let mut session = Session::new(&source, script);
    answer_points_box(&mut session);
    // The named stat changes, but the condition does not hold.
    session.trigger(1);
    assert_eq!(points_boxes(&session), 0);
    // It changes back to 0: the row is tested and holds.
    session.trigger(2);
    assert_eq!(points_boxes(&session), 1);
    answer_points_box(&mut session);
    // The same value again is no change.
    session.trigger(3);
    session.advance(5);
    assert_eq!(points_boxes(&session), 0);
}

#[test]
fn t_iwn_05_warning_line_fires_again_on_each_qualifying_event() {
    let source = warning_source("{when='stat.free_stat_points > 0',text='items.stat_warning'}");
    let mut script = WorldScript::new(OWN);
    for (action, messages) in [
        (1, vec![stats(&[(3, 1)])]),
        (2, vec![level(OWN, 8, Some((0, 1000)))]),
        (3, vec![stats(&[(3, 1), (1, 4)])]),
        (4, vec![stats(&[(3, 2)])]),
    ] {
        script = reply(script, action, messages);
    }
    let mut session = Session::new(&source, script);
    let warnings = |session: &Session| {
        session
            .lines()
            .iter()
            .filter(|line| line.text == "Ready to raise a stat")
            .count()
    };
    assert_eq!(warnings(&session), 0);
    session.trigger(1);
    assert_eq!(warnings(&session), 1);
    assert!(session.host.front.state().boxes.is_empty());
    session.trigger(2);
    assert_eq!(
        warnings(&session),
        2,
        "the line is printed again on the next level change"
    );
    session.trigger(3);
    assert_eq!(
        warnings(&session),
        2,
        "an unchanged named stat does not test the row"
    );
    session.trigger(4);
    assert_eq!(warnings(&session), 3);
}

const TOGGLE: &str = "kind='button'\nmode='toggle'";

/// UIS-030A (#234): status tabs authored as toggles, one of them with a second button, clicked in turn, back and forth
/// and twice on one, the shown second button included. After each click, on the click's frame, a frame with the cursor
/// still on the tab and one with it away, exactly the selected tab without a second button is checked and drawn
/// pressed and every other one cleared and drawn normal; of the pair, the shown button is the selection and neither is
/// checked or drawn pressed.
#[test]
fn uis_030a_234_toggle_status_tabs_show_only_the_selected_one_pressed() {
    let mut source = fixture_source(
        false,
        "[iwn.status]\ntabs=[{control='tab_one',active='tab_one_active',window='status_page'},\
         {control='tab_two',window='other_page'},{control='tab_three',window='third_page'}]\n",
    );
    win(
        &mut source,
        "status",
        [0, 0, 180, 58],
        &[
            ("tab_one", [0, 0, 45, 25], TOGGLE),
            ("tab_two", [50, 0, 95, 25], TOGGLE),
            ("tab_three", [100, 0, 135, 25], TOGGLE),
            ("tab_one_active", [0, 0, 45, 25], TOGGLE),
            ("btn_close", [140, 0, 170, 25], BUTTON),
        ],
    );
    win(&mut source, "third_page", [400, 460, 620, 650], &[]);
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let mut registry =
        String::from_utf8(source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    register(&mut registry, "third_page", "layout='ui/hud/third_page.cslayout'");
    source.insert(registry_id, registry);
    let mut session = Session::new(&source, WorldScript::new(OWN));
    session.key(KeyCode::KeyH);
    session.advance(5);
    assert!(session.window("status_page").visible());

    let centre = |session: &Session, tab: &str| {
        let [l, t, r, b] = session.node("status", &[tab]).rect;
        [(l + r) / 2, (t + b) / 2]
    };
    let [left, _, _, bottom] = session.window("status").rect();
    let away = [left + 5, bottom - 5];
    let move_to = |session: &mut Session, [x, y]: [i32; 2]| {
        let [x, y] = [x, y].map(f64::from);
        session
            .front()
            .queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        session.advance(1);
    };
    let state = |session: &Session, tab: &str| {
        let node = session.node("status", &[tab]);
        let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
        (node.hidden, checked, node.button_visual)
    };
    let pages = [
        ("tab_one", "status_page"),
        ("tab_two", "other_page"),
        ("tab_three", "third_page"),
    ];
    for (step, click) in [
        "tab_two",
        "tab_three",
        "tab_two",
        "tab_two",
        "tab_one",
        "tab_one_active",
        "tab_one_active",
        "tab_three",
        "tab_one",
        "tab_two",
    ]
    .into_iter()
    .enumerate()
    {
        let chosen = click.trim_end_matches("_active");
        let point = centre(&session, click);
        move_to(&mut session, point);
        session.mouse(point, ButtonState::Pressed);
        for frame in ["click", "on", "away"] {
            match frame {
                "click" => session.mouse(point, ButtonState::Released),
                "on" => move_to(&mut session, point),
                _ => move_to(&mut session, away),
            }
            let step = format!("click {step} on {click}, {frame}");
            for (tab, page) in pages {
                // A page is created the first time its tab is selected.
                let ui = &session.host.front.ui.windows;
                let visible = ui
                    .named_window(page)
                    .and_then(|id| ui.window(id))
                    .is_some_and(|window| window.visible());
                assert_eq!(visible, tab == chosen, "{step}: {page}");
            }
            for tab in ["tab_two", "tab_three"] {
                let down = tab == chosen;
                let visual = if down {
                    ButtonVisual::Pressed
                } else {
                    ButtonVisual::Normal
                };
                assert_eq!(state(&session, tab), (false, down, visual), "{step}: {tab}");
            }
            // The pair: the second button shows while its tab is selected; neither is checked or drawn pressed.
            let one = chosen == "tab_one";
            for (tab, shown) in [("tab_one", !one), ("tab_one_active", one)] {
                let (hidden, checked, visual) = state(&session, tab);
                assert_eq!((hidden, checked), (!shown, false), "{step}: {tab}");
                if shown {
                    assert_ne!(visual, ButtonVisual::Pressed, "{step}: {tab}");
                }
            }
        }
    }
}

/// Replace (or add) a window's registry section.
fn register(registry: &mut String, name: &str, body: &str) {
    let header = format!("[{name}]\n");
    let at = if registry.starts_with(&header) {
        Some(0)
    } else {
        registry.find(&format!("\n{header}")).map(|at| at + 1)
    };
    if let Some(start) = at {
        let body = start + header.len();
        let end = registry[body..]
            .find("\n[")
            .map_or(registry.len(), |end| body + end + 1);
        registry.replace_range(start..end, "");
    }
    *registry += &format!("\n{header}{body}\n");
}

/// TST-044 (spec#228, IWN-030, MAP-402): the frame's pages sit at the frame's origin plus the
/// page root's origin in the frame's file coordinates, below the tab row, on every frame of the
/// slide and after every tab change, through `status.rs` (`pages` and `select_m11_tab`).
#[test]
fn tst_044_status_pages_stay_below_the_tab_row_through_the_slide() {
    // The frame's file coordinates: tab row at y 28 to 53, the pages' roots at y 53.
    const FRAME: Rect = [0, 0, 220, 300];
    const PAGE: Rect = [0, 53, 220, 293];
    const OFFSET: [i32; 2] = [0, 53];
    let mut source = fixture_source(
        false,
        "[iwn.status]\ntabs=[{control='tab_stats',window='status_page'},{control='tab_friends',window='friends'}]\n",
    );
    win(
        &mut source,
        "status",
        FRAME,
        &[
            ("tab_stats", [10, 28, 60, 53], BUTTON),
            ("tab_friends", [60, 28, 110, 53], BUTTON),
            ("btn_clan", [110, 28, 160, 53], BUTTON),
            ("btn_close", [190, 4, 214, 24], BUTTON),
        ],
    );
    for page in ["status_page", "friends", "clan"] {
        win(&mut source, page, PAGE, &[("line", [10, 10, 70, 30], LABEL)]);
    }
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let mut registry =
        String::from_utf8(source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    register(
        &mut registry,
        "status",
        "layout='ui/hud/status.cslayout'\nplace={anchor={edge='top-left',offset=[0,90]}}\n\
         slide={from='left',speed=1200,min_step=2}",
    );
    // The page's origin is the frame's origin + OFFSET. MAP-402 (Q-1561) writes this as
    // `top-left`, offset OFFSET, but the engine's LAY-041 `after` rule (`placement::anchored`)
    // puts a top-* anchor above its reference and a bottom-* anchor below it, as the legacy chat
    // and task bar anchors need. Until the two are reconciled the fixture states the same origin
    // from the frame's bottom.
    let place = format!(
        "place={{anchor={{edge='bottom-left',offset=[{},{}],after='status'}}}}",
        OFFSET[0],
        OFFSET[1] - FRAME[3]
    );
    for page in ["status_page", "friends", "clan"] {
        register(
            &mut registry,
            page,
            &format!("layout='ui/hud/{page}.cslayout'\n{place}"),
        );
    }
    source.insert(registry_id, registry);
    let bindings_id = "profile/controls/bindings.toml";
    let mut bindings =
        String::from_utf8(source.read(bindings_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    bindings += "\n[[bind]]\naction='window:clan'\nkeys=['KeyK']\n";
    source.insert(bindings_id, bindings);
    let mut session = Session::new(&source, WorldScript::new(OWN));

    // The page's root and its control are the frame's origin + OFFSET (+ the control's place).
    let attached = |session: &Session, page: &str| {
        let [x, y, _, _] = session.window("status").rect();
        let origin = [x + OFFSET[0], y + OFFSET[1]];
        let size = [PAGE[2] - PAGE[0], PAGE[3] - PAGE[1]];
        assert!(session.window(page).visible(), "{page} is shown");
        assert_eq!(
            session.window(page).rect(),
            [origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]],
            "{page} at the frame's origin + {OFFSET:?}"
        );
        assert_eq!(
            session.node(page, &["line"]).rect,
            [origin[0] + 10, origin[1] + 10, origin[0] + 70, origin[1] + 30]
        );
        let tabs = session.node("status", &["tab_stats"]).rect;
        assert_eq!(tabs[3], origin[1], "{page} starts where the tab row ends");
    };
    // Every frame of a slide, until the frame rests; returns the frame positions seen.
    let slide = |session: &mut Session, page: &str| {
        let mut seen = Vec::new();
        while session.window("status").sliding() {
            attached(session, page);
            seen.push(session.window("status").rect()[0]);
            session.advance(1);
            assert!(seen.len() < 100, "the slide ends");
        }
        attached(session, page);
        seen
    };

    session.key(KeyCode::KeyH);
    let seen = slide(&mut session, "status_page");
    assert!(
        seen.len() >= 3 && seen[0] < 0,
        "the page followed the slide: {seen:?}"
    );
    assert_eq!(session.window("status").rect(), [0, 90, 220, 390]);
    assert_eq!(session.window("status_page").rect()[1], 143);

    session.button("status", &["tab_friends"]);
    assert!(!session.window("status_page").visible());
    attached(&session, "friends");
    // CSC-020: the clan tab goes through `select_m11_tab`.
    session.button("status", &["btn_clan"]);
    assert!(!session.window("friends").visible());
    attached(&session, "clan");
    session.button("status", &["tab_stats"]);
    attached(&session, "status_page");

    // Closing slides the frame out with its page.
    session.button("status", &["btn_close"]);
    assert!(session.window("status").sliding());
    while session.window("status").visible() {
        if session.window("status_page").visible() {
            attached(&session, "status_page");
        }
        session.advance(1);
    }
    assert!(!session.window("status_page").visible());

    // Opening on the clan page places it through `select_m11_tab` and follows the slide.
    session.key(KeyCode::KeyK);
    assert!(session.window("clan").visible());
    let seen = slide(&mut session, "clan");
    assert!(
        seen.len() >= 3 && seen[0] < 0,
        "the clan page followed the slide: {seen:?}"
    );
    session.button("status", &["tab_friends"]);
    attached(&session, "friends");
}

#[test]
fn t_iwn_06_live_item_quote_and_repair_tooltips() {
    let source = fixture_source(
        true,
        r#"
[tooltip]
fixed_lines=true
lines=[
  {text='{name}',style='title'},
  {when='ctx = inventory',text='Durability {durability:int}',colours=[{when='player.title overlaps grade',colour=0xff11aa22},{when='default',colour=0xffccdd00}]},
  {when='ctx = shop_buy',text='items.fixture_buy'},
  {rule=true},
  {text='items.fixture_tail',tail=true},
]
"#,
    );
    let script = WorldScript::new(OWN)
        .at(0, inventory(20))
        .at(0, stats(&[(5, 2)]))
        .on_send(
            ClientMessage::Emote { action: 71 },
            [(
                0,
                ServerMessage::RepairOpen {
                    npc: OTHER,
                    price_percent: 100,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 72 },
            [(
                0,
                ServerMessage::ShopOpen {
                    npc: OTHER,
                    shop: 9,
                    currency: 0,
                    tax_percent: 50,
                    pages: 1,
                    page_size: 4,
                    entries: vec![ShopEntry {
                        item: ITEM,
                        page: 0,
                        place: 0,
                        price: 777,
                        stock: None,
                    }],
                    grant: None,
                },
            )],
        );
    let mut session = Session::new(&source, script);
    session.key(KeyCode::KeyB);
    hover(&mut session, "inventory", "inv_worn_0");
    assert_eq!(label(&session, "item_info", "string_0"), "Traveler's gear");
    assert_eq!(label(&session, "item_info", "string_1"), "Durability 20");
    assert_eq!(colour(&session, "item_info", "string_1"), 0xff11_aa22);
    assert_eq!(label(&session, "item_info", "string_2"), "Tail");
    let [l, t, r, b] = session.window("item_info").rect();
    assert_eq!(b - t, 69);
    assert!(r - l > 42);
    hover(&mut session, "inventory", "inv_bag_0");
    assert_eq!(label(&session, "item_info", "string_1"), "Durability 80");

    session.trigger(71);
    hover(&mut session, "inventory", "inv_worn_0");
    assert!(!session.window("item_info").visible());
    assert_eq!(label(&session, "repair_tip", "string_dur_max"), "Maximum 100");
    assert_eq!(label(&session, "repair_tip", "string_dur_current"), "Current 20");
    assert_eq!(label(&session, "repair_tip", "string_repairgold"), "Price 400");
    assert_eq!(colour(&session, "repair_tip", "string_repairgold"), 0xffdd_0000);
    hover(&mut session, "inventory", "inv_bag_0");
    assert_eq!(label(&session, "repair_tip", "string_repairgold"), "Price 100");
    assert_eq!(colour(&session, "repair_tip", "string_repairgold"), 0xffff_ff00);
    hover(&mut session, "inventory", "inv_bag_1");
    assert_eq!(label(&session, "repair_tip", "string_title"), "Cannot repair");
    assert!(session.node("repair_tip", &["string_repairgold"]).hidden);

    // ShopOpen opens the shop window itself (IWN-062), so no key press is needed.
    session.trigger(72);
    assert!(session.window("shop").visible());
    hover(&mut session, "shop", "shop_0");
    assert!(!session.window("repair_tip").visible());
    assert_eq!(label(&session, "item_info", "string_1"), "Quote 777 (0)");
    session.front().queue_input(InputEvent::CursorLeft);
    session.advance(1);
    assert!(!session.window("item_info").visible());
}

// IWN-057, ISV-140 (Q-1965): with the package's shared `repair_price` rule, the live repair tooltip shows the rule's
// price, run with the server's inputs, where the default would show 400 and 100.
#[test]
fn t_iwn_06_live_repair_tooltip_runs_the_shared_repair_price() {
    let mut source = fixture_source(true, "");
    source.insert(
        MANIFEST_ID,
        "name='test-info'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects']\nrules=['repair_price']\n",
    );
    source.insert(
        "profile/rules/prices.luau",
        r#"
        return { repair_price = function(character, item, instance, price_percent)
            assert(character.money == 100 and item.price == 1000 and instance.item == item.id)
            return 7 * (item.durability_max - instance.durability) * price_percent // 100
        end }
        "#,
    );
    let script = WorldScript::new(OWN).at(0, inventory(20)).on_send(
        ClientMessage::Emote { action: 71 },
        [(
            0,
            ServerMessage::RepairOpen {
                npc: OTHER,
                price_percent: 100,
            },
        )],
    );
    let mut session = Session::new(&source, script);
    session.key(KeyCode::KeyB);
    session.trigger(71);
    hover(&mut session, "inventory", "inv_worn_0");
    assert_eq!(label(&session, "repair_tip", "string_repairgold"), "Price 560");
    hover(&mut session, "inventory", "inv_bag_0");
    assert_eq!(label(&session, "repair_tip", "string_repairgold"), "Price 140");
}

/// The `NpcWindowClose` requests of `window` the client has sent.
fn sent_closes(session: &Session, window: NpcWindow) -> usize {
    session
        .recording
        .messages()
        .into_iter()
        .filter(|record| {
            matches!(&record.message, ClientMessage::NpcWindowClose { window: sent, .. } if *sent == window)
        })
        .count()
}

/// The shown `item_info` lines, none while it is hidden.
fn info_lines(session: &Session) -> Vec<String> {
    if !session.window("item_info").visible() {
        return Vec::new();
    }
    (0..40)
        .map(|index| session.node("item_info", &[&format!("string_{index}")]))
        .filter(|node| !node.hidden)
        .filter_map(|node| node.text.clone())
        .filter(|text| !text.is_empty())
        .collect()
}

/// Whether a shown `item_info` line is `prefix` followed by a number: a quoted price.
fn quotes(session: &Session, prefix: &str) -> bool {
    info_lines(session).iter().any(|line| {
        line.strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// IWN-027: the live fixture in repair mode. The inventory has `btn_close`; an item's own tooltip is its name and
/// durability; action 71 brings `RepairOpen` from `OTHER` and action 73 the server's close of it. While the mode is
/// on, the worn item shows the repair tooltip, not its own.
fn repairing_session() -> Session {
    repairing_session_with("")
}

/// [`repairing_session`] with `config` before the tooltip rows of `profile/ui/items.toml`. The shop and a storage
/// window each show a bag cell `inv_bag_0` beside their own `shop_0` or `storage_0`; action 72 opens the shop and
/// action 74 the storage, both from `OTHER` (Q-2593).
fn repairing_session_with(config: &str) -> Session {
    let mut source = fixture_source(
        true,
        &format!(
            "{config}[tooltip]\nfixed_lines=true\nlines=[{{text='{{name}}',style='title'}},{{when='ctx = inventory',text='Durability {{durability:int}}'}}]\n"
        ),
    );
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let registry = String::from_utf8(source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap()
        + "\n[storage]\nlayout='ui/hud/storage.cslayout'\n";
    source.insert(registry_id, registry);
    for (name, own) in [("shop", "shop_0"), ("storage", "storage_0")] {
        win(
            &mut source,
            name,
            [725, 300, 850, 450],
            &[
                (own, [15, 30, 45, 65], "kind='area'\narea_kind='cells'"),
                ("inv_bag_0", [55, 30, 85, 65], "kind='area'\narea_kind='cells'"),
            ],
        );
    }
    win(
        &mut source,
        "inventory",
        [0, 0, 160, 140],
        &[
            ("inv_worn_0", [15, 30, 45, 65], "kind='area'\narea_kind='cells'"),
            ("inv_bag_0", [55, 30, 85, 65], "kind='area'\narea_kind='cells'"),
            ("inv_bag_1", [95, 30, 125, 65], "kind='area'\narea_kind='cells'"),
            ("btn_close", [130, 0, 158, 20], BUTTON),
        ],
    );
    let script = WorldScript::new(OWN)
        .at(0, inventory(20))
        .on_send(
            ClientMessage::Emote { action: 71 },
            [(
                0,
                ServerMessage::RepairOpen {
                    npc: OTHER,
                    price_percent: 100,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 73 },
            [(
                0,
                ServerMessage::NpcWindowClose {
                    npc: OTHER,
                    window: NpcWindow::Repair,
                    code: None,
                    detail: None,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 72 },
            [(
                0,
                ServerMessage::ShopOpen {
                    npc: OTHER,
                    shop: 9,
                    currency: 0,
                    tax_percent: 0,
                    pages: 1,
                    page_size: 4,
                    entries: vec![],
                    grant: None,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 74 },
            [(
                0,
                ServerMessage::StorageOpen {
                    npc: OTHER,
                    area: 2,
                    size: 8,
                    pages: 1,
                    money: 0,
                    slots: vec![],
                },
            )],
        );
    let mut session = Session::new(&source, script);
    session.trigger(71);
    assert!(session.window("inventory").visible());
    hover(&mut session, "inventory", "inv_worn_0");
    assert!(session.window("repair_tip").visible());
    assert_eq!(label(&session, "repair_tip", "string_repairgold"), "Price 400");
    assert!(!session.window("item_info").visible());
    session
}

/// IWN-027: once repair mode has ended, the bag opened again shows the worn item's own tooltip, not `repair_tip`.
fn assert_own_tooltips(session: &mut Session) {
    assert!(!session.window("inventory").visible());
    session.key(KeyCode::KeyB);
    assert!(session.window("inventory").visible());
    hover(session, "inventory", "inv_worn_0");
    assert!(!session.window("repair_tip").visible());
    assert_eq!(info_lines(session), ["Traveler's gear", "Durability 20"]);
}

/// IWN-027 (#242): `btn_close` ends repair mode and sends `NpcWindowClose { repair }`; the bag then shows the items'
/// own tooltips.
#[test]
fn iwn_027_the_close_button_ends_repair_mode_and_the_bag_shows_item_tooltips() {
    let mut session = repairing_session();
    session.button("inventory", &["btn_close"]);
    assert_eq!(sent_closes(&session, NpcWindow::Repair), 1);
    assert_own_tooltips(&mut session);
}

/// IWN-027 (#242): Escape ends repair mode as `btn_close` does.
#[test]
fn iwn_027_escape_ends_repair_mode_and_the_bag_shows_item_tooltips() {
    let mut session = repairing_session();
    // A press on no cell focuses the window and repairs nothing.
    session.mouse([150, 120], ButtonState::Pressed);
    session.mouse([150, 120], ButtonState::Released);
    session.key(KeyCode::Escape);
    assert_eq!(sent_closes(&session, NpcWindow::Repair), 1);
    assert_own_tooltips(&mut session);
}

/// IWN-065 (#242): the server's close of repair mode still ends it, without a close sent back.
#[test]
fn iwn_065_the_servers_repair_close_gives_the_bag_its_item_tooltips() {
    let mut session = repairing_session();
    session.trigger(73);
    assert_eq!(sent_closes(&session, NpcWindow::Repair), 0);
    assert_own_tooltips(&mut session);
}

/// The `Repair` requests the client has sent.
fn sent_repairs(session: &Session) -> usize {
    session
        .recording
        .messages()
        .into_iter()
        .filter(|record| matches!(record.message, ClientMessage::Repair { .. }))
        .count()
}

/// IWN-027 (Q-2593): a shop or storage opening where its bag cells take the inventory's place hides the inventory,
/// which ends repair mode as `btn_close` does: `NpcWindowClose { repair }` goes out and no bag cell shows
/// `repair_tip`.
#[test]
fn iwn_027_q2593_a_shop_or_storage_that_hides_the_inventory_ends_repair_mode() {
    for (action, opened) in [(72, "shop"), (74, "storage")] {
        let mut session = repairing_session();
        session.trigger(action);
        session.advance(2);
        assert!(session.window(opened).visible(), "{opened}");
        assert!(!session.window("inventory").visible(), "{opened}");
        assert_eq!(sent_closes(&session, NpcWindow::Repair), 1, "{opened}");
        hover(&mut session, opened, "inv_bag_0");
        assert!(!session.window("repair_tip").visible(), "{opened}");
    }
}

/// IWN-027 (Q-2593): with `iwn.inventory.with_windows` the inventory stays beside the opened shop or storage, and
/// repair mode ends there too: `NpcWindowClose { repair }` goes out, the worn item shows its own tooltip, no bag cell
/// in either window shows `repair_tip`, and a press on a bag item repairs nothing.
#[test]
fn iwn_027_q2593_a_shop_or_storage_beside_the_inventory_ends_repair_mode() {
    for (action, opened) in [(72, "shop"), (74, "storage")] {
        let mut session = repairing_session_with("[iwn.inventory]\nwith_windows=['shop','storage']\n");
        session.trigger(action);
        session.advance(2);
        assert!(session.window(opened).visible(), "{opened}");
        assert!(session.window("inventory").visible(), "{opened}");
        assert_eq!(sent_closes(&session, NpcWindow::Repair), 1, "{opened}");
        hover(&mut session, "inventory", "inv_worn_0");
        assert!(!session.window("repair_tip").visible(), "{opened}");
        assert_eq!(
            info_lines(&session),
            ["Traveler's gear", "Durability 20"],
            "{opened}"
        );
        hover(&mut session, opened, "inv_bag_0");
        assert!(!session.window("repair_tip").visible(), "{opened}");
        // In repair mode this press would repair the bag item, quoted at 100 of the 100 carried.
        session.button("inventory", &["inv_bag_0"]);
        assert_eq!(sent_repairs(&session), 0, "{opened}");
    }
}

/// IWN-062 (#242): while a shop is open its cell quotes `{buy_price}` and its bag copy `{sell_price}`; once the
/// player closes it, the shop window shown again without a shop (`window:shop`, KeyP) quotes neither.
#[test]
fn iwn_062_a_shop_the_player_closes_quotes_no_buy_or_sell_price_after() {
    let mut source = fixture_source(
        true,
        r#"
[tooltip]
fixed_lines=true
lines=[
  {text='{name}',style='title'},
  {when='ctx = shop_buy',text='items.fixture_buy'},
  {when='ctx = shop_sell',text='items.fixture_sell'},
]
"#,
    );
    source.insert(
        "strings/en/items.toml",
        locale().to_owned() + "\"items.fixture_sell\" = \"Sell {sell_price:int}\"\n",
    );
    win(
        &mut source,
        "shop",
        [725, 300, 850, 450],
        &[
            ("shop_0", [15, 30, 45, 65], "kind='area'\narea_kind='cells'"),
            ("inv_bag_0", [55, 30, 85, 65], "kind='area'\narea_kind='cells'"),
            ("btn_close", [90, 5, 120, 25], BUTTON),
        ],
    );
    // The one entry, at 777 and without a count limit.
    let entry: ShopEntry =
        toml::from_str(&format!("item = {ITEM}\npage = 0\nplace = 0\nprice = 777")).unwrap();
    let script = WorldScript::new(OWN).at(0, inventory(20)).on_send(
        ClientMessage::Emote { action: 72 },
        [(
            0,
            ServerMessage::ShopOpen {
                npc: OTHER,
                shop: 9,
                currency: 0,
                tax_percent: 50,
                pages: 1,
                page_size: 4,
                entries: vec![entry],
                grant: None,
            },
        )],
    );
    let mut session = Session::new(&source, script);
    session.trigger(72);
    assert!(session.window("shop").visible());
    hover(&mut session, "shop", "shop_0");
    assert!(quotes(&session, "Quote "), "{:?}", info_lines(&session));
    hover(&mut session, "shop", "inv_bag_0");
    assert!(quotes(&session, "Sell "), "{:?}", info_lines(&session));

    session.button("shop", &["btn_close"]);
    assert!(!session.window("shop").visible());
    assert_eq!(sent_closes(&session, NpcWindow::Shop), 1);
    session.key(KeyCode::KeyP);
    assert!(session.window("shop").visible());
    hover(&mut session, "shop", "shop_0");
    assert!(!quotes(&session, "Quote "), "{:?}", info_lines(&session));
    hover(&mut session, "shop", "inv_bag_0");
    assert!(!quotes(&session, "Sell "), "{:?}", info_lines(&session));
}

#[test]
fn t_iwn_07_durability_threshold_first_part_and_empty_window() {
    let source = fixture_source(
        true,
        r#"
[iwn.durability]
parts=[
    {control='part_one',slots=[0],when='category = armour'},
    {control='part_two',slots=[0]},
]
"#,
    );
    let script = WorldScript::new(OWN)
        .at(0, inventory(29))
        .on_send(
            ClientMessage::Emote { action: 73 },
            [(0, patch_worn(Some(instance(WORN, 12, 30).inst)))],
        )
        .on_send(
            ClientMessage::Emote { action: 74 },
            [(0, patch_worn(Some(instance(WORN, 12, 0).inst)))],
        )
        .on_send(ClientMessage::Emote { action: 75 }, [(0, patch_worn(None))]);
    let mut session = Session::new(&source, script);
    assert!(session.window("durability").visible());
    assert!(!session.node("durability", &["durability_check_base"]).hidden);
    assert!(!session.node("durability", &["part_one"]).hidden);
    assert!(session.node("durability", &["part_two"]).hidden);
    assert!(!session.window("durability").accepts_input());
    session.trigger(73);
    assert!(!session.window("durability").visible());
    session.trigger(74);
    assert!(session.window("durability").visible());
    session.trigger(75);
    assert!(!session.window("durability").visible());
}

// UIS-020 (Q-2059): pages as large as the `status` frame, placed on its origin, cover the tab row (the 1.298 pages).
// A page is asked for the mouse as a child of the frame, so a click on a tab under it still reaches the frame, for
// the ordinary tabs and the clan tab alike, while the page's own controls still take the clicks they act on.
#[test]
fn q2059_frame_sized_pages_pass_clicks_they_do_not_act_on_to_the_frame_tabs() {
    const FRAME: Rect = [0, 0, 220, 300];
    let mut source = fixture_source(
        false,
        "[iwn.status]\ntabs=[{control='tab_stats',window='status_page'},{control='tab_friends',window='friends'}]\n",
    );
    win(
        &mut source,
        "status",
        FRAME,
        &[
            ("tab_stats", [10, 28, 60, 53], BUTTON),
            ("tab_friends", [60, 28, 110, 53], BUTTON),
            ("btn_clan", [110, 28, 160, 53], BUTTON),
        ],
    );
    for page in ["status_page", "friends", "clan"] {
        win(
            &mut source,
            page,
            FRAME,
            &[
                ("line", [10, 10, 70, 30], LABEL),
                ("page_button", [10, 200, 60, 225], BUTTON),
            ],
        );
    }
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let mut registry =
        String::from_utf8(source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    register(
        &mut registry,
        "status",
        "layout='ui/hud/status.cslayout'\nplace={anchor={edge='top-left',offset=[0,90]}}\n",
    );
    for page in ["status_page", "friends", "clan"] {
        register(
            &mut registry,
            page,
            &format!(
                "layout='ui/hud/{page}.cslayout'\nplace={{anchor={{edge='bottom-left',offset=[0,{}],after='status'}}}}",
                -FRAME[3]
            ),
        );
    }
    source.insert(registry_id, registry);
    let bindings_id = "profile/controls/bindings.toml";
    let mut bindings =
        String::from_utf8(source.read(bindings_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    bindings += "\n[[bind]]\naction='window:clan'\nkeys=['KeyK']\n";
    source.insert(bindings_id, bindings);
    let mut session = Session::new(&source, WorldScript::new(OWN));

    session.key(KeyCode::KeyH);
    assert!(session.window("status_page").visible());
    let tab = session.node("status", &["tab_friends"]).rect;
    let page = session.window("status_page").rect();
    assert!(
        page[0] <= tab[0] && page[1] <= tab[1] && tab[2] <= page[2] && tab[3] <= page[3],
        "the page {page:?} covers the tab {tab:?}"
    );

    hover(&mut session, "status", "tab_friends");
    session.button("status", &["tab_friends"]);
    assert!(
        session.window("friends").visible(),
        "the Friend tab under the page was clicked"
    );
    assert!(!session.window("status_page").visible());
    // CSC-020: the clan tab's page goes through `select_m11_tab`.
    hover(&mut session, "status", "btn_clan");
    session.button("status", &["btn_clan"]);
    assert!(session.window("clan").visible());
    assert!(!session.window("friends").visible());
    hover(&mut session, "status", "tab_stats");
    session.button("status", &["tab_stats"]);
    assert!(session.window("status_page").visible());
    assert!(!session.window("clan").visible());
    // The selected tab again: the page stays shown, and in front of the frame, so its own button still acts.
    session.button("status", &["tab_stats"]);
    assert!(session.window("status_page").visible());
    let [l, t, r, b] = session.node("status_page", &["page_button"]).rect;
    let point = [(l + r) / 2, (t + b) / 2];
    session.mouse(point, ButtonState::Pressed);
    assert_eq!(
        session.node("status_page", &["page_button"]).button_visual,
        ButtonVisual::Pressed,
        "the page's own button takes the press"
    );
    session.mouse(point, ButtonState::Released);
}
