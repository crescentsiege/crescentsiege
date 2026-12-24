use std::time::Duration;

use cs_audio::game::music::MusicRequest;
use cs_client::{
    front::{FrontCommand, FrontRuntime},
    session::npc::QuestUpdateReason,
};
use cs_engine::frame::FrameLoop;
use cs_formats::{layout::NodeKind, layout::registry};
use cs_platform::input::{InputEvent, KeyCode, MouseButton, WheelSource, WheelSteps};
use cs_profile::{MemorySource, ProfileSource};
use cs_render::texture::LoadState;
use cs_ui::{
    draw::{UiDrawList, UiTexture},
    input::CursorPosition,
    placement::UiScale,
};

use super::super::{movement_session_from, run_until};
use super::{
    helper::{pointer, tap},
    *,
};

const TOP: &str = r#"
[[root.children]]
kind='image'
id='img_background'
rect=[0,0,400,300]
texture='ui/layout.ktx2'
uv=[0,0,50,50]
[[root.children]]
kind='text'
id='str_story'
rect=[0,10,400,80]
font={role='ui',size=18}
"#;
const BOTTOM: &str = r#"
[[root.children]]
kind='text'
id='txt_skip'
rect=[0,280,400,300]
font={role='ui',size=12}
"#;

fn source(windows: &[(&str, &str)], boards: &str, strip: &str) -> MemorySource {
    let mut source = super::npc_source(windows).with(
        cs_profile::MANIFEST_ID,
        "name='scene-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','boards_ui','wkc']",
    )
        .with("fonts/fixture.ttf", include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice())
        .with("profile/ui/boards.toml", boards)
        .with("profile/wkc.toml", strip);
    let mut registry = String::from_utf8(
        source
            .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    if windows.iter().any(|(name, _)| *name == "end_screen") {
        registry = registry.replace("[end_screen]\n", "[end_screen]\nplace='centre'\n");
    }
    for (name, _) in windows {
        if name.starts_with("event_strip_") || *name == "event_content" {
            let section = format!("[{name}]\n");
            registry = registry.replace(
                &section,
                &format!("{section}styles=['never_focus','keep_on_hide_all']\n"),
            );
        }
    }
    source.insert(registry::ASSET_ID, registry);
    source
}

fn trigger(target: u32) -> ClientMessage {
    ClientMessage::Interact { target }
}

fn tick(front: &mut FrontRuntime, clock: &mut FrameLoop, frames: usize) {
    for _ in 0..frames {
        clock.run(front);
    }
}

fn render(front: &mut FrontRuntime) -> UiDrawList {
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    list
}

fn quest(status: QuestStatus, deleted: bool) -> ServerMessage {
    ServerMessage::QuestUpdate {
        record: QuestRecord {
            quest: 91,
            status,
            step: 0,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        },
        deleted,
        reason: QuestUpdateReason::Step,
    }
}

fn seen(front: &mut FrontRuntime) -> Vec<i64> {
    front
        .settings_store()
        .effective("state.tips_seen")
        .unwrap()
        .value
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_integer().unwrap())
        .collect()
}

fn coloured_tip(front: &mut FrontRuntime) -> Vec<cs_ui::draw::UiQuad> {
    render(front)
        .quads
        .into_iter()
        .filter(|quad| {
            matches!(quad.texture, UiTexture::GlyphAtlas(_))
                && quad.colour & 0x00ff_ffff == 0x00ff_ff00
                && (185.0..310.0).contains(&quad.rect[1])
        })
        .collect()
}

/// The first tip's glyph quads at full alpha for a boards profile: its fills and the black copies in the tips' rows.
fn tip_glyphs(boards: &str) -> (Vec<cs_ui::draw::UiQuad>, Vec<cs_ui::draw::UiQuad>) {
    let fixture = source(&[], boards, "");
    let xp = ServerMessage::SelfStats {
        hp: 10,
        hp_max: 10,
        mp: 10,
        mp_max: 10,
        stats: vec![],
        experience: 250,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
    };
    let script = WorldScript::new(OWN).on_send(trigger(42), [(0, xp)]);
    let install_tables = |content: &mut cs_client::front::roles::FrontContent| {
        add_quest_table(
            content,
            "tips",
            "[[row]]\nid=3\ntitle='fixture.item'\nlines=['fixture.goal']\nlevels=[5,5]\nexperience=[250,250]\n",
        );
    };
    let directory = tempfile::tempdir().unwrap();
    let (mut front, mut clock, _) = start_with_disk(script, &fixture, directory.path(), &[], install_tables);
    front.resize_ui([1024, 768], UiScale::resolve(None, 1.0));
    front.send_world(trigger(42)).unwrap();
    tick(&mut front, &mut clock, 11);
    let glyphs: Vec<_> = render(&mut front)
        .quads
        .into_iter()
        .filter(|quad| {
            matches!(quad.texture, UiTexture::GlyphAtlas(_)) && (185.0..280.0).contains(&quad.rect[1])
        })
        .collect();
    let fills = glyphs
        .iter()
        .filter(|quad| quad.colour == 0xffff_ff00)
        .cloned()
        .collect();
    let black = glyphs
        .into_iter()
        .filter(|quad| quad.colour == 0xff00_0000)
        .collect();
    (fills, black)
}

// BLC-033 (Q-2020): `blc.tips.effect` draws the tip's title and lines with a HUD-004 effect; `none` adds no copies.
#[test]
fn blc_033_q2020_tips_take_the_profile_s_text_effect() {
    let (plain, plain_black) = tip_glyphs("");
    assert!(!plain.is_empty());
    let (fills, black) = tip_glyphs("[blc.tips]\neffect = 'outline'\n");
    assert_eq!(fills.len(), plain.len());
    assert_eq!(black.len() - plain_black.len(), 8 * fills.len());
    // Each fill has its eight black copies at the eight 1-pixel neighbour offsets.
    for fill in &fills {
        let mut offsets: Vec<_> = black
            .iter()
            .filter(|copy| copy.uv == fill.uv)
            .map(|copy| [copy.rect[0] - fill.rect[0], copy.rect[1] - fill.rect[1]])
            .filter(|[x, y]| x.abs() <= 1.0 && y.abs() <= 1.0)
            .map(|[x, y]| (x as i32, y as i32))
            .collect();
        offsets.sort_unstable();
        offsets.dedup();
        assert_eq!(offsets.len(), 8, "{fill:?}");
        assert!(!offsets.contains(&(0, 0)));
    }
    let (_, none_black) = tip_glyphs("[blc.tips]\neffect = 'none'\n");
    assert_eq!(none_black.len(), plain_black.len());
}

// T-BLC-05. Only the experience change and matching QuestUpdate enqueue tips.
#[test]
fn t_blc_05_queue_fades_positions_and_character_restart() {
    let fixture = source(&[], "", "");
    let xp = ServerMessage::SelfStats {
        hp: 10,
        hp_max: 10,
        mp: 10,
        mp_max: 10,
        stats: vec![],
        experience: 250,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
    };
    let script = || {
        WorldScript::new(OWN)
            .on_send(trigger(42), [(0, xp.clone())])
            .on_send(trigger(43), [(0, quest(QuestStatus::Active, false))])
            .on_send(trigger(44), [(0, quest(QuestStatus::Done, false))])
            .on_send(trigger(45), [(0, quest(QuestStatus::Done, true))])
            .on_send(
                trigger(46),
                [(
                    0,
                    ServerMessage::LevelChange {
                        id: OWN,
                        level: 6,
                        own: Some(cs_client::session::messages::LevelExperience {
                            experience: 250,
                            experience_next: 300,
                        }),
                    },
                )],
            )
    };
    let install_tables = |content: &mut cs_client::front::roles::FrontContent| {
        let mut data = String::new();
        for (id, levels, title, lines, status) in [
            (1, [1, 2], "goal", "[]", ""),
            (2, [1, 4], "goal", "[]", ""),
            (3, [5, 5], "item", "['fixture.goal','fixture.kill']", ""),
            (4, [5, 7], "title", "[]", ""),
            (5, [5, 7], "bill", "[]", "done"),
            (6, [5, 7], "warp", "[]", "none"),
            (7, [6, 7], "goal", "[]", ""),
            (8, [6, 7], "goal", "[]", ""),
            (9, [7, 7], "goal", "[]", ""),
            (10, [7, 7], "goal", "[]", ""),
        ] {
            writeln!(data, "[[row]]\nid={id}\ntitle='fixture.{title}'\nlines={lines}\nlevels={levels:?}\nexperience=[250,250]").unwrap();
            if !status.is_empty() {
                writeln!(data, "quest={{quest=91,status='{status}'}}").unwrap();
            }
        }
        add_quest_table(content, "tips", &data);
    };

    let directory = tempfile::tempdir().unwrap();
    let (mut front, mut clock, recording) =
        start_with_disk(script(), &fixture, directory.path(), &[999], install_tables);
    front.resize_ui([1024, 768], UiScale::resolve(None, 1.0));
    assert_eq!(seen(&mut front), [999, 1, 2]);
    front.send_world(trigger(42)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(
        recording
            .messages()
            .iter()
            .any(|message| message.message == trigger(42))
    );
    let character = &front.world_player().unwrap().character;
    assert_eq!((character.summary.level, character.experience), (5, 250));
    assert_eq!(seen(&mut front), [999, 1, 2, 3, 4]);
    tick(&mut front, &mut clock, 5);
    let first = coloured_tip(&mut front);
    assert!(!first.is_empty());
    assert!(first.iter().all(|quad| quad.colour >> 24 == 128));
    assert!(first.iter().any(|quad| (200.0..240.0).contains(&quad.rect[1])));
    assert!(first.iter().any(|quad| (245.0..270.0).contains(&quad.rect[1])));
    assert!(first.iter().any(|quad| (270.0..295.0).contains(&quad.rect[1])));
    assert!(first.iter().all(|quad| (350.0..674.0).contains(&quad.rect[0])));
    tick(&mut front, &mut clock, 5);
    assert!(
        coloured_tip(&mut front)
            .iter()
            .all(|quad| quad.colour >> 24 == 255)
    );
    tick(&mut front, &mut clock, 80);
    assert!(
        coloured_tip(&mut front)
            .iter()
            .all(|quad| quad.colour >> 24 == 127 || quad.colour >> 24 == 128)
    );
    tick(&mut front, &mut clock, 20);
    let second = coloured_tip(&mut front);
    assert!(!second.is_empty());
    assert!(second.iter().all(|quad| quad.rect[1] < 245.0));

    front.send_world(trigger(43)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert_eq!(seen(&mut front), [999, 1, 2, 3, 4]);
    front.send_world(trigger(44)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(seen(&mut front).contains(&5));
    front.send_world(trigger(45)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(seen(&mut front).contains(&6));
    assert!(front.settings_store().quit_and_wait());

    let (mut restarted, mut clock, _) =
        start_with_disk(script(), &fixture, directory.path(), &[], install_tables);
    assert_eq!(seen(&mut restarted), [999, 1, 2, 3, 4, 5, 6]);
    restarted.send_world(trigger(42)).unwrap();
    restarted.send_world(trigger(44)).unwrap();
    tick(&mut restarted, &mut clock, 11);
    assert!(coloured_tip(&mut restarted).is_empty());
    restarted.send_world(trigger(46)).unwrap();
    tick(&mut restarted, &mut clock, 1);
    assert_eq!(seen(&mut restarted), [999, 1, 2, 3, 4, 5, 6, 7, 8]);
}

fn start_with_disk(
    script: WorldScript,
    source: &MemorySource,
    path: &std::path::Path,
    initial_seen: &[i64],
    tables: impl FnOnce(&mut cs_client::front::roles::FrontContent),
) -> (FrontRuntime, FrameLoop, super::super::Recording) {
    let characters = super::super::CHARACTERS.replace("level = 7", "level = 5");
    let config = cs_testdata::front::login::stub(&characters, "");
    let port = cs_client::front::stub::StubConfig::parse(config.as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(script);
    let (mut front, mut clock, recording) =
        super::super::prepare_movement_session(port, source, "0.05", tables);
    let mut store =
        cs_client::settings::store::SettingsStore::open(path, &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    if !initial_seen.is_empty() {
        store
            .commit(
                "state.tips_seen",
                toml::Value::Array(initial_seen.iter().copied().map(toml::Value::Integer).collect()),
            )
            .unwrap();
    }
    front.install_settings_store(store);
    super::super::enter_stub_world(&mut front, &mut clock);
    front.settings_store().wait_for_worker().unwrap();
    clock.run(&mut front);
    (front, clock, recording)
}

fn scene_rows(content: &mut cs_client::front::roles::FrontContent) {
    add_quest_table(
        content,
        "story_scenes",
        r#"
[[row]]
id=7
music=1
music_volume=0.65
music_fade=0.2
top_visible=25
backdrop='ui/backdrop.ktx2'
captions=[
    {text='fixture.title',start=0.5,end=2.5},
    {text='fixture.goal',start=1.5,end=3.0},
    {text='fixture.warp',start=3.5,end=5.0}]
[[row]]
id=8
"#,
    );
}

fn caption(front: &FrontRuntime) -> (String, u32) {
    let top = front.ui.windows.named_window("story_top").unwrap();
    let tree = &front.ui.windows.window(top).unwrap().tree;
    let node = tree.node(tree.find(["str_story"]).unwrap()).unwrap();
    assert!(matches!(node.kind, NodeKind::Text(_)));
    let colour = match &node.kind {
        NodeKind::Text(spec) => spec.colour,
        _ => 0,
    };
    (node.text.clone().unwrap_or_default(), colour)
}

fn visible_rect(front: &FrontRuntime, name: &str) -> [i32; 4] {
    let id = front.ui.windows.named_window(name).unwrap();
    let window = front.ui.windows.window(id).unwrap();
    assert!(window.visible());
    window.rect()
}

#[test]
fn t_blc_06_waits_for_backdrop_and_plays_captions_on_open() {
    let fixture = source(&[("story_top", TOP), ("story_bottom", BOTTOM)], "", "");
    let script = WorldScript::new(OWN)
        .on_send(
            trigger(1),
            [
                (0, ServerMessage::StoryScene { scene: 99 }),
                (0, ServerMessage::StoryScene { scene: 7 }),
                (1, ServerMessage::StoryScene { scene: 8 }),
            ],
        )
        .on_send(trigger(2), [(0, ServerMessage::StoryScene { scene: 7 })])
        .on_send(
            trigger(3),
            [(
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, scene_rows);
    front.resize_ui([1024, 768], UiScale::resolve(None, 1.0));
    front
        .settings_store()
        .commit("audio.music", toml::Value::Boolean(false))
        .unwrap();
    front
        .settings_store()
        .commit("audio.effects", toml::Value::Boolean(true))
        .unwrap();
    let hud = front.ui.windows.visible().map(|(id, _)| id).collect::<Vec<_>>();
    front.send_world(trigger(1)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_active());
    assert!(
        !front
            .state()
            .visible_windows
            .iter()
            .any(|name| name == "task_bar")
    );
    assert_eq!(front.unknown_story_scenes(), 1);
    assert!(!visible(&front, "story_top"));
    assert!(!front.mixer().settings().music);
    tick(&mut front, &mut clock, 39);
    let fade = render(&mut front).quads.pop().unwrap();
    assert_eq!(fade.rect, [0.0, 0.0, 1024.0, 768.0]);
    assert_eq!(fade.colour >> 24, 128);
    tick(&mut front, &mut clock, 51);
    assert!(front.pending_story_backdrop().is_some());
    assert!(!visible(&front, "story_top"));
    assert_eq!(render(&mut front).quads.pop().unwrap().colour, 0xff00_0000);

    front.story_backdrop_state(LoadState::Ready, [320, 200]);
    tick(&mut front, &mut clock, 1);
    assert_eq!(visible_rect(&front, "story_top"), [312, 468, 712, 768]);
    assert_eq!(visible_rect(&front, "story_bottom"), [312, -225, 712, 75]);
    assert_eq!(caption(&front).0, "");
    assert!(render(&mut front).quads.iter().any(
        |quad| quad.texture.asset_id() == Some("ui/backdrop.ktx2") && quad.uv == [0.0, 0.0, 320.0, 200.0]
    ));
    // The music starts with the opening, on the world's music player (BLC-042, AUD-053).
    assert_eq!(
        front.take_world_music(),
        [MusicRequest::Story {
            id: 1,
            volume: 0.65,
            fade: Duration::from_secs_f32(0.2),
        }]
    );
    assert!(front.mixer().settings().music);
    assert!(!front.mixer().settings().effects);
    tick(&mut front, &mut clock, 9);
    assert_eq!(caption(&front).0, "");
    tick(&mut front, &mut clock, 1);
    assert_eq!(caption(&front), ("Field work".into(), 0x00ff_ffff));
    tick(&mut front, &mut clock, 8);
    assert_eq!(caption(&front), ("Field work".into(), 0x80ff_ffff));
    tick(&mut front, &mut clock, 12);
    assert_eq!(caption(&front), ("Bring supplies".into(), 0x00ff_ffff));
    tick(&mut front, &mut clock, 20);
    let (text, colour) = caption(&front);
    assert_eq!(text, "Bring supplies");
    assert!(matches!(colour >> 24, 127 | 128));
    tick(&mut front, &mut clock, 10);
    assert_eq!(caption(&front).0, "");
    tick(&mut front, &mut clock, 10);
    assert_eq!(caption(&front).0, "Practice field");
    tick(&mut front, &mut clock, 30);
    assert_eq!(caption(&front).0, "");
    assert!(!front.mixer().settings().music);
    assert!(front.mixer().settings().effects);
    assert_eq!(
        front.take_world_music(),
        [MusicRequest::Stop {
            id: 1,
            fade: Duration::ZERO,
        }]
    );
    tap(&mut front, &mut clock, KeyCode::Escape);
    tick(&mut front, &mut clock, 14);
    assert!(visible(&front, "story_top"));
    tick(&mut front, &mut clock, 1);
    assert!(!front.scene_active());
    assert!(!visible(&front, "story_top"));
    assert!(hud.iter().all(|&id| {
        front
            .ui
            .windows
            .window(id)
            .is_some_and(|w| w.visible() && w.tree.root().is_none_or(|root| w.tree.is_visible(root)))
    }));
    let id = front.ui.windows.named_window("story_top").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    assert_eq!(
        tree.image_quad(tree.find(["img_background"]).unwrap(), !0)
            .unwrap()
            .texture
            .asset_id(),
        Some("ui/layout.ktx2")
    );

    front.send_world(trigger(2)).unwrap();
    tick(&mut front, &mut clock, 121);
    assert!(front.scene_open());
    assert!(
        render(&mut front)
            .quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some("ui/layout.ktx2"))
    );
    front.send_world(trigger(3)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(!front.scene_active());
}

#[test]
fn t_blc_08_captionless_and_t_nqs_18_quest_done_and_scripted_scene_are_client_local() {
    let fixture = source(
        &[("story_top", TOP), ("story_bottom", "")],
        "[blc.story]\nfade_out=0.0\nhold=0.0\nfade_in=0.0\n",
        "",
    );
    let configure = |content: &mut cs_client::front::roles::FrontContent| {
        scene_rows(content);
        add_quest_table(
            content,
            "tips",
            "[[row]]\nid=61\ntitle='fixture.title'\nlevels=[7,7]\nexperience=[0,999999]\nquest={quest=91,status='done'}",
        );
    };
    let script = WorldScript::new(OWN)
        .on_send(
            trigger(1),
            [
                (0, quest(QuestStatus::Ready, false)),
                (1, quest(QuestStatus::Done, false)),
                (2, quest(QuestStatus::Done, false)),
            ],
        )
        // The stub models the server output of story_scene { scene = 8, to = "self" }.
        .on_send(trigger(2), [(0, ServerMessage::StoryScene { scene: 8 })]);
    let (mut a, mut ca, _) = movement_session_from(script, &fixture, configure);
    let (mut b, mut cb, _) = movement_session_from(WorldScript::new(OWN), &fixture, configure);
    a.send_world(trigger(1)).unwrap();
    tick(&mut a, &mut ca, 11);
    assert_eq!(seen(&mut a), [61]);
    assert!(!coloured_tip(&mut a).is_empty());
    a.send_world(trigger(2)).unwrap();
    tick(&mut a, &mut ca, 1);
    tick(&mut b, &mut cb, 1);
    assert!(a.scene_open());
    assert!(!b.scene_active());
    assert!(coloured_tip(&mut a).is_empty());
    assert_eq!(caption(&a).0, "");
    assert!(a.mixer().settings().effects);
    tap(&mut a, &mut ca, KeyCode::Escape);
    run_until(&mut a, &mut ca, |front| !front.scene_active());
    assert!(!visible(&a, "story_bottom"));
    tick(&mut a, &mut ca, 120);
    assert!(coloured_tip(&mut a).is_empty());
}

const MIDDLE: &str = r#"
[[root.children]]
kind='text'
id='str_middle'
rect=[0,0,400,40]
font={role='ui',size=12}
"#;
const HIDDEN_SKIP: &str = r#"
[[root.children]]
kind='text'
id='txt_skip'
rect=[0,280,400,300]
font={role='ui',size=12}
hidden=true
"#;

fn shown_control(front: &FrontRuntime, window: &str, path: &str) -> bool {
    let id = front.ui.windows.named_window(window).unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    tree.find([path]).is_some_and(|node| tree.is_visible(node))
}

// BLC-041 and BLC-042: a backdrop that never loads holds the fade at black for `blc.story.hold`
// + 2 s, then the scene opens on the layout's image with `story_middle` hidden and `txt_skip`
// shown; a `StoryScene` while dead or while a zone loads is ignored (and not counted as unknown).
#[test]
fn t_blc_06_missing_backdrop_opens_late_and_dead_or_loading_ignores_scenes() {
    let fixture = source(
        &[
            ("story_top", TOP),
            ("story_middle", MIDDLE),
            ("story_bottom", HIDDEN_SKIP),
        ],
        "[blc.story]\nfade_out=0.5\nhold=0.5\nfade_in=0.0\n",
        "",
    );
    let zone = ServerMessage::ZoneChange {
        zone: 15,
        position: [0.0; 3],
        heading: 0.0,
    };
    let scene = ServerMessage::StoryScene { scene: 7 };
    let script = || {
        WorldScript::new(OWN)
            .on_send(trigger(1), [(0, scene.clone())])
            .on_send(
                trigger(2),
                [
                    (
                        0,
                        ServerMessage::Death {
                            id: OWN,
                            killer: None,
                        },
                    ),
                    (0, scene.clone()),
                ],
            )
            .on_send(trigger(3), [(0, zone.clone()), (0, scene.clone())])
    };
    let (mut front, mut clock, _) = movement_session_from(script(), &fixture, scene_rows);
    front.resize_ui([1024, 768], UiScale::resolve(None, 1.0));
    front.open_window("story_middle", false, false).unwrap();
    front.send_world(trigger(1)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_active());
    assert!(visible(&front, "story_middle"));
    // Fade out and hold end at 1 s; the backdrop may hold the black until 3 s.
    tick(&mut front, &mut clock, 56);
    assert!(!front.scene_open());
    assert_eq!(front.pending_story_backdrop(), Some("ui/backdrop.ktx2"));
    assert_eq!(render(&mut front).quads.pop().unwrap().colour, 0xff00_0000);
    tick(&mut front, &mut clock, 6);
    assert!(front.scene_open());
    let top = front.ui.windows.named_window("story_top").unwrap();
    let tree = &front.ui.windows.window(top).unwrap().tree;
    assert_eq!(
        tree.image_quad(tree.find(["img_background"]).unwrap(), !0)
            .unwrap()
            .texture
            .asset_id(),
        Some("ui/layout.ktx2")
    );
    assert!(!visible(&front, "story_middle"));
    assert!(shown_control(&front, "story_bottom", "txt_skip"));
    tap(&mut front, &mut clock, KeyCode::Escape);
    run_until(&mut front, &mut clock, |front| !front.scene_active());

    front.send_world(trigger(2)).unwrap();
    tick(&mut front, &mut clock, 2);
    assert!(front.world_controls().unwrap().mover.locks.dead);
    assert!(!front.scene_active());
    assert_eq!(front.unknown_story_scenes(), 0);

    let (mut front, mut clock, _) = movement_session_from(script(), &fixture, scene_rows);
    front.send_world(trigger(3)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.changing_world_zone());
    assert!(!front.scene_active());
    assert_eq!(front.unknown_story_scenes(), 0);
}

const END: &str = r#"
[[root.children]]
kind='image'
id='picture'
rect=[0,0,400,300]
texture='ui/layout.ktx2'
uv=[0,0,400,300]
[[root.children]]
kind='text'
id='txt_other'
rect=[0,0,200,20]
font={role='ui',size=12}
"#;

fn end_art(list: &UiDrawList) -> Option<&str> {
    list.quads.iter().find_map(|quad| quad.texture.asset_id())
}

#[test]
fn t_blc_04_end_screen_draws_once_after_save_and_holds_from_present() {
    let settings = r#"
[blc.end_screen]
sets=[{art='ui/a.ktx2',txt_other='ui/wrong.ktx2'},{art='ui/b.ktx2',unknown='ui/wrong.ktx2'}]
[blc.windows.end_screen.ids]
art='picture'
"#;
    let fixture = source(&[("end_screen", END)], settings, "");
    let directory = tempfile::tempdir().unwrap();
    let (mut front, mut clock, _) =
        start_with_disk(WorldScript::new(OWN), &fixture, directory.path(), &[77], |_| {});
    let mut tally = [0; 2];
    front.take_commands();
    front.quit();
    assert_eq!(
        front.take_commands(),
        [
            FrontCommand::SaveSettings,
            FrontCommand::ShowEndScreen,
            FrontCommand::Exit(0)
        ]
    );
    assert!(front.settings_store().quit_and_wait());
    let (mut disk, _, _) = start_with_disk(WorldScript::new(OWN), &fixture, directory.path(), &[], |_| {});
    assert_eq!(seen(&mut disk), [77]);
    for _ in 0..200 {
        front.close_window("end_screen");
        let mut end = front.begin_end_screen().unwrap();
        let mut draw = UiDrawList::default();
        let ready = end
            .draw(&mut front, &mut draw, |asset| {
                assert_ne!(asset, "ui/wrong.ktx2");
                if asset == "ui/layout.ktx2" {
                    LoadState::Ready
                } else {
                    LoadState::Loading
                }
            })
            .unwrap();
        assert!(!ready);
        assert_eq!(end_art(&draw), Some("ui/layout.ktx2"));
        let mut draw = UiDrawList::default();
        assert!(end.draw(&mut front, &mut draw, |_| LoadState::Ready).unwrap());
        let [_, _, right, bottom] = visible_rect(&front, "end_screen");
        assert_eq!(right * 2 - 400, front.ui.windows.viewport()[0] as i32);
        assert_eq!(bottom * 2 - 300, front.ui.windows.viewport()[1] as i32);
        match end_art(&draw).unwrap() {
            "ui/a.ktx2" => tally[0] += 1,
            "ui/b.ktx2" => tally[1] += 1,
            asset => panic!("unexpected quit image {asset}"),
        }
        assert!(!end.finished(Duration::from_secs(100)));
        end.presented(Duration::from_secs(2));
        end.presented(Duration::from_millis(2500));
        assert!(!end.finished(Duration::from_millis(2999)));
        assert!(end.finished(Duration::from_secs(3)));
        assert!(!end.draw(&mut front, &mut draw, |_| unreachable!()).unwrap());
    }
    // 200 fair draws: 70..=130 is about 4.2 standard deviations, so a fair choice fails about once in 40,000 runs
    // while a stuck or heavily biased choice still fails.
    assert!(
        tally.into_iter().all(|count| (70..=130).contains(&count)),
        "{tally:?}"
    );
    front.close_window("end_screen");
    let end = front.begin_end_screen().unwrap();
    let mut draw = UiDrawList::default();
    assert!(
        end.draw(&mut front, &mut draw, |asset| if asset == "ui/layout.ktx2" {
            LoadState::Ready
        } else {
            LoadState::Failed
        })
        .unwrap()
    );
    assert_eq!(end_art(&draw), Some("ui/layout.ktx2"));
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(visible(&front, "end_screen"));

    let plain = source(&[("end_screen", END)], "[blc.end_screen]\nhold=0.0", "");
    let (mut front, _, _) = movement_session_from(WorldScript::new(OWN), &plain, |_| {});
    let mut end = front.begin_end_screen().unwrap();
    let mut draw = UiDrawList::default();
    assert!(end.draw(&mut front, &mut draw, |_| LoadState::Ready).unwrap());
    assert_eq!(end_art(&draw), Some("ui/layout.ktx2"));
    end.presented(Duration::ZERO);
    assert!(end.finished(Duration::ZERO));
    let missing = source(&[], "", "");
    let (mut front, _, _) = movement_session_from(WorldScript::new(OWN), &missing, |_| {});
    front.take_commands();
    front.quit();
    assert_eq!(
        front.take_commands(),
        [FrontCommand::SaveSettings, FrontCommand::Exit(0)]
    );
    assert!(front.begin_end_screen().is_none());
}

const ITEM: &str = r#"
[[root.children]]
kind='button'
id='entry'
rect=[0,0,100,20]
[[root.children.children]]
kind='image'
role=0
id='normal'
rect=[0,0,100,20]
[[root.children.children.children]]
kind='text'
id='text_normal'
rect=[0,0,100,20]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_down'
rect=[0,0,100,20]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_on'
rect=[0,0,100,20]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_disable'
rect=[0,0,100,20]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_fold'
rect=[100,0,150,20]
[[root.children]]
kind='button'
id='btn_unfold'
rect=[100,0,150,20]
"#;
const PANEL: &str = r#"
[[root.children]]
kind='text'
id='text_content'
rect=[0,0,270,60]
font={role='ui',size=12}
[[root.children]]
kind='slider'
id='scroll'
rect=[270,0,295,60]
"#;

fn strip_item(key: &str, style: u8, order: u8, label: &str) -> StripItem {
    StripItem {
        key: key.into(),
        style,
        order,
        label: Text::Literal {
            text: label.to_owned(),
        },
        text: Text::Literal {
            text: "One|Two\nThree|Four|Five|Six|Seven|Eight|Nine|Ten".into(),
        },
        minutes: None,
    }
}

fn strip_rows(front: &FrontRuntime) -> Vec<(i32, String, bool, bool)> {
    let mut items: Vec<_> = front
        .ui
        .windows
        .visible()
        .filter_map(|(_, window)| {
            if !window.name().starts_with("event_strip_") {
                return None;
            }
            let tree = &window.tree;
            let label = tree
                .node(tree.find(["entry", "normal", "text_normal"]).unwrap())
                .unwrap()
                .text
                .clone()
                .unwrap();
            for id in ["text_down", "text_on", "text_disable"] {
                assert_eq!(
                    tree.node(tree.find(["entry", id]).unwrap())
                        .unwrap()
                        .text
                        .as_ref(),
                    Some(&label)
                );
            }
            let hidden = |role| tree.node(tree.find([role]).unwrap()).unwrap().hidden;
            let [_, y, right, _] = window.rect();
            assert_eq!(right, front.ui.windows.viewport()[0] as i32);
            Some((y, label, !hidden("btn_fold"), !hidden("btn_unfold")))
        })
        .collect();
    items.sort_by_key(|row| row.0);
    items
}

// T-WKC-06 for WKC-050 through WKC-052 and NQP-050.
#[test]
fn t_wkc_06_strip_order_panel_fold_join_and_quest_ownership() {
    let mut fixture = source(
        &[
            ("event_strip_notice", ITEM),
            ("event_strip_quest", ITEM),
            ("event_content", PANEL),
        ],
        "",
        r#"
[wkc.strip]
styles=['quest','notice','absent']
[wkc.windows.event_strip_quest.ids]
btn_item='entry'
[wkc.windows.event_strip_notice.ids]
btn_item='entry'
"#,
    );
    for name in ["event_strip_notice", "event_strip_quest", "event_content"] {
        let asset = format!("ui/m10/{name}.cslayout");
        let raw = String::from_utf8(fixture.read(&asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        let size = if name == "event_content" {
            "[0,0,300,70]"
        } else {
            "[0,0,150,20]"
        };
        fixture.insert(asset, raw.replace("[100,100,500,400]", size));
    }
    let entry = |label, order| strip_item(label, 1, order, label);
    let script = WorldScript::new(OWN)
        .on_send(
            trigger(1),
            [
                (0, quest(QuestStatus::Active, false)),
                (
                    0,
                    ServerMessage::StripItems {
                        op: StripOp::Set,
                        items: vec![
                            entry("Last", 8),
                            entry("First", 1),
                            entry("Second", 1),
                            strip_item("hidden", 2, 1, "Hidden"),
                        ],
                        keys: vec![],
                    },
                ),
            ],
        )
        .on_send(
            trigger(2),
            [(
                0,
                ServerMessage::StripItems {
                    op: StripOp::Remove,
                    keys: vec!["First".into()],
                    items: vec![],
                },
            )],
        )
        .on_send(
            trigger(5),
            [(
                0,
                ServerMessage::StripItems {
                    op: StripOp::Remove,
                    keys: vec!["Second".into()],
                    items: vec![],
                },
            )],
        )
        .on_send(
            trigger(3),
            [(
                0,
                ServerMessage::StripItems {
                    op: StripOp::Clear,
                    keys: vec![],
                    items: vec![],
                },
            )],
        )
        .on_send(trigger(4), [(0, quest(QuestStatus::Done, false))])
        .on_send(
            M10::EventJoin { war: 9, join: true },
            [(
                0,
                ServerMessage::EventJoinResult {
                    war: 9,
                    joined: true,
                    code: WkcCode::Ok,
                },
            )],
        )
        .on_send(
            M10::EventJoin { war: 9, join: false },
            [(
                0,
                ServerMessage::EventJoinResult {
                    war: 9,
                    joined: false,
                    code: WkcCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]\nid=91\ntitle='fixture.title'\nsummary='fixture.goal'\nnotice=true",
        );
    });
    let status = front.open_window("status", false, false).unwrap();
    assert_eq!(front.ui.windows.focused(), Some(status));
    front.send_world(trigger(1)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert_eq!(
        strip_rows(&front),
        vec![
            (0, "Field work".into(), true, false),
            (20, "First".into(), false, false),
            (40, "Second".into(), false, false),
            (60, "Last".into(), false, false),
        ]
    );
    assert_eq!(front.ui.windows.focused(), Some(status));
    let hidden: Vec<_> = front.ui.windows.visible().map(|(id, _)| id).collect();
    front.ui.windows.hide_all();
    assert!(strip_rows(&front).is_empty());
    for id in hidden {
        front.ui.windows.show_without_opening(id, true);
    }
    assert_eq!(strip_rows(&front).len(), 4);
    let right = f64::from(front.ui.windows.viewport()[0]);
    let click = |front: &mut FrontRuntime, clock: &mut FrameLoop, x, y| {
        pointer(front, clock, [right - x, y], MouseButton::Left);
    };
    click(&mut front, &mut clock, 100.0, 48.0);
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&60));
    assert!(text_control(&front, "event_content", "text_content").starts_with("One\nTwo\nThree"));
    // Over the panel only, clear of the rows' shared edges (UIS-011), so the next click's row isn't preceded by
    // a row that held the cursor last frame (UIS-020).
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: right - 100.0,
        y: 100.0,
    }));
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: WheelSource::Lines,
    }));
    tick(&mut front, &mut clock, 1);
    let panel = front.ui.windows.named_window("event_content").unwrap();
    let tree = &front.ui.windows.window(panel).unwrap().tree;
    let body = tree.node(tree.find(["text_content"]).unwrap()).unwrap();
    let cs_ui::controls::ControlState::Text(text) = &body.control else {
        unreachable!()
    };
    assert_eq!(text.first_line, 1);
    click(&mut front, &mut clock, 100.0, 8.0);
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&20));
    assert_eq!(
        text_control(&front, "event_content", "text_content"),
        "Bring supplies"
    );
    click(&mut front, &mut clock, 100.0, 8.0);
    assert!(!visible(&front, "event_content"));
    click(&mut front, &mut clock, 100.0, 8.0);
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 1.0, y: 400.0 }));
    tick(&mut front, &mut clock, 1);
    assert!(!visible(&front, "event_content"));
    click(&mut front, &mut clock, 100.0, 8.0);
    click(&mut front, &mut clock, 25.0, 8.0);
    assert!(!visible(&front, "event_content"));
    assert_eq!(
        strip_rows(&front),
        vec![
            (0, "Field work".into(), false, true),
            (20, "First".into(), false, false)
        ]
    );
    click(&mut front, &mut clock, 25.0, 8.0);
    assert_eq!(strip_rows(&front).len(), 4);

    click(&mut front, &mut clock, 100.0, 8.0);
    front.send_world(trigger(2)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(!visible(&front, "event_content"));
    // Q-1914: three items, two of them foldable, show the carrier's fold button (`fold_min` 2).
    let rows = strip_rows(&front);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].1, "Field work");
    assert!(rows[0].2 && !rows[0].3, "{rows:?}");
    assert!(rows[1..].iter().all(|row| !row.2 && !row.3), "{rows:?}");
    front.send_world(trigger(5)).unwrap();
    tick(&mut front, &mut clock, 1);
    let rows = strip_rows(&front);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|row| !row.2 && !row.3), "{rows:?}");
    front.send_world(trigger(3)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert_eq!(strip_rows(&front), vec![(0, "Field work".into(), false, false)]);
    front.send_world(trigger(4)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(strip_rows(&front).is_empty());
    assert!(front.request_event_join(9, true));
    tick(&mut front, &mut clock, 1);
    assert_eq!(front.event_join_result(9), Some((true, WkcCode::Ok)));
    assert!(front.request_event_join(9, false));
    tick(&mut front, &mut clock, 1);
    assert_eq!(front.event_join_result(9), Some((false, WkcCode::Ok)));
    assert_eq!(
        recording
            .requests()
            .iter()
            .filter(|request| matches!(request.request, WorldRequest::M10(M10::EventJoin { war: 9, .. })))
            .count(),
        2
    );
}

/// Q-2089: a panel whose `scroll` is a working vertical slider, over a background image that covers the panel.
const SCROLL_PANEL: &str = r#"
[[root.children]]
kind='image'
id='img_back'
rect=[0,0,300,70]
[[root.children]]
kind='text'
id='text_content'
rect=[0,0,270,60]
font={role='ui',size=12}
[[root.children]]
kind='slider'
vertical=true
id='scroll'
rect=[270,0,295,60]
[[root.children.children]]
kind='image'
id='thumb'
role=1
rect=[270,0,295,10]
"#;

/// Q-2089's strip: three notice items whose `btn_item` spans the whole item, with the fold buttons authored after it
/// over its right end (as a converted notice layout has them), and the panel above. The profile reverses copied
/// controls (UIS-028), which must not touch the strip's windows. The panel is shown under `Alpha` when `open`.
fn q2089_strip(open: bool) -> (FrontRuntime, FrameLoop, f64) {
    let item = ITEM.replacen("rect=[0,0,100,20]", "rect=[0,0,150,20]", 1);
    let mut fixture = source(
        &[("event_strip_notice", &item), ("event_content", SCROLL_PANEL)],
        "",
        r#"
[wkc.strip]
styles=['quest','notice']
[wkc.windows.event_strip_notice.ids]
btn_item='entry'
"#,
    );
    fixture.insert(
        cs_profile::MANIFEST_ID,
        "name='scene-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','boards_ui','wkc','ui']",
    );
    fixture.insert("profile/ui.toml", "copy_reverses_children = true");
    for (window, rect) in [
        ("event_strip_notice", "[0,0,150,20]"),
        ("event_content", "[0,0,300,70]"),
    ] {
        let asset = format!("ui/m10/{window}.cslayout");
        let raw = String::from_utf8(fixture.read(&asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        fixture.insert(asset, raw.replace("[100,100,500,400]", rect));
    }
    let item = |key: &str, order, body: &str| StripItem {
        text: Text::Literal { text: body.into() },
        ..strip_item(key, 1, order, key)
    };
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::StripItems {
            op: StripOp::Set,
            items: vec![
                item("Alpha", 1, "A1|A2|A3|A4|A5|A6|A7|A8|A9|A10"),
                item("Beta", 2, "Beta body"),
                item("Gamma", 3, "Gamma body"),
            ],
            keys: vec![],
        },
    );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |content| {
        assert_eq!(content.profile.bool("ui.copy_reverses_children"), Some(true));
    });
    tick(&mut front, &mut clock, 1);
    let right = f64::from(front.ui.windows.viewport()[0]);
    assert_eq!(
        strip_rows(&front),
        vec![
            (0, "Alpha".into(), true, false),
            (20, "Beta".into(), false, false),
            (40, "Gamma".into(), false, false),
        ]
    );
    if open {
        strip_press(&mut front, &mut clock, [right - 100.0, 8.0]);
        assert_eq!(visible_rect(&front, "event_content").get(1), Some(&20));
        assert!(text_control(&front, "event_content", "text_content").starts_with("A1\nA2"));
    }
    (front, clock, right)
}

/// A left click at `point`, after a frame that brings the cursor there.
fn strip_press(front: &mut FrontRuntime, clock: &mut FrameLoop, [x, y]: [f64; 2]) {
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
    clock.run(front);
    pointer(front, clock, [x, y], MouseButton::Left);
}

/// WKC-051: the shown panel is drawn above (and hit-tested before) every strip item.
fn assert_panel_in_front(front: &FrontRuntime) {
    let names: Vec<_> = front
        .ui
        .windows
        .visible()
        .map(|(_, window)| window.name().to_owned())
        .filter(|name| name == "event_content" || name.starts_with("event_strip_"))
        .collect();
    assert_eq!(
        names.first().map(String::as_str),
        Some("event_content"),
        "{names:?}"
    );
}

fn panel_first_line(front: &FrontRuntime) -> usize {
    let panel = front.ui.windows.named_window("event_content").unwrap();
    let tree = &front.ui.windows.window(panel).unwrap().tree;
    let body = tree.node(tree.find(["text_content"]).unwrap()).unwrap();
    let cs_ui::controls::ControlState::Text(text) = &body.control else {
        unreachable!()
    };
    text.first_line
}

// T-WKC-06 for UIS-028 and WKC-050 (Q-2089): strip items are built from their layout as authored even when the
// profile reverses copied controls, so the fold button authored after `btn_item` draws above it and a press where
// they overlap folds the strip rather than opening the panel.
#[test]
fn t_wkc_06_strip_items_keep_layout_child_order_when_copies_reverse() {
    let (mut front, mut clock, right) = q2089_strip(false);
    let items: Vec<_> = front
        .ui
        .windows
        .visible()
        .filter(|(_, window)| window.name().starts_with("event_strip_"))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(items.len(), 3);
    for id in items {
        let tree = &front.ui.windows.window(id).unwrap().tree;
        let children: Vec<_> = tree
            .node(tree.root().unwrap())
            .unwrap()
            .children()
            .iter()
            .map(|&child| tree.node(child).unwrap().control_id.clone())
            .collect();
        assert_eq!(children, ["entry", "btn_fold", "btn_unfold"]);
    }
    strip_press(&mut front, &mut clock, [right - 20.0, 8.0]);
    assert!(!visible(&front, "event_content"));
    assert_eq!(strip_rows(&front), vec![(0, "Alpha".into(), false, true)]);
}

// T-WKC-06 for WKC-051 (Q-2089): the open panel draws above the items, but a press over its text falls through to the
// item beneath, whose button takes it: the panel moves under that item and shows its text.
#[test]
fn t_wkc_06_press_over_open_panel_text_selects_item_beneath() {
    let (mut front, mut clock, right) = q2089_strip(true);
    assert_panel_in_front(&front);
    // Over the panel's text (y 20 to 80) and `Beta`'s button (y 20 to 40).
    strip_press(&mut front, &mut clock, [right - 100.0, 28.0]);
    assert!(visible(&front, "event_content"));
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&40));
    assert_eq!(text_control(&front, "event_content", "text_content"), "Beta body");
    assert_panel_in_front(&front);
    // Over the panel's background image right of its scroll (x right-5 to right) and `Gamma`'s button (y 40 to 60):
    // the panel moves again.
    strip_press(&mut front, &mut clock, [right - 2.0, 48.0]);
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&60));
    assert_eq!(
        text_control(&front, "event_content", "text_content"),
        "Gamma body"
    );
    assert_panel_in_front(&front);
}

// T-WKC-06 for WKC-051 (Q-2089): the panel's `scroll` still acts on the mouse; a press on it scrolls the text and does
// not reach the item beneath.
#[test]
fn t_wkc_06_press_on_open_panel_scroll_scrolls_without_reaching_item() {
    let (mut front, mut clock, right) = q2089_strip(true);
    assert_eq!(panel_first_line(&front), 0);
    // On the scroll track below the thumb (x right-30 to right-5, y 20 to 80), over `Gamma`'s button (y 40 to 60).
    strip_press(&mut front, &mut clock, [right - 15.0, 50.0]);
    assert!(visible(&front, "event_content"));
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&20));
    assert!(text_control(&front, "event_content", "text_content").starts_with("A1\nA2"));
    assert!(panel_first_line(&front) > 0);
    assert_panel_in_front(&front);
}

// T-WKC-06 for WKC-051 (Q-2089): with the panel open, a second click on the item's own button still closes it, also
// after a press through the panel moved it.
#[test]
fn t_wkc_06_second_click_on_own_item_closes_panel() {
    let (mut front, mut clock, right) = q2089_strip(true);
    strip_press(&mut front, &mut clock, [right - 100.0, 8.0]);
    assert!(!visible(&front, "event_content"));
    strip_press(&mut front, &mut clock, [right - 100.0, 8.0]);
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&20));
    strip_press(&mut front, &mut clock, [right - 100.0, 28.0]);
    assert_eq!(visible_rect(&front, "event_content").get(1), Some(&40));
    strip_press(&mut front, &mut clock, [right - 100.0, 28.0]);
    assert!(!visible(&front, "event_content"));
}

#[test]
fn t_wkc_06_countdown_rebuilds_on_click_while_clock_updates_open_panel() {
    let mut fixture = source(
        &[("event_strip_notice", ITEM), ("event_content", PANEL)],
        "",
        r#"
[wkc.strip]
styles=['notice']
clock_title='Realm practice'
clock='war_test.clock'
[wkc.windows.event_strip_notice.ids]
btn_item='entry'
"#,
    )
    .with(
        "strings/en/war_test.toml",
        r#"
"war_test.countdown"="Begins in {minutes:int} minutes"
"war_test.clock"="{hh}:{mm}:{ss} {ampm}"
"#,
    )
    .with(
        "strings/en/wkc.toml",
        "\"wkc.strip.am\"=\"morning\"\n\"wkc.strip.pm\"=\"afternoon\"",
    );
    for (window, rect) in [
        ("event_strip_notice", "[0,0,150,20]"),
        ("event_content", "[0,0,300,70]"),
    ] {
        let asset = format!("ui/m10/{window}.cslayout");
        let raw = String::from_utf8(fixture.read(&asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        fixture.insert(asset, raw.replace("[100,100,500,400]", rect));
    }
    let mut countdown = strip_item("count", 0, 0, "Practice");
    countdown.text = Text::Str {
        id: "war_test.countdown".parse().unwrap(),
        args: vec![],
    };
    countdown.minutes = Some(2);
    let clock_item = strip_item("clock", 0, 1, "Realm practice");
    let script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::StripItems {
                op: StripOp::Set,
                items: vec![countdown, clock_item],
                keys: vec![],
            },
        )
        .on_send(
            trigger(90),
            [(
                0,
                ServerMessage::ServerClock {
                    utc: 11 * 3600,
                    offset_minutes: 60,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |_| {});
    let right = f64::from(front.ui.windows.viewport()[0]);
    let click = |front: &mut FrontRuntime, clock: &mut FrameLoop, y| {
        front.queue_input(InputEvent::CursorMoved(CursorPosition { x: right - 100.0, y }));
        clock.run(front);
        pointer(front, clock, [right - 100.0, y], MouseButton::Left);
    };
    let body = |front: &FrontRuntime| text_control(front, "event_content", "text_content");
    click(&mut front, &mut clock, 8.0);
    assert_eq!(body(&front), "Begins in 2 minutes");
    tick(&mut front, &mut clock, 1_202);
    assert_eq!(body(&front), "Begins in 2 minutes");
    click(&mut front, &mut clock, 8.0);
    click(&mut front, &mut clock, 8.0);
    assert_eq!(body(&front), "Begins in 1 minutes");
    click(&mut front, &mut clock, 8.0);
    click(&mut front, &mut clock, 28.0);
    assert!(body(&front).starts_with("One\nTwo"));
    front.send_world(trigger(90)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert_eq!(body(&front), "12:00:00 morning");
    tick(&mut front, &mut clock, 22);
    assert_eq!(body(&front), "12:00:01 morning");
}

// WKC-053 and WKC-054 on stepped frame times (no long frame loops): a countdown item's `{minutes}` is
// max(0, minutes − whole minutes since arrival) and is rebuilt only when clicked; the clock item keeps its own body
// until `ServerClock` arrives, then shows UTC + offset + seconds since, in 12-hour form (hour 0 shows 00 and noon
// 12 with the `am` text) or, with `clock_12h = false`, 24-hour form with an empty `{ampm}`.
#[test]
fn t_wkc_053_054_countdown_and_clock_items_follow_stepped_client_time() {
    use cs_engine::{
        clock::FrameTime,
        frame::{FrameHost, FrameStep},
    };
    use cs_platform::input::ButtonState;

    fn frame(front: &mut FrontRuntime, now: f64) {
        let time = FrameTime {
            number: (now * 20.0) as u64,
            now,
            dt: 0.05,
            clamped: false,
            fixed: true,
        };
        for step in [
            FrameStep::Begin,
            FrameStep::Completions,
            FrameStep::Network,
            FrameStep::Ui,
            FrameStep::Screen,
            FrameStep::Audio,
            FrameStep::Send,
            FrameStep::End,
        ] {
            front.step(step, time);
        }
    }

    for twelve in [true, false] {
        let mut fixture = source(
            &[("event_strip_notice", ITEM), ("event_content", PANEL)],
            "",
            &format!(
                r#"
[wkc.strip]
styles=['notice']
clock_title='Realm practice'
clock='war_test.clock'
clock_12h={twelve}
[wkc.windows.event_strip_notice.ids]
btn_item='entry'
"#
            ),
        )
        .with(
            "strings/en/war_test.toml",
            r#"
"war_test.countdown"="Begins in {minutes:int} minutes"
"war_test.clock"="{hh:int:02}:{mm:int:02}:{ss} {ampm} ({hh:int})"
"#,
        )
        .with(
            "strings/en/wkc.toml",
            "\"wkc.strip.am\"=\"morning\"\n\"wkc.strip.pm\"=\"afternoon\"",
        );
        for (window, rect) in [
            ("event_strip_notice", "[0,0,150,20]"),
            ("event_content", "[0,0,300,70]"),
        ] {
            let asset = format!("ui/m10/{window}.cslayout");
            let raw = String::from_utf8(fixture.read(&asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
            fixture.insert(asset, raw.replace("[100,100,500,400]", rect));
        }
        let mut countdown = strip_item("count", 0, 0, "Practice");
        countdown.text = Text::Str {
            id: "war_test.countdown".parse().unwrap(),
            args: vec![],
        };
        countdown.minutes = Some(2);
        let clock_item = strip_item("clock", 0, 1, "Realm practice");
        let script = WorldScript::new(OWN)
            .on_send(
                trigger(91),
                [(
                    0,
                    ServerMessage::StripItems {
                        op: StripOp::Set,
                        items: vec![countdown, clock_item],
                        keys: vec![],
                    },
                )],
            )
            .on_send(
                trigger(90),
                [(
                    0,
                    ServerMessage::ServerClock {
                        utc: 11 * 3600,
                        offset_minutes: 60,
                    },
                )],
            );
        let (mut front, _, _) = movement_session_from(script, &fixture, |_| {});
        let right = f64::from(front.ui.windows.viewport()[0]);
        let click = |front: &mut FrontRuntime, now: f64, y: f64| {
            let position = CursorPosition { x: right - 100.0, y };
            front.queue_input(InputEvent::CursorMoved(position));
            frame(front, now);
            for (index, state) in [ButtonState::Pressed, ButtonState::Released]
                .into_iter()
                .enumerate()
            {
                front.queue_input(InputEvent::MouseButton {
                    button: MouseButton::Left,
                    state,
                    position,
                    synthetic: false,
                });
                frame(front, now + 0.05 * (index + 1) as f64);
            }
        };
        let body = |front: &FrontRuntime| text_control(front, "event_content", "text_content");

        front.send_world(trigger(91)).unwrap();
        frame(&mut front, 1_000.0);
        frame(&mut front, 1_000.05);
        click(&mut front, 1_000.1, 8.0);
        assert_eq!(body(&front), "Begins in 2 minutes");
        frame(&mut front, 1_059.0);
        click(&mut front, 1_059.1, 8.0);
        click(&mut front, 1_059.3, 8.0);
        assert_eq!(body(&front), "Begins in 2 minutes");
        frame(&mut front, 1_061.0);
        assert_eq!(body(&front), "Begins in 2 minutes");
        click(&mut front, 1_061.1, 8.0);
        click(&mut front, 1_061.3, 8.0);
        assert_eq!(body(&front), "Begins in 1 minutes");
        click(&mut front, 1_500.0, 8.0);
        click(&mut front, 1_500.2, 8.0);
        assert_eq!(body(&front), "Begins in 0 minutes");

        click(&mut front, 1_500.4, 8.0);
        click(&mut front, 1_500.6, 28.0);
        assert!(body(&front).starts_with("One\nTwo"));
        front.send_world(trigger(90)).unwrap();
        frame(&mut front, 2_000.0);
        frame(&mut front, 2_000.05);
        // The fields are numbers: `int:02` pads them, plain `int` does not, and untyped `{ss}` keeps two digits
        // (STR-010, Q-1570).
        let expected = if twelve {
            [
                (2_000.5, "12:00:00 morning (12)"),
                (2_001.5, "12:00:01 morning (12)"),
                (5_600.5, "01:00:00 afternoon (1)"),
                (45_200.5, "00:00:00 morning (0)"),
            ]
        } else {
            [
                (2_000.5, "12:00:00  (12)"),
                (2_001.5, "12:00:01  (12)"),
                (5_600.5, "13:00:00  (13)"),
                (45_200.5, "00:00:00  (0)"),
            ]
        };
        for (now, text) in expected {
            frame(&mut front, now);
            assert_eq!(body(&front), text, "{now}");
        }
    }
}

// The game's own story windows (`story_top`, `story_middle`, `story_bottom`), as shipped, with
// their textures replaced by the fixture's.
const GAME_STORY_TOP: &str = r#"format = 1
design_size = [1024, 768]

[root]
kind = "window"
id = "story_top"
rect = [0, 128, 1024, 768]

[[root.children]]
kind = "image"
id = "img_background"
rect = [0, 0, 1024, 640]
texture = "ui/layout.ktx2"
uv = [0, 105, 1024, 745]

[[root.children]]
kind = "window"
id = ""
rect = [12, 535, 1012, 620]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 13, 13]
texture = "ui/layout.ktx2"
uv = [410, 2, 423, 15]

[[root.children.children]]
kind = "image"
id = ""
rect = [13, 0, 987, 13]
texture = "ui/layout.ktx2"
uv = [423, 2, 571, 15]

[[root.children.children]]
kind = "image"
id = ""
rect = [987, 0, 1000, 13]
texture = "ui/layout.ktx2"
uv = [571, 2, 584, 15]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 13, 13, 72]
texture = "ui/layout.ktx2"
uv = [410, 15, 423, 119]

[[root.children.children]]
kind = "image"
id = ""
rect = [13, 13, 987, 72]
texture = "ui/layout.ktx2"
uv = [423, 15, 571, 119]

[[root.children.children]]
kind = "image"
id = ""
rect = [987, 13, 1000, 72]
texture = "ui/layout.ktx2"
uv = [571, 15, 584, 119]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 72, 13, 85]
texture = "ui/layout.ktx2"
uv = [410, 119, 423, 132]

[[root.children.children]]
kind = "image"
id = ""
rect = [13, 72, 987, 85]
texture = "ui/layout.ktx2"
uv = [423, 119, 571, 132]

[[root.children.children]]
kind = "image"
id = ""
rect = [987, 72, 1000, 85]
texture = "ui/layout.ktx2"
uv = [571, 119, 584, 132]

[[root.children]]
kind = "text"
id = "str_story"
rect = [32, 548, 992, 606]
font = { role = "title", size = 19 }
text = { literal = "" }
colour = 4294966254
align = "centre"
valign = "middle"
single_line = true
"#;
const GAME_STORY_MIDDLE: &str = r#"format = 1
design_size = [1024, 768]

[root]
kind = "window"
id = "story_middle"
rect = [0, 240, 1024, 528]

[[root.children]]
kind = "image"
id = "img_left"
rect = [0, 0, 512, 288]
role = 0
texture = "ui/layout.ktx2"
uv = [410, 2, 584, 132]

[[root.children]]
kind = "image"
id = "img_right"
rect = [512, 0, 1024, 288]
role = 0
texture = "ui/layout.ktx2"
uv = [410, 2, 584, 132]

[[root.children]]
kind = "text"
id = "str_intro"
rect = [24, 190, 1000, 254]
font = { role = "ui", size = 12 }
text = { literal = "" }
colour = 4294966254
align = "left"
valign = "middle"
single_line = true
"#;
const GAME_STORY_BOTTOM: &str = r#"format = 1
design_size = [1024, 768]

[root]
kind = "window"
id = "story_bottom"
rect = [0, 0, 1024, 128]

[[root.children]]
kind = "image"
id = "img_background"
rect = [0, 0, 1024, 128]
role = 0
texture = "ui/layout.ktx2"
uv = [410, 2, 584, 132]

[[root.children]]
kind = "button"
id = "btn_0"
rect = [88, 40, 460, 86]
mode = "push"

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 0
texture = "ui/layout.ktx2"
uv = [90, 288, 228, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 1
texture = "ui/layout.ktx2"
uv = [232, 288, 370, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 2
texture = "ui/layout.ktx2"
uv = [374, 288, 512, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 3
texture = "ui/layout.ktx2"
uv = [516, 288, 654, 324]

[[root.children]]
kind = "button"
id = "btn_1"
rect = [528, 40, 900, 86]
mode = "push"

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 0
texture = "ui/layout.ktx2"
uv = [90, 288, 228, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 1
texture = "ui/layout.ktx2"
uv = [232, 288, 370, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 2
texture = "ui/layout.ktx2"
uv = [374, 288, 512, 324]

[[root.children.children]]
kind = "image"
id = ""
rect = [0, 0, 372, 46]
role = 3
texture = "ui/layout.ktx2"
uv = [516, 288, 654, 324]

[[root.children]]
kind = "image"
id = "img_0"
rect = [90, 89, 458, 93]
role = 0
texture = "ui/layout.ktx2"
uv = [110, 462, 262, 469]

[[root.children]]
kind = "image"
id = "img_1"
rect = [530, 89, 898, 93]
role = 0
texture = "ui/layout.ktx2"
uv = [110, 462, 262, 469]

[[root.children]]
kind = "text"
id = "txt_skip"
rect = [824, 2, 1000, 30]
font = { role = "ui", size = 12 }
text = { literal = "Esc  ·  Return" }
colour = 4294966254
align = "right"
valign = "middle"
single_line = true
"#;
const HAND_IN_VIEWER: &str = r#"
[[root.children]]
kind='text'
id='txt_note'
rect=[10,30,310,55]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_bottom'
rect=[10,120,200,155]
[[root.children.children]]
kind='button'
id='btn_menu_0'
rect=[0,0,150,25]
"#;
const HAND_IN_REWARD: &str = r#"
[[root.children]]
kind='window'
id='group_0'
rect=[10,27,310,75]
[[root.children.children]]
kind='text'
id='txt_first_0'
rect=[0,0,300,20]
font={role='ui',size=12}
"#;

/// The scene fixture with the game's story windows placed as its registry places them (`file`),
/// the quest windows of a hand-in, and the scene's captions; `boards` is `profile/ui/boards.toml`.
fn hand_in_source(boards: &str) -> MemorySource {
    let mut source = source(
        &[
            ("quest_viewer", HAND_IN_VIEWER),
            ("quest_reward", HAND_IN_REWARD),
            ("quest_complete", super::progress_layout()),
        ],
        boards,
        "",
    );
    let mut registry = String::from_utf8(
        source
            .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap()
    .replace(
        "[quest_complete]\n",
        "[quest_complete]\nstyles=['never_focus','keep_on_hide_all']\nplace='centre'\n",
    )
    .replace(
        "[quest_reward]\n",
        "[quest_reward]\nplace={anchor={edge='top-left',offset=[12,140]}}\n",
    );
    for (name, layout) in [
        ("story_top", GAME_STORY_TOP),
        ("story_middle", GAME_STORY_MIDDLE),
        ("story_bottom", GAME_STORY_BOTTOM),
    ] {
        let asset = format!("ui/layouts/{name}.cslayout");
        writeln!(registry, "[{name}]\nlayout = {asset:?}\nplace = 'file'").unwrap();
        source.insert(asset, layout);
    }
    source.insert(registry::ASSET_ID, registry);
    let strings = cs_formats::strings::parse_source(
        "en",
        "vale",
        br#"
"vale.lake" = "The first note drifts over Glasswater."
"vale.ridge" = "The second comes back from Split Crown. Bellrest wakes."
"vale.q10.title" = "First light"
"vale.q10.ready" = "Bring the clapper back to Lio."
"#,
    )
    .unwrap();
    source.with(
        "strings/en/vale.csstr",
        cs_formats::strings::write(&strings).unwrap(),
    )
}

/// The game's scene row as shipped, plus `extra` (a `close_after`).
fn hand_in_tables(extra: &str) -> impl FnOnce(&mut cs_client::front::roles::FrontContent) + '_ {
    move |content| hand_in_content(content, extra)
}

fn hand_in_content(content: &mut cs_client::front::roles::FrontContent, extra: &str) {
    add_quest_table(
        content,
        "story_scenes",
        &format!(
            r#"
[[row]]
id = 21
music = 2420
music_volume = 0.72
music_fade = 1.6
captions = [{{ text = "vale.lake", start = 0.8, end = 4.3 }}, {{ text = "vale.ridge", start = 4.8, end = 11.2 }}]
top_visible = 12
{extra}
"#
        ),
    );
    add_quest_table(
        content,
        "sound",
        "[[row]]\nid=2420\nasset='music/fixture.opus'\nkind='music'\nmax_instances=0",
    );
    add_quest_table(content, "quests", "[[row]]\nid=10\ntitle='vale.q10.title'");
    add_quest_table(
        content,
        "quest_steps",
        "[[row]]\nquest=10\nstep=1\nvariant=0\ntext_ready='vale.q10.ready'\n\
         rewards=[{kind='experience',count=100},{kind='money',count=16}]",
    );
}

const HAND_IN_TOKEN: u32 = 31;

/// The final hand-in as the server plays it (`bls_020_a_hand_in_complete_event_scene_comes_after_the_reward_and_before_the_result`
/// in the server's unit tests): talking to the NPC opens its one quest's ready viewer; the complete choice's
/// `NpcAnswer` is answered by the completion's inventory, level, stats, skill points, `QuestUpdate { complete }`,
/// `QuestReward`, the `complete_event`'s `StoryScene`, then `QuestResult` without a seq.
fn hand_in_script() -> WorldScript {
    use cs_client::session::messages::{InventoryReason, LevelExperience, SkillPointsReason};
    let record = |status, completions| QuestRecord {
        quest: 10,
        status,
        step: 1,
        variant: 0,
        counters: vec![1],
        completions,
        completed_at: None,
    };
    WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::QuestList {
                part: 0,
                parts: 1,
                records: vec![record(QuestStatus::Ready, 0)],
            },
        )
        .on_send(
            trigger(12),
            [(
                0,
                ServerMessage::NpcDialog {
                    npc: Some(12),
                    token: HAND_IN_TOKEN,
                    style: DialogStyle::Viewer,
                    window: None,
                    title: None,
                    text: super::id("vale.q10.ready"),
                    args: vec![],
                    portrait: 0,
                    choices: vec![DialogChoice {
                        label: super::id("quests.complete"),
                        args: vec![],
                    }],
                    quest: Some(DialogQuest {
                        quest: 10,
                        step: 1,
                        variant: 0,
                    }),
                    close_after: None,
                    sound: None,
                    fallback_title: None,
                    pages: vec![],
                },
            )],
        )
        .on_send(
            M10::NpcAnswer {
                token: HAND_IN_TOKEN,
                choice: 0,
                pick: None,
            },
            [
                (
                    0,
                    ServerMessage::InventoryUpdate {
                        reason: InventoryReason::Quest,
                        money: Some(16),
                        changes: vec![],
                        weight: None,
                        areas: None,
                        notice: None,
                    },
                ),
                (
                    0,
                    ServerMessage::LevelChange {
                        id: OWN,
                        level: 7,
                        own: Some(LevelExperience {
                            experience: 100,
                            experience_next: 1000,
                        }),
                    },
                ),
                (
                    0,
                    ServerMessage::SelfStats {
                        hp: 10,
                        hp_max: 10,
                        mp: 10,
                        mp_max: 10,
                        stats: vec![],
                        experience: 100,
                        hp_source: None,
                        attack_interval: None,
                        attack_reach: None,
                        attack_centre_limit: None,
                    },
                ),
                (
                    0,
                    ServerMessage::SkillPoints {
                        reason: SkillPointsReason::Level,
                        free: 0,
                        pages: vec![],
                    },
                ),
                (
                    0,
                    ServerMessage::QuestUpdate {
                        record: record(QuestStatus::Done, 1),
                        deleted: false,
                        reason: QuestUpdateReason::Complete,
                    },
                ),
                (
                    0,
                    ServerMessage::QuestReward {
                        quest: 10,
                        rewards: vec![
                            QuestRewardEntry {
                                kind: QuestRewardKind::Experience,
                                item: 0,
                                count: 100,
                            },
                            QuestRewardEntry {
                                kind: QuestRewardKind::Money,
                                item: 0,
                                count: 16,
                            },
                        ],
                    },
                ),
                (0, ServerMessage::StoryScene { scene: 21 }),
                (
                    0,
                    ServerMessage::QuestResult {
                        seq: None,
                        quest: 10,
                        code: QuestCode::Ok,
                        detail: None,
                    },
                ),
            ],
        )
}

/// Shown on screen: the window is open and its root is not hidden by a scene.
fn on_screen(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .named_window(name)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| {
            window.visible() && window.tree.root().is_none_or(|root| window.tree.is_visible(root))
        })
}

fn control_rect(front: &FrontRuntime, window: &str, control: &str) -> [i32; 4] {
    let id = front.ui.windows.named_window(window).unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    tree.node(tree.find([control]).unwrap()).unwrap().rect
}

fn focused_name(front: &FrontRuntime) -> Option<String> {
    let id = front.ui.windows.focused()?;
    Some(front.ui.windows.window(id)?.name().to_owned())
}

/// Plays the hand-in at `viewport` (UI scale 1) until the scene opens, with `boards` and the row's `extra`.
fn hand_in_scene(
    viewport: [u32; 2],
    boards: &str,
    extra: &str,
) -> (FrontRuntime, FrameLoop, super::super::Recording) {
    let (mut front, mut clock, recording) = hand_in_fade(viewport, boards, extra, hand_in_script());
    run_until(&mut front, &mut clock, FrontRuntime::scene_open);
    (front, clock, recording)
}

/// Plays the hand-in as `hand_in_scene` does with `script`, up to the frame its scene arrives (the
/// opening fade starts).
fn hand_in_fade(
    viewport: [u32; 2],
    boards: &str,
    extra: &str,
    script: WorldScript,
) -> (FrontRuntime, FrameLoop, super::super::Recording) {
    let (mut front, mut clock, recording) =
        movement_session_from(script, &hand_in_source(boards), hand_in_tables(extra));
    front.resize_ui(viewport, UiScale::resolve(None, 1.0));
    tick(&mut front, &mut clock, 1);
    front.send_world(trigger(12)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(on_screen(&front, "quest_viewer"));
    super::ui_click(&mut front, &mut clock, "quest_viewer", "group_bottom/btn_menu_0");
    assert!(recording.requests().iter().any(|entry| {
        entry.request
            == M10::NpcAnswer {
                token: HAND_IN_TOKEN,
                choice: 0,
                pick: None,
            }
            .into()
    }));
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_active());
    (front, clock, recording)
}

fn on_screen_windows(front: &FrontRuntime) -> Vec<String> {
    let mut names: Vec<String> = front
        .ui
        .windows
        .visible()
        .filter(|(_, window)| window.tree.root().is_none_or(|root| window.tree.is_visible(root)))
        .map(|(_, window)| window.name().to_owned())
        .collect();
    names.sort();
    names
}

// The final hand-in of the game's own content (BLC-041 to BLC-043, NQP-051) with its story windows
// and scene row as shipped, without `blc.story.fill` or `close_after`: `story_top` (1024 × 640)
// sits at the bottom edge and `story_bottom` shows 12 % (15 px) of its 128 px at the top, so its hint
// at y 2 – 30 is above the screen; the windows stay after the last caption (11.2 s); Return and
// clicks on `story_bottom` or the world do nothing and send nothing; Escape ends the scene with the
// close fade, and the HUD and the reward window (hidden by the scene) return.
#[test]
fn q1955_without_fill_the_final_hand_in_scene_keeps_its_edge_placement_until_escape() {
    for (viewport, top, bottom, skip) in [
        (
            [1024, 768],
            [0, 128, 1024, 768],
            [0, -113, 1024, 15],
            [824, -111, 1000, -83],
        ),
        (
            [1920, 1080],
            [448, 440, 1472, 1080],
            [448, -113, 1472, 15],
            [1272, -111, 1448, -83],
        ),
    ] {
        let (mut front, mut clock, recording) = hand_in_scene(viewport, "", "");
        assert_eq!(window_rect(&front, "story_top"), top, "{viewport:?}");
        assert_eq!(window_rect(&front, "story_bottom"), bottom, "{viewport:?}");
        assert_eq!(control_rect(&front, "story_top", "img_background"), top);
        assert!(shown_control(&front, "story_bottom", "txt_skip"));
        assert_eq!(
            control_rect(&front, "story_bottom", "txt_skip"),
            skip,
            "{viewport:?}"
        );
        assert_eq!(on_screen_windows(&front), ["story_bottom", "story_top"]);
        assert!(visible(&front, "quest_reward") && !on_screen(&front, "quest_reward"));
        assert!(!visible(&front, "quest_viewer"));
        assert_eq!(focused_name(&front).as_deref(), Some("story_bottom"));
        assert!(!front.quest_popup_open() && front.ui.messages.focused().is_none());
        assert_eq!(
            front.take_world_music(),
            [MusicRequest::Story {
                id: 2420,
                volume: 0.72,
                fade: Duration::from_secs_f32(1.6),
            }]
        );
        // A second after the last caption's end the windows still show, captionless.
        tick(&mut front, &mut clock, 244);
        assert!(front.scene_open());
        assert_eq!(caption(&front).0, "");
        assert_eq!(on_screen_windows(&front), ["story_bottom", "story_top"]);
        let sent = recording.requests().len();
        let [width, _] = viewport.map(f64::from);
        tap(&mut front, &mut clock, KeyCode::Enter);
        pointer(&mut front, &mut clock, [width / 2.0, 7.0], MouseButton::Left);
        pointer(&mut front, &mut clock, [width / 2.0, 70.0], MouseButton::Left);
        tick(&mut front, &mut clock, 20);
        assert!(front.scene_open(), "{viewport:?}");
        assert_eq!(recording.requests().len(), sent);
        tap(&mut front, &mut clock, KeyCode::Escape);
        assert_eq!(frames_until_scene_ends(&mut front, &mut clock, 40), 15);
        assert_eq!(
            on_screen_windows(&front),
            [
                "chat",
                "hotkeys",
                "hp_bar",
                "info_box",
                "quest_reward",
                "task_bar"
            ]
        );
    }
}

fn closing_rows(content: &mut cs_client::front::roles::FrontContent) {
    add_quest_table(
        content,
        "story_scenes",
        r#"
[[row]]
id=9
music=1
close_after=1.5
captions=[{text='fixture.title',start=0.5,end=2.0}]
[[row]]
id=10
close_after=0.5
[[row]]
id=11
music=1
captions=[{text='fixture.title',start=0.5,end=2.0}]
"#,
    );
}

/// Frames (of 0.05 s) from now until the scene is no longer active, at most `limit`.
fn frames_until_scene_ends(front: &mut FrontRuntime, clock: &mut FrameLoop, limit: usize) -> usize {
    for frame in 0..limit {
        if !front.scene_active() {
            return frame;
        }
        clock.run(front);
    }
    assert!(
        !front.scene_active(),
        "the scene is still active after {limit} frames"
    );
    limit
}

// BLC-042, BLC-043 (Q-1955): a row's `close_after` ends the scene that many seconds after its last
// caption's end (an empty caption list: after opening) as Escape's skip does: the music stops and
// effects return at the caption end, then the windows fade out over `close_fade` and the HUD returns.
// Escape still skips during the wait; a null `close_after` keeps the windows until skipped.
#[test]
fn q1955_close_after_ends_the_scene_as_a_skip_and_null_keeps_it() {
    let fixture = source(
        &[("story_top", TOP), ("story_bottom", BOTTOM)],
        "[blc.story]\nfade_out=0.0\nhold=0.0\nfade_in=0.0\n",
        "",
    );
    let scene = |id| ServerMessage::StoryScene { scene: id };
    let script = WorldScript::new(OWN)
        .on_send(trigger(1), [(0, scene(9))])
        .on_send(trigger(2), [(0, scene(9))])
        .on_send(trigger(3), [(0, scene(10))])
        .on_send(trigger(4), [(0, scene(11))]);
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, closing_rows);
    front.resize_ui([1024, 768], UiScale::resolve(None, 1.0));
    front
        .settings_store()
        .commit("audio.effects", toml::Value::Boolean(true))
        .unwrap();
    let hud = front.ui.windows.visible().map(|(id, _)| id).collect::<Vec<_>>();
    let hud_back = |front: &FrontRuntime| {
        hud.iter().all(|&id| {
            front
                .ui
                .windows
                .window(id)
                .is_some_and(|w| w.visible() && w.tree.root().is_none_or(|root| w.tree.is_visible(root)))
        })
    };

    // Opened on the frame it arrives (no fades); the caption ends at 2.0 s (frame 40), the close
    // starts 1.5 s later (frame 70) and the 0.8 s close fade ends it at frame 86.
    front.send_world(trigger(1)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_open());
    assert!(!hud_back(&front));
    assert_eq!(
        front.take_world_music(),
        [MusicRequest::Story {
            id: 1,
            volume: 0.8,
            fade: Duration::from_secs(3),
        }]
    );
    assert!(!front.mixer().settings().effects);
    tick(&mut front, &mut clock, 40);
    assert_eq!(
        front.take_world_music(),
        [MusicRequest::Stop {
            id: 1,
            fade: Duration::ZERO,
        }]
    );
    assert!(front.mixer().settings().effects);
    tick(&mut front, &mut clock, 29);
    assert!(front.scene_open());
    // Still fully shown just before the close starts.
    assert!(
        render(&mut front)
            .quads
            .iter()
            .any(|quad| { quad.texture.asset_id() == Some("ui/layout.ktx2") && quad.colour >> 24 == 0xff })
    );
    tick(&mut front, &mut clock, 1);
    tick(&mut front, &mut clock, 8);
    // Halfway through the close fade the story windows are drawn at half opacity.
    assert!(render(&mut front).quads.iter().any(|quad| {
        quad.texture.asset_id() == Some("ui/layout.ktx2") && matches!(quad.colour >> 24, 127 | 128)
    }));
    tick(&mut front, &mut clock, 7);
    assert!(front.scene_active());
    tick(&mut front, &mut clock, 1);
    assert!(!front.scene_active());
    assert!(!visible(&front, "story_top"));
    assert!(!visible(&front, "story_bottom"));
    assert!(hud_back(&front));
    assert!(front.take_world_music().is_empty());
    assert!(front.mixer().settings().effects);

    // Escape during the wait after the caption skips at once, with its own fade.
    front.send_world(trigger(2)).unwrap();
    tick(&mut front, &mut clock, 50);
    assert!(front.scene_open());
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert_eq!(frames_until_scene_ends(&mut front, &mut clock, 40), 15);
    assert!(hud_back(&front));

    // No captions: the close starts `close_after` (0.5 s, frame 10) after opening.
    front.send_world(trigger(3)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_open());
    assert_eq!(frames_until_scene_ends(&mut front, &mut clock, 60), 26);

    // Null `close_after`: the windows stay after the caption until Escape.
    front.send_world(trigger(4)).unwrap();
    tick(&mut front, &mut clock, 200);
    assert!(front.scene_open());
    assert!(!hud_back(&front));
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert_eq!(frames_until_scene_ends(&mut front, &mut clock, 40), 15);
    assert!(hud_back(&front));
}

fn window_rect(front: &FrontRuntime, name: &str) -> [i32; 4] {
    front
        .ui
        .windows
        .window(front.ui.windows.named_window(name).unwrap())
        .unwrap()
        .rect()
}

fn text_size(front: &FrontRuntime, window: &str, control: &str) -> f32 {
    let id = front.ui.windows.named_window(window).unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    match &tree.node(tree.find([control]).unwrap()).unwrap().kind {
        NodeKind::Text(spec) => spec.font.size,
        _ => f32::NAN,
    }
}

// BLC-042, BLC-043 (Q-1955) with the game's own story windows: with `blc.story.fill` the final
// hand-in's scene lays `story_top` and `story_bottom` out together in their 1024 × 768 design frame,
// scaled by min(W ÷ 1024, H ÷ 768) and centred, over a black quad covering the viewport, with the
// hint, the caption's font and hit areas scaled too; with the row's `close_after` (3 s) it ends 3 s
// after its last caption (11.2 s) with the close fade, and the HUD and the reward window return.
#[test]
fn q1955_fill_lays_the_final_hand_in_scene_out_in_its_design_frame_and_close_after_ends_it() {
    use cs_ui::draw::UiTexture;
    let boards = "[blc.story]\nfill=true\n";
    for (viewport, top, bottom, skip, story_size) in [
        (
            [1024, 768],
            [0, 128, 1024, 768],
            [0, 0, 1024, 128],
            [824, 2, 1000, 30],
            // 19 pt is 25.33 px; scaled fonts take whole pixels (25 px, 18.75 pt), as LAY-050's do.
            18.75,
        ),
        // s = 1080 ÷ 768 = 1.40625: a 1440 × 1080 frame from x 240.
        (
            [1920, 1080],
            [240, 180, 1680, 1080],
            [240, 0, 1680, 180],
            [1398, 2, 1646, 42],
            26.25,
        ),
    ] {
        let (mut front, mut clock, _) = hand_in_scene(viewport, boards, "close_after = 3.0");
        let [width, height] = viewport.map(|axis| axis as f32);
        assert_eq!(window_rect(&front, "story_top"), top, "{viewport:?}");
        assert_eq!(window_rect(&front, "story_bottom"), bottom, "{viewport:?}");
        assert!(!on_screen(&front, "story_middle"));
        assert_eq!(
            control_rect(&front, "story_bottom", "txt_skip"),
            skip,
            "{viewport:?}"
        );
        assert!(shown_control(&front, "story_bottom", "txt_skip"));
        assert_eq!(
            text_size(&front, "story_top", "str_story"),
            story_size,
            "{viewport:?}"
        );
        // The hint's hit area is its scaled rectangle (at 1920 × 1080 its bottom-right corner lies
        // outside the 176 × 28 authored size).
        let tree = &front
            .ui
            .windows
            .window(front.ui.windows.named_window("story_bottom").unwrap())
            .unwrap()
            .tree;
        let hint = tree.node(tree.find(["txt_skip"]).unwrap()).unwrap();
        let [_, _, r, b] = skip.map(f64::from);
        assert!(hint.hit_test(CursorPosition {
            x: r - 1.0,
            y: b - 1.0,
        }));
        // Once the fade from black is over, one opaque black quad covers the viewport, drawn after
        // every other window and before the story windows' own quads.
        tick(&mut front, &mut clock, 80);
        let list = render(&mut front);
        let fills: Vec<_> = list
            .quads
            .iter()
            .enumerate()
            .filter(|(_, quad)| {
                matches!(quad.texture, UiTexture::Solid)
                    && quad.rect == [0.0, 0.0, width, height]
                    && quad.colour == 0xff00_0000
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(fills.len(), 1, "{viewport:?}");
        let backdrop = list
            .quads
            .iter()
            .position(|quad| quad.rect == top.map(|edge| edge as f32))
            .unwrap();
        assert!(fills[0] < backdrop, "{viewport:?}");
        let inside = |quad: &cs_ui::draw::UiQuad| {
            [top, bottom].iter().any(|rect| {
                let [l, t, r, b] = rect.map(|edge| edge as f32);
                quad.rect[0] >= l && quad.rect[1] >= t && quad.rect[2] <= r && quad.rect[3] <= b
            })
        };
        assert!(
            list.quads[fills[0] + 1..].iter().all(inside),
            "{viewport:?}: a quad above the fill lies outside the story windows"
        );
        // The last caption ends 11.2 s after opening; with `close_after` 3 s the close starts 14.2 s
        // (284 frames) after opening and its 0.8 s fade ends 16 frames later.
        tick(&mut front, &mut clock, 283 - 80);
        assert!(front.scene_open());
        tick(&mut front, &mut clock, 16);
        assert!(front.scene_active());
        tick(&mut front, &mut clock, 1);
        assert!(!front.scene_active());
        assert!(!visible(&front, "story_top"));
        assert!(!visible(&front, "story_bottom"));
        assert!(on_screen(&front, "quest_reward"));
        assert!(
            render(&mut front)
                .quads
                .iter()
                .all(|quad| quad.colour != 0xff00_0000 || quad.rect != [0.0, 0.0, width, height])
        );
        // Outside a scene the windows keep their registry placement again.
        assert_eq!(window_rect(&front, "story_top"), [0, 128, 1024, 768]);
        assert_eq!(window_rect(&front, "story_bottom"), [0, 0, 1024, 128]);
        assert_eq!(text_size(&front, "story_top", "str_story"), 19.0);
    }
}

/// Frames (of 0.05 s) from now until the scene opens, at most `limit`.
fn frames_until_scene_opens(front: &mut FrontRuntime, clock: &mut FrameLoop, limit: usize) -> usize {
    for frame in 0..limit {
        if front.scene_open() {
            return frame;
        }
        clock.run(front);
    }
    assert!(
        front.scene_open(),
        "the scene is still closed after {limit} frames"
    );
    limit
}

// BLC-042, BLC-043 (Q-1955): at 1920 × 1080 the filled scene lays `story_top` and `story_bottom` out
// away from their registry placement, and every way the scene ends puts them back there with the
// caption's authored font size: Escape after opening (Escape during the opening fade does nothing,
// and the scene still opens filled, on time), a zone change mid-scene and the player's death.
#[test]
fn q1955_a_filled_scene_restores_its_placement_however_it_ends() {
    let boards = "[blc.story]\nfill=true\n";
    let script = || {
        hand_in_script()
            .on_send(trigger(13), [(0, ServerMessage::StoryScene { scene: 21 })])
            .on_send(
                trigger(14),
                [(
                    0,
                    ServerMessage::ZoneChange {
                        zone: 15,
                        position: [0.0; 3],
                        heading: 0.0,
                    },
                )],
            )
            .on_send(
                trigger(15),
                [(
                    0,
                    ServerMessage::Death {
                        id: OWN,
                        killer: None,
                    },
                )],
            )
    };
    let filled = |front: &FrontRuntime| {
        assert!(front.scene_open());
        assert_eq!(window_rect(front, "story_top"), [240, 180, 1680, 1080]);
        assert_eq!(window_rect(front, "story_bottom"), [240, 0, 1680, 180]);
        assert_eq!(text_size(front, "story_top", "str_story"), 26.25);
    };
    let registry = |front: &FrontRuntime, when: &str| {
        assert_eq!(window_rect(front, "story_top"), [0, 128, 1024, 768], "{when}");
        assert_eq!(window_rect(front, "story_bottom"), [0, 0, 1024, 128], "{when}");
        assert_eq!(text_size(front, "story_top", "str_story"), 19.0, "{when}");
    };
    let ended = |front: &FrontRuntime, when: &str| {
        assert!(!front.scene_active(), "{when}");
        assert!(!visible(front, "story_top"), "{when}");
        assert!(!visible(front, "story_bottom"), "{when}");
        registry(front, when);
    };

    // The scene has arrived; until its fade and hold end (4 s, 80 frames) nothing is placed.
    let (mut front, mut clock, _) = hand_in_fade([1920, 1080], boards, "", script());
    assert!(!front.scene_open());
    registry(&front, "before the first scene opens");
    // Escape during the opening fade is ignored: the scene neither skips nor ends, the hidden reward
    // window keeps the focus, no box opens, and the scene opens filled when it would have.
    tick(&mut front, &mut clock, 10);
    tap(&mut front, &mut clock, KeyCode::Escape);
    tick(&mut front, &mut clock, 10);
    assert!(front.scene_active() && !front.scene_open());
    assert!(on_screen_windows(&front).is_empty());
    assert!(visible(&front, "quest_reward"));
    assert_eq!(focused_name(&front).as_deref(), Some("quest_reward"));
    assert!(!front.quest_popup_open() && front.ui.messages.focused().is_none());
    registry(&front, "after Escape in the opening fade");
    assert_eq!(frames_until_scene_opens(&mut front, &mut clock, 100), 80 - 22);
    filled(&front);
    // Escape after opening skips: the windows keep the fill through the close fade, then the scene
    // ends and they are back in their registry placement.
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(front.scene_active());
    assert_eq!(window_rect(&front, "story_top"), [240, 180, 1680, 1080]);
    assert_eq!(frames_until_scene_ends(&mut front, &mut clock, 40), 15);
    ended(&front, "after the skip");
    assert!(on_screen(&front, "quest_reward"));

    // A second filled scene, ended by a zone change mid-scene: it ends on that frame.
    front.send_world(trigger(13)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.scene_active());
    registry(&front, "before the second scene opens");
    assert_eq!(frames_until_scene_opens(&mut front, &mut clock, 100), 80);
    filled(&front);
    tick(&mut front, &mut clock, 40);
    front.send_world(trigger(14)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.changing_world_zone());
    ended(&front, "after the zone change");

    // The same scene in a new session, ended by the player's death: it ends on that frame.
    let (mut front, mut clock, _) = hand_in_fade([1920, 1080], boards, "", script());
    run_until(&mut front, &mut clock, FrontRuntime::scene_open);
    filled(&front);
    tick(&mut front, &mut clock, 40);
    front.send_world(trigger(15)).unwrap();
    tick(&mut front, &mut clock, 1);
    assert!(front.world_controls().unwrap().mover.locks.dead);
    ended(&front, "after death");
}
