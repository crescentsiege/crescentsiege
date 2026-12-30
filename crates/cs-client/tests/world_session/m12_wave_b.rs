//! Scripted acceptance walks for T-WKC-01 and T-WKC-08 (§8–§11).

use std::fmt::Write;

use cs_client::{
    front::{FrontRuntime, ScreenAction},
    session::{
        messages::{AreaSize, EntityKind, ItemInst, ItemSlot},
        stub::WorldRecording,
    },
};
use cs_engine::frame::FrameLoop;
use cs_formats::layout::NodeKind;
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent,
};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{controls::ControlState, message_box::BoxAnswer, tree::UiNode};

use super::super::{OTHER, OWN, movement_session_from, target_spawn};
use super::{C, S, World, WorldRequest, WorldScript, wave_a};

const NPC: u32 = 12;
const PROFILE: &str = r#"
[wkc]
wait_timeout = 0.6
no_reply = "wave_b.timeout"
unknown_result = "wave_b.unknown"

[wkc.duel]
challenged = "wave_b.challenged"
waiting = "wave_b.waiting"
fighting = "wave_b.fighting"
in_party = "wave_b.party"
result = { won="wave_b.won", lost="wave_b.lost", draw="wave_b.draw" }

[wkc.arena]
music = 1
music_fade = 0.25
visit = "wave_b.visit"
password_prompt = "wave_b.password"
count_prompt = "wave_b.count"
not_manager = "wave_b.manager"
kind = { clan="wave_b.clan", single="wave_b.single" }
state = { waiting="wave_b.waiting_room", playing="wave_b.playing" }
state_colour = { waiting=0xff123456 }

[wkc.arena.keys]
join = "j"
visit = "v"
create = "c"

[wkc.arena.stadium]
1 = "wave_b.stadium"

[wkc.arena.stadium_picture]
1 = "ui/fixture/stadium.ktx2"

[wkc.arena.rule]
1 = "wave_b.rule"

[wkc.report]
prompt = "wave_b.report"
empty = "wave_b.empty"
too_long = "wave_b.long"
fields = { target="wave_b.target", date="wave_b.date" }
labels = { cancel="wave_b.cancel", close="wave_b.close", consent="wave_b.consent", object="wave_b.object" }

[wkc.question]
prompt = "wave_b.ask"
asked = "wave_b.asked"
answered = "wave_b.answered"
no_answer = "wave_b.no_answer"
detained = "wave_b.detained"
remaining = "wave_b.remaining"

[wkc.windows.arena_list]
number = "02"
ids = { btn_game01 = "first_room" }

[wkc.codes.DuelState]
ok = { show="none" }
other = { text="wave_b.other", show="info", colour=0xff112233 }
offline = { text="wave_b.offline", show="info" }

[wkc.codes.ArenaResult.create]
ok = { text="wave_b.created" }
other = { text="wave_b.unknown" }
[wkc.codes.ArenaResult.join]
ok = { show="none" }
other = { text="wave_b.unknown" }
[wkc.codes.ArenaResult.spectate]
ok = { show="none" }
other = { text="wave_b.unknown" }
[wkc.codes.ArenaResult.leave]
ok = { text="wave_b.left" }
other = { text="wave_b.unknown" }
[wkc.codes.ArenaResult.list]
other = { text="wave_b.unknown" }

[wkc.codes.LobbyResult.enter]
ok = { show="none" }

[wkc.codes.ReportList]
ok = { show="none" }

[wkc.codes.ReportVoteResult]
ok = { show="none" }

[wkc.codes.MapVoteReply.open]
ok = { show="none" }
[wkc.codes.MapVoteReply.time]
ok = { show="none" }
[wkc.codes.MapVoteReply.maps]
ok = { show="none" }
[wkc.codes.MapVoteReply.vote]
ok = { show="none" }
other = { show="none" }

[wkc.map_vote.reply_pages]
voted = 24
vote_over = 70
already_voted = 61
not_authorised = 53

[[wkc.map_vote.pages]]
page=3
view="menu"
texts={"group_menu/Main_talk"="wave_b.menu", "group_menu/str_time"="wave_b.time"}
buttons=[{control="btn00",label="wave_b.maps",action="request:maps"}, {control="btn01",label="wave_b.results",action="request:results"}, {control="btn02",label="wave_b.close",action="close"}]

[[wkc.map_vote.pages]]
page=8
view="maps"
back_to=3
texts={"group_mapList/textmain_half_up"="wave_b.maps"}
buttons=[{control="btn00",label="wave_b.back",action="back"}]

[[wkc.map_vote.pages]]
page=15
view="chosen"
texts={"group_mapSelect/str_selectmap"="wave_b.chosen"}
buttons=[{control="btn00",label="wave_b.vote",action="request:vote"}, {control="btn01",label="wave_b.back",action="back"}]

[[wkc.map_vote.pages]]
page=24
view="voted"
texts={"group_mapResult/str_end"="wave_b.time"}
buttons=[{control="btn00",label="wave_b.results",action="request:results"}]

[[wkc.map_vote.pages]]
page=33
view="results"
texts={"group_mapResult/str_end"="wave_b.time"}
buttons=[{control="btn00",label="wave_b.back",action="page:3"}]

[[wkc.map_vote.pages]]
page=53
view="not_authorised"
texts={"group_mapSelect/str_selectmap"="wave_b.denied"}
buttons=[{control="btn00",label="wave_b.back",action="page:8"}]

[[wkc.map_vote.pages]]
page=61
view="already_voted"
texts={"group_mapSelect/str_selectmap"="wave_b.already"}
buttons=[{control="btn00",label="wave_b.back",action="page:8"}]

[[wkc.map_vote.pages]]
page=70
view="vote_over"
texts={"group_mapSelect/str_selectmap"="wave_b.over"}
buttons=[{control="btn00",label="wave_b.back",action="page:8"}]
"#;

const WORDS: &str = r#"
"wave_b.duel"="duel"
"wave_b.report_word"="report"
"wave_b.check_word"="check"
"wave_b.question_word"="question"
"wave_b.leave_word"="leavearena"
"wave_b.timeout"="No reply from stub"
"wave_b.unknown"="Result {code}"
"wave_b.other"="Duel result {code}"
"wave_b.offline"="Opponent is offline"
"wave_b.challenged"="{name} challenges you"
"wave_b.waiting"="Waiting for {name}"
"wave_b.fighting"="Fighting {name}"
"wave_b.party"="Leave the party first"
"wave_b.won"="Won against {name}"
"wave_b.lost"="Lost to {name}"
"wave_b.draw"="Drew with {name}"
"wave_b.visit"="Visit the arena?"
"wave_b.password"="Enter the password"
"wave_b.count"="Choose a count"
"wave_b.manager"="Only the manager"
"wave_b.created"="Room ready"
"wave_b.left"="Arena closed"
"wave_b.clan"="Group"
"wave_b.single"="Individual"
"wave_b.waiting_room"="Waiting for players"
"wave_b.playing"="Playing"
"wave_b.stadium"="Stadium One"
"wave_b.rule"="Rule One"
"wave_b.report"="Enter a charge"
"wave_b.empty"="Charge required"
"wave_b.long"="Charge too long"
"wave_b.target"="Target {name}"
"wave_b.date"="Filed {date}"
"wave_b.cancel"="Withdraw"
"wave_b.close"="Close"
"wave_b.consent"="Consent"
"wave_b.object"="Object"
"wave_b.votes"="Yes {yes} No {no}"
"wave_b.ask"="Enter a question"
"wave_b.asked"="Question: {question}"
"wave_b.answered"="Answer: {answer}"
"wave_b.no_answer"="No answer"
"wave_b.detained"="{name} detained"
"wave_b.remaining"="{count} detained"
"wave_b.menu"="Map ballot"
"wave_b.time"="{h} hours {m} minutes"
"wave_b.maps"="Maps"
"wave_b.results"="Results"
"wave_b.back"="Back"
"wave_b.chosen"="Choose {map}"
"wave_b.vote"="Vote"
"wave_b.denied"="Not authorised"
"wave_b.already"="Already voted"
"wave_b.over"="Vote over"
"wave_b.zone"="Test Crossing"
"#;

#[derive(Default)]
struct Controls {
    toml: String,
    next: i32,
}

impl Controls {
    fn add(&mut self, scope: &str, name: &str, kind: &str, extra: &str) {
        let x = 15 + self.next % 6 * 99;
        let y = 15 + self.next / 6 * 35;
        self.next += 1;
        writeln!(
            self.toml,
            "[[{scope}.children]]\nid={name:?}\nkind={kind:?}\nrect=[{x},{y},{},{}]\n{extra}",
            x + 93,
            y + 31
        )
        .unwrap();
    }

    fn text(&mut self, scope: &str, name: &str) {
        self.add(scope, name, "text", "font={role='ui',size=12}");
    }

    fn btn(&mut self, scope: &str, name: &str) {
        self.add(scope, name, "button", "");
    }

    fn entry(&mut self, scope: &str, name: &str) {
        self.add(scope, name, "entry", "font={role='ui',size=12}");
    }

    fn image(&mut self, scope: &str, name: &str) {
        self.add(scope, name, "image", "");
    }

    fn area(&mut self, scope: &str, name: &str) {
        self.add(scope, name, "area", "area_kind=0");
    }

    fn group(&mut self, name: &str) -> &'static str {
        writeln!(
            self.toml,
            "[[root.children]]\nid={name:?}\nkind='window'\nrect=[0,0,615,380]"
        )
        .unwrap();
        "root.children"
    }
}

fn fixture(missing_count_ok: bool) -> MemorySource {
    let mut list = Controls::default();
    list.text("root", "text_page");
    for button in [
        "btn_pre",
        "btn_next",
        "btn_refresh",
        "btn_create",
        "btn_visit",
        "btn_join",
        "btn_close",
    ] {
        list.btn("root", button);
    }
    for index in 1..=5 {
        let button = if index == 1 {
            "first_room".into()
        } else {
            format!("btn_game{index:02}")
        };
        list.add("root", &button, "button", "mode='toggle'");
        for label in [
            "text_gamename",
            "text_Manager",
            "text_battle_type",
            "text_battle_state",
        ] {
            list.text("root", &format!("{label}{index:02}"));
        }
    }

    let mut create = Controls::default();
    create.entry("root", "edit_name");
    create.entry("root", "edit_password");
    for button in ["btn_clan", "btn_individual", "btn_ok", "btn_cancel"] {
        create.btn("root", button);
    }

    let mut message = Controls::default();
    message.text("root", "text_message");
    message.btn("root", "btn_ok");
    let mut password = Controls::default();
    password.text("root", "text_message");
    password.entry("root", "edit_password");
    password.btn("root", "btn_ok");
    password.btn("root", "btn_cancel");
    let mut count = Controls::default();
    count.text("root", "message");
    count.entry("root", "edit_count");
    if !missing_count_ok {
        count.btn("root", "btn_ok");
    }
    count.btn("root", "btn_cancel");

    let mut lobby = Controls::default();
    for label in [
        "text_gamename",
        "text_managername",
        "text_money",
        "text_stadium",
        "text_gamerule",
        "text00",
        "text_team_0",
        "text_team_1",
    ] {
        lobby.text("root", label);
    }
    lobby.image("root", "img_stadium");
    for button in [
        "btn_stadium_up",
        "btn_stadium_down",
        "btn_game_up",
        "btn_game_down",
        "btn_money_up",
        "btn_money_down",
        "btn_start",
        "btn_ready",
        "btn_exit",
        "btn_groupready_0",
        "btn_groupready_1",
    ] {
        lobby.btn("root", button);
    }
    for list in ["list_duelusers_0", "list_duelusers_1"] {
        lobby.add(
            "root",
            list,
            "list",
            "font={role='ui',size=12}\nrow_colour=0xffdddddd",
        );
    }
    lobby.entry("root", "edit_chat");
    lobby.add("root", "scroll_chat", "scrollbar", "");
    lobby.add("root.children", "slider", "slider", "");
    for index in 0..4 {
        lobby.area("root", &format!("ba{index}"));
        lobby.text("root", &format!("bs{index}"));
    }
    let group = lobby.group("Inventory");
    for index in 0..3 {
        lobby.area(group, &format!("a{index}"));
        lobby.text(group, &format!("s{index}"));
    }
    lobby.btn(group, "btn_ok");
    lobby.btn(group, "btn_cancel");

    let mut reports = Controls::default();
    for label in [
        "text_cur_page",
        "text_total_page",
        "text_target",
        "text_reporting",
        "text_agreement",
        "text_date",
        "text_contents",
        "text_waring",
    ] {
        reports.text("root", label);
    }
    for index in 0..8 {
        for label in ["text_user", "text_agree", "text_opposite"] {
            reports.text("root", &format!("{label}{index}"));
        }
    }
    for button in ["btn_prev", "btn_next", "btn_close", "btn_doing0", "btn_doing1"] {
        reports.btn("root", button);
        if button.starts_with("btn_doing") {
            reports.text("root.children", "text_forward");
            reports.text("root.children", "text_back");
        }
    }
    reports.text("root", "str_npcname");
    // WKC-081A (Q-2519): the one text of the selected report's votes.
    reports.text("root", "text_yesno");

    let mut map = Controls::default();
    for index in 0..3 {
        map.btn("root", &format!("btn{index:02}"));
        map.text("root", &format!("btnstr{index:02}"));
    }
    let group = map.group("group_menu");
    map.text(group, "Main_talk");
    map.text(group, "str_time");
    let group = map.group("group_mapList");
    map.text(group, "textmain_half_up");
    map.text(group, "str_mapname");
    for index in 0..4 {
        map.image(group, &format!("img_map{index}"));
    }
    map.btn(group, "btn_left");
    map.btn(group, "btn_right");
    let group = map.group("group_mapSelect");
    map.image(group, "img_mainmap");
    map.text(group, "str_selectmap");
    let group = map.group("group_mapResult");
    map.text(group, "str_end");
    for index in 0..4 {
        map.image(group, &format!("img_result{index}"));
        map.text(group, &format!("str_num{index}"));
    }
    // NQP-020A (Q-2420): the text a profile may name for the NPC's name.
    map.text("root", "str_npcname");

    let mut player_menu = Controls::default();
    player_menu.btn("root", "btn_dynamic00");

    let mut castle_guard = Controls::default();
    castle_guard.btn("root", "btn_sudden");

    let layouts = [
        ("arena_list", [0, 0, 615, 310], list.toml.as_str()),
        ("arena_create", [0, 0, 615, 92], create.toml.as_str()),
        ("arena_message", [0, 0, 615, 92], message.toml.as_str()),
        ("arena_password", [0, 0, 615, 92], password.toml.as_str()),
        ("arena_count", [0, 0, 615, 92], count.toml.as_str()),
        ("arena_lobby", [0, 0, 615, 380], lobby.toml.as_str()),
        ("report_check", [0, 0, 615, 340], reports.toml.as_str()),
        ("map_vote", [0, 0, 615, 380], map.toml.as_str()),
        ("player_menu", [0, 0, 120, 65], player_menu.toml.as_str()),
        ("castle_guard", [0, 0, 120, 65], castle_guard.toml.as_str()),
    ];
    let mut source = wave_a::fixture(PROFILE, &layouts, "");
    source.insert(cs_profile::MANIFEST_ID,
        "name='war-wave-b'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc','social']");
    source.insert(
        "profile/social.toml",
        r#"
[menu]
dynamic = [{ label = "wave_b.duel", action = "duel" }]
"#,
    );
    let path = "ui/message.cslayout";
    let mut boxes =
        cs_formats::layout::read(&source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let mut title = boxes
        .root
        .children
        .iter()
        .find(|child| child.id == "message")
        .unwrap()
        .clone();
    title.id = "title".into();
    title.rect = [5, 5, 195, 20];
    let mut entry = title.clone();
    entry.id = "entry".into();
    entry.rect = [5, 41, 195, 58];
    let NodeKind::Text(text) = title.kind.clone() else {
        unreachable!()
    };
    entry.kind = NodeKind::Entry(cs_formats::layout::Entry {
        text,
        password: false,
        digits: false,
        multi_line: false,
        auto_scroll: true,
        replace_on_first_key: false,
        max_bytes: 32,
    });
    let mut cancel = boxes
        .root
        .children
        .iter()
        .find(|child| child.id == "ok")
        .unwrap()
        .clone();
    cancel.id = "cancel".into();
    boxes.root.children.extend([title, entry, cancel]);
    source.insert(path, cs_formats::layout::write(&boxes).unwrap());

    let hud = cs_testdata::hud::HUD.replace(
        "cmd.list = [",
        r#"cmd.list = [
  {word="wave_b.duel", action="wkc.duel"},
  {word="wave_b.report_word", action="wkc.report"},
  {word="wave_b.check_word", action="wkc.report_list"},
  {word="wave_b.question_word", action="wkc.question"},
  {word="wave_b.leave_word", action="wkc.arena.leave"},
"#,
    );
    let hud = format!("chat.channels = [{{ name='normal', prefix='!', send='say', route='chat' }}]\n{hud}");
    let bindings_path = cs_profile::engine::controls::BINDINGS_FILE;
    let bindings = source.read(bindings_path, cs_profile::MAX_FILE_BYTES).unwrap();
    let bindings = String::from_utf8(bindings).unwrap();
    source
        .with(
            bindings_path,
            format!("{bindings}\n[[bind]]\naction='hide_all'\nkeys=['KeyH']"),
        )
        .with("profile/hud.toml", hud)
        .with("strings/en/war_test.toml", "\n")
        .with("strings/en/wave_b.toml", WORDS)
}

type Request = super::C;

struct Walk {
    front: FrontRuntime,
    clock: FrameLoop,
    log: WorldRecording,
}

impl Walk {
    fn start(script: WorldScript, source: &MemorySource) -> Self {
        let (front, clock, log) = movement_session_from(script, source, |content| {
            wave_a::table(
                content,
                "zones",
                r#"
[[row]]
id=14
name="wave_b.zone"
label="wave_b.zone"
zone="zones/fixture.cszone"
environment="environment/fixture.csenv"
vote_picture="ui/fixture/vote.ktx2"

[[row]]
id=15
name="wave_b.zone"
label="wave_b.zone"
zone="zones/fixture.cszone"
environment="environment/fixture.csenv"
"#,
            );
        });
        Self { front, clock, log }
    }

    fn step(&mut self) {
        self.clock.run(&mut self.front);
    }

    fn wait(&mut self, frames: u32) {
        for _ in 0..frames {
            self.step();
        }
    }

    fn inject(&mut self, action: u16) {
        self.front.send_world(World::Emote { action }).unwrap();
        self.step();
    }

    fn key(&mut self, code: KeyCode, logical: LogicalKey) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: logical.clone(),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
            self.step();
        }
    }

    fn named(&mut self, code: KeyCode, named: NamedKey) {
        self.key(code, LogicalKey::Named(named));
    }

    fn enter(&mut self) {
        self.named(KeyCode::Enter, NamedKey::Enter);
    }

    fn escape(&mut self) {
        self.named(KeyCode::Escape, NamedKey::Escape);
    }

    fn type_text(&mut self, text: &str) {
        self.front
            .queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
        self.step();
    }

    fn command(&mut self, text: &str) {
        self.enter();
        self.type_text(text);
        self.enter();
    }

    fn box_(&self) -> &str {
        &self.front.ui.messages.focused().unwrap().request().text
    }

    fn answer(&mut self, answer: BoxAnswer, text: Option<&str>) {
        let role = self.front.ui.messages.focused().unwrap().request().role.clone();
        assert!(self.front.dispatch(ScreenAction::BoxAnswer {
            role,
            answer,
            text: text.map(str::to_owned)
        }));
        self.step();
    }

    fn point(&self, window: &str, path: &str) -> CursorPosition {
        let [l, t, r, b] = self.node(window, path).rect;
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        }
    }

    fn click(&mut self, window: &str, path: &str) {
        let point = self.point(window, path);
        self.click_at(point);
    }

    /// A click on a layout control by its path, bound or not.
    fn click_layout(&mut self, window: &str, path: &str) {
        let window = self.front.ui.windows.named_window(window).unwrap();
        let tree = &self.front.ui.windows.window(window).unwrap().tree;
        let [l, t, r, b] = tree.node(tree.find([path]).unwrap()).unwrap().rect;
        self.click_at(CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        });
    }

    fn click_at(&mut self, point: CursorPosition) {
        self.front.queue_input(InputEvent::CursorMoved(point));
        self.step();
        self.pointer(point, ButtonState::Pressed);
        self.pointer(point, ButtonState::Released);
        self.step();
    }

    fn pointer(&mut self, position: CursorPosition, state: ButtonState) {
        self.front.queue_input(InputEvent::CursorMoved(position));
        self.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        self.step();
    }

    fn drag(&mut self, from: &str, to: &str) {
        self.pointer(self.point("arena_lobby", from), ButtonState::Pressed);
        self.pointer(self.point("arena_lobby", to), ButtonState::Released);
        self.step();
    }

    fn node(&self, name: &str, path: &str) -> &UiNode {
        let window = self.front.ui.windows.named_window(name).unwrap();
        let id = self.front.hud().unwrap().m12_control(name, path).unwrap();
        self.front
            .ui
            .windows
            .window(window)
            .unwrap()
            .tree
            .node(id)
            .unwrap()
    }

    fn text(&self, name: &str, path: &str) -> &str {
        self.node(name, path).text.as_deref().unwrap_or_default()
    }

    fn visible(&self, name: &str) -> bool {
        self.front
            .ui
            .windows
            .named_window(name)
            .and_then(|id| self.front.ui.windows.window(id))
            .unwrap()
            .visible()
    }

    fn requests(&self) -> Vec<Request> {
        self.log
            .requests()
            .into_iter()
            .filter_map(|row| match row.request {
                WorldRequest::M12(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn line(&self, text: &str) -> bool {
        self.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == text)
            || self
                .front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == text)
    }
}

fn push(script: WorldScript, trigger: u16, messages: impl IntoIterator<Item = S>) -> WorldScript {
    script.on_send(
        World::Emote { action: trigger },
        messages.into_iter().map(|msg| (0, msg)),
    )
}

fn duel(state: super::DuelPhase, code: super::WkcCode, result: Option<super::DuelResult>) -> S {
    S::DuelState {
        state,
        other: Some("Rival".into()),
        code,
        result,
    }
}

#[test]
fn t_wkc_08_duel_decisions_results_party_gate_and_wait() {
    use super::{
        DuelPhase::{Challenged, Fighting, None as NoDuel, Waiting},
        DuelResult::*,
        WkcCode::*,
    };
    let challenge = C::DuelChallenge {
        target: "Rival".into(),
    };
    let yes = C::DuelAnswer { accept: true };
    let no = C::DuelAnswer { accept: false };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 1, 0))
        .on_send(challenge.clone(), [(0, duel(Waiting, Ok, None))])
        .on_send(no.clone(), [(0, duel(NoDuel, Cancelled, None))])
        .on_send(yes.clone(), [(0, duel(Fighting, Ok, None))])
        .on_send(no.clone(), [(0, duel(NoDuel, Declined, None))]);
    let script = push(script, 1, [duel(Challenged, Ok, None)]);
    let script = push(script, 2, [duel(Challenged, Ok, None)]);
    let script = push(
        script,
        3,
        [
            duel(NoDuel, Ok, Some(Won)),
            duel(NoDuel, Ok, Some(Lost)),
            duel(NoDuel, Ok, Some(Draw)),
        ],
    );
    let script = push(script, 4, [duel(NoDuel, Offline, None)]);
    let script = push(
        script,
        5,
        [S::EntityState {
            id: OWN,
            hp_pct: 100,
            state: cs_client::session::messages::state_bits::IN_PARTY,
        }],
    );
    let mut walk = Walk::start(script, &fixture(false));
    walk.command("/duel Rival");
    assert_eq!(walk.box_(), "Waiting for Rival");
    walk.escape();
    assert!(walk.line("Duel result cancelled"));
    walk.inject(1);
    assert_eq!(walk.box_(), "Rival challenges you");
    walk.answer(BoxAnswer::Yes, None);
    assert!(walk.line("Fighting Rival"));
    walk.inject(2);
    walk.answer(BoxAnswer::No, None);
    assert!(walk.line("Duel result declined"));
    walk.inject(3);
    for text in ["Won against Rival", "Lost to Rival", "Drew with Rival"] {
        assert!(walk.line(text), "{text}");
    }
    walk.inject(4);
    assert!(walk.line("Opponent is offline"));
    assert_eq!(walk.requests(), [challenge.clone(), no.clone(), yes, no]);

    walk.command("/duel Rival");
    walk.command("/duel Rival");
    assert_eq!(
        walk.requests()
            .iter()
            .filter(|request| **request == challenge)
            .count(),
        2
    );
    walk.wait(16);
    assert!(walk.line("No reply from stub"));
    walk.inject(5);
    let before = walk.requests();
    walk.command("/duel Rival");
    assert_eq!(walk.requests(), before);
    assert!(walk.line("Leave the party first"));
}

/// WKC-071 (Q-2490): a duel that only moves the two (`duel.mode = move`) ends with `DuelState { none, ok }` and no
/// result: it closes the waiting and challenge boxes and prints nothing.
#[test]
fn wkc_071_q_2490_duel_none_ok_without_a_result_closes_the_boxes_and_prints_nothing() {
    use super::{
        DuelPhase::{Challenged, None as NoDuel, Waiting},
        WkcCode::Ok,
    };
    let challenge = C::DuelChallenge {
        target: "Rival".into(),
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 1, 0))
        .on_send(challenge, [(0, duel(Waiting, Ok, None))]);
    let script = push(script, 1, [duel(NoDuel, Ok, None)]);
    let script = push(script, 2, [duel(Challenged, Ok, None)]);
    let script = push(script, 3, [duel(NoDuel, Ok, None)]);
    let mut walk = Walk::start(script, &fixture(false));
    let printed = |walk: &Walk| {
        let hud = walk.front.hud().unwrap();
        (
            hud.lines().len(),
            hud.chat_lines(true).count(),
            hud.chat_lines(false).count(),
        )
    };
    let open = |walk: &Walk| walk.front.ui.messages.focused().is_some();
    walk.command("/duel Rival");
    assert_eq!(walk.box_(), "Waiting for Rival");
    let before = printed(&walk);
    walk.inject(1);
    assert!(!open(&walk), "the waiting box closes");
    assert_eq!(printed(&walk), before);
    walk.inject(2);
    assert_eq!(walk.box_(), "Rival challenges you");
    let before = printed(&walk);
    walk.inject(3);
    assert!(!open(&walk), "the challenge box closes");
    assert_eq!(printed(&walk), before);
}

/// WKC-071 (Q-2505): with `wkc.duel.own_answer_text` false, the `none` that follows the player's own Cancel (the
/// challenger withdrawing) or No (the one challenged refusing) closes the box and prints nothing. The other player's
/// `none`, and one that comes without an own answer (the time to answer ran out), print as before. True, the
/// default, prints all four.
#[test]
fn wkc_071_q_2505_own_answer_text_quiets_only_the_players_own_refusal() {
    use super::{
        DuelPhase::{Challenged, None as NoDuel, Waiting},
        WkcCode::{Cancelled, Declined, Ok},
    };
    for own_answer_text in [true, false] {
        let challenge = C::DuelChallenge {
            target: "Rival".into(),
        };
        let no = C::DuelAnswer { accept: false };
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 1, 0))
            .on_send(challenge.clone(), [(0, duel(Waiting, Ok, None))])
            .on_send(no.clone(), [(0, duel(NoDuel, Cancelled, None))])
            .on_send(no, [(0, duel(NoDuel, Declined, None))])
            .on_send(challenge, [(0, duel(Waiting, Ok, None))]);
        let script = push(script, 1, [duel(Challenged, Ok, None)]);
        let script = push(script, 2, [duel(NoDuel, Declined, None)]);
        let script = push(script, 3, [duel(Challenged, Ok, None)]);
        let script = push(script, 4, [duel(NoDuel, Cancelled, None)]);
        let profile = PROFILE.replace(
            "[wkc.duel]\n",
            &format!("[wkc.duel]\nown_answer_text = {own_answer_text}\n"),
        );
        assert_ne!(profile, PROFILE);
        let mut walk = Walk::start(script, &fixture(false).with("profile/wkc.toml", profile));
        let count = |walk: &Walk, text: &str| {
            walk.front
                .hud()
                .unwrap()
                .chat_lines(true)
                .filter(|line| line.text == text)
                .count()
        };
        let open = |walk: &Walk| walk.front.ui.messages.focused().is_some();
        let (cancelled, declined) = ("Duel result cancelled", "Duel result declined");
        let own = usize::from(own_answer_text);

        // The challenger withdraws: its own Cancel.
        walk.command("/duel Rival");
        assert_eq!(walk.box_(), "Waiting for Rival");
        walk.escape();
        assert!(!open(&walk), "{own_answer_text}: the waiting box closes");
        assert_eq!(
            count(&walk, cancelled),
            own,
            "{own_answer_text}: withdrawing challenger"
        );
        // The one challenged refuses: its own No.
        walk.inject(1);
        assert_eq!(walk.box_(), "Rival challenges you");
        walk.answer(BoxAnswer::No, None);
        assert!(!open(&walk), "{own_answer_text}: the challenge box closes");
        assert_eq!(count(&walk, declined), own, "{own_answer_text}: refuser");
        // The other player refuses this player's challenge.
        walk.command("/duel Rival");
        assert_eq!(walk.box_(), "Waiting for Rival");
        walk.inject(2);
        assert!(!open(&walk));
        assert_eq!(
            count(&walk, declined),
            own + 1,
            "{own_answer_text}: the other player's refusal"
        );
        // The time to answer runs out without an answer of one's own.
        walk.inject(3);
        assert_eq!(walk.box_(), "Rival challenges you");
        walk.inject(4);
        assert!(!open(&walk));
        assert_eq!(count(&walk, cancelled), own + 1, "{own_answer_text}: timeout");
        assert_eq!(
            walk.requests().len(),
            4,
            "{own_answer_text}: two challenges and two refusals"
        );
    }
}

/// WKC-071 (Q-2509): `DuelState { none, ok }` without a result prints nothing whatever the profile's codes
/// hold. With no `ok` row the `other` text ("Duel result {code}") isn't used; a real refusal (`declined`)
/// still prints it.
#[test]
fn wkc_071_q_2509_none_ok_prints_nothing_without_an_ok_row() {
    use super::{
        DuelPhase::{Challenged, None as NoDuel, Waiting},
        WkcCode::{Declined, Ok},
    };
    let profile = PROFILE.replace(
        "ok = { show=\"none\" }\nother = { text=\"wave_b.other\"",
        "other = { text=\"wave_b.other\"",
    );
    assert_ne!(profile, PROFILE, "the profile has no `ok` row for DuelState");
    let challenge = C::DuelChallenge {
        target: "Rival".into(),
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 1, 0))
        .on_send(challenge, [(0, duel(Waiting, Ok, None))]);
    let script = push(script, 1, [duel(NoDuel, Ok, None)]);
    let script = push(script, 2, [duel(Challenged, Ok, None)]);
    let script = push(script, 3, [duel(NoDuel, Ok, None)]);
    let script = push(script, 4, [duel(NoDuel, Declined, None)]);
    let mut walk = Walk::start(script, &fixture(false).with("profile/wkc.toml", profile));
    let printed = |walk: &Walk| {
        let hud = walk.front.hud().unwrap();
        (
            hud.lines().len(),
            hud.chat_lines(true).count(),
            hud.chat_lines(false).count(),
        )
    };
    let open = |walk: &Walk| walk.front.ui.messages.focused().is_some();
    walk.command("/duel Rival");
    assert_eq!(walk.box_(), "Waiting for Rival");
    let before = printed(&walk);
    walk.inject(1);
    assert!(!open(&walk), "the waiting box closes");
    assert_eq!(printed(&walk), before, "the challenger's `ok` prints nothing");
    walk.inject(2);
    assert_eq!(walk.box_(), "Rival challenges you");
    let before = printed(&walk);
    walk.inject(3);
    assert!(!open(&walk), "the challenge box closes");
    assert_eq!(
        printed(&walk),
        before,
        "the accepting player's `ok` prints nothing"
    );
    assert!(!walk.line("Duel result ok"));
    walk.inject(4);
    assert!(walk.line("Duel result declined"), "a real refusal still prints");
}

/// WKC-002 (Q-2510): the code `ok` never uses `other`; without a row of its own it shows nothing. `ArenaResult`'s
/// `create`, `join` and `spectate` without an `ok` row print nothing, and the client still acts on them: the
/// windows close and the spectator can leave.
#[test]
fn wkc_002_q_2510_arena_ok_without_a_row_prints_nothing_and_still_acts() {
    use super::{ArenaKind::Single, ArenaOp::*, LobbyAction, WkcCode::Ok};
    let mut profile = PROFILE.to_owned();
    for row in [
        "[wkc.codes.ArenaResult.create]\nok = { text=\"wave_b.created\" }\n",
        "[wkc.codes.ArenaResult.join]\nok = { show=\"none\" }\n",
        "[wkc.codes.ArenaResult.spectate]\nok = { show=\"none\" }\n",
    ] {
        let header = row.lines().next().unwrap();
        assert!(profile.contains(row), "{row}");
        profile = profile.replace(row, &format!("{header}\n"));
    }
    let shown = |walk: &Walk, name: &str| {
        walk.front
            .ui
            .windows
            .named_window(name)
            .and_then(|id| walk.front.ui.windows.window(id))
            .is_some_and(|window| window.visible())
    };
    let printed = |walk: &Walk| {
        let hud = walk.front.hud().unwrap();
        (hud.lines().len(), walk.front.ui.messages.focused().is_some())
    };
    let join = |spectate| C::ArenaJoin {
        npc: NPC,
        room: 9,
        spectate,
        password: None,
    };
    let create = C::ArenaCreate {
        npc: NPC,
        kind: Single,
        name: "Trial".into(),
        password: Some("key".into()),
    };
    let start = |request: C, op| {
        let script = push(WorldScript::new(OWN), 1, [arena_list(0, vec![room(9, false)])])
            .on_send(request, [(0, arena_result(op, Ok))]);
        let mut walk = Walk::start(script, &fixture(false).with("profile/wkc.toml", profile.clone()));
        walk.inject(1);
        assert!(walk.visible("arena_list"));
        walk
    };

    // Spectate: the list closes and the player watches (can leave the arena).
    let mut walk = start(join(true), Spectate);
    walk.click("arena_list", "btn_visit");
    assert_eq!(walk.text("arena_message", "text_message"), "Visit the arena?");
    let before = printed(&walk);
    walk.click("arena_message", "btn_ok");
    assert!(walk.requests().contains(&join(true)));
    assert!(!shown(&walk, "arena_list") && !shown(&walk, "arena_message"));
    assert_eq!(printed(&walk), before, "spectate prints nothing");
    walk.command("/leavearena");
    assert!(
        walk.requests().contains(&C::LobbyAction {
            action: LobbyAction::Leave
        }),
        "spectating"
    );

    // Join: the list closes.
    let mut walk = start(join(false), Join);
    let before = printed(&walk);
    walk.click("arena_list", "btn_join");
    assert!(walk.requests().contains(&join(false)));
    assert!(!shown(&walk, "arena_list") && !shown(&walk, "arena_message"));
    assert_eq!(printed(&walk), before, "join prints nothing");

    // Create: the create and list windows close.
    let mut walk = start(create.clone(), Create);
    walk.click("arena_list", "btn_create");
    walk.click("arena_create", "btn_individual");
    walk.click("arena_create", "edit_name");
    walk.type_text("Trial");
    walk.named(KeyCode::Tab, NamedKey::Tab);
    walk.type_text("key");
    let before = printed(&walk);
    walk.enter();
    assert!(walk.requests().contains(&create));
    assert!(!shown(&walk, "arena_create") && !shown(&walk, "arena_list"));
    assert!(!shown(&walk, "arena_message"), "create prints nothing");
    assert_eq!(printed(&walk), before, "create prints nothing");
}

/// WKC-002 (Q-2510): `ReportVoteResult` `ok` without an `ok` row prints nothing (not the `other` text) and the
/// client still asks for the page again; `ReportResult`, whose table has an `ok` row, still shows it.
#[test]
fn wkc_002_q_2510_report_vote_ok_without_a_row_prints_nothing_and_an_ok_row_still_shows() {
    use super::{ReportVote::Consent, WkcCode::Ok};
    let vote_rows = "[wkc.codes.ReportVoteResult]\nok = { show=\"none\" }\n";
    assert!(PROFILE.contains(vote_rows));
    let profile = PROFILE.replace(
        vote_rows,
        "[wkc.codes.ReportVoteResult]\nother = { text=\"wave_b.unknown\" }\n\n\
         [wkc.codes.ReportResult]\nok = { text=\"war_test.reported\" }\n",
    );
    let strings = "\"war_test.reported\"=\"Report filed\"\n";
    let submit = C::Report {
        name: "Rival".into(),
        charge: "Charge {n}".into(),
    };
    let request = C::ReportListRequest { page: 1 };
    let vote = C::ReportVote {
        report: 2,
        vote: Consent,
    };
    let theirs = || vec![report(2, "Other", false)];
    let script = WorldScript::new(OWN)
        .on_send(submit.clone(), [(0, S::ReportResult { code: Ok })])
        .on_send(request.clone(), [(0, report_list(1, theirs(), Ok))])
        .on_send(vote.clone(), [(0, S::ReportVoteResult { report: 2, code: Ok })])
        .on_send(request.clone(), [(0, report_list(1, theirs(), Ok))]);
    let script = push(
        script,
        1,
        [S::EntityStanding {
            id: OWN,
            standing: super::Standing { title: 1, flags: 0 },
        }],
    );
    let source = fixture(false)
        .with("profile/wkc.toml", profile)
        .with("strings/en/war_test.toml", strings);
    let mut walk = Walk::start(script, &source);
    walk.command("/report Rival");
    walk.type_text("Charge {n}");
    walk.enter();
    assert_eq!(walk.requests(), [submit]);
    assert_eq!(walk.box_(), "Report filed", "an `ok` row of its own still shows");
    walk.answer(BoxAnswer::Ok, None);

    walk.inject(1);
    walk.command("/check");
    assert_eq!(walk.text("report_check", "text_target"), "Target Other");
    let lines = walk.front.hud().unwrap().lines().len();
    walk.click("report_check", "btn_doing0");
    walk.wait(2);
    assert!(
        walk.requests().ends_with(&[vote, request]),
        "the page is asked for again"
    );
    assert!(
        walk.front.ui.messages.focused().is_none(),
        "the vote prints nothing"
    );
    assert_eq!(walk.front.hud().unwrap().lines().len(), lines);
    assert!(walk.visible("report_check"));
}

/// WKC-080, HLP-043: the wave's fixture with the command list (F10), its argument prompt and `move_forward` (W).
/// `report` and `question` are the first category's two rows and ask for their argument unless a player is
/// targeted; an `ok` `ReportResult` shows "Report filed".
fn command_prompt_fixture() -> MemorySource {
    let read = |source: &MemorySource, path: &str| {
        String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap()
    };
    let mut source = fixture(false);
    let mut hud = read(&source, "profile/hud.toml");
    for word in ["report", "question"] {
        let row = format!(r#"{{word="wave_b.{word}_word", action="wkc.{word}"}}"#);
        assert!(hud.contains(&row), "{row}");
        let listed = row.replace(
            '}',
            r#", listed=true, category=0, prompt="unless_player_target"}"#,
        );
        hud = hud.replace(&row, &listed);
    }
    let hud = format!("cmd.categories = [{{ text=\"wave_b.report_word\" }}]\n{hud}");
    let bindings_path = cs_profile::engine::controls::BINDINGS_FILE;
    let bindings = format!(
        "{}\n[[bind]]\naction='window:command_list'\nkeys=['F10']\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n",
        read(&source, bindings_path)
    );
    let registry_path = cs_formats::layout::registry::ASSET_ID;
    let mut registry: toml::Table = read(&source, registry_path).parse().unwrap();
    let mut list = Controls::default();
    list.add("root", "list_categories", "list", "font={role='ui',size=12}");
    list.add("root", "list_commands", "list", "font={role='ui',size=12}");
    list.btn("root", "btn_close");
    let mut prompt = Controls::default();
    prompt.text("root", "txt_command");
    prompt.entry("root", "edit_arg");
    prompt.btn("root", "btn_ok");
    prompt.btn("root", "btn_cancel");
    for (name, nodes) in [("command_list", list.toml), ("command_prompt", prompt.toml)] {
        let asset = format!("ui/war_test/{name}.cslayout");
        registry.insert(
            name.into(),
            toml::Value::Table(toml::Table::from_iter([("layout".into(), asset.clone().into())])),
        );
        source.insert(
            asset,
            format!("format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,615,92]\n{nodes}"),
        );
    }
    source
        .with(registry_path, toml::to_string(&registry).unwrap())
        .with(bindings_path, bindings)
        .with("profile/hud.toml", hud)
        .with(
            "profile/wkc.toml",
            format!("{PROFILE}\n[wkc.codes.ReportResult]\nok = {{ text=\"war_test.reported\" }}\n"),
        )
        .with(
            "strings/en/war_test.toml",
            "\"war_test.reported\"=\"Report filed\"\n",
        )
}

impl Walk {
    /// Opens the command list, runs its command `word`, which asks for an argument, and moves the prompt to the
    /// top-left corner, clear of the boxes (HLP-042, HLP-043).
    fn open_command_prompt(&mut self, word: &str) {
        self.key(KeyCode::F10, LogicalKey::Character("fixture".into()));
        assert!(self.visible("command_list"));
        self.named(KeyCode::Tab, NamedKey::Tab);
        let ControlState::List(list) = &self.layout_node("command_list", "list_commands").control else {
            unreachable!()
        };
        let row = list.rows().iter().position(|row| row.text == word).unwrap();
        for _ in 0..row {
            self.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
        }
        self.enter();
        assert!(self.visible("command_prompt"));
        let id = self.front.ui.windows.named_window("command_prompt").unwrap();
        self.front.ui.windows.move_to(id, [0, 0]);
        self.step();
        assert!(self.prompt_focused(), "HLP-043: `edit_arg` is focused");
    }

    fn layout_node(&self, window: &str, path: &str) -> &UiNode {
        let window = self.front.ui.windows.named_window(window).unwrap();
        let tree = &self.front.ui.windows.window(window).unwrap().tree;
        tree.node(tree.find([path]).unwrap()).unwrap()
    }

    fn layout_text(&self, window: &str, path: &str) -> &str {
        self.layout_node(window, path).text.as_deref().unwrap_or_default()
    }

    /// Whether the command prompt's `edit_arg` has the text focus.
    fn prompt_focused(&self) -> bool {
        let window = self.front.ui.windows.named_window("command_prompt").unwrap();
        let tree = &self.front.ui.windows.window(window).unwrap().tree;
        tree.focused_entry().is_some() && tree.focused_entry() == tree.find(["edit_arg"])
    }

    /// The focused box's entry text, once that box is clear of the moved prompt.
    fn box_entry(&self) -> &str {
        let message = self.front.ui.messages.focused().unwrap();
        let root = message.tree.node(message.tree.root().unwrap()).unwrap().rect;
        let prompt = self.front.ui.windows.named_window("command_prompt").unwrap();
        let [l, t, r, b] = self.front.ui.windows.window(prompt).unwrap().rect();
        assert!(
            root[0] >= r || root[2] <= l || root[1] >= b || root[3] <= t,
            "the box {root:?} covers the prompt"
        );
        message.prompt_text().unwrap()
    }

    /// Presses and releases `move_forward` (W) with the text a keyboard sends with it; whether the game saw the
    /// action.
    fn movement_key(&mut self) -> bool {
        let event = |state| {
            InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(KeyCode::KeyW),
                logical: LogicalKey::Character("w".into()),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            })
        };
        self.front.queue_input(event(ButtonState::Pressed));
        self.front
            .queue_input(InputEvent::Text(TextEvent::Chars("w".into())));
        self.step();
        let moved = self
            .front
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "move_forward");
        self.front.queue_input(event(ButtonState::Released));
        self.step();
        moved
    }

    fn click_box(&mut self, path: &str) {
        let message = self.front.ui.messages.focused().unwrap();
        let [l, t, r, b] = message
            .tree
            .node(message.tree.find([path]).unwrap())
            .unwrap()
            .rect;
        self.click_at(CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        });
    }
}

// WKC-080, UIS-050A (Q-2529), HLP-043: a report run from the command prompt posts its charge box over the prompt, and
// the box has the keyboard from the moment it opens: the charge typed goes into its entry, the prompt's stays empty,
// and OK sends it. The prompt stays open without the caret: under the "Report filed" box that follows and once that
// closes, typing reaches no entry and `move_forward` reaches the game, until a click on `edit_arg` gives it the keys.
#[test]
fn wkc_080_uis_050a_hlp_043_a_report_run_from_the_command_prompt_types_into_its_charge_box() {
    let submit = C::Report {
        name: "Rival".into(),
        charge: "Charge {n}".into(),
    };
    let script = WorldScript::new(OWN).on_send(
        submit.clone(),
        [(
            0,
            S::ReportResult {
                code: super::WkcCode::Ok,
            },
        )],
    );
    let mut walk = Walk::start(script, &command_prompt_fixture());
    walk.open_command_prompt("report");
    assert_eq!(walk.layout_text("command_prompt", "txt_command"), "/report");
    walk.type_text("Rival");
    walk.enter();
    assert_eq!(walk.box_(), "Enter a charge");
    assert!(!walk.prompt_focused(), "the box's entry has the caret");
    walk.type_text("Charge {n}");
    assert_eq!(walk.box_entry(), "Charge {n}");
    assert_eq!(
        walk.layout_text("command_prompt", "edit_arg"),
        "",
        "nothing reaches the prompt behind it"
    );
    walk.enter();
    assert_eq!(walk.requests(), [submit]);
    assert!(walk.visible("command_prompt"), "HLP-043: the prompt stays open");
    assert!(!walk.prompt_focused(), "UIS-050A: the focus is not given back");

    assert_eq!(walk.box_(), "Report filed");
    walk.type_text("Other");
    walk.escape();
    assert!(walk.front.ui.messages.focused().is_none());
    walk.type_text("Other");
    assert!(walk.movement_key(), "the movement key reaches the game");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "");
    assert!(!walk.prompt_focused());
    walk.click_layout("command_prompt", "edit_arg");
    assert!(walk.prompt_focused());
    walk.type_text("Other");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "Other");
}

// WKC-080, UIS-050A (Q-2529): the GM's question entry, run from the command prompt, has the keyboard too. A click on
// the prompt's entry gives that entry the keys while it is focused (UIS-050: a command entry is focused); a click
// back on the box's entry takes them back, so the question goes into the box, and Escape (the box's OK) sends it. The
// prompt stays open without the caret: once the status box that follows closes, `move_forward` reaches the game and
// nothing reaches `edit_arg` until a click on it. A box without an entry then leaves the focused prompt its typing.
#[test]
fn wkc_080_uis_050a_a_click_on_the_question_box_entry_takes_the_keys_back_from_the_command_prompt() {
    use super::{QuestionOp::*, WkcCode::Offline};
    let ask = C::Question {
        op: Ask,
        name: Some("Rival".into()),
        text: Some("Why {so}".into()),
        count: None,
        code: None,
    };
    let script =
        WorldScript::new(OWN).on_send(ask.clone(), [(0, question(Status, None, None, Some(Offline)))]);
    let script = push(
        script,
        1,
        [S::Reported {
            reporter: "Witness".into(),
            charge: "Filed against you".into(),
            date: 1_700_000_000,
        }],
    );
    let mut walk = Walk::start(script, &command_prompt_fixture());
    walk.front.input.world.gm_level = 2;
    walk.open_command_prompt("question");
    assert_eq!(walk.layout_text("command_prompt", "txt_command"), "/question");
    walk.type_text("Rival");
    walk.enter();
    assert_eq!(walk.box_(), "Enter a question");
    assert!(!walk.prompt_focused());

    walk.click_layout("command_prompt", "edit_arg");
    assert!(walk.prompt_focused());
    walk.type_text("p");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "p");
    assert_eq!(walk.box_entry(), "");

    walk.click_box("entry");
    assert!(!walk.prompt_focused(), "the box's entry has the caret again");
    walk.type_text("Why {so}");
    assert_eq!(walk.box_entry(), "Why {so}");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "p");
    walk.escape();
    assert_eq!(walk.requests(), [ask]);
    assert_eq!(walk.box_(), "Result offline");
    assert!(!walk.prompt_focused(), "UIS-050A: the focus is not given back");
    walk.escape();
    assert!(walk.front.ui.messages.focused().is_none());
    assert!(walk.visible("command_prompt"), "HLP-043: the prompt stays open");
    assert!(walk.movement_key(), "the movement key reaches the game");
    walk.type_text("q");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "p");
    walk.click_layout("command_prompt", "edit_arg");
    assert!(walk.prompt_focused());
    // The click may leave the caret anywhere in the text.
    walk.named(KeyCode::End, NamedKey::End);
    walk.type_text("q");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "pq");

    // UIS-050A: a box without an entry takes no text focus; the prompt keeps its keys under it and after it.
    walk.inject(1);
    assert_eq!(walk.box_(), "Filed against you");
    walk.type_text("r");
    walk.escape();
    assert!(walk.front.ui.messages.focused().is_none());
    assert!(walk.prompt_focused());
    walk.type_text("s");
    assert_eq!(walk.layout_text("command_prompt", "edit_arg"), "pqrs");
}

/// WKC-080 (Q-2533): a `Reported` with the reporter, the charge and the date reaches the client, and its `ok` box
/// shows `wkc.report.reported` with all three: the charge literally and the date as WKC-081 writes a report's date
/// (the UTC calendar date in the player's language). Without the key the box shows the bare charge.
#[test]
fn wkc_080_q_2533_the_reported_box_names_the_reporter_the_charge_and_the_date() {
    let reported = S::Reported {
        reporter: "Witness".into(),
        charge: "{a literal charge}".into(),
        // 2023-11-14 22:13:20 UTC.
        date: 1_700_000_000,
    };
    let date = cs_formats::strings::format::calendar_date("", 2023, 11, 14).unwrap();
    let keyed = PROFILE.replace(
        "[wkc.report]\n",
        "[wkc.report]\nreported = \"war_test.reported_box\"\n",
    );
    assert_ne!(keyed, PROFILE);
    for (profile, expected) in [
        (PROFILE.to_owned(), "{a literal charge}".to_owned()),
        (keyed, format!("Witness filed on {date}: {{a literal charge}}")),
    ] {
        let script = push(WorldScript::new(OWN), 1, [reported.clone()]);
        let source = fixture(false).with("profile/wkc.toml", profile.as_str()).with(
            "strings/en/war_test.toml",
            "\"war_test.reported_box\"=\"{reporter} filed on {date}: {charge}\"\n",
        );
        let mut walk = Walk::start(script, &source);
        walk.inject(1);
        assert_eq!(walk.box_(), expected);
    }
}

fn room(id: u16, locked: bool) -> super::ArenaRoom {
    super::ArenaRoom {
        room: id,
        locked,
        name: format!("Room {id}"),
        manager: "Test Player".into(),
        kind: super::ArenaKind::Clan,
        state: super::ArenaState::Waiting,
    }
}

fn arena_list(page: u8, rooms: Vec<super::ArenaRoom>) -> S {
    S::ArenaList {
        npc: NPC,
        page,
        pages: 2,
        rooms,
    }
}

fn arena_result(op: super::ArenaOp, code: super::WkcCode) -> S {
    S::ArenaResult { op, code }
}

fn lobby(manager_is_you: bool) -> S {
    S::Lobby {
        room: 9,
        name: "Practice".into(),
        manager: if manager_is_you { "Test Player" } else { "Rival" }.into(),
        kind: super::ArenaKind::Single,
        stadium: 1,
        rule: 1,
        stake: 1234567,
        manager_is_you,
    }
}

fn members(ready: bool) -> S {
    S::LobbyMembers {
        groups: vec![
            super::LobbyGroup {
                group: 0,
                ready,
                members: vec![super::LobbyMember {
                    name: "Test Player".into(),
                    first: true,
                    ready,
                }],
            },
            super::LobbyGroup {
                group: 1,
                ready: false,
                members: vec![super::LobbyMember {
                    name: "Rival".into(),
                    first: true,
                    ready: false,
                }],
            },
        ],
    }
}

fn lobby_result(action: super::LobbyAction, code: super::WkcCode) -> S {
    S::LobbyResult { action, code }
}

fn bag() -> S {
    S::Inventory {
        money: 10,
        weight: 0,
        capacity: 100,
        areas: vec![AreaSize { area: 1, size: 3 }],
        slots: [1, 6]
            .into_iter()
            .enumerate()
            .map(|(idx, count)| ItemSlot {
                pos: super::Pos {
                    area: 1,
                    index: idx as u16,
                },
                inst: ItemInst {
                    serial: 100 + idx as u64,
                    item: 44,
                    count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            })
            .collect(),
    }
}

// T-UIS-07 (UIS-023, Q-2484), WKC-072 to WKC-074: the creation form, the password dialog and the visit question are
// attached popups of the arena list that opened them: clicks on the list leave the dialog in front with focus and
// send nothing, typed text goes into the dialog's entry and no key binding runs, Cancel (the question's only button,
// OK) closes the dialog and leaves the list, whose close button works afterwards; after the question's OK, which
// asks to visit, the list waits for the answer instead.
#[test]
fn t_uis_07_q2484_the_arena_dialogs_take_the_lists_clicks_and_keys() {
    for dialog in ["arena_create", "arena_password", "arena_message"] {
        let script = push(
            WorldScript::new(OWN),
            1,
            [arena_list(0, vec![room(9, false), room(10, true)])],
        );
        let mut walk = Walk::start(script, &fixture(false));
        walk.inject(1);
        assert!(walk.visible("arena_list"));
        match dialog {
            "arena_create" => walk.click("arena_list", "btn_create"),
            "arena_password" => {
                walk.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
                walk.click("arena_list", "btn_join");
            }
            _ => walk.click("arena_list", "btn_visit"),
        }
        assert!(walk.visible(dialog), "{dialog}");
        let control =
            |walk: &Walk, name: &str, path: &str| walk.front.hud().unwrap().m12_control(name, path).unwrap();
        let entry = match dialog {
            "arena_create" => Some((control(&walk, dialog, "edit_name"), "hi")),
            "arena_password" => Some((control(&walk, dialog, "edit_password"), "hi")),
            _ => None,
        };
        let cancel = if dialog == "arena_message" {
            "btn_ok"
        } else {
            "btn_cancel"
        };
        let child = crate::child_dialogs::ChildDialog {
            dialog,
            owner: "arena_list",
            entry,
            cancel: control(&walk, dialog, cancel),
            // The question's OK asks to visit, and the list waits for the answer, so its close is not pressed after it.
            close: (dialog != "arena_message").then(|| control(&walk, "arena_list", "btn_close")),
        };
        let before = walk.requests();
        crate::child_dialogs::check(&mut walk.front, &mut walk.clock, &child);
        let sent: Vec<_> = walk.requests().into_iter().skip(before.len()).collect();
        assert!(
            sent.iter()
                .all(|request| matches!(request, C::ArenaJoin { spectate: true, .. }))
                || dialog != "arena_message",
            "{dialog}: {sent:?}"
        );
        assert!(
            !sent.iter().any(|request| matches!(
                request,
                C::ArenaCreate { .. } | C::ArenaJoin { spectate: false, .. }
            )),
            "{dialog}: {sent:?}"
        );
    }
}

#[test]
fn t_wkc_08_arena_list_creation_spectating_and_npc_close() {
    use super::{ArenaKind::*, ArenaOp::*, LobbyAction, WkcCode::*};
    let request_page = |page| C::ArenaListRequest { npc: NPC, page };
    let join = |room, spectate, password: Option<&str>| C::ArenaJoin {
        npc: NPC,
        room,
        spectate,
        password: password.map(str::to_owned),
    };
    let create = C::ArenaCreate {
        npc: NPC,
        kind: Single,
        name: "Trial".into(),
        password: Some("key".into()),
    };
    let script = push(
        WorldScript::new(OWN),
        1,
        [arena_list(0, vec![room(9, false), room(10, true)])],
    )
    .on_send(request_page(1), [(0, arena_list(1, Vec::new()))])
    .on_send(
        request_page(0),
        [(0, arena_list(0, vec![room(9, false), room(10, true)]))],
    )
    .on_send(request_page(0), [(0, arena_result(List, NotAllowed))])
    .on_send(
        join(10, false, Some("wrong")),
        [(0, arena_result(Join, Password))],
    )
    .on_send(join(9, true, None), [(0, arena_result(Spectate, Ok))])
    .on_send(
        C::LobbyAction {
            action: LobbyAction::Leave,
        },
        [(0, lobby_result(LobbyAction::Leave, Ok))],
    )
    .on_send(create.clone(), [(0, arena_result(Create, Ok)), (0, lobby(true))])
    .on_send(
        C::LobbyAction {
            action: LobbyAction::Enter,
        },
        [(0, lobby_result(LobbyAction::Enter, Ok))],
    );
    let script = push(script, 1, [arena_list(0, vec![room(9, false), room(10, true)])]);
    let script = push(script, 1, [arena_list(0, vec![room(9, false), room(10, true)])]);
    let script = push(script, 2, [arena_result(Leave, Ok)]);
    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    assert_eq!(walk.text("arena_list", "text_gamename01"), "Room 9");
    assert_eq!(walk.text("arena_list", "text_battle_type01"), "Group");
    assert_eq!(
        walk.text("arena_list", "text_battle_state01"),
        "Waiting for players"
    );
    walk.click("arena_list", "btn_next");
    assert_eq!(walk.text("arena_list", "text_page"), "2");
    assert!(walk.node("arena_list", "text_gamename01").hidden);
    let before = walk.requests();
    walk.click("arena_list", "btn_join");
    walk.click("arena_list", "btn_visit");
    walk.named(KeyCode::ArrowRight, NamedKey::ArrowRight);
    assert_eq!(walk.requests(), before);
    walk.click("arena_list", "btn_pre");

    walk.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
    walk.key(KeyCode::KeyJ, LogicalKey::Character("j".into()));
    assert_eq!(walk.text("arena_password", "text_message"), "Enter the password");
    let before = walk.requests();
    walk.enter();
    walk.click("arena_password", "btn_cancel");
    assert_eq!(walk.requests(), before);
    walk.click("arena_list", "btn_join");
    assert!(walk.visible("arena_password"), "{:?}", walk.front.state());
    walk.type_text("wrong");
    assert_eq!(walk.text("arena_password", "edit_password"), "wrong");
    walk.click("arena_password", "btn_ok");
    assert_eq!(
        walk.text("arena_message", "text_message"),
        "Result password",
        "{:?}",
        walk.front.state()
    );
    walk.click("arena_message", "btn_ok");
    walk.named(KeyCode::ArrowUp, NamedKey::ArrowUp);
    walk.key(KeyCode::KeyV, LogicalKey::Character("v".into()));
    assert_eq!(walk.text("arena_message", "text_message"), "Visit the arena?");
    walk.escape();
    assert!(!walk.visible("arena_list"));
    assert!(!walk.front.arena_lobby_active());
    walk.command("/leavearena");
    assert!(walk.requests().contains(&C::LobbyAction {
        action: LobbyAction::Leave
    }));
    // WKC-002 (Q-2510, Q-2511): `LobbyResult` has no `leave` table, so its `ok` shows nothing.
    assert!(walk.front.ui.messages.focused().is_none());

    walk.inject(1);
    walk.click("arena_list", "btn_refresh");
    assert!(!walk.visible("arena_list"));
    assert_eq!(walk.text("arena_message", "text_message"), "Result not_allowed");
    walk.enter();
    walk.inject(1);
    walk.key(KeyCode::KeyC, LogicalKey::Character("c".into()));
    walk.enter();
    assert!(walk.visible("arena_create"));
    walk.click("arena_create", "btn_cancel");
    walk.click("arena_list", "btn_create");
    walk.click("arena_create", "btn_individual");
    walk.click("arena_create", "edit_name");
    walk.type_text("Trial");
    walk.named(KeyCode::Tab, NamedKey::Tab);
    walk.type_text("key");
    walk.enter();
    assert!(walk.requests().contains(&create));
    assert!(walk.front.arena_lobby_active());
    assert_eq!(walk.text("arena_message", "text_message"), "Room ready");
    walk.escape();
    assert_eq!(walk.text("arena_lobby", "text_gamename"), "Practice");
    assert_eq!(walk.text("arena_lobby", "text_stadium"), "Stadium One");
    assert_eq!(walk.text("arena_lobby", "text_gamerule"), "Rule One");
    assert_eq!(walk.text("arena_lobby", "text_money"), "1,234,567");
    assert!(
        matches!(&walk.node("arena_lobby", "img_stadium").kind, NodeKind::Image {texture: Some(asset), ..} if asset == "ui/fixture/stadium.ktx2")
    );
    walk.inject(2);
    assert!(!walk.front.arena_lobby_active());
    assert_eq!(walk.text("arena_message", "text_message"), "Arena closed");
    walk.enter();
    let close = World::NpcWindowClose {
        npc: NPC,
        window: super::NpcWindow::War,
        code: None,
        detail: None,
    };
    assert!(!walk.log.messages().iter().any(|row| row.message == close));
}

#[test]
fn t_wkc_08_lobby_expires_siege_wait_and_restores_npc_dialog() {
    use cs_client::session::war::{ArenaOp, LobbyAction, SiegeOp, SiegeWindow, WkcCode};

    let guard = NPC + 1;
    let assault = C::SiegeRequest {
        npc: guard,
        castle: 3,
        op: SiegeOp::Assault,
        town: None,
        rate: None,
        fee: None,
    };
    let script = push(
        WorldScript::new(OWN),
        1,
        [S::SiegeOpen {
            npc: guard,
            window: SiegeWindow::Guard,
            castle: 3,
            tax: None,
        }],
    )
    .on_send(assault.clone(), [])
    .on_send(
        C::ArenaJoin {
            npc: NPC,
            room: 9,
            spectate: false,
            password: None,
        },
        [(0, arena_result(ArenaOp::Join, WkcCode::Ok)), (0, lobby(false))],
    )
    .on_send(
        C::LobbyAction {
            action: LobbyAction::Enter,
        },
        [(0, lobby_result(LobbyAction::Enter, WkcCode::Ok))],
    );
    let script = push(script, 2, [arena_list(0, vec![room(9, false)])]);
    let script = push(script, 3, [arena_result(ArenaOp::Leave, WkcCode::Ok)]);

    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    let guard_id = walk.front.ui.windows.named_window("castle_guard").unwrap();
    walk.front
        .ui
        .windows
        .add_layout_style(guard_id, cs_formats::layout::WindowStyle::KeepOnHideAll);
    walk.click("castle_guard", "btn_sudden");
    assert_eq!(walk.requests().first(), Some(&assault));
    walk.inject(2);
    walk.click("arena_list", "btn_join");
    assert!(walk.front.arena_lobby_active());
    assert!(!walk.visible("castle_guard"));
    assert!(!walk.line("No reply from stub"));
    walk.wait(20);
    assert!(walk.line("No reply from stub"));
    assert!(!walk.log.messages().iter().any(|row| matches!(
        row.message,
        World::NpcWindowClose { npc, .. } if npc == guard
    )));
    walk.inject(3);
    assert!(!walk.front.arena_lobby_active());
    walk.enter();
    assert!(walk.visible("castle_guard"));
    walk.click("castle_guard", "btn_sudden");
    assert_eq!(walk.requests().last(), Some(&assault));
}

#[test]
fn t_wkc_08_arena_lobby_buttons_bets_and_missing_count_confirm() {
    use super::{
        ArenaOp::Join,
        LobbyAction::*,
        LobbyBetOp,
        WkcCode::{Already, Invalid, Limit, NotEnoughMoney, Ok},
    };
    let join = C::ArenaJoin {
        room: 9,
        npc: NPC,
        spectate: false,
        password: None,
    };
    let place = |slot, index, count| C::LobbyBet {
        slot,
        op: LobbyBetOp::Place,
        at: Some(super::Pos { area: 1, index }),
        serial: Some(100 + u64::from(index)),
        count,
    };
    let remove = C::LobbyBet {
        slot: 0,
        op: LobbyBetOp::Remove,
        at: None,
        serial: None,
        count: 0,
    };
    let chat = C::LobbyChat {
        from: None,
        text: "Test lobby".into(),
    };
    let slot = super::BetSlot {
        slot: 0,
        item: 44,
        count: 1,
    };
    let script = push(
        WorldScript::new(OWN).at(0, bag()),
        1,
        [arena_list(0, vec![room(9, false)])],
    )
    .on_send(join, [(0, arena_result(Join, Ok)), (0, lobby(false))])
    .on_send(
        C::LobbyAction { action: Enter },
        [(0, lobby_result(Enter, Ok)), (0, members(false))],
    )
    .on_send(
        chat.clone(),
        [(
            0,
            S::LobbyChat {
                from: Some("Test Player".into()),
                text: "Test lobby".into(),
            },
        )],
    )
    .on_send(
        place(0, 0, 1),
        [(
            0,
            S::LobbyBets {
                slots: vec![slot],
                code: Ok,
            },
        )],
    )
    .on_send(
        place(1, 1, 6),
        [(
            0,
            S::LobbyBets {
                slots: vec![
                    slot,
                    super::BetSlot {
                        slot: 1,
                        item: 44,
                        count: 6,
                    },
                ],
                code: Ok,
            },
        )],
    )
    .on_send(
        remove.clone(),
        [(
            0,
            S::LobbyBets {
                slots: Vec::new(),
                code: Invalid,
            },
        )],
    );
    let script = push(script, 2, [lobby(true)]);
    let script = [
        (
            Ready,
            vec![lobby_result(Ready, super::WkcCode::NotReady), members(true)],
        ),
        (
            NotReady,
            vec![lobby_result(NotReady, super::WkcCode::NotReady), members(false)],
        ),
        (
            GroupReady,
            vec![lobby_result(GroupReady, super::WkcCode::NotReady)],
        ),
        (StadiumUp, vec![lobby_result(StadiumUp, Limit)]),
        (StadiumDown, vec![lobby_result(StadiumDown, Limit)]),
        (RuleUp, vec![lobby_result(RuleUp, Limit)]),
        (RuleDown, vec![lobby_result(RuleDown, Limit)]),
        (StakeUp, vec![lobby_result(StakeUp, Limit)]),
        (StakeDown, vec![lobby_result(StakeDown, Limit)]),
        (Start, vec![lobby_result(Start, NotEnoughMoney)]),
        (Leave, vec![lobby_result(Leave, Already)]),
    ]
    .into_iter()
    .fold(script, |script, (action, replies)| {
        script.on_send(
            C::LobbyAction { action },
            replies.into_iter().map(|reply| (0, reply)),
        )
    });
    for missing in [false, true] {
        let mut walk = Walk::start(script.clone(), &fixture(missing));
        walk.inject(1);
        walk.click("arena_list", "btn_join");
        // Opening the lobby sends `Enter` at F8 of that frame (ENG-094); its replies arrive in the next frame.
        walk.step();
        assert!(walk.front.arena_lobby_active());
        assert!(walk.requests().contains(&C::LobbyAction { action: Enter }));
        assert!(
            matches!(&walk.node("arena_lobby", "list_duelusers_0").control, ControlState::List(list) if list.rows()[0].text == "Test Player")
        );

        let before = walk.requests();
        walk.click("arena_lobby", "btn_start");
        walk.click("arena_lobby", "btn_groupready_1");
        walk.drag("Inventory/a0", "ba2");
        walk.drag("Inventory/a2", "ba0");
        assert_eq!(walk.requests(), before);
        assert!(walk.line("Only the manager"));
        walk.click("arena_lobby", "edit_chat");
        walk.type_text("Test lobby");
        walk.enter();
        assert!(walk.requests().contains(&chat));
        assert!(
            walk.text("arena_lobby", "text00")
                .ends_with("Test Player: Test lobby")
        );

        walk.click("arena_lobby", "Inventory/btn_cancel");
        assert!(walk.node("arena_lobby", "Inventory").hidden);
        walk.click("arena_lobby", "ba0");
        assert!(!walk.node("arena_lobby", "Inventory").hidden);
        walk.click("arena_lobby", "Inventory/btn_ok");
        assert!(walk.node("arena_lobby", "Inventory").hidden);
        walk.click("arena_lobby", "ba0");
        walk.drag("Inventory/a0", "ba0");
        assert!(walk.requests().contains(&place(0, 0, 1)));
        assert!(walk.node("arena_lobby", "bs0").hidden);
        for dismiss in [true, false] {
            let before = walk.requests();
            walk.drag("Inventory/a1", "ba1");
            if missing {
                assert!(!walk.visible("arena_count"));
                assert!(
                    walk.front
                        .hud()
                        .unwrap()
                        .missing_bindings()
                        .any(|(_, path)| path == "btn_ok")
                );
                assert_eq!(walk.requests(), before);
                break;
            }
            assert_eq!(walk.text("arena_count", "message"), "Choose a count");
            assert_eq!(walk.text("arena_count", "edit_count"), "6");
            if dismiss {
                walk.escape();
                assert_eq!(walk.requests(), before);
                walk.drag("Inventory/a1", "ba1");
                walk.click("arena_count", "btn_cancel");
                assert_eq!(walk.requests(), before);
            } else {
                walk.click("arena_count", "btn_ok");
                assert!(walk.requests().contains(&place(1, 1, 6)));
                assert_eq!(walk.text("arena_lobby", "bs1"), "6");
            }
        }
        walk.drag("ba0", "text_money");
        assert!(walk.requests().contains(&remove));
        assert_eq!(walk.box_(), "Result invalid");
        walk.answer(BoxAnswer::Ok, None);
        assert!(walk.node("arena_lobby", "bs1").hidden);

        walk.inject(2);
        for (button, action) in [
            ("btn_ready", Ready),
            ("btn_ready", NotReady),
            ("btn_groupready_0", GroupReady),
            ("btn_stadium_up", StadiumUp),
            ("btn_stadium_down", StadiumDown),
            ("btn_game_up", RuleUp),
            ("btn_game_down", RuleDown),
            ("btn_money_up", StakeUp),
            ("btn_money_down", StakeDown),
            ("btn_start", Start),
            ("btn_exit", Leave),
        ] {
            walk.click("arena_lobby", button);
            assert_eq!(
                walk.requests().last(),
                Some(&C::LobbyAction { action }),
                "{button}"
            );
            walk.answer(BoxAnswer::Ok, None);
        }
    }
}

#[test]
fn wkc_002_q_2581_lobby_escape_hides_the_inventory_and_never_leaves() {
    use super::{ArenaOp::Join, LobbyAction::*, WkcCode::Ok};
    let join = C::ArenaJoin {
        room: 9,
        npc: NPC,
        spectate: false,
        password: None,
    };
    let script = push(
        WorldScript::new(OWN).at(0, bag()),
        1,
        [arena_list(0, vec![room(9, false)])],
    )
    .on_send(join, [(0, arena_result(Join, Ok)), (0, lobby(false))])
    .on_send(
        C::LobbyAction { action: Enter },
        [(0, lobby_result(Enter, Ok)), (0, members(false))],
    );
    // The lobby's Escape is the same whatever its styles, also with the registry's `ignores_escape` (MAP-122).
    for ignores in [false, true] {
        let mut source = fixture(false);
        if ignores {
            let path = cs_formats::layout::registry::ASSET_ID;
            let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
            let mut registry: toml::Table = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
            registry
                .get_mut("arena_lobby")
                .unwrap()
                .as_table_mut()
                .unwrap()
                .insert("styles".into(), toml::Value::Array(vec!["ignores_escape".into()]));
            source.insert(path, toml::to_string(&registry).unwrap());
        }
        let mut walk = Walk::start(script.clone(), &source);
        walk.inject(1);
        walk.click("arena_list", "btn_join");
        walk.step();
        assert!(walk.front.arena_lobby_active());
        assert!(!walk.node("arena_lobby", "Inventory").hidden);
        let before = walk.requests();

        walk.escape();
        assert!(
            walk.node("arena_lobby", "Inventory").hidden,
            "ignores_escape = {ignores}"
        );
        assert!(walk.front.arena_lobby_active(), "ignores_escape = {ignores}");
        assert!(walk.visible("arena_lobby"), "ignores_escape = {ignores}");
        assert_eq!(walk.requests(), before, "ignores_escape = {ignores}");

        // Nothing is left to hide: Escape does nothing, and the lobby stays.
        walk.escape();
        assert!(walk.node("arena_lobby", "Inventory").hidden);
        assert!(walk.front.arena_lobby_active(), "ignores_escape = {ignores}");
        assert!(walk.visible("arena_lobby"), "ignores_escape = {ignores}");
        assert_eq!(walk.requests(), before, "ignores_escape = {ignores}");

        walk.click("arena_lobby", "btn_exit");
        assert_eq!(
            walk.requests().last(),
            Some(&C::LobbyAction { action: Leave }),
            "ignores_escape = {ignores}"
        );
    }
}

fn report_list(page: u16, rows: Vec<super::ReportRow>, code: super::WkcCode) -> S {
    S::ReportList {
        page,
        pages: 2,
        rows,
        code,
    }
}

fn report(report: u32, name: &str, mine: bool) -> super::ReportRow {
    super::ReportRow {
        report,
        name: name.into(),
        reporter: "Witness".into(),
        consents: 3,
        objections: 2,
        date: 1_700_000_000,
        charge: "{a literal charge}".into(),
        mine,
    }
}

fn question(
    op: super::QuestionOp,
    name: Option<&str>,
    text: Option<&str>,
    code: Option<super::WkcCode>,
) -> S {
    S::Question {
        op,
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
        count: None,
        code,
    }
}

#[test]
fn t_wkc_08_report_entry_checks_pages_selection_and_all_votes() {
    use super::{ReportVote::*, WkcCode::*};
    let submit = C::Report {
        name: "Rival".into(),
        charge: "Charge {n}".into(),
    };
    let request = |page| C::ReportListRequest { page };
    let vote = |report, vote| C::ReportVote { report, vote };
    let mine = report(1, "Rival", true);
    let theirs = report(2, "Other", false);
    let rows = vec![mine.clone(), theirs.clone()];
    let script = WorldScript::new(OWN)
        .on_send(
            submit.clone(),
            [
                (0, S::ReportResult { code: OtherNation }),
                (
                    0,
                    S::Reported {
                        reporter: "Witness".into(),
                        charge: "{literal}".into(),
                        date: 1_700_000_000,
                    },
                ),
            ],
        )
        .on_send(request(1), [(0, report_list(1, rows.clone(), Ok))])
        .on_send(request(2), [(0, report_list(2, Vec::new(), Ok))])
        .on_send(request(1), [(0, report_list(1, rows, Ok))])
        .on_send(
            vote(2, Consent),
            [(0, S::ReportVoteResult { report: 2, code: Ok })],
        )
        .on_send(request(1), [(0, report_list(1, vec![mine.clone(), theirs], Ok))])
        .on_send(
            vote(2, Object),
            [(
                0,
                S::ReportVoteResult {
                    report: 2,
                    code: Already,
                },
            )],
        )
        .on_send(
            vote(1, Cancel),
            [(0, S::ReportVoteResult { report: 1, code: Ok })],
        )
        .on_send(request(1), [(0, report_list(1, vec![mine], Ok))])
        .on_send(request(1), [(0, report_list(1, Vec::new(), NotAllowed))]);
    let script = push(
        script,
        1,
        [S::EntityStanding {
            id: OWN,
            standing: super::Standing { title: 1, flags: 0 },
        }],
    );
    let mut walk = Walk::start(script, &fixture(false));
    walk.command("/report");
    walk.command("/check");
    walk.command("/question Rival");
    assert!(walk.requests().is_empty());
    for (charge, line) in [("", "Charge required"), ("éééééééééééééééé", "Charge too long")] {
        walk.command("/report Rival");
        walk.type_text(charge);
        walk.enter();
        assert!(walk.line(line));
        assert!(walk.requests().is_empty());
    }
    walk.command("/report Rival");
    walk.type_text("Charge {n}");
    walk.enter();
    assert_eq!(walk.requests(), [submit]);
    assert_eq!(walk.box_(), "{literal}");
    walk.answer(BoxAnswer::Ok, None);
    assert_eq!(walk.box_(), "Result other_nation");
    walk.answer(BoxAnswer::Ok, None);

    walk.inject(1);
    walk.command("/check");
    assert_eq!(walk.text("report_check", "text_target"), "Target Rival");
    assert_eq!(walk.text("report_check", "text_reporting"), "Witness");
    assert_eq!(walk.text("report_check", "text_agreement"), "3");
    assert_eq!(walk.text("report_check", "text_contents"), "{a literal charge}");
    assert!(walk.text("report_check", "text_date").starts_with("Filed "));
    assert!(walk.node("report_check", "text_waring").hidden);
    assert_eq!(walk.text("report_check", "btn_doing0/text_forward"), "Withdraw");
    assert_eq!(walk.text("report_check", "btn_doing1/text_back"), "Close");
    walk.click("report_check", "btn_next");
    assert_eq!(walk.text("report_check", "text_cur_page"), "2");
    assert_eq!(walk.text("report_check", "text_total_page"), "2");
    assert!(walk.node("report_check", "text_user0").hidden);
    assert!(walk.node("report_check", "btn_doing0").hidden);
    assert_eq!(walk.text("report_check", "text_contents"), "");
    let before = walk.requests();
    walk.named(KeyCode::ArrowRight, NamedKey::ArrowRight);
    assert_eq!(walk.requests(), before);
    walk.click("report_check", "btn_prev");
    walk.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(walk.text("report_check", "text_target"), "Target Other");
    assert_eq!(walk.text("report_check", "btn_doing0/text_back"), "Consent");
    assert_eq!(walk.text("report_check", "btn_doing1/text_forward"), "Object");
    walk.click("report_check", "btn_doing0");
    walk.wait(2);
    assert!(walk.requests().ends_with(&[vote(2, Consent), request(1)]));
    walk.click("report_check", "text_user1");
    walk.click("report_check", "btn_doing1");
    assert_eq!(walk.requests().last(), Some(&vote(2, Object)));
    assert_eq!(walk.box_(), "Result already");
    walk.answer(BoxAnswer::Ok, None);
    walk.named(KeyCode::ArrowUp, NamedKey::ArrowUp);
    walk.click("report_check", "btn_doing0");
    walk.wait(2);
    assert!(walk.requests().ends_with(&[vote(1, Cancel), request(1)]));
    walk.click("report_check", "btn_doing1");
    assert!(!walk.visible("report_check"));
    walk.command("/check");
    assert_eq!(walk.box_(), "Result not_allowed");
}

/// WKC-081 (Q-2555): with `wkc.report.page_text` and `wkc.report.pages_text`, `text_cur_page` and `text_total_page`
/// show their texts with the page and the page count, on opening and after a page change; without them, the bare
/// numbers.
#[test]
fn wkc_081_q_2555_page_texts_on_opening_and_after_a_page_change() {
    let request = |page| C::ReportListRequest { page };
    let keyed = PROFILE.replace(
        "[wkc.report]\n",
        "[wkc.report]\npage_text = \"war_test.page\"\npages_text = \"war_test.pages\"\n",
    );
    assert_ne!(keyed, PROFILE);
    for (profile, opened, changed) in [
        (PROFILE.to_owned(), ["1", "2"], ["2", "2"]),
        (keyed, ["Page 1 /", " 2"], ["Page 2 /", " 2"]),
    ] {
        let script = WorldScript::new(OWN)
            .on_send(
                request(1),
                [(
                    0,
                    report_list(1, vec![report(2, "Other", false)], super::WkcCode::Ok),
                )],
            )
            .on_send(request(2), [(0, report_list(2, Vec::new(), super::WkcCode::Ok))]);
        let script = push(
            script,
            1,
            [S::EntityStanding {
                id: OWN,
                standing: super::Standing { title: 1, flags: 0 },
            }],
        );
        let source = fixture(false).with("profile/wkc.toml", profile.as_str()).with(
            "strings/en/war_test.toml",
            "\"war_test.page\"=\"Page {page} /\"\n\"war_test.pages\"=\" {pages}\"\n",
        );
        let mut walk = Walk::start(script, &source);
        walk.inject(1);
        walk.command("/check");
        assert_eq!(walk.requests(), [request(1)]);
        let pages = |walk: &Walk| {
            [
                walk.text("report_check", "text_cur_page").to_owned(),
                walk.text("report_check", "text_total_page").to_owned(),
            ]
        };
        assert_eq!(pages(&walk), opened);
        walk.click("report_check", "btn_next");
        walk.wait(2);
        assert_eq!(walk.requests().last(), Some(&request(2)));
        assert_eq!(pages(&walk), changed);
    }
}

/// WKC-081A (Q-2421): with `wkc.report.votes = "selected"`, `text_agree0` and `text_opposite0` follow the
/// selected report, the other rows' vote texts are not bound, and only the names select a row.
#[test]
fn wkc_081a_q2421_selected_votes_follow_the_selection() {
    let request = C::ReportListRequest { page: 1 };
    let mut first = report(1, "Rival", true);
    first.consents = 7;
    first.objections = 1;
    let mut second = report(2, "Other", false);
    second.consents = 4;
    second.objections = 9;
    let script = WorldScript::new(OWN)
        .on_send(
            request.clone(),
            [(0, report_list(1, vec![first, second], super::WkcCode::Ok))],
        )
        .on_send(
            C::ReportListRequest { page: 2 },
            [(0, report_list(2, Vec::new(), super::WkcCode::Ok))],
        );
    let script = push(
        script,
        1,
        [S::EntityStanding {
            id: OWN,
            standing: super::Standing { title: 1, flags: 0 },
        }],
    );
    let profile = PROFILE.replace("[wkc.report]\n", "[wkc.report]\nvotes = \"selected\"\n");
    assert_ne!(profile, PROFILE);
    let source = fixture(false).with("profile/wkc.toml", profile);
    let mut walk = Walk::start(script, &source);
    walk.inject(1);
    walk.command("/check");
    assert_eq!(walk.requests(), [request]);
    let hud = walk.front.hud().unwrap();
    for path in ["text_agree0", "text_opposite0", "text_user1"] {
        assert!(hud.m12_control("report_check", path).is_some(), "{path}");
    }
    for path in ["text_agree1", "text_opposite1", "text_agree7", "text_opposite7"] {
        assert!(hud.m12_control("report_check", path).is_none(), "{path}");
    }
    let votes = |walk: &Walk| {
        (
            walk.text("report_check", "text_target").to_owned(),
            walk.text("report_check", "text_agree0").to_owned(),
            walk.text("report_check", "text_opposite0").to_owned(),
        )
    };
    let rival = ("Target Rival".to_owned(), "7".to_owned(), "1".to_owned());
    let other = ("Target Other".to_owned(), "4".to_owned(), "9".to_owned());
    assert_eq!(votes(&walk), rival);
    assert_eq!(walk.text("report_check", "text_user1"), "Other");
    walk.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(votes(&walk), other);
    walk.click("report_check", "text_agree0");
    assert_eq!(votes(&walk), other);
    walk.click("report_check", "text_user0");
    assert_eq!(votes(&walk), rival);
    // An empty page selects no report, and the two texts empty.
    walk.click("report_check", "btn_next");
    walk.wait(2);
    assert_eq!(walk.text("report_check", "text_cur_page"), "2");
    assert_eq!(walk.text("report_check", "text_agree0"), "");
    assert_eq!(walk.text("report_check", "text_opposite0"), "");
}

/// WKC-081A (Q-2519): with `wkc.report.votes = "text"`, `text_yesno` shows `wkc.report.votes_text` with the selected
/// report's votes: another row, a counted vote and no selection change it, the rows' vote texts are not bound, and a
/// layout without `text_yesno` reports it missing. `rows` and `selected` do not bind `text_yesno`.
#[test]
fn wkc_081a_q2519_text_votes_follow_the_selection_and_counted_votes() {
    use super::{ReportVote::*, WkcCode::*};
    let request = |page| C::ReportListRequest { page };
    let vote = |report, vote| C::ReportVote { report, vote };
    let mut theirs = report(2, "Other", false);
    theirs.consents = 4;
    theirs.objections = 9;
    let mut mine = report(1, "Rival", true);
    mine.consents = 7;
    mine.objections = 1;
    let mut counted = theirs.clone();
    counted.consents = 5;
    let script = WorldScript::new(OWN)
        .on_send(request(1), [(0, report_list(1, vec![theirs, mine.clone()], Ok))])
        .on_send(
            vote(2, Consent),
            [(0, S::ReportVoteResult { report: 2, code: Ok })],
        )
        .on_send(request(1), [(0, report_list(1, vec![counted, mine], Ok))])
        .on_send(
            vote(2, Object),
            [(
                0,
                S::ReportVoteResult {
                    report: 2,
                    code: Already,
                },
            )],
        )
        .on_send(request(2), [(0, report_list(2, Vec::new(), Ok))]);
    let script = push(
        script,
        1,
        [S::EntityStanding {
            id: OWN,
            standing: super::Standing { title: 1, flags: 0 },
        }],
    );
    let profile = PROFILE.replace(
        "[wkc.report]\n",
        "[wkc.report]\nvotes = \"text\"\nvotes_text = \"wave_b.votes\"\n",
    );
    assert_ne!(profile, PROFILE);
    let source = fixture(false).with("profile/wkc.toml", profile.as_str());
    let mut walk = Walk::start(script, &source);
    walk.inject(1);
    walk.command("/check");
    assert_eq!(walk.requests(), [request(1)]);
    let hud = walk.front.hud().unwrap();
    for path in ["text_yesno", "text_user1"] {
        assert!(hud.m12_control("report_check", path).is_some(), "{path}");
    }
    for path in ["text_agree0", "text_opposite0", "text_agree1", "text_opposite7"] {
        assert!(hud.m12_control("report_check", path).is_none(), "{path}");
    }
    assert!(!hud.missing_bindings().any(|(_, path)| path == "text_yesno"));
    let yesno = |walk: &Walk| walk.text("report_check", "text_yesno").to_owned();
    assert_eq!(yesno(&walk), "Yes 4 No 9");
    walk.named(KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(walk.text("report_check", "text_target"), "Target Rival");
    assert_eq!(yesno(&walk), "Yes 7 No 1");
    // Unbound here, `text_agree0` is a caption: a click on it selects nothing.
    walk.click_layout("report_check", "text_agree0");
    assert_eq!(yesno(&walk), "Yes 7 No 1");
    walk.click("report_check", "text_user0");
    assert_eq!(yesno(&walk), "Yes 4 No 9");
    // A counted vote asks for the page again, and the same report shows its new count.
    walk.click("report_check", "btn_doing0");
    walk.wait(2);
    assert!(walk.requests().ends_with(&[vote(2, Consent), request(1)]));
    assert_eq!(walk.text("report_check", "text_target"), "Target Other");
    assert_eq!(yesno(&walk), "Yes 5 No 9");
    // A vote that is not counted asks for nothing and changes nothing.
    walk.click("report_check", "btn_doing1");
    assert_eq!(walk.requests().last(), Some(&vote(2, Object)));
    assert_eq!(walk.box_(), "Result already");
    walk.answer(BoxAnswer::Ok, None);
    assert_eq!(yesno(&walk), "Yes 5 No 9");
    // An empty page selects no report: 0 and 0.
    walk.click("report_check", "btn_next");
    walk.wait(2);
    assert_eq!(walk.text("report_check", "text_cur_page"), "2");
    assert_eq!(yesno(&walk), "Yes 0 No 0");

    // Without `text_yesno` the layout is missing a control.
    let asset = "ui/war_test/report_check.cslayout";
    let layout = String::from_utf8(source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let without = layout.replace("id=\"text_yesno\"", "id=\"text_votes\"");
    assert_ne!(without, layout);
    let walk = Walk::start(WorldScript::new(OWN), &source.with(asset, without));
    let hud = walk.front.hud().unwrap();
    assert!(hud.m12_control("report_check", "text_yesno").is_none());
    assert!(
        hud.missing_bindings()
            .any(|missing| missing == (asset, "text_yesno"))
    );

    // `rows` and `selected` leave `text_yesno` unbound, and a layout without it misses nothing.
    for votes in ["rows", "selected"] {
        let profile = PROFILE.replace("[wkc.report]\n", &format!("[wkc.report]\nvotes = \"{votes}\"\n"));
        let source = fixture(false).with("profile/wkc.toml", profile);
        let walk = Walk::start(WorldScript::new(OWN), &source);
        let hud = walk.front.hud().unwrap();
        assert!(hud.m12_control("report_check", "text_yesno").is_none(), "{votes}");
        assert!(
            hud.m12_control("report_check", "text_agree0").is_some(),
            "{votes}"
        );
        let layout = String::from_utf8(source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        let without = layout.replace("id=\"text_yesno\"", "id=\"text_votes\"");
        let walk = Walk::start(WorldScript::new(OWN), &source.with(asset, without));
        let hud = walk.front.hud().unwrap();
        assert!(
            !hud.missing_bindings().any(|(_, path)| path == "text_yesno"),
            "{votes}"
        );
    }
}

#[test]
fn t_wkc_08_question_prompts_answer_no_answer_detention_and_timeouts() {
    use super::{QuestionOp::*, WkcCode::*};
    let request = |op, name: Option<&str>, text: Option<&str>| C::Question {
        op,
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
        count: None,
        code: None,
    };
    let ask = request(Ask, Some("Rival"), Some("Is {this} yours?"));
    let answer = request(Answer, None, Some("My answer"));
    let detain = request(Detain, Some("Rival"), None);
    let script = WorldScript::new(OWN)
        .on_send(ask.clone(), [(0, question(Status, None, None, Some(Ok)))])
        .on_send(ask.clone(), [(0, question(Status, None, None, Some(Offline)))])
        .on_send(answer.clone(), [])
        .on_send(
            detain.clone(),
            [(0, question(Status, Some("Rival"), None, Some(Ok)))],
        );
    let script = push(script, 1, [question(Asked, None, Some("Pick {one}"), None)]);
    let script = push(
        script,
        2,
        [question(Answered, Some("Rival"), Some("It is {mine}"), None)],
    );
    let script = push(script, 3, [question(Answered, Some("Rival"), None, None)]);
    let script = push(
        script,
        4,
        [
            question(Answered, Some("Rival"), Some("Other answer"), None),
            S::Question {
                op: Status,
                name: None,
                text: None,
                count: Some(0),
                code: Some(Ok),
            },
        ],
    );
    let script = push(script, 5, [question(Asked, None, Some("Time limit"), None)]);
    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    assert_eq!(walk.box_(), "Question: Pick {one}");
    walk.type_text("My answer");
    walk.enter();
    assert_eq!(walk.requests(), [answer]);
    walk.front.input.world.gm_level = 2;
    walk.command("/question Rival");
    assert_eq!(walk.box_(), "Enter a question");
    assert_eq!(
        walk.front
            .ui
            .messages
            .focused()
            .unwrap()
            .request()
            .title
            .as_deref(),
        Some("Rival")
    );
    walk.type_text("Is {this} yours?");
    walk.enter();
    assert_eq!(walk.requests().last(), Some(&ask));
    assert!(walk.front.ui.messages.focused().is_none());
    walk.inject(2);
    assert_eq!(walk.box_(), "Answer: It is {mine}");
    let before = walk.requests();
    walk.answer(BoxAnswer::No, None);
    assert_eq!(walk.requests(), before);
    walk.inject(3);
    assert_eq!(walk.box_(), "No answer");
    walk.answer(BoxAnswer::Yes, None);
    assert_eq!(walk.requests().last(), Some(&detain));
    assert_eq!(walk.box_(), "Rival detained");
    walk.answer(BoxAnswer::Ok, None);
    walk.inject(4);
    assert_eq!(walk.box_(), "0 detained");
    walk.answer(BoxAnswer::Ok, None);
    walk.command("/question Rival");
    walk.type_text("Is {this} yours?");
    walk.enter();
    assert_eq!(walk.box_(), "Result offline");
    walk.answer(BoxAnswer::Ok, None);
    walk.command("/question Rival");
    walk.type_text("Is {this} yours?");
    walk.enter();
    walk.wait(14);
    assert!(walk.line("No reply from stub"));
    walk.inject(5);
    assert_eq!(walk.box_(), "Question: Time limit");
    let before = walk.requests();
    walk.wait(1_215);
    assert!(walk.front.ui.messages.focused().is_none());
    assert_eq!(walk.requests(), before);
}

fn vote_reply(
    op: super::MapVoteReplyOp,
    code: super::WkcCode,
    closes_in: Option<u32>,
    rows: &[(u16, u32)],
    voted: Option<u16>,
) -> S {
    S::MapVoteReply {
        npc: NPC,
        op,
        code,
        closes_in,
        voted,
        zones: rows
            .iter()
            .map(|&(zone, votes)| super::MapVotes { zone, votes })
            .collect(),
    }
}

/// NQP-020A (Q-2420): the text `nqp.npc_names` names for a window, read from the layout.
fn npc_name(walk: &Walk, window: &str) -> String {
    let windows = &walk.front.ui.windows;
    let tree = &windows
        .window(windows.named_window(window).unwrap())
        .unwrap()
        .tree;
    let node = tree.node(tree.find(["str_npcname"]).unwrap()).unwrap();
    node.text.clone().unwrap_or_default()
}

/// NQP-020A (Q-2420): `map_vote`, opened after talking to the NPC, shows the NPC's name and keeps it while its own
/// buttons send; `report_check`, opened by a command, shows none; without the key nothing is written.
#[test]
fn nqp_020a_q2420_the_npc_that_opened_a_window_names_it_and_a_command_does_not() {
    use super::{MapVoteReplyOp as Reply, MapVoteRequestOp as Op};
    let talk = World::Interact { target: NPC };
    let list = C::ReportListRequest { page: 1 };
    let script = || {
        let mut spawn = target_spawn(NPC, EntityKind::Npc, 0.0, 1.0, 1, 0);
        if let S::EntitySpawn { name, .. } = &mut spawn {
            *name = "Warden".into();
        }
        let script = WorldScript::new(OWN)
            .at(0, spawn)
            .on_send(
                talk.clone(),
                [(1, vote_reply(Reply::Open, super::WkcCode::Ok, None, &[], None))],
            )
            .on_send(
                C::MapVoteRequest {
                    npc: NPC,
                    op: Op::Time,
                    zone: None,
                },
                [(
                    0,
                    vote_reply(Reply::Time, super::WkcCode::Ok, Some(60), &[], None),
                )],
            )
            .on_send(
                list.clone(),
                [(
                    0,
                    report_list(1, vec![report(1, "Rival", false)], super::WkcCode::Ok),
                )],
            );
        push(
            script,
            1,
            [S::EntityStanding {
                id: OWN,
                standing: super::Standing { title: 1, flags: 0 },
            }],
        )
    };
    let named = fixture(false)
        .with(
            cs_profile::MANIFEST_ID,
            "name='war-wave-b'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc','social','quests_party_ui']",
        )
        .with(
            "profile/ui/quests_party.toml",
            "[nqp]\nnpc_names = { map_vote = 'str_npcname', report_check = 'str_npcname' }",
        );
    for (source, name) in [(named, "Warden"), (fixture(false), "")] {
        let mut walk = Walk::start(script(), &source);
        walk.inject(1);
        walk.front.send_world(talk.clone()).unwrap();
        walk.wait(2);
        assert!(walk.visible("map_vote"));
        assert_eq!(npc_name(&walk, "map_vote"), name);
        walk.click("map_vote", "btn00");
        walk.wait(2);
        assert!(walk.visible("map_vote"));
        assert_eq!(npc_name(&walk, "map_vote"), name);
        walk.command("/check");
        assert_eq!(walk.requests().last(), Some(&list));
        assert!(walk.visible("report_check"));
        assert_eq!(npc_name(&walk, "report_check"), "");
        assert_eq!(npc_name(&walk, "map_vote"), name);
    }
}

#[test]
fn t_wkc_086_npc_open_reply_drives_pages_pictures_votes_and_server_close() {
    use super::{MapVoteReplyOp as Reply, MapVoteRequestOp as Op, WkcCode::*};
    let request = |op, zone| C::MapVoteRequest { npc: NPC, op, zone };
    let talk = World::Interact { target: NPC };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(NPC, EntityKind::Npc, 0.0, 1.0, 1, 0))
        .on_send(talk.clone(), [(1, vote_reply(Reply::Open, Ok, None, &[], None))])
        .on_send(
            request(Op::Time, None),
            [(9, vote_reply(Reply::Time, Ok, Some(3660), &[], None))],
        )
        .on_send(
            request(Op::Maps, None),
            [(0, vote_reply(Reply::Maps, Ok, None, &[(14, 0), (15, 5)], None))],
        );
    let script = [NotOpen, Already, Invalid, Ok]
        .into_iter()
        .fold(script, |script, code| {
            script.on_send(
                request(Op::Vote, Some(14)),
                [(
                    0,
                    vote_reply(
                        Reply::Vote,
                        code,
                        None,
                        &[(14, 0), (15, 5)],
                        (code == Ok).then_some(14),
                    ),
                )],
            )
        });
    let script = script
        .on_send(
            request(Op::Maps, None),
            [(0, vote_reply(Reply::Maps, Ok, Some(7200), &[(14, 0)], Some(14)))],
        )
        .on_send(
            request(Op::Time, None),
            [(0, vote_reply(Reply::Time, Ok, None, &[], None))],
        )
        .on_send(
            request(Op::Time, None),
            [(0, vote_reply(Reply::Time, Ok, None, &[], None))],
        );
    let script = push(
        script,
        2,
        [S::NpcWindowClose {
            npc: NPC,
            window: super::NpcWindow::War,
            code: None,
            detail: None,
        }],
    );
    let mut walk = Walk::start(script, &fixture(false));
    assert!(!walk.visible("map_vote"));
    walk.front.send_world(talk).unwrap();
    assert!(!walk.visible("map_vote"));
    walk.wait(2);
    assert_eq!(walk.text("map_vote", "group_menu/Main_talk"), "Map ballot");
    assert_eq!(walk.text("map_vote", "group_menu/str_time"), "");
    let before = walk.requests();
    walk.click("map_vote", "btn00");
    assert_eq!(walk.requests(), before);
    walk.wait(7);
    assert_eq!(walk.text("map_vote", "group_menu/str_time"), "1 hours 1 minutes");
    walk.click("map_vote", "btn00");
    assert!(!walk.node("map_vote", "group_mapList").hidden);
    assert!(walk.node("map_vote", "group_mapList/img_map1").hidden);
    assert!(walk.node("map_vote", "group_mapList/btn_left").hidden);
    assert!(walk.node("map_vote", "btn01").hidden);

    for text in ["Vote over", "Already voted", "Not authorised", ""] {
        walk.click("map_vote", "group_mapList/img_map0");
        if !walk.node("map_vote", "group_mapList").hidden {
            assert_eq!(
                walk.text("map_vote", "group_mapList/str_mapname"),
                "Test Crossing"
            );
            let mut draw = cs_ui::draw::UiDrawList::default();
            walk.front.draw_ui(&mut draw);
            assert!(draw.quads.iter().any(|quad| quad.colour == 0xff00ff00));
            walk.click("map_vote", "group_mapList/img_map0");
        }
        assert_eq!(
            walk.text("map_vote", "group_mapSelect/str_selectmap"),
            "Choose Test Crossing"
        );
        walk.click("map_vote", "btn00");
        assert_eq!(walk.requests().last(), Some(&request(Op::Vote, Some(14))));
        if !text.is_empty() {
            assert!(!walk.node("map_vote", "group_mapSelect").hidden);
            assert!(walk.node("map_vote", "group_mapSelect/img_mainmap").hidden);
            assert_eq!(walk.text("map_vote", "group_mapSelect/str_selectmap"), text);
            walk.click("map_vote", "btn00");
        }
    }
    assert!(!walk.node("map_vote", "group_mapResult").hidden);
    assert_eq!(walk.text("map_vote", "group_mapResult/str_num0"), "0");
    assert_eq!(walk.text("map_vote", "group_mapResult/str_num1"), "5");
    walk.click("map_vote", "btn00");
    walk.wait(2);
    assert_eq!(walk.requests().last(), Some(&request(Op::Time, None)));
    assert_eq!(walk.text("map_vote", "group_mapResult/str_num0"), "0");
    assert_eq!(walk.text("map_vote", "group_mapResult/str_num1"), "");
    assert_eq!(walk.text("map_vote", "group_mapResult/str_end"), "");
    walk.click("map_vote", "btn00");
    walk.inject(2);
    assert!(!walk.visible("map_vote"));
    assert!(
        !walk
            .log
            .messages()
            .iter()
            .any(|row| matches!(row.message, World::NpcWindowClose { .. }))
    );
}

#[test]
fn t_wkc_01_duel_catalogue_fallback_for_all_wave_b_codes() {
    use super::{DuelPhase::None as NoDuel, WkcCode::*};
    let codes = [
        Ok,
        NotAllowed,
        NotOpen,
        WrongZone,
        NotFound,
        Offline,
        Dead,
        OtherNation,
        NotLeader,
        NotMember,
        Busy,
        Already,
        Full,
        Level,
        NotEnoughMoney,
        NotEnoughTreasury,
        MoneyLimit,
        TooLong,
        Invalid,
        NoSpace,
        Limit,
        Declined,
        Cancelled,
        NotNominee,
        NotRuler,
        NotSenator,
        TooSoon,
        NoRuler,
        InProgress,
        NotInProgress,
        Password,
        NotReady,
        InParty,
        Nothing,
        Unavailable,
        NotEnoughPoints,
        Failed,
        Unknown(240),
    ];
    let names = [
        "ok",
        "not_allowed",
        "not_open",
        "wrong_zone",
        "not_found",
        "offline",
        "dead",
        "other_nation",
        "not_leader",
        "not_member",
        "busy",
        "already",
        "full",
        "level",
        "not_enough_money",
        "not_enough_treasury",
        "money_limit",
        "too_long",
        "invalid",
        "no_space",
        "limit",
        "declined",
        "cancelled",
        "not_nominee",
        "not_ruler",
        "not_senator",
        "too_soon",
        "no_ruler",
        "in_progress",
        "not_in_progress",
        "password",
        "not_ready",
        "in_party",
        "nothing",
        "unavailable",
        "not_enough_points",
        "failed",
        "240",
    ];
    let script = codes
        .into_iter()
        .enumerate()
        .fold(WorldScript::new(OWN), |script, (index, code)| {
            push(
                script,
                index as u16 + 100,
                [duel(NoDuel, code, None), S::ReportResult { code }],
            )
        });
    let mut walk = Walk::start(script, &fixture(false));
    for ((index, code), name) in codes.into_iter().enumerate().zip(names) {
        walk.inject(index as u16 + 100);
        if code == Ok {
            // WKC-002 (Q-2510): `ok` never uses `other` or `wkc.unknown_result`; without a row of its own
            // (ReportResult has none here) it shows nothing.
            assert!(walk.front.ui.messages.focused().is_none(), "{code:?}");
            continue;
        }
        let expected = if code == Offline {
            "Opponent is offline".into()
        } else {
            format!("Duel result {name}")
        };
        assert!(walk.line(&expected), "{code:?}");
        assert_eq!(walk.box_(), format!("Result {name}"));
        walk.answer(BoxAnswer::Ok, None);
    }
}

#[test]
fn t_wkc_08_duel_full_name_target_and_player_menu() {
    use super::super::{PickFixture, click_target};
    use super::{DuelPhase, WkcCode};

    let mut opponent = target_spawn(OTHER, EntityKind::Player, 2.0, 3.0, 1, 0);
    if let S::EntitySpawn { name, .. } = &mut opponent {
        *name = "Rival Name".into();
    }
    let challenge = C::DuelChallenge {
        target: "Rival Name".into(),
    };
    let script = WorldScript::new(OWN)
        .at(0, opponent)
        .on_send(
            challenge.clone(),
            [(0, duel(DuelPhase::None, WkcCode::Offline, None))],
        )
        .on_send(
            challenge.clone(),
            [(0, duel(DuelPhase::None, WkcCode::Offline, None))],
        )
        .on_send(
            challenge.clone(),
            [(0, duel(DuelPhase::None, WkcCode::Offline, None))],
        );
    let mut walk = Walk::start(script, &fixture(false));
    walk.command("/duel");
    assert!(walk.requests().is_empty());
    walk.command("/duel Rival Name");
    assert_eq!(walk.requests(), std::slice::from_ref(&challenge));
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, false);
    click_target(
        &mut walk.front,
        &mut walk.clock,
        &mut picks,
        MouseButton::Left,
        790.0,
    );
    walk.command("/duel");
    assert_eq!(walk.requests(), [challenge.clone(), challenge.clone()]);
    click_target(
        &mut walk.front,
        &mut walk.clock,
        &mut picks,
        MouseButton::Right,
        790.0,
    );
    assert!(walk.visible("player_menu"));
    let window = walk.front.ui.windows.named_window("player_menu").unwrap();
    let tree = &walk.front.ui.windows.window(window).unwrap().tree;
    let [left, top, right, bottom] = tree.node(tree.find(["btn_dynamic00"]).unwrap()).unwrap().rect;
    let point = CursorPosition {
        x: f64::from(left + right) / 2.,
        y: f64::from(top + bottom) / 2.,
    };
    walk.pointer(point, ButtonState::Pressed);
    walk.pointer(point, ButtonState::Released);
    walk.step();
    assert_eq!(walk.requests(), [challenge.clone(), challenge.clone(), challenge]);
}

#[test]
fn t_wkc_01_arena_waits_for_reply_and_drops_stale_visit() {
    let script = push(WorldScript::new(OWN), 1, [arena_list(0, vec![room(9, false)])])
        .on_send(C::ArenaListRequest { npc: NPC, page: 0 }, [])
        .on_send(
            C::ArenaListRequest { npc: NPC, page: 0 },
            [(0, arena_list(0, vec![room(9, false)]))],
        );
    let script = push(script, 2, [arena_list(0, Vec::new())]);
    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    walk.click("arena_list", "btn_refresh");
    walk.click("arena_list", "btn_refresh");
    walk.click("arena_list", "btn_create");
    assert_eq!(walk.requests(), [C::ArenaListRequest { npc: NPC, page: 0 }]);
    assert!(!walk.visible("arena_create"));
    walk.wait(15);
    assert!(walk.line("No reply from stub"));
    walk.click("arena_list", "btn_refresh");
    walk.click("arena_list", "btn_visit");
    assert!(walk.visible("arena_message"));
    walk.inject(2);
    let before = walk.requests();
    walk.click("arena_message", "btn_ok");
    assert_eq!(walk.requests(), before);
    walk.click("arena_list", "btn_close");
    assert!(walk.log.messages().iter().any(|row| matches!(
        row.message,
        World::NpcWindowClose {
            npc: NPC,
            window: super::NpcWindow::War,
            ..
        }
    )));
}

#[test]
fn t_wkc_01_missing_arena_lobby_keeps_admission_inert() {
    let mut source = fixture(false);
    let path = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut registry: toml::Table = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    registry.remove("arena_lobby");
    source.insert(path, toml::to_string(&registry).unwrap());
    let script = push(WorldScript::new(OWN), 1, [arena_list(0, vec![room(9, false)])]);
    let mut walk = Walk::start(script, &source);
    walk.inject(1);
    walk.click("arena_list", "btn_create");
    walk.click("arena_list", "btn_join");
    assert!(walk.requests().is_empty());
    assert!(!walk.visible("arena_create"));
    walk.click("arena_list", "btn_visit");
    assert!(walk.visible("arena_message"));
}

#[test]
fn t_wkc_08_arena_music_prefixed_chat_and_match_zone_change() {
    use super::{ArenaOp, LobbyAction, WkcCode};
    use cs_audio::game::music::MusicRequest;

    let script = push(WorldScript::new(OWN), 1, [arena_list(0, vec![room(9, false)])])
        .on_send(
            C::ArenaJoin {
                room: 9,
                npc: NPC,
                spectate: false,
                password: None,
            },
            [(0, lobby(true)), (0, arena_result(ArenaOp::Join, WkcCode::Ok))],
        )
        .on_send(
            C::LobbyAction {
                action: LobbyAction::Enter,
            },
            [(0, lobby_result(LobbyAction::Enter, WkcCode::Ok))],
        )
        .on_send(
            C::LobbyAction {
                action: LobbyAction::Start,
            },
            [
                (0, lobby_result(LobbyAction::Start, WkcCode::Ok)),
                (
                    0,
                    S::ZoneChange {
                        zone: 15,
                        position: [2.0, 0.0, 3.0],
                        heading: 1.0,
                    },
                ),
            ],
        );
    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    walk.click("arena_list", "btn_join");
    assert!(walk.front.arena_lobby_active());
    walk.key(KeyCode::KeyH, LogicalKey::Character("h".into()));
    assert!(walk.visible("arena_lobby"));
    // WKC-075: the lobby's track replaces the zone's on the world's music player, once.
    let lobby_music = MusicRequest::Lobby {
        id: 1,
        volume: 1.0,
        fade: std::time::Duration::from_millis(250),
    };
    assert_eq!(walk.front.take_world_music(), [lobby_music]);
    assert_eq!(walk.front.take_world_music(), []);

    walk.click("arena_lobby", "edit_chat");
    walk.type_text("!Channel line");
    walk.enter();
    assert!(
        !walk
            .requests()
            .iter()
            .any(|request| matches!(request, C::LobbyChat { .. }))
    );
    assert!(walk.log.messages().iter().any(|row| matches!(
        &row.message, World::ChatSend { text, .. } if text == "Channel line"
    )));
    walk.click("arena_lobby", "btn_start");
    assert!(walk.requests().contains(&C::LobbyAction {
        action: LobbyAction::Start
    }));
    assert!(!walk.front.arena_lobby_active());
    assert!(!walk.visible("arena_lobby"));
    assert_eq!(
        walk.front.take_world_music(),
        [MusicRequest::Stop {
            id: 1,
            fade: std::time::Duration::from_millis(250),
        }]
    );
}

// WKC-082 without the long wait of the timeout walk: `Question { asked }` posts an entry box whose OK sends the
// answer; a GM's `wkc.question` posts an entry box titled with the target and sends `ask`; `answered` posts a yes/no
// box with the answer (or `no_answer`) whose Yes sends `detain`; `status` closes the detain box and shows `detained`
// with a name, `remaining` with a count, and another code's text.
#[test]
fn t_wkc_082_question_boxes_answer_detain_and_status_texts() {
    use super::{QuestionOp::*, WkcCode::*};
    let request = |op, name: Option<&str>, text: Option<&str>| C::Question {
        op,
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
        count: None,
        code: None,
    };
    let ask = request(Ask, Some("Rival"), Some("Is {this} yours?"));
    let answer = request(Answer, None, Some("My answer"));
    let detain = request(Detain, Some("Rival"), None);
    let script = WorldScript::new(OWN)
        .on_send(ask.clone(), [(0, question(Status, None, None, Some(Offline)))])
        .on_send(answer.clone(), [])
        .on_send(
            detain.clone(),
            [(0, question(Status, Some("Rival"), None, Some(Ok)))],
        );
    let script = push(script, 1, [question(Asked, None, Some("Pick {one}"), None)]);
    let script = push(
        script,
        2,
        [question(Answered, Some("Rival"), Some("It is {mine}"), None)],
    );
    let script = push(script, 3, [question(Answered, Some("Rival"), None, None)]);
    let script = push(
        script,
        4,
        [S::Question {
            op: Status,
            name: None,
            text: None,
            count: Some(3),
            code: Some(Ok),
        }],
    );
    let mut walk = Walk::start(script, &fixture(false));
    walk.inject(1);
    assert_eq!(walk.box_(), "Question: Pick {one}");
    walk.type_text("My answer");
    walk.enter();
    assert_eq!(walk.requests(), std::slice::from_ref(&answer));
    walk.front.input.world.gm_level = 2;
    walk.command("/question Rival");
    assert_eq!(walk.box_(), "Enter a question");
    assert_eq!(
        walk.front
            .ui
            .messages
            .focused()
            .unwrap()
            .request()
            .title
            .as_deref(),
        Some("Rival")
    );
    walk.type_text("Is {this} yours?");
    walk.enter();
    assert_eq!(walk.requests(), [answer.clone(), ask.clone()]);
    assert_eq!(walk.box_(), "Result offline");
    walk.answer(BoxAnswer::Ok, None);
    walk.inject(2);
    assert_eq!(walk.box_(), "Answer: It is {mine}");
    walk.answer(BoxAnswer::No, None);
    assert_eq!(walk.requests(), [answer.clone(), ask.clone()]);
    walk.inject(3);
    assert_eq!(walk.box_(), "No answer");
    walk.answer(BoxAnswer::Yes, None);
    assert_eq!(walk.requests(), [answer, ask, detain]);
    assert_eq!(walk.box_(), "Rival detained");
    walk.answer(BoxAnswer::Ok, None);
    walk.inject(4);
    assert_eq!(walk.box_(), "3 detained");
}
