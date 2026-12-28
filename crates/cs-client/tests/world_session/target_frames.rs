//! Frames of the target bar (HUD-052A, Q-2433): one frame and one bar by what is selected, the bar taking HUD-056's
//! value and speed, the rank mark drawn in its frame, and nothing changed without `hud.target.frame`.

use cs_client::session::messages::{SocialTag, Standing};
use cs_formats::layout::LayoutNode;
use cs_formats::texture::{
    self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
};
use cs_profile::{MANIFEST_ID, MemorySource, ProfileSource};
use cs_ui::draw::UiDrawList;

use super::*;

const FRAMES: [&str; 7] = [
    "frame_0", "frame_1", "frame_2", "frame_3", "frame_4", "frame_5", "frame_6",
];
const BARS: [&str; 6] = [
    "pro_target",
    "player_bar",
    "frame_0/bar",
    "frame_1/bar",
    "frame_5/bar",
    "frame_6/bar",
];
const MARK: &str = "ui/marks/rank.ktx2";
const MONSTER: u32 = 31;
const LISTED: u32 = 32;
const NPC: u32 = 33;
const PLAYER: u32 = 34;
const RANKED: u32 = 35;
const KING: u32 = 36;
/// An unranked player of nation 1 (every other entity is of nation 2).
const NATION_ONE: u32 = 37;
const OBJECT: u32 = 51;
/// HUD-052A (Q-2518): the nation textures, 5 × 3 and 4 × 4.
const NATIONS: [(u8, &str, [u32; 2]); 2] = [
    (1, "ui/marks/nation-1.ktx2", [5, 3]),
    (2, "ui/marks/nation-2.ktx2", [4, 4]),
];
/// Monsters 0, NPCs 1, unranked players 2, kings 3, mark 9 4, objects 5, template 9 by the table 6.
const SETTING: &str = "frame = { frames = ['frame_0', 'frame_1', 'frame_2', 'frame_3', 'frame_4', 'frame_5', \
    'frame_6'], object = 5, npc = 1, monster = 0, unranked = 2, king = 3, players = [{ marks = [9], frame = 4 }], \
    mark = 'mark_pos', bars = [{ frames = [0], for = ['monster'], bar = 'frame_0/bar' }, { for = ['player'], \
    bar = 'player_bar' }, { frames = [1], bar = 'frame_1/bar' }, { frames = [5], bar = 'frame_5/bar' }, \
    { frames = [6], bar = 'frame_6/bar' }], cover = 'base_cover', cover_for = ['npc', 'player'] }";

/// A 6 × 4 mark texture.
fn mark_texture() -> Vec<u8> {
    texture_of([6, 4])
}

/// A white texture of `width` × `height`.
fn texture_of([width, height]: [u32; 2]) -> Vec<u8> {
    let pixels = vec![255; (width * height * 4) as usize];
    texture::write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Default::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&pixels],
        global_data: &[],
    })
    .unwrap()
}

/// The fixture HUD with seven frames in `target_bar` (each holding a `bar`, the fifth a `mark_pos`), a shared
/// `player_bar` and a `base_cover`; `setting` is the `[target]` table's frame setting (a `frame = …` line or nothing),
/// and `poll` is `hud.target.hp_poll`.
fn source_with(setting: &str, poll: f32) -> MemorySource {
    let hud = format!(
        "[target]\nhp_poll = {poll:?}\nobjects = [{{ kind = 1, name = 'hud.fixture.gate' }}]\n{setting}"
    );
    let mut source = cs_testdata::hud::source_with_strings(
        &hud,
        false,
        "\"hud.fixture.gate\" = \"Gate\"",
    )
    .unwrap()
    .with("strings/en/npc.toml", "'npc.fixture.creature' = 'Creature'")
    .with(
        MANIFEST_ID,
        "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'social']\n",
    )
    .with(
        "profile/social.toml",
        format!("[rankings]\nmark_textures = [{{ mark = 9, texture = '{MARK}' }}]\n"),
    )
    .with(MARK, mark_texture());
    for (_, asset, size) in NATIONS {
        source.insert(asset, texture_of(size));
    }
    let path = "ui/hud/target_bar.cslayout";
    let mut layout =
        cs_formats::layout::read(&source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let bar = layout.root.find_child("pro_target").unwrap().clone();
    let label = layout.root.find_child("text_level").unwrap().clone();
    let named = |node: &LayoutNode, id: &str| LayoutNode {
        id: id.into(),
        ..node.clone()
    };
    let mut added = vec![named(&bar, "player_bar"), named(&label, "base_cover")];
    for (index, id) in FRAMES.iter().enumerate() {
        let mut frame = named(&layout.root, id);
        frame.drag = None;
        frame.children = vec![named(&bar, "bar")];
        if index == 4 {
            frame.children.push(LayoutNode {
                rect: [602, 104, 640, 118],
                ..named(&label, "mark_pos")
            });
        }
        added.push(frame);
    }
    layout.root.children.extend(added);
    source.insert(path, cs_formats::layout::write(&layout).unwrap());
    source
}

fn tables(content: &mut FrontContent) {
    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    npc_templates(content);
    let engine = engine_tables().unwrap();
    let schema = engine.get("target_frames").unwrap();
    let mut rows = TableBuilder::new(schema);
    assert!(rows.push_row(RowInput::new(()).with("template", 9u32).with("frame", 6u32)));
    let compiled = rows.finish(&NoResolver).unwrap();
    content.tables.insert(
        "target_frames".into(),
        Table::from_bytes_expecting(compiled.bytes(), schema).unwrap(),
    );
}

fn spawn(id: u32, kind: EntityKind, template: u32, social: Option<u16>, title: Option<u16>) -> ServerMessage {
    let mut spawn = target_spawn(id, kind, 0.0, 2.0, 2, 0);
    if let ServerMessage::EntitySpawn {
        template: entity_template,
        name,
        social: entity_social,
        standing,
        ..
    } = &mut spawn
    {
        *entity_template = template;
        if kind == EntityKind::Player {
            *name = format!("Player {id}");
        }
        // A player's spawn carries a social tag; mark 0 is no rank mark.
        *entity_social = (kind == EntityKind::Player).then(|| SocialTag {
            clan: None,
            mark: social.unwrap_or(0),
            room: None,
        });
        *standing = title.map(|title| Standing { title, flags: 0 });
    }
    spawn
}

/// Every selection, each answered with hp 40 of 80 (50 %), then 8 of 80 at the next poll.
fn script() -> WorldScript {
    let mut script = WorldScript::new(OWN)
        .at(0, spawn(MONSTER, EntityKind::Monster, 7, None, None))
        .at(0, spawn(LISTED, EntityKind::Monster, 9, None, None))
        .at(0, spawn(NPC, EntityKind::Npc, 7, None, None))
        .at(0, spawn(PLAYER, EntityKind::Player, 7, None, None))
        .at(0, spawn(RANKED, EntityKind::Player, 7, Some(9), None))
        .at(0, spawn(KING, EntityKind::Player, 7, None, Some(1)))
        .at(0, {
            let mut spawn = spawn(NATION_ONE, EntityKind::Player, 7, None, None);
            if let ServerMessage::EntitySpawn { nation, .. } = &mut spawn {
                *nation = 1;
            }
            spawn
        });
    for id in [MONSTER, LISTED, NPC, PLAYER, RANKED, KING, NATION_ONE] {
        for hp in [40, 8] {
            script = script.on_send(
                ClientMessage::TargetHpRequest { target: id },
                [(
                    0,
                    ServerMessage::TargetHp {
                        id,
                        hp,
                        hp_max: 80,
                        change: 0,
                    },
                )],
            );
        }
    }
    script
        .on_send(
            ClientMessage::Emote { action: 5 },
            [(
                0,
                ServerMessage::EntitySocial {
                    id: PLAYER,
                    social: SocialTag {
                        clan: None,
                        mark: 9,
                        room: None,
                    },
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 6 },
            [(
                0,
                ServerMessage::EntityStanding {
                    id: PLAYER,
                    standing: Standing { title: 1, flags: 0 },
                },
            )],
        )
        // Q-2518: the ranked player loses the mark.
        .on_send(
            ClientMessage::Emote { action: 7 },
            [(
                0,
                ServerMessage::EntitySocial {
                    id: RANKED,
                    social: SocialTag {
                        clan: None,
                        mark: 0,
                        room: None,
                    },
                },
            )],
        )
}

/// The session over [`source_with`], its content loaded as the client loads it, reading each texture's size from the
/// source (LAY-022), so the rank mark is drawn at the texture's own size.
fn start(frames: bool, poll: f32) -> (FrontRuntime, FrameLoop) {
    start_with(if frames { SETTING } else { "" }, poll)
}

/// [`start`] with `setting` as the frame setting.
fn start_with(setting: &str, poll: f32) -> (FrontRuntime, FrameLoop) {
    let source = source_with(setting, poll);
    let shared = source.clone();
    let (mut front, clock, _) = movement_session_from(script(), &source, |content| {
        let mut loaded =
            FrontContent::load_shared(content.profile.clone(), std::sync::Arc::new(shared)).unwrap();
        tables(&mut loaded);
        *content = loaded;
    });
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    (front, clock)
}

fn select(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture, id: u32) {
    picks.bodies.clear();
    picks.object = None;
    if id == OBJECT {
        picks.object_at(OBJECT, 1.0);
    } else {
        picks.body(id, true, true);
    }
    click_target(front, clock, picks, MouseButton::Left, 700.0 + f64::from(id));
}

fn node<'a>(front: &'a FrontRuntime, path: &str) -> (&'a cs_ui::tree::UiTree, cs_ui::NodeId) {
    let tree = &target_bar(front).tree;
    (tree, tree.find(path.split('/')).unwrap())
}

fn shown(front: &FrontRuntime, path: &str) -> bool {
    let (tree, id) = node(front, path);
    tree.is_visible(id)
}

fn frames_shown(front: &FrontRuntime) -> Vec<&'static str> {
    FRAMES.into_iter().filter(|frame| shown(front, frame)).collect()
}

fn bars_shown(front: &FrontRuntime) -> Vec<&'static str> {
    BARS.into_iter().filter(|bar| shown(front, bar)).collect()
}

fn value(front: &FrontRuntime, path: &str) -> f64 {
    let (tree, id) = node(front, path);
    match &tree.node(id).unwrap().control {
        cs_ui::controls::ControlState::Progress(progress) => progress.value(),
        _ => unreachable!(),
    }
}

/// The mark quads drawn: their rects.
fn marks(front: &mut FrontRuntime) -> Vec<[f32; 4]> {
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    list.quads
        .iter()
        .filter(|quad| quad.texture.asset_id() == Some(MARK))
        .map(|quad| quad.rect)
        .collect()
}

/// HUD-052A (Q-2433): each kind of selection shows exactly one frame and one bar, the bar at the reply's 50 %; the
/// table names template 9's frame; the cover shows for NPCs and players; the rank mark is drawn at the top left of
/// the ranked player's frame's `mark_pos` at the texture's own size, and for no one else.
#[test]
fn hud_052a_q2433_each_selection_shows_one_frame_and_one_bar() {
    let (mut front, mut clock) = start(true, 60.0);
    let mut picks = PickFixture::default();
    for (id, frame, bar, cover) in [
        (MONSTER, "frame_0", "frame_0/bar", false),
        (LISTED, "frame_6", "frame_6/bar", false),
        (NPC, "frame_1", "frame_1/bar", true),
        (PLAYER, "frame_2", "player_bar", true),
        (RANKED, "frame_4", "player_bar", true),
        (KING, "frame_3", "player_bar", true),
        (OBJECT, "frame_5", "frame_5/bar", false),
    ] {
        select(&mut front, &mut clock, &mut picks, id);
        target_step(&mut front, &mut clock, &mut picks);
        assert!(target_bar(&front).visible(), "{id}");
        assert_eq!(frames_shown(&front), [frame], "{id}");
        assert_eq!(bars_shown(&front), [bar], "{id}");
        let expected = if id == OBJECT { 100.0 } else { 50.0 };
        assert_eq!(value(&front, bar), expected, "{id}");
        assert_eq!(shown(&front, "base_cover"), cover, "{id}");
        let drawn = marks(&mut front);
        if id == RANKED {
            let (tree, area) = node(&front, "frame_4/mark_pos");
            let [left, top, ..] = tree.node(area).unwrap().rect.map(|edge| edge as f32);
            let scale = tree.scale().factor() as f32;
            assert_eq!(drawn, [[left, top, left + 6.0 * scale, top + 4.0 * scale]]);
        } else {
            assert!(drawn.is_empty(), "{id}");
        }
    }
}

/// HUD-052A (Q-2433): the frame's bar takes HUD-056's value at once on the first reply and moves at `hud.target.rate`
/// after, frame by frame as `pro_target` does without frames.
#[test]
fn hud_052a_q2433_the_frame_bar_takes_the_value_and_speed_of_pro_target() {
    let mut runs = Vec::new();
    for (frames, bar) in [(true, "frame_0/bar"), (false, "pro_target")] {
        let (mut front, mut clock) = start(frames, 0.5);
        let mut picks = PickFixture::default();
        select(&mut front, &mut clock, &mut picks, MONSTER);
        let mut values = Vec::new();
        for _ in 0..150 {
            target_step(&mut front, &mut clock, &mut picks);
            values.push(value(&front, bar));
        }
        runs.push(values);
    }
    assert_eq!(runs[0][0], 50.0);
    assert_eq!(*runs[0].last().unwrap(), 10.0);
    assert!(
        runs[0].iter().any(|value| *value > 10.0 && *value < 50.0),
        "{:?}",
        runs[0]
    );
    assert_eq!(runs[0], runs[1]);
}

/// HUD-052A (Q-2433): while a player stays selected, a new rank mark changes the frame and draws the mark, and
/// kingship then changes it again; the bar keeps its value.
#[test]
fn hud_052a_q2433_a_rank_mark_or_kingship_change_while_selected_changes_the_frame() {
    let (mut front, mut clock) = start(true, 60.0);
    let mut picks = PickFixture::default();
    select(&mut front, &mut clock, &mut picks, PLAYER);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(frames_shown(&front), ["frame_2"]);
    assert!(marks(&mut front).is_empty());
    for (action, frame, marked) in [(5, "frame_4", true), (6, "frame_3", false)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_target(), Some(Selection::Entity(PLAYER)));
        assert_eq!(frames_shown(&front), [frame], "{action}");
        assert_eq!(bars_shown(&front), ["player_bar"], "{action}");
        assert_eq!(value(&front, "player_bar"), 50.0, "{action}");
        assert_eq!(marks(&mut front).len(), usize::from(marked), "{action}");
    }
}

/// HUD-052A (Q-2433): without `hud.target.frame` the authored frames, bars and cover are left as they are,
/// `pro_target` takes the value, and no mark is drawn.
#[test]
fn hud_052a_q2433_without_the_setting_nothing_changes() {
    let (mut front, mut clock) = start(false, 60.0);
    let mut picks = PickFixture::default();
    for id in [MONSTER, RANKED, OBJECT] {
        select(&mut front, &mut clock, &mut picks, id);
        target_step(&mut front, &mut clock, &mut picks);
        assert!(target_bar(&front).visible(), "{id}");
        assert_eq!(frames_shown(&front), FRAMES, "{id}");
        assert_eq!(bars_shown(&front), BARS, "{id}");
        assert!(shown(&front, "base_cover"), "{id}");
        let expected = if id == OBJECT { 100.0 } else { 50.0 };
        assert_eq!(value(&front, "pro_target"), expected, "{id}");
        assert!(marks(&mut front).is_empty(), "{id}");
    }
}

/// HUD-052A (Q-2518): [`SETTING`] with every kind but template 9's in `frame_4`, the frame with `mark_pos`, and with
/// `marks`, `nation_marks` naming [`NATIONS`].
fn emblem_setting(marks: bool) -> String {
    let nation_marks = NATIONS
        .iter()
        .map(|(nation, asset, _)| format!("{{ nation = {nation}, texture = '{asset}' }}"))
        .collect::<Vec<_>>()
        .join(", ");
    let marks = if marks {
        format!("nation_marks = [{nation_marks}], ")
    } else {
        String::new()
    };
    SETTING
        .replace(
            "object = 5, npc = 1, monster = 0, unranked = 2, king = 3",
            "object = 4, npc = 4, monster = 4, unranked = 4, king = 4",
        )
        .replace("mark = 'mark_pos', ", &format!("mark = 'mark_pos', {marks}"))
}

/// The rank mark and nation textures drawn: their assets and rects.
fn emblems(front: &mut FrontRuntime) -> Vec<(String, [f32; 4])> {
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    list.quads
        .iter()
        .filter_map(|quad| {
            let asset = quad.texture.asset_id()?;
            (asset == MARK || NATIONS.iter().any(|(_, nation, _)| *nation == asset))
                .then(|| (asset.to_owned(), quad.rect))
        })
        .collect()
}

/// `asset`, `size` texels, at the top left of `frame_4/mark_pos` at the UI scale.
fn at_mark(front: &FrontRuntime, asset: &str, [width, height]: [u32; 2]) -> (String, [f32; 4]) {
    let (tree, area) = node(front, "frame_4/mark_pos");
    let [left, top, ..] = tree.node(area).unwrap().rect.map(|edge| edge as f32);
    let scale = tree.scale().factor() as f32;
    (
        asset.to_owned(),
        [
            left,
            top,
            left + width as f32 * scale,
            top + height as f32 * scale,
        ],
    )
}

fn nation_texture(front: &FrontRuntime, nation: u8) -> (String, [f32; 4]) {
    let (_, asset, size) = NATIONS.into_iter().find(|row| row.0 == nation).unwrap();
    at_mark(front, asset, size)
}

/// HUD-052A (Q-2518): a player without a rank mark shows their nation's texture in the mark area at its own size, for
/// each nation; a king does too; a ranked player keeps the rank mark.
#[test]
fn hud_052a_q2518_unranked_players_and_kings_show_their_nation_texture() {
    let (mut front, mut clock) = start_with(&emblem_setting(true), 60.0);
    let mut picks = PickFixture::default();
    for (id, nation) in [
        (NATION_ONE, Some(1)),
        (PLAYER, Some(2)),
        (KING, Some(2)),
        (RANKED, None),
    ] {
        select(&mut front, &mut clock, &mut picks, id);
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(frames_shown(&front), ["frame_4"], "{id}");
        let expected = match nation {
            Some(nation) => nation_texture(&front, nation),
            None => at_mark(&front, MARK, [6, 4]),
        };
        assert_eq!(emblems(&mut front), [expected], "{id}");
    }
}

/// HUD-052A (Q-2518): monsters, NPCs and objects show no nation texture, though their frame has the mark area.
#[test]
fn hud_052a_q2518_monsters_npcs_and_objects_show_no_nation_texture() {
    let (mut front, mut clock) = start_with(&emblem_setting(true), 60.0);
    let mut picks = PickFixture::default();
    for (id, frame) in [
        (MONSTER, "frame_4"),
        (NPC, "frame_4"),
        (OBJECT, "frame_4"),
        (LISTED, "frame_6"),
    ] {
        select(&mut front, &mut clock, &mut picks, id);
        target_step(&mut front, &mut clock, &mut picks);
        assert!(target_bar(&front).visible(), "{id}");
        assert_eq!(frames_shown(&front), [frame], "{id}");
        assert!(emblems(&mut front).is_empty(), "{id}");
    }
}

/// HUD-052A (Q-2518): while a player stays selected, gaining a rank mark swaps the nation texture for the mark,
/// becoming king swaps it back whatever the mark, and a ranked player losing the mark shows the nation texture.
#[test]
fn hud_052a_q2518_a_mark_gained_or_lost_while_selected_swaps_the_textures() {
    let (mut front, mut clock) = start_with(&emblem_setting(true), 60.0);
    let mut picks = PickFixture::default();
    select(&mut front, &mut clock, &mut picks, PLAYER);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(emblems(&mut front), [nation_texture(&front, 2)]);
    for (action, mark) in [(5, true), (6, false)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_target(), Some(Selection::Entity(PLAYER)));
        let expected = if mark {
            at_mark(&front, MARK, [6, 4])
        } else {
            nation_texture(&front, 2)
        };
        assert_eq!(emblems(&mut front), [expected], "{action}");
    }
    select(&mut front, &mut clock, &mut picks, RANKED);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(emblems(&mut front), [at_mark(&front, MARK, [6, 4])]);
    front.send_world(ClientMessage::Emote { action: 7 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(front.world_target(), Some(Selection::Entity(RANKED)));
    assert_eq!(emblems(&mut front), [nation_texture(&front, 2)]);
}

/// HUD-052A (Q-2518): without `nation_marks` an unranked player and a king show nothing in the mark area; a ranked
/// player keeps the rank mark.
#[test]
fn hud_052a_q2518_an_empty_nation_list_draws_nothing() {
    let (mut front, mut clock) = start_with(&emblem_setting(false), 60.0);
    let mut picks = PickFixture::default();
    for id in [NATION_ONE, PLAYER, KING, RANKED] {
        select(&mut front, &mut clock, &mut picks, id);
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(frames_shown(&front), ["frame_4"], "{id}");
        let drawn = emblems(&mut front);
        if id == RANKED {
            assert_eq!(drawn, [at_mark(&front, MARK, [6, 4])]);
        } else {
            assert!(drawn.is_empty(), "{id}: {drawn:?}");
        }
    }
}
