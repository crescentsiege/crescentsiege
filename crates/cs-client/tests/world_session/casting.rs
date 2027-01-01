//! Stub-driven SKC acceptance with fixed world frames and synthetic animation/effect assets.

use super::*;
use cs_client::{
    session::skills::{
        CooldownEntry, CooldownKey, SkillCode, SkillHit, SkillHitResult, SkillInterruptedReason, StatusEntry,
    },
    skills::cast::CastVisual,
};
use cs_formats::{
    character::{
        Clip, ClipEvent, ClipTable, EventKind, Skeleton, Timeline,
        descriptor::Layers,
        skeleton::{Joint, JointTransform},
        timeline::{Channel, ChannelKeys, TimelineNode},
    },
    table::{KeyRef, Lookup, RowInput, Table, TableBuilder},
};
use cs_world::animation::{Animation, SpeedLimits};

fn row(id: u32) -> RowInput<()> {
    RowInput::new(())
        .with("id", id)
        .with("name", "skills.fixture")
        .with("range", 20.0)
}

fn table(name: &str, rows: Vec<RowInput<()>>) -> Table {
    let engine = engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let mut builder = TableBuilder::new(schema);
    for row in rows {
        assert!(builder.push_row(row), "{:?}", builder.errors());
    }
    let compiled = builder.finish(&|_: &str, _: KeyRef<'_>| Lookup::Found).unwrap();
    Table::from_bytes_expecting(compiled.bytes(), schema).unwrap()
}

fn source(settings: &str) -> cs_profile::MemorySource {
    source_on(fixture::source(false, false).unwrap(), "'skills'", settings)
}

/// [`source`] over `base`, whose manifest's value parts become `parts`.
fn source_on(base: cs_profile::MemorySource, parts: &str, settings: &str) -> cs_profile::MemorySource {
    base.with(
        cs_profile::MANIFEST_ID,
        format!("name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[{parts}]"),
    )
    .with("profile/skills.toml", settings)
    .with(
        "strings/en/skills.toml",
        r#"
"skills.class.offer" = "Offer"
"skills.fixture" = "Fixture"
"skills.messages.using" = "Fire {name}"
"skills.messages.busy" = "Busy {name}"
"skills.messages.dead" = "Dead {name}"
"skills.messages.state" = "State {name}"
"skills.messages.cooldown_group" = "Group {name}"
"skills.messages.cooldown" = "Cooldown {name}"
"skills.messages.zone" = "Zone {name}"
"skills.messages.form" = "Form {name}"
"skills.messages.known" = "Known {name}"
"skills.messages.mp" = "MP {name}"
"skills.messages.hp" = "HP {name}"
"skills.messages.weapon" = "Weapon {name}"
"skills.messages.no_weapon" = "Empty hands {name}"
"skills.messages.item" = "Item {name}"
"skills.messages.target" = "Target {name}"
"skills.messages.bad_target" = "Wrong target {name}"
"skills.messages.range" = "Range {name}"
"skills.messages.sight" = "Sight {name}"
"skills.messages.not_allowed" = "Refused {name}"
"skills.messages.already" = "Already held {name}"
"skills.messages.interrupted_target_lost" = "Lost {name}"
"skills.class_mp" = "Class MP {name}"
"#,
    )
}

fn world() -> WorldScript {
    WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 5.0, 2, 0))
}

fn posted(front: &FrontRuntime) -> Option<&str> {
    front.hud()?.lines().back().map(|line| line.text.as_str())
}

fn casts(log: &Recording) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| matches!(message, ClientMessage::SkillCast { .. }))
        .collect()
}

fn request(seq: u16, skill: u32, target: Option<u32>) -> ClientMessage {
    ClientMessage::SkillCast {
        seq,
        skill,
        target,
        point: None,
        power: None,
        status: None,
        familiar: None,
    }
}

#[test]
fn t_skc_05_party_pick_prioritizes_self_target_and_row() {
    for (target, party_row, range, in_view, expected) in [
        (None, None, 1.0, true, Some(OWN)),
        (Some(OTHER), None, 10.0, true, Some(OTHER)),
        (Some(OTHER), None, 1.0, true, None),
        (None, Some(OTHER), 1.0, true, Some(OTHER)),
        (None, Some(OTHER), 1.0, false, Some(OTHER)),
    ] {
        let mut script = WorldScript::new(OWN);
        if in_view {
            script = script.at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 9.0, 1, 0));
        }
        let (mut front, mut clock, log) = movement_session_from(script, &source(""), |content| {
            let skill = RowInput::new(())
                .with("id", 1u32)
                .with("name", "skills.fixture")
                .with("aim", "party_pick")
                .with("affects", "party")
                .with("range", range);
            content
                .tables
                .insert("skills".into(), table("skills", vec![skill]));
        });
        step_player(&mut front, &mut clock);
        front.set_world_party(vec![OWN, OTHER]);
        front.set_skill_party_target(party_row);
        front.request_cast(1, target);
        step_player(&mut front, &mut clock);
        if let Some(expected) = expected {
            assert_eq!(casts(&log), [request(1, 1, Some(expected))]);
        } else {
            assert!(casts(&log).is_empty());
            assert_eq!(posted(&front), Some("Range Fixture"));
        }
    }
}

/// How the named target stands when a `friend_or_self` or `target_or_self` skill is triggered.
#[derive(Clone, Copy, Debug)]
enum Named {
    /// Never spawned to the client.
    Unknown,
    /// Spawned, then despawned out of range: still in the store, fading out.
    Despawned,
    /// An enemy player in stealth the player does not see.
    UnseenEnemy,
    /// In view: alive, of the given nation (the player's is 1).
    Alive(u8),
    /// In view and dead, of the player's nation.
    Dead,
}

fn or_self_session(aim: &str, affects: &str, named: Named, target: Option<u32>) -> (FrontRuntime, Recording) {
    use cs_client::session::messages::{DespawnReason, state_bits::HIDDEN};

    let mut script = WorldScript::new(OWN);
    script = match named {
        Named::Unknown => script,
        // The despawn comes once the spawn has faded in, so the record is still fading out at the trigger.
        Named::Despawned => script
            .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 5.0, 1, 0))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::EntityDespawn {
                        id: OTHER,
                        reason: DespawnReason::OutOfRange,
                    },
                )],
            ),
        Named::UnseenEnemy => script.at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 5.0, 2, HIDDEN)),
        Named::Alive(nation) => script.at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 5.0, nation, 0)),
        Named::Dead => script
            .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 5.0, 1, 0))
            .at(
                0,
                ServerMessage::Death {
                    id: OTHER,
                    killer: None,
                },
            ),
    };
    let (aim, affects) = (aim.to_owned(), affects.to_owned());
    let (mut front, mut clock, log) = movement_session_from(script, &source(""), move |content| {
        let skill = row(1).with("aim", aim.as_str()).with("affects", affects.as_str());
        content
            .tables
            .insert("skills".into(), table("skills", vec![skill]));
    });
    step_player(&mut front, &mut clock);
    if matches!(named, Named::Despawned) {
        for _ in 0..6 {
            step_player(&mut front, &mut clock);
        }
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        step_player(&mut front, &mut clock);
    }
    front.request_cast(1, target);
    step_player(&mut front, &mut clock);
    (front, log)
}

/// SKS-032, SKC-041 (Q-2162): under `friend_or_self` and `target_or_self` a named target that is gone or outside
/// the interest area as the client knows it is refused `no_target` and nothing is sent; it does not fall back to
/// the player.
#[test]
fn skc_041_q_2162_a_gone_named_target_is_no_target_and_sends_nothing() {
    for (aim, affects, named) in [
        ("friend_or_self", "friends", Named::Unknown),
        ("target_or_self", "friends", Named::Unknown),
        ("friend_or_self", "friends", Named::Despawned),
        ("target_or_self", "everyone", Named::Despawned),
        ("target_or_self", "everyone", Named::UnseenEnemy),
    ] {
        let (front, log) = or_self_session(aim, affects, named, Some(OTHER));
        assert!(casts(&log).is_empty(), "{aim} {named:?}");
        assert_eq!(posted(&front), Some("Target Fixture"), "{aim} {named:?}");
    }
}

/// SKS-032, SKC-041 (Q-2162): with nothing selected these aims give the player; a named target still in view that
/// does not qualify (another relation, failing `affects`, dead) gives the player too; one that qualifies is cast at.
#[test]
fn skc_041_q_2162_nothing_selected_or_a_present_target_failing_gives_the_player() {
    for (aim, affects, named, target, expected) in [
        ("friend_or_self", "friends", Named::Unknown, None, OWN),
        ("target_or_self", "friends", Named::Unknown, None, OWN),
        ("friend_or_self", "friends", Named::Alive(1), None, OWN),
        ("friend_or_self", "friends", Named::Alive(1), Some(OWN), OWN),
        ("friend_or_self", "friends", Named::Alive(2), Some(OTHER), OWN),
        ("target_or_self", "friends", Named::Alive(2), Some(OTHER), OWN),
        ("friend_or_self", "friends", Named::Dead, Some(OTHER), OWN),
        ("target_or_self", "friends", Named::Dead, Some(OTHER), OWN),
        ("friend_or_self", "friends", Named::Alive(1), Some(OTHER), OTHER),
        ("target_or_self", "everyone", Named::Alive(2), Some(OTHER), OTHER),
    ] {
        let (_front, log) = or_self_session(aim, affects, named, target);
        assert_eq!(
            casts(&log),
            [request(1, 1, Some(expected))],
            "{aim} {affects} {named:?} {target:?}"
        );
    }
}

#[test]
fn t_skc_05_ordered_checks_and_class_message() {
    use cs_client::session::messages::state_bits;

    let cooldowns = ServerMessage::Cooldowns {
        full: true,
        entries: vec![
            CooldownEntry {
                key: CooldownKey::Group,
                id: 8,
                remaining: 50.0,
                total: 50.0,
            },
            CooldownEntry {
                key: CooldownKey::Skill,
                id: 8,
                remaining: 50.0,
                total: 50.0,
            },
        ],
    };
    let cases = [
        (
            row(1),
            Some(OTHER),
            0,
            Some(ServerMessage::Death {
                id: OWN,
                killer: None,
            }),
            "Dead Fixture",
        ),
        (row(2), Some(OTHER), state_bits::STUNNED, None, "State Fixture"),
        (
            row(3).with("cooldown_group", 8u16),
            Some(OTHER),
            0,
            Some(cooldowns.clone()),
            "Group Fixture",
        ),
        (row(8), Some(OTHER), 0, Some(cooldowns), "Cooldown Fixture"),
        (
            row(4).with("zones", vec![15u16]),
            Some(OTHER),
            0,
            None,
            "Zone Fixture",
        ),
        (
            row(5).with("forms", vec![42u32]),
            Some(OTHER),
            0,
            None,
            "Form Fixture",
        ),
        (
            row(6).with("required", 50u16),
            Some(OTHER),
            0,
            None,
            "Known Fixture",
        ),
        (
            row(7).with("mp_cost", 10_000u32),
            Some(OTHER),
            0,
            None,
            "Class MP Fixture",
        ),
        (
            row(9).with("hp_cost", 10_000u32),
            Some(OTHER),
            0,
            None,
            "HP Fixture",
        ),
        (
            row(10).with("weapon_any", true),
            Some(OTHER),
            0,
            None,
            "Empty hands Fixture",
        ),
        (row(11).with("item", 32u32), Some(OTHER), 0, None, "Item Fixture"),
        (row(12), None, 0, None, "Target Fixture"),
        (
            row(13).with("affects", "friends"),
            Some(OTHER),
            0,
            None,
            "Wrong target Fixture",
        ),
        (
            RowInput::new(())
                .with("id", 14u32)
                .with("name", "skills.fixture")
                .with("range", 0.0),
            Some(OTHER),
            0,
            None,
            "Range Fixture",
        ),
    ];
    for ((skill, target, bits, event, expected), id) in cases
        .into_iter()
        .zip([1, 2, 3, 8, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14])
    {
        let mut script = world();
        if bits != 0 {
            script = script.at(
                0,
                ServerMessage::EntityState {
                    id: OWN,
                    state: bits,
                    hp_pct: 100,
                },
            );
        }
        if let Some(event) = event {
            script = script.at(0, event);
        }
        let source = source(
            r#"[messages.mp]
by_class=[{classes=[1],string='skills.class_mp'}]
colour=0xff112233
"#,
        );
        let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
            content
                .tables
                .insert("skills".into(), table("skills", vec![skill]));
        });
        step_player(&mut front, &mut clock);
        front.request_cast(id, target);
        step_player(&mut front, &mut clock);
        assert_eq!(posted(&front), Some(expected), "skill {id}");
        assert!(casts(&log).is_empty(), "skill {id}");
        if id == 7 {
            assert_eq!(front.hud().unwrap().lines().back().unwrap().colour, 0xff112233);
        }
    }

    for (order, expected) in [
        ("['mp','zone','target']", "MP Fixture"),
        ("['zone','mp','target']", "Zone Fixture"),
    ] {
        let source = source(&format!("check_order={order}"));
        let (mut front, mut clock, log) = movement_session_from(world(), &source, |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![row(30).with("mp_cost", 10_000u32).with("zones", vec![15u16])],
                ),
            );
        });
        assert!(!front.skill_light_check(30));
        front.request_cast(30, Some(OTHER));
        step_player(&mut front, &mut clock);
        assert_eq!(posted(&front), Some(expected));
        assert!(casts(&log).is_empty());
    }
}

// SKS-031 step 7 on the client (SKC-040, SKC-045, Q-1741): a skill whose `forms` holds only a transformation form
// and that sets `no_form` passes the form check and casts in no form; without `no_form` it is refused.
#[test]
fn sks_031_no_form_skill_with_a_form_list_casts_outside_the_form() {
    let source = source("");
    let (mut front, mut clock, log) = movement_session_from(world(), &source, |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1).with("forms", vec![42u32]).with("no_form", true),
                    row(2).with("forms", vec![42u32]),
                ],
            ),
        );
    });
    step_player(&mut front, &mut clock);
    assert!(front.skill_light_check(1));
    assert!(!front.skill_light_check(2));
    front.request_cast(2, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert_eq!(posted(&front), Some("Form Fixture"));
    assert!(casts(&log).is_empty());
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert!(
        matches!(
            casts(&log)[..],
            [ClientMessage::SkillCast {
                skill: 1,
                target: Some(OTHER),
                ..
            }]
        ),
        "{:?}",
        casts(&log)
    );
}

#[test]
fn t_skc_05_sight_ignore_and_ground_pick() {
    // SKC-043, ZON-049 (Q-2646): only collision blocks a shot. A drawn object alone never does; a wall face does,
    // also in a zone of `sight_ignore_zones`, which leaves out only the objects: a part-collision object beside the
    // caster blocks elsewhere and not there.
    for ignore in [false, true] {
        for (world_geometry, drawn, blocked) in [
            (SightWorld::default(), true, false),
            (
                SightWorld {
                    wall: true,
                    ..SightWorld::default()
                },
                false,
                true,
            ),
            (
                SightWorld {
                    post: true,
                    ..SightWorld::default()
                },
                false,
                !ignore,
            ),
        ] {
            let at = format!("ignore {ignore}, {world_geometry:?}, drawn {drawn}");
            let source = source(if ignore { "sight_ignore_zones=[14]" } else { "" });
            let (mut front, mut clock, log) = movement_session_from(world(), &source, |content| {
                content
                    .tables
                    .insert("skills".into(), table("skills", vec![row(1)]));
            });
            let mut picks = PickFixture::default();
            if drawn {
                picks.object_at(80, 0.5);
            }
            front.request_cast(1, Some(OTHER));
            sight_step(&mut front, &mut clock, &mut picks, &world_geometry);
            assert_eq!(casts(&log).len(), usize::from(!blocked), "{at}");
            if blocked {
                assert_eq!(posted(&front), Some("Sight Fixture"), "{at}");
            }
        }
    }

    let source = source("predict=false\n[aim]\nmarker_effect=42");
    let (mut front, mut clock, log) = movement_session_from(world(), &source, |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(2).with("aim", "ground").with("aim_radius", 3.0)],
            ),
        );
    });
    let mut picks = PickFixture::default();
    front.request_cast(2, None);
    target_step(&mut front, &mut clock, &mut picks);
    let aim = front.ground_aim().unwrap();
    assert_eq!((aim.effect, aim.radius), (42, 3.0));
    assert!(aim.fixed_at.is_none());
    press_target(&mut front, &mut clock, &mut picks, KeyCode::Escape);
    assert!(front.ground_aim().is_none());
    assert!(casts(&log).is_empty());
    front.request_cast(2, None);
    target_step(&mut front, &mut clock, &mut picks);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
    let aim = front.ground_aim().unwrap();
    assert!(aim.fixed_at.is_some());
    assert!(
        matches!(casts(&log).as_slice(), [ClientMessage::SkillCast { skill: 2, point: Some(point), .. }]
        if Some(Vec3::from_array(*point)) == aim.point)
    );
    assert!(!log.messages().iter().any(|entry| matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Run,
            ..
        }
    )));
}

/// Flat ground whose movement probes meet nothing, and whose line of sight (ZON-049) meets, with `wall`, a zone wall
/// face 0.1 m from its start, else, with `post` and the objects tested, a part-collision object there.
#[derive(Debug, Default)]
struct SightWorld {
    wall: bool,
    post: bool,
}

impl cs_world::movement::MovementWorld for SightWorld {
    fn inside(&self, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn terrain_height(&self, _: cs_world::movement::Vec2) -> Option<f32> {
        Some(0.0)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, _: cs_world::movement::Vec2, _: f32) -> Option<cs_world::collision::Hit> {
        None
    }
    fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<cs_world::collision::Hit> {
        None
    }
    fn line_of_sight(
        &self,
        from: Vec3,
        to: Vec3,
        objects: bool,
    ) -> Option<(cs_world::collision::Hit, Option<cs_world::collision::SightSource>)> {
        use cs_world::collision::{Face, SightSource};

        let source = if self.wall {
            SightSource::ZoneFace {
                index: 0,
                flags: Face::WALL,
            }
        } else if self.post && objects {
            SightSource::Object {
                object: 0,
                triangle: 0,
            }
        } else {
            return None;
        };
        let direction = (to - from).normalize();
        Some((
            cs_world::collision::Hit {
                t: 0.1,
                point: from + direction * 0.1,
                normal: -direction,
            },
            Some(source),
        ))
    }
}

/// [`target_step`] against `geometry` in place of flat open ground.
fn sight_step(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    geometry: &SightWorld,
) {
    clock.run(front);
    let camera = Camera {
        target: Vec3::new(0.0, 0.0, 2.0),
        distance: 7.0,
        yaw: 0.0,
        pitch: -0.4,
        ..Camera::default()
    };
    front.step_world_with_picks(geometry, picks, VIEWPORT, Some(&camera));
}

/// Flat ground whose probes, with `wall`, hit an object 0.1 m from their start: every sight ray is blocked.
#[derive(Debug)]
struct WallWorld {
    wall: bool,
}

impl cs_world::movement::MovementWorld for WallWorld {
    fn inside(&self, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn terrain_height(&self, _: cs_world::movement::Vec2) -> Option<f32> {
        Some(0.0)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, _: cs_world::movement::Vec2, _: f32) -> Option<cs_world::collision::Hit> {
        None
    }
    fn probe(
        &self,
        origin: Vec3,
        direction: Vec3,
        _: f32,
        _: Option<f32>,
    ) -> Option<cs_world::collision::Hit> {
        self.wall.then(|| cs_world::collision::Hit {
            t: 0.1,
            point: origin + direction * 0.1,
            normal: -direction,
        })
    }
}

// SKC-043 (Q-2563): with `skills.sight_ground` false a placed skill is tested for its range only. With the sight test
// ordered before the range test and an object between the player and every point, a point out of range is "Too far"
// and one in range is placed. By default the ground cast's sight test still refuses both as blocked; without the
// object the point in range is placed.
#[test]
fn skc_043_q2563_a_placed_skill_without_the_ground_sight_test_is_tested_for_range_only() {
    for (sight_ground, wall, range, expected) in [
        (None, true, 0.0, Some("Sight Fixture")),
        (None, true, 40.0, Some("Sight Fixture")),
        (Some(true), true, 0.0, Some("Sight Fixture")),
        (Some(false), true, 0.0, Some("Range Fixture")),
        (Some(false), true, 40.0, None),
        (None, false, 40.0, None),
        (None, false, 0.0, Some("Range Fixture")),
    ] {
        let at = format!("sight_ground = {sight_ground:?}, wall = {wall}, range = {range}");
        let ground = sight_ground
            .map(|value| format!("\nsight_ground={value}"))
            .unwrap_or_default();
        let settings = format!("predict=false\ncheck_order=['target','sight','range']{ground}");
        let (mut front, mut clock, log) = movement_session_from(world(), &source(&settings), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        RowInput::new(())
                            .with("id", 2u32)
                            .with("name", "skills.fixture")
                            .with("range", range)
                            .with("aim", "ground")
                            .with("aim_radius", 3.0),
                    ],
                ),
            );
        });
        let geometry = WallWorld { wall };
        let camera = Camera {
            target: Vec3::new(0.0, 0.0, 2.0),
            distance: 7.0,
            yaw: 0.0,
            pitch: -0.4,
            ..Camera::default()
        };
        let mut picks = PickFixture::default();
        let mut step = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
            clock.run(front);
            front.step_world_with_picks(&geometry, &mut picks, VIEWPORT, Some(&camera));
        };
        step(&mut front, &mut clock);
        front.request_cast(2, None);
        step(&mut front, &mut clock);
        assert!(front.ground_aim().is_some(), "{at}");
        for state in [ButtonState::Pressed, ButtonState::Released] {
            front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                state,
                position: CursorPosition { x: 400.0, y: 400.0 },
                synthetic: false,
            });
            step(&mut front, &mut clock);
        }
        match expected {
            Some(line) => {
                assert_eq!(posted(&front), Some(line), "{at}");
                assert!(casts(&log).is_empty(), "{at}");
            }
            None => {
                let sent = casts(&log);
                assert!(
                    matches!(
                        sent.as_slice(),
                        [ClientMessage::SkillCast {
                            skill: 2,
                            point: Some(_),
                            ..
                        }]
                    ),
                    "{at}: {sent:?}"
                );
            }
        }
    }
}

#[test]
fn t_skc_05_repeat_is_silent_and_light_check_reacts_to_vitals() {
    let statuses = vec![StatusEntry {
        instance: 81,
        status: 7,
        skill: Some(11),
        item: None,
        beneficial: true,
        remaining: Some(4.0),
        total: Some(5.0),
        cancellable: true,
        form: None,
        extended: false,
    }];
    let script = world()
        .at(
            0,
            ServerMessage::SelfStats {
                hp: 50,
                hp_max: 50,
                mp: 25,
                mp_max: 50,
                stats: vec![],
                experience: 0,
                hp_source: None,
                attack_interval: None,
                attack_reach: None,
                attack_centre_limit: None,
            },
        )
        .at(
            0,
            ServerMessage::StatusUpdate {
                full: true,
                set: statuses,
                removed: vec![],
            },
        )
        .on_send(
            ClientMessage::Emote { action: 5 },
            [
                (
                    0,
                    ServerMessage::StatusUpdate {
                        full: false,
                        set: vec![],
                        removed: vec![81],
                    },
                ),
                (
                    0,
                    ServerMessage::SelfStats {
                        hp: 50,
                        hp_max: 50,
                        mp: 0,
                        mp_max: 50,
                        stats: vec![],
                        experience: 0,
                        hp_source: None,
                        attack_interval: None,
                        attack_reach: None,
                        attack_centre_limit: None,
                    },
                ),
            ],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source(""), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(11).with("aim", "self"), row(12).with("mp_cost", 1u32)],
            ),
        );
        content.tables.insert(
            "skill_effects".into(),
            table(
                "skill_effects",
                vec![
                    RowInput::new(())
                        .with("skill", 11u32)
                        .with("order", 0u8)
                        .with("kind", "status")
                        .with("status", 7u16),
                ],
            ),
        );
        content.tables.insert(
            "statuses".into(),
            table(
                "statuses",
                vec![
                    RowInput::new(())
                        .with("id", 7u16)
                        .with("key", "fixture")
                        .with("repeat_friendly", "refuse"),
                ],
            ),
        );
    });
    step_player(&mut front, &mut clock);
    let before = front.hud().unwrap().lines().len();
    front.request_cast(11, None);
    step_player(&mut front, &mut clock);
    assert_eq!(front.hud().unwrap().lines().len(), before);
    assert!(casts(&log).is_empty());
    assert!(front.skill_light_check(12));
    front.send_world(ClientMessage::Emote { action: 5 }).unwrap();
    step_player(&mut front, &mut clock);
    assert!(!front.skill_light_check(12));
    front.request_cast(11, None);
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 11, None)]);
}

#[test]
fn t_skc_05_expired_cooldown_and_repeat_status_allowlist_are_independent() {
    for (list, refused) in [("[]", true), ("['held']", true), ("['other']", false)] {
        let ready = ServerMessage::Cooldowns {
            full: false,
            entries: vec![CooldownEntry {
                key: CooldownKey::Skill,
                id: 11,
                total: 1.0,
                remaining: 1.0,
            }],
        };
        let status = StatusEntry {
            instance: 81,
            status: 7,
            skill: Some(11),
            item: None,
            beneficial: true,
            remaining: Some(3.0),
            total: Some(3.0),
            cancellable: true,
            form: None,
            extended: false,
        };
        let script = world()
            .on_send(
                ClientMessage::Emote { action: 1 },
                [
                    (0, ready),
                    (
                        0,
                        ServerMessage::StatusUpdate {
                            full: true,
                            set: vec![status],
                            removed: vec![],
                        },
                    ),
                ],
            )
            .on_send(
                request(1, 11, None),
                [(
                    0,
                    ServerMessage::SkillFailed {
                        seq: Some(1),
                        cast: None,
                        skill: 11,
                        code: SkillCode::Already,
                        detail: None,
                        caster: None,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(
                    0,
                    ServerMessage::StatusUpdate {
                        full: false,
                        set: vec![],
                        removed: vec![81],
                    },
                )],
            );
        let fixture = source(&format!("repeat_statuses={list}\npredict=false"));
        let (mut front, mut clock, log) = movement_session_from(script, &fixture, |content| {
            content.tables.insert(
                "skills".into(),
                table("skills", vec![row(11).with("aim", "self")]),
            );
            content.tables.insert(
                "skill_effects".into(),
                table(
                    "skill_effects",
                    vec![
                        RowInput::new(())
                            .with("skill", 11u32)
                            .with("order", 0u8)
                            .with("kind", "status")
                            .with("status", 7u16),
                    ],
                ),
            );
            content.tables.insert(
                "statuses".into(),
                table(
                    "statuses",
                    vec![
                        RowInput::new(())
                            .with("id", 7u32)
                            .with("key", "held")
                            .with("repeat_friendly", "refuse"),
                    ],
                ),
            );
        });
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        step_player(&mut front, &mut clock);
        front.request_cast(11, None);
        step_player(&mut front, &mut clock);
        assert_eq!(posted(&front), Some("Cooldown Fixture"));
        let end = front.front_time().now + 1.1;
        while front.front_time().now < end {
            step_player(&mut front, &mut clock);
        }
        let lines = front.hud().unwrap().lines().len();
        assert!(front.skill_light_check(11));
        front.request_cast(11, None);
        step_player(&mut front, &mut clock);
        if refused {
            assert_eq!(front.hud().unwrap().lines().len(), lines);
            assert!(casts(&log).is_empty());
            front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
            step_player(&mut front, &mut clock);
            front.request_cast(11, None);
            step_player(&mut front, &mut clock);
        } else {
            step_player(&mut front, &mut clock);
            assert_eq!(posted(&front), Some("Already held Fixture"));
        }
        assert_eq!(casts(&log), [request(1, 11, None)]);
    }
}

fn fire(caster: u32, cast: u32, skill: u32, seq: Option<u16>, landing: f32) -> ServerMessage {
    ServerMessage::SkillFire {
        caster,
        cast,
        skill,
        target: Some(OTHER),
        point: None,
        item: None,
        landing,
        seq,
        cooldown: None,
    }
}

#[test]
fn t_fxr_11_homing_and_landing_use_the_profile_joints() {
    use cs_world::effects::request::{Destination, EntityJoint};
    for (configured, expected) in [("", 3), ("homing_joint=0", 0)] {
        let fixture = source("predict=false")
            .with(cs_profile::MANIFEST_ID,
                "name='effect-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills','effects']")
            .with("profile/effects.toml", format!("target_source_joint=2\n{configured}"));
        let script = world().on_send(
            request(1, 1, Some(OTHER)),
            [
                (0, fire(OWN, 9, 1, Some(1), 0.2)),
                (
                    2,
                    ServerMessage::SkillEffect {
                        cast: 9,
                        skill: 1,
                        caster: Some(OWN),
                        point: None,
                        blocked: false,
                        projectile: None,
                        entries: vec![SkillHit {
                            target: OTHER,
                            result: SkillHitResult::Hit,
                            hp: 0,
                            mp: 0,
                            hp_pct: 100,
                        }],
                    },
                ),
            ],
        );
        let (mut front, mut clock, _) = movement_session_from(script, &fixture, |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("target_joint", 3i16)
                            .with("target_effect", 20u32)
                            .with("projectile_effect", 21u32)
                            .with("projectile_motion", "homing")
                            .with("release_effect", 22u32)
                            .with("release_joint", 4i16),
                    ],
                ),
            );
        });
        front.request_cast(1, Some(OTHER));
        let mut visuals = Vec::new();
        for _ in 0..6 {
            step_player(&mut front, &mut clock);
            visuals.extend(front.take_skill_visuals());
        }
        let projectile = visuals
            .iter()
            .find_map(|visual| match visual {
                CastVisual::Fire(fire) => {
                    assert_eq!((fire.release, fire.release_joint), (Some(22), 4));
                    fire.projectiles().next().map(|(_, request, _)| request)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            projectile.destination,
            Destination::Entity(EntityJoint {
                entity: OTHER,
                joint: expected
            })
        );
        assert!(visuals.iter().any(|visual| matches!(visual, CastVisual::Land {
            effect: 20, source: Some(EntityJoint { entity: OWN, joint: 2 }), destinations, ..
        } if destinations == &[Destination::Entity(EntityJoint { entity: OTHER, joint: 3 })])));
    }
}

fn start(caster: u32, cast: u32, skill: u32, seq: Option<u16>, time: f32) -> ServerMessage {
    ServerMessage::SkillCastStart {
        caster,
        cast,
        skill,
        target: Some(OTHER),
        point: None,
        cast_time: time,
        seq,
    }
}

pub(super) fn fixture_rig() -> (Skeleton, Timeline) {
    let skeleton = Skeleton::new(vec![Joint {
        name: Some("root".into()),
        parent: None,
        rest: JointTransform::IDENTITY,
        scale_in_parent_space: false,
        inverse_bind: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
    }])
    .unwrap();
    let timeline = Timeline::new(
        vec![TimelineNode {
            name: Some("root".into()),
            children: vec![],
        }],
        30.0,
        vec![Channel {
            node: 0,
            times: vec![0.0, 3.0],
            keys: ChannelKeys::Translation(vec![[0.0; 3]; 2]),
            keys_per_second: None,
        }],
    )
    .unwrap();
    (skeleton, timeline)
}

fn fixture_clips() -> ClipTable {
    let mut melee = Clip::new("melee", 30.0, 39.0);
    melee.events.push(ClipEvent {
        kind: EventKind::Hit0,
        frame: 36.0,
    });
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("prepare", 2.0, 32.0),
        Clip::new("release", 40.0, 47.0),
        melee,
        Clip::new("npc_prepare", 48.0, 55.0),
        Clip::new("npc_release", 56.0, 62.0),
    ])
    .unwrap()
}

fn attach(front: &mut FrontRuntime, id: u32, clips: &ClipTable) {
    let now = front.front_time().now;
    front.world_entities_mut().unwrap().attach_model(
        id,
        cs_world::entities::anim::Model {
            asset: "fixture".into(),
            clips: std::sync::Arc::new(clips.clone()),
            look: None,
            weapon: "none".into(),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        },
        None,
        false,
        now,
    );
}

fn animate_step(front: &mut FrontRuntime, clock: &mut FrameLoop, actors: &mut [(u32, Animation<'_>)]) {
    let time = clock.run(front);
    front.step_world_with_picks(&FlatWorld, &mut PickFixture::default(), VIEWPORT, None);
    for (id, animation) in actors {
        front
            .world_entities_mut()
            .unwrap()
            .animate(*id, animation, time.now, time.dt)
            .unwrap();
    }
    front.advance_skill_casts();
    front.advance_skill_landings();
}

/// T-SKC-06 (SKC-050, SKC-057): under `busy_through_action` an instant skill with a `cast_action` refuses a second
/// main trigger and a target change until its action ends and accepts them after; a cast with a cast time stays
/// busy to the end of its stretched action; a skill without a `cast_action` is not busy after its fire.
#[test]
fn t_skc_06_main_cast_refuses_a_trigger_and_a_target_change_through_its_cast_action() {
    for (cast_time, cast_action) in [(0.0, Some("melee")), (0.5, Some("prepare")), (0.0, None)] {
        let script = world().on_send(request(1, 1, Some(OTHER)), [(1, fire(OWN, 8, 1, Some(1), 0.0))]);
        let (mut front, mut clock, log) =
            movement_session_from(script, &source("busy_through_action=true"), |content| {
                npc_templates(content);
                let mut first = row(1).with("cast_time", cast_time);
                if let Some(action) = cast_action {
                    first = first.with("cast_action", action);
                }
                content
                    .tables
                    .insert("skills".into(), table("skills", vec![first, row(2)]));
            });
        let clips = fixture_clips();
        let (skeleton, timeline) = fixture_rig();
        let layers = Layers::default();
        step_player(&mut front, &mut clock);
        attach(&mut front, OWN, &clips);
        let mut actor = [(
            OWN,
            Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
        )];
        front.request_cast(1, Some(OTHER));
        for _ in 0..4 {
            animate_step(&mut front, &mut clock, &mut actor);
        }
        let locked = cast_action.is_some();
        assert_eq!(front.world_controls().unwrap().mover.locks.casting, locked);
        front.request_cast(2, Some(OTHER));
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(casts(&log).len(), if locked { 1 } else { 2 });
        if locked {
            let start = front.world_controls().unwrap().mover.position;
            key(&mut front, KeyCode::KeyZ, true);
            animate_step(&mut front, &mut clock, &mut actor);
            key(&mut front, KeyCode::KeyZ, false);
            assert!(front.world_target().is_none());
            for _ in 0..11 {
                animate_step(&mut front, &mut clock, &mut actor);
            }
            assert!(!front.world_controls().unwrap().mover.locks.casting);
            key(&mut front, KeyCode::KeyZ, true);
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(front.world_target().is_some());
            key(&mut front, KeyCode::KeyW, true);
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(front.world_controls().unwrap().mover.position.distance(start) > 0.0);
            key(&mut front, KeyCode::KeyW, false);
            front.request_cast(2, Some(OTHER));
            animate_step(&mut front, &mut clock, &mut actor);
            assert_eq!(casts(&log).len(), 2);
        }
    }
}

/// A main skill (1) with a 1 s cast time, the `prepare` cast action and a caster effect, under
/// `busy_through_action`; the server confirms its start at once.
fn cast_time_session() -> (FrontRuntime, FrameLoop, Recording) {
    let script = world().on_send(request(1, 1, Some(OTHER)), [(0, start(OWN, 8, 1, Some(1), 1.0))]);
    movement_session_from(script, &source("busy_through_action=true"), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("cast_time", 1.0)
                        .with("cast_action", "prepare")
                        .with("cast_effect", 9u32)
                        .with("cast_joints", vec![-1i16]),
                ],
            ),
        );
    })
}

fn moves(log: &Recording) -> usize {
    log.messages()
        .iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Walk | MoveMode::Run,
                    ..
                }
            )
        })
        .count()
}

/// T-SKC-06 (SKC-056, SKC-057, INP-088; Q-2289): pressing forward, or `auto_run`, before the fire of a cast with a
/// cast time moves the player and interrupts the cast: no lock remains and it never fires.
#[test]
fn t_skc_06_forward_or_auto_run_before_fire_interrupts_a_cast_with_a_cast_time() {
    for code in [KeyCode::KeyW, KeyCode::KeyE] {
        let (mut front, mut clock, log) = cast_time_session();
        front.request_cast(1, Some(OTHER));
        step_player(&mut front, &mut clock);
        step_player(&mut front, &mut clock);
        assert!(front.world_controls().unwrap().mover.locks.casting);
        assert_eq!(moves(&log), 0);
        key(&mut front, code, true);
        step_player(&mut front, &mut clock);
        assert!(!front.world_controls().unwrap().mover.locks.casting, "{code:?}");
        assert_ne!(
            front.world_controls().unwrap().mover.mode,
            cs_world::movement::Mode::Stopped,
            "{code:?}"
        );
        assert_eq!(moves(&log), 1, "{code:?}");
        let mut visuals = front.take_skill_visuals();
        for _ in 0..22 {
            step_player(&mut front, &mut clock);
            visuals.extend(front.take_skill_visuals());
        }
        assert!(visuals.iter().any(|visual| matches!(
            visual,
            CastVisual::Stop {
                flight_only: false,
                ..
            }
        )));
        assert!(!visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))));
    }
}

/// T-SKC-06 (SKC-056, Q-2378): the back key before the fire of a cast with a cast time stops it at once, and the
/// server's `SkillInterrupted { moved }` for it prints `hud.combat.cast_failed` in red; `cancelled` prints the same.
#[test]
fn t_skc_06_q_2378_a_back_key_before_fire_prints_the_cast_failed_line() {
    for reason in [SkillInterruptedReason::Moved, SkillInterruptedReason::Cancelled] {
        let interrupted = ServerMessage::SkillInterrupted {
            caster: OWN,
            cast: 8,
            reason,
        };
        let script = world().on_send(
            request(1, 1, Some(OTHER)),
            [(0, start(OWN, 8, 1, Some(1), 1.0)), (5, interrupted)],
        );
        let source = source("").with(
            "strings/en/hud.toml",
            "'hud.combat.cast_failed' = 'Casting failed'",
        );
        let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("cast_time", 1.0)
                            .with("cast_action", "prepare")
                            .with("cast_effect", 9u32)
                            .with("cast_joints", vec![-1i16]),
                    ],
                ),
            );
        });
        front.request_cast(1, Some(OTHER));
        step_player(&mut front, &mut clock);
        step_player(&mut front, &mut clock);
        assert!(front.world_controls().unwrap().mover.locks.casting, "{reason:?}");
        key(&mut front, KeyCode::KeyS, true);
        step_player(&mut front, &mut clock);
        assert!(!front.world_controls().unwrap().mover.locks.casting, "{reason:?}");
        assert_eq!(moves_back(&log), 1, "{reason:?}");
        assert_ne!(
            posted(&front),
            Some("Casting failed"),
            "{reason:?}: not before the server's word"
        );
        for _ in 0..6 {
            step_player(&mut front, &mut clock);
        }
        let line = front.hud().unwrap().lines().back().cloned().unwrap();
        assert_eq!(
            (line.text.as_str(), line.colour),
            ("Casting failed", 0xffff_3b3b),
            "{reason:?}"
        );
    }
}

fn moves_back(log: &Recording) -> usize {
    log.messages()
        .iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Back,
                    ..
                }
            )
        })
        .count()
}

/// The movement reports, casts and cancels among `messages`, as `(kind, seq)`: `stop`, `walk`, `run` or `back` for a
/// `MoveInput` by its mode, `cast` with the request's `seq`, `cancel`.
fn cast_traffic(messages: &[ClientMessage]) -> Vec<(&'static str, u16)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ClientMessage::MoveInput { mode, .. } => Some((
                match mode {
                    MoveMode::Stop => "stop",
                    MoveMode::Walk => "walk",
                    MoveMode::Run => "run",
                    MoveMode::Back => "back",
                },
                0,
            )),
            ClientMessage::SkillCast { seq, .. } => Some(("cast", *seq)),
            ClientMessage::SkillCancel => Some(("cancel", 0)),
            _ => None,
        })
        .collect()
}

/// T-SKC-06 (SKC-051, SKC-057, INP-076; Q-2537): forward held since before the trigger of a cast with a cast time.
/// The trigger's frame (its checks run before the frame's movement) stops the player and the held key gives no command
/// there; on the next frame it is a movement command: the player runs on, `SkillCancel` goes out, the cast no longer
/// holds the lock and it never fires.
#[test]
fn t_skc_06_q_2537_forward_held_since_before_the_trigger_ends_a_cast_with_a_cast_time() {
    let (mut front, mut clock, log) = cast_time_session();
    key(&mut front, KeyCode::KeyW, true);
    for _ in 0..4 {
        step_player(&mut front, &mut clock);
    }
    let running = moves(&log);
    assert!(running > 0);
    let sent = log.messages().len();
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert!(locked(&front), "the trigger's frame: the cast holds the lock");
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped, "its stop");
    assert_eq!(moves(&log), running, "no command on the stop's own frame");
    assert_eq!(cancels_since(&log, sent), 0);
    step_player(&mut front, &mut clock);
    assert!(!locked(&front), "the held key ended the cast on the next frame");
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    assert_eq!(moves(&log), running + 1, "the held key's start is reported");
    assert_eq!(cancels_since(&log, sent), 1);
    let mut visuals = front.take_skill_visuals();
    for step in 0..22 {
        step_player(&mut front, &mut clock);
        visuals.extend(front.take_skill_visuals());
        if step < 3 {
            // The frames right after the cancel; the monster stands 5 m ahead.
            assert_eq!(
                own_mode(&front),
                cs_world::movement::Mode::Run,
                "step {step}: it runs on"
            );
        }
    }
    assert!(visuals.iter().any(|visual| matches!(
        visual,
        CastVisual::Stop {
            flight_only: false,
            ..
        }
    )));
    assert!(!visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))));
    assert_eq!(cancels_since(&log, sent), 1, "one cancel");
}

/// T-SKC-06 (SKC-051, SKS-035; Q-2537): a cast with a cast time pressed while running sends its own stop before its
/// `SkillCast`, from where the player stands, predicted or not; no second stop follows.
#[test]
fn t_skc_06_q_2537_the_casts_own_stop_goes_out_before_its_skill_cast() {
    for settings in [
        "busy_through_action=true",
        "busy_through_action=true\npredict=false",
    ] {
        let script = world().on_send(request(1, 1, Some(OTHER)), [(0, start(OWN, 8, 1, Some(1), 1.0))]);
        let (mut front, mut clock, log) = movement_session_from(script, &source(settings), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![row(1).with("cast_time", 1.0).with("cast_action", "prepare")],
                ),
            );
        });
        key(&mut front, KeyCode::KeyW, true);
        for _ in 0..4 {
            step_player(&mut front, &mut clock);
        }
        assert_eq!(own_mode(&front), cs_world::movement::Mode::Run, "{settings}");
        let sent = log.messages().len();
        front.request_cast(1, Some(OTHER));
        step_player(&mut front, &mut clock);
        let stopped = own_position(&front);
        let frame = sent_since(&log, sent);
        assert_eq!(
            cast_traffic(&frame),
            [("stop", 0), ("cast", 1)],
            "{settings}: the trigger's frame sends the stop, then the cast"
        );
        assert!(
            matches!(frame.first(), Some(ClientMessage::MoveInput { mode: MoveMode::Stop, position, .. })
                if Vec3::from_array(*position) == stopped),
            "{settings}: {frame:?}"
        );
        for _ in 0..4 {
            step_player(&mut front, &mut clock);
        }
        assert_eq!(move_stops(&log, sent).len(), 1, "{settings}: one stop");
    }
}

/// SKC-057, SKC-056, SKC-051 (Q-2537, Q-2378, Q-2399): the player holds `move_back` from 1.0 s to 3.9 s and presses a
/// main skill with a 1 s cast time at 1.5 s and every 0.4 s up to 3.5 s. Each press's frame stops the player (its stop
/// before its `SkillCast`), and on the next frame the held key is a movement command: the player walks on backward and
/// the cast fails, its `SkillCancel` sent and the server's `SkillInterrupted { cancelled }` printing "Casting failed".
/// Every one of the six presses goes so; nothing fires.
#[test]
fn skc_057_q_2537_move_back_held_fails_a_cast_with_a_cast_time_on_every_press() {
    const PRESSES: u16 = 6;
    let script = (1..=PRESSES).fold(world(), |script, seq| {
        let cast = 20 + u32::from(seq);
        script
            .on_send(
                request(seq, 1, Some(OTHER)),
                [(0, start(OWN, cast, 1, Some(seq), 1.0))],
            )
            .on_send(
                ClientMessage::SkillCancel,
                [(
                    0,
                    ServerMessage::SkillInterrupted {
                        caster: OWN,
                        cast,
                        reason: SkillInterruptedReason::Cancelled,
                    },
                )],
            )
    });
    let source = source("busy_through_action=true").with(
        "strings/en/hud.toml",
        "'hud.combat.cast_failed' = 'Casting failed'",
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("cast_time", 1.0)
                        .with("cast_action", "prepare")
                        .with("cast_effect", 9u32)
                        .with("cast_joints", vec![-1i16]),
                ],
            ),
        );
    });
    // Steps of 0.05 s from 0: the key from step 20 to 78, the presses at steps 30, 38, ... 70, whose checks run in that
    // step before its movement.
    let presses: Vec<u32> = (0..u32::from(PRESSES)).map(|press| 30 + 8 * press).collect();
    let mut visuals = Vec::new();
    let mut seq = 0;
    for step in 0..=90u32 {
        match step {
            20 => key(&mut front, KeyCode::KeyS, true),
            78 => key(&mut front, KeyCode::KeyS, false),
            _ => {}
        }
        let sent = log.messages().len();
        let pressed = presses.contains(&step);
        if pressed {
            seq += 1;
            assert_eq!(
                lines_reading(&front, "Casting failed"),
                usize::from(seq - 1),
                "step {step}: every earlier press printed its line"
            );
            front.request_cast(1, Some(OTHER));
        }
        let from = own_position(&front);
        step_player(&mut front, &mut clock);
        visuals.extend(front.take_skill_visuals());
        let traffic = cast_traffic(&sent_since(&log, sent));
        if pressed {
            assert_eq!(
                traffic,
                [("stop", 0), ("cast", seq)],
                "step {step}: the press's frame sends the stop, then the cast"
            );
            assert!(locked(&front), "step {step}: the cast holds the lock");
            assert_eq!(
                own_mode(&front),
                cs_world::movement::Mode::Stopped,
                "step {step}: its stop"
            );
        } else if step > 30 && presses.contains(&(step - 1)) {
            assert_eq!(
                traffic,
                [("back", 0), ("cancel", 0)],
                "step {step}: the next frame, the held key's start and the cancel"
            );
            assert!(!locked(&front), "step {step}: the cast failed");
        }
        if (21..78).contains(&step) && !pressed {
            assert_eq!(
                own_mode(&front),
                cs_world::movement::Mode::Back,
                "step {step}: the player walks on"
            );
            assert!(own_position(&front).distance(from) > 0.0, "step {step}: it moved");
        }
    }
    assert_eq!(seq, PRESSES);
    assert_eq!(
        casts(&log).len(),
        usize::from(PRESSES),
        "every press was accepted"
    );
    assert_eq!(cancels_since(&log, 0), usize::from(PRESSES));
    assert_eq!(
        lines_reading(&front, "Casting failed"),
        usize::from(PRESSES),
        "a line for every press"
    );
    assert!(!visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))));
    assert!(
        !front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Fire Fixture"),
        "nothing fired"
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
}

#[test]
fn t_skc_06_prepare_hit_event_background_and_message_only_actors() {
    let script = world()
        .at(0, target_spawn(12, EntityKind::Npc, 1.0, 2.0, 2, 0))
        .on_send(
            request(1, 1, Some(OTHER)),
            [
                (0, start(OWN, 71, 1, Some(1), 0.25)),
                (9, fire(OWN, 71, 1, Some(1), 0.0)),
            ],
        )
        .on_send(
            request(2, 2, Some(OTHER)),
            [
                (0, start(OWN, 72, 2, Some(2), 0.05)),
                (2, fire(OWN, 72, 2, Some(2), 0.0)),
            ],
        )
        .on_send(
            request(3, 3, Some(OTHER)),
            [
                (0, fire(OWN, 73, 3, Some(3), 0.0)),
                (
                    0,
                    ServerMessage::SkillEffect {
                        cast: 73,
                        skill: 3,
                        caster: Some(OWN),
                        point: None,
                        blocked: false,
                        projectile: None,
                        entries: vec![SkillHit {
                            target: OTHER,
                            result: SkillHitResult::Hit,
                            hp: -9,
                            mp: 0,
                            hp_pct: 40,
                        }],
                    },
                ),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 5 },
            [
                (0, start(OTHER, 75, 1, None, 0.25)),
                (0, start(12, 76, 1, None, 0.25)),
                (6, fire(OTHER, 75, 1, None, 0.0)),
                (6, fire(12, 76, 1, None, 0.0)),
            ],
        );
    let source = source("npc_cast_action='npc_prepare'\nnpc_release_action='npc_release'").with(
        "strings/en/hud.toml",
        r#""hud.target.damaged" = "{name} took {amount} damage""#,
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("cast_time", 0.25)
                        .with("cast_action", "prepare")
                        .with("release_action", "release"),
                    row(2)
                        .with("cast_time", 0.05)
                        .with("cast_slot", "background")
                        .with("cast_action", "melee")
                        .with("release_action", "melee"),
                    row(3).with("cast_action", "melee"),
                ],
            ),
        );
    });
    let clips = fixture_clips();
    let remote = ClipTable::new(
        clips
            .clips()
            .iter()
            .filter(|clip| !matches!(clip.name.as_str(), "prepare" | "release"))
            .cloned()
            .collect(),
    )
    .unwrap();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actors = [(OWN, &clips), (OTHER, &clips), (12, &remote)].map(|(id, clips)| {
        attach(&mut front, id, clips);
        (
            id,
            Animation::new(&skeleton, &timeline, clips, 0, &layers, SpeedLimits::default()).unwrap(),
        )
    });
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(
        actors.each_ref().map(|(_, animation)| animation.main().clip),
        [0, 0, 0]
    );

    front.request_cast(1, Some(OTHER));
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(casts(&log), [request(1, 1, Some(OTHER))]);
    assert_eq!(posted(&front), Some("Busy Fixture"));
    assert_eq!(actors[0].1.main().clip, 1);
    assert_close(actors[0].1.main().frame, 2.0);
    assert!(front.world_controls().unwrap().mover.locks.casting);

    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(posted(&front), Some("Busy Fixture"));
    assert_close(actors[0].1.main().frame, 8.0);

    front.request_cast(2, Some(OTHER));
    for frame in 2..=4 {
        animate_step(&mut front, &mut clock, &mut actors);
        assert_eq!(actors[0].1.main().clip, 1);
        assert_close(actors[0].1.main().frame, 2.0 + 6.0 * frame as f32);
        assert!(front.world_controls().unwrap().mover.locks.casting);
    }
    assert_eq!(
        casts(&log),
        [request(1, 1, Some(OTHER)), request(2, 2, Some(OTHER))]
    );
    assert_eq!(
        log.messages()
            .iter()
            .filter(|entry| matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Stop,
                    ..
                }
            ))
            .count(),
        1
    );

    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(actors[0].1.main().clip, 1);
    assert_close(actors[0].1.main().frame, 32.0);
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(actors[0].1.main().clip, 2);
    assert!(!front.world_controls().unwrap().mover.locks.casting);

    for _ in 0..6 {
        animate_step(&mut front, &mut clock, &mut actors);
    }
    let before = store(&front).get(OTHER).unwrap().hp_pct;
    let damage_lines = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .chat_lines(false)
            .filter(|line| line.text.ends_with("took 9 damage"))
            .count()
    };
    front.request_cast(3, Some(OTHER));
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actors);
        assert_eq!(store(&front).get(OTHER).unwrap().hp_pct, before);
        assert_eq!(damage_lines(&front), 0);
    }
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(store(&front).get(OTHER).unwrap().hp_pct, 40);
    assert_eq!(damage_lines(&front), 1);

    front.send_world(ClientMessage::Emote { action: 5 }).unwrap();
    animate_step(&mut front, &mut clock, &mut actors);
    assert_eq!(actors[1].1.main().clip, 1);
    assert_eq!(remote.get(actors[2].1.main().clip).unwrap().name, "npc_prepare");
    for _ in 0..5 {
        animate_step(&mut front, &mut clock, &mut actors);
    }
    assert_eq!(actors[1].1.main().clip, 2);
    assert_eq!(remote.get(actors[2].1.main().clip).unwrap().name, "npc_release");
    assert_eq!(casts(&log).len(), 3);
}

/// Q-2377: skill 1 aimed at the player with a 1 s cooldown and `cast_time`, under a zero `cooldown_tolerance`; the
/// server answers the first request with `answer`.
fn own_cooldown_session(
    cast_time: f32,
    answer: Vec<(u32, ServerMessage)>,
) -> (FrontRuntime, FrameLoop, Recording) {
    own_cooldown_session_under("cooldown_tolerance=0", cast_time, answer)
}

/// [`own_cooldown_session`] under the skill settings `settings`.
fn own_cooldown_session_under(
    settings: &str,
    cast_time: f32,
    answer: Vec<(u32, ServerMessage)>,
) -> (FrontRuntime, FrameLoop, Recording) {
    let script = world().on_send(request(1, 1, None), answer);
    movement_session_from(script, &source(settings), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("aim", "self")
                        .with("affects", "self")
                        .with("cast_time", cast_time)
                        .with("cooldown", 1.0),
                ],
            ),
        );
    })
}

fn own_fire(cast: u32, seq: Option<u16>, cooldown: f32) -> ServerMessage {
    ServerMessage::SkillFire {
        caster: OWN,
        cast,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq,
        cooldown: Some(cooldown),
    }
}

/// Steps until `at` seconds after `key`, presses skill 1 and returns whether that press sent a `SkillCast`.
fn press_at(front: &mut FrontRuntime, clock: &mut FrameLoop, log: &Recording, key: f64, at: f64) -> bool {
    while front.front_time().now + 1e-6 < key + at {
        step_player(front, clock);
    }
    assert!(
        (front.front_time().now - key - at).abs() < 1e-6,
        "no frame at {at} s"
    );
    let sent = casts(log).len();
    front.request_cast(1, None);
    step_player(front, clock);
    casts(log).len() > sent
}

/// T-SKC-04 (SKC-040, SKC-060, MAP-519; Q-2377): an instant own cast's cooldown entry starts on the frame that took its
/// key, though its `SkillFire` arrives four frames later: a press one frame after the entry's end is sent, one frame
/// before it is refused. A `SkillFire` carrying another cooldown changes the length, not the start.
#[test]
fn t_skc_04_q_2377_an_instant_cast_counts_its_cooldown_from_the_press() {
    for (confirmed, end) in [(1.0, 1.0), (2.0, 2.0)] {
        let (mut front, mut clock, log) =
            own_cooldown_session(0.0, vec![(4, own_fire(40, Some(1), confirmed))]);
        step_player(&mut front, &mut clock);
        let key = front.front_time().now;
        front.request_cast(1, None);
        step_player(&mut front, &mut clock);
        assert_eq!(casts(&log), [request(1, 1, None)]);
        assert!(
            !press_at(&mut front, &mut clock, &log, key, end - 0.05),
            "{confirmed}: one frame before the end"
        );
        assert_eq!(posted(&front), Some("Cooldown Fixture"), "{confirmed}");
        assert!(
            press_at(&mut front, &mut clock, &log, key, end + 0.05),
            "{confirmed}: one frame after the end"
        );
        assert_eq!(casts(&log).last(), Some(&request(2, 1, None)), "{confirmed}");
    }
}

/// T-SKC-04 (SKC-040; Q-2381): under a 0.1 s `skills.cooldown_tolerance` the client still counts the instant own
/// cast's full 20 ticks from the press: a press one frame before their end is refused, one on it is sent.
#[test]
fn t_skc_04_q_2381_the_client_counts_the_full_cooldown_whatever_the_tolerance() {
    let (mut front, mut clock, log) = own_cooldown_session_under(
        "cooldown_tolerance=0.1",
        0.0,
        vec![(4, own_fire(40, Some(1), 1.0))],
    );
    step_player(&mut front, &mut clock);
    let key = front.front_time().now;
    front.request_cast(1, None);
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 1, None)]);
    assert!(
        !press_at(&mut front, &mut clock, &log, key, 0.95),
        "one frame before the full cooldown's end"
    );
    assert_eq!(posted(&front), Some("Cooldown Fixture"));
    assert!(
        press_at(&mut front, &mut clock, &log, key, 1.0),
        "on the full cooldown's end"
    );
    assert_eq!(casts(&log).last(), Some(&request(2, 1, None)));
}

/// T-SKC-04 (SKC-040, SKC-052, SKC-060; Q-2377): a timed own cast's cooldown entry starts at the frame of its key plus
/// its cast time, the predicted fire, not at its key nor at the later `SkillFire`.
#[test]
fn t_skc_04_q_2377_a_timed_cast_counts_its_cooldown_from_its_own_fire() {
    let answer = vec![
        (0, start(OWN, 41, 1, Some(1), 0.5)),
        (20, own_fire(41, None, 1.0)),
    ];
    let (mut front, mut clock, log) = own_cooldown_session(0.5, answer);
    step_player(&mut front, &mut clock);
    let key = front.front_time().now;
    front.request_cast(1, None);
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 1, None)]);
    assert!(
        !press_at(&mut front, &mut clock, &log, key, 1.45),
        "one frame before key + cast time + cooldown"
    );
    assert_eq!(posted(&front), Some("Cooldown Fixture"));
    assert!(
        press_at(&mut front, &mut clock, &log, key, 1.55),
        "one frame after it"
    );
    assert_eq!(casts(&log).last(), Some(&request(2, 1, None)));
}

/// T-SKC-04 (SKC-060; Q-2377): the `SkillFailed` of an instant own cast removes the entry its press started, so the
/// next press is sent at once.
#[test]
fn t_skc_04_q_2377_a_failure_removes_the_own_cooldown_entry() {
    let failed = ServerMessage::SkillFailed {
        seq: Some(1),
        cast: None,
        skill: 1,
        code: SkillCode::NotAllowed,
        detail: None,
        caster: None,
    };
    let (mut front, mut clock, log) = own_cooldown_session(0.0, vec![(2, failed)]);
    step_player(&mut front, &mut clock);
    let key = front.front_time().now;
    front.request_cast(1, None);
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 1, None)]);
    assert!(
        press_at(&mut front, &mut clock, &log, key, 0.2),
        "the failed cast's entry is gone"
    );
    assert_eq!(casts(&log).last(), Some(&request(2, 1, None)));
}

#[test]
fn t_skc_06_failure_interruption_and_request_timeout() {
    let script = world()
        .on_send(
            request(1, 1, Some(OTHER)),
            [(
                1,
                ServerMessage::SkillFailed {
                    seq: Some(1),
                    cast: None,
                    skill: 1,
                    code: SkillCode::NotAllowed,
                    detail: None,
                    caster: None,
                },
            )],
        )
        .on_send(
            request(2, 1, Some(OTHER)),
            [
                (0, start(OWN, 80, 1, Some(2), 1.0)),
                (
                    3,
                    ServerMessage::SkillInterrupted {
                        caster: OWN,
                        cast: 80,
                        reason: SkillInterruptedReason::TargetLost,
                    },
                ),
            ],
        );
    let (mut front, mut clock, log) =
        movement_session_from(script, &source("request_timeout=0.5"), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("cast_time", 1.0)
                            .with("cast_action", "prepare")
                            .with("cast_effect", 9u32)
                            .with("cast_joints", vec![-1i16]),
                    ],
                ),
            );
        });
    step_player(&mut front, &mut clock);
    for (seq, expected) in [(1, Some("Refused Fixture")), (2, Some("Lost Fixture")), (3, None)] {
        front.request_cast(1, Some(OTHER));
        step_player(&mut front, &mut clock);
        assert!(front.world_controls().unwrap().mover.locks.casting);
        let start = front.front_time().now;
        let mut visuals = front.take_skill_visuals();
        assert!(matches!(
            visuals.as_slice(),
            [CastVisual::Prepare {
                caster: OWN,
                effect: 9,
                ..
            }]
        ));
        for _ in 0..10 {
            step_player(&mut front, &mut clock);
            visuals.extend(front.take_skill_visuals());
            if !front.world_controls().unwrap().mover.locks.casting {
                break;
            }
        }
        assert!(!front.world_controls().unwrap().mover.locks.casting);
        assert!(matches!(
            visuals.last(),
            Some(CastVisual::Stop {
                flight_only: false,
                ..
            })
        ));
        if let Some(expected) = expected {
            assert_eq!(posted(&front), Some(expected));
        } else {
            assert!((front.front_time().now - start - 0.5).abs() < 1e-6);
        }
        assert_eq!(casts(&log).last(), Some(&request(seq, 1, Some(OTHER))));
    }
}

#[test]
fn q_1007_a_familiar_failure_with_the_owner_seq_leaves_the_players_cast() {
    const FAMILIAR: u32 = 77;
    let script = world().on_send(
        request(1, 1, Some(OTHER)),
        [
            (0, start(OWN, 80, 1, Some(1), 1.0)),
            (
                1,
                ServerMessage::SkillFailed {
                    seq: Some(1),
                    cast: Some(90),
                    skill: 1,
                    code: SkillCode::NotAllowed,
                    detail: None,
                    caster: Some(FAMILIAR),
                },
            ),
        ],
    );
    let (mut front, mut clock, _log) =
        movement_session_from(script, &source("request_timeout=5"), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("cast_time", 1.0)
                            .with("cast_action", "prepare")
                            .with("cast_effect", 9u32)
                            .with("cast_joints", vec![-1i16]),
                    ],
                ),
            );
        });
    step_player(&mut front, &mut clock);
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    for _ in 0..4 {
        step_player(&mut front, &mut clock);
        visuals.extend(front.take_skill_visuals());
    }
    assert!(front.world_controls().unwrap().mover.locks.casting);
    assert!(
        !visuals
            .iter()
            .any(|visual| matches!(visual, CastVisual::Stop { .. })),
        "{visuals:?}"
    );
}

#[test]
fn t_skc_06_render_requests_fan_and_report_the_first_hit_only() {
    use cs_formats::{
        effect::{Effect, EffectPart, GroundPart, PartCommon, PartKind},
        mesh::{BlendFactor, Bounds},
    };
    use cs_world::effects::{
        EffectDetail, FlatGround,
        hit::{EffectEntity, EffectWorld, EntityKind, ProjectileSettings},
        instance::EffectRuntime,
        motion::MotionSettings,
        part::EffectFrame,
    };
    use std::sync::Arc;

    struct Targets([EffectEntity; 2]);
    impl EffectWorld for Targets {
        fn entity(&self, id: u32) -> Option<EffectEntity> {
            self.0.iter().copied().find(|entity| entity.id == id)
        }
        fn local_player(&self) -> Option<EffectEntity> {
            self.entity(OWN)
        }
        fn characters(&self) -> &[EffectEntity] {
            &self.0
        }
        fn hostile(&self, shooter: u32, target: u32) -> bool {
            shooter == OWN && target == OTHER
        }
    }
    let script = world().on_send(request(1, 1, Some(OTHER)), [(0, fire(OWN, 91, 1, Some(1), 1.0))]);
    let (mut front, mut clock, log) = movement_session_from(script, &source("predict=false"), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("projectile_effect", 4u32)
                        .with("projectile_count", 3u8)
                        .with("projectile_spread", 0.2),
                ],
            ),
        );
    });
    step_player(&mut front, &mut clock);
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    step_player(&mut front, &mut clock);
    let visuals = front.take_skill_visuals();
    let fire = visuals
        .iter()
        .find_map(|visual| match visual {
            CastVisual::Fire(fire) => Some(fire),
            _ => None,
        })
        .unwrap();
    let entity = |id, kind, z| EffectEntity {
        id,
        kind,
        position: Vec3::Z * z,
        heading: 0.0,
        scale: Vec3::ONE,
        radius: 1.5,
        height: 2.0,
        bounds: Bounds {
            min: [-1.5, 0.0, -1.0],
            max: [1.5, 2.0, 1.0],
        },
    };
    let targets = Targets([
        entity(OWN, EntityKind::Player, 0.0),
        entity(OTHER, EntityKind::Monster, 5.0),
    ]);
    let mut runtime = EffectRuntime::new(1);
    let camera = Camera::default().effect_camera();
    let motion = MotionSettings::default();
    let bundle = Arc::new(Effect {
        life: 10.0,
        speed: 1.0,
        shake_delay: 0.0,
        forward: 1,
        flags: 1,
        parts: vec![EffectPart {
            common: PartCommon {
                state: 0,
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::Zero,
                start_time: 0.0,
                life: 10.0,
                fade_in: 0.0,
                fade_out: 0.0,
                hide_time: 0.0,
                show_time: 0.0,
                offset: [0.0; 3],
                velocity: [0.0; 3],
                acceleration: [0.0; 3],
                spin: [0.0; 3],
                frame_rate: 0.0,
                frame_flags: 0,
                frames: vec![None],
            },
            kind: PartKind::Ground(GroundPart {
                size: [1.0, 1.0],
                grow: [0.0; 2],
                lift: 0.0,
                flags: 0,
            }),
        }],
    });
    for (_, request, tuning) in fire.projectiles() {
        runtime
            .start_tuned_bundle(bundle.clone(), request, &targets, &camera, motion, tuning)
            .unwrap();
    }
    let angles: Vec<_> = runtime
        .requests()
        .iter()
        .map(|effect| {
            let direction = effect.placement.direction();
            direction.x.atan2(direction.z)
        })
        .collect();
    assert_eq!(angles.len(), 3);
    for (angle, expected) in angles.into_iter().zip([-0.2, 0.0, 0.2]) {
        assert_close(angle, expected);
    }

    let mut hits = Vec::new();
    let frame = EffectFrame {
        camera: &camera,
        ground: &FlatGround {
            height: 0.0,
            lift: 0.0,
        },
        detail: EffectDetail::Full,
    };
    for _ in 0..20 {
        runtime.update_effects(
            0.05,
            frame,
            &targets,
            motion,
            ProjectileSettings::default(),
            |hit| hits.push(hit),
        );
    }
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].target, Some(OTHER));
    for _ in 0..2 {
        front.skill_projectile_hit(hits[0]);
    }
    let reports: Vec<_> = log
        .messages()
        .into_iter()
        .filter(|entry| matches!(entry.message, ClientMessage::ProjectileHit { .. }))
        .collect();
    assert!(
        matches!(reports.as_slice(), [entry] if entry.message == ClientMessage::ProjectileHit {
            cast: 91, target: Some(OTHER), point: hits[0].point.to_array(), projectile: hits[0].projectile
        })
    );
}

/// SKC-053, FXR-095 (Q-2650): with `skills.straight_shots` a three-arrow shot of motion `point` flies on past its
/// landing, and each arrow reports its own hit with its index: up close all three meet the monster, and the client
/// sends three `ProjectileHit`s, `projectile` 0, 1 and 2, each once. Without the switch the same fan reports once.
#[test]
fn skc_053_q_2650_straight_shots_report_each_arrow_with_its_index() {
    use cs_formats::{
        effect::{Effect, EffectPart, GroundPart, PartCommon, PartKind},
        mesh::{BlendFactor, Bounds},
    };
    use cs_world::effects::{
        EffectDetail, FlatGround,
        hit::{EffectEntity, EffectWorld, EntityKind, ProjectileSettings},
        instance::EffectRuntime,
        motion::MotionSettings,
        part::EffectFrame,
    };
    use std::sync::Arc;

    struct Targets([EffectEntity; 2]);
    impl EffectWorld for Targets {
        fn entity(&self, id: u32) -> Option<EffectEntity> {
            self.0.iter().copied().find(|entity| entity.id == id)
        }
        fn local_player(&self) -> Option<EffectEntity> {
            self.entity(OWN)
        }
        fn characters(&self) -> &[EffectEntity] {
            &self.0
        }
        fn hostile(&self, shooter: u32, target: u32) -> bool {
            shooter == OWN && target == OTHER
        }
    }
    let entity = |id, kind, z| EffectEntity {
        id,
        kind,
        position: Vec3::Z * z,
        heading: 0.0,
        scale: Vec3::ONE,
        radius: 1.5,
        height: 2.0,
        bounds: Bounds {
            min: [-1.5, 0.0, -1.0],
            max: [1.5, 2.0, 1.0],
        },
    };
    let targets = Targets([
        entity(OWN, EntityKind::Player, 0.0),
        entity(OTHER, EntityKind::Monster, 5.0),
    ]);
    let bundle = Arc::new(Effect {
        life: 10.0,
        speed: 1.0,
        shake_delay: 0.0,
        forward: 1,
        flags: 1,
        parts: vec![EffectPart {
            common: PartCommon {
                state: 0,
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::Zero,
                start_time: 0.0,
                life: 10.0,
                fade_in: 0.0,
                fade_out: 0.0,
                hide_time: 0.0,
                show_time: 0.0,
                offset: [0.0; 3],
                velocity: [0.0; 3],
                acceleration: [0.0; 3],
                spin: [0.0; 3],
                frame_rate: 0.0,
                frame_flags: 0,
                frames: vec![None],
            },
            kind: PartKind::Ground(GroundPart {
                size: [1.0, 1.0],
                grow: [0.0; 2],
                lift: 0.0,
                flags: 0,
            }),
        }],
    });
    let camera = Camera::default().effect_camera();
    let motion = MotionSettings::default();
    let frame = EffectFrame {
        camera: &camera,
        ground: &FlatGround {
            height: 0.0,
            lift: 0.0,
        },
        detail: EffectDetail::Full,
    };
    for (settings, straight) in [
        ("predict=false\nstraight_shots=true", true),
        ("predict=false", false),
    ] {
        let script = world().on_send(request(1, 1, Some(OTHER)), [(0, fire(OWN, 91, 1, Some(1), 1.0))]);
        let (mut front, mut clock, log) = movement_session_from(script, &source(settings), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("projectile_effect", 4u32)
                            .with("projectile_count", 3u8)
                            .with("projectile_spread", 0.2),
                    ],
                ),
            );
        });
        step_player(&mut front, &mut clock);
        front.request_cast(1, Some(OTHER));
        step_player(&mut front, &mut clock);
        step_player(&mut front, &mut clock);
        let visuals = front.take_skill_visuals();
        let fire = visuals
            .iter()
            .find_map(|visual| match visual {
                CastVisual::Fire(fire) => Some(fire),
                _ => None,
            })
            .unwrap();
        assert_eq!(fire.straight, straight);
        let mut runtime = EffectRuntime::new(1);
        let mut indices = Vec::new();
        for (index, request, tuning) in fire.projectiles() {
            assert_eq!(tuning.fly_on, straight);
            indices.push(index);
            runtime
                .start_tuned_bundle(bundle.clone(), request, &targets, &camera, motion, tuning)
                .unwrap();
        }
        assert_eq!(indices, [0, 1, 2]);
        let mut hits = Vec::new();
        for _ in 0..20 {
            runtime.update_effects(
                0.05,
                frame,
                &targets,
                motion,
                ProjectileSettings::default(),
                |hit| hits.push(hit),
            );
        }
        for hit in &hits {
            assert_eq!(hit.target, Some(OTHER));
            for _ in 0..2 {
                front.skill_projectile_hit(*hit);
            }
        }
        let mut reports: Vec<_> = log
            .messages()
            .into_iter()
            .filter_map(|entry| match entry.message {
                ClientMessage::ProjectileHit {
                    cast,
                    target,
                    projectile,
                    ..
                } => Some((cast, target, projectile)),
                _ => None,
            })
            .collect();
        reports.sort_unstable();
        // The middle arrow flies straight at the monster and meets it first.
        let expected = if straight {
            vec![(91, Some(OTHER), 0), (91, Some(OTHER), 1), (91, Some(OTHER), 2)]
        } else {
            vec![(91, Some(OTHER), hits[0].projectile)]
        };
        assert_eq!(reports, expected, "straight {straight}: {hits:?}");
    }
}

/// SKC-053 (Q-2661): under `skills.straight_shots` only a shot at a target the caster may attack, of a skill that
/// draws a `projectile_effect`, flies straight: the own shot at the monster does; one of the same skill at the own
/// player (no one the caster may attack) and one of a skill that draws no projectile do not, and land as before.
#[test]
fn skc_053_q_2661_a_shot_at_a_friend_or_drawing_nothing_is_not_straight() {
    let shot = |cast, skill, target| ServerMessage::SkillFire {
        caster: OWN,
        cast,
        skill,
        target: Some(target),
        point: None,
        item: None,
        landing: 1.0,
        seq: None,
        cooldown: None,
    };
    let script = world()
        .at(2, shot(71, 1, OTHER))
        .at(4, shot(72, 1, OWN))
        .at(6, shot(73, 2, OTHER));
    let (mut front, mut clock, _log) =
        movement_session_from(script, &source("predict=false\nstraight_shots=true"), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1).with("projectile_effect", 4u32).with("flight_speed", 4.0),
                        row(2).with("flight_speed", 4.0),
                    ],
                ),
            );
        });
    let mut fires = Vec::new();
    for _ in 0..10 {
        step_player(&mut front, &mut clock);
        fires.extend(
            front
                .take_skill_visuals()
                .into_iter()
                .filter_map(|visual| match visual {
                    CastVisual::Fire(fire) => Some((fire.token, fire.straight)),
                    _ => None,
                }),
        );
    }
    let straight: Vec<_> = fires.iter().map(|(_, straight)| *straight).collect();
    assert_eq!(straight, [true, false, false], "{fires:?}");
}

/// SKC-054 (Q-2650): under `skills.straight_shots` each `SkillEffect` with `projectile` stops that projectile only
/// and is a landing of its own: the arrow that missed (blocked, no entries) stops and shows nothing, and each arrow
/// that hit plays the skill's `target_effect`, the second one too, not as an over-time tick. A `SkillEffect` without
/// `projectile` after the landing stays a tick.
#[test]
fn skc_054_q_2650_a_straight_shots_effect_stops_its_arrow_and_lands_on_its_own() {
    let hit = |hp_pct| SkillHit {
        target: OTHER,
        result: SkillHitResult::Hit,
        hp: -5,
        mp: 0,
        hp_pct,
    };
    let effect = |projectile, entries: Vec<SkillHit>| ServerMessage::SkillEffect {
        cast: 91,
        skill: 1,
        caster: Some(OWN),
        point: None,
        blocked: entries.is_empty(),
        projectile,
        entries,
    };
    let script = world().on_send(
        request(1, 1, Some(OTHER)),
        [
            (0, fire(OWN, 91, 1, Some(1), 1.0)),
            (2, effect(Some(1), vec![])),
            (4, effect(Some(0), vec![hit(80)])),
            (6, effect(Some(2), vec![hit(60)])),
            (8, effect(None, vec![hit(50)])),
        ],
    );
    let (mut front, mut clock, _log) =
        movement_session_from(script, &source("predict=false\nstraight_shots=true"), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1)
                            .with("projectile_effect", 4u32)
                            .with("projectile_count", 3u8)
                            .with("projectile_spread", 0.2)
                            .with("target_effect", 5u32),
                    ],
                ),
            );
        });
    step_player(&mut front, &mut clock);
    front.request_cast(1, Some(OTHER));
    let mut steps = Vec::new();
    for _ in 0..14 {
        step_player(&mut front, &mut clock);
        let visuals = front.take_skill_visuals();
        let stops: Vec<_> = visuals
            .iter()
            .filter_map(|visual| match visual {
                CastVisual::StopProjectile { projectile, .. } => Some(format!("stop {projectile}")),
                CastVisual::Stop {
                    flight_only: true, ..
                } => Some("stop all".to_owned()),
                CastVisual::Land { effect, .. } => Some(format!("land {effect}")),
                _ => None,
            })
            .collect();
        steps.extend(stops);
    }
    assert_eq!(
        steps,
        ["stop 1", "stop 0", "land 5", "stop 2", "land 5"],
        "the tick after the arrows plays nothing"
    );
    assert_eq!(store(&front).get(OTHER).unwrap().hp_pct, 50);
}

#[test]
fn t_skc_05_scripted_stages_use_the_target_and_independent_buddy() {
    let source = source("check_order=['rule.buddy','target','rule','sight']");
    let rule_source = source.clone().with(cs_profile::MANIFEST_ID,
        "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']\nrules=['skill_client_check']")
        .with("profile/rules/cast.luau", r#"
return {
    skill_client_check = function(character, skill, target, point, stage)
        if stage == "buddy" and skill.id == 1 and target.id == 11 and character.selected_buddy == 99 then
            return { kind = "not_allowed", text = "skills.class_mp", colour = 0xffaabbcc }
        end
        return { kind = "ok" }
    end,
}
"#);
    let (mut front, mut clock, log) = movement_session_from(world(), &source, |content| {
        content
            .tables
            .insert("skills".into(), table("skills", vec![row(1)]));
        let (_, host) = cs_engine::assets::load_item_profile(
            &rule_source,
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        assert!(host.as_ref().unwrap().is_scripted("skill_client_check"));
        content.set_skill_rule_host(host.map(|host| std::sync::Arc::new(std::sync::Mutex::new(host))));
    });
    step_player(&mut front, &mut clock);
    front.set_skill_buddy(Some(99));
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert_eq!(posted(&front), Some("Class MP Fixture"));
    assert_eq!(front.hud().unwrap().lines().back().unwrap().colour, 0xffaabbcc);
    assert!(casts(&log).is_empty());
    front.set_skill_buddy(None);
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 1, Some(OTHER))]);
}

#[test]
fn t_skc_054_melee_skill_miss_strikes_once_at_the_casters_hit_event() {
    use cs_world::entities::strike::Outcome;

    let script = world().on_send(
        ClientMessage::Emote { action: 7 },
        [
            (0, fire(OWN, 92, 3, None, 0.0)),
            (
                0,
                ServerMessage::SkillEffect {
                    cast: 92,
                    skill: 3,
                    caster: Some(OWN),
                    point: None,
                    blocked: false,
                    projectile: None,
                    entries: vec![SkillHit {
                        target: OTHER,
                        result: SkillHitResult::Miss,
                        hp: 0,
                        mp: 0,
                        hp_pct: 100,
                    }],
                },
            ),
        ],
    );
    let skills = table(
        "skills",
        vec![
            row(3)
                .with("cast_action", "melee_fixture")
                .with("flags", vec!["melee_strike"]),
        ],
    );
    let source = source("weapon_kinds=[{name='grip',right=[],left=[]}]")
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            "profile/entities/bindings.toml",
            "[[binding]]
kind=['player']
action='melee_fixture'
weapon='grip'
clips=['melee']",
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        content.tables.insert("skills".into(), skills);
    });
    step_player(&mut front, &mut clock);
    let (skeleton, timeline) = fixture_rig();
    let clips = fixture_clips();
    let target_clips =
        ClipTable::new(vec![Clip::new("idle", 0.0, 1.0), Clip::new("hit", 4.0, 16.0)]).unwrap();
    let layers = Layers::default();
    let mut actors = [(OWN, &clips), (OTHER, &target_clips)].map(|(id, clips)| {
        attach(&mut front, id, clips);
        (
            id,
            Animation::new(&skeleton, &timeline, clips, 0, &layers, SpeedLimits::default()).unwrap(),
        )
    });
    front.send_world(ClientMessage::Emote { action: 7 }).unwrap();
    let mut struck = false;
    for _ in 0..12 {
        animate_step(&mut front, &mut clock, &mut actors);
        let impacts: Vec<_> = front.world_entities_mut().unwrap().drain_impacts().collect();
        if let Some(impact) = impacts.first() {
            assert!(!struck);
            assert_eq!(impacts.len(), 1);
            assert_eq!(impact.attack.target, OTHER);
            assert_eq!(impact.attack.result, Outcome::Hit);
            assert!((36.0..=37.5).contains(&actors[0].1.main().frame));
            assert_eq!(actors[1].1.main().clip, 1);
            struck = true;
        } else if !struck {
            assert_eq!(actors[1].1.main().clip, 0);
        }
    }
    assert!(struck);
}

#[test]
fn t_skc_051_weapon_rows_select_skill_clips_independently_of_stance() {
    let clips = ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("prepare", 2.0, 16.0),
        Clip::new("prepare_grip", 18.0, 32.0),
        Clip::new("prepare_stance", 34.0, 48.0),
    ])
    .unwrap();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    for (setting, expected) in [
        ("weapon_kinds=[{name='grip',right=[],left=[]}]", 2),
        ("weapon_kinds=[{name='grip',right=[8]}]", 1),
        ("", 3),
    ] {
        let (mut front, mut clock, _) = movement_session_from(world(), &source(setting), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![row(1).with("cast_time", 0.4).with("cast_action", "prepare")],
                ),
            );
        });
        step_player(&mut front, &mut clock);
        let now = front.front_time().now;
        front.world_entities_mut().unwrap().attach_model(
            OWN,
            cs_world::entities::anim::Model {
                asset: "fixture".into(),
                clips: std::sync::Arc::new(clips.clone()),
                look: None,
                weapon: "stance".into(),
                upper: false,
                placeholder: false,
                turns: true,
                scale: 1.0,
                remove_on_death: false,
            },
            None,
            false,
            now,
        );
        front.request_cast(1, Some(OTHER));
        let animation =
            Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap();
        let mut actor = [(OWN, animation)];
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(actor[0].1.main().clip, expected, "{setting}");
    }
}

#[test]
fn t_skc_052_predicts_fire_on_the_rounded_tick_and_keeps_cast_stretch() {
    let rules = source("").with(cs_profile::MANIFEST_ID,
        "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']\nrules=['skill_timing']")
        .with("profile/rules/cast.luau",
            "return { skill_timing = function() return {cast_time=0.4,cooldown=0,fire_at=0.26} end }");
    let (mut front, mut clock, _) = movement_session_from(world(), &source(""), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("cast_time", 1.0)
                        .with("cast_action", "prepare")
                        .with("release_effect", 9_u32),
                ],
            ),
        );
        let (_, host) = cs_engine::assets::load_item_profile(
            &rules,
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        content.set_skill_rule_host(host.map(|host| std::sync::Arc::new(std::sync::Mutex::new(host))));
    });
    let clips = fixture_clips();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    let started = front.front_time().now;
    let mut fired = None;
    while front.front_time().now < started + 0.3 {
        let elapsed = front.front_time().now - started;
        for effect in front.take_skill_visuals() {
            if matches!(effect, CastVisual::Fire(_)) {
                assert!(fired.replace(elapsed).is_none());
            }
        }
        assert_eq!(actor[0].1.main().clip, 1);
        let frame = actor[0].1.main().frame;
        assert!(
            (frame - (2.0 + elapsed as f32 * 75.0)).abs() < 0.1,
            "frame {frame} at {elapsed}s"
        );
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!((fired.unwrap() - 0.15).abs() < 1e-6);
}

/// T-SKC-06 (SKC-052, SKS-034; Q-2390): the own predicted fire comes at start + ⌈(cast time × `fire_at` +
/// `fire_delay`) × 20⌉ ticks: a `skill_timing` rule giving a 0.4 s cast time, `fire_at` 0.26 and a `fire_delay` of
/// 0.2 s fires the cast at ⌈6.08⌉ = 7 ticks, 0.35 s after the trigger, not at the 0.15 s it would without the delay.
/// The rule's `fire_delay` output is the profile's (the server half of Q-2390).
#[test]
fn skc_052_q_2390_the_predicted_fire_waits_its_fire_delay() {
    let rules = source("").with(cs_profile::MANIFEST_ID,
        "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']\nrules=['skill_timing']")
        .with("profile/rules/cast.luau",
            "return { skill_timing = function() return {cast_time=0.4,cooldown=0,fire_at=0.26,fire_delay=0.2} end }");
    let (mut front, mut clock, _) = movement_session_at_step(world(), &source(""), "0.01", |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(1).with("cast_time", 1.0).with("release_effect", 9_u32)],
            ),
        );
        let (_, host) = cs_engine::assets::load_item_profile(
            &rules,
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        content.set_skill_rule_host(host.map(|host| std::sync::Arc::new(std::sync::Mutex::new(host))));
    });
    step_player(&mut front, &mut clock);
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    let started = front.front_time().now;
    let mut fired = None;
    while front.front_time().now < started + 0.6 {
        step_player(&mut front, &mut clock);
        let elapsed = front.front_time().now - started;
        for effect in front.take_skill_visuals() {
            if matches!(effect, CastVisual::Fire(_)) {
                assert!(fired.replace(elapsed).is_none(), "one fire");
            }
        }
    }
    let fired = fired.expect("the cast fired");
    assert!((fired - 0.35).abs() < 1e-3, "fired {fired} s after the trigger");
}

/// A frame of 1/30 s.
const STEP_30: &str = "0.0333333";

/// SKC-052 (Q-2367, Q-2370): skill 1 is cast on the caster itself in 0.75 s, with no action whose hit event a
/// landing waits for. The server starts it on the request (cast 8) and then sends `replies`, each its stub ticks of
/// 1/30 s after the request went out; frames last `step` seconds.
fn full_time_session(step: &str, replies: Vec<(u32, ServerMessage)>) -> (FrontRuntime, FrameLoop, Recording) {
    let mut messages = vec![(0, start(OWN, 8, 1, Some(1), 0.75))];
    messages.extend(replies);
    let script = world().on_send(request(1, 1, None), messages);
    let (mut front, mut clock, log) = movement_session_at_step(script, &source(""), step, |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("aim", "self")
                        .with("affects", "self")
                        .with("cast_time", 0.75),
                ],
            ),
        );
    });
    step_player(&mut front, &mut clock);
    (front, clock, log)
}

/// The own fire lines (`skills.messages.using`) shown so far.
fn fire_lines(front: &FrontRuntime) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == "Fire Fixture")
        .count()
}

/// The back steps sent so far.
fn back_moves(log: &Recording) -> usize {
    log.messages()
        .iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Back,
                    ..
                }
            )
        })
        .count()
}

/// Keys skill 1 in the frame just played and plays a little over a second of frames of `step` seconds. Before the
/// first frame whose time after the key's frame `press` accepts, the back key goes down, so that frame takes it.
/// Returns the time after the key's frame of the frame that first showed the fire, if one did.
fn play_cast(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    step: &str,
    press: impl Fn(f64) -> bool,
) -> Option<f64> {
    let seconds = f64::from(step.parse::<f32>().unwrap());
    let keyed = front.front_time().now;
    front.request_cast(1, None);
    let (mut fired, mut pressed) = (None, false);
    for _ in 0..(1.1 / seconds).ceil() as usize {
        if !pressed && press(front.front_time().now + seconds - keyed) {
            key(front, KeyCode::KeyS, true);
            pressed = true;
        }
        step_player(front, clock);
        if fired.is_none() && fire_lines(front) > 0 {
            fired = Some(front.front_time().now - keyed);
        }
    }
    fired
}

/// T-SKC-06 (SKC-052, Q-2367, Q-2370): a 0.75 s cast fires on the first frame at or after 0.75 s past the frame
/// that took its key, never on the frame before, at 30, 60 and 24 frames a second.
#[test]
fn skc_052_q_2367_the_own_fire_comes_on_the_first_frame_at_or_after_its_full_time() {
    for step in [STEP_30, "0.0166667", "0.0416667"] {
        let (mut front, mut clock, _) = full_time_session(step, vec![]);
        let seconds = f64::from(step.parse::<f32>().unwrap());
        let fired = play_cast(&mut front, &mut clock, step, |_| false)
            .unwrap_or_else(|| panic!("{step}: the cast never fired"));
        assert!(fired >= 0.75, "{step}: fired {fired} s after the key's frame");
        assert!(
            fired - seconds < 0.75,
            "{step}: fired {fired} s after the key's frame, a frame late"
        );
        assert_eq!(fire_lines(&front), 1, "{step}");
    }
}

/// T-SKC-06 (SKC-052, SKC-056, Q-2367, Q-2370): with no server fire come, the back key taken in the frame the cast's
/// predicted fire falls in cancels the cast: it never fires, the back step goes out and the cast's lock is gone.
#[test]
fn skc_052_q_2367_a_back_key_in_the_fires_own_frame_cancels_the_cast() {
    let (mut front, mut clock, log) = full_time_session(STEP_30, vec![]);
    let backs = back_moves(&log);
    let fired = play_cast(&mut front, &mut clock, STEP_30, |at| at >= 0.75);
    assert_eq!(fired, None, "the cancel taken in the fire's frame wins");
    assert!(back_moves(&log) > backs, "the back step went out");
    assert!(!front.world_controls().unwrap().mover.locks.casting);
}

/// T-SKC-06 (SKC-052, Q-2367, Q-2370): the back key taken one frame after the fire's frame cancels nothing: the
/// cast has fired, and its landing, which comes later, is still shown.
#[test]
fn skc_052_q_2367_a_back_key_a_frame_after_the_fire_cancels_nothing() {
    let effect = ServerMessage::SkillEffect {
        cast: 8,
        skill: 1,
        caster: Some(OWN),
        point: None,
        blocked: false,
        projectile: None,
        entries: vec![SkillHit {
            target: OTHER,
            result: SkillHitResult::Hit,
            hp: -9,
            mp: 0,
            hp_pct: 40,
        }],
    };
    let (mut front, mut clock, log) = full_time_session(STEP_30, vec![(26, effect)]);
    let seconds = f64::from(STEP_30.parse::<f32>().unwrap());
    let backs = back_moves(&log);
    let fired = play_cast(&mut front, &mut clock, STEP_30, |at| at >= 0.75 + seconds);
    let fired = fired.expect("the cast fired before the key");
    assert!(
        fired >= 0.75 && fired - seconds < 0.75,
        "fired {fired} s after the key's frame"
    );
    assert!(back_moves(&log) > backs, "the back step went out");
    assert_eq!(fire_lines(&front), 1);
    assert_eq!(
        store(&front).get(OTHER).unwrap().hp_pct,
        40,
        "the landing after the key is still shown"
    );
}

#[test]
fn t_skc_059_own_battle_music_starts_on_request_even_without_prediction() {
    let (mut front, mut clock, log) = movement_session_from(world(), &source("predict=false"), |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(1).with("cast_time", 0.4).with("affects", "enemies")],
            ),
        );
    });
    step_player(&mut front, &mut clock);
    front.request_cast(1, Some(OTHER));
    step_player(&mut front, &mut clock);
    assert_eq!(casts(&log), [request(1, 1, Some(OTHER))]);
    assert!(front.take_skill_battle_music());
    assert!(!front.take_skill_battle_music());
}

#[test]
fn t_aud_052_battle_music_uses_caster_and_cast_stage() {
    use cs_client::session::messages::{CompanionRole, SpawnCompanion};

    const NPC: u32 = 12;
    const FAMILIAR: u32 = 13;
    const FOREIGN_FAMILIAR: u32 = 14;
    let pet = |id, owner| {
        let mut spawn = target_spawn(id, EntityKind::Npc, 1.0, 2.0, 1, 0);
        if let ServerMessage::EntitySpawn { companion, .. } = &mut spawn {
            *companion = Some(SpawnCompanion {
                owner,
                role: CompanionRole::Familiar,
                kind: 1,
            });
        }
        spawn
    };
    for others in [false, true] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 5.0, 2, 0))
            .at(0, target_spawn(NPC, EntityKind::Npc, 2.0, 3.0, 2, 0))
            .at(0, pet(FAMILIAR, OWN))
            .at(0, pet(FOREIGN_FAMILIAR, OTHER))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(0, start(FAMILIAR, 10, 1, None, 0.5))],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(0, fire(FAMILIAR, 10, 1, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 3 },
                [(0, start(OTHER, 11, 1, None, 0.5))],
            )
            .on_send(
                ClientMessage::Emote { action: 4 },
                [(0, fire(OTHER, 11, 1, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 5 },
                [(0, fire(OTHER, 12, 1, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 6 },
                [(0, start(NPC, 13, 1, None, 0.5))],
            )
            .on_send(
                ClientMessage::Emote { action: 7 },
                [(0, fire(NPC, 14, 1, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 8 },
                [(0, fire(OTHER, 15, 2, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 9 },
                [(0, fire(OTHER, 16, 3, None, 0.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 10 },
                [(0, fire(FOREIGN_FAMILIAR, 17, 1, None, 0.0))],
            );
        let fixture = source("")
            .with(
                cs_profile::MANIFEST_ID,
                "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills','audio']",
            )
            .with("profile/audio.toml", format!("battle_on_others_casts={others}"));
        let (mut front, mut clock, _) = movement_session_from(script, &fixture, |content| {
            npc_templates(content);
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![
                        row(1).with("affects", "enemies"),
                        row(2)
                            .with("affects", "enemies")
                            .with("flags", vec!["no_battle_music"]),
                        row(3).with("affects", "friends"),
                    ],
                ),
            );
        });
        step_player(&mut front, &mut clock);
        for (action, expected) in (1..).zip([
            true, false, others, false, others, false, false, false, false, false,
        ]) {
            front.send_world(ClientMessage::Emote { action }).unwrap();
            step_player(&mut front, &mut clock);
            assert_eq!(
                front.take_skill_battle_music(),
                expected,
                "action {action}, others={others}"
            );
        }
    }
}

#[test]
fn t_aud_051_fading_music_stays_playing_and_cannot_restart() {
    use cs_audio::{
        game::{
            events::{DecodedAssets, SoundPlayback, SoundTable},
            log::SoundProbe,
            music::MusicPlayer,
        },
        mixer::Mixer,
    };
    let table = SoundTable::bind(table(
        "sound",
        vec![
            RowInput::new(())
                .with("id", 1_u32)
                .with("asset", "audio/fixture.flac")
                .with("kind", "music")
                .with("max_instances", 1_u8),
        ],
    ))
    .unwrap();
    let mut mixer = Mixer::new(Default::default(), Default::default()).unwrap();
    let mut assets = DecodedAssets::new(|_: &str| {
        Ok(std::sync::Arc::from(
            include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac").as_slice(),
        ))
    });
    let mut music = MusicPlayer::new(false, 1);
    let mut probe = SoundProbe::new(0);
    let mut play = |music: &mut MusicPlayer, mixer: &mut Mixer| {
        let mut playback = SoundPlayback::new(mixer, &table, &mut assets).with_probe(
            &mut probe,
            Default::default(),
            Default::default(),
        );
        assert!(music.play(&mut playback, 1, 1.0, Duration::ZERO, true).unwrap());
    };
    play(&mut music, &mut mixer);
    music.stop_all(&mut mixer, Duration::from_millis(10));
    mixer.render(&mut [[0.0; 2]; 240]);
    assert!(music.is_playing(&mixer, 1));
    play(&mut music, &mut mixer);
    mixer.render(&mut [[0.0; 2]; 241]);
    assert!(!music.is_playing(&mixer, 1));
    play(&mut music, &mut mixer);
    assert_eq!(probe.records().len(), 2);
}

/// How the own player keeps running through the cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunDrive {
    Forward,
    AutoRun,
    MouseSteer,
}

const SPEED_STAT: u16 = 17;
/// The server's answer comes eight ticks (a 400 ms round trip) after the request.
const ANSWER_TICKS: u32 = 8;
/// Close enough ahead that a steering destination frozen for the round trip is reached.
const STEER_CURSOR: CursorPosition = CursorPosition { x: 400.0, y: 330.0 };

fn run_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
    ])
    .unwrap()
}

/// An instant main self-buff (skill 1, and a second one, skill 2) with no cast clip, no caster effect
/// and no cast time, answered after [`ANSWER_TICKS`] by its fire and a 150 % move speed.
fn self_buff_session(busy: bool) -> (FrontRuntime, FrameLoop, Recording) {
    let fire = ServerMessage::SkillFire {
        caster: OWN,
        cast: 30,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq: Some(1),
        cooldown: None,
    };
    let effect = ServerMessage::SkillEffect {
        cast: 30,
        skill: 1,
        caster: Some(OWN),
        point: None,
        blocked: false,
        projectile: None,
        entries: vec![],
    };
    let faster = ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 100,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
        stats: vec![cs_client::session::messages::StatValue {
            id: SPEED_STAT,
            value: 150,
        }],
    };
    let script = WorldScript::new(OWN).on_send(
        request(1, 1, None),
        [
            (ANSWER_TICKS, fire),
            (ANSWER_TICKS, effect),
            (ANSWER_TICKS, faster),
        ],
    );
    let settings = format!("busy_through_action={busy}");
    movement_session_from(script, &source(&settings), |content| {
        let buff = |id| {
            row(id)
                .with("aim", "self")
                .with("affects", "self")
                .with("cast_time", 0.0)
        };
        content
            .tables
            .insert("skills".into(), table("skills", vec![buff(1), buff(2)]));
        content.tables.insert(
            "stats".into(),
            table(
                "stats",
                vec![
                    RowInput::new(())
                        .with("id", u32::from(SPEED_STAT))
                        .with("key", "move_speed"),
                ],
            ),
        );
    })
}

fn steer_button(front: &mut FrontRuntime, state: ButtonState) {
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state,
        position: STEER_CURSOR,
        synthetic: false,
    });
}

fn start_running(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>)],
    drive: RunDrive,
) {
    match drive {
        RunDrive::Forward => key(front, KeyCode::KeyW, true),
        RunDrive::AutoRun => {
            key(front, KeyCode::KeyE, true);
            animate_step(front, clock, actor);
            key(front, KeyCode::KeyE, false);
        }
        RunDrive::MouseSteer => {
            front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
            steer_button(front, ButtonState::Pressed);
        }
    }
    for _ in 0..12 {
        animate_step(front, clock, actor);
    }
    assert_eq!(
        front.world_controls().unwrap().mover.mode,
        cs_world::movement::Mode::Run,
        "{drive:?} runs before the cast"
    );
}

fn own_rate(front: &FrontRuntime) -> f32 {
    store(front).own_entity().unwrap().motion.displayed.animation_rate
}

fn move_stops(log: &Recording, from: usize) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .skip(from)
        .map(|entry| entry.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Stop,
                    ..
                }
            )
        })
        .collect()
}

/// SKC-050, INP-088, ENT-051, ENT-058, INP-071: an instant self-buff without a cast clip, cast while
/// running, ends at its predicted fire: no input lock, the run clip plays on from where it was, no
/// stop is sent, and only the clip's rate follows the faster speed.
fn hold_run_through_instant_self_buff(busy: bool, drive: RunDrive) {
    let (mut front, mut clock, log) = self_buff_session(busy);
    let clips = run_clips();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    start_running(&mut front, &mut clock, &mut actor, drive);
    let run = clips.index_of("run").unwrap();
    assert_eq!(actor[0].1.main().clip, run, "{drive:?}");
    assert_close(own_rate(&front), 1.0);
    let sent = log.messages().len();
    let fps = timeline.frame_rate();
    let mut frame = actor[0].1.main().frame;
    let loops = actor[0].1.main().loop_count;
    front.request_cast(1, None);
    for step in 0..2 * ANSWER_TICKS {
        animate_step(&mut front, &mut clock, &mut actor);
        let dt = front.front_time().dt;
        let context = format!("busy={busy} {drive:?} step {step}");
        let controls = front.world_controls().unwrap();
        assert!(
            !controls.mover.locks.casting,
            "{context}: the cast ended at its predicted fire"
        );
        assert_eq!(controls.mover.mode, cs_world::movement::Mode::Run, "{context}");
        let main = actor[0].1.main();
        assert_eq!(main.clip, run, "{context}: the run clip keeps playing");
        assert_eq!(main.loop_count, loops, "{context}: the run clip did not restart");
        let expected = frame + fps * dt * own_rate(&front);
        assert!(
            (main.frame - expected).abs() < 1e-3,
            "{context}: frame {} after {frame}, expected {expected}",
            main.frame
        );
        frame = main.frame;
    }
    assert_eq!(casts(&log).len(), 1);
    assert_eq!(
        move_stops(&log, sent),
        [],
        "busy={busy} {drive:?}: no stop is sent"
    );
    assert_close(own_rate(&front), 1.5);
}

#[test]
fn skc_050_instant_self_buff_keeps_the_held_forward_run_clip() {
    for busy in [true, false] {
        hold_run_through_instant_self_buff(busy, RunDrive::Forward);
    }
}

#[test]
fn skc_050_instant_self_buff_keeps_the_auto_run_clip() {
    for busy in [true, false] {
        hold_run_through_instant_self_buff(busy, RunDrive::AutoRun);
    }
}

#[test]
fn skc_050_instant_self_buff_keeps_the_mouse_steered_run_clip() {
    for busy in [true, false] {
        hold_run_through_instant_self_buff(busy, RunDrive::MouseSteer);
    }
}

/// INP-088, SKC-050: the movement keys are not dropped between an instant self-buff's predicted fire
/// and its `SkillFire`: releasing forward there stops the run at once.
#[test]
fn inp_088_releasing_forward_after_an_instant_self_buff_stops_the_run() {
    for busy in [true, false] {
        let (mut front, mut clock, log) = self_buff_session(busy);
        step_player(&mut front, &mut clock);
        key(&mut front, KeyCode::KeyW, true);
        for _ in 0..6 {
            step_player(&mut front, &mut clock);
        }
        let sent = log.messages().len();
        front.request_cast(1, None);
        step_player(&mut front, &mut clock);
        key(&mut front, KeyCode::KeyW, false);
        step_player(&mut front, &mut clock);
        assert_eq!(
            front.world_controls().unwrap().mover.mode,
            cs_world::movement::Mode::Stopped,
            "busy={busy}"
        );
        assert_eq!(move_stops(&log, sent).len(), 1, "busy={busy}");
    }
}

/// SKC-050: an instant main skill without a cast clip is not `busy` after its predicted fire, so the
/// next main skill is sent at once rather than refused.
#[test]
fn skc_050_next_main_skill_follows_an_instant_self_buff_without_waiting() {
    for busy in [true, false] {
        let (mut front, mut clock, log) = self_buff_session(busy);
        step_player(&mut front, &mut clock);
        front.request_cast(1, None);
        step_player(&mut front, &mut clock);
        front.request_cast(2, None);
        step_player(&mut front, &mut clock);
        assert_eq!(
            casts(&log),
            [request(1, 1, None), request(2, 2, None)],
            "busy={busy}: {:?}",
            posted(&front)
        );
    }
}

/// The steps (0.05 s) the `strike` clip spans: 15 frames, half a second at the rig's 30 fps.
const STRIKE_FRAMES: u32 = 10;
const FAR_CURSOR: CursorPosition = CursorPosition { x: 520.0, y: 200.0 };

fn strike_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
    ])
    .unwrap()
}

/// An instant main self-aimed skill (1) whose `cast_action` binds to the `strike` clip, on the upper
/// body when `upper` is true, under `skills.busy_through_action`; the server answers it with its
/// fire at once. `script` adds the world around the player.
fn upper_strike_session(script: WorldScript, upper: bool) -> (FrontRuntime, FrameLoop, Recording) {
    strike_session(script, upper, true)
}

/// [`upper_strike_session`] with `skills.busy_through_action = busy`.
fn strike_session(script: WorldScript, upper: bool, busy: bool) -> (FrontRuntime, FrameLoop, Recording) {
    strike_session_at(script, upper, busy, "0.05")
}

/// [`strike_session`] with fixed frames of `step` seconds.
fn strike_session_at(
    script: WorldScript,
    upper: bool,
    busy: bool,
    step: &str,
) -> (FrontRuntime, FrameLoop, Recording) {
    let fire = ServerMessage::SkillFire {
        caster: OWN,
        cast: 40,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq: Some(1),
        cooldown: None,
    };
    let script = script.on_send(request(1, 1, None), [(1, fire)]);
    let skills = table(
        "skills",
        vec![
            row(1)
                .with("aim", "self")
                .with("affects", "self")
                .with("cast_time", 0.0)
                .with("cast_action", "strike_fixture"),
        ],
    );
    let source = source(&format!("busy_through_action={busy}"))
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            "profile/entities/bindings.toml",
            format!(
                "[[binding]]
kind=['player']
action='strike_fixture'
clips=['strike']
upper={upper}"
            ),
        );
    movement_session_at_step(script, &source, step, |content| {
        npc_templates(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// The own model with `upper` saying whether it has an upper-body range (CHR-052), and its
/// animation over the one-joint rig with that range.
pub(super) fn attach_with_upper<'a>(
    front: &mut FrontRuntime,
    rig: &'a (Skeleton, Timeline),
    clips: &'a ClipTable,
    layers: &'a Layers,
) -> [(u32, Animation<'a>); 1] {
    let now = front.front_time().now;
    front.world_entities_mut().unwrap().attach_model(
        OWN,
        cs_world::entities::anim::Model {
            asset: "fixture".into(),
            clips: std::sync::Arc::new(clips.clone()),
            look: None,
            weapon: "none".into(),
            upper: layers.upper.is_some(),
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        },
        None,
        false,
        now,
    );
    [(
        OWN,
        Animation::new(&rig.0, &rig.1, clips, 0, layers, SpeedLimits::default()).unwrap(),
    )]
}

fn upper_layers() -> Layers {
    use cs_formats::character::{descriptor::JointRange, plug::JointRef};
    Layers {
        lower: None,
        upper: Some(JointRange {
            first: JointRef::Index(0),
            last: JointRef::Index(0),
        }),
    }
}

fn locked(front: &FrontRuntime) -> bool {
    front.world_controls().unwrap().mover.locks.casting
}

pub(super) fn own_mode(front: &FrontRuntime) -> cs_world::movement::Mode {
    front.world_controls().unwrap().mover.mode
}

/// Casts skill 1 while running and checks that its upper-body action holds the movement lock.
fn cast_into_upper_lock(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>); 1],
) {
    front.request_cast(1, None);
    animate_step(front, clock, actor);
    assert!(
        locked(front),
        "the upper-body cast action locks movement (INP-088)"
    );
    assert!(
        actor[0].1.upper().is_some(),
        "the cast action plays on the upper body"
    );
    assert_eq!(own_mode(front), cs_world::movement::Mode::Run);
}

/// Steps until the cast action's lock ends, at most twice the clip's span.
fn until_unlocked(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>)]) {
    for _ in 0..2 * STRIKE_FRAMES {
        if !locked(front) {
            break;
        }
        animate_step(front, clock, actor);
    }
    assert!(!locked(front), "the cast action's lock ended");
}

fn own_overlay(front: &FrontRuntime) -> Option<String> {
    store(front)
        .own_entity()?
        .animation_layers()
        .1
        .map(|(name, _)| name.to_owned())
}

/// T-SKC-06 (SKC-057, INP-076 step 5, INP-079; Q-2289, Q-2537): under `busy_through_action`, `move_forward` held
/// since before an instant skill's trigger ends nothing, the skill not having stopped the player: its upper-body cast
/// action plays on and keeps the cast lock while the player runs. Releasing it is a stop command that changes the movement state: on that frame the run stops,
/// the action ends and the lock with it, and a second main trigger is accepted.
#[test]
fn t_skc_06_forward_held_from_before_the_trigger_ends_nothing_and_its_release_ends_the_action() {
    let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), true);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    start_running(&mut front, &mut clock, &mut actor, RunDrive::Forward);
    cast_into_upper_lock(&mut front, &mut clock, &mut actor);
    for step in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(locked(&front), "step {step}: the held key ends nothing");
        assert!(actor[0].1.upper().is_some(), "step {step}");
        assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    }
    let sent = log.messages().len();
    key(&mut front, KeyCode::KeyW, false);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(!locked(&front), "the release ends the action on its frame");
    assert_eq!(own_overlay(&front), None);
    assert!(actor[0].1.upper().is_none());
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
    assert_eq!(move_stops(&log, sent).len(), 1);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 1, None), request(2, 1, None)]);
}

/// An instant main skill (1) whose `cast_action` is the `melee` clip (its hit event 0.2 s in), aimed at the
/// monster, which the server fires and lands at once with 40 % hp left, under `busy_through_action`; skill 2 is
/// another main skill.
fn melee_chain_session() -> (FrontRuntime, FrameLoop, Recording) {
    let landing = ServerMessage::SkillEffect {
        cast: 8,
        skill: 1,
        caster: Some(OWN),
        point: None,
        blocked: false,
        projectile: None,
        entries: vec![SkillHit {
            target: OTHER,
            result: SkillHitResult::Hit,
            hp: -9,
            mp: 0,
            hp_pct: 40,
        }],
    };
    let script = world().on_send(
        request(1, 1, Some(OTHER)),
        [(0, fire(OWN, 8, 1, Some(1), 0.0)), (0, landing)],
    );
    movement_session_from(script, &source("busy_through_action=true"), |content| {
        npc_templates(content);
        content.tables.insert(
            "skills".into(),
            table("skills", vec![row(1).with("cast_action", "melee"), row(2)]),
        );
    })
}

/// T-SKC-06 (SKC-057, SKC-054; Q-2289): pressing forward while an instant skill's cast action plays ends the action
/// on that frame, before its hit event: the player runs, the lock is gone, the skill's damage, which waited for the
/// hit event, shows at once, and a second main trigger is accepted.
#[test]
fn t_skc_06_pressing_forward_ends_an_instant_cast_action_and_its_damage_still_shows() {
    let (mut front, mut clock, log) = melee_chain_session();
    let clips = fixture_clips();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    let hp = store(&front).get(OTHER).unwrap().hp_pct;
    front.request_cast(1, Some(OTHER));
    for _ in 0..2 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(locked(&front));
    assert_eq!(own_overlay(&front).as_deref(), Some("melee"));
    assert_eq!(
        store(&front).get(OTHER).unwrap().hp_pct,
        hp,
        "the landing waits for the hit event"
    );
    key(&mut front, KeyCode::KeyW, true);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(!locked(&front), "forward ends the action on its frame");
    assert_eq!(own_overlay(&front), None);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    assert_eq!(
        store(&front).get(OTHER).unwrap().hp_pct,
        40,
        "the damage shows at once"
    );
    front.request_cast(2, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        casts(&log),
        [request(1, 1, Some(OTHER)), request(2, 2, Some(OTHER))]
    );
}

fn press(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>)], code: KeyCode) {
    key(front, code, true);
    animate_step(front, clock, actor);
    key(front, code, false);
}

/// T-SKC-06 (SKC-057, INP-063; Q-2289): under `busy_through_action`, switching auto-attack off while an instant
/// skill's cast action plays ends the action on that frame, and so does switching it on against an attackable
/// target, which turns auto-attack on; against a target out of reach the switch is refused and the action plays on.
#[test]
fn t_skc_06_auto_attack_off_or_on_against_an_attackable_target_ends_the_cast_action() {
    for (case, distance) in [("off", 5.0), ("on", 0.2), ("on out of reach", 5.0)] {
        let script = WorldScript::new(OWN)
            .at(
                0,
                ServerMessage::SelfStats {
                    hp: 100,
                    hp_max: 100,
                    mp: 100,
                    mp_max: 100,
                    experience: 0,
                    hp_source: None,
                    attack_interval: None,
                    attack_reach: Some(1.0),
                    attack_centre_limit: None,
                    stats: vec![],
                },
            )
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, distance, 2, 0));
        let (mut front, mut clock, log) = upper_strike_session(script, true);
        let rig = fixture_rig();
        let clips = strike_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(
            front.world_target(),
            Some(cs_client::front::pick::Selection::Entity(OTHER)),
            "{case}"
        );
        if case == "off" {
            press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(front.world_auto_attack(), "{case}");
        }
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(locked(&front), "{case}");
        assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"), "{case}");
        let sent = log.messages().len();
        key(&mut front, KeyCode::KeyR, true);
        animate_step(&mut front, &mut clock, &mut actor);
        key(&mut front, KeyCode::KeyR, false);
        let attack_starts = log
            .messages()
            .iter()
            .skip(sent)
            .filter(|entry| matches!(entry.message, ClientMessage::AttackStart { .. }))
            .count();
        match case {
            "off" => {
                assert!(!locked(&front), "{case}");
                assert!(!front.world_auto_attack(), "{case}");
                assert_eq!(own_overlay(&front), None, "{case}");
            }
            "on" => {
                assert!(!locked(&front), "{case}");
                assert!(front.world_auto_attack(), "{case}");
                assert_eq!(attack_starts, 1, "{case}");
                assert_ne!(own_overlay(&front).as_deref(), Some("strike_fixture"), "{case}");
            }
            _ => {
                assert!(locked(&front), "{case}");
                assert!(!front.world_auto_attack(), "{case}");
                assert_eq!(attack_starts, 0, "{case}");
                assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"), "{case}");
            }
        }
    }
}

/// INP-076, INP-082, INP-088 (Q-1573, Q-2289): with the left button pressed in the world (ignored under
/// `move_forward`) and still held, a release of `move_forward` during a cast action sends no stop, as INP-076 does
/// not run while the button is held; the hold steers at once, and as that leaves the player running, the action
/// plays on.
#[test]
fn inp_088_releasing_forward_with_the_left_button_held_during_a_cast_action_steers_and_sends_no_stop() {
    let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), true);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    start_running(&mut front, &mut clock, &mut actor, RunDrive::Forward);
    front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
    steer_button(&mut front, ButtonState::Pressed);
    animate_step(&mut front, &mut clock, &mut actor);
    let destination = |front: &FrontRuntime| front.world_controls().unwrap().mover.destination;
    assert_eq!(
        destination(&front),
        None,
        "the press under move_forward is ignored"
    );
    cast_into_upper_lock(&mut front, &mut clock, &mut actor);
    let sent = log.messages().len();
    key(&mut front, KeyCode::KeyW, false);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front), "steering on changes no movement state");
    assert!(destination(&front).is_some(), "the hold steers at once");
    assert!(
        move_stops(&log, sent).is_empty(),
        "no stop while the button is held"
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    until_unlocked(&mut front, &mut clock, &mut actor);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(destination(&front).is_some(), "the hold steers after the action");
    assert!(
        move_stops(&log, sent).is_empty(),
        "no stop while the button is held"
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
}

/// INP-076 steps 2 and 3, SKC-057: `move_forward` held through a cast action is still held when it
/// ends, not pressed again: in a click-to-move view it does not cancel auto-attack.
#[test]
fn inp_088_forward_held_through_a_cast_action_lock_keeps_auto_attack() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 30.0, 30.0, 2, 0));
    let (mut front, mut clock, log) = upper_strike_session(script, true);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    assert!(
        front
            .world_controls()
            .unwrap()
            .camera
            .click_to_move(&front.content.profile),
        "the fixture's start view is click-to-move"
    );
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    start_running(&mut front, &mut clock, &mut actor, RunDrive::Forward);
    for code in [KeyCode::KeyZ, KeyCode::KeyR] {
        key(&mut front, code, true);
        animate_step(&mut front, &mut clock, &mut actor);
        key(&mut front, code, false);
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(
        front.world_auto_attack(),
        "auto-attack is on while forward is held"
    );
    cast_into_upper_lock(&mut front, &mut clock, &mut actor);
    assert!(front.world_auto_attack());
    until_unlocked(&mut front, &mut clock, &mut actor);
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(
        front.world_auto_attack(),
        "a key held through the lock is no new press: auto-attack stays on"
    );
    assert!(
        !log.messages()
            .iter()
            .any(|entry| entry.message == ClientMessage::AttackStop)
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
}

/// INP-082, INP-088 (Q-2289): click-to-move is a movement command, which the own skill action does
/// not lock: steering follows the cursor to its new point during a cast action, and as it leaves the
/// player running, the action plays on.
#[test]
fn inp_088_mouse_steering_follows_the_cursor_during_a_cast_action() {
    let (mut front, mut clock, _) = upper_strike_session(WorldScript::new(OWN), true);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    start_running(&mut front, &mut clock, &mut actor, RunDrive::MouseSteer);
    let destination = |front: &FrontRuntime| front.world_controls().unwrap().mover.destination;
    let before = destination(&front).expect("steering sets a destination");
    cast_into_upper_lock(&mut front, &mut clock, &mut actor);
    front.queue_input(InputEvent::CursorMoved(FAR_CURSOR));
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front), "steering changes no movement state");
    let after = destination(&front).expect("steering goes on during the action");
    assert!(
        after.distance(before) > 1.0,
        "the destination follows the moved cursor: {before:?} -> {after:?}"
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
}

/// SKC-057, INP-080 (Q-2289): a left press on open ground in a click-to-move view during a cast action is no
/// object target (SKC-057) but moves the player: on that frame the run starts and the action ends.
#[test]
fn skc_057_a_ground_click_during_a_cast_action_moves_and_ends_it() {
    let (mut front, mut clock, _) = upper_strike_session(WorldScript::new(OWN), true);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front));
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
    front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
    steer_button(&mut front, ButtonState::Pressed);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(front.world_controls().unwrap().mover.destination.is_some());
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    assert!(!locked(&front), "the click ends the action on its frame");
    assert_eq!(own_overlay(&front), None);
    steer_button(&mut front, ButtonState::Released);
    animate_step(&mut front, &mut clock, &mut actor);
}

/// ENT-050, SKC-050: without `skills.busy_through_action`, a skill's cast action that has no upper-body clip is not
/// started while the player runs: the run clip plays on without restarting, and with no cast action the cast holds
/// no lock after its fire. (With it, the own main cast's action plays on the whole body: the `skc_057_moving_` tests.)
#[test]
fn ent_050_cast_action_without_upper_body_clip_does_not_start_while_running() {
    for (upper_binding, upper_range) in [(false, true), (true, false)] {
        let context = format!("upper binding {upper_binding}, upper range {upper_range}");
        let (mut front, mut clock, _) = strike_session(WorldScript::new(OWN), upper_binding, false);
        let rig = fixture_rig();
        let clips = strike_clips();
        let layers = if upper_range {
            upper_layers()
        } else {
            Layers::default()
        };
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        start_running(&mut front, &mut clock, &mut actor, RunDrive::Forward);
        let run = clips.index_of("run").unwrap();
        let loops = actor[0].1.main().loop_count;
        let mut frame = actor[0].1.main().frame;
        front.request_cast(1, None);
        for step in 0..2 * STRIKE_FRAMES {
            animate_step(&mut front, &mut clock, &mut actor);
            let main = actor[0].1.main();
            assert_eq!(
                main.clip, run,
                "{context} step {step}: the run clip keeps playing"
            );
            assert_eq!(
                main.loop_count, loops,
                "{context} step {step}: the run clip did not restart"
            );
            assert!(main.frame > frame, "{context} step {step}");
            frame = main.frame;
            assert!(actor[0].1.upper().is_none(), "{context} step {step}");
            assert!(!locked(&front), "{context} step {step}: no cast action, no lock");
            assert_eq!(own_mode(&front), cs_world::movement::Mode::Run, "{context}");
        }
    }
}

/// ENT-050: an overlay on the main controller, a skill's cast action included, ends when the
/// character starts moving, and the moving base action starts at once.
#[test]
fn ent_050_moving_ends_a_cast_action_on_the_main_controller() {
    let script = WorldScript::new(OWN).on_send(request(1, 1, None), [(0, start(OWN, 41, 1, Some(1), 1.0))]);
    let skills = table(
        "skills",
        vec![
            row(1)
                .with("aim", "self")
                .with("affects", "self")
                .with("cast_time", 1.0)
                .with("cast_action", "prepare")
                .with("cancel_on_move", false),
        ],
    );
    let (mut front, mut clock, _) =
        movement_session_from(script, &source("busy_through_action=false"), |content| {
            content.tables.insert("skills".into(), skills);
        });
    let rig = fixture_rig();
    let clips = ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("prepare", 64.0, 84.0),
    ])
    .unwrap();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    front.request_cast(1, None);
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    let prepare = clips.index_of("prepare").unwrap();
    assert_eq!(
        actor[0].1.main().clip,
        prepare,
        "the cast action plays while standing"
    );
    key(&mut front, KeyCode::KeyW, true);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    assert_eq!(
        actor[0].1.main().clip,
        clips.index_of("run").unwrap(),
        "starting to move ends the cast action on the main controller"
    );
}

/// Own swings predicted at a 0.5 s interval against a monster in reach, in the `behind` view: `attack` binds the
/// half-second `strike` clip, `attack_moving` the same clip on the upper body; skill 1 is a main skill with a 1 s
/// cast time and the `prepare` cast action, whose start the server confirms at once.
fn swing_session() -> (FrontRuntime, FrameLoop, Recording) {
    swing_session_with("", |script| script)
}

/// [`swing_session`] with `entities` added to its entity settings and `extend` extending its world script; `hit`
/// binds the `hit` clip on the upper body.
fn swing_session_with(
    entities: &str,
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    swing_session_at(0.5, None, "", entities, extend)
}

/// [`swing_session_with`] at an `attack_interval` of `interval` seconds, with `hud` as the HUD settings when given
/// and `bindings` added to the player's bindings.
fn swing_session_at(
    interval: f32,
    hud: Option<&str>,
    bindings: &str,
    entities: &str,
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    swing_session_files(interval, hud, bindings, entities, &[], extend)
}

/// [`swing_session_at`] with `files` put into its profile source last, in place of any file of the same path.
fn swing_session_files(
    interval: f32,
    hud: Option<&str>,
    bindings: &str,
    entities: &str,
    files: &[(&str, &str)],
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    let stats = ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 100,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: Some(interval),
        attack_reach: Some(1.0),
        attack_centre_limit: None,
        stats: vec![],
    };
    let script = WorldScript::new(OWN)
        .at(0, stats)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.2, 2, 0))
        .on_send(request(1, 1, Some(OTHER)), [(0, start(OWN, 8, 1, Some(1), 1.0))]);
    let script = extend(script);
    let skills = table(
        "skills",
        vec![row(1).with("cast_time", 1.0).with("cast_action", "prepare")],
    );
    let parts = if hud.is_some() { ", 'hud'" } else { "" };
    let mut source = source("busy_through_action=true")
        .with(
            cs_profile::MANIFEST_ID,
            format!(
                "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills', 'entities'{parts}]"
            ),
        )
        .with(
            "profile/entities/entities.toml",
            format!("own_swing='predicted'\n{entities}"),
        );
    if let Some(hud) = hud {
        source = source.with("profile/hud.toml", hud);
    }
    let source = source
        .with(
            cs_profile::engine::controls::CONTROLS_FILE,
            "[camera]\nstart_view='behind'",
        )
        .with(
            "profile/entities/bindings.toml",
            format!(
                "[[binding]]
kind=['player']
action='attack'
clips=['strike']

[[binding]]
kind=['player']
action='attack_moving'
clips=['strike']
upper=true

[[binding]]
kind=['player']
action='hit'
clips=['hit']
upper=true
{bindings}"
            ),
        );
    let source = files
        .iter()
        .fold(source, |source, &(path, text)| source.with(path, text));
    movement_session_from(script, &source, |content| {
        npc_templates(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// T-ENT-07 (ENT-060, SKC-057; Q-2289): with auto-attack on against a target in reach, pressing back starts
/// `attack_moving` on the upper body on that frame and releasing it starts `attack` on that frame; while a main
/// cast is in progress no swing starts, though the interval passes.
#[test]
fn t_ent_07_q_2289_movement_commands_start_own_swings_on_their_frame_and_none_during_a_main_cast() {
    let (mut front, mut clock, _) = swing_session();
    let rig = fixture_rig();
    let clips = ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("prepare", 64.0, 84.0),
    ])
    .unwrap();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "the interval's swing"
    );
    animate_step(&mut front, &mut clock, &mut actor);

    key(&mut front, KeyCode::KeyS, true);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Back);
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack_moving"),
        "on the press frame"
    );
    assert!(actor[0].1.upper().is_some());
    key(&mut front, KeyCode::KeyS, false);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "on the release frame"
    );
    assert!(actor[0].1.upper().is_none());

    front.request_cast(1, Some(OTHER));
    for step in 0..15 {
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(locked(&front), "step {step}");
        assert_eq!(
            own_overlay(&front).as_deref(),
            Some("prepare"),
            "step {step}: no swing during the cast"
        );
    }
    assert!(front.world_auto_attack());
}

/// The clips of the Q-2316 tests: `strike` is the half-second swing and `hit` the flinch.
fn cut_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("prepare", 64.0, 84.0),
        Clip::new("hit", 90.0, 120.0),
        Clip::new("walk_back", 130.0, 150.0),
    ])
    .unwrap()
}

/// ENT-060 (Q-2316): auto-attack on against the monster in reach, standing or, with `move_back` held (forward would
/// walk into the monster), moving: the own swing plays (`attack` on the main controller, or `attack_moving` on the
/// upper body) after `steps` frames.
fn swing_mid(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>); 1],
    moving: bool,
    steps: usize,
) {
    press(front, clock, actor, KeyCode::KeyZ);
    animate_step(front, clock, actor);
    press(front, clock, actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    if moving {
        key(front, KeyCode::KeyS, true);
    }
    for _ in 0..steps {
        animate_step(front, clock, actor);
    }
    let swing = if moving { "attack_moving" } else { "attack" };
    assert_eq!(own_overlay(front).as_deref(), Some(swing), "moving {moving}");
    assert_eq!(actor[0].1.upper().is_some(), moving, "moving {moving}");
    assert!(front.world_auto_attack());
}

/// Whether the own swing now playing, or none, shows: no swing overlay, no swing clip on either controller.
fn no_swing_shown(front: &FrontRuntime, actor: &[(u32, Animation<'_>); 1], clips: &ClipTable) -> bool {
    let strike = clips.index_of("strike").unwrap();
    own_overlay(front).is_none() && actor[0].1.upper().is_none() && actor[0].1.main().clip != strike
}

/// T-ENT-07 (ENT-060; Q-2316): switching auto-attack off with R mid-swing ends the own swing on that frame, standing
/// (the whole-body swing) and with forward held (the upper-body swing); the base action follows and no swing starts
/// after it.
#[test]
fn ent_060_q2316_r_off_mid_swing_ends_the_swing_on_that_frame_standing_and_moving() {
    for moving in [false, true] {
        let (mut front, mut clock, _) = swing_session();
        let rig = fixture_rig();
        let clips = cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        swing_mid(&mut front, &mut clock, &mut actor, moving, 3);
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
        assert!(!front.world_auto_attack(), "moving {moving}");
        assert!(
            no_swing_shown(&front, &actor, &clips),
            "moving {moving}: the swing ended on the frame R went down: {:?}",
            own_overlay(&front)
        );
        let base = if moving { "walk_back" } else { "idle" };
        assert_eq!(
            actor[0].1.main().clip,
            clips.index_of(base).unwrap(),
            "moving {moving}"
        );
        for step in 0..20 {
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(
                no_swing_shown(&front, &actor, &clips),
                "moving {moving}, step {step}"
            );
        }
    }
}

/// Q-2379, Q-2381: [`swing_session_at`] at an `attack_interval` of `interval` seconds against the monster, which dies
/// 4 ticks after auto-attack's `AttackStart` and turns a corpse `die_max` seconds later, kept selected until then
/// (`hud.target.clear_dead = corpse`); the player's `stance_idle` (the `stance` clip) plays while it is selected.
fn dying_swing_session(interval: f32, die_max: f32) -> (FrontRuntime, FrameLoop, Recording) {
    let death = ServerMessage::Death {
        id: OTHER,
        killer: Some(OWN),
    };
    swing_session_at(
        interval,
        Some("target.clear_dead = 'corpse'"),
        "\n[[binding]]\nkind=['player']\naction='stance_idle'\nclips=['stance']",
        &format!("stance_when='hostile_target'\ndie_max={die_max:?}"),
        |script| script.on_send(ClientMessage::AttackStart { target: OTHER }, [(4, death)]),
    )
}

/// The clips of [`dying_swing_session`]: `strike` is the half-second swing.
fn dying_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("prepare", 64.0, 84.0),
        Clip::new("stance", 40.0, 41.0),
    ])
    .unwrap()
}

/// T-ENT-07 (ENT-060, INP-063, HUD-050; Q-2381): a death that outlasts the 0.7 s interval: the half-second swing
/// repeats past the death, and on the frame the interval next passes, the dying target not being attackable, the
/// chain ends, the playing swing is cut and the base goes to the fighting stance of the still selected target. No
/// swing starts again before the loss at the corpse, which leaves the relaxed `idle`.
#[test]
fn ent_060_q_2381_a_death_outlasting_the_interval_cuts_the_swing_when_it_passes() {
    let (mut front, mut clock, _) = dying_swing_session(0.7, 2.0);
    let rig = fixture_rig();
    let clips = dying_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "the interval's swing"
    );
    let first = front.front_time().now;
    let stance = clips.index_of("stance").unwrap();
    let (mut died, mut repeated, mut cut) = (None, false, None);
    let lost = loop {
        animate_step(&mut front, &mut clock, &mut actor);
        let now = front.front_time().now;
        assert!(now < first + 5.0, "the monster was never lost");
        if died.is_none()
            && store(&front)
                .get(OTHER)
                .is_some_and(|entity| entity.life != cs_world::entities::Life::Alive)
        {
            died = Some(now);
        }
        if !front.world_auto_attack() {
            break now;
        }
        if now > first + 0.55 && now < first + 0.65 {
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some("attack"),
                "{:.2} s: the swing repeats past the death",
                now - first
            );
            repeated = true;
        }
        if now + 1e-6 >= first + 0.7 {
            cut.get_or_insert(now);
            assert!(
                no_swing_shown(&front, &actor, &clips),
                "{:.2} s: the interval passed against the dying target: {:?}",
                now - first,
                own_overlay(&front)
            );
            assert_eq!(
                actor[0].1.main().clip,
                stance,
                "{:.2} s: the fighting stance of the selected target",
                now - first
            );
        }
    };
    let died = died.expect("the monster died");
    assert!(died < first + 0.5, "the death came during the interval's swing");
    assert!(repeated);
    assert!(
        cut.is_some_and(|cut| cut < first + 0.75),
        "cut on the interval's frame: {cut:?}"
    );
    assert!(
        lost > first + 2.0,
        "the loss came after the interval: {:.2} s",
        lost - first
    );
    for step in 0..10 {
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(no_swing_shown(&front, &actor, &clips), "step {step}");
        assert_eq!(
            actor[0].1.main().clip,
            clips.index_of("idle").unwrap(),
            "step {step}: the relaxed stance without a target"
        );
    }
}

/// T-ENT-07 (ENT-060, ENT-052, HUD-050; Q-2379, Q-1606): auto-attack on against a monster in reach that dies 0.2 s
/// into the interval's swing and stays selected until it is a corpse (`hud.target.clear_dead = corpse`): the
/// standing swing repeats past the death (the 1.2 s interval has not passed again); on the frame of the loss, at the
/// corpse, the playing swing is cut, and the base action that follows is the relaxed `idle`, not the fighting
/// `stance_idle` the hostile selection gave.
#[test]
fn ent_060_q_2379_the_swing_repeats_past_the_death_until_the_loss_cuts_it() {
    let (mut front, mut clock, _) = dying_swing_session(1.2, 0.6);
    let rig = fixture_rig();
    let clips = dying_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        actor[0].1.main().clip,
        clips.index_of("stance").unwrap(),
        "the hostile selection's fighting stance"
    );
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "the interval's swing"
    );
    let first = front.front_time().now;
    let (mut died, mut repeated, mut lost) = (None, false, None);
    for _ in 0..40 {
        animate_step(&mut front, &mut clock, &mut actor);
        let now = front.front_time().now;
        let alive = store(&front)
            .get(OTHER)
            .is_some_and(|entity| entity.life == cs_world::entities::Life::Alive);
        if died.is_none() && !alive {
            died = Some(now);
        }
        if !front.world_auto_attack() {
            lost = Some(now);
            assert!(
                no_swing_shown(&front, &actor, &clips),
                "the loss cuts the swing on its frame: {:?}",
                own_overlay(&front)
            );
            break;
        }
        assert!(front.world_target().is_some(), "the dying monster stays selected");
        if now > first + 0.55 && now < first + 0.75 {
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some("attack"),
                "{:.2} s: the half-second swing repeats past the death",
                now - first
            );
            repeated = true;
        }
    }
    let (Some(died), Some(lost)) = (died, lost) else {
        panic!("the monster never died ({died:?}) or was never lost ({lost:?})");
    };
    assert!(died < first + 0.5, "the death came during the interval's swing");
    assert!(repeated);
    assert!(
        lost > first + 0.75 && lost < first + 1.0,
        "the loss came while the repeat played: {:.2} s",
        lost - first
    );
    for step in 0..10 {
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(no_swing_shown(&front, &actor, &clips), "step {step}");
        assert_eq!(
            actor[0].1.main().clip,
            clips.index_of("idle").unwrap(),
            "step {step}: the relaxed stance without a target"
        );
    }
}

/// HUD-050, ENT-072 (Q-1606, Q-2379): [`dying_swing_session`] at the 1.2 s interval, with
/// `controls.attack_stop_on_loss` and its "Attack stopped" line, where the monster turns a corpse when its death clip
/// ends (`die_max` is 5 s away).
fn corpse_swing_session() -> (FrontRuntime, FrameLoop, Recording) {
    let death = ServerMessage::Death {
        id: OTHER,
        killer: Some(OWN),
    };
    swing_session_files(
        1.2,
        Some("target.clear_dead = 'corpse'"),
        "\n[[binding]]\nkind=['player']\naction='stance_idle'\nclips=['stance']",
        "stance_when='hostile_target'\ndie_max=5.0",
        &[
            (
                cs_profile::engine::controls::CONTROLS_FILE,
                "[camera]\nstart_view='behind'\n[controls]\nattack_stop_on_loss=true",
            ),
            (
                "strings/en/controls.toml",
                "\"controls.attack_stop\" = \"Attack stopped\"",
            ),
        ],
        |script| script.on_send(ClientMessage::AttackStart { target: OTHER }, [(4, death)]),
    )
}

/// [`animate_step`], then the selection after the frame's animation as the world screen settles it
/// ([`FrontRuntime::finish_entity_frame`]), in the order of a played frame.
fn presented_step(front: &mut FrontRuntime, clock: &mut FrameLoop, actors: &mut [(u32, Animation<'_>)]) {
    animate_step(front, clock, actors);
    front.finish_entity_frame();
}

/// What [`corpse_run`] saw, in frames after auto-attack's switch-on.
struct CorpseRun {
    /// The first frame a swing of the chain followed the interval's swing while the monster was still selected.
    repeat: Option<usize>,
    /// The frame the monster became a corpse.
    corpse: usize,
}

/// HUD-050, ENT-072, ENT-060 (Q-1606, Q-2379): [`corpse_swing_session`] with the own entity and the monster animated,
/// the monster's `die` clip `die_frames` long at the rig's 30 fps. Until the monster is a corpse it stays selected,
/// auto-attack stays on and no `attack_stop` line prints. On the frame its death clip ends, after that frame's
/// animation, the selection is gone, auto-attack is off, one `attack_stop` line has printed and no own swing plays;
/// after it no swing shows or starts, and the line is not printed again.
fn corpse_run(die_frames: f32) -> CorpseRun {
    let (mut front, mut clock, _) = corpse_swing_session();
    let rig = fixture_rig();
    let clips = dying_clips();
    let layers = upper_layers();
    let monster_clips = ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("die", 2.0, 2.0 + die_frames),
    ])
    .unwrap();
    let whole_body = Layers {
        lower: None,
        upper: None,
    };
    step_player(&mut front, &mut clock);
    let [own] = attach_with_upper(&mut front, &rig, &clips, &layers);
    attach(&mut front, OTHER, &monster_clips);
    let monster = Animation::new(
        &rig.0,
        &rig.1,
        &monster_clips,
        0,
        &whole_body,
        SpeedLimits::default(),
    )
    .unwrap();
    let mut actors = [own, (OTHER, monster)];
    press(&mut front, &mut clock, &mut actors, KeyCode::KeyZ);
    presented_step(&mut front, &mut clock, &mut actors);
    press(&mut front, &mut clock, &mut actors, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "the interval's swing"
    );
    let first = store(&front).own_entity().unwrap().animation_overlay_serial();
    let strike = clips.index_of("strike").unwrap();
    let selected = Some(cs_client::front::pick::Selection::Entity(OTHER));
    let (mut repeat, mut corpse) = (None, None);
    for frame in 1..=150 {
        presented_step(&mut front, &mut clock, &mut actors);
        if store(&front)
            .get(OTHER)
            .is_some_and(|entity| entity.life == cs_world::entities::Life::Corpse)
        {
            corpse = Some(frame);
            break;
        }
        assert_eq!(
            front.world_target(),
            selected,
            "frame {frame}: the dying monster stays selected"
        );
        assert!(front.world_auto_attack(), "frame {frame}");
        assert_eq!(attack_stop_lines(&front), 0, "frame {frame}");
        let serial = store(&front).own_entity().unwrap().animation_overlay_serial();
        if repeat.is_none() && serial.is_some() && serial != first {
            repeat = Some(frame);
        }
    }
    assert!(
        corpse.is_some(),
        "the monster never became a corpse ({die_frames} death frames)"
    );
    let corpse = corpse.unwrap_or_default();
    assert_eq!(
        front.world_target(),
        None,
        "frame {corpse}: the corpse's own frame clears the selection"
    );
    assert!(
        !front.world_auto_attack(),
        "frame {corpse}: and switches auto-attack off"
    );
    assert_eq!(
        attack_stop_lines(&front),
        1,
        "frame {corpse}: its line prints on that frame"
    );
    assert_eq!(
        own_overlay(&front),
        None,
        "frame {corpse}: no own swing plays against the corpse"
    );
    for step in 1..=10 {
        presented_step(&mut front, &mut clock, &mut actors);
        assert_eq!(own_overlay(&front), None, "step {step} after the corpse");
        assert!(actors[0].1.upper().is_none(), "step {step} after the corpse");
        assert_ne!(
            actors[0].1.main().clip,
            strike,
            "step {step} after the corpse: no swing shows"
        );
        assert!(!front.world_auto_attack(), "step {step} after the corpse");
        assert_eq!(attack_stop_lines(&front), 1, "step {step}: one line");
    }
    CorpseRun { repeat, corpse }
}

/// T-ENT-07 (HUD-050, ENT-072, ENT-060; Q-1606, Q-2379): a monster kept selected while it dies
/// (`hud.target.clear_dead = corpse`) becomes a corpse in the frame's animation, when its death clip ends. Its
/// selection goes on that frame, not the next, and the loss finishes on it too: auto-attack goes off, its
/// `attack_stop` line prints and the own swing is cut ([`corpse_run`]). Death clips of several lengths are tried, so
/// that one ends on the frame the interval's half-second swing ends: the repeat that the same animation starts is cut
/// with it, and no swing starts against the corpse.
#[test]
fn hud_050_q_2379_the_corpse_frame_clears_the_target_and_starts_no_swing() {
    // A two-second death: the swing's repeat starts while the monster still dies, on the frame the swing ends.
    let probe = corpse_run(60.0);
    let ends = probe
        .repeat
        .expect("the half-second swing repeats while the monster dies");
    assert!(probe.corpse > ends);
    let mut together = false;
    for die_frames in 1u16..=20 {
        let run = corpse_run(f32::from(die_frames));
        if run.corpse <= ends {
            assert_eq!(
                run.repeat, None,
                "{die_frames} death frames: no repeat before the swing's end"
            );
        }
        together |= run.corpse == ends;
    }
    assert!(
        together,
        "no death clip ended on frame {ends}, where the interval's swing ends"
    );
}

/// The time of the frame just run, and whether it started a swing the interval counts (ENT-060, INP-085): the
/// last predicted swing's start is this frame's under the 0.5 s interval.
fn interval_swing_now(front: &FrontRuntime) -> bool {
    let now = front.front_time().now;
    !store(front).own_swing_ready(now + 0.49)
}

/// T-ENT-07 (ENT-060; Q-2316, Q-1560): R twice mid-swing cuts the swing on the first press and starts none on the
/// second, the interval not having passed; the next swing starts from its first frame on the frame the interval
/// passes; with back held, the held key's command starts it on the frame after R's. Over 10 s of R pressed twice
/// (100 ms apart) every 0.3 s, no more swings start, and no more of them count
/// for the interval, than with auto-attack left on.
#[test]
fn ent_060_q2316_r_twice_mid_swing_starts_the_next_swing_fresh_at_the_interval_with_no_extra_attack() {
    let (mut front, mut clock, _) = swing_session();
    let rig = fixture_rig();
    let clips = cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    let first = front.front_time().now;
    assert!(interval_swing_now(&front));
    let first_frame = *actor[0].1.main();
    assert_eq!(first_frame.clip, clips.index_of("strike").unwrap());
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(no_swing_shown(&front, &actor, &clips), "R off cuts the swing");
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert!(
        no_swing_shown(&front, &actor, &clips),
        "R on starts none before the interval"
    );
    loop {
        animate_step(&mut front, &mut clock, &mut actor);
        let now = front.front_time().now;
        assert!(now < first + 0.6, "a swing starts when the interval passes");
        if own_overlay(&front).is_some() {
            assert!(
                now >= first + 0.5 - 1e-9,
                "not before the interval: {}",
                now - first
            );
            break;
        }
    }
    assert_eq!(own_overlay(&front).as_deref(), Some("attack"));
    assert!(interval_swing_now(&front), "the interval's swing");
    let fresh = actor[0].1.main();
    assert_eq!(
        (fresh.clip, fresh.frame),
        (first_frame.clip, first_frame.frame),
        "from its first frame"
    );

    // With back held, R on against the target in reach cuts the swing and starts none on its frame; the held key's
    // command starts one, from its first frame, on the next.
    let (mut front, mut clock, _) = swing_session();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    swing_mid(&mut front, &mut clock, &mut actor, false, 2);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(no_swing_shown(&front, &actor, &clips));
    key(&mut front, KeyCode::KeyS, true);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Back);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert!(
        no_swing_shown(&front, &actor, &clips),
        "no swing on R's frame: {:?}",
        own_overlay(&front)
    );
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_overlay(&front).as_deref(), Some("attack_moving"));
    let strike = clips.get(clips.index_of("strike").unwrap()).unwrap();
    let upper = actor[0].1.upper().unwrap();
    assert!(
        upper.frame <= strike.start + strike.rate * 0.05 + 1e-3,
        "the held key's swing on the next frame, from its first frame: {upper:?}"
    );

    // 10 s with auto-attack left on, then the same with R pressed twice every 0.3 s.
    let mut counts = Vec::new();
    for toggling in [false, true] {
        let (mut front, mut clock, _) = swing_session();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
        animate_step(&mut front, &mut clock, &mut actor);
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
        let (mut interval_swings, mut starts) = (1, 1);
        let mut last = own_overlay(&front).map(|_| actor[0].1.main().frame);
        for frame in 1..200 {
            if toggling && matches!(frame % 6, 3 | 5) {
                press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
            } else {
                animate_step(&mut front, &mut clock, &mut actor);
            }
            interval_swings += usize::from(interval_swing_now(&front));
            // A swing starts when one shows after none, or its clip begins again.
            let shown = own_overlay(&front).map(|_| actor[0].1.main().frame);
            if shown.is_some_and(|frame| last.is_none_or(|last| frame < last)) {
                starts += 1;
            }
            last = shown;
        }
        assert!(front.world_auto_attack(), "toggling {toggling}");
        counts.push((interval_swings, starts));
    }
    assert!(
        counts[1].0 <= counts[0].0 && counts[1].1 <= counts[0].1,
        "R pressed twice adds no attack: {counts:?} (interval swings, swing starts)"
    );
    assert!(counts[0].0 >= 19, "{counts:?}");
}

/// The monster's strike on the player, which the stub sends when the client sends emote 1.
fn struck_by_monster(script: WorldScript) -> WorldScript {
    script.on_send(
        ClientMessage::Emote { action: 1 },
        [(
            0,
            ServerMessage::AttackResult {
                attacker: OTHER,
                target: OWN,
                damage: 1,
                target_hp_pct: 90,
                result: AttackOutcome::Hit,
                kind: None,
            },
        )],
    )
}

/// T-ENT-07 (ENT-060, ENT-062; Q-2316, Q-2292): under `upper_always`, a flinch over the own swing (on the upper body
/// over the standing swing, or in the moving swing's place) ends with it when R switches auto-attack off; and after
/// R pressed twice the next swing starts from its first frame when the interval has passed, with no flinch left.
#[test]
fn ent_060_q2316_r_ends_a_flinch_over_the_swing_with_it() {
    let hit = cut_clips().index_of("hit").unwrap();
    for (moving, twice) in [(false, false), (true, false), (false, true)] {
        let case = format!("moving {moving}, twice {twice}");
        let (mut front, mut clock, _) =
            swing_session_with("struck_while_moving='upper_always'", struck_by_monster);
        let rig = fixture_rig();
        let clips = cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        swing_mid(&mut front, &mut clock, &mut actor, moving, 2);
        let first = *actor[0].1.main();
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        for _ in 0..5 {
            animate_step(&mut front, &mut clock, &mut actor);
            if actor[0].1.upper().is_some_and(|upper| upper.clip == hit) {
                break;
            }
        }
        assert_eq!(
            actor[0].1.upper().map(|upper| upper.clip),
            Some(hit),
            "{case}: the flinch plays on the upper body"
        );
        if !moving {
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some("attack"),
                "{case}: over the swing"
            );
        }
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
        assert!(!front.world_auto_attack(), "{case}");
        assert!(
            no_swing_shown(&front, &actor, &clips),
            "{case}: the swing and the flinch ended on the frame R went down"
        );
        if twice {
            animate_step(&mut front, &mut clock, &mut actor);
            press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
            assert!(front.world_auto_attack(), "{case}");
            assert!(
                no_swing_shown(&front, &actor, &clips),
                "{case}: no flinch comes back"
            );
            for _ in 0..12 {
                animate_step(&mut front, &mut clock, &mut actor);
                if own_overlay(&front).is_some() {
                    break;
                }
            }
            assert_eq!(own_overlay(&front).as_deref(), Some("attack"), "{case}");
            assert!(interval_swing_now(&front), "{case}: the interval's swing");
            assert!(actor[0].1.upper().is_none(), "{case}");
            assert_eq!(actor[0].1.main().clip, first.clip, "{case}");
            assert!(
                actor[0].1.main().frame < first.frame,
                "{case}: from its first frame"
            );
        }
    }
}

/// T-ENT-07 (ENT-060, HUD-050; Q-2316): the target despawning mid-swing switches auto-attack off, and the own swing
/// ends on the frame that happens, standing and moving.
#[test]
fn ent_060_q2316_the_target_lost_mid_swing_ends_the_swing_on_that_frame() {
    for moving in [false, true] {
        let (mut front, mut clock, _) = swing_session_with("", |script| {
            script.on_send(
                ClientMessage::Emote { action: 2 },
                [(
                    0,
                    ServerMessage::EntityDespawn {
                        id: OTHER,
                        reason: cs_client::session::messages::DespawnReason::OutOfRange,
                    },
                )],
            )
        });
        let rig = fixture_rig();
        let clips = cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        swing_mid(&mut front, &mut clock, &mut actor, moving, 3);
        front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
        for _ in 0..5 {
            animate_step(&mut front, &mut clock, &mut actor);
            if !front.world_auto_attack() {
                break;
            }
        }
        assert!(!front.world_auto_attack(), "moving {moving}");
        assert_eq!(front.world_target(), None, "moving {moving}: the target was lost");
        assert!(
            no_swing_shown(&front, &actor, &clips),
            "moving {moving}: the swing ended on the frame the target was lost: {:?}",
            own_overlay(&front)
        );
    }
}

#[test]
fn skc_055_an_own_failure_ends_the_ground_aim_of_another_trigger() {
    // A background cast is refused while the player aims a ground skill on another hotkey: its presentation stops,
    // and the aiming (marker and circles) ends with it instead of staying on the ground.
    let script = world().on_send(
        ClientMessage::TargetHpRequest { target: 1 },
        [(
            0,
            ServerMessage::SkillFailed {
                seq: Some(1),
                cast: None,
                skill: 3,
                code: SkillCode::NoTarget,
                detail: None,
                caster: None,
            },
        )],
    );
    let source = source("[aim]\nmarker_effect=42");
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(2)
                        .with("aim", "ground")
                        .with("aim_radius", 3.0)
                        .with("target_effect", 5u32),
                    row(3)
                        .with("aim", "around_self")
                        .with("cast_slot", "background")
                        .with("cast_time", 1.0),
                ],
            ),
        );
    });
    let mut picks = PickFixture::default();
    step_player(&mut front, &mut clock);
    front.request_cast(3, None);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(casts(&log), [request(1, 3, None)]);
    front.request_cast(2, None);
    target_step(&mut front, &mut clock, &mut picks);
    let aim = front.ground_aim().unwrap();
    assert_eq!((aim.effect, aim.fixed_at), (5, None));
    let mut visuals = front.take_skill_visuals();
    front
        .send_world(ClientMessage::TargetHpRequest { target: 1 })
        .unwrap();
    for _ in 0..3 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    visuals.extend(front.take_skill_visuals());
    assert!(front.ground_aim().is_none());
    assert!(matches!(
        visuals.as_slice(),
        [CastVisual::Stop {
            flight_only: false,
            ..
        }]
    ));
    assert_eq!(casts(&log).len(), 1);
}

/// The clips of the Q-2319 tests: `strike` is the half-second action and `long` a one-second one.
fn q2319_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("long", 20.0, 50.0),
    ])
    .unwrap()
}

/// The server's answer to the Q-2319 session's skill 2: its start at once and its fire 8 ticks later, with group 4's
/// cooldown 6 ticks in when `cooling`.
fn q2319_cast_answer(cooling: bool) -> Vec<(u32, ServerMessage)> {
    let mut answer = vec![(
        0,
        ServerMessage::SkillCastStart {
            caster: OWN,
            cast: 41,
            skill: 2,
            target: Some(OWN),
            point: None,
            cast_time: 0.25,
            seq: Some(1),
        },
    )];
    if cooling {
        answer.push((
            6,
            ServerMessage::Cooldowns {
                full: true,
                entries: vec![CooldownEntry {
                    key: CooldownKey::Group,
                    id: 4,
                    remaining: 15.0,
                    total: 15.0,
                }],
            },
        ));
    }
    answer.push((
        8,
        ServerMessage::SkillFire {
            caster: OWN,
            cast: 41,
            skill: 2,
            target: Some(OWN),
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(1),
            cooldown: None,
        },
    ));
    answer
}

/// Q-2319: the monster in reach (`attack_reach` 1 m) in `view`, with `controls.attack_stop_on_loss` and its line, under
/// `busy_through_action` and `queue_classes = [1]`. All skills are main ones aimed at the player: 1 is instant with
/// the upper-body `strike_fixture` action (the half-second `strike` clip), fired by the server at once; 2 has a
/// 0.25 s cast time and the unstretched upper-body `long_fixture` action (the one-second `long` clip), answered by
/// [`q2319_cast_answer`]; 3 and 4 are instant, 4 in cooldown group 4. `extend` extends the world script.
fn q2319_session(
    view: &str,
    cooling: bool,
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    q2319_session_from(
        source("busy_through_action=true\nqueue_classes=[1]"),
        view,
        cooling,
        None,
        extend,
    )
}

/// [`q2319_session`] over `source` (a [`source`] or [`source_on`]); with `kill`, the server's answer to skill 1 also
/// reports the monster's death that many ticks after the fire, as a killing skill's.
fn q2319_session_from(
    source: cs_profile::MemorySource,
    view: &str,
    cooling: bool,
    kill: Option<u32>,
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    let stats = ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 100,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: Some(1.0),
        attack_centre_limit: None,
        stats: vec![],
    };
    let fire = ServerMessage::SkillFire {
        caster: OWN,
        cast: 40,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq: Some(1),
        cooldown: None,
    };
    let script = WorldScript::new(OWN)
        .at(0, stats)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.2, 2, 0))
        .on_send(
            request(1, 1, None),
            std::iter::once((1, fire)).chain(kill.map(|ticks| {
                (
                    1 + ticks,
                    ServerMessage::Death {
                        id: OTHER,
                        killer: Some(OWN),
                    },
                )
            })),
        )
        .on_send(request(1, 2, None), q2319_cast_answer(cooling));
    let script = extend(script);
    let own = |row: RowInput<()>| row.with("aim", "self").with("affects", "self");
    let skills = table(
        "skills",
        vec![
            own(row(1))
                .with("cast_time", 0.0)
                .with("cast_action", "strike_fixture"),
            own(row(2))
                .with("cast_time", 0.25)
                .with("cast_action", "long_fixture")
                .with("stretch", false),
            own(row(3)),
            own(row(4)).with("cooldown_group", 4u16),
        ],
    );
    let source = source
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            cs_profile::engine::controls::CONTROLS_FILE,
            format!("[camera]\nstart_view='{view}'\n[controls]\nattack_stop_on_loss=true"),
        )
        .with(
            "strings/en/controls.toml",
            "\"controls.attack_stop\" = \"Attack stopped\"",
        )
        .with(
            "profile/entities/bindings.toml",
            "[[binding]]
kind=['player']
action='strike_fixture'
clips=['strike']
upper=true

[[binding]]
kind=['player']
action='long_fixture'
clips=['long']
upper=true",
        );
    movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// SKC-035 (Q-2385): [`q2319_session`] in the `behind` view with the bow's automatic shot: a `skills.auto_attack` row
/// for class 1 and kind 7 in the left hand, matched by item 500 worn in the left hand (slot 9). `Emote { action: 1 }`
/// is answered with the bow put away for item 400 in the right hand (slot 6), after which no row matches.
fn q2319_bow_session(cooling: bool) -> (FrontRuntime, FrameLoop, Recording) {
    q2319_session_from(
        source(
            "busy_through_action=true\nqueue_classes=[1]\n\
             auto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]",
        ),
        "behind",
        cooling,
        None,
        |script| {
            script.at(0, target_equipment(&[(9, 500)])).on_send(
                ClientMessage::Emote { action: 1 },
                [(0, target_equipment(&[(6, 400)]))],
            )
        },
    )
}

/// Q-2319: selects the monster, switches auto-attack on and triggers skill 1, whose action then plays and holds the
/// cast lock.
fn q2319_action_under_way(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>); 1],
) {
    press(front, clock, actor, KeyCode::KeyZ);
    animate_step(front, clock, actor);
    press(front, clock, actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    front.request_cast(1, None);
    animate_step(front, clock, actor);
    assert!(locked(front), "the action holds the cast lock");
    assert_eq!(own_overlay(front).as_deref(), Some("strike_fixture"));
    assert!(front.world_auto_attack());
}

/// The `attack_stop` lines printed so far.
fn attack_stop_lines(front: &FrontRuntime) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == "Attack stopped")
        .count()
}

/// A cause of Q-2319's that switches auto-attack off while the own skill action plays.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OffCause {
    /// `move_forward` pressed in a click-to-move view while rooted, so the movement state does not change.
    MovementKey,
    /// The own `stunned` state.
    Stun,
    /// The own `Death`.
    OwnDeath,
}

/// T-SKC-06 (SKC-057; Q-2319): under `busy_through_action`, `cause` switching auto-attack off while the own skill
/// action plays ends the action on the frame it does, as R does.
fn q2319_switching_off_ends_the_skill_action(cause: OffCause) {
    use cs_client::session::messages::state_bits::{ROOTED, STUNNED};

    let own_state = |state| ServerMessage::EntityState {
        id: OWN,
        state,
        hp_pct: 100,
    };
    let (view, message) = match cause {
        OffCause::MovementKey => ("orbit", Some(own_state(ROOTED))),
        OffCause::Stun => ("behind", Some(own_state(STUNNED))),
        OffCause::OwnDeath => (
            "behind",
            Some(ServerMessage::Death {
                id: OWN,
                killer: None,
            }),
        ),
    };
    let (mut front, mut clock, _) = q2319_session(view, false, |script| match message {
        Some(message) => script.on_send(ClientMessage::Emote { action: 1 }, [(0, message)]),
        None => script,
    });
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    if cause == OffCause::MovementKey {
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        for _ in 0..3 {
            animate_step(&mut front, &mut clock, &mut actor);
        }
        assert!(front.world_controls().unwrap().mover.locks.rooted);
    }
    q2319_action_under_way(&mut front, &mut clock, &mut actor);
    match cause {
        OffCause::MovementKey => {
            key(&mut front, KeyCode::KeyW, true);
            animate_step(&mut front, &mut clock, &mut actor);
        }
        _ => {
            front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
            for _ in 0..5 {
                animate_step(&mut front, &mut clock, &mut actor);
                if !front.world_auto_attack() {
                    break;
                }
            }
        }
    }
    assert!(!front.world_auto_attack(), "{cause:?}");
    assert!(
        !locked(&front),
        "{cause:?}: the action ended on the frame auto-attack went off"
    );
    assert_ne!(
        own_overlay(&front).as_deref(),
        Some("strike_fixture"),
        "{cause:?}"
    );
    if cause == OffCause::MovementKey {
        assert_eq!(
            own_mode(&front),
            cs_world::movement::Mode::Stopped,
            "{cause:?}: nothing moved"
        );
    }
}

/// T-SKC-06 (SKC-057, INP-055; Q-2328): while the own skill action plays, a left press that would clear the selection
/// is refused: on open ground (in the `behind` view, where it moves nothing) and on the selected monster itself, which
/// the cast lock keeps from being selected. The selection stays, auto-attack stays on and the action plays on.
#[test]
fn q2328_clearing_the_selection_is_refused_while_the_skill_action_plays() {
    let (mut front, mut clock, log) = q2319_session("behind", false, |script| script);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_action_under_way(&mut front, &mut clock, &mut actor);
    let sent = log.messages().len();
    let selected = Some(cs_client::front::pick::Selection::Entity(OTHER));
    assert_eq!(front.world_target(), selected);
    for press in ["open ground", "the monster"] {
        if press == "open ground" {
            front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
            steer_button(&mut front, ButtonState::Pressed);
            animate_step(&mut front, &mut clock, &mut actor);
            steer_button(&mut front, ButtonState::Released);
            animate_step(&mut front, &mut clock, &mut actor);
        } else {
            let mut picks = PickFixture::default();
            picks.body(OTHER, true, true);
            click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        }
        assert_eq!(front.world_target(), selected, "a press on {press}");
        assert!(front.world_auto_attack(), "a press on {press}");
        assert!(locked(&front), "a press on {press}: the action plays on");
        assert_eq!(
            own_overlay(&front).as_deref(),
            Some("strike_fixture"),
            "a press on {press}"
        );
        assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
    }
    assert!(
        !log.messages().iter().skip(sent).any(|entry| matches!(
            entry.message,
            ClientMessage::Target { .. } | ClientMessage::AttackStop
        )),
        "nothing about the selection or the attack is sent"
    );
}

#[test]
fn q2319_a_movement_key_in_a_click_to_move_view_ends_the_skill_action_on_that_frame() {
    q2319_switching_off_ends_the_skill_action(OffCause::MovementKey);
}

#[test]
fn q2319_a_stun_ends_the_skill_action_on_that_frame() {
    q2319_switching_off_ends_the_skill_action(OffCause::Stun);
}

#[test]
fn q2319_the_own_death_ends_the_skill_action_on_that_frame() {
    q2319_switching_off_ends_the_skill_action(OffCause::OwnDeath);
}

/// T-SKC-06 (SKC-057, HUD-050; Q-2328): the monster killed by the own skill while its action plays loses the
/// selection and the target bar at once, but auto-attack notices the death only when the action has ended: the
/// killing skill's action plays to its end with auto-attack on and no `attack_stop` line, and on the next frame
/// auto-attack goes off with its line.
#[test]
fn q2328_a_killing_skills_action_plays_out_and_auto_attack_goes_off_after_it() {
    let source = source_on(
        cs_testdata::hud::source("", false).unwrap(),
        "'skills', 'hud', 'effects'",
        "busy_through_action=true\nqueue_classes=[1]",
    );
    let (mut front, mut clock, _) = q2319_session_from(source, "behind", false, Some(2), |script| script);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    // Over the HUD the monster is taken by Ctrl + a left press on it, which switches auto-attack on (INP-063).
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, true);
    key(&mut front, KeyCode::ControlLeft, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    key(&mut front, KeyCode::ControlLeft, false);
    assert!(front.world_auto_attack());
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front), "the action holds the cast lock");
    assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"));
    assert!(target_bar(&front).visible());
    let mut frames = 0;
    while front.world_target().is_some() {
        animate_step(&mut front, &mut clock, &mut actor);
        frames += 1;
        assert!(frames < 6, "the kill never arrived");
    }
    assert!(
        !target_bar(&front).visible(),
        "the bar goes with the selection, at once"
    );
    assert!(
        store(&front)
            .get(OTHER)
            .is_none_or(|entity| entity.life != cs_world::entities::Life::Alive),
        "the monster died"
    );
    let mut playing = 0;
    while locked(&front) {
        assert!(
            front.world_auto_attack(),
            "auto-attack stays on while the action plays"
        );
        assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"));
        assert_eq!(attack_stop_lines(&front), 0);
        animate_step(&mut front, &mut clock, &mut actor);
        playing += 1;
        assert!(playing < 2 * STRIKE_FRAMES, "the action never ended");
    }
    assert!(playing > 1, "the killing skill's action played on after the kill");
    assert!(
        front.world_auto_attack(),
        "on the frame the action ended, auto-attack is still on"
    );
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(!front.world_auto_attack(), "the next frame notices the death");
    assert_eq!(attack_stop_lines(&front), 1);
}

/// T-SKC-06 (SKC-057, HUD-050; Q-2319): the target despawning while the own skill action plays is noticed only when
/// the action has ended: auto-attack stays on, with no `attack_stop` line and no `AttackStop`, and the action plays
/// out; on the first frame after it ended auto-attack goes off, with the line `controls.attack_stop_on_loss` asks for.
#[test]
fn q2319_a_target_despawned_during_the_skill_action_is_noticed_when_the_action_has_ended() {
    let (mut front, mut clock, log) = q2319_session("behind", false, |script| {
        script.on_send(
            ClientMessage::Emote { action: 2 },
            [(
                0,
                ServerMessage::EntityDespawn {
                    id: OTHER,
                    reason: cs_client::session::messages::DespawnReason::OutOfRange,
                },
            )],
        )
    });
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_action_under_way(&mut front, &mut clock, &mut actor);
    let sent = log.messages().len();
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    let mut frames = 0;
    while front.world_target().is_some() {
        animate_step(&mut front, &mut clock, &mut actor);
        frames += 1;
        assert!(frames < 5, "the despawn never arrived");
    }
    let mut playing = 0;
    while locked(&front) {
        assert!(
            front.world_auto_attack(),
            "auto-attack stays on while the action plays"
        );
        assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"));
        assert_eq!(attack_stop_lines(&front), 0);
        animate_step(&mut front, &mut clock, &mut actor);
        playing += 1;
        assert!(playing < 2 * STRIKE_FRAMES, "the action never ended");
    }
    assert!(playing > 1, "the action played on after the despawn");
    assert!(
        front.world_auto_attack(),
        "on the frame the action ended, auto-attack is still on"
    );
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(
        !front.world_auto_attack(),
        "the next frame notices the lost target"
    );
    assert_eq!(attack_stop_lines(&front), 1);
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(attack_stop_lines(&front), 1);
    assert!(
        !log.messages()
            .iter()
            .skip(sent)
            .any(|entry| entry.message == ClientMessage::AttackStop),
        "a lost target sends no AttackStop (HUD-050)"
    );
}

/// Q-2319: selects the monster, switches auto-attack on, triggers skill 2 (its cast time under way) and then `queued`,
/// which the cast leaves busy, so it is queued without a message.
fn q2319_queue(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>); 1],
    queued: u32,
) {
    press(front, clock, actor, KeyCode::KeyZ);
    animate_step(front, clock, actor);
    press(front, clock, actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    front.request_cast(2, None);
    animate_step(front, clock, actor);
    assert!(locked(front));
    let lines = front.hud().unwrap().lines().len();
    front.request_cast(queued, None);
    animate_step(front, clock, actor);
    assert_eq!(
        front.hud().unwrap().lines().len(),
        lines,
        "queued without a message"
    );
}

/// The `SkillCancel` requests among the messages sent from `from` on.
fn cancels_since(log: &Recording, from: usize) -> usize {
    sent_since(log, from)
        .iter()
        .filter(|message| **message == ClientMessage::SkillCancel)
        .count()
}

/// Steps until the own cast lock is released, at most 40 frames, checking on each frame that only skill 2's request
/// has been sent.
fn q2385_until_unlocked(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>); 1],
    log: &Recording,
) {
    let mut frames = 0;
    while locked(front) {
        assert_eq!(casts(log), [request(1, 2, None)], "frame {frames}");
        animate_step(front, clock, actor);
        frames += 1;
        assert!(frames < 40, "the cast never ended");
    }
}

/// T-SKC-04 (SKC-035, SKC-057, SKC-056, SKS-041; Q-2384, Q-2385): with the bow's `skills.auto_attack` row matching,
/// auto-attack going off (R) before the fire of skill 2's cast fails the cast and empties the queue: on that frame the
/// lock is released and one `SkillCancel` goes to the server, and the skill queued during the cast is never
/// triggered, though nothing is busy any more. The server's answer to the request, its fire included, presents nothing
/// and locks nothing again. Replaces Q-2319's "going off keeps the queue".
#[test]
fn q2385_auto_attack_going_off_before_the_fire_fails_the_cast_and_empties_the_queue() {
    let (mut front, mut clock, log) = q2319_bow_session(false);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_queue(&mut front, &mut clock, &mut actor, 3);
    front.take_skill_visuals();
    let sent = log.messages().len();
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    assert!(!locked(&front), "going off failed the cast before its fire");
    assert_eq!(cancels_since(&log, sent), 1);
    let mut visuals = Vec::new();
    for frame in 0..40 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        assert!(!locked(&front), "frame {frame}: the late answer locks nothing");
    }
    assert!(
        !visuals
            .iter()
            .any(|visual| matches!(visual, CastVisual::Fire(_) | CastVisual::Prepare { .. })),
        "the cancelled cast presents nothing: {visuals:?}"
    );
    assert_eq!(lines_reading(&front, "Fire Fixture"), 0);
    assert_eq!(casts(&log), [request(1, 2, None)], "the queue was emptied");
}

/// T-SKC-04 (SKC-035, SKC-057; Q-2385): with the bow's row matching, auto-attack going off (R) after skill 2's fire,
/// while its action holds the lock, ends the action and empties the queue, and switching it on again does not bring
/// the queued skill back: it is never triggered.
#[test]
fn q2385_auto_attack_going_off_after_the_fire_and_on_again_leaves_the_queue_empty() {
    let (mut front, mut clock, log) = q2319_bow_session(false);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_queue(&mut front, &mut clock, &mut actor, 3);
    // Past the cast time and the fire (8 ticks), within the one-second action.
    for _ in 0..10 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(locked(&front), "the action after the fire holds the lock");
    assert_eq!(own_overlay(&front).as_deref(), Some("long_fixture"));
    let sent = log.messages().len();
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    assert!(!locked(&front), "going off ended the action");
    assert_eq!(cancels_since(&log, sent), 0, "the fire stands");
    // R's release takes a frame before the next press.
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    for _ in 0..30 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(casts(&log), [request(1, 2, None)], "the queue was emptied");
}

/// T-SKC-04 (SKC-035; Q-2385): a weapon change after which no `skills.auto_attack` row matches empties the queue: the
/// bow is put away for a weapon in the right hand while skill 2's cast holds the lock, auto-attack stays on, and the
/// skill queued during the cast is not triggered when the cast ends.
#[test]
fn q2385_a_weapon_change_that_leaves_no_matching_row_empties_the_queue() {
    let (mut front, mut clock, log) = q2319_bow_session(false);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_queue(&mut front, &mut clock, &mut actor, 3);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    animate_step(&mut front, &mut clock, &mut actor);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front), "the change comes while the cast holds the lock");
    assert!(front.world_auto_attack(), "the change leaves auto-attack on");
    q2385_until_unlocked(&mut front, &mut clock, &mut actor, &log);
    for _ in 0..5 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(casts(&log), [request(1, 2, None)], "the queue was emptied");
}

/// T-SKC-04 (SKC-035; Q-2385): under the bow's row, the skill queued during skill 2's cast is triggered when the cast
/// (its action included, under `busy_through_action`) ends, and not before.
#[test]
fn q2385_under_a_bow_row_the_queued_skill_fires_when_the_cast_ends() {
    let (mut front, mut clock, log) = q2319_bow_session(false);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_queue(&mut front, &mut clock, &mut actor, 3);
    q2385_until_unlocked(&mut front, &mut clock, &mut actor, &log);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 2, None), request(2, 3, None)]);
}

/// T-SKC-04 (SKC-035; Q-2385): with a melee weapon nothing is queued: the `skills.auto_attack` row lists the bow's
/// kind in the left hand, the player holds a weapon in the right hand, and a skill pressed during skill 2's cast with
/// auto-attack on is refused as before the queue existed (`busy`, with its message) and never triggered.
#[test]
fn q2385_with_a_melee_weapon_a_skill_pressed_while_busy_is_refused_and_not_queued() {
    let (mut front, mut clock, log) = q2319_session_from(
        source(
            "busy_through_action=true\nqueue_classes=[1]\n\
             auto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]",
        ),
        "behind",
        false,
        None,
        |script| script.at(0, target_equipment(&[(6, 400)])),
    );
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    front.request_cast(2, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front));
    front.request_cast(3, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(posted(&front), Some("Busy Fixture"), "refused as busy");
    q2385_until_unlocked(&mut front, &mut clock, &mut actor, &log);
    for _ in 0..5 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(casts(&log), [request(1, 2, None)], "nothing was queued");
}

/// T-SKC-04 (SKC-035; Q-2385): the skill being cast is not queued again: under the bow's row, skill 2 pressed during
/// its own cast is refused as `busy`, with its message, and not triggered when the cast ends.
#[test]
fn q2385_the_skill_being_cast_is_not_queued_again() {
    let (mut front, mut clock, log) = q2319_bow_session(false);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    front.request_cast(2, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert!(locked(&front));
    front.request_cast(2, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(posted(&front), Some("Busy Fixture"), "refused as busy");
    q2385_until_unlocked(&mut front, &mut clock, &mut actor, &log);
    for _ in 0..5 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(casts(&log), [request(1, 2, None)], "skill 2 was not queued again");
}

/// T-SKC-04 (SKC-035, SKC-040; Q-2319, Q-2385): under the bow's row, a queued skill whose cooldown group started
/// while it waited is found cooling down when the cast ends and is dropped without a message; triggered by hand, the same skill is refused with the
/// group's message.
#[test]
fn q2319_a_queued_skill_cooling_down_at_its_turn_is_dropped_without_a_message() {
    let (mut front, mut clock, log) = q2319_bow_session(true);
    let rig = fixture_rig();
    let clips = q2319_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2319_queue(&mut front, &mut clock, &mut actor, 4);
    let lines = front.hud().unwrap().lines().len();
    let mut frames = 0;
    while locked(&front) {
        animate_step(&mut front, &mut clock, &mut actor);
        frames += 1;
        assert!(frames < 40, "the cast never ended");
    }
    for _ in 0..5 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(casts(&log), [request(1, 2, None)], "the queued skill was dropped");
    let texts: Vec<_> = front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .skip(lines)
        .map(|line| line.text.clone())
        .collect();
    assert_eq!(
        texts,
        ["Fire Fixture"],
        "only skill 2's fire line: no message for the dropped skill"
    );
    front.request_cast(4, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        posted(&front),
        Some("Group Fixture"),
        "the skill was cooling down"
    );
}

/// The bow's automatic shot `cast` of the `skills.auto_attack` row's skill 17, drawing for `cast_time` (SKS-039).
fn bow_shot(cast: u32, cast_time: f32) -> ServerMessage {
    ServerMessage::SkillCastStart {
        caster: OWN,
        cast,
        skill: 17,
        target: Some(OTHER),
        point: None,
        cast_time,
        seq: None,
    }
}

/// The fire of the bow's automatic shot `cast`.
fn bow_fire(cast: u32) -> ServerMessage {
    ServerMessage::SkillFire {
        caster: OWN,
        cast,
        skill: 17,
        target: Some(OTHER),
        point: None,
        item: None,
        landing: 0.0,
        seq: None,
        cooldown: None,
    }
}

/// SKC-035, SKS-039 (Q-2565): a session with the bow worn (kind 7 in the left hand, slot 9) under the
/// `skills.auto_attack` row of skill 17 and `settings`, in `view`, the monster 5 m ahead; `extend` adds the server's
/// answers (the automatic shots answer `AttackStart`). `SkillCancel` is answered with `cancelled` for shot 50.
/// Skills 3 and 4 aim at the player and have `cast_time` seconds; skill 17's cast time is `shot_time`.
fn bow_session(
    settings: &str,
    view: &str,
    extend: impl FnOnce(WorldScript) -> WorldScript,
    (shot_time, cast_time): (f32, f32),
) -> (FrontRuntime, FrameLoop, Recording) {
    let interrupted = ServerMessage::SkillInterrupted {
        caster: OWN,
        cast: 50,
        reason: SkillInterruptedReason::Cancelled,
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 5.0, 2, 0))
        .at(0, target_equipment(&[(9, 500)]))
        .on_send(ClientMessage::SkillCancel, [(1, interrupted)]);
    let script = extend(script);
    let source = source(&format!(
        "{settings}\nqueue_classes=[1]\nauto_attack=[{{classes=[1], weapon_kinds=[7], hand='left', skill=17}}]"
    ))
    .with(
        cs_profile::engine::controls::CONTROLS_FILE,
        format!("[camera]\nstart_view='{view}'"),
    )
    .with(
        "strings/en/hud.toml",
        "\"hud.combat.cast_failed\" = \"Casting failed\"",
    );
    let own = |id: u32| {
        row(id)
            .with("aim", "self")
            .with("affects", "self")
            .with("cast_time", cast_time)
    };
    movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(17).with("cast_time", shot_time), own(3), own(4)],
            ),
        );
    })
}

/// Selects the monster, switches auto-attack on and steps until the server's first bow shot holds the lock.
fn bow_shot_drawing(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture) {
    step_player(front, clock);
    press_target(front, clock, picks, KeyCode::KeyZ);
    press_target(front, clock, picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    let mut frames = 0;
    while !locked(front) {
        target_step(front, clock, picks);
        frames += 1;
        assert!(frames < 10, "the server's bow cast never started");
    }
}

/// T-SKC-04 (SKC-035, SKS-039; Q-2319, Q-2385, Q-2565): the bow case, with and without `busy_through_action`, in a
/// click-to-move view. With a bow (kind 7) in the left hand, auto-attack is a cast of the `skills.auto_attack` row's
/// skill 17, which the server starts and fires (0.5 s). A main skill pressed during that cast is busy behind the
/// automatic shot, so its `SkillCast` goes to the server at once, without a message, for the server to hold and start
/// in place of the next shot. The client predicts nothing for it (skill 3 casts 2 s, 40 frames, had it been): the lock
/// ends after the shot's fire, within 30 frames of the press, stays off while the server holds the skill, and comes
/// back when the server's `SkillCastStart` with the request's `seq` arrives (2.5 s after the request), which starts
/// the cast. Nothing else is sent: no second request, no `SkillCancel`, and no line is printed.
#[test]
fn q2565_a_skill_pressed_during_the_bow_shot_is_sent_at_once_and_starts_on_its_cast_start() {
    for settings in ["", "busy_through_action=true"] {
        let held = ServerMessage::SkillCastStart {
            caster: OWN,
            cast: 60,
            skill: 3,
            target: None,
            point: None,
            cast_time: 2.0,
            seq: Some(1),
        };
        let (mut front, mut clock, log) = bow_session(
            settings,
            "orbit",
            |script| {
                script
                    .on_send(
                        ClientMessage::AttackStart { target: OTHER },
                        [(0, bow_shot(50, 0.5)), (15, bow_fire(50))],
                    )
                    .on_send(request(1, 3, None), [(75, held)])
            },
            (0.5, 2.0),
        );
        let mut picks = PickFixture::default();
        bow_shot_drawing(&mut front, &mut clock, &mut picks);
        let lines = front.hud().unwrap().lines().len();
        front.request_cast(3, None);
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(casts(&log), [request(1, 3, None)], "{settings:?}: sent at once");
        assert_eq!(
            front.hud().unwrap().lines().len(),
            lines,
            "{settings:?}: without a message"
        );
        let mut frames = 1;
        while locked(&front) {
            target_step(&mut front, &mut clock, &mut picks);
            frames += 1;
            assert!(
                frames <= 30,
                "{settings:?}: the lock outlasts the shot: a cast was predicted"
            );
        }
        while frames < 45 {
            target_step(&mut front, &mut clock, &mut picks);
            frames += 1;
            assert!(
                !locked(&front),
                "{settings:?}: frame {frames}: held by the server, nothing cast here"
            );
        }
        while !locked(&front) {
            target_step(&mut front, &mut clock, &mut picks);
            frames += 1;
            assert!(
                frames < 60,
                "{settings:?}: the server's SkillCastStart started nothing"
            );
        }
        for _ in 0..5 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert_eq!(casts(&log), [request(1, 3, None)], "{settings:?}");
        assert_eq!(cancels_since(&log, 0), 0, "{settings:?}");
        assert_eq!(lines_reading(&front, "Casting failed"), 0, "{settings:?}");
        assert!(front.world_auto_attack(), "{settings:?}");
    }
}

/// T-SKC-04 (SKC-035, SKS-039; Q-2565): a `SkillFailed` for a use that is no longer queued prints nothing. During the
/// bow's shot (1 s) skill 3 is pressed, then skill 4, which replaces it: both go to the server at once, and the
/// server's `busy` for skill 3 prints no line. R then switches auto-attack off, which empties the queue: the server's
/// `busy` for skill 4, dropped with it, prints none either. Skill 3 pressed again during the same shot, now with
/// auto-attack off, is refused by the client itself with its line.
#[test]
fn q2565_a_skillfailed_for_a_replaced_or_dropped_held_skill_prints_nothing() {
    let busy = |seq: u16, skill: u32| ServerMessage::SkillFailed {
        seq: Some(seq),
        cast: None,
        skill,
        code: SkillCode::Busy,
        detail: None,
        caster: None,
    };
    let (mut front, mut clock, log) = bow_session(
        "",
        "orbit",
        |script| {
            script
                .on_send(
                    ClientMessage::AttackStart { target: OTHER },
                    [(0, bow_shot(50, 1.0))],
                )
                .on_send(request(1, 3, None), [(6, busy(1, 3))])
                .on_send(ClientMessage::AttackStop, [(6, busy(2, 4))])
        },
        (1.0, 0.0),
    );
    let mut picks = PickFixture::default();
    bow_shot_drawing(&mut front, &mut clock, &mut picks);
    front.request_cast(3, None);
    target_step(&mut front, &mut clock, &mut picks);
    front.request_cast(4, None);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(casts(&log), [request(1, 3, None), request(2, 4, None)]);
    for _ in 0..6 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert_eq!(lines_reading(&front, "Busy Fixture"), 0, "replaced: no line");
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    for _ in 0..6 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert!(
        sent_since(&log, 0).contains(&ClientMessage::AttackStop),
        "the switch-off went out"
    );
    assert_eq!(lines_reading(&front, "Busy Fixture"), 0, "dropped: no line");
    assert!(locked(&front), "the shot still draws");
    front.request_cast(3, None);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(lines_reading(&front, "Busy Fixture"), 1, "refused by the client");
    assert_eq!(casts(&log).len(), 2);
}

/// T-SKC-06 (SKC-057, SKC-056, INP-060, SKS-041; Q-2384, Q-2404, Q-2328): under `busy_through_action`, a left click on
/// open ground during the draw of the bow's automatic shot (1.35 s) switches auto-attack off and so fails the shot on
/// that frame, as R does, in the `behind` view, where the click is no movement command, as in a click-to-move view,
/// where it is one: `AttackStop` and one `SkillCancel` go out, the lock is released and the monster stays selected.
/// The server's `SkillInterrupted { cancelled }` prints "Casting failed" once.
#[test]
fn skc_057_q_2404_a_ground_click_during_the_bow_shots_draw_switches_the_attack_off() {
    for view in ["behind", "orbit"] {
        let (mut front, mut clock, log) = bow_session(
            "busy_through_action=true",
            view,
            |script| {
                script.on_send(
                    ClientMessage::AttackStart { target: OTHER },
                    [(0, bow_shot(50, 1.35))],
                )
            },
            (1.35, 0.0),
        );
        let mut picks = PickFixture::default();
        bow_shot_drawing(&mut front, &mut clock, &mut picks);
        for _ in 0..10 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert!(locked(&front), "{view}: the draw holds the lock");
        let from = log.messages().len();
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Pressed,
            640.0,
        );
        let sent = sent_since(&log, from);
        assert!(!front.world_auto_attack(), "{view}: the attack goes off");
        assert!(!locked(&front), "{view}: the shot fails on that frame");
        assert!(sent.contains(&ClientMessage::AttackStop), "{view}: {sent:?}");
        assert_eq!(cancels_since(&log, from), 1, "{view}: {sent:?}");
        assert_eq!(
            front.world_target(),
            Some(cs_client::front::pick::Selection::Entity(OTHER)),
            "{view}: the target stays"
        );
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Released,
            640.0,
        );
        for _ in 0..5 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert_eq!(lines_reading(&front, "Casting failed"), 1, "{view}");
        assert_eq!(cancels_since(&log, 0), 1, "{view}");
    }
}

/// T-SKC-06 (SKC-057, SKC-056, INP-060; Q-2404, Q-2384, Q-2328): under `busy_through_action`, in the `behind` view,
/// where a ground click is no movement command, a click on open ground 0.5 s into a pressed cast with a 1 s cast time
/// stops auto-attack when it is on (INP-060 step 3), and going off fails the cast on that frame as R does: `AttackStop`
/// and one `SkillCancel` go out, the lock is released and the target stays selected; the cast never fires and the
/// failure line prints once. With auto-attack off the click cancels nothing by itself: the cast holds the lock and no
/// `SkillCancel` goes out.
#[test]
fn skc_057_q_2404_a_ground_click_in_the_follow_view_stops_auto_attack_and_so_fails_the_cast() {
    for attack in [true, false] {
        let case = format!("auto-attack {attack}");
        let (front, log, visuals) =
            q2399_blocked_before_fire("behind", attack, MoveCause::GroundClick, |front, sent| {
                let cancels = sent
                    .iter()
                    .filter(|message| **message == ClientMessage::SkillCancel)
                    .count();
                assert_eq!(cancels, usize::from(attack), "{case}: {sent:?}");
                assert_eq!(
                    sent.contains(&ClientMessage::AttackStop),
                    attack,
                    "{case}: {sent:?}"
                );
                assert!(!front.world_auto_attack(), "{case}");
                assert_eq!(locked(front), !attack, "{case}");
                assert_eq!(
                    front.world_target(),
                    Some(cs_client::front::pick::Selection::Entity(OTHER)),
                    "{case}: the target stays"
                );
            });
        if attack {
            assert!(
                !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
                "{case}: the cast never fires"
            );
        }
        assert_eq!(
            lines_reading(&front, "Casting failed"),
            usize::from(attack),
            "{case}"
        );
        assert_eq!(cancels_since(&log, 0), usize::from(attack), "{case}");
    }
}

/// SKC-051, SKS-039 (Q-2435): the bow's first shot. R sends `AttackStart` on the frame that takes the key, and the
/// server starts the automatic cast of the `skills.auto_attack` row's skill 17 while it handles that message; the
/// client starts the shot's prepare stage (its draw and the cast's lock) on the frame that receives the
/// `SkillCastStart`, waiting for nothing else: at the latest the frame after the press's.
#[test]
fn skc_051_q_2435_the_bow_shots_draw_starts_on_the_frame_after_the_press() {
    let start = ServerMessage::SkillCastStart {
        caster: OWN,
        cast: 50,
        skill: 17,
        target: Some(OTHER),
        point: None,
        cast_time: 1.35,
        seq: None,
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 5.0, 2, 0))
        .at(0, target_equipment(&[(9, 500)]))
        .on_send(ClientMessage::AttackStart { target: OTHER }, [(0, start)]);
    let source = source("auto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]");
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
        content.tables.insert(
            "skills".into(),
            table("skills", vec![row(17).with("cast_time", 1.35)]),
        );
    });
    step_player(&mut front, &mut clock);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    let sent = log.messages().len();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert!(
        sent_since(&log, sent).contains(&ClientMessage::AttackStart { target: OTHER }),
        "AttackStart goes out on the press's frame"
    );
    let mut frames = 0;
    while !locked(&front) {
        target_step(&mut front, &mut clock, &mut picks);
        frames += 1;
        assert!(
            frames <= 1,
            "the shot's draw did not start on the frame after the press"
        );
    }
}

/// INP-063, SKC-043, SKS-039 (Q-2441): the client tests the automatic shot's line of sight as a pressed skill's. With
/// a wall between the player and the target, R switches auto-attack on, holds `AttackStart` back and prints SKC-043's
/// line once. The wall goes 0.5 s later, but nothing is sent before the next try, an interval (0.5 s cast time +
/// 0.5 s `auto_attack_gap`) after the first; that try finds the way free and sends `AttackStart`. A wall coming back
/// while it is in force sends `AttackStop` at once without a line, auto-attack staying on, and the next try, an
/// interval later, prints the line again.
#[test]
fn inp_063_q_2441_a_blocked_automatic_shot_holds_attack_start_and_tries_once_per_interval() {
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 5.0, 2, 0))
        .at(0, target_equipment(&[(9, 500)]));
    let source =
        source("auto_attack_gap=0.5\nauto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]");
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
        content.tables.insert(
            "skills".into(),
            table("skills", vec![row(17).with("cast_time", 0.5)]),
        );
    });
    let count = |log: &Recording, stop: bool| {
        sent_since(log, 0)
            .iter()
            .filter(|message| {
                if stop {
                    matches!(message, ClientMessage::AttackStop)
                } else {
                    matches!(message, ClientMessage::AttackStart { .. })
                }
            })
            .count()
    };
    step_player(&mut front, &mut clock);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    // Q-2646: the wall is a zone collision face; a drawn object stands on the line throughout and never blocks.
    picks.object_at(80, 0.5);
    let walled = SightWorld {
        wall: true,
        ..SightWorld::default()
    };
    let open = SightWorld::default();
    key(&mut front, KeyCode::KeyR, true);
    sight_step(&mut front, &mut clock, &mut picks, &walled);
    key(&mut front, KeyCode::KeyR, false);
    let switched = front.front_time().now;
    assert!(front.world_auto_attack());
    assert_eq!(count(&log, false), 0, "held back at the switch-on");
    assert_eq!(lines_reading(&front, "Sight Fixture"), 1);
    while front.front_time().now - switched < 0.95 {
        let geometry = if front.front_time().now - switched >= 0.5 {
            &open
        } else {
            &walled
        };
        sight_step(&mut front, &mut clock, &mut picks, geometry);
        assert_eq!(
            count(&log, false),
            0,
            "{:.2} s in",
            front.front_time().now - switched
        );
    }
    assert_eq!(lines_reading(&front, "Sight Fixture"), 1, "one line per try");
    while front.front_time().now - switched < 1.05 {
        sight_step(&mut front, &mut clock, &mut picks, &open);
    }
    assert_eq!(count(&log, false), 1, "the try at 1 s finds the way free");
    sight_step(&mut front, &mut clock, &mut picks, &walled);
    let blocked = front.front_time().now;
    assert_eq!(
        count(&log, true),
        1,
        "the way blocked while in force: AttackStop at once"
    );
    assert!(front.world_auto_attack(), "auto-attack stays on");
    assert_eq!(lines_reading(&front, "Sight Fixture"), 1, "no line for the stop");
    while front.front_time().now - blocked < 0.95 {
        sight_step(&mut front, &mut clock, &mut picks, &walled);
    }
    assert_eq!(lines_reading(&front, "Sight Fixture"), 1);
    while front.front_time().now - blocked < 1.05 {
        sight_step(&mut front, &mut clock, &mut picks, &walled);
    }
    assert_eq!(
        lines_reading(&front, "Sight Fixture"),
        2,
        "the next try, an interval later"
    );
    assert_eq!(count(&log, false), 1);
}

/// T-SKC-06 (SKC-057, SKC-056, SKS-041; Q-2384): under `busy_through_action`, R switching auto-attack off before the
/// fire of the bow's automatic shot fails it as any own cast with a cast time: the server's cast of the
/// `skills.auto_attack` row's skill 17 (0.5 s) starts after `AttackStart`; R pressed again while it holds the lock
/// releases the lock at once and sends one `SkillCancel`, and the server's `SkillInterrupted { cancelled }` prints
/// "Casting failed".
#[test]
fn skc_057_q_2384_r_off_before_the_bow_shots_fire_cancels_it() {
    let start = ServerMessage::SkillCastStart {
        caster: OWN,
        cast: 50,
        skill: 17,
        target: Some(OTHER),
        point: None,
        cast_time: 0.5,
        seq: None,
    };
    let interrupted = ServerMessage::SkillInterrupted {
        caster: OWN,
        cast: 50,
        reason: SkillInterruptedReason::Cancelled,
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 5.0, 2, 0))
        .at(0, target_equipment(&[(9, 500)]))
        .on_send(ClientMessage::AttackStart { target: OTHER }, [(0, start)])
        .on_send(ClientMessage::SkillCancel, [(1, interrupted)]);
    let source = source(
        "busy_through_action=true\nqueue_classes=[1]\n\
         auto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]",
    )
    .with(
        "strings/en/hud.toml",
        "\"hud.combat.cast_failed\" = \"Casting failed\"",
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
        content.tables.insert(
            "skills".into(),
            table("skills", vec![row(17).with("cast_time", 0.5)]),
        );
    });
    step_player(&mut front, &mut clock);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    let mut frames = 0;
    while !locked(&front) {
        target_step(&mut front, &mut clock, &mut picks);
        frames += 1;
        assert!(frames < 10, "the server's bow cast never started");
    }
    let sent = log.messages().len();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    assert!(!locked(&front), "going off failed the shot before its fire");
    assert_eq!(cancels_since(&log, sent), 1);
    for _ in 0..5 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert_eq!(lines_reading(&front, "Casting failed"), 1);
}

/// The time of `frame` on the played sequence's 30-frame clock (TST-050).
#[cfg(feature = "dev")]
fn sequence_time(frame: u32) -> f64 {
    f64::from(frame) / 30.0
}

/// The own character's drawn main and upper-body clip, as the recorder takes it.
#[cfg(feature = "dev")]
fn drawn(actor: &[(u32, Animation<'_>)]) -> Option<(usize, Option<usize>)> {
    actor
        .first()
        .map(|(_, animation)| (animation.main().clip, animation.upper().map(|upper| upper.clip)))
}

/// TST-050 (Q-2324): R pressed twice during a swing gives, from the client's own lines and its figure, auto-attack
/// on and the swing's start with its clip on the first press's frame (one frame's events sorted by name). At the
/// second, auto-attack goes off and prints its line (INP-063), and going off ends the playing swing on that frame
/// (ENT-060, Q-2316), so the swing's end is on that frame too. Each event within 0.15 s of a press names that step.
#[cfg(feature = "dev")]
#[test]
fn tst_050_r_twice_during_a_swing_records_the_attack_lines_and_the_swing_with_its_clip() {
    use cs_client::capture::EventRecorder;

    let (mut front, mut clock, _) = swing_session();
    let rig = fixture_rig();
    let clips = ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("prepare", 64.0, 84.0),
    ])
    .unwrap();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyZ);
    animate_step(&mut front, &mut clock, &mut actor);
    // Step 0 presses R at frame 10, step 1 at frame 16, in the middle of the half-second swing.
    let (on, off) = (10, 16);
    let mut recorder = EventRecorder::new(&front, [(0, sequence_time(on)), (1, sequence_time(off))]);
    for frame in 1..=60 {
        let pressed = frame == on || frame == off;
        if pressed {
            key(&mut front, KeyCode::KeyR, true);
        }
        animate_step(&mut front, &mut clock, &mut actor);
        if pressed {
            key(&mut front, KeyCode::KeyR, false);
        }
        if frame == on {
            assert_eq!(own_overlay(&front).as_deref(), Some("attack"), "the swing starts");
        }
        recorder.observe(&front, sequence_time(frame), drawn(&actor));
    }
    assert!(!front.world_auto_attack());
    let events = recorder.events();
    let line: Vec<_> = events
        .iter()
        .map(|event| (event.kind.as_str(), event.step, event.clip.as_deref()))
        .collect();
    assert_eq!(
        line,
        [
            ("action_start", Some(0), Some("a")),
            ("attack_on", Some(0), None),
            ("action_end", Some(1), None),
            ("attack_off", Some(1), None),
        ],
        "{events:?}"
    );
    assert_eq!(events[0].t, sequence_time(on));
    assert_eq!(events[1].t, sequence_time(on));
    assert_eq!(events[2].t, sequence_time(off));
    assert_eq!(events[3].t, sequence_time(off));
}

/// TST-050 (Q-2324): a skill's fire gives its "used" line and its MP cost line, both caused by the step that cast it.
#[cfg(feature = "dev")]
#[test]
fn tst_050_a_skill_records_its_used_and_mp_lines() {
    use cs_client::capture::EventRecorder;

    let stats = |mp| ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
        stats: vec![],
    };
    let script = world().at(0, stats(100)).on_send(
        request(1, 1, Some(OTHER)),
        [(1, fire(OWN, 8, 1, Some(1), 0.0)), (1, stats(90))],
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source(""), |content| {
        npc_templates(content);
        content
            .tables
            .insert("skills".into(), table("skills", vec![row(1)]));
    });
    let clips = fixture_clips();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    let mut recorder = EventRecorder::new(&front, [(0, sequence_time(1))]);
    for frame in 1..=20 {
        if frame == 1 {
            front.request_cast(1, Some(OTHER));
        }
        animate_step(&mut front, &mut clock, &mut actor);
        recorder.observe(&front, sequence_time(frame), drawn(&actor));
    }
    assert_eq!(casts(&log), [request(1, 1, Some(OTHER))]);
    let events = recorder.events();
    let skill: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.kind.as_str(), "skill_used" | "mp_used"))
        .map(|event| (event.kind.as_str(), event.step))
        .collect();
    assert_eq!(
        skill,
        [("mp_used", Some(0)), ("skill_used", Some(0))],
        "{events:?}"
    );
    // TST-051A item 4 (Q-2363): the use keeps its line, which names the skill, as its message: a use is paired by it.
    assert!(
        events
            .iter()
            .filter(|event| event.kind == "skill_used")
            .all(|event| event
                .message
                .as_deref()
                .is_some_and(|line| !line.trim().is_empty())),
        "{events:?}"
    );
}

/// The bow's `skills.auto_attack` row of [`q2319_bow_session`], worn from the start; `Emote { action: 2 }` is answered
/// with skill 1's fire announced for the own player without a `seq`, as an automatic cast of the row's chain is.
#[cfg(feature = "dev")]
fn q2383_bow_session() -> (FrontRuntime, FrameLoop, Recording) {
    let automatic = ServerMessage::SkillFire {
        caster: OWN,
        cast: 41,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq: None,
        cooldown: None,
    };
    q2319_session_from(
        source(
            "busy_through_action=true\nqueue_classes=[1]\n\
             auto_attack=[{classes=[1], weapon_kinds=[7], hand='left', skill=17}]",
        ),
        "behind",
        false,
        None,
        |script| {
            script
                .at(0, target_equipment(&[(9, 500)]))
                .on_send(ClientMessage::Emote { action: 2 }, [(0, automatic)])
        },
    )
}

/// TST-051A item 3 (Q-2383): the action a skill's key starts while the bow's `skills.auto_attack` row matches is
/// recorded as a bow's draw (`draw`), whose reference start may come 0.23 s later. The same skill with no matching row
/// (another line's skill), and the bow's automatic cast, which the server announces without a request, are not.
#[cfg(feature = "dev")]
#[test]
fn tst_051a_q_2383_a_bow_skill_s_start_is_recorded_as_a_draw() {
    use cs_client::capture::EventRecorder;

    #[derive(Clone, Copy, Debug)]
    enum Case {
        BowKey,
        OtherLineKey,
        BowAutomatic,
    }
    for case in [Case::BowKey, Case::OtherLineKey, Case::BowAutomatic] {
        let (mut front, mut clock, _) = match case {
            Case::BowKey => q2319_bow_session(false),
            Case::OtherLineKey => q2319_session("behind", false, |script| script),
            Case::BowAutomatic => q2383_bow_session(),
        };
        let rig = fixture_rig();
        let clips = q2319_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        animate_step(&mut front, &mut clock, &mut actor);
        let mut recorder = EventRecorder::new(&front, [(0, sequence_time(1))]);
        for frame in 1..=10 {
            if frame == 1 {
                match case {
                    Case::BowKey | Case::OtherLineKey => front.request_cast(1, None),
                    Case::BowAutomatic => front.send_world(ClientMessage::Emote { action: 2 }).unwrap(),
                }
            }
            animate_step(&mut front, &mut clock, &mut actor);
            recorder.observe(&front, sequence_time(frame), drawn(&actor));
        }
        assert_eq!(own_overlay(&front).as_deref(), Some("strike_fixture"), "{case:?}");
        let events = recorder.events();
        let starts: Vec<bool> = events
            .iter()
            .filter(|event| event.kind == "action_start")
            .map(|event| event.draw)
            .collect();
        assert_eq!(starts, [matches!(case, Case::BowKey)], "{case:?}: {events:?}");
    }
}

/// How the player moves when an SKC-057 moving test triggers its skill (crescentsiege#155).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MovingDrive {
    /// `move_forward` held.
    Forward,
    /// `move_back` held.
    Back,
    /// `auto_run` pressed.
    AutoRun,
    /// A click on open ground in the click-to-move view: the player runs to its point.
    Click,
    /// The left button held on open ground: the player steers toward the cursor.
    HeldButton,
    /// As `Click`, with a second click on another point while the skill's action plays.
    SecondClick,
}

impl MovingDrive {
    fn mode(self) -> cs_world::movement::Mode {
        if self == Self::Back {
            cs_world::movement::Mode::Back
        } else {
            cs_world::movement::Mode::Run
        }
    }
}

fn moving_start(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actor: &mut [(u32, Animation<'_>)],
    drive: MovingDrive,
) {
    match drive {
        MovingDrive::Forward => key(front, KeyCode::KeyW, true),
        MovingDrive::Back => key(front, KeyCode::KeyS, true),
        MovingDrive::AutoRun => press(front, clock, actor, KeyCode::KeyE),
        MovingDrive::Click | MovingDrive::SecondClick => {
            click_button(front, RUN_CURSOR, ButtonState::Pressed);
            animate_step(front, clock, actor);
            click_button(front, RUN_CURSOR, ButtonState::Released);
        }
        MovingDrive::HeldButton => {
            front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
            steer_button(front, ButtonState::Pressed);
        }
    }
    for _ in 0..4 {
        animate_step(front, clock, actor);
    }
    assert_eq!(
        own_mode(front),
        drive.mode(),
        "{drive:?} moves before the trigger"
    );
}

/// Ground about 23 m ahead of the player in the fixture's click-to-move view, and another point about 17 m ahead and
/// to the side: a run to either outlasts the tests' actions.
pub(super) const RUN_CURSOR: CursorPosition = CursorPosition { x: 400.0, y: 160.0 };
pub(super) const SECOND_RUN_CURSOR: CursorPosition = CursorPosition { x: 470.0, y: 180.0 };

/// The left button at `cursor`, the cursor moved there first.
pub(super) fn click_button(front: &mut FrontRuntime, cursor: CursorPosition, state: ButtonState) {
    front.queue_input(InputEvent::CursorMoved(cursor));
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state,
        position: cursor,
        synthetic: false,
    });
}

pub(super) fn own_position(front: &FrontRuntime) -> Vec3 {
    front.world_controls().unwrap().mover.position
}

/// The own skill action plays its `strike` clip on the whole body (the main controller, nothing on the upper body)
/// and holds the cast lock, while the player keeps moving by `drive` from `from`.
fn assert_moving_action(
    front: &FrontRuntime,
    actor: &[(u32, Animation<'_>); 1],
    clips: &ClipTable,
    drive: MovingDrive,
    from: Vec3,
    context: &str,
) {
    assert_eq!(
        own_overlay(front).as_deref(),
        Some("strike_fixture"),
        "{drive:?} {context}: the skill's action is the own overlay"
    );
    let main = actor[0].1.main();
    assert_eq!(
        main.clip,
        clips.index_of("strike").unwrap(),
        "{drive:?} {context}: the skill's clip plays on the whole body, not the moving clip"
    );
    assert!(actor[0].1.upper().is_none(), "{drive:?} {context}");
    assert!(
        locked(front),
        "{drive:?} {context}: the action keeps the main cast busy"
    );
    assert_eq!(
        own_mode(front),
        drive.mode(),
        "{drive:?} {context}: the player keeps moving"
    );
    assert!(
        own_position(front).distance(from) > 0.01,
        "{drive:?} {context}: the player moved on"
    );
}

/// SKC-050, SKC-057 (Q-2289; crescentsiege#155): an instant main skill whose `cast_action` has no upper-body row (as
/// a two-handed weapon's), triggered while the player moves by `drive` under `skills.busy_through_action`, stops no
/// movement: its clip plays on the whole body from its first frame while the player keeps moving, the main cast
/// stays busy so every further press is refused until the clip has ended, and only then is a press accepted. A held
/// key, a held button's next frames and a second click change no movement state and end nothing.
fn moving_skill_plays_to_its_end(drive: MovingDrive) {
    let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), false);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    moving_start(&mut front, &mut clock, &mut actor, drive);
    let destination = |front: &FrontRuntime| front.world_controls().unwrap().mover.destination;
    let first = destination(&front);
    let mut from = own_position(&front);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_moving_action(&front, &actor, &clips, drive, from, "trigger frame");
    assert!(actor[0].1.main().frame < 22.0, "{drive:?}: from its first frame");
    let mut steps = 1;
    while steps < STRIKE_FRAMES / 2 {
        from = own_position(&front);
        if drive == MovingDrive::SecondClick && steps == 1 {
            click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Pressed);
        } else if drive == MovingDrive::SecondClick && steps == 2 {
            click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Released);
        }
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        assert_moving_action(&front, &actor, &clips, drive, from, &format!("step {steps}"));
        assert_eq!(
            casts(&log),
            [request(1, 1, None)],
            "{drive:?} step {steps}: the press is refused"
        );
    }
    if drive == MovingDrive::SecondClick {
        let (first, second) = (first.unwrap(), destination(&front).unwrap());
        assert!(
            first.distance(second) > 1.0,
            "the second click gave a new destination: {first:?} -> {second:?}"
        );
    }
    let frame = actor[0].1.main().frame;
    assert!(
        (24.0..31.0).contains(&frame),
        "{drive:?}: at half its length the clip shows frame {frame}"
    );
    while locked(&front) {
        assert_moving_action(&front, &actor, &clips, drive, from, &format!("step {steps}"));
        assert_eq!(
            casts(&log),
            [request(1, 1, None)],
            "{drive:?} step {steps}: the press is refused"
        );
        from = own_position(&front);
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        assert!(steps <= 2 * STRIKE_FRAMES, "{drive:?}: the action never ended");
    }
    assert!(
        steps >= STRIKE_FRAMES - 1,
        "{drive:?}: the action ended at step {steps}, before its clip's end"
    );
    assert_eq!(casts(&log), [request(1, 1, None)], "{drive:?}");
    assert_ne!(
        own_overlay(&front).as_deref(),
        Some("strike_fixture"),
        "{drive:?}"
    );
    assert_eq!(own_mode(&front), drive.mode(), "{drive:?}");
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        casts(&log),
        [request(1, 1, None), request(2, 1, None)],
        "{drive:?}: a press after the clip's end is accepted"
    );
}

/// SKC-057 (Q-2289; crescentsiege#155): as [`moving_skill_plays_to_its_end`], and then one command that changes the
/// movement state (a key's release, or a key's press) ends the action on its frame: the whole-body clip is gone, the
/// cast lock with it, and a further press is accepted.
fn moving_skill_ends_at_a_change(drive: MovingDrive) {
    let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), false);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    moving_start(&mut front, &mut clock, &mut actor, drive);
    front.request_cast(1, None);
    for step in 0..3 {
        let from = own_position(&front);
        if drive == MovingDrive::SecondClick && step == 1 {
            click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Pressed);
        } else if drive == MovingDrive::SecondClick && step == 2 {
            click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Released);
        }
        animate_step(&mut front, &mut clock, &mut actor);
        assert_moving_action(&front, &actor, &clips, drive, from, &format!("step {step}"));
    }
    let after = match drive {
        MovingDrive::Forward => {
            key(&mut front, KeyCode::KeyW, false);
            cs_world::movement::Mode::Stopped
        }
        MovingDrive::Back => {
            key(&mut front, KeyCode::KeyS, false);
            cs_world::movement::Mode::Stopped
        }
        MovingDrive::AutoRun => {
            key(&mut front, KeyCode::KeyE, true);
            cs_world::movement::Mode::Stopped
        }
        MovingDrive::Click | MovingDrive::SecondClick => {
            key(&mut front, KeyCode::KeyS, true);
            cs_world::movement::Mode::Back
        }
        MovingDrive::HeldButton => {
            steer_button(&mut front, ButtonState::Released);
            key(&mut front, KeyCode::KeyS, true);
            cs_world::movement::Mode::Back
        }
    };
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), after, "{drive:?}: the movement state changed");
    assert!(
        !locked(&front),
        "{drive:?}: the change ends the action on its frame"
    );
    assert_eq!(own_overlay(&front), None, "{drive:?}");
    assert_ne!(
        actor[0].1.main().clip,
        clips.index_of("strike").unwrap(),
        "{drive:?}: the skill's clip is gone"
    );
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        casts(&log),
        [request(1, 1, None), request(2, 1, None)],
        "{drive:?}: a press after the change is accepted"
    );
}

#[test]
fn skc_057_moving_forward_held_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::Forward);
    moving_skill_ends_at_a_change(MovingDrive::Forward);
}

#[test]
fn skc_057_moving_back_held_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::Back);
    moving_skill_ends_at_a_change(MovingDrive::Back);
}

#[test]
fn skc_057_moving_auto_run_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::AutoRun);
    moving_skill_ends_at_a_change(MovingDrive::AutoRun);
}

#[test]
fn skc_057_moving_click_run_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::Click);
    moving_skill_ends_at_a_change(MovingDrive::Click);
}

#[test]
fn skc_057_moving_held_left_button_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::HeldButton);
    moving_skill_ends_at_a_change(MovingDrive::HeldButton);
}

#[test]
fn skc_057_moving_second_click_skill_plays_whole_and_stays_busy_until_a_change() {
    moving_skill_plays_to_its_end(MovingDrive::SecondClick);
    moving_skill_ends_at_a_change(MovingDrive::SecondClick);
}

/// SKC-050, SKC-057, ENT-050 (crescentsiege#155): standing, the same skill's clip plays on the whole body and every
/// press is refused until it has ended; a start from standing (`move_forward` pressed) ends it on its frame, and the
/// running clip follows.
#[test]
fn skc_057_moving_standing_skill_plays_to_its_end_and_a_start_ends_it() {
    for start in [false, true] {
        let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), false);
        let rig = fixture_rig();
        let clips = strike_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        let strike = clips.index_of("strike").unwrap();
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        let mut steps = 1;
        while locked(&front) {
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some("strike_fixture"),
                "step {steps}"
            );
            assert_eq!(actor[0].1.main().clip, strike, "step {steps}");
            assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
            if start && steps == STRIKE_FRAMES / 2 {
                key(&mut front, KeyCode::KeyW, true);
                animate_step(&mut front, &mut clock, &mut actor);
                assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
                assert!(
                    !locked(&front),
                    "a start from standing ends the action on its frame"
                );
                assert_eq!(own_overlay(&front), None);
                assert_eq!(actor[0].1.main().clip, clips.index_of("run").unwrap());
                break;
            }
            front.request_cast(1, None);
            animate_step(&mut front, &mut clock, &mut actor);
            steps += 1;
            assert_eq!(casts(&log), [request(1, 1, None)], "step {steps}: refused");
            assert!(steps <= 2 * STRIKE_FRAMES, "the action never ended");
        }
        if !start {
            assert!(steps >= STRIKE_FRAMES - 1, "ended at step {steps}");
        }
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(
            casts(&log),
            [request(1, 1, None), request(2, 1, None)],
            "start {start}: accepted after the action"
        );
    }
}

/// Open ground with a fence: once [`FenceWorld::close`] has set it, a point farther than its limit from its centre is
/// outside the terrain, so a step there is blocked (INP-089 step 3, INP-093).
#[derive(Default)]
pub(super) struct FenceWorld {
    fence: std::cell::Cell<Option<(cs_world::movement::Vec2, f32)>>,
}

impl FenceWorld {
    /// Closes the fence just behind the player's next step from `position`, `step` long, away from `centre`.
    pub(super) fn close(&self, centre: Vec3, position: Vec3, step: f32) {
        let centre = cs_world::movement::Vec2::new(centre.x, centre.z);
        let here = cs_world::movement::Vec2::new(position.x, position.z);
        self.fence.set(Some((centre, here.distance(centre) + step / 2.0)));
    }
}

impl cs_world::movement::MovementWorld for FenceWorld {
    fn inside(&self, point: cs_world::movement::Vec2) -> bool {
        self.fence
            .get()
            .is_none_or(|(centre, limit)| point.distance(centre) <= limit)
    }
    fn terrain_height(&self, _: cs_world::movement::Vec2) -> Option<f32> {
        Some(0.0)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, _: cs_world::movement::Vec2, _: f32) -> Option<cs_world::collision::Hit> {
        None
    }
    fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<cs_world::collision::Hit> {
        None
    }
}

/// [`animate_step`] over `world`.
pub(super) fn animate_step_in(
    world: &FenceWorld,
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actors: &mut [(u32, Animation<'_>)],
) {
    let time = clock.run(front);
    front.step_world_with_picks(world, &mut PickFixture::default(), VIEWPORT, None);
    for (id, animation) in actors {
        front
            .world_entities_mut()
            .unwrap()
            .animate(*id, animation, time.now, time.dt)
            .unwrap();
    }
    front.advance_skill_casts();
    front.advance_skill_landings();
}

/// The `strike` clip 1.2 s long (36 frames at the rig's 30 fps) with a 0.1 s opening blend, as the recorded skill's,
/// with the moving clips.
fn blended_strike_clips() -> ClipTable {
    let mut strike = Clip::new("strike", 20.0, 56.0);
    strike.blend_time = 0.1;
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        strike,
    ])
    .unwrap()
}

/// [`upper_strike_session`] without an upper-body row, whose server answers each of the first `presses` requests of
/// skill 1 with its fire at once.
fn repeated_strike_session(presses: u16) -> (FrontRuntime, FrameLoop, Recording) {
    let script = (2..=presses).fold(WorldScript::new(OWN), |script, seq| {
        script.on_send(
            request(seq, 1, None),
            [(
                1,
                ServerMessage::SkillFire {
                    caster: OWN,
                    cast: 40 + u32::from(seq),
                    skill: 1,
                    target: Some(OWN),
                    point: None,
                    item: None,
                    landing: 0.0,
                    seq: Some(seq),
                    cooldown: None,
                },
            )],
        )
    });
    upper_strike_session(script, false)
}

/// The seconds the clip `name` plays from its start: its opening blend, during which its frame does not advance
/// (ANI-004 step 2), and its frames.
fn clip_seconds(clips: &ClipTable, name: &str) -> f64 {
    let clip = clips.get(clips.index_of(name).unwrap()).unwrap();
    f64::from(clip.blend_time + (clip.end - clip.start) / clip.rate)
}

/// SKC-050, SKC-057, INP-093 (Q-2289, Q-2330; crescentsiege#155): a synthetic run of the recorded sequence. The player
/// holds `move_back` from 1.00 s to 5.00 s and presses an instant main skill, whose action (a 1.2 s clip with a 0.1 s
/// opening blend, no upper-body row) plays on the whole body while it walks backward, at 1.50 s and every 0.40 s up to 4.30 s. In the open the held
/// key ends nothing, so a press inside the action's clip is refused and the first one after it fires; at 4.10 s the
/// player backs into a fence, which ends the action on that frame, so the press at 4.30 s fires inside what would
/// have been the clip. The presses go: fire, three refused, fire, two refused, fire.
#[test]
fn skc_057_moving_back_held_presses_follow_the_recorded_sequence() {
    let (mut front, mut clock, log) = repeated_strike_session(8);
    let rig = fixture_rig();
    let clips = blended_strike_clips();
    let layers = upper_layers();
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    let centre = own_position(&front);
    let lock = clip_seconds(&clips, "strike");
    // Steps of 0.05 s from 0: the key from step 20 to 100, the presses at steps 30, 38, ... 86, the fence from 82.
    let presses: Vec<u32> = (0..8).map(|press| 30 + 8 * press).collect();
    let mut fired = Vec::new();
    let mut last_fire: Option<u32> = None;
    let mut blocked_at = None;
    let mut previous = own_position(&front);
    for step in 0..=100u32 {
        match step {
            20 => key(&mut front, KeyCode::KeyS, true),
            100 => key(&mut front, KeyCode::KeyS, false),
            _ => {}
        }
        if step == 82 {
            let position = own_position(&front);
            world.close(centre, position, position.distance(previous));
        }
        let pressed = presses.contains(&step);
        let sent = casts(&log).len();
        if pressed {
            front.request_cast(1, None);
        }
        previous = own_position(&front);
        let playing = locked(&front);
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
        if blocked_at.is_none() && step > 20 && own_mode(&front) == cs_world::movement::Mode::Stopped {
            blocked_at = Some(step);
            assert!(playing, "step {step}: the action played when the fence was met");
            assert!(
                !locked(&front),
                "step {step}: backing into the fence ends the action"
            );
            assert_eq!(own_overlay(&front), None, "step {step}");
        }
        if pressed {
            let fire = casts(&log).len() > sent;
            if let Some(last) = last_fire.filter(|_| blocked_at.is_none()) {
                assert_eq!(
                    fire,
                    f64::from(step - last) * 0.05 >= lock,
                    "step {step}: a press {:.2} s after the last fire, the clip being {lock:.2} s",
                    f64::from(step - last) * 0.05
                );
            }
            if fire {
                last_fire = Some(step);
            }
            fired.push(fire);
        }
        if (21..100).contains(&step) && blocked_at.is_none() {
            assert_eq!(own_mode(&front), cs_world::movement::Mode::Back, "step {step}");
            if last_fire.is_some_and(|last| f64::from(step - last) * 0.05 < lock - 0.1) {
                assert_eq!(
                    own_overlay(&front).as_deref(),
                    Some("strike_fixture"),
                    "step {step}: the swing shows while walking backward"
                );
                assert_eq!(
                    actor[0].1.main().clip,
                    clips.index_of("strike").unwrap(),
                    "step {step}"
                );
            }
        }
    }
    assert_eq!(blocked_at, Some(82), "the fence is met at 4.10 s");
    assert_eq!(
        fired,
        [true, false, false, false, true, false, false, true],
        "1.50 fires, 1.90 to 2.70 are refused, 3.10 fires, 3.50 and 3.90 are refused, 4.30 fires"
    );
}

/// INP-093, SKC-057 (Q-2330; crescentsiege#155): against a fence a held `move_back` sets the moving state again on
/// every frame and its blocked step stops it on the same frame; that is a change of the movement state, unlike a held
/// key in the open (the `skc_057_moving_back_held_` test): an instant skill triggered while the player leans there
/// fires, its action is ended by the held key's next blocked command (in this harness on the trigger's own frame, the
/// trigger coming before the frame's movement), and the next press is accepted at once. Nothing further is reported.
#[test]
fn skc_057_moving_back_held_against_an_obstacle_ends_the_skill_action() {
    let (mut front, mut clock, log) = repeated_strike_session(2);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    let centre = own_position(&front);
    key(&mut front, KeyCode::KeyS, true);
    let mut previous = own_position(&front);
    for _ in 0..4 {
        previous = own_position(&front);
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
    }
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Back);
    let position = own_position(&front);
    world.close(centre, position, position.distance(previous));
    for _ in 0..3 {
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
    }
    assert_eq!(
        own_mode(&front),
        cs_world::movement::Mode::Stopped,
        "the fence stops the player"
    );
    let leaning = own_position(&front);
    let reports = log
        .messages()
        .iter()
        .filter(|entry| matches!(entry.message, ClientMessage::MoveInput { .. }))
        .count();
    front.request_cast(1, None);
    animate_step_in(&world, &mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 1, None)], "the press fires");
    if locked(&front) {
        // An action started after the frame's movement ends at the next frame's blocked command.
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
    }
    assert!(!locked(&front), "the held key's blocked command ends the action");
    assert_eq!(own_overlay(&front), None);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Stopped);
    front.request_cast(1, None);
    animate_step_in(&world, &mut front, &mut clock, &mut actor);
    assert_eq!(
        casts(&log),
        [request(1, 1, None), request(2, 1, None)],
        "the next press is accepted at once"
    );
    assert_eq!(own_position(&front), leaning, "the player stays at the fence");
    assert_eq!(
        log.messages()
            .iter()
            .filter(|entry| matches!(entry.message, ClientMessage::MoveInput { .. }))
            .count(),
        reports,
        "nothing further is reported"
    );
}

/// SKC-057, INP-079 (Q-2289; crescentsiege#155): the stop on arrival at a click-to-move destination changes the
/// movement state: an instant skill's action triggered on the way, playing on the whole body, ends on the arrival's
/// frame, before its clip's end, and the next press is accepted.
#[test]
fn skc_057_moving_click_run_arrival_ends_the_skill_action() {
    let (mut front, mut clock, log) = upper_strike_session(WorldScript::new(OWN), false);
    let rig = fixture_rig();
    let clips = strike_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    click_button(&mut front, STEER_CURSOR, ButtonState::Pressed);
    animate_step(&mut front, &mut clock, &mut actor);
    click_button(&mut front, STEER_CURSOR, ButtonState::Released);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    front.request_cast(1, None);
    let mut steps = 0;
    loop {
        let from = own_position(&front);
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        if own_mode(&front) == cs_world::movement::Mode::Stopped {
            break;
        }
        assert_moving_action(
            &front,
            &actor,
            &clips,
            MovingDrive::Click,
            from,
            &format!("step {steps}"),
        );
        assert!(
            steps < STRIKE_FRAMES - 2,
            "the destination is reached before the clip's end"
        );
    }
    assert!(steps > 1, "the action played on the way");
    assert!(!locked(&front), "the arrival ends the action on its frame");
    assert_eq!(own_overlay(&front), None);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 1, None), request(2, 1, None)]);
}

/// SKC-050, SKC-057, ANI-002, ANI-004, ANI-005 (Q-2330; crescentsiege#155): the own skill action's clip starts with its
/// 0.1 s opening blend, during which its frame does not advance, so the action, and the main cast's lock with it, ends
/// at the blend's time plus the clip's 1.2 s, standing and walking backward alike: a press 1.25 s after the trigger is
/// refused and one 1.32 s after it is accepted. The times come from the clip. Frames of 0.01 s.
#[test]
fn skc_057_moving_opening_blend_lengthens_the_lock_by_its_time() {
    for moving in [false, true] {
        let (mut front, mut clock, log) = strike_session_at(WorldScript::new(OWN), false, true, "0.01");
        let rig = fixture_rig();
        let clips = blended_strike_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        if moving {
            key(&mut front, KeyCode::KeyS, true);
        }
        // The first clip after the model became ready starts without a blend (ENT-059): the frames before the
        // trigger take it.
        for _ in 0..4 {
            animate_step(&mut front, &mut clock, &mut actor);
        }
        let mode = if moving {
            cs_world::movement::Mode::Back
        } else {
            cs_world::movement::Mode::Stopped
        };
        let strike = clips.get(clips.index_of("strike").unwrap()).unwrap();
        let lock = clip_seconds(&clips, "strike");
        let refused = ((lock - 0.05) * 100.0).round() as u32;
        let accepted = ((lock + 0.02) * 100.0).round() as u32;
        assert_eq!((refused, accepted), (125, 132), "the clip's own times");
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        for frame in 1..=accepted {
            let pressed = frame == refused || frame == accepted;
            if pressed {
                front.request_cast(1, None);
            }
            animate_step(&mut front, &mut clock, &mut actor);
            let context = format!(
                "moving {moving}, {:.2} s after the trigger",
                f64::from(frame) / 100.0
            );
            assert_eq!(own_mode(&front), mode, "{context}");
            if frame <= 9 {
                assert_eq!(
                    actor[0].1.main().frame,
                    strike.start,
                    "{context}: the frame does not advance while blending"
                );
            }
            if frame == refused {
                assert_eq!(casts(&log), [request(1, 1, None)], "{context}: refused");
                assert!(locked(&front), "{context}");
                assert_eq!(
                    own_overlay(&front).as_deref(),
                    Some("strike_fixture"),
                    "{context}"
                );
            }
        }
        assert_eq!(
            casts(&log),
            [request(1, 1, None), request(2, 1, None)],
            "moving {moving}: the press 1.32 s after the trigger is accepted"
        );
    }
}

/// Q-2334: the 1.5 s `swing` clip's steps of 0.05 s.
const SWING_STEPS: u32 = 30;

/// The moving clips and the 1.5 s `swing` clip (45 frames at the rig's 30 fps).
fn q2334_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("walk_back", 84.0, 90.0),
        Clip::new("swing", 20.0, 65.0),
    ])
    .unwrap()
}

/// ENT-050, SKC-057 (Q-2334): an instant main self-aimed skill (1) whose `cast_action` binds the `swing` clip with no
/// upper-body part, under `skills.busy_through_action = busy`; the server answers each of the player's first three
/// requests of it with its fire after a tick. A player of the own nation (`OTHER`) stands at `other` (x, z). Remote
/// motion has no catch-up and holds a moving state 3 s past its goal (ENT-033). `extend` extends the world script.
fn q2334_session(
    busy: bool,
    other: [f32; 2],
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    let script = (1..=3u16).fold(
        WorldScript::new(OWN).at(
            0,
            target_spawn(OTHER, EntityKind::Player, other[0], other[1], 1, 0),
        ),
        |script, seq| {
            script.on_send(
                request(seq, 1, None),
                [(
                    1,
                    ServerMessage::SkillFire {
                        caster: OWN,
                        cast: 40 + u32::from(seq),
                        skill: 1,
                        target: Some(OWN),
                        point: None,
                        item: None,
                        landing: 0.0,
                        seq: Some(seq),
                        cooldown: None,
                    },
                )],
            )
        },
    );
    let script = extend(script);
    let skills = table(
        "skills",
        vec![
            row(1)
                .with("aim", "self")
                .with("affects", "self")
                .with("cast_time", 0.0)
                .with("cast_action", "q2334_swing"),
        ],
    );
    let source = source(&format!("busy_through_action={busy}"))
        .with(
            cs_profile::MANIFEST_ID,
            "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills', 'entities']",
        )
        .with("profile/entities/entities.toml", "hold_time=3.0\ncatch_up=1.0")
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            "profile/entities/bindings.toml",
            "[[binding]]
kind=['player']
action='q2334_swing'
clips=['swing']
upper=false",
        );
    movement_session_from(script, &source, |content| {
        npc_templates(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// The skill 1 fire of another player's main cast (`OTHER`'s), with no target.
fn q2334_remote_fire() -> ServerMessage {
    ServerMessage::SkillFire {
        caster: OTHER,
        cast: 60,
        skill: 1,
        target: None,
        point: None,
        item: None,
        landing: 0.0,
        seq: None,
        cooldown: None,
    }
}

fn q2334_remote(front: &FrontRuntime) -> &cs_world::entities::Entity {
    store(front).get(OTHER).unwrap()
}

fn q2334_remote_overlay(front: &FrontRuntime) -> Option<String> {
    q2334_remote(front)
        .animation_layers()
        .1
        .map(|(name, _)| name.to_owned())
}

fn q2334_remote_mode(front: &FrontRuntime) -> cs_world::movement::Mode {
    q2334_remote(front).motion.displayed.movement
}

/// How another player's movement goes on while its skill action plays in a Q-2334 test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteChange {
    /// It runs on, 10 m at 4 m/s, past the action's clip: no change.
    Keep,
    /// It runs 3 m, and the server's stop at that goal comes while it is on the way: it becomes `stopped` there.
    Stop,
    /// It walks, then runs.
    WalkToRun,
    /// It runs, then walks backward.
    Back,
}

impl RemoteChange {
    /// The remote's movement before the cast, and the change while its action plays.
    fn messages(self) -> (ServerMessage, Option<ServerMessage>) {
        let run = |goal: f32| entity_move(OTHER, 1, [2.0, 0.0, goal], 0.0, MoveMode::Run, Some(4.0));
        match self {
            Self::Keep => (run(10.0), None),
            Self::Stop => (
                run(3.0),
                Some(entity_move(OTHER, 2, [2.0, 0.0, 3.0], 0.0, MoveMode::Stop, None)),
            ),
            Self::WalkToRun => (
                entity_move(OTHER, 1, [2.0, 0.0, 4.0], 0.0, MoveMode::Walk, Some(1.5)),
                Some(entity_move(
                    OTHER,
                    2,
                    [2.0, 0.0, 10.0],
                    0.0,
                    MoveMode::Run,
                    Some(4.0),
                )),
            ),
            Self::Back => (
                run(10.0),
                Some(entity_move(
                    OTHER,
                    2,
                    [2.0, 0.0, 0.0],
                    0.0,
                    MoveMode::Back,
                    Some(1.5),
                )),
            ),
        }
    }

    fn first(self) -> cs_world::movement::Mode {
        if self == Self::WalkToRun {
            cs_world::movement::Mode::Walk
        } else {
            cs_world::movement::Mode::Run
        }
    }
}

/// Another player's skill action plays on its main controller, not its moving clip, while it moves in `first`.
fn q2334_remote_playing(
    front: &FrontRuntime,
    actor: &[(u32, Animation<'_>); 1],
    swing: usize,
    first: cs_world::movement::Mode,
    context: &str,
) {
    assert_eq!(
        q2334_remote_overlay(front).as_deref(),
        Some("q2334_swing"),
        "{context}: the skill's action plays"
    );
    assert_eq!(
        actor[0].1.main().clip,
        swing,
        "{context}: on the main controller, not the moving clip"
    );
    assert!(actor[0].1.upper().is_none(), "{context}");
    assert_eq!(q2334_remote_mode(front), first, "{context}: it keeps moving");
}

/// ENT-050 (Q-2334): another player moving by `change` when the server reports its main cast's fire. With
/// `skills.busy_through_action`, the skill's action, whose row has no upper-body part, starts on the main controller
/// from its first frame while the player keeps moving: moving on in the state it had (so a player already moving when
/// it starts has made no change) ends nothing, and the action ends at its clip's end, or at the next change of the
/// player's displayed movement state, on that frame, the moving clip then playing. Without it the action is not started
/// while the player moves (ENT-050), and the moving clip plays on.
fn q2334_remote_action(busy: bool, change: RemoteChange) {
    let context = format!("busy {busy}, {change:?}");
    let (start, changed) = change.messages();
    let (mut front, mut clock, _) = q2334_session(busy, [2.0, 0.0], |script| {
        let script = script
            .on_send(ClientMessage::Emote { action: 1 }, [(0, start)])
            .on_send(ClientMessage::Emote { action: 2 }, [(0, q2334_remote_fire())]);
        match changed {
            Some(message) => script.on_send(ClientMessage::Emote { action: 3 }, [(0, message)]),
            None => script,
        }
    });
    let rig = fixture_rig();
    let clips = q2334_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OTHER, &clips);
    let mut actor = [(
        OTHER,
        Animation::new(&rig.0, &rig.1, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    let swing = clips.index_of("swing").unwrap();
    let first = change.first();
    let moving_clip = clips
        .index_of(if first == cs_world::movement::Mode::Walk {
            "walk"
        } else {
            "run"
        })
        .unwrap();
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(
        q2334_remote_mode(&front),
        first,
        "{context}: it moves before the cast"
    );
    assert_eq!(actor[0].1.main().clip, moving_clip, "{context}");
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    if !busy {
        for step in 0..SWING_STEPS {
            animate_step(&mut front, &mut clock, &mut actor);
            assert_eq!(
                q2334_remote_overlay(&front),
                None,
                "{context} step {step}: not started"
            );
            assert_eq!(actor[0].1.main().clip, moving_clip, "{context} step {step}");
            assert_eq!(q2334_remote_mode(&front), first, "{context} step {step}");
        }
        return;
    }
    let mut waited = 0;
    while q2334_remote_overlay(&front).is_none() {
        animate_step(&mut front, &mut clock, &mut actor);
        waited += 1;
        assert!(waited <= 5, "{context}: the fire never started the action");
    }
    q2334_remote_playing(&front, &actor, swing, first, &format!("{context} step 0"));
    assert!(actor[0].1.main().frame < 22.0, "{context}: from its first frame");
    let mut steps = 1;
    if change == RemoteChange::Keep {
        loop {
            let from = q2334_remote(&front).motion.displayed.position;
            animate_step(&mut front, &mut clock, &mut actor);
            steps += 1;
            if q2334_remote_overlay(&front).is_none() {
                break;
            }
            q2334_remote_playing(&front, &actor, swing, first, &format!("{context} step {steps}"));
            assert!(
                q2334_remote(&front).motion.displayed.position.distance(from) > 0.01,
                "{context} step {steps}: it moved on"
            );
            assert!(steps <= 2 * SWING_STEPS, "{context}: the action never ended");
        }
        assert!(
            steps >= SWING_STEPS - 1,
            "{context}: the action ended at step {steps}, before its clip's end"
        );
        assert_eq!(q2334_remote_mode(&front), first, "{context}");
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(
            actor[0].1.main().clip,
            moving_clip,
            "{context}: the moving clip follows"
        );
        return;
    }
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        q2334_remote_playing(&front, &actor, swing, first, &format!("{context} step {steps}"));
    }
    front.send_world(ClientMessage::Emote { action: 3 }).unwrap();
    loop {
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        if q2334_remote_mode(&front) != first {
            break;
        }
        q2334_remote_playing(&front, &actor, swing, first, &format!("{context} step {steps}"));
        assert!(
            steps < SWING_STEPS - 2,
            "{context}: the change came after the clip's end"
        );
    }
    assert_eq!(
        q2334_remote_overlay(&front),
        None,
        "{context} step {steps}: the change of the movement state ends the action on its frame"
    );
    assert_ne!(
        actor[0].1.main().clip,
        swing,
        "{context}: the skill's clip is gone"
    );
    if change != RemoteChange::Stop {
        let clip = if change == RemoteChange::Back {
            "walk_back"
        } else {
            "run"
        };
        assert_eq!(
            actor[0].1.main().clip,
            clips.index_of(clip).unwrap(),
            "{context}: the new moving clip plays"
        );
    }
}

#[test]
fn q2334_another_players_skill_while_running_plays_whole_to_its_clip_end() {
    q2334_remote_action(true, RemoteChange::Keep);
}

#[test]
fn q2334_another_players_skill_ends_when_it_stops() {
    q2334_remote_action(true, RemoteChange::Stop);
}

#[test]
fn q2334_another_players_skill_ends_when_it_changes_from_walking_to_running() {
    q2334_remote_action(true, RemoteChange::WalkToRun);
}

#[test]
fn q2334_another_players_skill_ends_when_it_starts_walking_back() {
    q2334_remote_action(true, RemoteChange::Back);
}

#[test]
fn q2334_without_busy_through_action_another_players_moving_skill_is_not_started() {
    q2334_remote_action(false, RemoteChange::Keep);
}

/// [`animate_step`] with `picks`, returning whether the own main cast held the cast lock after the frame's movement
/// step, before the entities' animation: an action the movement ended has let go of it there, so the frame's swing
/// may start (SKC-057).
fn q2334_step(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    actors: &mut [(u32, Animation<'_>)],
    picks: &mut PickFixture,
) -> bool {
    let time = clock.run(front);
    front.step_world_with_picks(&FlatWorld, picks, VIEWPORT, None);
    let held = locked(front);
    for (id, animation) in actors {
        front
            .world_entities_mut()
            .unwrap()
            .animate(*id, animation, time.now, time.dt)
            .unwrap();
    }
    front.advance_skill_casts();
    front.advance_skill_landings();
    held
}

/// The own skill action plays its `swing` clip on the whole body and holds the cast lock while the player moves in
/// `mode`.
fn q2334_own_action(
    front: &FrontRuntime,
    actor: &[(u32, Animation<'_>); 1],
    clips: &ClipTable,
    mode: cs_world::movement::Mode,
    context: &str,
) {
    assert_eq!(
        own_overlay(front).as_deref(),
        Some("q2334_swing"),
        "{context}: the skill's action plays"
    );
    assert_eq!(
        actor[0].1.main().clip,
        clips.index_of("swing").unwrap(),
        "{context}: on the whole body"
    );
    assert!(locked(front), "{context}: it keeps the main cast busy");
    assert_eq!(own_mode(front), mode, "{context}");
}

/// `cause` changed the own movement state on the last step: the skill's action and the main cast's lock ended at the
/// movement step (`held` false), so the base action shows.
fn q2334_own_ended(
    front: &FrontRuntime,
    actor: &[(u32, Animation<'_>); 1],
    clips: &ClipTable,
    held: bool,
    cause: &str,
) {
    assert!(
        !held,
        "{cause}: the change ends the action at the movement step, before the frame's swings"
    );
    assert!(!locked(front), "{cause}");
    assert_ne!(own_overlay(front).as_deref(), Some("q2334_swing"), "{cause}");
    assert_ne!(
        actor[0].1.main().clip,
        clips.index_of("swing").unwrap(),
        "{cause}: the skill's clip is gone"
    );
}

/// SKC-057 (Q-2334): a change between walking and running by `toggle_run` (T) while the own skill action plays on the
/// whole body ends it on that frame, running to walking and walking to running, and the next press is accepted.
#[test]
fn q2334_toggle_run_while_moving_ends_the_own_skill_action() {
    use cs_world::movement::Mode;
    let (mut front, mut clock, log) = q2334_session(true, [30.0, 30.0], |script| script);
    let rig = fixture_rig();
    let clips = q2334_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    key(&mut front, KeyCode::KeyW, true);
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(own_mode(&front), Mode::Run);
    for (press, from, to) in [(1u16, Mode::Run, Mode::Walk), (2, Mode::Walk, Mode::Run)] {
        let context = format!("{from:?} to {to:?}");
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(
            casts(&log).len(),
            usize::from(press),
            "{context}: the press fires"
        );
        for step in 0..4 {
            let position = own_position(&front);
            q2334_own_action(&front, &actor, &clips, from, &format!("{context} step {step}"));
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(
                own_position(&front).distance(position) > 0.01,
                "{context}: it moves on"
            );
        }
        q2334_own_action(&front, &actor, &clips, from, &context);
        key(&mut front, KeyCode::KeyT, true);
        let held = q2334_step(&mut front, &mut clock, &mut actor, &mut PickFixture::default());
        key(&mut front, KeyCode::KeyT, false);
        assert_eq!(own_mode(&front), to, "{context}: `toggle_run` changed the state");
        q2334_own_ended(&front, &actor, &clips, held, &context);
        let moving = if to == Mode::Walk { "walk" } else { "run" };
        assert_eq!(
            actor[0].1.main().clip,
            clips.index_of(moving).unwrap(),
            "{context}"
        );
    }
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log).len(), 3, "a press after the change is accepted");
}

/// SKC-057 (Q-2334): a stun while the own skill action plays on the whole body stops the player, and that stop ends the
/// action on its frame.
#[test]
fn q2334_a_stun_while_moving_ends_the_own_skill_action() {
    use cs_client::session::messages::state_bits::STUNNED;
    let (mut front, mut clock, _) = q2334_session(true, [30.0, 30.0], |script| {
        script.on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                ServerMessage::EntityState {
                    id: OWN,
                    state: STUNNED,
                    hp_pct: 100,
                },
            )],
        )
    });
    let rig = fixture_rig();
    let clips = q2334_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    key(&mut front, KeyCode::KeyW, true);
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    front.request_cast(1, None);
    for step in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
        q2334_own_action(
            &front,
            &actor,
            &clips,
            cs_world::movement::Mode::Run,
            &format!("step {step}"),
        );
    }
    assert!(!front.world_auto_attack(), "no auto-attack to cut");
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    let mut steps = 0;
    let held = loop {
        let held = q2334_step(&mut front, &mut clock, &mut actor, &mut PickFixture::default());
        steps += 1;
        if own_mode(&front) == cs_world::movement::Mode::Stopped {
            break held;
        }
        q2334_own_action(
            &front,
            &actor,
            &clips,
            cs_world::movement::Mode::Run,
            "before the stun",
        );
        assert!(steps <= 5, "the stun never stopped the player");
    };
    assert!(front.world_controls().unwrap().mover.locks.stunned);
    q2334_own_ended(&front, &actor, &clips, held, "the stun");
}

/// Ctrl + a left press on the player `OTHER` in the click-to-move view: the own player follows it (INP-083).
fn q2334_follow(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, true);
    key(front, KeyCode::ControlLeft, true);
    click_target(front, clock, &mut picks, MouseButton::Left, 700.0);
    key(front, KeyCode::ControlLeft, false);
    assert_eq!(own_mode(front), cs_world::movement::Mode::Run, "the follow runs");
}

/// SKC-057, INP-084 (Q-2334): the own player follows another player, and while it follows, an instant skill's action
/// plays on the whole body: the follow's frames leave it running and end nothing, and reaching the followed player, a
/// stop, ends the action on that frame, before its clip's end; the next press is accepted.
#[test]
fn q2334_reaching_the_followed_player_ends_the_own_skill_action() {
    let (mut front, mut clock, log) = q2334_session(true, [6.0, 0.0], |script| script);
    let rig = fixture_rig();
    let clips = q2334_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2334_follow(&mut front, &mut clock);
    animate_step(&mut front, &mut clock, &mut actor);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    q2334_own_action(
        &front,
        &actor,
        &clips,
        cs_world::movement::Mode::Run,
        "the trigger's frame",
    );
    let mut steps = 1;
    let held = loop {
        let position = own_position(&front);
        let held = q2334_step(&mut front, &mut clock, &mut actor, &mut PickFixture::default());
        steps += 1;
        if own_mode(&front) == cs_world::movement::Mode::Stopped {
            break held;
        }
        q2334_own_action(
            &front,
            &actor,
            &clips,
            cs_world::movement::Mode::Run,
            &format!("following, step {steps}"),
        );
        assert!(
            own_position(&front).distance(position) > 0.01,
            "step {steps}: it follows"
        );
        assert!(
            steps < SWING_STEPS - 2,
            "the followed player is reached before the clip's end"
        );
    };
    assert!(steps > 3, "the action played while following");
    q2334_own_ended(&front, &actor, &clips, held, "the reach");
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 1, None), request(2, 1, None)]);
}

/// SKC-057 (Q-2334): following, and a click on open ground that gives the following player a destination, leave it
/// running: neither changes the movement state, so the own skill action plays on the whole body to its clip's end,
/// every press until then refused.
#[test]
fn q2334_following_and_a_click_that_leave_the_player_running_end_nothing() {
    let (mut front, mut clock, log) = q2334_session(true, [25.0, 0.0], |script| script);
    let rig = fixture_rig();
    let clips = q2334_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2334_follow(&mut front, &mut clock);
    animate_step(&mut front, &mut clock, &mut actor);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    let mut steps = 1;
    while locked(&front) {
        q2334_own_action(
            &front,
            &actor,
            &clips,
            cs_world::movement::Mode::Run,
            &format!("step {steps}"),
        );
        let position = own_position(&front);
        match steps {
            5 => click_button(&mut front, RUN_CURSOR, ButtonState::Pressed),
            6 => click_button(&mut front, RUN_CURSOR, ButtonState::Released),
            _ => {}
        }
        front.request_cast(1, None);
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        assert!(
            own_position(&front).distance(position) > 0.01,
            "step {steps}: it runs on"
        );
        assert_eq!(
            casts(&log),
            [request(1, 1, None)],
            "step {steps}: the press is refused"
        );
        assert!(steps <= 2 * SWING_STEPS, "the action never ended");
        if steps == 7 {
            assert!(
                front.world_controls().unwrap().mover.destination.is_some(),
                "the click gave a destination"
            );
        }
    }
    assert!(
        steps >= SWING_STEPS - 1,
        "the action ended at step {steps}, before its clip's end"
    );
    assert_eq!(own_mode(&front), cs_world::movement::Mode::Run);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(casts(&log), [request(1, 1, None), request(2, 1, None)]);
}

/// The moving clips, the 1.5 s `swing` clip and the half-second `strike` clip.
fn q2337_clips() -> ClipTable {
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("swing", 20.0, 65.0),
        Clip::new("strike", 20.0, 35.0),
    ])
    .unwrap()
}

/// INP-085, SKC-057 (Q-2337): a monster (`OTHER`) at `z` metres ahead, own swings predicted at a 0.5 s interval with a
/// 1 m attack reach, under `skills.busy_through_action` and `skills.predict = predict`, in the click-to-move (orbit)
/// view with targets that don't block.
/// Skill 1 is an instant main self-aimed skill whose `cast_action` binds the whole-body `swing` clip, its fire answered
/// after a tick; skill 2 has a 0.25 s cast time and the unstretched whole-body `q2337_prepare` action (the `swing` clip),
/// its start answered after six ticks and its fire five later. `attack` binds `strike`. `extend` extends the script.
fn q2337_session(
    predict: bool,
    z: f32,
    extend: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    let stats = ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 100,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: Some(0.5),
        attack_reach: Some(1.0),
        attack_centre_limit: None,
        stats: vec![],
    };
    let instant = ServerMessage::SkillFire {
        caster: OWN,
        cast: 40,
        skill: 1,
        target: Some(OWN),
        point: None,
        item: None,
        landing: 0.0,
        seq: Some(1),
        cooldown: None,
    };
    let script = WorldScript::new(OWN)
        .at(0, stats)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, z, 2, 0))
        .on_send(request(1, 1, None), [(1, instant)])
        .on_send(
            request(1, 2, None),
            [
                (6, start(OWN, 41, 2, Some(1), 0.25)),
                (11, fire(OWN, 41, 2, Some(1), 0.0)),
            ],
        );
    let script = extend(script);
    let own = |row: RowInput<()>| row.with("aim", "self").with("affects", "self");
    let skills = table(
        "skills",
        vec![
            own(row(1))
                .with("cast_time", 0.0)
                .with("cast_action", "q2334_swing"),
            own(row(2))
                .with("cast_time", 0.25)
                .with("cast_action", "q2337_prepare")
                .with("stretch", false),
        ],
    );
    let source = source(&format!("busy_through_action=true\npredict={predict}"))
        .with(
            cs_profile::MANIFEST_ID,
            "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills', 'entities']",
        )
        .with("profile/entities/entities.toml", "own_swing='predicted'")
        // INP-090: the monster doesn't block, so a run-up reaches this fixture's 0.5 m attack distance.
        .with(
            cs_profile::engine::controls::CONTROLS_FILE,
            "[camera]\nstart_view='orbit'\n[move]\nblock_factor=0.0",
        )
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            "profile/entities/bindings.toml",
            "[[binding]]
kind=['player']
action='q2334_swing'
clips=['swing']
upper=false

[[binding]]
kind=['player']
action='q2337_prepare'
clips=['swing']
upper=false

[[binding]]
kind=['player']
action='attack'
clips=['strike']",
        );
    movement_session_from(script, &source, |content| {
        npc_templates(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// Selects the monster (Z) and switches auto-attack on (R).
fn q2337_attack(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>); 1]) {
    press(front, clock, actor, KeyCode::KeyZ);
    animate_step(front, clock, actor);
    press(front, clock, actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
}

/// Selects the monster 6 m ahead and switches auto-attack on: the player runs up to it (INP-085).
fn q2337_run_up(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>); 1]) {
    q2337_attack(front, clock, actor);
    for _ in 0..4 {
        animate_step(front, clock, actor);
    }
    assert_eq!(
        own_mode(front),
        cs_world::movement::Mode::Run,
        "the run-up is under way"
    );
}

/// SKC-057, INP-084, INP-085 (Q-2337): an instant skill used during a run-up sends no stop and drops no run-up: the
/// player runs on toward the monster under the skill's whole-body action, which holds the main cast, and arriving ends
/// the action and the main cast on that frame, before the clip's end, so the first swing starts there.
#[test]
fn q2337_an_instant_skill_during_a_run_up_runs_on_and_arriving_ends_it_with_the_first_swing() {
    let (mut front, mut clock, log) = q2337_session(true, 6.0, |script| script);
    let rig = fixture_rig();
    let clips = q2337_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2337_run_up(&mut front, &mut clock, &mut actor);
    // As recorded (Q-2337), the skill is used about 0.4 s before the arrival: 1.8 m short of the 0.5 m attack distance
    // at 4.5 m/s.
    while own_position(&front).z < 3.7 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    let stops = |log: &Recording| {
        log.messages()
            .iter()
            .filter(|entry| {
                matches!(
                    entry.message,
                    ClientMessage::MoveInput {
                        mode: MoveMode::Stop,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!(stops(&log), 0);
    front.request_cast(1, None);
    let mut steps = 0;
    let held = loop {
        let position = own_position(&front);
        let held = q2334_step(&mut front, &mut clock, &mut actor, &mut PickFixture::default());
        steps += 1;
        if own_mode(&front) == cs_world::movement::Mode::Stopped {
            break held;
        }
        q2334_own_action(
            &front,
            &actor,
            &clips,
            cs_world::movement::Mode::Run,
            &format!("step {steps}"),
        );
        assert!(
            own_position(&front).distance(position) > 0.01,
            "step {steps}: the run-up goes on"
        );
        assert_eq!(stops(&log), 0, "step {steps}: no stop is sent");
        assert!(
            steps < SWING_STEPS - 2,
            "the monster is reached before the clip's end"
        );
    };
    assert!(
        (7..=9).contains(&steps),
        "the monster is reached {steps} steps after the trigger, not about 0.4 s"
    );
    assert!(!held, "arriving ends the action at the movement step");
    assert!(!locked(&front));
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("attack"),
        "the first swing starts on the arrival's frame"
    );
    assert_eq!(casts(&log), [request(1, 1, None)]);
}

/// INP-085, SKC-057 (Q-2337): no new run-up starts while an own instant skill's action holds the main cast: auto-attack
/// on against the monster in reach, the skill used, and the monster then 10 m away, the player stands until the action
/// has ended at its clip's end, and then runs up to it.
#[test]
fn q2337_no_new_run_up_starts_during_the_own_skill_action() {
    let (mut front, mut clock, _) = q2337_session(true, 0.2, |script| {
        script.on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                entity_move(OTHER, 18, [0.0, 0.0, 10.0], 0.0, MoveMode::Stop, None),
            )],
        )
    });
    let rig = fixture_rig();
    let clips = q2337_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2337_attack(&mut front, &mut clock, &mut actor);
    front.request_cast(1, None);
    animate_step(&mut front, &mut clock, &mut actor);
    q2334_own_action(
        &front,
        &actor,
        &clips,
        cs_world::movement::Mode::Stopped,
        "the trigger's frame",
    );
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    let start = own_position(&front);
    let mut steps = 1;
    while locked(&front) {
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        assert!(front.world_auto_attack(), "step {steps}");
        assert_eq!(
            own_mode(&front),
            cs_world::movement::Mode::Stopped,
            "step {steps}: no run-up starts during the action"
        );
        assert_eq!(own_position(&front), start, "step {steps}");
        assert!(steps <= 2 * SWING_STEPS, "the action never ended");
    }
    assert!(
        steps >= SWING_STEPS - 1,
        "the action ended at step {steps}, before its clip's end"
    );
    assert!(
        store(&front).get(OTHER).unwrap().motion.displayed.position.z > 5.0,
        "the monster is out of reach"
    );
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(
        own_mode(&front),
        cs_world::movement::Mode::Run,
        "the run-up starts once the action has ended"
    );
}

/// SKC-051, SKC-057, INP-085 (Q-2337): a skill with a cast time used during a run-up ends it: with no prediction the
/// player stops at once and runs no further while the request waits for the server's start; the start's stop ends
/// nothing of the cast, whose action plays standing and holds the main cast past its fire, and no new run-up starts
/// until the cast has ended.
#[test]
fn q2337_a_cast_time_skill_during_a_run_up_stops_it_and_keeps_its_cast() {
    let (mut front, mut clock, log) = q2337_session(false, 6.0, |script| script);
    let rig = fixture_rig();
    let clips = q2337_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2337_run_up(&mut front, &mut clock, &mut actor);
    front.request_cast(2, None);
    animate_step(&mut front, &mut clock, &mut actor);
    assert_eq!(
        own_mode(&front),
        cs_world::movement::Mode::Stopped,
        "the request ends the run-up at once"
    );
    let stopped = own_position(&front);
    let mut steps = 1;
    while own_overlay(&front).as_deref() != Some("q2337_prepare") {
        assert!(locked(&front), "step {steps}: the request holds the main cast");
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        assert_eq!(own_position(&front), stopped, "step {steps}: no further run-up");
        assert!(steps <= 8, "the cast's start never came");
    }
    assert!(
        steps >= 3,
        "the request waited {steps} steps for the cast's start"
    );
    let mut playing = 0;
    while locked(&front) {
        assert_eq!(
            own_overlay(&front).as_deref(),
            Some("q2337_prepare"),
            "step {steps}: the cast's action plays on"
        );
        assert_eq!(
            own_mode(&front),
            cs_world::movement::Mode::Stopped,
            "step {steps}"
        );
        assert_eq!(own_position(&front), stopped, "step {steps}: no new run-up");
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        playing += 1;
        assert!(steps <= 3 * SWING_STEPS, "the cast never ended");
    }
    assert!(
        playing >= 5,
        "the cast's action ended after {playing} steps, before its fire"
    );
    assert_eq!(casts(&log), [request(1, 2, None)]);
    for _ in 0..3 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(
        own_mode(&front),
        cs_world::movement::Mode::Run,
        "the run-up starts again once the cast has ended"
    );
}

/// The clips of the R-cut tests (SKC-057): `strike` is the half-second swing, `skill_long` and `skill_release` 1.3 s
/// skill actions (39 frames at the rig's 30 fps) with their hit event 0.4 s in, and `prepare` a 1 s cast clip.
fn r_cut_clips() -> ClipTable {
    let action = |name: &str, start: f32| {
        let mut clip = Clip::new(name, start, start + 39.0);
        clip.events.push(ClipEvent {
            kind: EventKind::Hit0,
            frame: start + 12.0,
        });
        clip
    };
    ClipTable::new(vec![
        Clip::new("idle", 0.0, 1.0),
        Clip::new("run", 2.0, 62.0),
        Clip::new("walk", 64.0, 84.0),
        Clip::new("strike", 20.0, 35.0),
        Clip::new("prepare", 100.0, 130.0),
        action("skill_long", 160.0),
        action("skill_release", 200.0),
    ])
    .unwrap()
}

/// SKC-057, ENT-060 (Q-2289, Q-2316): the R-cut tests' session, under `busy_through_action`: the monster in reach
/// (`attack_reach` 1 m) in the `behind` view, the own swings `predicted` at a 0.5 s interval, skill 1 the main skill
/// `skill`, which the server answers with `answers` when it is cast at the monster, and `SkillCancel` answered with
/// cast 8's `SkillInterrupted { cancelled }`. `attack`, `skill_long`, `skill_release` and `prepare` play on the whole
/// body; the HUD
/// prints `hud.combat.cast_failed` as "Casting failed".
fn r_cut_session(
    skill: RowInput<()>,
    answers: Vec<(u32, ServerMessage)>,
) -> (FrontRuntime, FrameLoop, Recording) {
    r_cut_session_from("busy_through_action=true", skill, answers)
}

/// [`r_cut_session`] with `settings` as the skills file in place of `busy_through_action=true`.
fn r_cut_session_from(
    settings: &str,
    skill: RowInput<()>,
    answers: Vec<(u32, ServerMessage)>,
) -> (FrontRuntime, FrameLoop, Recording) {
    r_cut_session_in(settings, "behind", "0.05", skill, answers)
}

/// [`r_cut_session_from`] in the camera view `view`, with frames of `step` seconds.
fn r_cut_session_in(
    settings: &str,
    view: &str,
    step: &str,
    skill: RowInput<()>,
    answers: Vec<(u32, ServerMessage)>,
) -> (FrontRuntime, FrameLoop, Recording) {
    let stats = ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 100,
        mp_max: 100,
        experience: 0,
        hp_source: None,
        attack_interval: Some(0.5),
        attack_reach: Some(1.0),
        attack_centre_limit: None,
        stats: vec![],
    };
    let interrupted = ServerMessage::SkillInterrupted {
        caster: OWN,
        cast: 8,
        reason: SkillInterruptedReason::Cancelled,
    };
    let script = WorldScript::new(OWN)
        .at(0, stats)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.2, 2, 0))
        .on_send(request(1, 1, Some(OTHER)), answers)
        .on_send(ClientMessage::SkillCancel, [(1, interrupted)]);
    // Skills 9 and 10 name the bound actions, which a profile binding must belong to.
    let skills = table(
        "skills",
        vec![
            skill,
            row(9)
                .with("cast_action", "skill_long")
                .with("release_action", "skill_release"),
            row(10).with("cast_action", "prepare"),
        ],
    );
    let source = source(settings)
        .with("tables/skills.cstbl", skills.as_bytes())
        .with(
            cs_profile::MANIFEST_ID,
            "name='cast-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills', 'entities']",
        )
        .with("profile/entities/entities.toml", "own_swing='predicted'")
        .with(
            cs_profile::engine::controls::CONTROLS_FILE,
            format!("[camera]\nstart_view='{view}'"),
        )
        .with(
            "strings/en/hud.toml",
            "\"hud.combat.cast_failed\" = \"Casting failed\"",
        )
        .with(
            "profile/entities/bindings.toml",
            "[[binding]]
kind=['player']
action='attack'
clips=['strike']

[[binding]]
kind=['player']
action='skill_long'
clips=['skill_long']

[[binding]]
kind=['player']
action='skill_release'
clips=['skill_release']

[[binding]]
kind=['player']
action='prepare'
clips=['prepare']",
        );
    movement_session_at_step(script, &source, step, |content| {
        npc_templates(content);
        content.tables.insert("skills".into(), skills);
    })
}

/// Selects the monster with Z, leaving auto-attack off.
fn r_cut_select(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>); 1]) {
    press(front, clock, actor, KeyCode::KeyZ);
    animate_step(front, clock, actor);
    assert_eq!(
        front.world_target(),
        Some(cs_client::front::pick::Selection::Entity(OTHER))
    );
    assert!(!front.world_auto_attack());
}

/// The messages sent from `from` on.
fn sent_since(log: &Recording, from: usize) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .skip(from)
        .map(|entry| entry.message)
        .collect()
}

/// The HUD lines printed so far that read `text`.
fn lines_reading(front: &FrontRuntime, text: &str) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == text)
        .count()
}

/// Asserts that on this frame R's switch has started the own swing: the `attack` overlay with its `strike` clip
/// drawn on the main controller, auto-attack on and the cast lock released.
fn assert_swing_started(
    front: &FrontRuntime,
    actor: &[(u32, Animation<'_>); 1],
    clips: &ClipTable,
    case: &str,
) {
    assert!(front.world_auto_attack(), "{case}: R switched auto-attack on");
    assert!(!locked(front), "{case}: the lock is released on R's frame");
    assert_eq!(
        own_overlay(front).as_deref(),
        Some("attack"),
        "{case}: the swing starts on R's frame"
    );
    assert_eq!(
        actor[0].1.main().clip,
        clips.index_of("strike").unwrap(),
        "{case}: the swing's clip is drawn on R's frame"
    );
}

/// T-SKC-06 (SKC-057, SKC-050, SKC-052, ENT-060; Q-2289, Q-2316): under `busy_through_action`, R switching auto-attack
/// on against the monster in reach 0.25 s into an instant melee skill's 1.3 s action ends the action on that frame:
/// the swing starts on the same frame, the cast lock is released, no `SkillCancel` is sent and a further main trigger
/// is accepted. The same holds when the skill binds a `release_action`, which starts at the fire in the place of the
/// `cast_action` and is then the action that plays, holds the lock and is cut.
#[test]
fn skc_057_r_on_cuts_an_instant_skills_action_and_the_swing_starts_on_that_frame() {
    for release in [false, true] {
        let case = if release { "release action" } else { "cast action" };
        let playing = if release { "skill_release" } else { "skill_long" };
        let landing = ServerMessage::SkillEffect {
            cast: 8,
            skill: 1,
            caster: Some(OWN),
            point: None,
            blocked: false,
            projectile: None,
            entries: vec![SkillHit {
                target: OTHER,
                result: SkillHitResult::Hit,
                hp: -9,
                mp: 0,
                hp_pct: 40,
            }],
        };
        let mut skill = row(1)
            .with("cast_time", 0.0)
            .with("cast_action", "skill_long")
            .with("flags", vec!["melee_strike"]);
        if release {
            skill = skill.with("release_action", "skill_release");
        }
        let (mut front, mut clock, log) =
            r_cut_session(skill, vec![(2, fire(OWN, 8, 1, Some(1), 0.0)), (2, landing)]);
        let rig = fixture_rig();
        let clips = r_cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        r_cut_select(&mut front, &mut clock, &mut actor);
        front.request_cast(1, Some(OTHER));
        for step in 0..5 {
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(
                locked(&front),
                "{case}, step {step}: the action holds the cast lock"
            );
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some(playing),
                "{case}, step {step}"
            );
        }
        let sent = log.messages().len();
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
        assert_swing_started(&front, &actor, &clips, case);
        let sent = sent_since(&log, sent);
        assert!(
            sent.contains(&ClientMessage::AttackStart { target: OTHER }),
            "{case}"
        );
        assert!(
            !sent.contains(&ClientMessage::SkillCancel),
            "{case}: an instant cast's request stands"
        );
        front.request_cast(1, Some(OTHER));
        animate_step(&mut front, &mut clock, &mut actor);
        assert_eq!(casts(&log).len(), 2, "{case}: a further main trigger is accepted");
    }
}

/// T-SKC-06 (SKC-057, SKC-056, SKS-041; Q-2289, Q-2378): under `busy_through_action`, R switching auto-attack on
/// against the monster in reach 0.3 s into a cast with a 1 s cast time, before its fire, fails the cast: on that frame
/// the cast's action ends, the swing starts, the lock is released and `SkillCancel` goes to the server. The cast never
/// fires, and the server's `SkillInterrupted { cancelled }` prints the failure line once.
#[test]
fn skc_057_r_before_the_fire_of_a_cast_with_a_cast_time_cancels_it() {
    let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
    let (mut front, mut clock, log) = r_cut_session(skill, vec![(0, start(OWN, 8, 1, Some(1), 1.0))]);
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_select(&mut front, &mut clock, &mut actor);
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    for step in 0..6 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        assert!(locked(&front), "step {step}: the cast holds the lock");
        assert_eq!(own_overlay(&front).as_deref(), Some("prepare"), "step {step}");
    }
    let sent = log.messages().len();
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert_swing_started(&front, &actor, &clips, "before fire");
    let sent = sent_since(&log, sent);
    assert_eq!(
        sent.iter()
            .filter(|message| **message == ClientMessage::SkillCancel)
            .count(),
        1,
        "{sent:?}"
    );
    for _ in 0..30 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
    }
    assert!(
        !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
        "the cast never fires"
    );
    assert_eq!(lines_reading(&front, "Fire Fixture"), 0);
    assert_eq!(lines_reading(&front, "Casting failed"), 1);
    assert_eq!(casts(&log).len(), 1);
}

/// Selects the monster with Z and switches auto-attack on with R, then steps past the first swing's end.
fn r_cut_attack(front: &mut FrontRuntime, clock: &mut FrameLoop, actor: &mut [(u32, Animation<'_>); 1]) {
    r_cut_select(front, clock, actor);
    press(front, clock, actor, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    // The interval's swing ends before the cast.
    for _ in 0..12 {
        animate_step(front, clock, actor);
    }
}

/// T-SKC-06 (SKC-057, SKC-056, SKS-041; Q-2384, Q-2378): under `busy_through_action`, R switching auto-attack off
/// 0.3 s into a cast with a 1 s cast time, before its fire, fails the cast as switching it on does: on that frame the
/// cast's action ends, the figure is back in its base action, the lock is released and `SkillCancel` goes to the
/// server. The cast never fires, and the server's `SkillInterrupted { cancelled }` prints the failure line once.
#[test]
fn skc_057_q_2384_r_off_before_the_fire_of_a_cast_with_a_cast_time_cancels_it() {
    let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
    let (mut front, mut clock, log) = r_cut_session(skill, vec![(0, start(OWN, 8, 1, Some(1), 1.0))]);
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_attack(&mut front, &mut clock, &mut actor);
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    for step in 0..6 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        assert!(locked(&front), "step {step}: the cast holds the lock");
        assert_eq!(own_overlay(&front).as_deref(), Some("prepare"), "step {step}");
    }
    let sent = log.messages().len();
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    assert!(!locked(&front), "the lock is released on R's frame");
    assert_eq!(own_overlay(&front), None, "the cast's action ends on R's frame");
    assert_eq!(actor[0].1.main().clip, clips.index_of("idle").unwrap());
    let sent = sent_since(&log, sent);
    assert_eq!(
        sent.iter()
            .filter(|message| **message == ClientMessage::SkillCancel)
            .count(),
        1,
        "{sent:?}"
    );
    for _ in 0..30 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
    }
    assert!(
        !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
        "the cast never fires"
    );
    assert_eq!(lines_reading(&front, "Fire Fixture"), 0);
    assert_eq!(lines_reading(&front, "Casting failed"), 1);
    assert_eq!(casts(&log).len(), 1);
}

/// T-SKC-06 (SKC-057; Q-2384): without `busy_through_action`, auto-attack commands leave a cast with a cast time alone
/// before its fire: R switching auto-attack off, or pressed to switch it on against the monster in reach, 0.3 s into
/// a cast with a 1 s cast time sends no `SkillCancel`; the cast keeps its lock and its action and fires at its time,
/// and no failure line is printed.
#[test]
fn skc_057_q_2384_without_busy_through_action_auto_attack_leaves_a_cast_alone() {
    for off in [true, false] {
        let case = if off { "off" } else { "on" };
        let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
        let (mut front, mut clock, log) = r_cut_session_from(
            "",
            skill,
            vec![
                (0, start(OWN, 8, 1, Some(1), 1.0)),
                (30, fire(OWN, 8, 1, Some(1), 0.0)),
            ],
        );
        let rig = fixture_rig();
        let clips = r_cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        if off {
            r_cut_attack(&mut front, &mut clock, &mut actor);
        } else {
            r_cut_select(&mut front, &mut clock, &mut actor);
        }
        front.request_cast(1, Some(OTHER));
        for step in 0..6 {
            animate_step(&mut front, &mut clock, &mut actor);
            assert!(locked(&front), "{case}, step {step}: the cast holds the lock");
        }
        let visuals = front.take_skill_visuals();
        assert!(
            !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
            "{case}: not fired yet"
        );
        let sent = log.messages().len();
        press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
        if off {
            assert!(!front.world_auto_attack(), "{case}");
        }
        assert!(locked(&front), "{case}: the cast keeps its lock");
        assert_eq!(own_overlay(&front).as_deref(), Some("prepare"), "{case}");
        let mut fired = false;
        for _ in 0..30 {
            animate_step(&mut front, &mut clock, &mut actor);
            fired |= front
                .take_skill_visuals()
                .iter()
                .any(|visual| matches!(visual, CastVisual::Fire(_)));
        }
        assert!(fired, "{case}: the cast fires");
        assert!(
            !sent_since(&log, sent).contains(&ClientMessage::SkillCancel),
            "{case}: no SkillCancel"
        );
        assert_eq!(lines_reading(&front, "Casting failed"), 0, "{case}");
        assert_eq!(casts(&log).len(), 1, "{case}");
    }
}

/// What a Q-2391 test does 0.03 s before the predicted fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveCause {
    Forward,
    Back,
    GroundClick,
}

/// Frames of 0.01 s for the Q-2391 tests.
const STEP_10MS: &str = "0.01";

/// Q-2391: auto-attack on against the monster in reach in an [`r_cut_session_in`] over `settings` and `view` with
/// 0.01 s frames, then skill 1 (a 1 s cast time, the `prepare` action) cast at it. The server starts the cast at once
/// and, as the step's `moved`, interrupts it 30 ticks (1 s) after the request; `SkillCancel` is answered with
/// `cancelled` (the session's), so a cancel and the step both answer. `cause` acts on the frame 0.03 s before the
/// predicted fire, at 1 s. Returns the messages sent from that frame on, with the cast's visuals and the session.
fn q2391_move_before_fire(
    settings: &str,
    view: &str,
    cause: MoveCause,
    check: impl FnOnce(&FrontRuntime, &[ClientMessage]),
) -> (FrontRuntime, Recording, Vec<CastVisual>) {
    let moved = ServerMessage::SkillInterrupted {
        caster: OWN,
        cast: 8,
        reason: SkillInterruptedReason::Moved,
    };
    let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
    let (mut front, mut clock, log) = r_cut_session_in(
        settings,
        view,
        STEP_10MS,
        skill,
        vec![(0, start(OWN, 8, 1, Some(1), 1.0)), (30, moved)],
    );
    let step = f64::from(STEP_10MS.parse::<f32>().unwrap());
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_attack(&mut front, &mut clock, &mut actor);
    for _ in 0..50 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(front.world_auto_attack());
    let keyed = front.front_time().now;
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    while front.front_time().now + step - keyed < 0.97 - 1e-6 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        assert!(locked(&front), "the cast holds the lock");
    }
    let sent = log.messages().len();
    match cause {
        MoveCause::Forward => key(&mut front, KeyCode::KeyW, true),
        MoveCause::Back => key(&mut front, KeyCode::KeyS, true),
        MoveCause::GroundClick => {
            front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
            steer_button(&mut front, ButtonState::Pressed);
        }
    }
    animate_step(&mut front, &mut clock, &mut actor);
    visuals.extend(front.take_skill_visuals());
    let at = front.front_time().now - keyed;
    assert!(
        (at - 0.97).abs() < 1e-3,
        "{cause:?}: acted {at} s after the key's frame"
    );
    check(&front, &sent_since(&log, sent));
    match cause {
        MoveCause::Forward => key(&mut front, KeyCode::KeyW, false),
        MoveCause::Back => key(&mut front, KeyCode::KeyS, false),
        MoveCause::GroundClick => steer_button(&mut front, ButtonState::Released),
    }
    for _ in 0..40 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
    }
    (front, log, visuals)
}

/// Whether `message` is a step that moves (not a stop).
fn moving_step(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::MoveInput {
            mode: MoveMode::Walk | MoveMode::Run | MoveMode::Back,
            ..
        }
    )
}

/// T-SKC-06 (SKC-057, SKC-056, SKC-052, SKS-035, SKS-041; Q-2391, Q-2384, Q-2378): under `busy_through_action`, in a
/// click-to-move view with auto-attack on, W, S or a ground click 0.03 s before the predicted fire of a cast with a
/// 1 s cast time switches auto-attack off and so fails the cast on that frame: the step and then one `SkillCancel` go
/// out, the cast's action ends and the lock is released. Here, next to the monster, only S moves: W runs into its body
/// (INP-093) and the click moves nothing either, so for those only the `SkillCancel` goes out. The cast never fires,
/// and with both `moved` and the cancel's `cancelled` answered the failure line prints once.
#[test]
fn skc_057_q_2391_a_movement_key_or_click_in_click_to_move_cancels_the_cast_before_its_fire() {
    for cause in [MoveCause::Forward, MoveCause::Back, MoveCause::GroundClick] {
        let (front, log, visuals) =
            q2391_move_before_fire("busy_through_action=true", "orbit", cause, |front, sent| {
                assert!(!front.world_auto_attack(), "{cause:?}: auto-attack went off");
                assert!(!locked(front), "{cause:?}: the lock is released on that frame");
                assert_eq!(own_overlay(front), None, "{cause:?}: the cast's action ends");
                let step = sent.iter().position(moving_step);
                let cancels: Vec<_> = sent
                    .iter()
                    .enumerate()
                    .filter(|(_, message)| **message == ClientMessage::SkillCancel)
                    .map(|(index, _)| index)
                    .collect();
                assert_eq!(cancels.len(), 1, "{cause:?}: one SkillCancel: {sent:?}");
                if cause == MoveCause::Back {
                    assert!(step.is_some(), "{cause:?}: the step went out: {sent:?}");
                    assert!(
                        step < cancels.first().copied(),
                        "{cause:?}: the step first: {sent:?}"
                    );
                }
            });
        assert!(
            !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
            "{cause:?}: the cast never fires"
        );
        assert_eq!(lines_reading(&front, "Fire Fixture"), 0, "{cause:?}");
        assert_eq!(
            lines_reading(&front, "Casting failed"),
            1,
            "{cause:?}: the line prints once"
        );
        assert_eq!(casts(&log).len(), 1, "{cause:?}");
    }
}

/// T-SKC-06 (SKC-057, SKC-056, SKS-035; Q-2399, Q-2391, Q-2384): S 0.03 s before the predicted fire, a step that
/// moves. Under `busy_through_action`, in the `behind` view, where it leaves auto-attack on, it fails the cast with its
/// step and then one `SkillCancel` (Q-2399); in a click-to-move view without `busy_through_action` the step alone fails
/// it and no `SkillCancel` goes out. The presentation stops on that frame, the cast never fires and the failure line
/// prints once.
#[test]
fn skc_057_q_2399_a_moving_step_before_the_fire_also_cancels_under_busy_only() {
    for (settings, view) in [("busy_through_action=true", "behind"), ("", "orbit")] {
        let busy = !settings.is_empty();
        let case = format!("{view}, {settings:?}");
        let (front, log, visuals) = q2391_move_before_fire(settings, view, MoveCause::Back, |front, sent| {
            assert!(!locked(front), "{case}: the step stops the cast on its frame");
            assert_eq!(front.world_auto_attack(), busy, "{case}");
            let step = sent.iter().position(moving_step);
            let cancel = sent
                .iter()
                .position(|message| *message == ClientMessage::SkillCancel);
            assert!(step.is_some(), "{case}: the step went out: {sent:?}");
            assert_eq!(cancel.is_some(), busy, "{case}: {sent:?}");
            assert!(
                cancel.is_none_or(|cancel| step < Some(cancel)),
                "{case}: the step first: {sent:?}"
            );
        });
        assert!(
            !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
            "{case}: the cast never fires"
        );
        let cancels = sent_since(&log, 0)
            .into_iter()
            .filter(|message| *message == ClientMessage::SkillCancel)
            .count();
        assert_eq!(cancels, usize::from(busy), "{case}");
        assert_eq!(lines_reading(&front, "Casting failed"), 1, "{case}");
    }
}

/// Q-2399: [`r_cut_session_in`] under `busy_through_action` in `view` with 0.01 s frames: the monster 0.2 m ahead
/// selected, auto-attack on when `attack`, then skill 1 (a 1 s cast time, the `prepare` action) cast at it, which the
/// server starts at once and does not interrupt; `SkillCancel` is answered with `cancelled`. `cause` acts on the frame
/// 0.5 s into the cast, toward the monster, whose body blocks a step that way (INP-093); `check` sees the messages
/// sent on that frame. Returns the cast's visuals up to 0.8 s past its predicted fire, with the session.
fn q2399_blocked_before_fire(
    view: &str,
    attack: bool,
    cause: MoveCause,
    check: impl FnOnce(&FrontRuntime, &[ClientMessage]),
) -> (FrontRuntime, Recording, Vec<CastVisual>) {
    let settings = "busy_through_action=true";
    let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
    let answers = vec![(0, start(OWN, 8, 1, Some(1), 1.0))];
    let (mut front, mut clock, log) = r_cut_session_in(settings, view, STEP_10MS, skill, answers);
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    if attack {
        r_cut_attack(&mut front, &mut clock, &mut actor);
    } else {
        r_cut_select(&mut front, &mut clock, &mut actor);
    }
    for _ in 0..50 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(front.world_auto_attack(), attack);
    let keyed = front.front_time().now;
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    while front.front_time().now - keyed < 0.5 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        assert!(locked(&front), "the cast holds the lock");
    }
    let sent = log.messages().len();
    match cause {
        MoveCause::Forward => key(&mut front, KeyCode::KeyW, true),
        MoveCause::Back => key(&mut front, KeyCode::KeyS, true),
        MoveCause::GroundClick => {
            front.queue_input(InputEvent::CursorMoved(STEER_CURSOR));
            steer_button(&mut front, ButtonState::Pressed);
        }
    }
    animate_step(&mut front, &mut clock, &mut actor);
    visuals.extend(front.take_skill_visuals());
    check(&front, &sent_since(&log, sent));
    match cause {
        MoveCause::Forward => key(&mut front, KeyCode::KeyW, false),
        MoveCause::Back => key(&mut front, KeyCode::KeyS, false),
        MoveCause::GroundClick => steer_button(&mut front, ButtonState::Released),
    }
    for _ in 0..130 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
    }
    (front, log, visuals)
}

/// T-SKC-06 (SKC-057, SKC-056, INP-093, SKS-041; Q-2399): under `busy_through_action`, W 0.5 s into a cast with a 1 s
/// cast time runs into the monster's body just ahead, a blocked step that sends no `MoveInput`, and still fails the
/// cast on that frame: one `SkillCancel` goes out, the cast's action ends and the lock is released, in the `behind`
/// view and in a click-to-move view, with auto-attack on and off. The cast never fires and the cancel's `cancelled`
/// prints the failure line once.
#[test]
fn skc_057_q_2399_a_blocked_w_before_the_fire_cancels_the_cast_in_every_view() {
    for view in ["behind", "orbit"] {
        for attack in [true, false] {
            let case = format!("{view}, auto-attack {attack}");
            let (front, log, visuals) =
                q2399_blocked_before_fire(view, attack, MoveCause::Forward, |front, sent| {
                    let cancels = sent
                        .iter()
                        .filter(|message| **message == ClientMessage::SkillCancel)
                        .count();
                    assert_eq!(cancels, 1, "{case}: one SkillCancel: {sent:?}");
                    assert!(
                        !sent.iter().any(moving_step),
                        "{case}: the step is blocked: {sent:?}"
                    );
                    assert!(!locked(front), "{case}: the lock is released on that frame");
                    assert_eq!(own_overlay(front), None, "{case}: the cast's action ends");
                });
            assert!(
                !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
                "{case}: the cast never fires"
            );
            assert_eq!(lines_reading(&front, "Casting failed"), 1, "{case}");
            assert_eq!(casts(&log).len(), 1, "{case}");
        }
    }
}

/// T-SKC-06 (SKC-057, SKC-056; Q-2399, Q-2391): under `busy_through_action`, in a click-to-move view, a ground click
/// 0.5 s into a cast with a 1 s cast time fails the cast on that frame whether or not auto-attack is on: one
/// `SkillCancel` goes out, also with auto-attack going off on the same press, the lock is released, the cast never
/// fires and the failure line prints once.
#[test]
fn skc_057_q_2399_a_ground_click_before_the_fire_cancels_the_cast() {
    for attack in [true, false] {
        let case = format!("auto-attack {attack}");
        let (front, log, visuals) =
            q2399_blocked_before_fire("orbit", attack, MoveCause::GroundClick, |front, sent| {
                let cancels = sent
                    .iter()
                    .filter(|message| **message == ClientMessage::SkillCancel)
                    .count();
                assert_eq!(cancels, 1, "{case}: one SkillCancel: {sent:?}");
                assert!(!front.world_auto_attack(), "{case}");
                assert!(!locked(front), "{case}: the lock is released on that frame");
            });
        assert!(
            !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
            "{case}: the cast never fires"
        );
        assert_eq!(lines_reading(&front, "Casting failed"), 1, "{case}");
        assert_eq!(casts(&log).len(), 1, "{case}");
    }
}

/// INP-085, SKC-057 (Q-2399, Q-2337): no run-up starts before the fire of a cast with a cast time, so none fails it:
/// with auto-attack on against the monster 6 m away the approach asks for a run-up on every frame, but the cast's
/// request holds the cast lock (`locks.casting`), so the player stands from the request to the fire, no `SkillCancel`
/// goes out and the cast fires.
#[test]
fn skc_057_q_2399_no_run_up_starts_before_the_fire_and_the_cast_fires() {
    let (mut front, mut clock, log) = q2337_session(false, 6.0, |script| script);
    let rig = fixture_rig();
    let clips = q2337_clips();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    q2337_run_up(&mut front, &mut clock, &mut actor);
    let sent = log.messages().len();
    front.request_cast(2, None);
    let mut steps = 0;
    loop {
        animate_step(&mut front, &mut clock, &mut actor);
        steps += 1;
        let fired = front
            .take_skill_visuals()
            .iter()
            .any(|visual| matches!(visual, CastVisual::Fire(_)));
        if fired {
            break;
        }
        assert!(front.world_auto_attack(), "step {steps}");
        assert_eq!(
            own_mode(&front),
            cs_world::movement::Mode::Stopped,
            "step {steps}: no run-up before the fire"
        );
        assert!(steps <= 20, "the cast never fired");
    }
    assert!(
        !sent_since(&log, sent).contains(&ClientMessage::SkillCancel),
        "nothing cancels the cast"
    );
}

/// T-SKC-06 (SKC-057, INP-093; Q-2399, Q-2330): from the fire on a blocked step is what it was: W 0.3 s after the fire
/// of a cast with a 0.5 s cast time and the unstretched 1 s `prepare` action runs into the monster's body just ahead
/// and ends the action on that frame (Q-2330), and nothing is cancelled: no `SkillCancel`, no failure line.
#[test]
fn skc_057_q_2399_a_blocked_w_after_the_fire_ends_the_action_only() {
    let skill = row(1)
        .with("cast_time", 0.5)
        .with("cast_action", "prepare")
        .with("stretch", false);
    let answers = vec![
        (0, start(OWN, 8, 1, Some(1), 0.5)),
        (15, fire(OWN, 8, 1, Some(1), 0.0)),
    ];
    let (mut front, mut clock, log) = r_cut_session(skill, answers);
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_select(&mut front, &mut clock, &mut actor);
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    let started = front.front_time().now;
    let mut fired = false;
    while front.front_time().now < started + 0.8 - 1e-6 {
        animate_step(&mut front, &mut clock, &mut actor);
        fired |= front
            .take_skill_visuals()
            .iter()
            .any(|visual| matches!(visual, CastVisual::Fire(_)));
        assert_eq!(own_overlay(&front).as_deref(), Some("prepare"));
    }
    assert!(fired, "the cast fired");
    let sent = log.messages().len();
    key(&mut front, KeyCode::KeyW, true);
    animate_step(&mut front, &mut clock, &mut actor);
    let sent = sent_since(&log, sent);
    assert!(!sent.iter().any(moving_step), "the step is blocked: {sent:?}");
    assert_ne!(
        own_overlay(&front).as_deref(),
        Some("prepare"),
        "the blocked step ends the action"
    );
    assert!(
        !sent.contains(&ClientMessage::SkillCancel),
        "the fire stands: {sent:?}"
    );
    key(&mut front, KeyCode::KeyW, false);
    for _ in 0..10 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert_eq!(lines_reading(&front, "Casting failed"), 0);
}

/// T-SKC-06 (SKC-057, SKC-056, HUD-050, SKS-041; Q-2319, Q-2384): under `busy_through_action` the own cast's action
/// plays from the cast's start, so the target despawning 0.3 s into a cast with a 1 s cast time, before its fire, is
/// noticed only when that action has ended: auto-attack stays on and neither `SkillCancel` nor `AttackStop` is
/// sent. The server's own `SkillInterrupted { target_lost }` 0.2 s later ends the cast and its action, and
/// auto-attack goes off on that frame or the next. The cast never fires and no failure line of a cancel prints.
#[test]
fn skc_057_q_2319_a_target_despawned_before_the_fire_waits_for_the_cast_action_and_sends_no_cancel() {
    let despawn = ServerMessage::EntityDespawn {
        id: OTHER,
        reason: cs_client::session::messages::DespawnReason::OutOfRange,
    };
    let lost = ServerMessage::SkillInterrupted {
        caster: OWN,
        cast: 8,
        reason: SkillInterruptedReason::TargetLost,
    };
    let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
    let answers = vec![(0, start(OWN, 8, 1, Some(1), 1.0)), (9, despawn), (15, lost)];
    let (mut front, mut clock, log) = r_cut_session(skill, answers);
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_attack(&mut front, &mut clock, &mut actor);
    let sent = log.messages().len();
    front.request_cast(1, Some(OTHER));
    let mut visuals = Vec::new();
    let mut frames = 0;
    while front.world_target().is_some() {
        assert!(front.world_auto_attack());
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        frames += 1;
        assert!(frames < 12, "the despawn never arrived");
    }
    let mut playing = 0;
    while own_overlay(&front).as_deref() == Some("prepare") {
        assert!(
            front.world_auto_attack(),
            "auto-attack stays on while the cast's action plays"
        );
        assert!(locked(&front), "the cast keeps its lock");
        assert!(
            !sent_since(&log, sent).contains(&ClientMessage::SkillCancel),
            "nothing cancels the cast"
        );
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        playing += 1;
        assert!(playing < 8, "the server's interrupt never ended the cast");
    }
    assert!(playing > 1, "the cast's action played on after the despawn");
    let mut after = 0;
    while front.world_auto_attack() {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
        after += 1;
        assert!(after < 2, "auto-attack goes off when the action has ended");
    }
    for _ in 0..30 {
        animate_step(&mut front, &mut clock, &mut actor);
        visuals.extend(front.take_skill_visuals());
    }
    let sent = sent_since(&log, sent);
    assert!(
        !sent.contains(&ClientMessage::SkillCancel),
        "no SkillCancel: {sent:?}"
    );
    assert!(
        !sent.contains(&ClientMessage::AttackStop),
        "a lost target sends no AttackStop (HUD-050): {sent:?}"
    );
    assert!(
        !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
        "the cast never fires"
    );
    assert_eq!(lines_reading(&front, "Casting failed"), 0);
    assert_eq!(casts(&log).len(), 1);
}

/// T-SKC-06 (SKC-057, SKC-056, SKS-041; Q-2319, Q-2384, Q-2391): unlike a lost target, a stun or the own death 0.3 s
/// into a cast with a 1 s cast time, before its fire, switches auto-attack off at once and fails the cast on that
/// frame: its action ends and the lock is released, and it never fires. The stun leaves the cast to the client's
/// `SkillCancel`, sent once, whose `cancelled` prints the failure line once; the own death ends the own cast on the
/// client itself, so there is nothing left to cancel.
#[test]
fn skc_057_q_2319_a_stun_or_the_own_death_before_the_fire_fails_the_cast_at_once() {
    use cs_client::session::messages::state_bits::STUNNED;

    for cause in [OffCause::Stun, OffCause::OwnDeath] {
        let message = match cause {
            OffCause::OwnDeath => ServerMessage::Death {
                id: OWN,
                killer: None,
            },
            _ => ServerMessage::EntityState {
                id: OWN,
                state: STUNNED,
                hp_pct: 100,
            },
        };
        let skill = row(1).with("cast_time", 1.0).with("cast_action", "prepare");
        let answers = vec![(0, start(OWN, 8, 1, Some(1), 1.0)), (9, message)];
        let (mut front, mut clock, log) = r_cut_session(skill, answers);
        let rig = fixture_rig();
        let clips = r_cut_clips();
        let layers = upper_layers();
        step_player(&mut front, &mut clock);
        let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
        r_cut_attack(&mut front, &mut clock, &mut actor);
        let sent = log.messages().len();
        let requested = front.front_time().now;
        front.request_cast(1, Some(OTHER));
        let mut visuals = Vec::new();
        let mut playing = 0;
        loop {
            animate_step(&mut front, &mut clock, &mut actor);
            visuals.extend(front.take_skill_visuals());
            if !front.world_auto_attack() {
                break;
            }
            let elapsed = front.front_time().now - requested;
            assert!(elapsed < 0.45, "{cause:?}: auto-attack never went off");
            playing += usize::from(own_overlay(&front).as_deref() == Some("prepare"));
        }
        assert!(playing > 2, "{cause:?}: the cast's action played until then");
        assert!(!locked(&front), "{cause:?}: the lock is released on that frame");
        assert_ne!(
            own_overlay(&front).as_deref(),
            Some("prepare"),
            "{cause:?}: the cast's action ends on that frame"
        );
        for _ in 0..30 {
            animate_step(&mut front, &mut clock, &mut actor);
            visuals.extend(front.take_skill_visuals());
        }
        assert!(
            !visuals.iter().any(|visual| matches!(visual, CastVisual::Fire(_))),
            "{cause:?}: the cast never fires"
        );
        let cancels = sent_since(&log, sent)
            .into_iter()
            .filter(|message| *message == ClientMessage::SkillCancel)
            .count();
        let stun = usize::from(cause == OffCause::Stun);
        assert_eq!(cancels, stun, "{cause:?}");
        assert_eq!(lines_reading(&front, "Casting failed"), stun, "{cause:?}");
    }
}

/// T-SKC-06 (SKC-057, SKC-050; Q-2289): under `busy_through_action`, a cast with a 0.5 s cast time and the unstretched
/// 1 s `prepare` action stays busy after its fire while the action plays on; R switching auto-attack on against the
/// monster in reach 0.3 s after the fire ends the action on that frame: the swing starts on the same frame and the
/// lock is released. The fire stands: nothing is cancelled.
#[test]
fn skc_057_r_after_the_fire_of_a_cast_with_a_cast_time_cuts_its_action() {
    let skill = row(1)
        .with("cast_time", 0.5)
        .with("cast_action", "prepare")
        .with("stretch", false);
    let (mut front, mut clock, log) = r_cut_session(
        skill,
        vec![
            (0, start(OWN, 8, 1, Some(1), 0.5)),
            (15, fire(OWN, 8, 1, Some(1), 0.0)),
        ],
    );
    let rig = fixture_rig();
    let clips = r_cut_clips();
    let layers = upper_layers();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    r_cut_select(&mut front, &mut clock, &mut actor);
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    let started = front.front_time().now;
    let mut fired = None;
    while front.front_time().now < started + 0.75 - 1e-6 {
        animate_step(&mut front, &mut clock, &mut actor);
        if fired.is_none()
            && front
                .take_skill_visuals()
                .iter()
                .any(|visual| matches!(visual, CastVisual::Fire(_)))
        {
            fired = Some(front.front_time().now - started);
        }
        assert!(locked(&front), "the cast and then its action hold the lock");
        assert_eq!(own_overlay(&front).as_deref(), Some("prepare"));
    }
    let fired = fired.expect("the cast fired");
    assert!((fired - 0.5).abs() < 0.03, "fired {fired} s after the trigger");
    let sent = log.messages().len();
    press(&mut front, &mut clock, &mut actor, KeyCode::KeyR);
    assert_swing_started(&front, &actor, &clips, "after fire");
    let sent = sent_since(&log, sent);
    assert!(sent.contains(&ClientMessage::AttackStart { target: OTHER }));
    assert!(!sent.contains(&ClientMessage::SkillCancel), "the fire stands");
    assert_eq!(lines_reading(&front, "Casting failed"), 0);
}

/// SKC-051, ANI-002, ANI-004, ANI-005 (Q-2390): a cast with a 1 s cast time whose 1.5 s `prepare` clip (45 frames at
/// 30 fps) has a 0.3 s opening blend: the stretch multiplies the clip's rate by span ÷ cast time = 1.5, and the blend
/// keeps its own time, during which the frame stands still (a stretched speed factor would end it at 0.2 s). So the
/// last frame comes at the blend's 0.3 s + the cast time: the action plays on every frame before 1.3 s after the
/// trigger, ends within two frames after it (the frame that ends the blend does not advance the clip, ANI-004), and
/// the figure is back in its base action on the next. Frames of 0.03 s.
#[test]
fn skc_051_a_stretched_cast_action_ends_at_the_end_of_the_cast_time() {
    let script = world().on_send(request(1, 1, Some(OTHER)), [(0, start(OWN, 8, 1, Some(1), 1.0))]);
    let (mut front, mut clock, _) = movement_session_at_step(script, &source(""), "0.03", |content| {
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![row(1).with("cast_time", 1.0).with("cast_action", "prepare")],
            ),
        );
    });
    let mut prepare = Clip::new("prepare", 100.0, 145.0);
    prepare.blend_time = 0.3;
    let clips = ClipTable::new(vec![Clip::new("idle", 0.0, 1.0), prepare]).unwrap();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    // The first clip after the model became ready starts without a blend (ENT-059): the frames before the trigger
    // take it.
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    let index = clips.index_of("prepare").unwrap();
    let clip = clips.get(index).unwrap();
    let cast_time = 1.0;
    let step = 0.03;
    let blend = f64::from(clip.blend_time);
    let scale = f64::from((clip.end - clip.start) / clip.rate) / cast_time;
    assert!((scale - 1.5).abs() < 1e-6);
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    let started = front.front_time().now;
    let mut previous = f64::from(actor[0].1.main().frame);
    let mut moved = 0;
    loop {
        animate_step(&mut front, &mut clock, &mut actor);
        let elapsed = front.front_time().now - started;
        if elapsed < blend + cast_time {
            assert_eq!(
                own_overlay(&front).as_deref(),
                Some("prepare"),
                "{elapsed:.2} s in"
            );
            assert_eq!(actor[0].1.main().clip, index, "{elapsed:.2} s in");
            let frame = f64::from(actor[0].1.main().frame);
            if elapsed <= blend {
                assert_eq!(
                    frame,
                    f64::from(clip.start),
                    "{elapsed:.2} s in: the frame stands still in the blend"
                );
            } else if frame > f64::from(clip.start) {
                // ANI-004: rate × the stretch's scale × the frame's time.
                let expected = scale * f64::from(clip.rate) * step;
                assert!(
                    (frame - previous - expected).abs() < 0.01,
                    "{elapsed:.2} s in: frame {frame} after {previous}, {expected} a frame at SKC-051's rate"
                );
                moved += 1;
            }
            previous = frame;
        } else if own_overlay(&front).is_some() {
            assert!(
                elapsed < blend + cast_time + 2.0 * step,
                "{elapsed:.2} s in: the action outlasts the blend and the cast time"
            );
        } else {
            assert!(moved > 30, "the clip moved on {moved} frames");
            // ENT-051: the base action starts on the next update.
            animate_step(&mut front, &mut clock, &mut actor);
            assert_eq!(
                actor[0].1.main().clip,
                clips.index_of("idle").unwrap(),
                "back in the base action"
            );
            break;
        }
    }
}

/// SKC-057, SKC-051 (Q-2442): a cast with a cast time locks the selection from its start to the end of its stretched
/// `cast_action`, `blend_time` + the cast time after the start, and no longer. Skill 1 takes 1 s; its `prepare` clip
/// opens with a 0.3 s blend, so the action ends 1.3 s in. It fires at 1 s, where its 3 s `release` clip replaces the
/// action and plays on to 4 s: Z (select the nearest enemy) is refused a few frames before 1.3 s and selects a few
/// frames after it, the release still playing. Frames of 0.03 s.
#[test]
fn skc_057_q_2442_a_cast_locks_the_selection_to_the_end_of_its_stretched_action_only() {
    let script = world().on_send(
        request(1, 1, Some(OTHER)),
        [
            (0, start(OWN, 8, 1, Some(1), 1.0)),
            (34, fire(OWN, 8, 1, Some(1), 0.0)),
        ],
    );
    let source = source("busy_through_action=true");
    let (mut front, mut clock, _) = movement_session_at_step(script, &source, "0.03", |content| {
        npc_templates(content);
        content.tables.insert(
            "skills".into(),
            table(
                "skills",
                vec![
                    row(1)
                        .with("cast_time", 1.0)
                        .with("cast_action", "prepare")
                        .with("release_action", "release"),
                ],
            ),
        );
    });
    let mut prepare = Clip::new("prepare", 100.0, 145.0);
    prepare.blend_time = 0.3;
    let release = Clip::new("release", 200.0, 290.0);
    let clips = ClipTable::new(vec![Clip::new("idle", 0.0, 1.0), prepare, release]).unwrap();
    let (skeleton, timeline) = fixture_rig();
    let layers = Layers::default();
    step_player(&mut front, &mut clock);
    attach(&mut front, OWN, &clips);
    let mut actor = [(
        OWN,
        Animation::new(&skeleton, &timeline, &clips, 0, &layers, SpeedLimits::default()).unwrap(),
    )];
    for _ in 0..4 {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    front.request_cast(1, Some(OTHER));
    animate_step(&mut front, &mut clock, &mut actor);
    let started = front.front_time().now;
    let (end, step) = (0.3 + 1.0, 0.03);
    while front.front_time().now - started < end - 3.0 * step {
        animate_step(&mut front, &mut clock, &mut actor);
        assert!(locked(&front), "{:.2} s in", front.front_time().now - started);
    }
    key(&mut front, KeyCode::KeyZ, true);
    animate_step(&mut front, &mut clock, &mut actor);
    key(&mut front, KeyCode::KeyZ, false);
    assert!(
        front.world_target().is_none(),
        "selected {:.2} s in",
        front.front_time().now - started
    );
    while front.front_time().now - started < end + step {
        animate_step(&mut front, &mut clock, &mut actor);
    }
    assert!(
        !locked(&front),
        "still locked {:.2} s in",
        front.front_time().now - started
    );
    assert_eq!(
        own_overlay(&front).as_deref(),
        Some("release"),
        "the release plays on"
    );
    key(&mut front, KeyCode::KeyZ, true);
    animate_step(&mut front, &mut clock, &mut actor);
    key(&mut front, KeyCode::KeyZ, false);
    assert!(
        front.world_target().is_some(),
        "refused {:.2} s in",
        front.front_time().now - started
    );
}

/// The skills of the SKC-044 and INP-066 aiming tests: 2 aimed at the ground (range 40, radius 3, `target_effect` 5), 3 a
/// background self cast, 4 cooling down in [`aim_script`], 5 needing a target.
fn aim_skills(content: &mut FrontContent) {
    content.tables.insert(
        "skills".into(),
        table(
            "skills",
            vec![
                RowInput::new(())
                    .with("id", 2u32)
                    .with("name", "skills.fixture")
                    .with("range", 40.0)
                    .with("aim", "ground")
                    .with("aim_radius", 3.0)
                    .with("target_effect", 5u32),
                row(3).with("aim", "self").with("cast_slot", "background"),
                row(4),
                row(5),
            ],
        ),
    );
}

/// [`world`] with skill 4 cooling down.
fn aim_script() -> WorldScript {
    world().at(
        0,
        ServerMessage::Cooldowns {
            full: true,
            entries: vec![CooldownEntry {
                key: CooldownKey::Skill,
                id: 4,
                remaining: 50.0,
                total: 50.0,
            }],
        },
    )
}

/// The aim after a press of `skill`'s key and a frame.
fn aim_after(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    skill: u32,
) -> Option<cs_client::world::pick::GroundAim> {
    front.request_cast(skill, None);
    target_step(front, clock, picks);
    front.ground_aim()
}

// SKC-044 (Q-2395): with an `aim.marker_effects` row for the player's nation the marker is the first such row's effect,
// at its own size, and the skill's own `target_effect` is not shown before the fire; without one it is the skill's
// effect scaled to the radius.
#[test]
fn skc_044_q2395_the_nations_ring_marks_the_aim_at_its_own_size() {
    let rings = "[aim]\nmarker_effects=[{nation=2,effect=62},{nation=1,effect=61},{nation=1,effect=63}]";
    for (nation, settings, effect, scale) in [
        (1, rings, 61, None),
        (2, rings, 62, None),
        (1, "[aim]\nmarker_effects=[{nation=2,effect=62}]", 5, Some(2.0)),
        (2, "", 5, Some(2.0)),
    ] {
        let characters = CHARACTERS.replace("nation = 1", &format!("nation = {nation}"));
        let port = StubConfig::parse(fixture::stub(&characters, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(world());
        let source = source(&format!("predict=false\n{settings}"));
        let (mut front, mut clock, log) = movement_session_with_port(port, &source, "0.05", aim_skills);
        assert_eq!(
            front.world_entities().unwrap().own_entity().unwrap().nation,
            nation
        );
        let mut picks = PickFixture::default();
        let aim = aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        assert_eq!(
            (aim.effect, aim.marker_scale(1.0)),
            (effect, scale),
            "nation {nation}, {settings:?}"
        );
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
        assert!(front.ground_aim().unwrap().fixed_at.is_some());
        assert!(matches!(
            casts(&log).as_slice(),
            [ClientMessage::SkillCast {
                skill: 2,
                point: Some(_),
                ..
            }]
        ));
    }
}

// SKC-044 (Q-2396): a skill key while ground aiming. `cancel` (the default): any key ends the aiming and does nothing
// else, so a second press of the same key undoes the first and another skill's key is swallowed. `restart`: the same
// key aims anew, another skill's key ends the aiming and is used (its targeting failing does not bring the aiming
// back), and a key refused before its targeting (cooldown) prints its message while the aiming goes on as it was.
#[test]
fn skc_044_q2396_a_skill_key_while_aiming_cancels_or_restarts() {
    for restart in [false, true] {
        let settings = if restart {
            "predict=false\n[aim]\nretrigger='restart'"
        } else {
            "predict=false"
        };
        let (mut front, mut clock, log) = movement_session_from(aim_script(), &source(settings), aim_skills);
        let mut picks = PickFixture::default();
        step_player(&mut front, &mut clock);
        let first = aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        let again = aim_after(&mut front, &mut clock, &mut picks, 2);
        if restart {
            let again = again.expect("the same key aims anew");
            assert_ne!(again.serial, first.serial);
            assert!(again.fixed_at.is_none());
        } else {
            assert!(again.is_none(), "the second press undoes the first");
            aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        }
        assert!(aim_after(&mut front, &mut clock, &mut picks, 3).is_none());
        let used = if restart {
            vec![request(1, 3, None)]
        } else {
            vec![]
        };
        assert_eq!(casts(&log), used, "another skill's key");

        let aim = aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        let refused = aim_after(&mut front, &mut clock, &mut picks, 4);
        assert_eq!(posted(&front) == Some("Cooldown Fixture"), restart);
        assert_eq!(
            refused.map(|aim| aim.serial),
            restart.then_some(aim.serial),
            "a refused key while aiming"
        );
        assert_eq!(casts(&log), used);

        if !restart {
            aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        }
        assert!(aim_after(&mut front, &mut clock, &mut picks, 5).is_none());
        assert_eq!(posted(&front) == Some("Target Fixture"), restart);
        target_step(&mut front, &mut clock, &mut picks);
        assert!(
            front.ground_aim().is_none(),
            "a failed targeting does not bring the aiming back"
        );

        aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
        assert!(matches!(
            casts(&log).last(),
            Some(ClientMessage::SkillCast {
                skill: 2,
                point: Some(_),
                ..
            })
        ));
    }
}

fn runs(log: &Recording) -> usize {
    log.messages()
        .into_iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Run,
                    ..
                }
            )
        })
        .count()
}

// INP-066 (Q-2395, Q-2397): the press that fixes a ground aim, in the click-to-move view. With `aim.ordinary_press` it
// also acts on the selection as a left press does, without the movement or an attack: open ground clears the target
// and stops auto-attack, a monster under the cursor becomes the target, and under a held `move_forward` key it is
// ignored while aiming goes on. By default it only fixes the point. A fixing press held 0.3 s past the aim's end
// never steers.
#[test]
fn inp_066_q2397_the_fixing_press_acts_on_the_selection_without_moving() {
    for ordinary in [false, true] {
        for case in ["ground", "monster", "forward", "hold"] {
            let settings = format!("predict=false\nrequest_timeout=0.5\n[aim]\nordinary_press={ordinary}");
            // The monster stands beside the player, in reach; the hold case runs without it, so that nothing blocks
            // its steering check.
            let mut script = WorldScript::new(OWN);
            if case != "hold" {
                script = script.at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.3, 2, 0));
            }
            let (mut front, mut clock, log) = movement_session_from(script, &source(&settings), |content| {
                aim_skills(content);
                npc_templates(content);
            });
            assert_eq!(front.world_controls().unwrap().camera.view().name(), "orbit");
            let mut picks = PickFixture::default();
            target_step(&mut front, &mut clock, &mut picks);
            let at = format!("ordinary_press = {ordinary}, {case}");
            match case {
                "ground" => {
                    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
                    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
                    assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)));
                    assert!(front.world_auto_attack());
                    let position = front.world_player().unwrap().position;
                    aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
                    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
                    assert!(front.ground_aim().unwrap().fixed_at.is_some(), "{at}");
                    assert_eq!(casts(&log).len(), 1, "{at}");
                    assert_eq!(
                        front.world_target(),
                        (!ordinary).then_some(Selection::Entity(OTHER)),
                        "{at}"
                    );
                    assert_eq!(front.world_auto_attack(), !ordinary, "{at}");
                    assert_eq!(front.world_player().unwrap().position, position, "{at}");
                }
                "monster" => {
                    picks.body(OTHER, true, true);
                    let position = front.world_player().unwrap().position;
                    aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
                    assert_eq!(front.world_target(), None);
                    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
                    assert!(front.ground_aim().unwrap().fixed_at.is_some(), "{at}");
                    assert_eq!(
                        front.world_target(),
                        ordinary.then_some(Selection::Entity(OTHER)),
                        "{at}"
                    );
                    assert!(!front.world_auto_attack(), "{at}");
                    for _ in 0..6 {
                        target_step(&mut front, &mut clock, &mut picks);
                    }
                    assert!(
                        !target_messages(&log)
                            .iter()
                            .any(|message| matches!(message, ClientMessage::AttackStart { .. })),
                        "{at}"
                    );
                    assert_eq!(front.world_player().unwrap().position, position, "{at}");
                }
                "forward" => {
                    aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
                    key(&mut front, KeyCode::KeyW, true);
                    target_step(&mut front, &mut clock, &mut picks);
                    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
                    assert_eq!(
                        front.ground_aim().unwrap().fixed_at.is_some(),
                        !ordinary,
                        "{at}: the press under a held movement key"
                    );
                    assert_eq!(casts(&log).len(), usize::from(!ordinary), "{at}");
                    key(&mut front, KeyCode::KeyW, false);
                    target_step(&mut front, &mut clock, &mut picks);
                    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 400.0);
                    assert!(front.ground_aim().unwrap().fixed_at.is_some(), "{at}");
                    assert_eq!(casts(&log).len(), 1, "{at}");
                }
                _ => {
                    // A press far enough out (RUN_CURSOR) that a held button there steers into a run, stepped as the
                    // click-to-move tests are (`animate_step`, the controls' own camera).
                    let hold = |front: &mut FrontRuntime, clock: &mut FrameLoop, state| {
                        front.queue_input(InputEvent::CursorMoved(RUN_CURSOR));
                        front.queue_input(InputEvent::MouseButton {
                            button: MouseButton::Left,
                            state,
                            position: RUN_CURSOR,
                            synthetic: false,
                        });
                        animate_step(front, clock, &mut []);
                    };
                    let position = front.world_player().unwrap().position;
                    aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
                    hold(&mut front, &mut clock, ButtonState::Pressed);
                    assert!(front.ground_aim().unwrap().fixed_at.is_some(), "{at}");
                    // The unanswered request times out and ends the aim while the button is still held.
                    for _ in 0..40 {
                        if front.ground_aim().is_none() {
                            break;
                        }
                        animate_step(&mut front, &mut clock, &mut []);
                    }
                    assert!(front.ground_aim().is_none(), "{at}");
                    for _ in 0..6 {
                        animate_step(&mut front, &mut clock, &mut []);
                    }
                    hold(&mut front, &mut clock, ButtonState::Released);
                    assert_eq!(casts(&log).len(), 1, "{at}");
                    assert_eq!(runs(&log), 0, "{at}: the held press never steers");
                    assert_eq!(front.world_player().unwrap().position, position, "{at}");
                    // The same press held without an aim steers: the check above can fail.
                    hold(&mut front, &mut clock, ButtonState::Pressed);
                    for _ in 0..6 {
                        animate_step(&mut front, &mut clock, &mut []);
                    }
                    hold(&mut front, &mut clock, ButtonState::Released);
                    assert!(runs(&log) > 0, "{at}: a held press without an aim steers");
                    continue;
                }
            }
            if case != "forward" {
                assert_eq!(runs(&log), 0, "{at}");
            }
        }
    }
}

// INP-066 (Q-2397, Q-2564): with `aim.cast_clears_target` the start of a placed skill's cast drops the target. The
// fixing press picks as any press does (`aim.ordinary_press`): on the current target it keeps it, on another monster it
// selects that one. Then, on the frame the cast with a cast time starts, the target is cleared and auto-attack stops,
// and the cast goes on. A skill refused as too far, one without a cast time, and the setting off keep the target.
#[test]
fn inp_066_q2564_the_start_of_a_placed_cast_clears_the_target() {
    const SECOND: u32 = 43;
    let ground = |id: u32, range: f64, cast_time: f64| {
        RowInput::new(())
            .with("id", id)
            .with("name", "skills.fixture")
            .with("range", range)
            .with("aim", "ground")
            .with("aim_radius", 3.0)
            .with("cast_time", cast_time)
    };
    // (case, setting, skill, the press's monster, whether the cast clears the target)
    for (case, clears, skill, pressed, cleared) in [
        ("on the target", true, 2, OTHER, true),
        ("too far", true, 3, OTHER, false),
        ("no cast time", true, 4, OTHER, false),
        ("on another monster", true, 2, SECOND, true),
        ("setting off", false, 2, OTHER, false),
    ] {
        // Under `busy_through_action` auto-attack going off fails a cast before its fire (SKC-057): this one goes on.
        let settings =
            format!("busy_through_action=true\n[aim]\nordinary_press=true\ncast_clears_target={clears}");
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.3, 2, 0))
            .at(0, target_spawn(SECOND, EntityKind::Monster, 0.0, 0.6, 2, 0));
        let (mut front, mut clock, log) = movement_session_from(script, &source(&settings), |content| {
            content.tables.insert(
                "skills".into(),
                table(
                    "skills",
                    vec![ground(2, 40.0, 1.0), ground(3, 0.0, 1.0), ground(4, 40.0, 0.0)],
                ),
            );
            npc_templates(content);
        });
        let mut picks = PickFixture::default();
        target_step(&mut front, &mut clock, &mut picks);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
        assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)), "{case}");
        assert!(front.world_auto_attack(), "{case}");
        aim_after(&mut front, &mut clock, &mut picks, skill).unwrap();
        // The press lands on `pressed`: the pick finds it, and the press selects it (or keeps it).
        picks.body(pressed, true, true);
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Pressed,
            400.0,
        );
        let selected = Some(Selection::Entity(pressed));
        // Until the frame the cast goes out (here the press's own) the press's selection stands.
        let mut frames = 0;
        while casts(&log).is_empty() && frames < 6 {
            assert_eq!(front.world_target(), selected, "{case}: before the cast");
            mouse_target(
                &mut front,
                &mut clock,
                &mut picks,
                MouseButton::Left,
                ButtonState::Released,
                400.0,
            );
            frames += 1;
        }
        if case == "too far" {
            assert!(casts(&log).is_empty(), "{case}");
            assert_eq!(posted(&front), Some("Range Fixture"), "{case}");
        } else {
            assert_eq!(casts(&log).len(), 1, "{case}");
        }
        assert_eq!(
            front.world_target(),
            (!cleared).then_some(Selection::Entity(pressed)),
            "{case}: on the frame of the cast"
        );
        assert_eq!(front.world_auto_attack(), !cleared && pressed == OTHER, "{case}");
        for _ in 0..3 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert!(
            !log.messages()
                .iter()
                .any(|entry| matches!(entry.message, ClientMessage::SkillCancel)),
            "{case}: the cast goes on"
        );
    }
}

// INP-066, INP-052 (Q-2476): while ground aiming, a hostile player under the cursor is found by its bounding box, though
// its look has no collision part (no player look has one): it becomes the target and the aim moves to its picked point
// at terrain height. A player of the own nation under the cursor is no hostile player, so it does not become the target
// and the aim stays on the ground.
#[test]
fn inp_066_q2476_ground_aiming_finds_a_hostile_player_by_its_box_and_not_an_ally() {
    const ENEMY: u32 = 41;
    const ALLY: u32 = 42;
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(ENEMY, EntityKind::Player, 0.0, 3.0, 2, 0))
        .at(0, target_spawn(ALLY, EntityKind::Player, 0.0, 4.0, 1, 0));
    let (mut front, mut clock, _) = movement_session_from(script, &source("predict=false"), |content| {
        aim_skills(content);
        targeting_zones(content);
    });
    assert!(front.world_hostile(ENEMY));
    assert!(!front.world_hostile(ALLY));
    // Q-2476: each body is hit by its box only, as a look without a collision part is.
    let body = |point: Vec3| PickHits {
        bounds: Some(point),
        detail: Some(point),
        ..PickHits::default()
    };
    let aim = |front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture| {
        front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 400.0, y: 400.0 }));
        target_step(front, clock, picks);
        front.ground_aim().unwrap().point.unwrap()
    };
    let mut picks = PickFixture::default();
    aim_after(&mut front, &mut clock, &mut picks, 2).unwrap();
    let ground = aim(&mut front, &mut clock, &mut picks);

    picks.bodies.insert(ALLY, body(Vec3::new(0.5, 1.0, 4.0)));
    assert_eq!(
        aim(&mut front, &mut clock, &mut picks),
        ground,
        "an ally under the cursor"
    );
    assert_eq!(front.world_target(), None, "an ally under the cursor");

    picks.bodies.clear();
    picks.bodies.insert(ENEMY, body(Vec3::new(0.5, 1.0, 3.0)));
    assert_eq!(
        aim(&mut front, &mut clock, &mut picks),
        Vec3::new(0.5, 0.0, 3.0),
        "a hostile player under the cursor"
    );
    assert_eq!(front.world_target(), Some(Selection::Entity(ENEMY)));
    assert!(front.ground_aim().unwrap().fixed_at.is_none());
}

/// INP-066 (Q-2580): the cursor of the `aim.follow` tests, below the middle of the view, so that its ground point lies a
/// few metres from the player; [`FOLLOW_OTHER`] is a second place on the ground.
const FOLLOW_CURSOR: CursorPosition = CursorPosition { x: 700.0, y: 480.0 };
const FOLLOW_OTHER: CursorPosition = CursorPosition { x: 560.0, y: 430.0 };

/// INP-066 (Q-2580): a session for the `aim.follow` tests with [`aim_skills`], `aim.follow` set to `follow` (left out
/// when `None`), and an unanswered cast request ending the aim after 0.5 s.
fn follow_session(
    follow: Option<&str>,
    script: WorldScript,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let aim = follow.map_or(String::new(), |follow| format!("\n[aim]\nfollow='{follow}'"));
    movement_session_from(
        script,
        &source(&format!("predict=false\nrequest_timeout=0.5{aim}")),
        |content| {
            aim_skills(content);
            configure(content);
        },
    )
}

/// One frame, picked through a camera that follows the player, turned `yaw` radians; the casts then advance, as in
/// a frame of the window (so an unanswered request times out).
fn follow_step(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture, yaw: f32) {
    clock.run(front);
    let camera = Camera {
        target: own_position(front) + Vec3::new(0.0, 0.0, 2.0),
        distance: 7.0,
        yaw,
        pitch: -0.4,
        ..Camera::default()
    };
    front.step_world_with_picks(&FlatWorld, picks, VIEWPORT, Some(&camera));
    front.advance_skill_casts();
    front.advance_skill_landings();
}

/// The cursor moves to `at` on a [`follow_step`] frame.
fn follow_cursor(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    at: CursorPosition,
    yaw: f32,
) {
    front.queue_input(InputEvent::CursorMoved(at));
    follow_step(front, clock, picks, yaw);
}

/// A left press at `at`, on a [`follow_step`] frame; its release on the next.
fn follow_click(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    at: CursorPosition,
    yaw: f32,
) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position: at,
            synthetic: false,
        });
        follow_step(front, clock, picks, yaw);
    }
}

/// The player walks forward (`move_forward` held) until it is `metres` from where it stood, then stops, all on
/// [`follow_step`] frames with the cursor at rest; the last frame begins and ends where the player stands. The walk's
/// displacement.
fn follow_walk(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    metres: f32,
) -> Vec3 {
    let start = own_position(front);
    key(front, KeyCode::KeyW, true);
    for _ in 0..80 {
        follow_step(front, clock, picks, 0.0);
        if own_position(front).distance(start) >= metres {
            break;
        }
    }
    key(front, KeyCode::KeyW, false);
    for _ in 0..10 {
        let before = own_position(front);
        follow_step(front, clock, picks, 0.0);
        if own_position(front) == before {
            break;
        }
    }
    own_position(front) - start
}

/// The ground aim's point now.
fn follow_point(front: &FrontRuntime) -> Vec3 {
    front.ground_aim().unwrap().point.unwrap()
}

/// The point of the last `SkillCast` sent.
fn cast_point(log: &Recording) -> Option<[f32; 3]> {
    match casts(log).last()? {
        ClientMessage::SkillCast { point, .. } => *point,
        _ => None,
    }
}

// INP-066 (Q-2580): with `aim.follow = cursor` the point is picked only on a frame whose cursor position differs from
// the frame before. The cursor rests while the player walks 3.6 m and the camera, which follows the player, turns: the
// point (where the marker and the circle effects are placed) stays where it is in the world, and the fixing press, the
// cursor still at rest, sends `SkillCast` with that point.
#[test]
fn inp_066_q2580_a_resting_cursor_keeps_the_point_while_the_player_walks_and_the_camera_turns() {
    let (mut front, mut clock, log) = follow_session(Some("cursor"), WorldScript::new(OWN), |_| {});
    let mut picks = PickFixture::default();
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    let first = follow_point(&front);
    let walked = follow_walk(&mut front, &mut clock, &mut picks, 3.6);
    assert!(walked.length() >= 3.6, "the player walked {walked:?}");
    assert_eq!(follow_point(&front), first, "the player walked");
    for turn in 1..=6 {
        follow_step(&mut front, &mut clock, &mut picks, turn as f32 * 0.2);
        assert_eq!(follow_point(&front), first, "the camera turned {turn} times");
    }
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position: FOLLOW_CURSOR,
        synthetic: false,
    });
    follow_step(&mut front, &mut clock, &mut picks, 1.2);
    let aim = front.ground_aim().unwrap();
    assert!(aim.fixed_at.is_some(), "the press fixes the point");
    assert_eq!(aim.point, Some(first), "the press takes the point as it stands");
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Released,
        position: FOLLOW_CURSOR,
        synthetic: false,
    });
    follow_step(&mut front, &mut clock, &mut picks, 1.2);
    assert_eq!(casts(&log).len(), 1);
    assert_eq!(cast_point(&log), Some(first.to_array()));
}

/// INP-066 (Q-2580): the aim's point under `aim.follow` = `follow` at five moments of one run: its first frame (cursor
/// at [`FOLLOW_CURSOR`]); after a 2 m walk with the cursor at rest; after the cursor moved to [`FOLLOW_OTHER`]; after a
/// camera turn with the cursor at rest; after the cursor moved back.
fn moved_cursor_points(follow: &str) -> Vec<Vec3> {
    let (mut front, mut clock, _) = follow_session(Some(follow), WorldScript::new(OWN), |_| {});
    let mut picks = PickFixture::default();
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    let mut points = vec![follow_point(&front)];
    follow_walk(&mut front, &mut clock, &mut picks, 2.0);
    points.push(follow_point(&front));
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_OTHER, 0.0);
    points.push(follow_point(&front));
    follow_step(&mut front, &mut clock, &mut picks, 0.5);
    points.push(follow_point(&front));
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.5);
    points.push(follow_point(&front));
    points
}

// INP-066 (Q-2580): under `aim.follow = cursor` a frame whose cursor moved picks the point anew, the same point the
// every-frame pick of `frame` finds there; a frame whose cursor rests keeps it, where `frame` moves on.
#[test]
fn inp_066_q2580_a_moved_cursor_picks_the_point_anew() {
    let frame = moved_cursor_points("frame");
    let cursor = moved_cursor_points("cursor");
    assert_eq!(cursor[0], frame[0], "the aim's first frame picks");
    assert_ne!(frame[1], frame[0], "the walk moves the every-frame pick");
    assert_eq!(cursor[1], cursor[0], "a resting cursor through the walk");
    assert_ne!(cursor[2], cursor[1], "the cursor moved");
    assert_eq!(cursor[2], frame[2], "the cursor moved");
    assert_ne!(frame[3], frame[2], "the turn moves the every-frame pick");
    assert_eq!(cursor[3], cursor[2], "a resting cursor through the turn");
    assert_eq!(cursor[4], frame[4], "the cursor moved back");
}

// INP-066 (Q-2580): under `aim.follow = cursor` an aim begins at the point the last aim had in this zone, whether that
// aim was fixed or ended unfixed, though the player walked since and the cursor rests elsewhere in the world; after a
// zone change, with no aim there yet, it begins at a pick on its first frame.
#[test]
fn inp_066_q2580_an_aim_begins_at_the_last_aims_point_in_the_zone() {
    let script = WorldScript::new(OWN).on_send(
        ClientMessage::Emote { action: 1 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [6.0, 0.0, -4.0],
                    heading: 0.0,
                },
            ),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
        ],
    );
    let (mut front, mut clock, log) = follow_session(Some("cursor"), script, targeting_zones);
    let mut picks = PickFixture::default();
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    let fixed = follow_point(&front);
    follow_click(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    assert_eq!(cast_point(&log), Some(fixed.to_array()));
    for _ in 0..40 {
        if front.ground_aim().is_none() {
            break;
        }
        follow_step(&mut front, &mut clock, &mut picks, 0.0);
    }
    assert!(
        front.ground_aim().is_none(),
        "the unanswered request ends the aim"
    );

    follow_walk(&mut front, &mut clock, &mut picks, 2.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    assert_eq!(follow_point(&front), fixed, "after a fixed aim");

    // This aim's point is picked anew where the cursor moves; the skill's key again then ends the aim unfixed.
    let stood = own_position(&front);
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_OTHER, 0.0);
    let open = follow_point(&front);
    assert_ne!(open, fixed);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    assert!(front.ground_aim().is_none(), "the key again ends the aim");
    follow_walk(&mut front, &mut clock, &mut picks, 2.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    assert_eq!(follow_point(&front), open, "after an aim ended unfixed");
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    assert!(front.ground_aim().is_none());

    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    assert_eq!(front.world_player().unwrap().zone, 15);
    // The cursor is at FOLLOW_OTHER and rests there through a few frames without an aim, so that the aim's first frame
    // is no moved frame: only the missing point makes it pick.
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_OTHER, 0.0);
    for _ in 0..4 {
        follow_step(&mut front, &mut clock, &mut picks, 0.0);
    }
    let here = own_position(&front);
    assert!(here.distance(stood) > 1.0, "the new zone's place {here:?}");
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    let fresh = follow_point(&front);
    assert_ne!(fresh, open, "after a zone change");
    // The camera follows the player, so the pick under the same cursor lies as far from the player as `open` did.
    assert!(
        (fresh - here).abs_diff_eq(open - stood, 1e-3),
        "a pick at the cursor: {fresh:?} from {here:?}, {open:?} from {stood:?}"
    );
}

// INP-066 (Q-2580): under `aim.follow = cursor` the target under the cursor is looked for only on a frame whose cursor
// moved. A hostile player that comes under the resting cursor (found by its box, as in Q-2476) neither becomes the
// target nor takes the point until the cursor moves; under `frame` it does on the next frame.
#[test]
fn inp_066_q2580_the_target_under_a_resting_cursor_is_looked_for_when_it_moves() {
    const ENEMY: u32 = 41;
    let body = Vec3::new(0.5, 1.0, 3.0);
    for follow in ["frame", "cursor"] {
        let script = WorldScript::new(OWN).at(0, target_spawn(ENEMY, EntityKind::Player, 0.0, 3.0, 2, 0));
        let (mut front, mut clock, _) = follow_session(Some(follow), script, targeting_zones);
        assert!(front.world_hostile(ENEMY));
        let mut picks = PickFixture::default();
        follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
        front.request_cast(2, None);
        follow_step(&mut front, &mut clock, &mut picks, 0.0);
        let ground = follow_point(&front);
        assert_eq!(front.world_target(), None, "{follow}");

        picks.bodies.insert(
            ENEMY,
            PickHits {
                bounds: Some(body),
                detail: Some(body),
                ..PickHits::default()
            },
        );
        follow_step(&mut front, &mut clock, &mut picks, 0.0);
        let resting = follow == "cursor";
        assert_eq!(
            front.world_target(),
            (!resting).then_some(Selection::Entity(ENEMY)),
            "{follow}: the cursor at rest"
        );
        assert_eq!(
            follow_point(&front),
            if resting { ground } else { body.with_y(0.0) },
            "{follow}: the cursor at rest"
        );

        let moved = CursorPosition {
            x: FOLLOW_CURSOR.x + 1.0,
            ..FOLLOW_CURSOR
        };
        follow_cursor(&mut front, &mut clock, &mut picks, moved, 0.0);
        assert_eq!(
            front.world_target(),
            Some(Selection::Entity(ENEMY)),
            "{follow}: the cursor moved"
        );
        assert_eq!(
            follow_point(&front),
            body.with_y(0.0),
            "{follow}: the cursor moved"
        );
    }
}

// INP-066 (Q-2580): by default (`aim.follow = frame`) the point is picked again every frame: with the cursor at rest it
// moves on with the player as the player walks (the camera following), and the fixing press sends the point picked on
// its own frame.
#[test]
fn inp_066_q2580_by_default_the_point_follows_the_walk() {
    let (mut front, mut clock, log) = follow_session(None, WorldScript::new(OWN), |_| {});
    let mut picks = PickFixture::default();
    follow_cursor(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    front.request_cast(2, None);
    follow_step(&mut front, &mut clock, &mut picks, 0.0);
    let first = follow_point(&front);
    let walked = follow_walk(&mut front, &mut clock, &mut picks, 3.6);
    assert!(walked.length() >= 3.6, "the player walked {walked:?}");
    let point = follow_point(&front);
    assert!(
        (point - first).abs_diff_eq(walked, 1e-3),
        "the point moved {:?} with a walk of {walked:?}",
        point - first
    );
    follow_click(&mut front, &mut clock, &mut picks, FOLLOW_CURSOR, 0.0);
    assert_eq!(front.ground_aim().unwrap().point, Some(point));
    assert_eq!(cast_point(&log), Some(point.to_array()));
}
