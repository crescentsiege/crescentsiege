//! IWN-070A (Q-2499): the storage window's search, through clicks and typed text: marks on every page, the page of
//! the first match, letters without regard to case, marks that leave with their items and go on closing, and the
//! picture drawn over a marked icon.

use super::*;

/// `iwn.found.tint`'s default.
const FOUND_TINT: u32 = 0x46FF_FF80;

/// The storage layout of `configure` with the search entry and its button.
fn search_storage(content: &mut FrontContent) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let entry = "kind='entry'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let storage = "kind='area'\narea_kind='items_storage'";
    let bag = "kind='area'\narea_kind='items_bag'";
    let children: String = [
        ("store0", "[5,40,25,60]", storage),
        ("store1", "[35,40,55,60]", storage),
        ("bag0", "[5,68,25,88]", bag),
        ("bag1", "[35,68,55,88]", bag),
        ("bag2", "[65,68,85,88]", bag),
        ("bag3", "[95,68,115,88]", bag),
        ("btn_close", "[150,5,178,23]", button),
        ("btn_page_up", "[85,5,105,23]", button),
        ("btn_page_down", "[110,5,130,23]", button),
        ("string_page", "[5,5,80,23]", text),
        ("string_item_name", "[5,95,60,115]", text),
        ("string_wareitem_name", "[5,116,60,138]", text),
        ("btn_gold", "[140,95,160,115]", button),
        ("btn_gold_warehouse", "[140,116,160,137]", button),
        ("edit_search", "[62,95,135,113]", entry),
        ("btn_search", "[62,116,100,137]", button),
    ]
    .iter()
    .map(|(id, rect, kind)| node("root.children", id, rect, kind))
    .collect();
    content.layouts.insert(
        "ui/storage-test.cslayout".into(),
        layout_source("[0,0,180,140]", &children),
    );
}

/// The fixture's items with names of their own: 100 "fixture items", 200 "Browse wares", 300 "Choose a service" and
/// 400 "Dead".
fn named_items(content: &mut FrontContent) {
    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
    for (id, name, max) in [
        (100_u32, "items.fixture", 50_u32),
        (200, "items.test.choice", 1),
        (300, "items.test.menu", 1),
        (400, "items.code.dead", 1),
    ] {
        let row = RowInput::new(())
            .with("id", id)
            .with("name", name)
            .with("category", "other")
            .with("slots", Vec::<u32>::new())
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
    search_storage(content);
    named_items(content);
}

/// An item instance of its own serial.
fn instance(item: u32, serial: u64) -> ItemInst {
    ItemInst {
        serial,
        ..stack(item, 1)
    }
}

/// Places 0 to 3 of the storage (two a page): "fixture items", "Browse wares", "Choose a service", "Dead".
fn stored() -> Vec<(u16, ItemInst)> {
    vec![
        (0, instance(100, 1001)),
        (1, instance(200, 1002)),
        (2, instance(300, 1003)),
        (3, instance(400, 1004)),
    ]
}

fn session(script: WorldScript, settings: &str) -> (FrontRuntime, FrameLoop, Recording) {
    let script = script
        .at(0, snapshot(100, 0, 100, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, warehouse(25, stored()))]);
    let (mut front, mut clock, log) = start_shaped(script, false, settings, "0.05", shaped);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "storage"));
    (front, clock, log)
}

/// Empties the search entry with End and Backspace and types `typed` into it.
fn type_search(front: &mut FrontRuntime, clock: &mut FrameLoop, typed: &str) {
    ui_click(front, clock, "storage", "edit_search", MouseButton::Left);
    named_key(front, clock, KeyCode::End, NamedKey::End);
    for _ in 0..12 {
        named_key(front, clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    if !typed.is_empty() {
        front.queue_input(InputEvent::Text(cs_platform::input::TextEvent::Chars(
            typed.into(),
        )));
        clock.run(front);
    }
    assert_eq!(text(front, "storage", "edit_search"), typed);
}

/// Types `typed` into the search entry and presses `btn_search`.
fn search(front: &mut FrontRuntime, clock: &mut FrameLoop, typed: &str) {
    type_search(front, clock, typed);
    ui_click(front, clock, "storage", "btn_search", MouseButton::Left);
}

/// The storage cells of the shown page that carry the tint mark `iwn.found.tint`.
fn marked(front: &mut FrontRuntime) -> Vec<&'static str> {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let front: &FrontRuntime = front;
    ["store0", "store1"]
        .into_iter()
        .filter(|cell| {
            let rect = rect_of(front, "storage", cell).map(|value| value as f32);
            draw.quads.iter().any(|quad| {
                matches!(quad.texture, UiTexture::Solid) && quad.colour == FOUND_TINT && quad.rect == rect
            })
        })
        .collect()
}

fn page(front: &FrontRuntime) -> String {
    text(front, "storage", "string_page")
}

/// Whether an item, money or window request was sent.
fn sent_any(log: &Recording) -> bool {
    log.messages().iter().any(|entry| {
        matches!(
            entry.message,
            ClientMessage::ItemMove { .. }
                | ClientMessage::MoneyMove { .. }
                | ClientMessage::NpcWindowClose { .. }
        )
    })
}

/// IWN-070A (Q-2499): `btn_search` marks every item of the storage area, on all pages, whose name as its tooltip
/// shows it contains the entry's text, letters compared without regard to case, and turns to the page of the first.
/// An empty entry marks nothing; no match takes the marks off and leaves the page; Enter in the entry does nothing.
/// Nothing is sent.
#[test]
fn iwn_070a_q2499_search_marks_matches_on_every_page_and_turns_to_the_first() {
    let (mut front, mut clock, log) = session(WorldScript::new(OWN), "");
    assert_eq!(text(&front, "storage", "edit_search"), "");
    assert_eq!(page(&front), "Page 1 of 2");
    search(&mut front, &mut clock, "");
    assert!(marked(&mut front).is_empty());
    assert_eq!(page(&front), "Page 1 of 2");
    // A match on another page: the window turns to it.
    search(&mut front, &mut clock, "dead");
    assert_eq!(page(&front), "Page 2 of 2");
    assert_eq!(marked(&mut front), ["store1"]);
    // Several matches, in the other case: the first is on the first page, and the marks are on both pages.
    search(&mut front, &mut clock, "S");
    assert_eq!(page(&front), "Page 1 of 2");
    assert_eq!(marked(&mut front), ["store0", "store1"]);
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_down",
        MouseButton::Left,
    );
    assert_eq!(page(&front), "Page 2 of 2");
    assert_eq!(marked(&mut front), ["store0"]);
    search(&mut front, &mut clock, "WARE");
    assert_eq!(page(&front), "Page 1 of 2");
    assert_eq!(marked(&mut front), ["store1"]);
    // No match: the press takes the marks off and the page stays.
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_down",
        MouseButton::Left,
    );
    search(&mut front, &mut clock, "zzz");
    assert_eq!(page(&front), "Page 2 of 2");
    assert!(marked(&mut front).is_empty());
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_up",
        MouseButton::Left,
    );
    assert_eq!(page(&front), "Page 1 of 2");
    assert!(
        marked(&mut front).is_empty(),
        "the mark of the earlier search is off"
    );
    // Enter in the entry does nothing.
    type_search(&mut front, &mut clock, "dead");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert_eq!(page(&front), "Page 1 of 2");
    assert!(marked(&mut front).is_empty());
    assert!(shown(&front, "storage"));
    assert!(!sent_any(&log), "{:?}", log.messages());
}

/// IWN-070A (Q-2499): a mark belongs to the item instance: it goes when the item leaves the storage area and does not
/// come back with it. Closing the window takes all marks off, and the entry is empty when the window opens again.
#[test]
fn iwn_070a_q2499_a_mark_leaves_with_its_item_and_closing_takes_all_off() {
    let withdraw = ClientMessage::ItemMove {
        seq: 0,
        from: at(STORE, 1),
        to: at(BAG, 0),
        serial: 1002,
        count: 1,
    };
    let deposit = ClientMessage::ItemMove {
        seq: 1,
        from: at(BAG, 0),
        to: at(STORE, 1),
        serial: 1002,
        count: 1,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            withdraw.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Storage,
                        100,
                        vec![(at(STORE, 1), None), (at(BAG, 0), Some(instance(200, 1002)))],
                    ),
                ),
                (0, outcome(0, ItemCode::Ok)),
            ],
        )
        .on_send(
            deposit.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Storage,
                        100,
                        vec![(at(BAG, 0), None), (at(STORE, 1), Some(instance(200, 1002)))],
                    ),
                ),
                (0, outcome(1, ItemCode::Ok)),
            ],
        )
        .on_send(ClientMessage::Emote { action: 1 }, [(0, warehouse(25, stored()))]);
    let (mut front, mut clock, log) = session(script, "");
    search(&mut front, &mut clock, "s");
    assert_eq!(marked(&mut front), ["store0", "store1"]);
    drag(&mut front, &mut clock, "storage", "store1", "bag0");
    assert_eq!(logged(&log, &withdraw), 1);
    assert_eq!(marked(&mut front), ["store0"]);
    drag(&mut front, &mut clock, "storage", "bag0", "store1");
    assert_eq!(logged(&log, &deposit), 1);
    assert!(item_core(&front).copy.slots.contains_key(&(STORE, 1_u16)));
    assert_eq!(marked(&mut front), ["store0"]);
    ui_click(&mut front, &mut clock, "storage", "btn_close", MouseButton::Left);
    assert_eq!(logged(&log, &close(NpcWindow::Storage)), 1);
    assert!(!shown(&front, "storage"));
    fired(&mut front, &mut clock, 1);
    assert!(shown(&front, "storage"));
    assert_eq!(text(&front, "storage", "edit_search"), "");
    assert!(marked(&mut front).is_empty());
}

/// IWN-070A (Q-2499): with `iwn.found.frames`, a marked icon gets the frames one after another, `iwn.found.frame_time`
/// s each, part `iwn.found.uv` of each, drawn over its cell after the icon, in place of the tint.
#[test]
fn iwn_070a_q2499_marks_play_the_found_frames_over_the_icon() {
    let settings = r#"
[iwn.found]
frames = ['icons/found_0.ktx2', 'icons/found_1.ktx2']
frame_time = 0.1
uv = [0.25, 0.25, 0.75, 0.75]
"#;
    let (mut front, mut clock, _log) = session(WorldScript::new(OWN), settings);
    search(&mut front, &mut clock, "dead");
    assert_eq!(page(&front), "Page 2 of 2");
    assert!(marked(&mut front).is_empty(), "no tint with frames");
    let rect = rect_of(&front, "storage", "store1").map(|value| value as f32);
    let mut seen = Vec::new();
    for _ in 0..6 {
        clock.run(&mut front);
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let at = |prefix: &str| {
            draw.quads.iter().position(|quad| {
                quad.rect == rect && quad.texture.asset_id().is_some_and(|id| id.starts_with(prefix))
            })
        };
        let (icon, mark) = (at(ICON).unwrap(), at("icons/found_").unwrap());
        assert!(mark > icon, "the mark is drawn after the icon");
        let quad = draw.quads.get(mark).unwrap();
        assert_eq!(quad.uv, [0.25, 0.25, 0.75, 0.75]);
        seen.push(quad.texture.asset_id().unwrap().to_owned());
        let other = rect_of(&front, "storage", "store0").map(|value| value as f32);
        assert!(
            !draw.quads.iter().any(|quad| quad.rect == other
                && quad
                    .texture
                    .asset_id()
                    .is_some_and(|id| id.starts_with("icons/found_"))),
            "the unmarked cell has no frame"
        );
    }
    seen.dedup();
    assert!(seen.len() >= 3, "{seen:?}");
    for pair in seen.windows(2) {
        assert_ne!(pair.first(), pair.get(1));
        assert!(
            pair.iter()
                .all(|id| id == "icons/found_0.ktx2" || id == "icons/found_1.ktx2"),
            "{seen:?}"
        );
    }
}
