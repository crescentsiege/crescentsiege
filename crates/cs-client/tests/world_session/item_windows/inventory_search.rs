//! IWN-021A (Q-2538): the inventory's search, through clicks and typed text: `btn_search` posts an `ok` box with an
//! entry, and its OK marks the bag's and the extra areas' items whose names contain the entry's text, as the storage
//! search does (IWN-070A). Worn items are never marked; each OK and opening or closing the window take the marks off;
//! a mark goes with its item.

use super::*;
use cs_platform::input::TextEvent;
use cs_ui::BoxAnswer;

/// `iwn.found.tint`'s default.
const FOUND_TINT: u32 = 0x46FF_FF80;
/// The role of the search box.
const SEARCH_BOX: &str = "iwn.inventory.search";
/// The extra area the panel's cell `extra0` shows first (`extra_a`).
const EXTRA: u8 = 3;
/// Every inventory cell of the fixture layout.
const CELLS: [&str; 7] = ["bag0", "bag1", "bag2", "bag3", "worn0", "worn1", "extra0"];

/// The inventory layout of `fixture_layouts` with `btn_search`.
fn search_button(content: &mut FrontContent) {
    let button = layout_source(
        "[0,0,175,140]",
        &node("root.children", "btn_search", "[60,5,85,25]", "kind='button'"),
    )
    .root
    .children
    .remove(0);
    content
        .layouts
        .get_mut("ui/item-test.cslayout")
        .unwrap()
        .root
        .children
        .push(button);
}

/// The message box with a `title` and an `entry` (UIS-051).
fn entry_box(content: &mut FrontContent) {
    let boxes = content.layouts.get_mut("ui/message.cslayout").unwrap();
    let message = boxes
        .root
        .children
        .iter()
        .find(|child| child.id == "message")
        .unwrap()
        .clone();
    let mut title = message.clone();
    title.id = "title".into();
    title.rect = [5, 5, 195, 20];
    let mut entry = message.clone();
    entry.id = "entry".into();
    entry.rect = [5, 22, 195, 40];
    let layout::NodeKind::Text(text) = message.kind else {
        unreachable!()
    };
    entry.kind = layout::NodeKind::Entry(layout::Entry {
        text,
        password: false,
        digits: false,
        multi_line: false,
        auto_scroll: true,
        replace_on_first_key: false,
        max_bytes: 32,
    });
    boxes.root.children.extend([title, entry]);
}

/// The fixture's items with names of their own: 100 "fixture items", 200 "Browse wares" (worn in places 0 and 1), 300
/// "Choose a service" and 400 "Dead".
fn named_items(content: &mut FrontContent) {
    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
    for (id, name, slots, max) in [
        (100_u32, "items.fixture", vec![], 50_u32),
        (200, "items.test.choice", vec![0_u32, 1], 1),
        (300, "items.test.menu", vec![], 1),
        (400, "items.code.dead", vec![], 1),
    ] {
        let row = RowInput::new(())
            .with("id", id)
            .with("name", name)
            .with("category", "other")
            .with("slots", slots)
            .with("blocks", Vec::<u32>::new())
            .with("stack_max", max)
            .with("durability_max", 10_u32)
            .with("price", 80_u32)
            .with("flags", Vec::<&str>::new())
            .with("icon", ICON);
        assert!(builder.push_row(row));
    }
    content.tables.insert(
        "items".into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
}

fn shaped(content: &mut FrontContent) {
    search_button(content);
    entry_box(content);
    named_items(content);
}

/// An item instance of its own serial.
fn instance(item: u32, serial: u64) -> ItemInst {
    ItemInst {
        serial,
        ..stack(item, 1)
    }
}

/// "Browse wares" in bag place 0, in the extra area and worn; "Choose a service" and "Dead" in bag places 1 and 2.
fn carried() -> Vec<(Pos, ItemInst)> {
    vec![
        (at(BAG, 0), instance(200, 2001)),
        (at(BAG, 1), instance(300, 2002)),
        (at(BAG, 2), instance(400, 2003)),
        (at(EXTRA, 0), instance(200, 2004)),
        (at(WORN, 0), instance(200, 2005)),
    ]
}

/// The search keys of the box: its text "Quantity" and title "Amount".
const TEXTS: &str =
    "[iwn.inventory]\nsearch_text = 'items.count.quantity'\nsearch_title = 'items.count.amount'";

/// A session with the inventory open, its extra panel shown, `carried` in it.
fn session_with(
    script: WorldScript,
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let script = script.at(0, snapshot(100, 0, 100, carried()));
    let (mut front, mut clock, log) = start_shaped(script, false, TEXTS, "0.05", shape);
    open(&mut front, &mut clock);
    ui_click(
        &mut front,
        &mut clock,
        "inventory",
        "btn_open_cos",
        MouseButton::Left,
    );
    assert!(window_tree(&front, "inventory").is_visible(control(&front, "inventory", "extra0")));
    (front, clock, log)
}

fn session(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    session_with(script, shaped)
}

/// Clicks `button` of the focused message box.
fn click_box(front: &mut FrontRuntime, clock: &mut FrameLoop, button: &str) {
    let message = front.ui.messages.focused().unwrap();
    let [l, t, r, b] = message
        .tree
        .node(message.tree.find([button]).unwrap())
        .unwrap()
        .rect;
    let at = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, at);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, at);
    frames(front, clock, 4);
}

/// Clicks `btn_search`, which posts the search box with its entry empty and focused.
fn post_search(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    ui_click(front, clock, "inventory", "btn_search", MouseButton::Left);
    let message = front.ui.messages.focused().unwrap();
    assert_eq!(message.request().role, SEARCH_BOX);
    assert_eq!(message.prompt_text(), Some(""), "the entry starts empty");
}

/// Clicks `btn_search`, types `typed` into the box's entry and clicks OK.
fn search(front: &mut FrontRuntime, clock: &mut FrameLoop, typed: &str) {
    post_search(front, clock);
    if !typed.is_empty() {
        front.queue_input(InputEvent::Text(TextEvent::Chars(typed.into())));
        clock.run(front);
    }
    assert_eq!(front.ui.messages.focused().unwrap().prompt_text(), Some(typed));
    click_box(front, clock, "ok");
    assert!(front.ui.messages.focused().is_none(), "OK closes the box");
}

/// The inventory cells that carry the tint mark `iwn.found.tint`.
fn marked(front: &mut FrontRuntime) -> Vec<&'static str> {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let front: &FrontRuntime = front;
    CELLS
        .into_iter()
        .filter(|cell| {
            let rect = rect_of(front, "inventory", cell).map(|value| value as f32);
            draw.quads.iter().any(|quad| {
                matches!(quad.texture, UiTexture::Solid) && quad.colour == FOUND_TINT && quad.rect == rect
            })
        })
        .collect()
}

/// Whether an item or money request was sent.
fn sent_any(log: &Recording) -> bool {
    log.messages().iter().any(|entry| {
        matches!(
            entry.message,
            ClientMessage::ItemMove { .. }
                | ClientMessage::ItemUse { .. }
                | ClientMessage::ItemDestroy { .. }
                | ClientMessage::ItemDrop { .. }
                | ClientMessage::MoneyMove { .. }
        )
    })
}

/// IWN-021A (Q-2538): `btn_search` posts an `ok` box with an entry, its text `iwn.inventory.search_text` and title
/// `iwn.inventory.search_title`. OK marks the matches of the bag and of the extra areas, with IWN-070A's picture, and
/// sends nothing.
#[test]
fn iwn_021a_q2538_ok_marks_the_matches_of_the_bag_and_the_extra_areas() {
    let (mut front, mut clock, log) = session(WorldScript::new(OWN));
    assert!(marked(&mut front).is_empty());
    post_search(&mut front, &mut clock);
    let message = front.ui.messages.focused().unwrap();
    assert_eq!(message.request().text, "Quantity");
    assert_eq!(message.request().title.as_deref(), Some("Amount"));
    assert!(message.has_answer(BoxAnswer::Ok));
    click_box(&mut front, &mut clock, "ok");
    search(&mut front, &mut clock, "wares");
    assert_eq!(marked(&mut front), ["bag0", "extra0"]);
    search(&mut front, &mut clock, "service");
    assert_eq!(marked(&mut front), ["bag1"]);
    assert!(shown(&front, "inventory"));
    assert!(!sent_any(&log), "{:?}", log.messages());
}

/// IWN-021A (Q-2538): worn items are never marked, even when their names match.
#[test]
fn iwn_021a_q2538_a_worn_match_stays_unmarked() {
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN));
    search(&mut front, &mut clock, "browse wares");
    let marks = marked(&mut front);
    assert!(!marks.contains(&"worn0"), "{marks:?}");
    assert_eq!(marks, ["bag0", "extra0"]);
}

/// IWN-021A (Q-2538): letters are compared without regard to case, in the entry's text and in the names alike.
#[test]
fn iwn_021a_q2538_letters_match_without_regard_to_case() {
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN));
    search(&mut front, &mut clock, "browse");
    assert_eq!(marked(&mut front), ["bag0", "extra0"]);
    search(&mut front, &mut clock, "DEAD");
    assert_eq!(marked(&mut front), ["bag2"]);
    search(&mut front, &mut clock, "cHoOsE");
    assert_eq!(marked(&mut front), ["bag1"]);
}

/// IWN-021A (Q-2538): an empty entry marks nothing, and its OK takes the earlier marks off.
#[test]
fn iwn_021a_q2538_an_empty_entry_marks_nothing() {
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN));
    search(&mut front, &mut clock, "");
    assert!(marked(&mut front).is_empty());
    search(&mut front, &mut clock, "wares");
    assert_eq!(marked(&mut front), ["bag0", "extra0"]);
    search(&mut front, &mut clock, "");
    assert!(marked(&mut front).is_empty());
}

/// IWN-021A (Q-2538): each OK first takes all marks off; posting the box changes nothing until its OK.
#[test]
fn iwn_021a_q2538_a_second_search_takes_the_first_marks_off() {
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN));
    search(&mut front, &mut clock, "wares");
    assert_eq!(marked(&mut front), ["bag0", "extra0"]);
    post_search(&mut front, &mut clock);
    assert_eq!(
        marked(&mut front),
        ["bag0", "extra0"],
        "the shown box keeps the marks"
    );
    click_box(&mut front, &mut clock, "ok");
    search(&mut front, &mut clock, "dead");
    assert_eq!(marked(&mut front), ["bag2"]);
    search(&mut front, &mut clock, "zzz");
    assert!(marked(&mut front).is_empty());
}

/// IWN-021A (Q-2538): closing the window takes all marks off; they do not come back when it opens again.
#[test]
fn iwn_021a_q2538_closing_the_window_takes_the_marks_off() {
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN));
    search(&mut front, &mut clock, "s");
    assert_eq!(marked(&mut front), ["bag0", "bag1", "extra0"]);
    ui_click(
        &mut front,
        &mut clock,
        "inventory",
        "btn_close",
        MouseButton::Left,
    );
    assert!(!shown(&front, "inventory"));
    open(&mut front, &mut clock);
    assert!(marked(&mut front).is_empty());
    ui_click(
        &mut front,
        &mut clock,
        "inventory",
        "btn_open_cos",
        MouseButton::Left,
    );
    assert!(marked(&mut front).is_empty(), "the extra area's mark is off too");
}

/// IWN-021A (Q-2538): a mark belongs to the item instance: it goes when the item leaves the bag and the extra areas
/// (here into a worn place) and does not come back with it. The other marks stay.
#[test]
fn iwn_021a_q2538_an_item_moved_out_loses_its_mark() {
    let wear = ClientMessage::ItemMove {
        seq: 0,
        from: at(BAG, 0),
        to: at(WORN, 1),
        serial: 2001,
        count: 0,
    };
    let back = ClientMessage::ItemMove {
        seq: 1,
        from: at(WORN, 1),
        to: at(BAG, 0),
        serial: 2001,
        count: 0,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            wear.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Move,
                        100,
                        vec![(at(BAG, 0), None), (at(WORN, 1), Some(instance(200, 2001)))],
                    ),
                ),
                (0, outcome(0, ItemCode::Ok)),
            ],
        )
        .on_send(
            back.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Move,
                        100,
                        vec![(at(WORN, 1), None), (at(BAG, 0), Some(instance(200, 2001)))],
                    ),
                ),
                (0, outcome(1, ItemCode::Ok)),
            ],
        );
    let (mut front, mut clock, log) = session(script);
    search(&mut front, &mut clock, "wares");
    assert_eq!(marked(&mut front), ["bag0", "extra0"]);
    drag(&mut front, &mut clock, "inventory", "bag0", "worn1");
    assert_eq!(logged(&log, &wear), 1, "{:?}", log.messages());
    assert!(item_core(&front).copy.slots.contains_key(&(WORN, 1_u16)));
    assert_eq!(marked(&mut front), ["extra0"]);
    drag(&mut front, &mut clock, "inventory", "worn1", "bag0");
    assert_eq!(logged(&log, &back), 1, "{:?}", log.messages());
    assert!(item_core(&front).copy.slots.contains_key(&(BAG, 0_u16)));
    assert_eq!(
        marked(&mut front),
        ["extra0"],
        "the mark does not come back with the item"
    );
}

/// IWN-021A (Q-2538): a layout without `btn_search` binds as before: nothing is missing, no box is posted and nothing
/// is marked.
#[test]
fn iwn_021a_q2538_a_layout_without_the_button_is_unchanged() {
    let missing = |front: &FrontRuntime| -> Vec<(String, String)> {
        front
            .hud()
            .unwrap()
            .item_windows()
            .missing()
            .filter(|(window, _)| *window == "inventory")
            .map(|(window, control)| (window.to_owned(), control.to_owned()))
            .collect()
    };
    let controls = |front: &FrontRuntime| -> Vec<String> {
        front
            .hud()
            .unwrap()
            .item_windows()
            .bindings("inventory")
            .unwrap()
            .controls
            .keys()
            .cloned()
            .collect()
    };
    let (with, _, _) = session(WorldScript::new(OWN));
    let (mut without, mut clock, log) = session_with(WorldScript::new(OWN), |content| {
        entry_box(content);
        named_items(content);
    });
    assert_eq!(missing(&without), missing(&with));
    assert!(
        !missing(&without)
            .iter()
            .any(|(_, control)| control == "btn_search")
    );
    let mut expected = controls(&with);
    expected.retain(|control| control != "btn_search");
    assert_eq!(controls(&without), expected);
    assert!(controls(&with).iter().any(|control| control == "btn_search"));
    frames(&mut without, &mut clock, 8);
    assert!(without.ui.messages.focused().is_none());
    assert!(marked(&mut without).is_empty());
    assert!(!sent_any(&log), "{:?}", log.messages());
}
