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
        "name='scene-fixture'\nversion='1.0.0'\nprofile_api='1.11'\n[parts]\nvalues=['hud','effects','boards_ui','wkc']",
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
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: right - 100.0,
        y: 80.0,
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
    assert!(strip_rows(&front).iter().all(|row| !row.2 && !row.3));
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
