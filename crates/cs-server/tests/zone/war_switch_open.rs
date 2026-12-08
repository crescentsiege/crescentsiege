use super::*;
use p::entity_state_bits::OPEN;

const SWITCH_ZONE: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[[spawn]]
template = 1
position = [4.0, 0.0, 4.0]
zone_object = 100
[[spawn]]
template = 2
position = [4.5, 0.0, 4.0]
respawn = 1.0
[[spawn]]
template = 3
position = [4.0, 0.0, 4.0]
zone_object = 300
[[spawn]]
template = 4
position = [5.0, 0.0, 4.0]
zone_object = 400
[[spawn]]
template = 5
position = [4.0, 0.0, 4.0]
zone_object = 100
war = 7

[[switch]]
object = 100
gate = 200
kind = "lever"
nation = 0
block = [4.125, 3.0, 4.375, 5.0]
open = true

[[switch]]
object = 300
gate = 400
kind = "lever"
nation = 0
block = [4.375, 3.0, 4.625, 5.0]
"#;

fn switch_release() -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            "[[war]]\nid = 7\nname = 'war.example'\nzones = [1]\nnations = [1, 2]",
        )),
        extra_files: BTreeMap::from([
            ("zones/synthetic.cszsrv", SWITCH_ZONE),
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','war','npc']",
            ),
            ("profile/npc.toml", "corpse_time = 0.0"),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=1\nzone_object=300\n[[row]]\nid=2\nzone_object=200\n[[row]]\nid=3\n[[row]]\nid=4\n[[row]]\nid=5",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\n[[row]]\nid=2\n[[row]]\nid=3\n[[row]]\nid=4\n[[row]]\nid=5",
            ),
        ]),
        ..Default::default()
    })
}

// WAR-053 and WAR-054, extending T-WAR-07 to cover declared-open gates.
#[tokio::test]
async fn declared_open_bits_and_gate_blocking_follow_copy_creation() {
    let release = switch_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Walker"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(admin.id, GmLevel::Administrator).unwrap();
    let admin = prepare_fighter(&db, "Admin", 1, 1, 0);
    let walker = prepare_fighter(&db, "Walker", 1, 1, 0);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let mut player = world(&server, tls, "Walker").await;
    let entry = timeout(WAIT, player.select_character(walker.0))
        .await
        .unwrap()
        .unwrap();
    let zone = timeout(WAIT, player.zone_ready(entry.zone))
        .await
        .unwrap()
        .unwrap();
    let npcs: BTreeMap<_, _> = zone
        .entities
        .iter()
        .filter(|entity| entity.kind != p::EntityKind::Player)
        .map(|entity| (entity.template, entity))
        .collect();
    assert_eq!(npcs.keys().copied().collect::<Vec<_>>(), [1, 2, 3, 4]);
    for (template, open) in [(1, true), (2, true), (3, false), (4, false)] {
        assert_eq!(npcs[&template].state & OPEN != 0, open, "template {template}");
    }

    let start = [4.0, 0.0, 4.0];
    let inside_open_gate = [4.25, 0.0, 4.0];
    player
        .move_input(input(inside_open_gate, 1, MoveMode::Walk, None))
        .unwrap();
    next(&mut admin, |msg| {
        matches!(msg, S::EntityMove(moved) if moved.id == entry.entity && moved.position == inside_open_gate)
    })
    .await;
    player
        .move_input(input([4.5, 0.0, 4.0], 2, MoveMode::Walk, None))
        .unwrap();
    next(&mut player, |msg| {
        matches!(msg, S::MoveCorrection(correction) if correction.seq == 2 && correction.position == inside_open_gate)
    })
    .await;

    let gate = npcs[&2].id;
    player.interact(npcs[&1].id).unwrap();
    let S::EntityState(state) = next(
        &mut player,
        |msg| matches!(msg, S::EntityState(state) if state.id == gate),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(state.state & OPEN, 0);
    player.move_input(input(start, 3, MoveMode::Walk, None)).unwrap();
    next(&mut player, |msg| {
        matches!(msg, S::MoveCorrection(correction) if correction.seq == 3 && correction.position == inside_open_gate)
    })
    .await;

    admin.target(Some(gate)).unwrap();
    assert!(command(&mut admin, "kill").await.0);
    next(
        &mut player,
        |msg| matches!(msg, S::Death(dead) if dead.id == gate),
    )
    .await;
    let S::EntitySpawn(respawn) = next(
        &mut player,
        |msg| matches!(msg, S::EntitySpawn(npc) if npc.id == gate),
    )
    .await
    else {
        unreachable!()
    };
    assert_ne!(respawn.state & OPEN, 0);
    player.move_input(input(start, 4, MoveMode::Walk, None)).unwrap();
    next(
        &mut admin,
        |msg| matches!(msg, S::EntityMove(moved) if moved.id == entry.entity && moved.position == start),
    )
    .await;

    assert!(command(&mut admin, "war open 7").await.0);
    let S::EntitySpawn(war_copy) = next(
        &mut player,
        |msg| matches!(msg, S::EntitySpawn(npc) if npc.template == 5),
    )
    .await
    else {
        unreachable!()
    };
    assert_ne!(war_copy.state & OPEN, 0);
    server.shutdown().await.unwrap();
}
