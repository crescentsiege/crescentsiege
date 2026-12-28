use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use cs_storage::{GmLevel, WarCommit, WarPhase};

use super::*;

#[path = "war_arenas.rs"]
mod arenas;
#[path = "war_d1.rs"]
mod d1;
#[cfg(unix)]
#[path = "war_notices.rs"]
mod notices;
#[path = "war_wave_b.rs"]
mod wave_b;

#[cfg(feature = "test-hooks")]
#[path = "war_rulers.rs"]
mod rulers;

#[cfg(feature = "test-hooks")]
#[path = "war_siege.rs"]
mod siege;

const PROFILE: &str = r#"
homes_closed = true

[[war]]
id = 7
name = "war.example"
kind = "event"
zones = [2]
nations = [1]
cap = 2
max_minutes = 5
clear_on_open = [1]
timer = { kind = 1, slot = 3, zones = [1, 2] }
notices = { opened = "war.test.opened", no_winner = "war.test.draw" }
joinable = true
show_counts = true
count_interval = 1.0
arrival_protect = 5
closing = [{ at = 0, action = "announce_result" }, { at = 1, action = "banish" }, { at = 80, action = "end" }]

[[war]]
id = 8
name = "war.overlap"
zones = [2]
"#;

fn war_release() -> BuiltRelease {
    let rows = crate::zone_rows().replace("id = 1", "id = 1\nhome_nation = 1");
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", PROFILE)),
        zone_rows: Some(rows),
        extra_files: BTreeMap::from([
            ("zones/synthetic.cszsrv", WARPS),
            (
                "tables/nation_homes.toml",
                "[[row]]\nid=1\nnation=1\nzone=1\narea=[20,4,20,4]\nheading=0",
            ),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,nation,points\n1,7,3,monument,2,1,4\n",
            ),
        ]),
        ..Default::default()
    })
}

#[track_caller]
fn next<'a>(bot: &'a mut Bot, matches: impl Fn(&S) -> bool + 'a) -> impl Future<Output = S> + 'a {
    let requester = std::panic::Location::caller();
    async move {
        let received = timeout(WAIT, async {
            loop {
                let message = bot.recv().await.unwrap();
                if matches(&message) {
                    return message;
                }
            }
        })
        .await;
        assert!(
            received.is_ok(),
            "expected war message at {requester}: {received:?}"
        );
        received.unwrap()
    }
}

async fn command(bot: &mut Bot, line: &str) -> (bool, String) {
    bot.gm_command(line).unwrap();
    let S::GmResult(result) = next(bot, |m| matches!(m, S::GmResult(_))).await else {
        unreachable!()
    };
    (result.ok, result.text)
}

async fn slowed_war_write<T>(delay: &cs_storage::WriteDelayHandle, reply: impl Future<Output = T>) -> T {
    delay.set_delay(Duration::from_millis(500));
    let mut reply = std::pin::pin!(reply);
    assert!(
        timeout(Duration::from_millis(150), &mut reply).await.is_err(),
        "reply preceded the write"
    );
    let result = timeout(WAIT, reply).await.unwrap();
    delay.set_delay(Duration::ZERO);
    result
}

async fn trigger(bot: &mut Bot, seq: u16) {
    bot.move_input(input([20.4, 0.0, 4.0], seq, MoveMode::Walk, None))
        .unwrap();
}

async fn enter_with_open_war(server: &Server, tls: BotTls, account: &str, character: CharId) -> Bot {
    let mut bot = world(server, tls, account).await;
    let entry = timeout(WAIT, bot.select_character(character.0))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(timeout(WAIT, bot.recv()).await.unwrap().unwrap(),
        S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Open));
    timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
    bot
}

// T-WAR-03, Q-977 and the state, timer, entry and banish portion of T-WAR-14.
#[tokio::test]
async fn t_war_03_live_open_overlap_broadcast_info_and_restart() {
    let release = war_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(admin.id, GmLevel::Administrator).unwrap();
    let admin = setup(&db, "Admin", "Overseer", 1, [5.0, 0.0, 5.0]);
    let player = setup(&db, "Player", "Warper", 1, [19.0, 0.0, 4.0]);
    drop(db);

    let server = Server::start(config.clone()).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut bot, _) = enter(&server, tls.clone(), "Player", player).await;
    assert!(command(&mut gm, "war open 7").await.0);
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::Teleport(_) | S::WarState(_))).await,
        S::Teleport(teleport) if teleport.position == [20.0, 0.0, 4.0])
    );
    assert!(matches!(next(&mut bot, |m| matches!(m, S::WarState(_))).await,
        S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Open && state.seconds.is_some()));
    assert!(matches!(next(&mut bot, |m| matches!(m, S::Notice(_))).await,
        S::Notice(notice) if notice.text.as_deref() == Some("war.test.opened")));
    assert!(matches!(next(&mut bot, |m| matches!(m, S::Timer(_))).await,
        S::Timer(timer) if timer.slot == 3 && timer.kind == 1));
    assert_eq!(command(&mut gm, "war open 8").await, (false, "busy".into()));
    let storage = server.storage();
    let row = storage
        .stored_wars(WORLD)
        .unwrap()
        .await
        .unwrap()
        .instances
        .pop()
        .unwrap();
    assert_eq!(
        (row.war, row.state, row.owners.get(&3)),
        (7, WarPhase::Open, Some(&1))
    );
    bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::WarObjectives(_))).await,
        S::WarObjectives(reply) if reply.owners == vec![p::ObjectiveOwner { index: 3, owner: 1 }])
    );
    assert!(matches!(next(&mut bot, |m| matches!(m, S::WarScore(_))).await,
        S::WarScore(reply) if reply.scores == vec![p::NationScore { nation: 1, score: 4 }]));
    bot.send(C::EventJoin(p::EventJoin { war: 7, join: true }))
        .unwrap();
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::EventJoinResult(_))).await,
        S::EventJoinResult(reply) if reply.joined && reply.code == p::WkcCode::Ok)
    );
    server.shutdown().await.unwrap();

    let server = Server::start(config.clone()).await.unwrap();
    let storage = server.storage();
    assert_eq!(
        storage.stored_wars(WORLD).unwrap().await.unwrap().instances,
        [row]
    );
    let mut gm = enter_with_open_war(&server, tls.clone(), "Admin", admin).await;
    let mut bot = enter_with_open_war(&server, tls, "Player", player).await;
    let _initial_timer = next(&mut bot, |m| matches!(m, S::Timer(timer) if timer.kind == 1)).await;
    trigger(&mut bot, 1).await;
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::ZoneChange(_))).await, S::ZoneChange(change) if change.zone == 2)
    );
    bot.zone_ready(2).await.unwrap();
    assert!(matches!(next(&mut bot, |m| matches!(m, S::WarScore(_))).await,
        S::WarScore(reply) if reply.scores == vec![p::NationScore { nation: 1, score: 4 }]));
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::Timer(timer) if timer.kind == 1)).await,
        S::Timer(timer) if timer.slot == 3)
    );
    next(&mut bot, |message| {
        matches!(message, S::EntityState(state) if state.state & p::entity_state_bits::PROTECTED != 0)
    })
    .await;
    assert!(command(&mut gm, "war close 7").await.0);
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::WarState(state) if state.state == p::WarPhase::Closing)).await,
        S::WarState(state) if state.war == 7)
    );
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::Timer(timer) if timer.kind == 0)).await,
        S::Timer(timer) if timer.slot == 3)
    );
    assert!(
        matches!(next(&mut bot, |m| matches!(m, S::ZoneChange(_))).await, S::ZoneChange(change) if change.zone == 1)
    );
    bot.zone_ready(1).await.unwrap();
    assert_eq!(
        storage.stored_wars(WORLD).unwrap().await.unwrap().instances[0].state,
        WarPhase::Closing
    );
    server.shutdown().await.unwrap();

    let server = Server::start(config).await.unwrap();
    let storage = server.storage();
    let restored = storage.stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(restored.instances[0].state, WarPhase::Closed);
    assert_eq!(restored.last_winners.get(&7), Some(&None));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_04_live_closed_placement_and_final_place_reservation() {
    let release = war_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "One", "Two", "Three"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(admin.id, GmLevel::Administrator).unwrap();
    let admin = setup(&db, "Admin", "Overseer", 1, [5.0, 0.0, 5.0]);
    let first = setup(&db, "One", "First", 2, [24.0, 0.0, 24.0]);
    let second = setup(&db, "Two", "Second", 1, [20.0, 0.0, 4.0]);
    let third = setup(&db, "Three", "Third", 1, [20.0, 0.0, 4.0]);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut a, entry) = enter(&server, tls.clone(), "One", first).await;
    let (mut b, _) = enter(&server, tls.clone(), "Two", second).await;
    let (mut c, _) = enter(&server, tls, "Three", third).await;
    assert_eq!((entry.zone, entry.position), (1, [20.0, 0.0, 4.0]));
    trigger(&mut a, 1).await;
    assert!(matches!(next(&mut a, |m| matches!(m, S::SystemMessage(_))).await,
        S::SystemMessage(message) if message.text == "war.entry.not_open"));

    assert!(command(&mut gm, "war open 7").await.0);
    a.move_input(input([20.0, 0.0, 4.0], 2, MoveMode::Walk, None))
        .unwrap();
    wait_for_ticks(&server, 1, 2).await;
    trigger(&mut a, 3).await;
    assert!(
        matches!(next(&mut a, |m| matches!(m, S::ZoneChange(_))).await, S::ZoneChange(change) if change.zone == 2)
    );
    // Keep a in the loading handshake so both contenders see its reservation.
    trigger(&mut b, 1).await;
    trigger(&mut c, 1).await;
    let matches = |m: &S| matches!(m, S::ZoneChange(_) | S::SystemMessage(_));
    let (b_result, c_result) = tokio::join!(next(&mut b, matches), next(&mut c, matches));
    let (admitted, refused, winner, loser) = match (b_result, c_result) {
        (S::ZoneChange(change), S::SystemMessage(refusal)) => (change, refusal, &mut b, &mut c),
        (S::SystemMessage(refusal), S::ZoneChange(change)) => (change, refusal, &mut c, &mut b),
        replies => panic!("expected one reservation and one refusal, found {replies:?}"),
    };
    assert_eq!(admitted.zone, 2);
    assert_eq!(refused.text, "war.entry.full");

    let (first, second) = timeout(WAIT, async {
        tokio::join!(a.zone_ready(2), winner.zone_ready(2))
    })
    .await
    .unwrap();
    assert_eq!(first.unwrap().entered.zone, 2);
    assert_eq!(second.unwrap().entered.zone, 2);
    loser
        .move_input(input([20.0, 0.0, 4.0], 2, MoveMode::Walk, None))
        .unwrap();
    wait_for_ticks(&server, 1, 2).await;
    trigger(loser, 3).await;
    assert!(matches!(next(loser, matches).await,
        S::SystemMessage(message) if message.text == "war.entry.full"));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_03_expired_stored_open_is_finalized_at_startup() {
    let release = war_release();
    let (_work, _, config, _) = fixture(&release);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    db.commit_war(&WarCommit {
        world: WORLD,
        instance: cs_storage::WarInstance {
            war: 7,
            state: WarPhase::Open,
            opened: 1,
            scheduled_end: Some(301),
            closing_started: None,
            next_step: 0,
            winner: None,
            counts: BTreeMap::new(),
            owners: BTreeMap::from([(3, 1)]),
            captures: BTreeMap::new(),
            tallies: BTreeMap::new(),
            progress: Default::default(),
        },
        result: None,
        results_kept: 100,
        payout: None,
    })
    .unwrap();
    drop(db);
    let server = Server::start(config).await.unwrap();
    let rows = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(rows.instances[0].state, WarPhase::Closed);
    assert_eq!(rows.instances[0].owners.get(&3), Some(&1));
    assert_eq!(rows.last_winners.get(&7), Some(&None));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_02_strike_requires_hostility_and_the_rule() {
    use cs_storage::{CharacterState, NewCharacter};

    let profile = "[[war]]\nid=7\nname='war.example'\nzones=[1]\nhostility=2\narrival_protect=5\n";
    let zone_rows = crate::zone_rows().replace(
        "id = 1",
        "id = 1\nhostility = 1\ntrade_other_nations = true\ntalk_other_nations = true",
    );
    let rules = r#"
return {
    strike_allowed = function(attacker, target)
        return attacker.nation == 1 and target.nation == 2 and attacker.points == 0
            and attacker.commander == false and attacker.in_own_home == false
    end,
    zone_flags = function(character, zone) return character.level + zone + 21 end,
    hit_chance = function() return "normal" end,
    damage = function() return { hp = 3, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end,
}
"#;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", profile)),
        zone_rows: Some(zone_rows),
        extra_files: BTreeMap::from([
            (
                "tables/hostility.toml",
                "[[row]]\nid=1\nplayers='never'\n[[row]]\nid=2\nplayers='other_nation'\n",
            ),
            ("profile/rules/war_combat.luau", rules),
            ("zones/synthetic.cszsrv", WARPS),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Attacker", "Defender"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = |name| db.get_account_by_name(name).unwrap().unwrap();
    db.set_gm_level(account("Admin").id, GmLevel::Administrator)
        .unwrap();
    let admin = setup(&db, "Admin", "Overseer", 1, [6.0, 0.0, 4.0]);
    let attacker = setup(&db, "Attacker", "Attacker", 1, [4.0, 0.0, 4.0]);
    let defender = db
        .create_character(&NewCharacter {
            account_id: account("Defender").id,
            world: WORLD,
            slot: 0,
            name: "Defender".into(),
            nation: 2,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                position: [4.1, 0.0, 4.0],
                hp: 100,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .id;
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut a, a_entry) = enter(&server, tls.clone(), "Attacker", attacker).await;
    let (mut b, b_entry) = enter(&server, tls, "Defender", defender).await;

    a.attack_start(b_entry.entity).unwrap();
    let from_a = |m: &S| matches!(m, S::AttackResult(hit) if hit.attacker == a_entry.entity);
    assert!(timeout(QUIET, next(&mut a, from_a)).await.is_err());
    assert!(command(&mut gm, "war open 7").await.0);
    let open_rules = next(&mut a, |message| matches!(message, S::ZoneRules(_))).await;
    assert!(
        matches!(&open_rules, S::ZoneRules(rules) if rules.hostility == Some(2)
        && rules.trade_other_nations && rules.talk_other_nations && rules.flags == 23 << 16),
        "{open_rules:?}"
    );
    b.attack_start(a_entry.entity).unwrap();
    let from_b = |m: &S| matches!(m, S::AttackResult(hit) if hit.attacker == b_entry.entity);
    assert!(timeout(QUIET, next(&mut b, from_b)).await.is_err());

    a.attack_start(b_entry.entity).unwrap();
    assert!(
        matches!(next(&mut a, from_a).await, S::AttackResult(hit) if hit.target == b_entry.entity && hit.damage == 3)
    );
    a.move_input(input([4.5, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    next(&mut a, |message| matches!(message, S::Teleport(_))).await;
    next(&mut a, |message| {
        matches!(message, S::EntityState(state) if state.id == a_entry.entity
            && state.state & p::entity_state_bits::PROTECTED != 0)
    })
    .await;
    assert!(command(&mut gm, "war close 7").await.0);
    let closing_rules = next(&mut a, |message| matches!(message, S::ZoneRules(_))).await;
    assert!(matches!(closing_rules, S::ZoneRules(rules) if rules.hostility == Some(1)));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_03_starts_inside_configured_realm_window() {
    let release = war_release();
    let (_work, _, mut config, _) = fixture(&release);
    config.war.utc_offset_minutes = 540;
    config.war.schedule =
        vec![cs_server::config::WarSchedule::new(7, (0..7).collect(), "00:00", "00:00", vec![]).unwrap()];
    let server = Server::start(config).await.unwrap();
    let stored = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(stored.instances[0].state, WarPhase::Open);
    assert!(stored.instances[0].scheduled_end.unwrap() <= stored.instances[0].opened + 300);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_03_open_rule_receives_war_and_realm_time() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", PROFILE)),
        extra_files: BTreeMap::from([(
            "profile/rules/open_war.luau",
            "return { open_war = function(war, realm_time)
                return war.id == 7 and war.state == 'closed' and realm_time.minute >= 0
            end }",
        )]),
        ..Default::default()
    });
    let (_work, _, config, _) = fixture(&release);
    let server = Server::start(config).await.unwrap();
    let stored = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
    let [war] = stored.instances.as_slice() else {
        panic!("expected one rule-opened war, got {:?}", stored.instances);
    };
    assert_eq!((war.war, war.state), (7, WarPhase::Open));
    server.shutdown().await.unwrap();
}

const COMBAT_WAR: &str = r#"
[points]
min = 0
max = 12

[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
victory = ["fewer_dead", "more_kills"]
notices = { won = "war.test.won", lost = "war.test.lost" }
closing = [{ at = 0, action = "decide" }, { at = 0, action = "announce_result" }, { at = 0, action = "end" }]
"#;

const STANDING_STATS: &str = r#"
[[row]]
id = 80
key = "national_points"
[[row]]
id = 81
key = "national_points_month"
"#;

fn prepare_fighter(db: &SqliteStorage, name: &str, nation: u8, zone: u16, money: u64) -> CharId {
    let account = db.get_account_by_name(name).unwrap().unwrap();
    let character = db
        .create_character(&cs_storage::NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: cs_storage::CharacterState {
                zone,
                level: 1,
                position: [4.0, 0.0, 4.0],
                hp: 100,
                money,
                ..Default::default()
            },
        })
        .unwrap();
    let mut state = character.state;
    state.standing.points = if nation == 1 { 4 } else { 3 };
    state.standing.points_month = if nation == 1 { 1 } else { 3 };
    db.save_character_state(character.id, &state).unwrap();
    character.id
}

fn war_admin(db: &SqliteStorage) -> CharId {
    let account = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(account.id, GmLevel::Administrator).unwrap();
    prepare_fighter(db, "Admin", 1, 2, 0)
}

async fn war_row(
    server: &Server,
    predicate: impl Fn(&cs_storage::WarInstance) -> bool,
) -> cs_storage::WarInstance {
    timeout(WAIT, async {
        loop {
            let rows = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
            if let Some(war) = rows.instances.into_iter().find(&predicate) {
                return war;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("war state was not committed")
}

// T-WAR-06 and the kill, count and persisted result portions of T-WAR-14/T-WAR-16.
#[tokio::test]
async fn t_war_06_party_kill_standing_money_and_outside_kills() {
    let rules = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    kill_points = function(context)
        if context.war then
            assert(context.party and #context.party.members == 2)
            assert(context.party.members[2].entity.name == "Peer")
            assert(context.killer_tally.kills == 1 and context.victim_tally.deaths == 1)
            assert(context.pair.killer_to_victim == nil and context.pair.victim_to_killer == nil)
        else
            assert(context.party == nil and context.killer_tally == nil and context.pair == nil)
        end
        return {{player = context.killer.character_id, amount = 15},
                {player = context.victim.character_id, amount = -8}, {player = "99999", amount = 50}}
    end,
    kill_money = function(context)
        return {{player = context.killer.character_id, amount = 20},
                {player = context.victim.character_id, amount = -50}}
    end,
}
"#;
    let rows = zone_rows()
        .replace("id = 1\n", "id = 1\nhostility = 2\n")
        .replace("id = 2\n", "id = 2\nhostility = 2\n");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        profile_values: Some(("war", COMBAT_WAR)),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','war','items']",
            ),
            ("profile/items.toml", "[inventory]\nmoney_max = 100"),
            ("profile/rules/war_kills.luau", rules),
            ("tables/hostility.toml", "[[row]]\nid=2\nplayers='other_nation'"),
            ("tables/stats.toml", STANDING_STATS),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(
        &config,
        &["Admin", "Killer", "Victim", "Peer", "Exterior", "Outside"],
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let killer = prepare_fighter(&db, "Killer", 1, 1, 95);
    let victim = prepare_fighter(&db, "Victim", 2, 1, 10);
    let peer = prepare_fighter(&db, "Peer", 1, 1, 0);
    let exterior = prepare_fighter(&db, "Exterior", 1, 2, 95);
    let outside = prepare_fighter(&db, "Outside", 2, 2, 10);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    assert!(command(&mut gm, "war open 7").await.0);
    let (mut a, _) = enter(&server, tls.clone(), "Killer", killer).await;
    let (mut b, b_entry) = enter(&server, tls.clone(), "Victim", victim).await;
    let (mut member, _) = enter(&server, tls.clone(), "Peer", peer).await;
    a.party_invite(p::PartyInvite { name: "Peer".into() }).unwrap();
    next(&mut member, |msg| matches!(msg, S::PartyInvited(_))).await;
    member
        .party_answer(p::PartyAnswer {
            from: killer.0,
            accept: true,
            blocked: false,
        })
        .unwrap();
    next(&mut a, |msg| matches!(msg, S::PartyInfo(_))).await;
    a.attack_start(b_entry.entity).unwrap();
    next(
        &mut b,
        |msg| matches!(msg, S::Death(death) if death.id == b_entry.entity),
    )
    .await;
    for (bot, expected_points, expected_money) in [(&mut a, 12, 100), (&mut b, 0, 0)] {
        let mut stats = false;
        let mut money = false;
        while !stats || !money {
            match next(bot, |msg| matches!(msg, S::SelfStats(_) | S::InventoryUpdate(_))).await {
                S::SelfStats(view) => {
                    stats |= [80, 81].iter().all(|id| {
                        view.stats
                            .iter()
                            .any(|stat| stat.id == *id && stat.value == expected_points)
                    });
                }
                S::InventoryUpdate(view) => {
                    money |= view.reason == p::InventoryReason::War && view.money == Some(expected_money);
                }
                _ => unreachable!(),
            }
        }
    }
    let (mut c, _) = enter(&server, tls.clone(), "Exterior", exterior).await;
    let (mut outside_bot, outside_entry) = enter(&server, tls, "Outside", outside).await;
    c.attack_start(outside_entry.entity).unwrap();
    next(
        &mut outside_bot,
        |msg| matches!(msg, S::Death(death) if death.id == outside_entry.entity),
    )
    .await;
    next(
        &mut c,
        |msg| matches!(msg, S::InventoryUpdate(view) if view.reason == p::InventoryReason::War),
    )
    .await;
    // The kill count and the killer's points may be committed in separate writes: wait for both.
    let row = war_row(&server, |row| {
        row.counts.get(&1).is_some_and(|count| count.kills == 1)
            && row.tallies.get(&killer).is_some_and(|tally| tally.points == 15)
    })
    .await;
    assert_eq!((row.counts[&1].kills, row.counts[&2].dead), (1, 1));
    assert_eq!(
        (
            row.tallies[&killer].kills,
            row.tallies[&victim].deaths,
            row.tallies[&killer].points
        ),
        (1, 1, 15)
    );
    assert_eq!(row.tallies.get(&peer).map_or(0, |tally| tally.kills), 0);
    assert!(!row.tallies.contains_key(&exterior));
    let stored = server
        .storage()
        .load_character(killer)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            stored.state.standing.points,
            stored.state.standing.points_month,
            stored.state.money
        ),
        (12, 12, 100)
    );
    assert!(command(&mut gm, "war close 7").await.0);
    next(
        &mut a,
        |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some("war.test.won")),
    )
    .await;
    next(
        &mut b,
        |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some("war.test.lost")),
    )
    .await;
    let closed = war_row(&server, |row| row.state == WarPhase::Closed).await;
    assert_eq!(
        (closed.winner, closed.progress.decided_by.as_deref()),
        (Some(1), Some("fewer_dead"))
    );
    server.shutdown().await.unwrap();
}

// T-WAR-06 and T-SKS-07. A periodic hit retains its owner after a zone transfer.
#[tokio::test]
async fn t_war_06_periodic_kill_credits_striker_after_departure() {
    let rows = zone_rows().replace("id = 1\n", "id = 1\nhostility = 2\n");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        profile_values: Some(("war", COMBAT_WAR)),
        extra_files: BTreeMap::from([
            ("tables/hostility.toml", "[[row]]\nid=2\nplayers='other_nation'"),
            ("tables/stats.toml", STANDING_STATS),
            (
                "tables/skills.toml",
                "[[row]]\nid=133\nname='test.poison'\naim='target'\naffects='enemies'\nrange_mode='unlimited'",
            ),
            ("tables/statuses.toml", "[[row]]\nid=6\nkey='periodic'"),
            (
                "tables/skill_effects.toml",
                "[[row]]\nskill=133\norder=0\nkind='over_time'\nstatus=6\ntotal=-120\nduration=6\ninterval=2",
            ),
            (
                "profile/rules/periodic_kill.luau",
                r#"return {
                    regen = function() return { hp = 0, mp = 0 } end,
                    kill_points = function(context)
                        assert(context.killer.name == "Caster" and context.killer.zone == 2)
                        assert(context.killer_tally.kills == 1)
                        return {{player = context.killer.character_id, amount = 5}}
                    end,
                }"#,
            ),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Caster", "Victim"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let caster = prepare_fighter(&db, "Caster", 1, 1, 0);
    let victim = prepare_fighter(&db, "Victim", 2, 1, 0);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    assert!(command(&mut gm, "war open 7").await.0);
    let (mut source, _) = enter(&server, tls.clone(), "Caster", caster).await;
    let (mut target, entry) = enter(&server, tls, "Victim", victim).await;
    source
        .skill_cast(p::SkillCast {
            seq: 1,
            skill: 133,
            target: Some(entry.entity),
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let damaged = |m: &S| {
        matches!(m, S::SkillEffect(effect) if effect.skill == 133
        && effect.entries.iter().any(|hit| hit.target == entry.entity && hit.hp < 0))
    };
    next(&mut target, damaged).await;
    assert!(command(&mut gm, "summon Caster").await.0);
    assert!(
        matches!(next(&mut source, |m| matches!(m, S::ZoneChange(_))).await,
        S::ZoneChange(change) if change.zone == 2)
    );
    source.zone_ready(2).await.unwrap();
    next(&mut target, damaged).await;
    next(
        &mut target,
        |m| matches!(m, S::Death(death) if death.id == entry.entity),
    )
    .await;
    next(&mut source, |m| {
        matches!(m, S::SelfStats(view)
        if view.stats.iter().any(|stat| stat.id == 80 && stat.value == 9))
    })
    .await;

    let row = war_row(&server, |row| {
        row.tallies.get(&caster).is_some_and(|tally| tally.points == 5)
    })
    .await;
    assert_eq!(
        (
            row.counts[&1].kills,
            row.tallies[&caster].kills,
            row.tallies[&victim].deaths
        ),
        (1, 1, 1)
    );
    server.shutdown().await.unwrap();
}

const OBJECTIVE_WAR: &str = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
captures_needed = 1
victory = ["keepers", "captures"]
notices = { victory = "war.test.victory", capture = "war.test.capture" }
closing = [{ at = 10, action = "end" }]
"#;

const OBJECTIVE_ZONE: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }
[[spawn]]
template = 1
position = [5.0, 0.0, 4.0]
objective = 100
war = 7
respawn_mode = "never"
[[spawn]]
template = 2
position = [5.0, 0.0, 4.0]
objective = 200
war = 7
respawn = 0.5
[[spawn]]
template = 3
position = [4.0, 0.0, 4.0]
zone_object = 300
[[spawn]]
template = 4
position = [4.0, 0.0, 4.0]
zone_object = 400
[[spawn]]
template = 5
position = [4.0, 0.0, 4.0]
zone_object = 500
[[spawn]]
template = 6
position = [4.0, 0.0, 4.0]
zone_object = 600
[[switch]]
object = 300
gate = 400
kind = "lever"
nation = 1
block = [4.25, 3.0, 5.0, 5.0]
[[switch]]
object = 500
gate = 600
kind = "flag"
nation = 0
"#;

fn objective_release() -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", OBJECTIVE_WAR)),
        extra_files: BTreeMap::from([
            ("zones/synthetic.cszsrv", OBJECTIVE_ZONE),
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','war','npc']",
            ),
            ("profile/npc.toml", "corpse_time = 0.0"),
            ("tables/stats.toml", STANDING_STATS),
            (
                "tables/npc_templates.toml",
                r#"
[[row]]
id=1
nation=2
[[row]]
id=2
nation=2
[[row]]
id=3
attackable=false
[[row]]
id=4
attackable=false
[[row]]
id=5
attackable=false
[[row]]
id=6
attackable=false
"#,
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\naggression='peaceful'\n[[row]]\nid=2\naggression='peaceful'\n[[row]]\nid=3\n[[row]]\nid=4\n[[row]]\nid=5\n[[row]]\nid=6",
            ),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n2,7,2,monument,1,200,2,4,war.monument,none,war.test.monument\n3,7,3,flag,1,500,2,2,war.flag,none,\n4,7,4,keeper,1,999,2,0,war.reserve,count,\n",
            ),
            (
                "profile/rules/war_objectives.luau",
                r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    war_score = function(war, nation) return if war.id == 7 and nation == 1 then 12 else 0 end,
    npc_points = function(victim, total, damage, parties)
        assert(victim.war.id == 7 and total == 100 and #parties == 0)
        return {{player = damage[1].id, amount = 2}}
    end,
    keeper_reward = function(war, objective, player, party)
        assert(war.id == 7 and objective.id == 1 and objective.link == 100 and party == nil)
        return {{player = player.character_id, coins = 25, points = 3}}
    end,
}
"#,
            ),
        ]),
        ..Default::default()
    })
}

async fn objective_view(server: &Server, tls: BotTls, name: &str, id: CharId) -> (Bot, BTreeMap<u32, u32>) {
    let mut bot = world(server, tls, name).await;
    let initial = bot.select_character(id.0).await.unwrap();
    let zone = bot.zone_ready(initial.zone).await.unwrap();
    let npcs = zone
        .entities
        .into_iter()
        .filter(|entry| entry.kind != p::EntityKind::Player)
        .map(|entry| (entry.template, entry.id))
        .collect();
    (bot, npcs)
}

async fn switch_refused(bot: &mut Bot, event_id: u32) {
    let expected = p::ObjectResult {
        event_id,
        service: p::ObjectService::Switch,
        code: p::ObjectCode::NotAllowed,
    };
    assert_eq!(
        next(bot, |msg| matches!(msg, S::ObjectResult(_))).await,
        S::ObjectResult(expected)
    );
}

// T-WAR-07 and the objective/score portion of T-WAR-14. This also exercises WAR-044.
#[tokio::test]
async fn t_war_07_objectives_respawn_switch_score_and_info_audience() {
    let release = objective_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Hunter", "Enemy"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let gm = war_admin(&db);
    let hunter = prepare_fighter(&db, "Hunter", 1, 1, 0);
    let enemy = prepare_fighter(&db, "Enemy", 2, 1, 0);
    super::clans::seed_clan(&db, &[hunter], "Sentinels");
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", gm).await;
    assert!(command(&mut admin, "war open 7").await.0);
    let (mut player, npcs) = objective_view(&server, tls.clone(), "Hunter", hunter).await;
    let (mut enemy, _) = objective_view(&server, tls, "Enemy", enemy).await;

    admin
        .send(C::WarInfoRequest(p::WarInfoRequest { war: 7 }))
        .unwrap();
    next(&mut admin, |msg| matches!(msg, S::WarObjectives(_))).await;
    next(&mut admin, |msg| matches!(msg, S::WarScore(_))).await;
    admin
        .send(C::WarInfoRequest(p::WarInfoRequest { war: 7 }))
        .unwrap();
    assert!(
        timeout(
            Duration::from_millis(300),
            next(&mut admin, |msg| matches!(msg, S::WarObjectives(_)))
        )
        .await
        .is_err()
    );

    player
        .move_input(input([4.5, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    next(
        &mut player,
        |msg| matches!(msg, S::MoveCorrection(correction) if correction.seq == 1),
    )
    .await;
    enemy.interact(npcs[&3]).unwrap();
    switch_refused(&mut enemy, 300).await;
    enemy.object_use(p::ObjectUse { event_id: 300 }).unwrap();
    switch_refused(&mut enemy, 300).await;
    player.interact(npcs[&4]).unwrap();
    switch_refused(&mut player, 300).await;
    player.interact(npcs[&3]).unwrap();
    next(&mut player, |msg| matches!(msg, S::EntityState(state) if state.id == npcs[&4] && state.state & p::entity_state_bits::OPEN != 0)).await;
    enemy.interact(npcs[&3]).unwrap();
    next(&mut player, |msg| matches!(msg, S::EntityState(state) if state.id == npcs[&4] && state.state & p::entity_state_bits::OPEN == 0)).await;

    player.attack_start(npcs[&1]).unwrap();
    let notice = next(
        &mut admin,
        |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some("war.test.keeper")),
    )
    .await;
    let S::Notice(notice) = notice else { unreachable!() };
    assert_eq!(
        notice.args,
        ["@war.example", "Sentinels", "Hunter", "1", "@war.keeper"]
    );
    let row = war_row(&server, |row| row.owners.get(&1) == Some(&0)).await;
    assert_eq!((row.progress.keepers[&1], row.progress.losses[&2]), (1, 1));

    player.attack_start(npcs[&2]).unwrap();
    let changed =
        |msg: &S| matches!(msg, S::WarObjectiveChange(change) if change.index == 2 && change.owner == 1);
    let respawned = |msg: &S| matches!(msg, S::EntitySpawn(npc) if npc.id == npcs[&2] && npc.nation == 1);
    // The zone respawn and the world score broadcast are driven by different clocks.
    let first = next(&mut player, |msg| changed(msg) || respawned(msg)).await;
    if changed(&first) {
        next(&mut player, respawned).await;
    } else {
        next(&mut player, changed).await;
    }
    let S::Notice(notice) = next(
        &mut admin,
        |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some("war.test.monument")),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        notice.args,
        ["@war.example", "Sentinels", "Hunter", "1", "@war.monument"]
    );
    next(
        &mut admin,
        |msg| matches!(msg, S::WarScore(score) if score.scores.iter().any(|entry| entry.nation == 1 && entry.score == 16)),
    )
    .await;

    player.interact(npcs[&5]).unwrap();
    next(
        &mut player,
        |msg| matches!(msg, S::WarObjectiveChange(change) if change.index == 3 && change.owner == 1),
    )
    .await;
    player.interact(npcs[&5]).unwrap();
    switch_refused(&mut player, 500).await;
    let row = war_row(&server, |row| row.state == WarPhase::Closing).await;
    assert_eq!(
        (row.captures[&1], row.winner, row.progress.decided_by.as_deref()),
        (1, Some(1), Some("captures"))
    );
    let character = server
        .storage()
        .load_character(hunter)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            character.state.standing.points,
            character.state.standing.points_month,
            character.state.money
        ),
        (11, 8, 25)
    );
    server.shutdown().await.unwrap();
}

fn reward_release() -> BuiltRelease {
    reward_release_at(0)
}

fn reward_release_at(at: u32) -> BuiltRelease {
    let profile = format!(
        r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
reward_min_seconds = 3
closing = [{{ at = {at}, action = "rewards" }}, {{ at = {at}, action = "end" }}]
"#
    );
    let rules = r#"
return {
    war_reward = function(war, character, outcome, decided_by, tally)
        assert(war.id == 7 and war.state == "closing" and outcome == "won" and decided_by == "gm")
        assert(tally.seconds >= 3)
        return {points = 6, money = if character.online then 1000 else 500, items = {}}
    end,
}
"#;
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", &profile)),
        extra_files: BTreeMap::from([
            ("profile/rules/war_rewards.luau", rules),
            ("tables/stats.toml", STANDING_STATS),
        ]),
        ..Default::default()
    })
}

fn reward_instance(state: WarPhase, opened: i64) -> cs_storage::WarInstance {
    cs_storage::WarInstance {
        war: 7,
        state,
        opened,
        scheduled_end: None,
        closing_started: (state == WarPhase::Closing).then_some(opened),
        next_step: 0,
        winner: None,
        counts: BTreeMap::new(),
        owners: BTreeMap::new(),
        captures: BTreeMap::new(),
        tallies: BTreeMap::new(),
        progress: Default::default(),
    }
}

fn store_instance(db: &SqliteStorage, instance: cs_storage::WarInstance) -> WarCommit {
    let commit = WarCommit {
        world: WORLD,
        instance,
        result: None,
        results_kept: 100,
        payout: None,
    };
    db.commit_war(&commit).unwrap();
    commit
}

async fn wait_for_storage_retry(server: &Server) {
    timeout(WAIT, async {
        while server.storage().pending_retries_len() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the blocked storage write did not enter the retry queue");
}

// T-WAR-08. A pending entry write must leave another character's selection free to finish.
#[tokio::test]
async fn t_war_08_slow_expiry_write_does_not_serialize_character_entry() {
    let release = reward_release();
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::ZERO;
    config.storage.task.max_write_retries = 8;
    seed(&config, &["Slow", "Fast"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let slow = prepare_fighter(&db, "Slow", 1, 1, 0);
    let fast = prepare_fighter(&db, "Fast", 1, 2, 0);
    let mut state = db.load_character(slow).unwrap().unwrap().state;
    let mut expired = super::ground::inventory_slot(0, 1001, 1, 0, 0);
    expired.item.expires = Some(1);
    state.inventory = vec![expired].into();
    db.save_character_state(slow, &state).unwrap();
    drop(db);

    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let mut slow_bot = world(&server, tls.clone(), "Slow").await;
    let mut fast_bot = world(&server, tls, "Fast").await;
    let writer = rusqlite::Connection::open(path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let selection = slow_bot.select_character(slow.0);
    tokio::pin!(selection);
    tokio::select! {
        result = &mut selection => panic!("slow character entered before its expiry log: {result:?}"),
        () = wait_for_storage_retry(&server) => {}
    }
    timeout(Duration::from_secs(2), async {
        let entry = fast_bot.select_character(fast.0).await.unwrap();
        assert_eq!(entry.zone, 2);
        fast_bot.zone_ready(entry.zone).await.unwrap();
    })
    .await
    .expect("unrelated entry waited for the expiry log");
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(timeout(WAIT, selection).await.unwrap().unwrap().zone, 1);
    server.shutdown().await.unwrap();
}

// T-WAR-08 / T-WAR-13. Selection reads the committed payout when a grant is already in progress.
#[tokio::test]
async fn t_war_08_offline_payout_racing_entry_applies_once() {
    let release = reward_release_at(3);
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::ZERO;
    config.storage.task.max_write_retries = 8;
    seed(&config, &["Admin", "Recipient"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let recipient = prepare_fighter(&db, "Recipient", 1, 1, 0);
    let mut instance = reward_instance(WarPhase::Open, 1);
    instance.progress.reward_snapshot = Some(vec![cs_storage::WarReward {
        character: recipient,
        nation: 1,
        points: 6,
        money: 500,
        items: Vec::new(),
    }]);
    store_instance(&db, instance);
    drop(db);

    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let mut bot = world(&server, tls, "Recipient").await;
    assert!(command(&mut gm, "war winner 7 1").await.0);
    let writer = rusqlite::Connection::open(path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    wait_for_storage_retry(&server).await;
    let zone = {
        let selection = bot.select_character(recipient.0);
        tokio::pin!(selection);
        tokio::select! {
            result = &mut selection => panic!("recipient read before the in-flight reward: {result:?}"),
            () = sleep(Duration::from_millis(200)) => {}
        }
        writer.execute_batch("COMMIT").unwrap();
        let entry = timeout(WAIT, selection).await.unwrap().unwrap();
        assert!(
            entry
                .self_state
                .stats
                .iter()
                .any(|stat| stat.id == 80 && stat.value == 10)
        );
        entry.zone
    };
    let entry = timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
    assert_eq!(entry.inventory.unwrap().money, 500);
    let closed = war_row(&server, |row| row.state == WarPhase::Closed).await;
    assert_eq!(closed.progress.reward_cursor, 1);
    let saved = server
        .storage()
        .load_character(recipient)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            saved.state.standing.points,
            saved.state.money,
            saved.state.item_revision
        ),
        (10, 500, 1)
    );
    server.shutdown().await.unwrap();
}

// T-WAR-08. A GM winner closes, the minimum is inclusive and the rule gets the sampled online flag.
#[tokio::test]
async fn t_war_08_gm_and_rewards_at_the_minimum_online_and_offline() {
    let release = reward_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Present", "Absent", "Short"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let gm = war_admin(&db);
    let present = prepare_fighter(&db, "Present", 1, 1, 0);
    let absent = prepare_fighter(&db, "Absent", 1, 1, 0);
    let short = prepare_fighter(&db, "Short", 1, 1, 0);
    let mut instance = reward_instance(WarPhase::Open, 1);
    for (id, duration) in [(present, 3), (absent, 3), (short, 2)] {
        instance.tallies.insert(
            id,
            cs_storage::WarTally {
                nation: 1,
                seconds: duration,
                ..Default::default()
            },
        );
    }
    store_instance(&db, instance);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let (mut bot, _) = enter(&server, tls, "Present", present).await;
    assert!(command(&mut gm, "war winner 7 1").await.0);
    next(&mut bot, |msg| matches!(msg, S::WarState(state) if state.state == p::WarPhase::Closing && state.winner == Some(1))).await;
    next(&mut bot, |msg| matches!(msg, S::InventoryUpdate(update) if update.reason == p::InventoryReason::War && update.money == Some(1000))).await;
    let closed = war_row(&server, |row| row.state == WarPhase::Closed).await;
    assert_eq!(closed.progress.reward_cursor, 2);
    for (id, points, money) in [(present, 10, 1000), (absent, 10, 500), (short, 4, 0)] {
        let saved = server
            .storage()
            .load_character(id)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!((saved.state.standing.points, saved.state.money), (points, money));
    }
    server.shutdown().await.unwrap();
}

// T-WAR-08 / T-WAR-13. Start exactly at the durable boundary after the first payout.
#[tokio::test]
async fn t_war_08_restart_uses_the_original_reward_snapshot_and_cursor() {
    let release = reward_release();
    let (_work, _, config, _) = fixture(&release);
    seed(&config, &["First", "Second"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let first = prepare_fighter(&db, "First", 1, 1, 0);
    let second = prepare_fighter(&db, "Second", 1, 1, 0);
    let mut instance = reward_instance(WarPhase::Closing, 1);
    instance.winner = Some(1);
    instance.progress.decided_by = Some("gm".into());
    instance.progress.reward_snapshot = Some(vec![
        cs_storage::WarReward {
            character: first,
            nation: 1,
            points: 1,
            money: 25,
            items: Vec::new(),
        },
        cs_storage::WarReward {
            character: second,
            nation: 1,
            points: 2,
            money: 75,
            items: Vec::new(),
        },
    ]);
    let mut commit = store_instance(&db, instance);
    let mut standing = db.load_character(first).unwrap().unwrap().state.standing;
    let previous_points = standing.points;
    standing.points += 1;
    standing.points_month += 1;
    commit.instance.progress.reward_cursor = 1;
    commit.payout = Some(cs_storage::WarPayout {
        pending: None,
        character: first,
        previous_points,
        clan_change: None,
        title_changed: false,
        previous_revision: 0,
        standing,
        money: 25,
        inventory: None,
        requires_absent: Vec::new(),
    });
    db.commit_war(&commit).unwrap();
    db.commit_war(&commit).unwrap();
    drop(db);

    for _ in 0..2 {
        let server = Server::start(config.clone()).await.unwrap();
        assert_eq!(
            war_row(&server, |row| row.state == WarPhase::Closed)
                .await
                .progress
                .reward_cursor,
            2
        );
        for (id, points, money) in [(first, 5, 25), (second, 6, 75)] {
            let saved = server
                .storage()
                .load_character(id)
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            assert_eq!((saved.state.standing.points, saved.state.money), (points, money));
        }
        server.shutdown().await.unwrap();
    }
}

// T-WAR-09. Realm-month reset, initial owner stats and live standing updates.
#[tokio::test]
async fn t_war_09_month_reset_and_standing_wire_projection() {
    let release = reward_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Citizen"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let gm = war_admin(&db);
    let citizen = prepare_fighter(&db, "Citizen", 1, 2, 0);
    db.reset_war_month(WORLD, 1).unwrap();
    let mut initial = db.load_character(citizen).unwrap().unwrap().state;
    initial.standing.title = 2;
    initial.standing.standing_flags = 1;
    db.save_character_state(citizen, &initial).unwrap();
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let mut bot = world(&server, tls, "Citizen").await;
    let entry = bot.select_character(citizen.0).await.unwrap();
    assert!(
        entry
            .self_state
            .stats
            .iter()
            .any(|stat| stat.id == 80 && stat.value == 4)
    );
    assert!(
        entry
            .self_state
            .stats
            .iter()
            .any(|stat| stat.id == 81 && stat.value == 0)
    );
    bot.send(C::ZoneReady(p::ZoneReady { zone: entry.zone })).unwrap();
    next(&mut bot, |message| {
        matches!(message, S::EntityStanding(view)
        if view.id == entry.entity && view.standing == (p::Standing { title: 2, flags: 1 }))
    })
    .await;
    next(&mut bot, |message| matches!(message, S::ZoneEntered(_))).await;
    next(&mut admin, |message| {
        matches!(message, S::EntitySpawn(spawn)
        if spawn.id == entry.entity && spawn.standing == Some(p::Standing { title: 2, flags: 1 }))
    })
    .await;
    admin.gm_command("title Citizen 5").unwrap();
    next(&mut bot, |message| matches!(message, S::EntityStanding(view) if view.id == entry.entity && view.standing.title == 5)).await;
    next(&mut admin, |message| {
        matches!(message, S::EntityStanding(view)
        if view.id == entry.entity && view.standing == (p::Standing {title: 5, flags: 1}))
    })
    .await;
    next(&mut admin, |msg| matches!(msg, S::GmResult(reply) if reply.ok)).await;
    let saved = server
        .storage()
        .load_character(citizen)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            saved.state.standing.points,
            saved.state.standing.points_month,
            saved.state.standing.title
        ),
        (4, 0, 5)
    );
    server.shutdown().await.unwrap();
}

/// WAR-012: an open war counts the players in its zones every `count_interval` and sends
/// `WarCounts` to them only when `show_counts`.
#[tokio::test]
async fn war_012_periodic_counts_sent_only_when_shown() {
    let profile = r#"
[[war]]
id = 7
name = "war.example"
kind = "event"
zones = [2]
nations = [1]
max_minutes = 5
show_counts = true
count_interval = 1.0
closing = [{ at = 0, action = "end" }]

[[war]]
id = 8
name = "war.overlap"
kind = "event"
zones = [1]
nations = [1]
max_minutes = 5
count_interval = 1.0
closing = [{ at = 0, action = "end" }]
"#;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", profile)),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "Shown", "Hidden"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let shown = prepare_fighter(&db, "Shown", 1, 2, 0);
    let hidden = prepare_fighter(&db, "Hidden", 1, 1, 0);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut shown, _) = enter(&server, tls.clone(), "Shown", shown).await;
    let (mut hidden, _) = enter(&server, tls, "Hidden", hidden).await;

    // The hidden war opens first, so its first count is taken before the shown war's.
    assert_eq!(command(&mut gm, "war open 8").await, (true, "war 8 open".into()));
    assert_eq!(command(&mut gm, "war open 7").await, (true, "war 7 open".into()));
    let counts = |bot: &'static str| {
        move |message: &S| {
            if let S::WarCounts(_) = message {
                assert_eq!(bot, "shown", "{message:?}");
                return true;
            }
            false
        }
    };
    let mut taken = Vec::new();
    for _ in 0..2 {
        let S::WarCounts(message) = next(&mut shown, counts("shown")).await else {
            unreachable!()
        };
        taken.push(std::time::Instant::now());
        assert_eq!(
            (message.war, message.zone, message.counts),
            // The administrator stands in zone 2 as well.
            (
                7,
                2,
                vec![p::NationCount {
                    nation: 1,
                    players: 2
                }]
            )
        );
    }
    // One count per interval, not one per war tick (250 ms); half an interval allows for jitter.
    assert!(taken[1] - taken[0] >= Duration::from_millis(500));
    // The hidden war has counted its zone by now, and sent nothing.
    hidden
        .send(C::WarInfoRequest(p::WarInfoRequest { war: 8 }))
        .unwrap();
    next(&mut hidden, |message| {
        counts("hidden")(message) || matches!(message, S::WarScore(score) if score.war == 8)
    })
    .await;
    server.shutdown().await.unwrap();
}

/// Zone 1 is nation 1's home with a nation-home area at (20, 4); nation 2's home area is at
/// (10, 4) in zone 2. `war` is the war part, `respawn` the respawn part.
fn home_release(war: &str, respawn: &str) -> BuiltRelease {
    // Zone 3, a copy of zone 2, is for a war whose zones touch neither.
    let rows = crate::zone_rows().replace("id = 1\n", "id = 1\nhome_nation = 1\n")
        + "\n[[row]]\nid = 3\nname = \"zone.synthetic_second.name\"\nlabel = \"zone.synthetic_second.label\"\nzone = \"zones/synthetic.cszone\"\nenvironment = \"environment/synthetic.csenv\"\nserver = \"zones/synthetic-second.cszsrv\"\n";
    build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','war','respawn']",
            ),
            ("profile/war.toml", war),
            ("profile/respawn.toml", respawn),
            ("zones/synthetic.cszsrv", WARPS),
            (
                "tables/nation_homes.toml",
                "[[row]]\nid=1\nnation=1\nzone=1\narea=[20,4,20,4]\nheading=0\n[[row]]\nid=2\nnation=2\nzone=2\narea=[10,4,10,4]\nheading=0",
            ),
        ]),
        ..Default::default()
    })
}

async fn respawn_point(gm: &mut Bot, bot: &mut Bot, name: &str, entity: p::EntityId) -> (u16, [f32; 2]) {
    assert!(command(gm, &format!("kill {name}")).await.0);
    next(bot, |msg| matches!(msg, S::Death(death) if death.id == entity)).await;
    bot.respawn_request().unwrap();
    match next(bot, |msg| matches!(msg, S::Respawn(_) | S::ZoneChange(_))).await {
        S::Respawn(point) => (point.zone, [point.position[0], point.position[2]]),
        S::ZoneChange(change) => (change.zone, [change.position[0], change.position[2]]),
        _ => unreachable!(),
    }
}

/// WAR-005: the `invaded_home` respawn source places a player dying in its own home at that
/// home's nation-home area while an open `nation` war has a crossing into it, and otherwise
/// falls through to the next source.
#[tokio::test]
async fn war_005_invaded_home_respawn_with_and_without_an_open_crossing() {
    let war = r#"
[[war]]
id = 7
name = "war.example"
kind = "nation"
zones = [2]
nations = [1, 2]
crossings = [{ home = 1, opens_on = "open" }]
closing = [{ at = 0, action = "end" }]

[[war]]
id = 8
name = "war.overlap"
kind = "nation"
zones = [2]
nations = [1, 2]
crossings = [{ home = 1, opens_on = "victory" }]
closing = [{ at = 0, action = "end" }]
"#;
    let release = home_release(war, "sources = ['invaded_home', 'start']\n");
    let (_work, _, mut config, tls) = fixture(&release);
    config.limits.rate_gm_burst = 32;
    seed(&config, &["Admin", "Defender", "Raider"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    db.set_gm_level(
        db.get_account_by_name("Admin").unwrap().unwrap().id,
        GmLevel::Administrator,
    )
    .unwrap();
    let admin = prepare_fighter(&db, "Admin", 1, 1, 0);
    let defender = prepare_fighter(&db, "Defender", 1, 1, 0);
    let raider = prepare_fighter(&db, "Raider", 2, 1, 0);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut defender, defender_entry) = enter(&server, tls.clone(), "Defender", defender).await;
    let (mut raider, raider_entry) = enter(&server, tls, "Raider", raider).await;
    let start = (1, [4.0, 4.0]);
    let invaded = (1, [20.0, 4.0]);

    // No war: the next source, the zone start.
    assert_eq!(
        respawn_point(&mut gm, &mut defender, "Defender", defender_entry.entity).await,
        start
    );
    // A nation war whose crossing into this home is not open (no victory yet).
    assert_eq!(command(&mut gm, "war open 8").await, (true, "war 8 open".into()));
    assert_eq!(
        respawn_point(&mut gm, &mut defender, "Defender", defender_entry.entity).await,
        start
    );
    assert!(command(&mut gm, "war end 8").await.0);
    // An open crossing into the home: its nation-home area, for its own nation only.
    assert_eq!(command(&mut gm, "war open 7").await, (true, "war 7 open".into()));
    assert_eq!(
        respawn_point(&mut gm, &mut defender, "Defender", defender_entry.entity).await,
        invaded
    );
    assert_eq!(
        respawn_point(&mut gm, &mut raider, "Raider", raider_entry.entity).await,
        start
    );
    server.shutdown().await.unwrap();
}

/// WAR-014: banishing sends home the players in the war's zones and those in an enemy home
/// with no open crossing of another running war; players at home or covered by such a crossing
/// stay.
#[tokio::test]
async fn war_014_banish_from_enemy_home_with_and_without_another_crossing() {
    let war = r#"
[[war]]
id = 7
name = "war.example"
kind = "nation"
zones = [2]
nations = [1, 2]
closing = [{ at = 0, action = "banish" }, { at = 0, action = "end" }]

[[war]]
id = 8
name = "war.overlap"
kind = "nation"
zones = [3]
nations = [1, 2]
crossings = [{ home = 1, opens_on = "open" }]
closing = [{ at = 0, action = "end" }]
"#;
    let release = home_release(war, "sources = ['start']\n");
    let (_work, _, mut config, tls) = fixture(&release);
    config.limits.rate_gm_burst = 32;
    seed(&config, &["Admin", "Fighter", "Native", "Raider"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    db.set_gm_level(
        db.get_account_by_name("Admin").unwrap().unwrap().id,
        GmLevel::Administrator,
    )
    .unwrap();
    let admin = prepare_fighter(&db, "Admin", 1, 1, 0);
    let fighter = prepare_fighter(&db, "Fighter", 1, 2, 0);
    let native = prepare_fighter(&db, "Native", 1, 1, 0);
    let raider = prepare_fighter(&db, "Raider", 2, 1, 0);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut native, native_entry) = enter(&server, tls.clone(), "Native", native).await;
    let (mut raider, raider_entry) = enter(&server, tls.clone(), "Raider", raider).await;
    let moved = |message: &S| matches!(message, S::ZoneChange(_) | S::Teleport(_));
    let closed = |message: &S| matches!(message, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Closed);

    // Another running war's open crossing into the enemy home keeps the raider there.
    assert_eq!(command(&mut gm, "war open 8").await, (true, "war 8 open".into()));
    assert_eq!(command(&mut gm, "war open 7").await, (true, "war 7 open".into()));
    // Entering a war zone with no open war sends a player home (WAR-022), so it enters now.
    let (mut fighter, fighter_entry) = enter(&server, tls.clone(), "Fighter", fighter).await;
    assert_eq!(fighter_entry.zone, 2);
    assert!(command(&mut gm, "war close 7").await.0);
    let S::ZoneChange(home) = next(&mut fighter, |msg| matches!(msg, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!((home.zone, home.position[0], home.position[2]), (1, 20.0, 4.0));
    fighter.zone_ready(1).await.unwrap();
    for (bot, entity) in [
        (&mut raider, raider_entry.entity),
        (&mut native, native_entry.entity),
    ] {
        next(bot, closed).await;
        zone_barrier(bot, entity, moved).await;
    }

    // Without it the raider is sent to its own home; the native and the fighter stay.
    assert!(command(&mut gm, "war end 8").await.0);
    assert_eq!(command(&mut gm, "war open 7").await, (true, "war 7 open".into()));
    assert!(command(&mut gm, "war close 7").await.0);
    let S::ZoneChange(home) = next(&mut raider, |msg| matches!(msg, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!((home.zone, home.position[0], home.position[2]), (2, 10.0, 4.0));
    for bot in [&mut native, &mut fighter] {
        next(bot, closed).await;
    }
    zone_barrier(&mut native, native_entry.entity, moved).await;
    session_barrier(&mut fighter, moved).await;
    server.shutdown().await.unwrap();
}

const WAR_RULES: &str = r#"
return {
    skill_check = function(caster, skill)
        if caster.war and caster.war.id == 7 and caster.war.state == "open" and skill.id ~= 2 then
            return {kind = "not_allowed"}
        end
        return {kind = "ok"}
    end,
    death_penalty = function(victim, killer, cause)
        if victim.war and victim.war.id == 7 then return 0 end
        return 5
    end,
}
"#;

/// WAR-045: a profile limits the skills allowed and waives the death penalty inside an open war
/// through the `war` field of the `skill_check` caster and `death_penalty` victim views.
#[tokio::test]
async fn war_045_profile_limits_skills_and_death_penalty_in_war() {
    let war = r#"
[[war]]
id = 7
name = "war.example"
kind = "nation"
zones = [2]
nations = [1]
closing = [{ at = 0, action = "end" }]
"#;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", war)),
        extra_files: BTreeMap::from([
            ("profile/rules/war_rules.luau", WAR_RULES),
            (
                "tables/skills.toml",
                "[[row]]\nid=1\nname='skill.first_class'\naim='self'\naffects='self'\ncast_time=2\n[[row]]\nid=2\nname='skill.gm'\naim='self'\naffects='self'\ncast_time=2",
            ),
            (
                "tables/levels.toml",
                "[[row]]\nlevel=1\nexperience=100\n[[row]]\nlevel=2\nexperience=200",
            ),
        ]),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    config.limits.rate_gm_burst = 32;
    seed(&config, &["Admin", "Outsider", "Soldier"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let ids = [("Outsider", 1), ("Soldier", 2)].map(|(name, zone)| {
        let id = prepare_fighter(&db, name, 1, zone, 0);
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.experience = 50;
        db.save_character_state(id, &state).unwrap();
        id
    });
    drop(db);
    let server = Server::start(config.clone()).await.unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut outsider, outsider_entry) = enter(&server, tls.clone(), "Outsider", ids[0]).await;
    assert_eq!(command(&mut gm, "war open 7").await, (true, "war 7 open".into()));
    // Entering a war zone with no open war sends a player home (WAR-022), so it enters now.
    let (mut soldier, soldier_entry) = enter(&server, tls, "Soldier", ids[1]).await;
    assert_eq!(soldier_entry.zone, 2);

    let cast = |bot: &Bot, seq: u16, skill: u32| {
        bot.skill_cast(p::SkillCast {
            seq,
            skill,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    };
    let started_or_failed = |seq: u16| {
        move |message: &S| match message {
            S::SkillCastStart(start) => start.seq == Some(seq),
            S::SkillFailed(failure) => failure.seq == Some(seq),
            _ => false,
        }
    };
    // Outside the war every skill passes the check; inside it only skill 2 does.
    cast(&outsider, 1, 1);
    assert!(matches!(
        next(&mut outsider, started_or_failed(1)).await,
        S::SkillCastStart(start) if start.skill == 1
    ));
    cast(&soldier, 1, 1);
    assert!(matches!(
        next(&mut soldier, started_or_failed(1)).await,
        S::SkillFailed(failure) if (failure.skill, failure.code) == (1, p::SkillCode::NotAllowed)
    ));
    cast(&soldier, 2, 2);
    assert!(matches!(
        next(&mut soldier, started_or_failed(2)).await,
        S::SkillCastStart(start) if start.skill == 2
    ));

    // Death inside the war costs no experience; outside it costs 5. `kill` finds a player in
    // the GM's zone, so the GM (in zone 2) moves to zone 1 for the second.
    assert!(command(&mut gm, "kill Soldier").await.0);
    next(
        &mut soldier,
        |msg| matches!(msg, S::Death(death) if death.id == soldier_entry.entity),
    )
    .await;
    gm.gm_command("zone 1").unwrap();
    let (mut moved, mut replied) = (false, false);
    while !(moved && replied) {
        match next(&mut gm, |msg| matches!(msg, S::ZoneChange(_) | S::GmResult(_))).await {
            S::ZoneChange(change) => moved = change.zone == 1,
            S::GmResult(reply) => replied = reply.ok,
            _ => unreachable!(),
        }
    }
    timeout(WAIT, gm.zone_ready(1)).await.unwrap().unwrap();
    assert!(command(&mut gm, "kill Outsider").await.0);
    next(
        &mut outsider,
        |msg| matches!(msg, S::Death(death) if death.id == outsider_entry.entity),
    )
    .await;
    drop((outsider, soldier));
    server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let lost = ids.map(|id| {
        let state = db.load_character(id).unwrap().unwrap().state;
        (state.experience, state.last_death_loss)
    });
    assert_eq!(lost, [(45, 5), (50, 0)]);
}

#[path = "war_a3.rs"]
mod wave_a3;

#[path = "war_switch_open.rs"]
mod switch_open;

#[path = "war_waves.rs"]
mod wave_a4;

#[cfg(feature = "test-hooks")]
#[path = "war_script/mod.rs"]
pub(crate) mod scripted;
