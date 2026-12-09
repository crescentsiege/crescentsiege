use cs_client::{
    front::FrontRuntime,
    session::{
        m13::{
            ClientMessage as Request, CompanionCode, CompanionCommand, CompanionGoneReason, FamiliarRecord,
            Stance,
        },
        messages::*,
    },
};
use cs_formats::table::{NoResolver, compile_with_schema};
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton, TextEvent};
use cs_profile::{ProfileSource, engine::engine_tables};
use cs_ui::{controls::ControlState, draw::UiDrawList};
use cs_world::{
    collision::{FaceTest, Hit, Ray},
    movement::{MovementWorld, Vec2, Vec3},
};

use super::{
    FrameLoop, OWN, WorldScript, enter_stub_world, key, movement_session_from, prepare_movement_session, stub,
};

#[path = "../fixtures/familiar_ui.rs"]
mod fixture;
#[path = "familiar_ui/lifecycle.rs"]
mod lifecycle;
#[path = "familiar_ui/orders.rs"]
mod orders;

const FOOD: &str = "[[row]]\nid=612\nname='item.test_food'\nfamiliar_food=250\nstack_max=10";

const PET: u32 = 71;
const BAG: Pos = Pos { area: 1, index: 0 };

fn info(id: EntityId, name: &str, satiety: Option<u16>) -> ServerMessage {
    ServerMessage::CompanionInfo {
        id,
        role: CompanionRole::Familiar,
        kind: 1,
        serial: None,
        name: name.into(),
        level: 4,
        stance: Stance::Assist,
        stances: vec![Stance::Assist, Stance::Protect, Stance::Loot],
        hp: 40,
        hp_max: 80,
        mp: 20,
        mp_max: 25,
        satiety,
        progress: satiety,
        attack: 7,
        defence: 5,
        resists: vec![12],
        expires: None,
        replaced: id != PET,
    }
}

fn window<'a>(front: &'a FrontRuntime, name: &str) -> &'a cs_ui::windows::UiWindow {
    front
        .ui
        .windows
        .window(front.ui.windows.named_window(name).unwrap())
        .unwrap()
}

fn node<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a cs_ui::tree::UiNode {
    let tree = &window(front, name).tree;
    let id = tree.find(control.split('/')).unwrap();
    tree.node(id).unwrap()
}

fn text<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a str {
    node(front, name, control).text.as_deref().unwrap_or_default()
}

fn progress(front: &FrontRuntime, window: &str, control: &str) -> f64 {
    let ControlState::Progress(bar) = &node(front, window, control).control else {
        unreachable!("{control} is not a progress control");
    };
    bar.value()
}

fn centre([l, t, r, b]: [i32; 4]) -> CursorPosition {
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn mouse(front: &mut FrontRuntime, clock: &mut FrameLoop, button: MouseButton, position: CursorPosition) {
    hover(front, clock, position);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        mouse_event(front, clock, button, state, position);
    }
}

fn mouse_event(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    button: MouseButton,
    state: ButtonState,
    position: CursorPosition,
) {
    front.queue_input(InputEvent::CursorMoved(position));
    front.queue_input(InputEvent::MouseButton {
        button,
        state,
        position,
        synthetic: false,
    });
    clock.run(front);
}

fn hover(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, control: &str) {
    control_mouse(front, clock, MouseButton::Left, window, control);
}

fn control_mouse(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    button: MouseButton,
    window: &str,
    control: &str,
) {
    let position = centre(node(front, window, control).rect);
    mouse(front, clock, button, position);
}

fn draw(front: &mut FrontRuntime) -> UiDrawList {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw
}

fn icon_at(front: &mut FrontRuntime, window: &str, control: &str, asset: &str) -> bool {
    let rect = node(front, window, control).rect.map(|v| v as f32);
    draw(front)
        .quads
        .iter()
        .any(|quad| quad.rect == rect && quad.texture.asset_id() == Some(asset))
}

fn chat_count(front: &FrontRuntime, text: &str, colour: u32) -> usize {
    front
        .hud()
        .unwrap()
        .chat_lines(true)
        .filter(|line| line.text == text && line.colour == colour)
        .count()
}

fn deliver(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    clock.run(front);
}

fn replies(
    script: WorldScript,
    action: u16,
    messages: impl IntoIterator<Item = ServerMessage>,
) -> WorldScript {
    script.on_send(
        ClientMessage::Emote { action },
        messages.into_iter().map(|message| (0, message)),
    )
}

fn requests(log: &super::Recording) -> Vec<Request> {
    log.requests()
        .into_iter()
        .filter_map(|row| match row.request {
            cs_client::session::stub::WorldRequest::M13(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn familiar_source(feed_text: bool) -> cs_profile::MemorySource {
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap().with(
        cs_profile::MANIFEST_ID,
        "name='familiar-test'\nversion='1.0.0'\nprofile_api='1.22'\n[parts]\nvalues=['hud','effects','companions_ui']",
    );
    source.insert(
        "fonts/familiar-fixture.ttf",
        include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    fixture::layouts(&mut source, feed_text);
    add_tables(
        &mut source,
        &[("npc_templates", "[[row]]\nid=7\nname='hud.fixture.npc_title'")],
    );
    source
}

fn familiar_settings(source: &mut cs_profile::MemorySource, extra: &str) {
    let path = "profile/ui/companions.toml";
    let settings = String::from_utf8(source.read(path, 16384).unwrap()).unwrap();
    source.insert(path, format!("{settings}\n{extra}"));
}

fn vitals(id: EntityId, hp: [u32; 2], mp: [u32; 2], satiety: Option<u16>) -> ServerMessage {
    ServerMessage::CompanionVitals {
        id,
        hp: hp[0],
        hp_max: hp[1],
        mp: mp[0],
        mp_max: mp[1],
        satiety,
    }
}

fn gone(id: EntityId) -> ServerMessage {
    ServerMessage::CompanionGone {
        id,
        serial: None,
        reason: CompanionGoneReason::Dismissed,
    }
}

fn spawn_companion(
    id: EntityId,
    owner: EntityId,
    role: CompanionRole,
    kind: u16,
    name: &str,
    position: [f32; 3],
) -> ServerMessage {
    let mut spawn = super::entity_spawn(id, EntityKind::Npc, position);
    if let ServerMessage::EntitySpawn {
        name: wire_name,
        companion,
        ..
    } = &mut spawn
    {
        *wire_name = name.into();
        *companion = Some(SpawnCompanion { owner, role, kind });
    }
    spawn
}

fn pointer(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, from: &str, to: &str) {
    for (state, control) in [(ButtonState::Pressed, from), (ButtonState::Released, to)] {
        let rect = node(front, window, control).rect;
        left_button(front, clock, state, rect);
    }
}

fn left_button(front: &mut FrontRuntime, clock: &mut FrameLoop, state: ButtonState, rect: [i32; 4]) {
    mouse_event(front, clock, MouseButton::Left, state, centre(rect));
}

fn tap(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode) {
    for down in [true, false] {
        key(front, code, down);
        clock.run(front);
    }
}

fn add_tables(source: &mut cs_profile::MemorySource, tables: &[(&str, &str)]) {
    let schemas = engine_tables().unwrap();
    for &(table, rows) in tables {
        let compiled = compile_with_schema(
            schemas.get(table).unwrap(),
            &format!("tables/{table}.toml"),
            rows.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
        .unwrap();
        source.insert(cs_profile::compiled_table_id(table), compiled.bytes);
    }
}

const CAST_TARGET: EntityId = 72;

fn familiar_cast_session(
    script: WorldScript,
    settings_dir: &std::path::Path,
) -> (FrontRuntime, FrameLoop, super::Recording) {
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name='familiar-cast-test'\nversion='1.0.0'\nprofile_api='1.22'\n[parts]\nvalues=['hud','effects','companions_ui','skills']",
        )
        .with("profile/skills.toml", "")
        .with(
            "strings/en/skills.toml",
            "'skills.class.offer'='Offer'\n'skills.fixture'='Practice Cast'\n'skills.messages.sight'='Sight blocked'\n'skills.messages.bad_target'='Invalid aim'\n'skills.messages.repeat'='Already held'",
        );
    fixture::layouts(&mut source, true);
    let path = "profile/ui/companions.toml";
    let settings = String::from_utf8(source.read(path, 16384).unwrap()).unwrap();
    source.insert(path, format!("{settings}\n[fam.skills]\naim_at_target=[3]"));
    let skills = r#"
[[row]]
id=1
name='skills.fixture'
caster='familiar'
range=20.0
[[row]]
id=2
name='skills.fixture'
caster='familiar'
aim='ground'
range=20.0
[[row]]
id=3
name='skills.fixture'
caster='familiar'
aim='ground'
range=20.0
[[row]]
id=4
name='skills.fixture'
range=20.0
[[row]]
id=5
name='skills.fixture'
caster='familiar'
aim='party_pick'
range=20.0
[[row]]
id=6
name='skills.fixture'
caster='familiar'
aim='self'
"#;
    let effects = "[[row]]\nskill=5\norder=0\nkind='status'\nstatus=7\n[[row]]\nskill=6\norder=0\nkind='status'\nstatus=7";
    add_tables(
        &mut source,
        &[
            ("skills", skills),
            ("skill_effects", effects),
            ("statuses", "[[row]]\nid=7\nkey='held'\nrepeat_friendly='refuse'"),
            ("npc_templates", "[[row]]\nid=7\nname='skills.fixture_target'"),
        ],
    );
    let mut spawn = super::entity_spawn(PET, EntityKind::Npc, [4.0, 0.0, 0.0]);
    if let ServerMessage::EntitySpawn { companion, .. } = &mut spawn {
        *companion = Some(SpawnCompanion {
            owner: OWN,
            role: CompanionRole::Familiar,
            kind: 1,
        });
    }
    let summon = ClientMessage::Emote { action: 89 };
    let script = script
        .at(0, spawn)
        .at(
            0,
            super::entity_spawn(CAST_TARGET, EntityKind::Monster, [0.0, 0.0, 5.0]),
        )
        .on_send(summon.clone(), [(0, info(PET, "Tern", None))]);
    let (mut front, mut clock, log) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
    let mut store =
        cs_client::settings::store::SettingsStore::open(settings_dir, &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    let mut slots: toml::Table =
        "slots=[{slot=0,skill=1},{slot=1,skill=2},{slot=2,skill=3},{slot=3,skill=5},{slot=4,skill=6}]"
            .parse()
            .unwrap();
    store
        .commit("state.familiar_bar", slots.remove("slots").unwrap())
        .unwrap();
    store.wait_for_worker().unwrap();
    front.install_settings_store(store);
    enter_stub_world(&mut front, &mut clock);
    front.send_world(summon).unwrap();
    clock.run(&mut front);
    assert!(window(&front, "familiar_bar").visible());
    let mut picks = super::PickFixture::default();
    picks.body(CAST_TARGET, true, false);
    super::click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
    assert_eq!(
        front.world_target(),
        Some(cs_client::front::pick::Selection::Entity(CAST_TARGET))
    );
    (front, clock, log)
}

#[derive(Default)]
struct CastGeometry {
    wall: Option<[Vec3; 3]>,
    exclude_target: bool,
    target_height: f32,
}

impl MovementWorld for CastGeometry {
    fn inside(&self, point: Vec2) -> bool {
        !self.exclude_target || point.y < 4.0
    }

    fn terrain_height(&self, point: Vec2) -> Option<f32> {
        Some(if point.y >= 4.0 { self.target_height } else { 0.0 })
    }

    fn terrain_allows(&self, _: Vec2, to: Vec2) -> bool {
        self.inside(to)
    }

    fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
        None
    }

    fn probe(&self, origin: Vec3, direction: Vec3, length: f32, _: Option<f32>) -> Option<Hit> {
        Ray { origin, direction }
            .hit(self.wall?, FaceTest::TwoSided, 0.0)
            .filter(|hit| hit.t < f64::from(length))
    }
}

fn skill_casts(log: &super::Recording) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .map(|row| row.message)
        .filter(|message| matches!(message, ClientMessage::SkillCast { .. }))
        .collect()
}

fn click_familiar_slot(front: &mut FrontRuntime, clock: &mut FrameLoop, slot: u8, world: &CastGeometry) {
    let control = format!("group_layout_0/area_slot_{slot}");
    pointer(front, clock, "familiar_bar", &control, &control);
    front.step_world(world, super::VIEWPORT);
}

#[test]
fn familiar_cast_sight_uses_its_own_mid_height_and_position() {
    for blocked in [PET, OWN] {
        let attack = ClientMessage::Emote { action: 90 };
        let script = WorldScript::new(OWN).on_send(
            attack.clone(),
            [(
                0,
                ServerMessage::CompanionTarget {
                    id: PET,
                    target: Some(CAST_TARGET),
                },
            )],
        );
        let dir = tempfile::tempdir().unwrap();
        let (mut front, mut clock, log) = familiar_cast_session(script, dir.path());
        let middle = |id| {
            let entity = super::store(&front).get(id).unwrap();
            entity.motion.displayed.position + Vec3::Y * (entity.traits.height * 0.5)
        };
        let center = middle(blocked).lerp(middle(CAST_TARGET), 0.5);
        let geometry = CastGeometry {
            wall: Some([
                center + Vec3::new(-0.3, -0.2, 0.0),
                center + Vec3::new(0.3, -0.2, 0.0),
                center + Vec3::new(0.0, 0.2, 0.0),
            ]),
            ..Default::default()
        };
        let sight_lines = |front: &FrontRuntime| {
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .filter(|line| line.text == "Sight blocked")
                .count()
        };
        click_familiar_slot(&mut front, &mut clock, 0, &geometry);
        assert_eq!(sight_lines(&front), usize::from(blocked == PET));
        if blocked == PET {
            front.send_world(attack).unwrap();
            clock.run(&mut front);
            click_familiar_slot(&mut front, &mut clock, 0, &geometry);
            assert_eq!(
                sight_lines(&front),
                1,
                "sight refusals are silent while attacking"
            );
            assert!(skill_casts(&log).is_empty());
        }
        front.request_cast(4, Some(CAST_TARGET));
        front.step_world(&geometry, super::VIEWPORT);
        assert_eq!(sight_lines(&front), 1);
        let casts = skill_casts(&log);
        assert_eq!(casts.len(), 1);
        assert!(
            matches!(&casts[0], ClientMessage::SkillCast { skill, target: Some(CAST_TARGET), familiar, .. }
            if (*skill, *familiar) == if blocked == PET { (4, None) } else { (1, Some(true)) })
        );
    }
}

#[test]
fn familiar_ground_casts_use_its_position_or_the_selected_ground() {
    let request = |seq, skill, point| ClientMessage::SkillCast {
        seq,
        skill,
        target: None,
        point: Some(point),
        status: None,
        power: None,
        familiar: Some(true),
    };
    let own_aim = request(1, 2, [4.0, 0.0, 0.0]);
    let target_aim = request(2, 3, [0.0, 2.0, 5.0]);
    let script = WorldScript::new(OWN).on_send(
        own_aim.clone(),
        [(
            0,
            ServerMessage::SkillFire {
                caster: PET,
                cast: 5,
                skill: 2,
                target: None,
                point: Some([4.0, 0.0, 0.0]),
                item: None,
                landing: 0.0,
                seq: Some(1),
                cooldown: None,
            },
        )],
    );
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = familiar_cast_session(script, dir.path());
    let mut geometry = CastGeometry {
        target_height: 2.0,
        ..Default::default()
    };
    click_familiar_slot(&mut front, &mut clock, 1, &geometry);
    assert_eq!(skill_casts(&log), std::slice::from_ref(&own_aim));

    geometry.exclude_target = true;
    click_familiar_slot(&mut front, &mut clock, 2, &geometry);
    assert_eq!(skill_casts(&log), std::slice::from_ref(&own_aim));
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Invalid aim")
    );

    geometry.exclude_target = false;
    geometry.wall = Some([
        Vec3::new(1.5, 0.0, 2.5),
        Vec3::new(2.5, 0.0, 2.5),
        Vec3::new(2.0, 3.0, 2.5),
    ]);
    click_familiar_slot(&mut front, &mut clock, 2, &geometry);
    assert_eq!(skill_casts(&log), std::slice::from_ref(&own_aim));
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Sight blocked")
    );

    geometry.wall = None;
    click_familiar_slot(&mut front, &mut clock, 2, &geometry);
    assert_eq!(skill_casts(&log), [own_aim, target_aim]);
}

#[test]
fn t_skc_05_familiar_repeat_check_tests_casts_aimed_at_the_player() {
    let held = ClientMessage::Emote { action: 91 };
    let script = WorldScript::new(OWN).on_send(
        held.clone(),
        [(
            0,
            ServerMessage::StatusUpdate {
                full: true,
                set: vec![StatusEntry {
                    instance: 81,
                    status: 7,
                    skill: Some(6),
                    item: None,
                    beneficial: true,
                    remaining: Some(30.0),
                    total: Some(30.0),
                    cancellable: true,
                    form: None,
                    extended: false,
                }],
                removed: vec![],
            },
        )],
    );
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = familiar_cast_session(script, dir.path());
    front.send_world(held).unwrap();
    clock.run(&mut front);
    let geometry = CastGeometry::default();
    let refusals = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .filter(|line| line.text == "Already held")
            .count()
    };
    // A familiar cast aimed at the player is tested against the player's statuses and refused with the message.
    front.set_skill_party_target(Some(OWN));
    click_familiar_slot(&mut front, &mut clock, 3, &geometry);
    assert_eq!(refusals(&front), 1);
    assert!(skill_casts(&log).is_empty());
    // A familiar casting on itself is not tested against the player's statuses.
    click_familiar_slot(&mut front, &mut clock, 4, &geometry);
    assert_eq!(refusals(&front), 1);
    assert!(matches!(
        skill_casts(&log).as_slice(),
        [ClientMessage::SkillCast {
            skill: 6,
            target: None,
            familiar: Some(true),
            ..
        }]
    ));
}

const SERVICE_SETTINGS: &str = r#"
[iwn.services.familiar_fixture]
cells = [
    {role=0, controls=['input_cell']},
    {role=1, controls=['helper_cell']},
    {role='result', controls=['result_cell']},
]
text_when = [{role=0, condition='number = 620'}, {role=1, condition='number = 621'}]
confirms = [
    {when='number = 620', text='fixture.service.hatch'},
    {when='number = 621', text='fixture.service.rename'},
    {when='number in [622,623]', text='fixture.service.transform'},
]
needs_target = [{role=1, text='fixture.service.needs_target'}]
level_from = {role=1, column='level_min', text='fixture.service.level'}
final_name = true
"#;

const SERVICE_ROW: &str = r#"
[[row]]
id=4
key='familiar_fixture'
window='familiar_service'
text='optional'
confirm='fixture.service.default'
inputs=[
    {role=0, key='subject', slots=1, required=1, accept='number in [620,624,625]'},
    {role=1, key='helper', slots=1, required=0, accept='number in [621,622,623]'},
]
outcomes=[{id=1, key='done', animation='none'}]
"#;

const SERVICE_ITEMS: &str = r#"
[[row]]
id=620
name='fixture.service.egg'
familiar='egg'
familiar_kind=1
[[row]]
id=621
name='fixture.service.rename_helper'
[[row]]
id=622
name='fixture.service.advanced_helper'
level_min=3
[[row]]
id=623
name='fixture.service.transform_helper'
level_min=1
[[row]]
id=624
name='fixture.service.familiar'
familiar='familiar'
familiar_kind=1
[[row]]
id=625
name='fixture.service.transformed'
familiar='familiar'
familiar_kind=2
"#;

#[test]
fn t_fam_01_t_fam_09_hatch_rename_and_transform_through_service_window() {
    const WINDOW: &str = "familiar_service";
    const NPC: u32 = 73;
    const SERVICE: u16 = 4;
    const NEEDS_TARGET: &str = "Stage a familiar first.";
    const LEVEL: &str = "The familiar's level is too low.";
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name='familiar-service-test'\nversion='1.0.0'\nprofile_api='1.22'\n[parts]\nvalues=['hud','effects','companions_ui','items']",
        )
        .with("profile/items.toml", "")
        .with("profile/ui/items.toml", SERVICE_SETTINGS)
        .with(
            "strings/en/items.toml",
            "'items.cannot_equip'='Cannot equip'\n'items.destroy_confirm'='Destroy this item?'\n'items.count.quantity'='Quantity'",
        )
        .with(
            "strings/en/fixture.toml",
            format!(
                r#"
'fixture.service.hatch' = 'Hatch this egg?'
'fixture.service.rename' = 'Rename this familiar?'
'fixture.service.transform' = 'Transform this familiar?'
'fixture.service.default' = 'Use this service?'
'fixture.service.needs_target' = "{NEEDS_TARGET}"
'fixture.service.level' = "{LEVEL}"
"#
            ),
        );
    fixture::layouts(&mut source, true);
    let path = "profile/ui/companions.toml";
    let settings = String::from_utf8(source.read(path, 16384).unwrap()).unwrap();
    source.insert(
        path,
        format!("{settings}\n[fam.windows.familiar_service.ids]\nedit_name='edit_name'"),
    );
    add_tables(
        &mut source,
        &[
            ("items", SERVICE_ITEMS),
            ("inventory_areas", fixture::AREAS),
            ("item_services", SERVICE_ROW),
            ("npc_templates", "[[row]]\nid=7\nname='fixture.service.creature'"),
            (
                "companion_kinds",
                "[[row]]\nid=1\nkey='fixture_familiar'\nrole='familiar'\ntemplate=7\nitem=624\n\
             [[row]]\nid=2\nkey='fixture_transformed'\nrole='familiar'\ntemplate=7\nitem=625",
            ),
        ],
    );
    let bag = |index| Pos {
        area: BAG.area,
        index,
    };
    let item = |item, serial| ItemInst {
        serial,
        item,
        count: 1,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    };
    let input = |role, index, serial| ServiceInput {
        role,
        pos: bag(index),
        serial,
        count: 1,
    };
    let mut script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::Inventory {
                money: 0,
                weight: 0,
                capacity: 100,
                areas: vec![AreaSize {
                    area: BAG.area,
                    size: 4,
                }],
                slots: (0..4)
                    .map(|index| ItemSlot {
                        pos: bag(index),
                        inst: item(620 + u32::from(index), 20 + u64::from(index)),
                    })
                    .collect(),
            },
        )
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: NPC,
                service: SERVICE,
            },
        );
    let cases = [
        (0, None, Some("Lark"), "Hatch this egg?", 624, 1, "Lark"),
        (
            1,
            Some(1),
            Some("Pipit"),
            "Rename this familiar?",
            624,
            1,
            "Pipit",
        ),
        (2, Some(3), None, "Transform this familiar?", 625, 2, "Pipit"),
    ];
    let mut requests = Vec::new();
    for (seq, helper, name, _, result, kind, final_name) in cases {
        let mut inputs = vec![input(0, 0, if seq == 0 { 20 } else { 30 })];
        let mut changes = Vec::new();
        if seq != 1 {
            changes.push(SlotChange {
                pos: bag(0),
                inst: Some(item(result, 30)),
            });
        }
        if let Some(index) = helper {
            inputs.push(input(1, index, 20 + u64::from(index)));
            changes.push(SlotChange {
                pos: bag(index),
                inst: None,
            });
        }
        let request = ClientMessage::ServiceRequest {
            seq,
            npc: NPC,
            service: SERVICE,
            action: ServiceAction::Perform,
            inputs,
            text: name.map(str::to_owned),
        };
        requests.push(request.clone());
        script = script.on_send(
            request,
            [
                (
                    0,
                    ServerMessage::InventoryUpdate {
                        changes,
                        money: None,
                        weight: None,
                        areas: None,
                        notice: None,
                        reason: InventoryReason::Service,
                    },
                ),
                (
                    0,
                    ServerMessage::FamiliarRecords {
                        full: false,
                        records: vec![FamiliarRecord {
                            serial: 30,
                            kind,
                            name: final_name.into(),
                            level: 1,
                            progress: 0,
                            satiety: 5000,
                        }],
                        removed: vec![],
                    },
                ),
                (
                    0,
                    ServerMessage::ServiceResult {
                        seq,
                        service: SERVICE,
                        action: ServiceAction::Perform,
                        code: ItemCode::Ok,
                        outcome: 1,
                        detail: None,
                        result: Some(ServiceItem {
                            pos: Some(bag(0)),
                            inst: item(result, 30),
                        }),
                    },
                ),
            ],
        );
    }
    let open = ServerMessage::ServiceOpen {
        npc: NPC,
        service: SERVICE,
    };
    let script = replies(script, 94, [open.clone()]);
    let script = replies(script, 95, [open.clone()]);
    let script = replies(script, 96, [open]).on_send(
        ClientMessage::Emote { action: 97 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
        ],
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    super::run_until(&mut front, &mut clock, |front| {
        window(front, WINDOW).accepts_input()
    });
    let click = |front: &mut FrontRuntime, clock: &mut FrameLoop, control| {
        pointer(front, clock, WINDOW, control, control);
    };
    let stage = |front: &mut FrontRuntime, clock: &mut FrameLoop, index, cell| {
        pointer(front, clock, WINDOW, &format!("a_slot_{index}"), cell);
    };
    let name_visible = |front: &FrontRuntime, visible| {
        for control in ["edit_name", "str_label"] {
            assert_eq!(!node(front, WINDOW, control).hidden, visible, "{control}");
        }
    };
    let result_visible = |front: &FrontRuntime, visible| {
        for control in ["txt_final_name", "img_final_0", "img_final_1"] {
            assert_eq!(!node(front, WINDOW, control).hidden, visible, "{control}");
        }
    };
    let refused = |front: &FrontRuntime, expected| {
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == expected && line.colour == 0xffff0000),
            "{expected}"
        );
    };
    let sent = || {
        log.messages()
            .into_iter()
            .map(|row| row.message)
            .filter(|message| matches!(message, ClientMessage::ServiceRequest { .. }))
            .collect::<Vec<_>>()
    };

    name_visible(&front, false);
    result_visible(&front, false);
    stage(&mut front, &mut clock, 1, "helper_cell");
    refused(&front, NEEDS_TARGET);
    assert!(node(&front, WINDOW, "btn_ok").disabled);
    name_visible(&front, false);

    for (seq, helper, name, confirm, _, _, final_name) in cases {
        stage(&mut front, &mut clock, 0, "input_cell");
        result_visible(&front, false);
        name_visible(&front, seq == 0);
        if seq == 2 {
            stage(&mut front, &mut clock, 2, "helper_cell");
            refused(&front, LEVEL);
            name_visible(&front, false);
        }
        if let Some(index) = helper {
            stage(&mut front, &mut clock, index, "helper_cell");
        }
        name_visible(&front, name.is_some());
        if let Some(name) = name {
            assert!(text(&front, WINDOW, "edit_name").is_empty());
            click(&mut front, &mut clock, "edit_name");
            front.queue_input(InputEvent::Text(TextEvent::Chars(name.into())));
            clock.run(&mut front);
            assert_eq!(text(&front, WINDOW, "edit_name"), name);
        }
        click(&mut front, &mut clock, "btn_ok");
        let tree = &front.ui.messages.focused().unwrap().tree;
        let message = tree.node(tree.find(["message"]).unwrap()).unwrap();
        assert_eq!(message.text.as_deref(), Some(confirm));
        assert_eq!(sent(), requests[..usize::from(seq)]);
        let yes = tree.node(tree.find(["yes"]).unwrap()).unwrap().rect;
        for state in [ButtonState::Pressed, ButtonState::Released] {
            left_button(&mut front, &mut clock, state, yes);
        }
        clock.run(&mut front);
        assert_eq!(sent(), requests[..=usize::from(seq)]);
        result_visible(&front, true);
        assert_eq!(text(&front, WINDOW, "txt_final_name"), final_name);
        name_visible(&front, false);
    }
    click(&mut front, &mut clock, "btn_cancel");
    result_visible(&front, false);

    // FAM-002: Escape, `btn_close` and a zone change each close the service window.
    let shown = |front: &FrontRuntime| window(front, WINDOW).accepts_input();
    assert!(shown(&front));
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(!shown(&front), "Escape closes the service window");
    deliver(&mut front, &mut clock, 94);
    assert!(shown(&front));
    click(&mut front, &mut clock, "btn_close");
    assert!(!shown(&front), "btn_close closes the service window");
    deliver(&mut front, &mut clock, 95);
    assert!(shown(&front));
    deliver(&mut front, &mut clock, 96);
    front.send_world(ClientMessage::Emote { action: 97 }).unwrap();
    super::run_until(&mut front, &mut clock, |front| {
        front.screen() == super::Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    assert!(!shown(&front), "a zone change closes the service window");
}

#[test] // FAM-020, FMS-030.
fn companion_names_on_plates_target_bar_and_windows() {
    use cs_formats::table::{KeyRef, Lookup};
    use cs_platform::window::PixelSize;
    use cs_profile::engine::{companion_tables::COMPANION_KINDS, npcs::NPC_TEMPLATES};
    use cs_render::{
        hud::world_text::View,
        shading::{Camera, Vec3},
    };

    const GUARD: u32 = PET + 1;
    const NAME_ID: &str = "npc.fixture.creature";
    const LOCALIZED: &str = "Practice Guard";
    const FAMILIAR_NAME: &str = "Sprig";
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name='familiar-test'\nversion='1.0.0'\nprofile_api='1.22'\n[parts]\nvalues=['hud','effects','companions_ui']",
        )
        .with(
            "strings/en/npc.toml",
            format!("'{NAME_ID}'='{LOCALIZED}'\n'npc.fixture.owner'='Owner: {{owner}}'"),
        );
    fixture::layouts(&mut source, true);
    let settings_path = "profile/ui/companions.toml";
    let settings = String::from_utf8(source.read(settings_path, 16384).unwrap()).unwrap();
    source.insert(
        settings_path,
        format!("{settings}\n[fam.entity]\nowner_line='npc.fixture.owner'"),
    );
    let schemas = engine_tables().unwrap();
    let templates = format!("[[row]]\nid=7\nname='{NAME_ID}'");
    for (table, rows) in [
        (NPC_TEMPLATES, templates.as_str()),
        (
            COMPANION_KINDS,
            "[[row]]\nid=2\nkey='test_guard'\nrole='guard'\ntemplate=7",
        ),
    ] {
        let compiled = compile_with_schema(
            schemas.get(table).unwrap(),
            &format!("tables/{table}.toml"),
            rows.as_bytes(),
            &|target: &str, key: KeyRef<'_>| match (target, key) {
                (NPC_TEMPLATES, KeyRef::U32(7)) => Lookup::Found,
                _ => Lookup::Missing,
            },
            &Default::default(),
        )
        .unwrap();
        source.insert(cs_profile::compiled_table_id(table), compiled.bytes);
    }

    let spawn = |id, z, role, kind, wire_name: &str| {
        let mut spawn = super::entity_spawn(id, EntityKind::Npc, [0.0, 0.0, z]);
        if let ServerMessage::EntitySpawn { name, companion, .. } = &mut spawn {
            *name = wire_name.into();
            *companion = Some(SpawnCompanion {
                owner: OWN,
                role,
                kind,
            });
        }
        spawn
    };
    // MSG-009A: a guard is unnamed on the wire, and shows its template's name.
    let mut guard_info = info(GUARD, "", None);
    if let ServerMessage::CompanionInfo { role, kind, .. } = &mut guard_info {
        *role = CompanionRole::Guard;
        *kind = 2;
    }
    let script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::EntityName {
                id: OWN,
                name: NAME_ID.into(),
            },
        )
        .at(0, spawn(GUARD, 4.0, CompanionRole::Guard, 2, ""))
        .at(0, guard_info)
        .at(0, spawn(PET, 8.0, CompanionRole::Familiar, 1, FAMILIAR_NAME))
        .at(0, info(PET, FAMILIAR_NAME, None));
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    let camera =
        Camera::perspective(Vec3::Y, Vec3::Y + Vec3::Z, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap();
    let labels = front.world_labels(View::new(camera, PixelSize::new(800, 600)), |_| None);
    let lines = |id| {
        labels
            .iter()
            .find(|label| label.entity == id)
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
    };
    let owner_line = format!("Owner: {NAME_ID}");
    assert_eq!(lines(GUARD), [LOCALIZED, owner_line.as_str()]);
    assert_eq!(lines(PET), [FAMILIAR_NAME, owner_line.as_str()]);
    assert_eq!(text(&front, "familiar_vitals", "pet_label"), FAMILIAR_NAME);

    let mut picks = super::PickFixture::default();
    picks.body(GUARD, true, true);
    super::click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
    assert_eq!(text(&front, "target_bar", "text_target"), LOCALIZED);
    super::click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 730.0);
    assert!(window(&front, "companion_commands").visible());
    assert_eq!(text(&front, "companion_commands", "txt_name"), LOCALIZED);
}

fn drag_window(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, [x, y]: [i32; 2]) {
    let window = window(front, name);
    let [left, top, _, _] = window.rect();
    let [l, t, r, b] = window
        .tree
        .node(window.tree.root().unwrap())
        .unwrap()
        .drag
        .unwrap();
    let start = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    let end = CursorPosition {
        x: start.x + f64::from(x - left),
        y: start.y + f64::from(y - top),
    };
    front.queue_input(InputEvent::CursorMoved(start));
    clock.run(front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position: start,
        synthetic: false,
    });
    clock.run(front);
    front.queue_input(InputEvent::CursorMoved(end));
    clock.run(front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Released,
        position: end,
        synthetic: false,
    });
    clock.run(front);
    clock.run(front);
}

fn exercise_familiar_bar_docking() {
    const BAR: &str = "familiar_bar";
    const HOTKEYS: &str = "hotkeys";
    const STATE: &str = "state.windows";
    let mut source = cs_testdata::hud::fidelity_source().unwrap();
    let manifest = String::from_utf8(source.read(cs_profile::MANIFEST_ID, 16384).unwrap()).unwrap();
    source.insert(
        cs_profile::MANIFEST_ID,
        manifest.replace("'skills'", "'skills','companions_ui'"),
    );
    fixture::layouts(&mut source, true);
    let dir = tempfile::tempdir().unwrap();
    let start = |initial: Option<toml::Value>| {
        let trigger = ClientMessage::Emote { action: 90 };
        let script = WorldScript::new(OWN).on_send(trigger.clone(), [(0, info(PET, "Tern", None))]);
        let (mut front, mut clock, _) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
        let mut store =
            cs_client::settings::store::SettingsStore::open(dir.path(), &front.content.profile, true)
                .unwrap();
        store.login_ok(1).unwrap();
        store.select_character(1, 42).unwrap();
        store.wait_for_worker().unwrap();
        if let Some(initial) = initial {
            store.commit(STATE, initial).unwrap();
        }
        front.install_settings_store(store);
        enter_stub_world(&mut front, &mut clock);
        front.send_world(trigger).unwrap();
        clock.run(&mut front);
        assert!(window(&front, BAR).visible());
        (front, clock)
    };

    let initial: toml::Table = r#"
        hotkeys = { x = 330, y = 300, layout = 255, dock = { to = 'familiar_bar', side = 'left' } }
        other_window = { visible = false, locked = true }
    "#
    .parse()
    .unwrap();
    let (mut front, mut clock) = start(Some(toml::Value::Table(initial.clone())));
    assert!(!node(&front, BAR, "group_layout_0").hidden);
    assert!(node(&front, BAR, "group_layout_1").hidden);

    let layout = "group_layout_0/btn_layout";
    pointer(&mut front, &mut clock, BAR, layout, layout);
    clock.run(&mut front);
    assert!(node(&front, BAR, "group_layout_0").hidden);
    assert!(!node(&front, BAR, "group_layout_1").hidden);
    assert_eq!(
        front
            .current_setting(STATE)
            .and_then(|value| value.get(BAR))
            .and_then(|row| row.get("layout"))
            .and_then(toml::Value::as_integer),
        Some(1)
    );

    let [l, t, _, _] = window(&front, HOTKEYS).rect();
    let [_, y, _, b] = window(&front, BAR).rect();
    drag_window(&mut front, &mut clock, BAR, [l + 6, t - (b - y) - 5]);
    assert_eq!(window(&front, BAR).rect()[3], t);
    let saved = front.current_setting(STATE).unwrap().as_table().unwrap();
    assert_eq!(saved.get(HOTKEYS), initial.get(HOTKEYS));
    assert_eq!(saved.get("other_window"), initial.get("other_window"));
    let [x, y, _, _] = window(&front, BAR).rect();
    let expected: toml::Table =
        format!("layout = 1\nx = {x}\ny = {y}\ndock = {{ to = 'hotkey_bar', side = 'above' }}")
            .parse()
            .unwrap();
    assert_eq!(saved[BAR].as_table(), Some(&expected));
    assert!(front.settings_store().quit_and_wait());
    drop(front);

    let (mut front, mut clock) = start(None);
    assert!(node(&front, BAR, "group_layout_0").hidden);
    assert!(!node(&front, BAR, "group_layout_1").hidden);
    let [l, t, _, _] = window(&front, HOTKEYS).rect();
    let [bar_l, _, _, bar_b] = window(&front, BAR).rect();
    assert_eq!([bar_l, bar_b], [l, t]);
    let moved = [l + 25, t - 30];
    drag_window(&mut front, &mut clock, HOTKEYS, moved);
    let [l, t, _, _] = window(&front, HOTKEYS).rect();
    let [bar_l, _, _, bar_b] = window(&front, BAR).rect();
    assert_eq!([l, t], moved);
    assert_eq!([bar_l, bar_b], [l, t]);
    assert_eq!(
        front.current_setting(STATE).unwrap()[BAR].as_table(),
        Some(&expected)
    );

    drag_window(&mut front, &mut clock, BAR, [260, 470]);
    let undocked: toml::Table = "layout = 1\nx = 260\ny = 470".parse().unwrap();
    assert_eq!(
        front.current_setting(STATE).unwrap()[BAR].as_table(),
        Some(&undocked)
    );
    assert!(front.settings_store().quit_and_wait());
    drop(front);

    let (front, _) = start(None);
    assert_eq!(window(&front, BAR).rect()[..2], [260, 470]);
    assert!(!node(&front, BAR, "group_layout_1").hidden);
    drop(front);

    let fallback: toml::Table = r#"
        familiar_bar = { x = 180, layout = 255, dock = { to = 'hp_bar', side = 'above' } }
    "#
    .parse()
    .unwrap();
    let (front, _) = start(Some(toml::Value::Table(fallback)));
    assert_eq!(window(&front, BAR).rect()[..2], [180, 510]);
    assert!(!node(&front, BAR, "group_layout_0").hidden);
}

#[test]
fn t_fam_08_helper_speech_relay_balloon_fades_and_idle() {
    use cs_platform::window::PixelSize;
    use cs_render::{
        hud::world_text::View,
        shading::{Camera, Vec3},
    };

    const EMOTICON: &str = "ui/fixture-emoticon.png";
    let mut source = familiar_source(true);
    source.insert(
        "strings/en/test_pet.toml",
        r#"
'test_pet.hello' = 'Hello, {self}|Second line'
'test_pet.bye' = 'See you, {self}'
'test_pet.excluded' = 'Requires a higher level'
'test_pet.idle' = 'The familiar has been idle.'
'test_pet.unused' = 'Unexpected helper event'
"#,
    );
    add_tables(
        &mut source,
        &[(
            "helper_messages",
            r#"
[[row]]
id=1
event='familiar_summoned'
speaker='pet'
priority=5
time=5.0
text='test_pet.hello'
emoticon='ui/fixture-emoticon.png'
pet_levels=[4,4]
[[row]]
id=2
event='familiar_replaced'
speaker='pet_or_popup'
priority=5
time=5.0
text='test_pet.bye'
[[row]]
id=3
event='familiar_hp_low'
speaker='pet'
priority=5
time=5.0
text='test_pet.excluded'
pet_levels=[5,8]
[[row]]
id=4
event='familiar_idle'
speaker='popup'
priority=5
time=5.0
text='test_pet.idle'
[[row]]
id=5
event='familiar_unused'
speaker='popup'
priority=5
time=5.0
text='test_pet.unused'
"#,
        )],
    );
    let speech = |message| ServerMessage::CompanionSpeech {
        id: PET,
        message,
        owner: "Remote Keeper".into(),
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [0.0, 0.0, 8.0]),
        )
        .at(
            0,
            spawn_companion(PET + 1, OWN, CompanionRole::Familiar, 1, "Wren", [1.0, 0.0, 8.0]),
        )
        .on_send(Request::FamiliarSpeak { message: 1 }, [(0, speech(1))]);
    let script = replies(script, 80, [info(PET, "Tern", None)]);
    let script = replies(script, 81, [info(PET + 1, "Wren", None)]);
    let script = replies(script, 82, [vitals(PET + 1, [23, 80], [20, 25], None)]);
    let script = replies(
        script,
        83,
        [
            vitals(PET + 1, [24, 80], [20, 25], None),
            vitals(PET + 1, [22, 80], [20, 25], None),
        ],
    );
    let script = replies(
        script,
        84,
        [super::entity_move(
            PET + 1,
            40,
            [2.0, 0.0, 8.0],
            0.0,
            MoveMode::Walk,
            Some(1.0),
        )],
    );
    let (mut owner, mut clock, log) = super::movement_session_at_step(script, &source, "0.1", |_| {});
    deliver(&mut owner, &mut clock, 80);
    clock.run(&mut owner);
    let spoken = || {
        requests(&log)
            .into_iter()
            .filter_map(|request| match request {
                Request::FamiliarSpeak { message } => Some(message),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(spoken(), [1]);
    assert!(!owner.quest_popup_open());

    // Run the listener as a separate client with no own companion. Relay the row observed on the wire.
    let listener = WorldScript::new(OWN + 1).at(
        0,
        spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [0.0, 0.0, 8.0]),
    );
    let listener = replies(listener, 80, [speech(spoken()[0])]);
    let listener = replies(listener, 81, [speech(999)]);
    let listener = replies(listener, 82, [speech(2)]);
    let listener = replies(listener, 84, [speech(1)]);
    let listener = replies(
        listener,
        83,
        [ServerMessage::EntityDespawn {
            id: PET,
            reason: DespawnReason::OutOfRange,
        }],
    );
    let (mut listener, mut listener_clock, listener_log) = movement_session_from(listener, &source, |_| {});
    let camera =
        Camera::perspective(Vec3::Y, Vec3::Y + Vec3::Z, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap();
    let view = View::new(camera, PixelSize::new(800, 600));
    let behind =
        Camera::perspective(Vec3::Y, Vec3::Y - Vec3::Z, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap();
    let offscreen = View::new(behind, PixelSize::new(800, 600));
    let balloon = |front: &FrontRuntime| {
        front
            .ui
            .windows
            .visible()
            .find_map(|(id, window)| (window.name() == "familiar_balloon").then_some(id))
    };
    let alpha = |front: &mut FrontRuntime| {
        draw(front)
            .quads
            .into_iter()
            .find(|quad| quad.texture.asset_id() == Some(EMOTICON))
            .map(|quad| quad.colour >> 24)
    };
    deliver(&mut listener, &mut listener_clock, 81);
    listener.world_labels(view, |_| None);
    assert!(balloon(&listener).is_none(), "unknown rows do not show a balloon");
    deliver(&mut listener, &mut listener_clock, 80);
    listener.world_labels(view, |_| None);
    let first = balloon(&listener).unwrap();
    let first_window = listener.ui.windows.window(first).unwrap();
    let control = |window: &cs_ui::windows::UiWindow, id| window.tree.find([id]).unwrap();
    let label = first_window.tree.node(control(first_window, "txt_text")).unwrap();
    assert_eq!(label.text.as_deref(), Some("Hello, Remote Keeper\nSecond line"));
    let middle = control(first_window, "img_middle");
    let bottom = control(first_window, "img_bottom");
    let height = |[_, t, _, b]: [i32; 4]| b - t;
    let extra = height(first_window.tree.node(middle).unwrap().rect)
        - height(first_window.tree.layout_rect(middle).unwrap());
    assert!(extra > 0);
    assert_eq!(
        first_window.tree.node(bottom).unwrap().rect[1] - first_window.rect()[1],
        first_window.tree.layout_rect(bottom).unwrap()[1] + extra
    );
    let entity = listener.world_entities().unwrap().get(PET).unwrap();
    let [head_x, head_y] = view
        .project(entity.motion.displayed.position + Vec3::Y * entity.traits.height)
        .unwrap();
    let [left, top, right, _] = first_window.rect();
    assert_eq!((left + right) / 2, head_x as i32);
    assert_eq!(
        top,
        head_y as i32 - first_window.tree.scale().pixels(65) - height(first_window.rect()) - extra
    );
    let label_rect = label.rect.map(|v| v as f32);
    assert!(alpha(&mut listener).unwrap_or_default() <= 1);
    for _ in 0..10 {
        listener_clock.run(&mut listener);
    }
    listener.world_labels(view, |_| None);
    assert!((120..=135).contains(&alpha(&mut listener).unwrap()));
    let draw_list = draw(&mut listener);
    let images: Vec<_> = draw_list
        .quads
        .iter()
        .filter(|quad| quad.texture.asset_id() == Some(fixture::BALLOON_TEXTURE))
        .map(|quad| quad.colour >> 24)
        .collect();
    assert_eq!(images.len(), 3);
    assert!(images.iter().all(|alpha| (120..=135).contains(alpha)));
    let glyphs: Vec<_> = draw_list
        .quads
        .iter()
        .filter(|quad| {
            matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_))
                && quad.rect[0] >= label_rect[0]
                && quad.rect[1] >= label_rect[1]
                && quad.rect[2] <= label_rect[2]
                && quad.rect[3] <= label_rect[3]
        })
        .collect();
    assert!(!glyphs.is_empty(), "the balloon text emits glyph draw commands");
    assert!(
        glyphs
            .iter()
            .all(|quad| (120..=135).contains(&(quad.colour >> 24)))
    );
    for _ in 0..10 {
        listener_clock.run(&mut listener);
    }
    listener.world_labels(offscreen, |_| None);
    assert!(balloon(&listener).is_none());
    listener.world_labels(view, |_| None);
    assert_eq!(balloon(&listener), Some(first));
    assert_eq!(alpha(&mut listener), Some(255));
    for _ in 0..110 {
        listener_clock.run(&mut listener);
    }
    listener.world_labels(view, |_| None);
    assert!(
        (120..=135).contains(&alpha(&mut listener).unwrap()),
        "fade during the final second"
    );
    deliver(&mut listener, &mut listener_clock, 82);
    listener.world_labels(view, |_| None);
    let second = balloon(&listener).unwrap();
    assert_ne!(second, first);
    assert!(listener.ui.windows.window(first).is_none());
    let second_window = listener.ui.windows.window(second).unwrap();
    assert_eq!(
        second_window
            .tree
            .node(control(second_window, "txt_text"))
            .unwrap()
            .text
            .as_deref(),
        Some("See you, Remote Keeper")
    );
    assert!(
        second_window
            .tree
            .node(control(second_window, "img_emoticon"))
            .unwrap()
            .hidden
    );
    for _ in 0..140 {
        listener_clock.run(&mut listener);
    }
    listener.world_labels(view, |_| None);
    assert!(balloon(&listener).is_none(), "expires after seven seconds");
    deliver(&mut listener, &mut listener_clock, 84);
    listener.world_labels(view, |_| None);
    assert!(balloon(&listener).is_some());
    deliver(&mut listener, &mut listener_clock, 83);
    listener.world_labels(view, |_| None);
    assert!(balloon(&listener).is_none());
    assert!(requests(&listener_log).is_empty());

    // Present the owner's echo, then let its balloon end before selecting another helper row.
    for _ in 0..72 {
        clock.run(&mut owner);
        owner.world_labels(view, |_| None);
    }
    owner
        .settings_store()
        .commit("familiar.hide_balloons", toml::Value::Boolean(true))
        .unwrap();
    deliver(&mut owner, &mut clock, 81);
    assert_eq!(spoken(), [1]);
    assert!(
        owner.quest_popup_open(),
        "pet_or_popup uses its popup when balloons are hidden"
    );
    assert!(text(&owner, "quest_popup", "txt_talk").starts_with("See you, "));
    owner.close_quest_popup();
    owner
        .settings_store()
        .commit("familiar.hide_balloons", toml::Value::Boolean(false))
        .unwrap();
    deliver(&mut owner, &mut clock, 82);
    assert_eq!(spoken(), [1]);
    assert!(
        !owner.quest_popup_open(),
        "out-of-level pet rows have no popup fallback"
    );
    deliver(&mut owner, &mut clock, 83);
    assert_eq!(spoken(), [1]);

    use cs_engine::clock::FrameClock;
    use cs_platform::clock::ManualClock;
    use std::time::Duration;

    let idle_time = ManualClock::at(Duration::from_secs_f64(owner.front_time().now.ceil()));
    let mut idle_clock = FrameLoop::new(
        FrameClock::with_source(idle_time.clone(), Duration::from_millis(100), None),
        true,
    );
    idle_time.advance(Duration::from_secs(150));
    idle_clock.run(&mut owner);
    assert!(!owner.quest_popup_open(), "150 seconds is too early");
    owner.send_world(ClientMessage::Emote { action: 84 }).unwrap();
    idle_clock.run(&mut owner);
    for why in ["movement reset the timer", "the event restarted the timer"] {
        idle_time.advance(Duration::from_millis(299_950));
        idle_clock.run(&mut owner);
        assert!(!owner.quest_popup_open(), "{why}");
        idle_time.advance(Duration::from_millis(50));
        idle_clock.run(&mut owner);
        assert!(owner.quest_popup_open(), "{why}");
        assert_eq!(
            text(&owner, "quest_popup", "txt_talk"),
            "The familiar has been idle."
        );
        owner.close_quest_popup();
    }
}
