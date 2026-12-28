//! IWN-050A, IWN-088 (Q-2506): tooltips on a service window's staged and result cells, and the line an empty
//! required text prints.

use super::*;
use cs_client::session::messages::{ServiceAction, ServiceInput, ServiceItem};

const OPEN_TIPS: u16 = 36;
const SERVICE_ID: u16 = 6;
const WINDOW: &str = "item_service";
const OWN_NEEDED: &str = "Name the pair first";
const SHARED_NEEDED: &str = "Enter the text first";
/// The bag item's durability; the replies' results carry others.
const BAG_DURABILITY: u32 = 12;

// The extras harness with a service window: copy cells `copy0` and `copy1` for the first two bag places, the input
// cell `in0` that takes two units of item 100, the result cell `a_result`, covers and two success frames of 0.5 s each,
// `btn_review` and `btn_ok`, and the text entry. The tooltip's title shows `{name} [{count}]`, and in the context
// `service` a second line shows the durability. `rules` adds to the service's profile table, `row` to its row; the
// service opens on the emote `OPEN_TIPS`.
fn tips_session(script: WorldScript, rules: &str, row: &str) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = extras_source();
    let items = "profile/ui/items.toml";
    let settings = String::from_utf8(source.read(items, 32768).unwrap()).unwrap();
    let settings = settings
        .replace(
            "{kind='items_shop',role='shop'},",
            "{kind='items_shop',role='shop'},\n    {kind='service_copy',role='copy',area='bag',window='item_service'},",
        )
        .replace(
            "{text='{name}',style='title'},",
            "{text='{name} [{count:int}]',style='title'},\n    {when='ctx = service',text='Service [{durability:int}]'},",
        )
        .replace("[iwn.menu]\n", "service_frame = 0.5\n[iwn.menu]\n");
    assert!(settings.contains("service_frame = 0.5"));
    source.insert(
        items,
        format!("{settings}\n[iwn.services.tips_fixture]\ncells = [{{role=0,controls=['in0']}}]\n{rules}\n"),
    );
    let mut strings = String::from_utf8(source.read("strings/en/items.toml", 32768).unwrap()).unwrap();
    strings.push_str(&format!(
        "\n\"items.service.text_needed\"='{SHARED_NEEDED}'\n\"items.fixture.pair_needed\"='{OWN_NEEDED}'\n"
    ));
    source.insert("strings/en/items.toml", strings);
    let (copy, cell) = (
        "kind='area'\narea_kind='service_copy'",
        "kind='area'\narea_kind='service_input'",
    );
    let text = "kind='text'\nfont={role='default',size=12}";
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
    register(
        &mut source,
        &mut registry,
        WINDOW,
        "[]",
        "[0,0,180,100]",
        &[
            ("copy0", "[5,40,25,60]", copy),
            ("copy1", "[30,40,50,60]", copy),
            ("in0", "[60,10,80,30]", cell),
            ("a_result", "[110,10,130,30]", cell),
            (
                "img_cover_01",
                "[110,0,130,20]",
                "kind='image'\ntexture='icons/test-top.ktx2'\nuv=[0,0,1,1]",
            ),
            (
                "img_cover_02",
                "[110,20,130,40]",
                "kind='image'\ntexture='icons/test-bottom.ktx2'\nuv=[0,0,1,1]",
            ),
            (
                "img_s_load_0",
                "[110,0,130,40]",
                "kind='image'\ntexture='icons/test-frame-a.ktx2'",
            ),
            (
                "img_s_load_1",
                "[110,0,130,40]",
                "kind='image'\ntexture='icons/test-frame-b.ktx2'",
            ),
            ("btn_review", "[5,70,30,90]", "kind='button'"),
            ("btn_ok", "[35,70,60,90]", "kind='button'"),
            (
                "edit_name",
                "[60,40,170,55]",
                "kind='entry'\nfont={role='default',size=12}",
            ),
            ("str_label", "[60,56,170,66]", text),
        ],
    );
    source.insert(registry_id, registry);
    companion_table(
        &mut source,
        "item_services",
        &format!(
            r#"
[[row]]
id = {SERVICE_ID}
key = "tips_fixture"
preview = true
{row}
inputs = [{{ role = 0, key = "target", slots = 1, required = 1, accept = "number = 100", one_per_place = false, count = 2 }}]
outcomes = [{{ id = 1, key = "done", animation = "success" }}]
"#
        ),
    );
    let script = on(
        script,
        ClientMessage::Emote { action: OPEN_TIPS },
        vec![ServerMessage::ServiceOpen {
            npc: OTHER,
            service: SERVICE_ID,
        }],
    );
    seal_click_session_from(source, script, "")
}

/// A stack of five of item 100 in the first bag place.
fn bag_script() -> WorldScript {
    WorldScript::new(OWN).at(
        1,
        snapshot(
            0,
            0,
            100,
            vec![(
                at(BAG, 0),
                ItemInst {
                    durability: BAG_DURABILITY,
                    ..stack(100, 5)
                },
            )],
        ),
    )
}

fn request(seq: u16, action: ServiceAction) -> ClientMessage {
    ClientMessage::ServiceRequest {
        seq,
        npc: OTHER,
        service: SERVICE_ID,
        action,
        inputs: vec![ServiceInput {
            role: 0,
            pos: at(BAG, 0),
            serial: 100,
            count: 2,
        }],
        text: None,
    }
}

/// An `ok` reply whose `result` is one unit of item 100 with `durability`.
fn reply(seq: u16, action: ServiceAction, pos: Option<Pos>, durability: u32) -> ServerMessage {
    ServerMessage::ServiceResult {
        seq,
        service: SERVICE_ID,
        action,
        code: ItemCode::Ok,
        outcome: 1,
        detail: None,
        result: Some(ServiceItem {
            pos,
            inst: ItemInst {
                durability,
                ..stack(100, 1)
            },
        }),
    }
}

fn service_requests(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| matches!(message, ClientMessage::ServiceRequest { .. }))
        .collect()
}

/// The tooltip's title and second line, none while it is hidden.
fn tooltip(front: &FrontRuntime) -> Option<(String, String)> {
    shown(front, "item_info").then(|| {
        (
            value(front, "item_info", "string_0"),
            value(front, "item_info", "string_1"),
        )
    })
}

fn tip(title: &str, line: &str) -> Option<(String, String)> {
    Some((title.to_owned(), line.to_owned()))
}

fn visible(front: &FrontRuntime, id: &str) -> bool {
    window_tree(front, WINDOW).is_visible(control(front, WINDOW, id))
}

/// Whether the covers or a frame show: the animation of IWN-089 plays.
fn animating(front: &FrontRuntime) -> bool {
    ["img_cover_01", "img_cover_02", "img_s_load_0", "img_s_load_1"]
        .into_iter()
        .any(|id| visible(front, id))
}

fn locked(front: &FrontRuntime) -> bool {
    item_core(front).locked(front.ui.windows.named_window(WINDOW).unwrap())
}

/// Opens the service and stages two of the five units into `in0` with a right click on `copy0`.
fn open_and_stage(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    send_signal(front, clock, OPEN_TIPS);
    assert!(shown(front, WINDOW));
    let copy = point(front, WINDOW, "copy0");
    click_at(front, clock, copy, MouseButton::Right);
}

/// IWN-050A (Q-2506): a staged input is an icon like any other: its tooltip shows in the context `service` with the
/// staged count, while the copy cell shows the rest of the stack. The empty result cell shows none.
#[test]
fn iwn_050a_q2506_a_staged_input_shows_its_tooltip_with_the_staged_count() {
    let (mut front, mut clock, _) = tips_session(bag_script(), "", "");
    open_and_stage(&mut front, &mut clock);

    hover(&mut front, &mut clock, WINDOW, "in0");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [2]", "Service [12]"),
        "the staged units"
    );
    hover(&mut front, &mut clock, WINDOW, "copy0");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [3]", "Service [12]"),
        "the rest of the stack"
    );
    hover(&mut front, &mut clock, WINDOW, "a_result");
    assert_eq!(tooltip(&front), None, "no result yet");
    hover(&mut front, &mut clock, WINDOW, "in0");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [2]", "Service [12]"),
        "again on return"
    );
}

/// IWN-050A (Q-2506): a preview's result shows its tooltip with the values of the reply's `result` (one unit,
/// durability 55), not the bag item's (five units, durability 12); the staged input keeps its own.
#[test]
fn iwn_050a_q2506_a_preview_result_shows_the_values_of_the_reply() {
    let script = on(
        bag_script(),
        request(0, ServiceAction::Preview),
        vec![reply(0, ServiceAction::Preview, None, 55)],
    );
    let (mut front, mut clock, recording) = tips_session(script, "", "");
    open_and_stage(&mut front, &mut clock);

    ui_click(&mut front, &mut clock, WINDOW, "btn_review");
    assert_eq!(service_requests(&recording), [request(0, ServiceAction::Preview)]);
    run_until(&mut front, &mut clock, |front| !locked(front));
    hover(&mut front, &mut clock, WINDOW, "a_result");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [1]", "Service [55]"),
        "the preview's result"
    );
    hover(&mut front, &mut clock, WINDOW, "in0");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [2]", "Service [12]"),
        "a preview changes nothing: the input stays staged"
    );
}

/// IWN-050A (Q-2506): from the send no staged or result cell shows a tooltip, nor while the reply's frames and covers
/// play; once they are done the perform's result shows with the values of the reply's `result` (one unit, durability
/// 77), not the bag item's at the same place (five units, durability 12).
#[test]
fn iwn_050a_q2506_a_perform_result_shows_the_values_of_the_reply_once_the_animation_ends() {
    let script = bag_script().on_send(
        request(0, ServiceAction::Perform),
        [(30, reply(0, ServiceAction::Perform, Some(at(BAG, 0)), 77))],
    );
    let (mut front, mut clock, recording) = tips_session(script, "", "");
    open_and_stage(&mut front, &mut clock);
    hover(&mut front, &mut clock, WINDOW, "in0");
    assert_eq!(tooltip(&front), tip("Fixture wares [2]", "Service [12]"));

    ui_click(&mut front, &mut clock, WINDOW, "btn_ok");
    assert_eq!(service_requests(&recording), [request(0, ServiceAction::Perform)]);
    hover(&mut front, &mut clock, WINDOW, "in0");
    assert!(locked(&front), "the request is pending");
    assert_eq!(tooltip(&front), None, "no tooltip from the send");
    hover(&mut front, &mut clock, WINDOW, "a_result");
    assert!(locked(&front), "the request is pending");
    assert_eq!(tooltip(&front), None, "no tooltip from the send");

    run_until(&mut front, &mut clock, |front| !locked(front));
    assert!(animating(&front), "the reply's frames play");
    let mut frames_seen = 0;
    while animating(&front) {
        assert_eq!(tooltip(&front), None, "no tooltip while the animation plays");
        frames_seen += 1;
        assert!(frames_seen < 100, "the animation never ended");
        clock.run(&mut front);
    }
    assert!(frames_seen > 10, "the animation played over {frames_seen} frames");
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [1]", "Service [77]"),
        "the perform's result once the covers are open"
    );
    frames(&mut front, &mut clock, 3);
    assert_eq!(
        tooltip(&front),
        tip("Fixture wares [1]", "Service [77]"),
        "the cursor still"
    );
    hover(&mut front, &mut clock, WINDOW, "in0");
    assert_eq!(tooltip(&front), None, "the perform emptied the input");
}

/// Stages with the service's text `required` and its entry left empty, then presses Confirm: nothing is sent.
fn confirm_without_text(rules: &str) -> FrontRuntime {
    let (mut front, mut clock, recording) = tips_session(bag_script(), rules, "text = \"required\"");
    open_and_stage(&mut front, &mut clock);
    assert!(visible(&front, "edit_name"), "staging shows the entry");
    ui_click(&mut front, &mut clock, WINDOW, "btn_ok");
    assert!(service_requests(&recording).is_empty(), "nothing is sent");
    front
}

/// IWN-088 (Q-2506): with `iwn.services.<key>.text_needed` an empty required text prints the service's own line.
#[test]
fn iwn_088_q2506_an_empty_required_text_prints_the_services_own_line() {
    let front = confirm_without_text("text_needed = 'items.fixture.pair_needed'");
    assert_eq!(hud_lines(&front, OWN_NEEDED), 1);
    assert_eq!(hud_lines(&front, SHARED_NEEDED), 0);
}

/// IWN-088 (Q-2506): without `text_needed` an empty required text prints `items.service.text_needed`.
#[test]
fn iwn_088_q2506_an_empty_required_text_prints_the_shared_line_by_default() {
    let front = confirm_without_text("");
    assert_eq!(hud_lines(&front, SHARED_NEEDED), 1);
    assert_eq!(hud_lines(&front, OWN_NEEDED), 0);
}
