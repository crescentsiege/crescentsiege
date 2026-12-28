//! A warp destination's picture and levels, and the warp rows' colours by the player's level (NQP-032A, Q-2488).

use cs_formats::layout::NodeKind;
use cs_formats::table::{NoResolver, SourceOptions, Table, compile_with_schema};
use cs_profile::ProfileSource;
use cs_ui::controls::ControlState;

use super::*;

const NEAR: &str = "textures/warp/near.ktx2";
const FAR: &str = "textures/warp/far.ktx2";
/// `nqp.warp.row_colours`: `chosen`, `open`, `too_low`.
const CHOSEN: u32 = 0xff00_0001;
const OPEN: u32 = 0xff00_0002;
const TOO_LOW: u32 = 0xff00_0003;
const LABEL: u32 = 0xff12_3456;
/// The destinations: near (levels 1 to 5, open at the player's level 7), far (10 to 20, too low), one without a row
/// and one whose row has neither a picture nor levels.
const NAMES: [&str; 4] = ["warp.near", "warp.far", "warp.bare", "warp.plain"];
const LOOKS: &str = "[[row]]\nname = 'warp.near'\npicture = 'textures/warp/near.ktx2'\nlevels = [1, 5]\n\
                     [[row]]\nname = 'warp.far'\npicture = 'textures/warp/far.ktx2'\nlevels = [10, 20]\n\
                     [[row]]\nname = 'warp.plain'\n";
const STRINGS: &str = "'warp.near' = 'Near field'\n'warp.far' = 'Far field'\n'warp.bare' = 'Bare field'\n\
                       'warp.plain' = 'Plain field'\n'warp.levels' = 'lv{low} ~ lv{high}'\n";

struct Fixture {
    /// The `warp_looks` table in the package.
    table: bool,
    /// `nqp.warp.row_colours` set.
    colours: bool,
    /// The list as rows of controls (else a list node).
    rows: bool,
}

/// The warp window with a picture and a levels text beside the list, its rows' labels in [`LABEL`].
fn source(fixture: &Fixture) -> cs_profile::MemorySource {
    let mut controls = String::new();
    if fixture.rows {
        for row in 0..4 {
            let [top, bottom] = [5 + 20 * row, 25 + 20 * row];
            write!(
                controls,
                "[[root.children]]\nkind='button'\nid='btn_warp{row}'\nrect=[10,{top},200,{bottom}]\n\
                 [[root.children]]\nkind='text'\nid='str_warp{row}'\nrect=[20,{top},190,{bottom}]\n\
                 font={{role='ui',size=12}}\ncolour={LABEL}\n"
            )
            .unwrap();
        }
    } else {
        controls.push_str(
            "[[root.children]]\nkind='list'\nid='list_warps'\nrect=[10,5,200,85]\nfont={role='ui',size=12}\n",
        );
    }
    controls.push_str(
        "[[root.children]]\nkind='image'\nid='img_picture'\nrect=[220,5,380,65]\n\
         [[root.children]]\nkind='text'\nid='txt_levels'\nrect=[220,70,380,90]\nfont={role='ui',size=12}\n\
         [[root.children]]\nkind='text'\nid='txt_notice'\nrect=[10,100,310,120]\nfont={role='ui',size=12}\n\
         [[root.children]]\nkind='button'\nid='btn_ok'\nrect=[10,125,80,145]\n\
         [[root.children]]\nkind='button'\nid='btn_cancel'\nrect=[90,125,160,145]\n",
    );
    let nqp = if fixture.colours {
        format!("[nqp.warp]\nrow_colours = {{ chosen = {CHOSEN}, open = {OPEN}, too_low = {TOO_LOW} }}\n")
    } else {
        String::new()
    };
    let mut source = audit::audit_source(&[("warp_list", &controls)], &nqp);
    if fixture.rows {
        let hud = String::from_utf8(
            source
                .read("profile/hud.toml", cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap();
        let rows = (0..4)
            .map(|row| format!("{{label='str_warp{row}',button='btn_warp{row}'}}"))
            .collect::<Vec<_>>()
            .join(",");
        source.insert(
            "profile/hud.toml",
            format!("{hud}\n[windows.warp_list.rows]\nlist_warps={{rows=[{rows}]}}\n"),
        );
    }
    source.with("strings/en/warp.toml", STRINGS)
}

fn looks() -> Table {
    let tables = cs_profile::engine::engine_tables().unwrap();
    let schema = tables.get("warp_looks").unwrap();
    let compiled = compile_with_schema(
        schema,
        "tables/warp_looks.toml",
        LOOKS.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    Table::from_bytes_expecting(&compiled.bytes, schema).unwrap()
}

const USE: ClientMessage = ClientMessage::ObjectUse { event_id: 19 };

fn list(token: u32) -> ServerMessage {
    ServerMessage::WarpList {
        token,
        source: WarpSource::Object,
        source_id: 19,
        entries: NAMES
            .iter()
            .enumerate()
            .map(|(index, name)| WarpEntry {
                id: 3 + index as u32,
                name: id(name),
                notice: None,
                price: 8,
                zone: 14,
                min_level: 1,
            })
            .collect(),
    }
}

/// The session at the player's level 7, the warp list open; each further use of the object sends a new list.
fn open(
    fixture: &Fixture,
) -> (
    cs_client::front::FrontRuntime,
    cs_engine::frame::FrameLoop,
    cs_client::session::stub::WorldRecording,
) {
    let money = ServerMessage::Inventory {
        money: 100,
        weight: 0,
        capacity: 100,
        areas: vec![],
        slots: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(USE, [(0, money), (0, list(33))])
        .on_send(USE, [(0, list(34))]);
    let table = fixture.table;
    // In English, so the package's `warp.levels` is found in its own language before the built-in default.
    let (mut front, mut clock, recording) = super::super::prepare_movement_session_with_language(
        super::super::stub(script, ""),
        &source(fixture),
        "0.05",
        "en",
        |content| {
            if table {
                content.tables.insert("warp_looks".into(), looks());
            }
        },
    );
    super::super::enter_stub_world(&mut front, &mut clock);
    assert_eq!(front.world_player().unwrap().character.summary.level, 7);
    front.send_world(USE).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "warp_list"));
    (front, clock, recording)
}

fn node<'a>(front: &'a cs_client::front::FrontRuntime, control: &str) -> &'a cs_ui::tree::UiNode {
    let id = front.ui.windows.named_window("warp_list").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    tree.node(tree.find([control]).unwrap()).unwrap()
}

/// `img_picture`'s texture while it is shown; `None` when hidden or without one.
fn picture(front: &cs_client::front::FrontRuntime) -> Option<String> {
    let image = node(front, "img_picture");
    let texture = match &image.kind {
        NodeKind::Image { texture, .. } => texture.clone(),
        _ => None,
    };
    assert!(
        matches!(image.kind, NodeKind::Image { .. }),
        "img_picture is an image"
    );
    assert_eq!(image.hidden, texture.is_none(), "shown exactly with a picture");
    texture
}

fn levels(front: &cs_client::front::FrontRuntime) -> String {
    node(front, "txt_levels").text.clone().unwrap_or_default()
}

/// The colour each destination is drawn in: its row label's, or its list node row's.
fn colours(front: &cs_client::front::FrontRuntime, rows: bool) -> Vec<u32> {
    if rows {
        (0..4)
            .filter_map(|row| match &node(front, &format!("str_warp{row}")).kind {
                NodeKind::Text(text) => Some(text.colour),
                _ => None,
            })
            .collect()
    } else {
        match &node(front, "list_warps").control {
            ControlState::List(list) => list.rows().iter().map(|row| row.colour).collect(),
            _ => Vec::new(),
        }
    }
}

/// A click on a row's button, then a second's pause, so the next click is no double-click.
fn press(front: &mut cs_client::front::FrontRuntime, clock: &mut cs_engine::frame::FrameLoop, row: usize) {
    ui_click(front, clock, "warp_list", &format!("btn_warp{row}"));
    pause(front, clock);
}

fn pause(front: &mut cs_client::front::FrontRuntime, clock: &mut cs_engine::frame::FrameLoop) {
    for _ in 0..20 {
        clock.run(front);
    }
}

/// NQP-032A (Q-2488): the selected destination's `warp_looks` picture is in `img_picture` and its levels, as the
/// package's `warp.levels`, in `txt_levels`, from the first entry selected at the opening to each entry the player
/// selects.
#[test]
fn nqp_032a_q2488_warp_picture_and_levels_follow_the_selection() {
    let fixture = Fixture {
        table: true,
        colours: false,
        rows: true,
    };
    let (mut front, mut clock, _) = open(&fixture);
    assert_eq!(picture(&front).as_deref(), Some(NEAR));
    assert_eq!(levels(&front), "lv1 ~ lv5");
    press(&mut front, &mut clock, 1);
    assert_eq!(picture(&front).as_deref(), Some(FAR));
    assert_eq!(levels(&front), "lv10 ~ lv20");
    press(&mut front, &mut clock, 0);
    assert_eq!(picture(&front).as_deref(), Some(NEAR));
    assert_eq!(levels(&front), "lv1 ~ lv5");
}

/// NQP-032A (Q-2488): a destination without a `warp_looks` row, or whose row has no picture and no levels, shows
/// nothing in `img_picture` and `txt_levels`; the next one with a row shows its own again.
#[test]
fn nqp_032a_q2488_warp_without_a_row_clears_the_picture_and_levels() {
    let fixture = Fixture {
        table: true,
        colours: false,
        rows: true,
    };
    let (mut front, mut clock, _) = open(&fixture);
    assert_eq!(picture(&front).as_deref(), Some(NEAR));
    press(&mut front, &mut clock, 2);
    assert_eq!(picture(&front), None, "no row");
    assert_eq!(levels(&front), "");
    press(&mut front, &mut clock, 1);
    assert_eq!(picture(&front).as_deref(), Some(FAR));
    press(&mut front, &mut clock, 3);
    assert_eq!(picture(&front), None, "a row without a picture");
    assert_eq!(levels(&front), "");
}

/// NQP-032A (Q-2488): with `nqp.warp.row_colours` a destination above the player's level is `too_low` and any other
/// `open`; the first, selected at the opening, keeps its level's colour until the player chooses it; a chosen one is
/// `chosen` until another is. A new list starts again with nothing chosen. A list node takes the same colours.
#[test]
fn nqp_032a_q2488_warp_rows_are_coloured_by_level_and_choice() {
    let fixture = Fixture {
        table: true,
        colours: true,
        rows: true,
    };
    let (mut front, mut clock, recording) = open(&fixture);
    assert_eq!(
        colours(&front, true),
        [OPEN, TOO_LOW, OPEN, OPEN],
        "nothing chosen at the opening"
    );
    press(&mut front, &mut clock, 1);
    assert_eq!(colours(&front, true), [OPEN, CHOSEN, OPEN, OPEN]);
    press(&mut front, &mut clock, 0);
    assert_eq!(colours(&front, true), [CHOSEN, TOO_LOW, OPEN, OPEN]);
    front.send_world(USE).unwrap();
    clock.run(&mut front);
    assert_eq!(colours(&front, true), [OPEN, TOO_LOW, OPEN, OPEN], "a new list");
    press(&mut front, &mut clock, 0);
    assert_eq!(
        colours(&front, true),
        [CHOSEN, TOO_LOW, OPEN, OPEN],
        "a press on the selected first entry chooses it"
    );
    let chosen = |token: u32, id: u32| {
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == M10::WarpChoose { token, id }.into())
    };
    assert!(
        !(3..7).any(|id| chosen(33, id) || chosen(34, id)),
        "single presses only select"
    );

    let fixture = Fixture {
        table: true,
        colours: true,
        rows: false,
    };
    let (front, _, _) = open(&fixture);
    assert_eq!(colours(&front, false), [OPEN, TOO_LOW, OPEN, OPEN]);
}

/// NQP-032A (Q-2488): a package without `warp_looks` and `nqp.warp.row_colours` lists, selects and travels as before:
/// the rows keep their layout colour, `img_picture` and `txt_levels` show nothing.
#[test]
fn nqp_032a_q2488_warp_list_without_the_table_behaves_as_before() {
    let fixture = Fixture {
        table: false,
        colours: false,
        rows: true,
    };
    let (mut front, mut clock, recording) = open(&fixture);
    assert_eq!(text_control(&front, "warp_list", "str_warp1"), "Far field");
    assert_eq!(colours(&front, true), [LABEL; 4]);
    assert_eq!(picture(&front), None);
    assert_eq!(levels(&front), "");
    press(&mut front, &mut clock, 1);
    assert_eq!(colours(&front, true), [LABEL; 4]);
    assert_eq!(picture(&front), None);
    ui_click(&mut front, &mut clock, "warp_list", "btn_warp1");
    ui_click(&mut front, &mut clock, "warp_list", "btn_warp1");
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == M10::WarpChoose { token: 33, id: 4 }.into())
    );
    assert!(!visible(&front, "warp_list"));

    let fixture = Fixture {
        table: false,
        colours: false,
        rows: false,
    };
    let (front, _, _) = open(&fixture);
    assert_eq!(colours(&front, false), [cs_ui::controls::list::INHERIT_COLOUR; 4]);
    assert_eq!(picture(&front), None);
}
