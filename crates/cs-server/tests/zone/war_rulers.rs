//! T-WAR-11 over actual login, zone and world sockets.

use super::*;
use p::{
    ElectionOp as Election, ImpeachRequestOp as Impeach, MapVoteRequestOp as Map, RulerCommandKind as King,
    TreasuryOp as Treasury, WkcCode as Code,
};

const NOW: i64 = 1_767_225_600;
const HOUR: i64 = 3600;
const PURSE: u64 = 100_000;
const NAMES: [&str; 12] = [
    "Alice", "Bobby", "Cedar", "Daisy", "Elias", "Flora", "Grace", "Hazel", "Isaac", "Jared", "Karin", "Liam",
];

fn release() -> BuiltRelease {
    let profile = r#"
[ruler]
title = 9
nominate_hours = 1
election_hours = 1
senators = 3
nominees = 2
plan_max = 16
vote_min_level = 3
impeach_cost = 5
senate_hours = 1
public_hours = 1
reelect_after_hours = 1
event_minutes = 1
weather_minutes = 1
weathers = [7]
item = 2002
map_vote_ranking = 1
map_vote = { war = 7, zones = [1, 2], opens = 0, closes = 43200 }
[[war]]
id = 7
name = "war.test"
nations = [1, 2]
zones = [2]
closing = [{ at = 0, action = "end" }]
notices = { ruler_elected = "war.elected", prize = "war.prize", royal_order = "war.order" }
"#;
    let manifest = r#"
name = "synthetic"
version = "1.0.0"
profile_api = "1.0"
[parts]
values = ["looks", "war", "items"]
"#;
    let items = r#"
[[row]]
id=1001
name="item.test_blade"
category="weapon"
slots=[0]
[[row]]
id=2001
name="item.test_supply"
category="other"
stack_max=1000
[[row]]
id=2002
name="item.test_ruler"
category="armour"
slots=[2]
durability_max=200
"#;
    let npcs = r#"
[[row]]
id=7
kind="npc"
[[row]]
id=8
kind="npc"
[[row]]
id=9
kind="npc"
[[row]]
id=10
kind="npc"
"#;
    let spawn = r#"
format=1
start={position=[4,0,4],heading=0}
[[spawn]]
template=7
position=[4,0,5]
[[spawn]]
template=8
position=[4,0,6]
[[spawn]]
template=9
position=[4,0,7]
[[spawn]]
template=10
position=[5,0,4]
"#;
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", profile)),
        zone_rows: Some(crate::zone_rows().replace("id = 1", "id = 1\nhome_nation = 1\ntax_nation = 1")),
        extra_files: BTreeMap::from([
            ("profile/profile.toml", manifest),
            (
                "tables/nations.toml",
                "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'\n[[row]]\nid=3\nname='nation.three'",
            ),
            ("tables/items.toml", items),
            (
                "profile/items.toml",
                "[inventory]\nmoney_max=100000\n[npc]\nwindow_range=5",
            ),
            (
                "tables/inventory_areas.toml",
                "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
            ),
            ("tables/npc_templates.toml", npcs),
            (
                "tables/npc_combat.csv",
                "id,hp_max,feature,shop,menu,talk\n7,20,election,,,auto\n8,20,treasury,,,auto\n9,20,,,1,auto\n10,20,,1,,auto\n",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='vote',action='map_vote'}]",
            ),
            ("tables/shops.toml", "[[row]]\nid=1\n"),
            (
                "tables/shop_items.toml",
                "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
            ),
            (
                "tables/rankings.toml",
                "[[row]]\nid=1\nsubject='character'\nscore='level'\npartition='nation'\nevery=1\nsize=20\n",
            ),
            ("zones/synthetic.cszsrv", spawn),
            (
                "profile/rules/rulers.luau",
                r#"
return {
    senator = function(_) return 1 end,
    ruler_command_cost = function(command, rate, amount)
        if command == "coin_event" then assert(rate == 2); return 2 end
        if command == "exp_event" then assert(rate == 10); return 3 end
        if command == "prize" then assert(amount > 0); return 4 end
        if command == "weather" then return 5 end
        if command == "royal_order" then return 6 end
        return 0
    end,
    map_voter = function(character, place)
        return place ~= nil and character.name ~= "Liam"
    end,
    shop_tax = function(character, shop, tax)
        assert(tax.kind == "nation");
        return tax.rate
    end,
}
"#,
            ),
        ]),
        ..Default::default()
    })
}

async fn send(bot: &mut Bot, request: C, accept: impl Fn(&S) -> bool) -> S {
    bot.send(request).unwrap();
    next(bot, accept).await
}

async fn elect(
    bot: &mut Bot,
    npc: u32,
    op: Election,
    name: Option<&str>,
    text: Option<&str>,
    code: Code,
) -> p::ElectionReply {
    let S::ElectionReply(reply) = send(
        bot,
        C::ElectionRequest(p::ElectionRequest {
            npc,
            op,
            name: name.map(str::to_owned),
            text: text.map(str::to_owned),
        }),
        |msg| matches!(msg, S::ElectionReply(row) if row.op == op),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn impeach(
    bot: &mut Bot,
    npc: Option<u32>,
    op: Impeach,
    vote: Option<bool>,
    code: Code,
) -> p::ImpeachReply {
    let S::ImpeachReply(reply) = send(
        bot,
        C::ImpeachRequest(p::ImpeachRequest {
            npc,
            op,
            in_favour: vote,
        }),
        |msg| matches!(msg, S::ImpeachReply(row) if row.op != p::ImpeachReplyOp::Prompt),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn treasury(
    bot: &mut Bot,
    npc: u32,
    op: Treasury,
    rate: Option<u8>,
    text: Option<&str>,
    code: Code,
) -> p::TreasuryReply {
    let S::TreasuryReply(reply) = send(
        bot,
        C::TreasuryRequest(p::TreasuryRequest {
            npc,
            op,
            rate,
            text: text.map(str::to_owned),
        }),
        |msg| matches!(msg, S::TreasuryReply(row) if row.op == op),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn king(bot: &mut Bot, request: p::RulerCommand, code: Code) {
    let command = request.command;
    let S::RulerCommandResult(reply) = send(
        bot,
        C::RulerCommand(request),
        |msg| matches!(msg, S::RulerCommandResult(reply) if reply.command == command),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
}

fn order(command: King) -> p::RulerCommand {
    p::RulerCommand {
        command,
        rate: None,
        amount: None,
        weather: None,
        name: None,
        text: None,
    }
}

async fn open(bot: &mut Bot, npc: u32, window: p::RulerWindow) -> p::RulerOpen {
    bot.interact(npc).unwrap();
    let S::RulerOpen(open) = next(
        bot,
        |msg| matches!(msg, S::RulerOpen(row) if row.window == window),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(open.npc, npc);
    open
}

async fn map(bot: &mut Bot, npc: u32, op: Map, zone: Option<u16>, code: Code) -> p::MapVoteReply {
    let expected = match op {
        Map::Time => p::MapVoteReplyOp::Time,
        Map::Maps => p::MapVoteReplyOp::Maps,
        Map::Vote => p::MapVoteReplyOp::Vote,
    };
    let S::MapVoteReply(reply) = send(
        bot,
        C::MapVoteRequest(p::MapVoteRequest { npc, op, zone }),
        |msg| matches!(msg, S::MapVoteReply(row) if row.op == expected),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn open_map_window(bot: &mut Bot, npc: u32) {
    bot.interact(npc).unwrap();
    next(bot, |msg| matches!(msg, S::NpcMenu(row) if row.npc == npc)).await;
    bot.npc_menu_choice(npc, 1, 0).unwrap();
    next(
        bot,
        |msg| matches!(msg, S::MapVoteReply(row) if row.op == p::MapVoteReplyOp::Open && row.code == Code::Ok),
    )
    .await;
}

async fn assert_map_opening(gm: &mut Bot, watcher: &mut Bot, server: &Server, zone: u16) {
    let (ok, reply) = command(gm, "war open 7").await;
    assert!(ok, "{reply}");
    let S::WarState(state) = next(
        watcher,
        |msg| matches!(msg, S::WarState(row) if row.war == 7 && row.state == p::WarPhase::Open),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(state.zones, [zone]);
    let (ok, reply) = command(gm, "war close 7").await;
    assert!(ok, "{reply}");
    war_row(server, |row| row.war == 7 && row.state == WarPhase::Closed).await;
}

fn voted_zone_release(map_vote: &str) -> BuiltRelease {
    let mut zones = crate::zone_rows().replace("id = 1\n", "id = 1\nhome_nation = 1\n");
    let (_, candidate) = zones.rsplit_once("[[row]]").unwrap();
    let candidate = candidate.to_owned();
    for zone in [3, 4] {
        zones.push_str("\n[[row]]");
        zones.push_str(&candidate.replace("id = 2", &format!("id = {zone}")));
    }
    let mut home = String::from(
        "format=1\nstart={position=[4,0,4],heading=0}\n[[spawn]]\ntemplate=9\nposition=[4,0,5]\n",
    );
    for (zone, x) in [(2, 4), (3, 8), (4, 12)] {
        use std::fmt::Write as _;
        write!(
            home,
            "\n[[warp]]\nid={zone}\ntrigger={{circle=[{x}.4,4.0,0.15]}}\nto_zone={zone}\nto_position=[16,0.875,16]\n"
        )
        .unwrap();
    }
    let profile = format!(
        r#"
[ruler]
{map_vote}
[[war]]
id = 7
name = "war.test"
nations = [1, 2]
zones = [2, 3]
hostility = 1
closing = [{{ at = 0, action = "banish" }}, {{ at = 0, action = "end" }}]
"#
    );
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", &profile)),
        zone_rows: Some(zones),
        extra_files: BTreeMap::from([
            ("zones/synthetic.cszsrv", home.as_str()),
            (
                "zones/synthetic-second.cszsrv",
                "format=1\nstart={position=[16,0.875,16],heading=0}\n[[spawn]]\ntemplate=11\nposition=[16,0.875,16]\nwar=7",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=9\nkind='npc'\n[[row]]\nid=10\nkind='npc'\n[[row]]\nid=11\nkind='npc'\n",
            ),
            (
                "tables/npc_combat.csv",
                "id,hp_max,menu,talk\n9,20,1,auto\n10,20,,none\n11,20,,none\n",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='vote',action='map_vote'}]",
            ),
            ("tables/hostility.toml", "[[row]]\nid=1\nplayers='other_nation'\n"),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,nation,points\n1,7,1,monument,2,1,2\n2,7,2,monument,3,2,3\n",
            ),
            ("tables/war_waves.csv", "id,war,at,template,x,z\n1,7,0,10,16,16\n"),
            (
                "profile/rules/map_vote.luau",
                r#"
return {
    map_voter = function() return true end,
    zone_flags = function(character) return if character.war then 1 else 0 end,
}
"#,
            ),
        ]),
        ..Default::default()
    })
}

async fn assert_candidate_warp(bot: &mut Bot, x: f32, zone: u16, open: bool) {
    bot.move_input(input([x, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    assert!(matches!(
        next(bot, |msg| matches!(msg, S::ZoneChange(_) | S::SystemMessage(_))).await,
        S::ZoneChange(change) if change.zone == zone
    ));
    let entry = timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
    assert_eq!(entry.entities.iter().any(|npc| npc.template == 11), open);
    let rules = entry.rules.unwrap();
    assert_eq!(rules.hostility, open.then_some(1));
    assert_eq!(rules.flags, u32::from(open) << 16);
}

#[tokio::test]
async fn t_war_11_q1191_effective_zones_govern_state_objectives_and_spawns() {
    let release = voted_zone_release("map_vote = { war = 7, zones = [2, 3, 4], opens = 0, closes = 43200 }");
    let (_work, _, mut config, tls) = fixture(&release);
    let clock = config.war.set_clock_for_test(NOW);
    config.login.password_hash.memory_kib = 1024;
    seed(
        &config,
        &[
            "Admin",
            "Default",
            "Ballot",
            "Spare",
            "ToDefault",
            "ToBallot",
            "ToSpare",
            "IntoWar",
            "Late",
        ],
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let gm = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(gm.id, GmLevel::Administrator).unwrap();
    let gm = setup(&db, "Admin", "Admin", 1, [4.0, 0.0, 4.0]);
    let default = setup(&db, "Default", "Default", 2, [16.0, 0.875, 16.0]);
    let ballot = setup(&db, "Ballot", "Ballot", 3, [16.0, 0.875, 16.0]);
    let spare = setup(&db, "Spare", "Spare", 4, [16.0, 0.875, 16.0]);
    let to_default = setup(&db, "ToDefault", "ToDefault", 1, [4.0, 0.0, 4.0]);
    let to_ballot = setup(&db, "ToBallot", "ToBallot", 1, [8.0, 0.0, 4.0]);
    let to_spare = setup(&db, "ToSpare", "ToSpare", 1, [12.0, 0.0, 4.0]);
    let into_war = setup(&db, "IntoWar", "IntoWar", 1, [8.0, 0.0, 4.0]);
    let late = setup(&db, "Late", "Late", 3, [16.0, 0.875, 16.0]);
    drop(db);

    let server = Server::start(config.clone()).await.unwrap();
    let (mut gm_bot, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let mut voter = world(&server, tls.clone(), "Default").await;
    let entry = voter.select_character(default.0).await.unwrap();
    assert_eq!(entry.zone, 1);
    let home = voter.zone_ready(1).await.unwrap();
    let npc = home.entities.iter().find(|npc| npc.template == 9).unwrap().id;
    let (mut on_ballot, entry) = enter(&server, tls.clone(), "Ballot", ballot).await;
    assert_eq!(entry.zone, 3);
    let (_on_spare, entry) = enter(&server, tls.clone(), "Spare", spare).await;
    assert_eq!(entry.zone, 4);
    let (mut to_ballot_bot, _) = enter(&server, tls.clone(), "ToBallot", to_ballot).await;
    let (mut to_spare_bot, _) = enter(&server, tls.clone(), "ToSpare", to_spare).await;
    assert_candidate_warp(&mut to_ballot_bot, 8.4, 3, false).await;
    assert_candidate_warp(&mut to_spare_bot, 12.4, 4, false).await;

    voter
        .move_input(input([4.4, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    assert!(matches!(
        next(&mut voter, |msg| matches!(msg, S::ZoneChange(_) | S::SystemMessage(_))).await,
        S::SystemMessage(message) if message.text == "war.entry.not_open"
    ));
    open_map_window(&mut voter, npc).await;
    assert_eq!(
        map(&mut voter, npc, Map::Vote, Some(3), Code::Ok).await.voted,
        Some(3)
    );
    clock.set(NOW + 12 * HOUR);
    map(&mut voter, npc, Map::Vote, Some(3), Code::NotOpen).await;

    assert!(command(&mut gm_bot, "war open 7").await.0);
    assert!(matches!(
        next(&mut on_ballot, |msg| matches!(msg, S::WarState(row) if row.state == p::WarPhase::Open)).await,
        S::WarState(state) if state.zones == [3]
    ));
    assert!(matches!(
        next(&mut on_ballot, |msg| matches!(msg, S::ZoneRules(_))).await,
        S::ZoneRules(rules) if rules.zone == 3 && rules.hostility == Some(1) && rules.flags == 1 << 16
    ));
    assert!(matches!(
        next(&mut on_ballot, |msg| matches!(msg, S::WarObjectives(_))).await,
        S::WarObjectives(row) if row.owners == [p::ObjectiveOwner { index: 2, owner: 2 }]
    ));
    let (mut to_default_bot, _) = enter(&server, tls.clone(), "ToDefault", to_default).await;
    assert_candidate_warp(&mut to_default_bot, 4.4, 2, false).await;
    let (mut into_war_bot, _) = enter(&server, tls.clone(), "IntoWar", into_war).await;
    assert_candidate_warp(&mut into_war_bot, 8.4, 3, true).await;
    assert!(command(&mut gm_bot, "war waves 7").await.0);
    next(
        &mut on_ballot,
        |msg| matches!(msg, S::EntitySpawn(npc) if npc.template == 10),
    )
    .await;

    assert!(command(&mut gm_bot, "war close 7").await.0);
    assert!(
        matches!(next(&mut on_ballot, |msg| matches!(msg, S::ZoneChange(_))).await,
        S::ZoneChange(change) if change.zone == 1)
    );
    on_ballot.zone_ready(1).await.unwrap();
    war_row(&server, |row| row.war == 7 && row.state == WarPhase::Closed).await;
    server.shutdown().await.unwrap();

    clock.set(NOW + 13 * HOUR);
    let server = Server::start(config).await.unwrap();
    let (mut gm_bot, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let (mut previous, entry) = enter(&server, tls.clone(), "ToDefault", to_default).await;
    assert_eq!(entry.zone, 2);
    let (_, entry) = enter(&server, tls, "Late", late).await;
    assert_eq!(entry.zone, 1);
    assert_map_opening(&mut gm_bot, &mut previous, &server, 3).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1192_unconfigured_map_vote_refuses_open_and_keeps_default_zones() {
    let release = voted_zone_release("");
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(account.id, GmLevel::Administrator).unwrap();
    let admin = setup(&db, "Admin", "Admin", 1, [4.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Admin").await;
    bot.select_character(admin.0).await.unwrap();
    let entry = bot.zone_ready(1).await.unwrap();
    let npc = entry.entities.iter().find(|npc| npc.template == 9).unwrap().id;
    bot.interact(npc).unwrap();
    next(&mut bot, |msg| matches!(msg, S::NpcMenu(row) if row.npc == npc)).await;
    bot.npc_menu_choice(npc, 1, 0).unwrap();
    assert!(
        matches!(next(&mut bot, |msg| matches!(msg, S::MapVoteReply(_))).await,
        S::MapVoteReply(row) if row.op == p::MapVoteReplyOp::Open && row.code == Code::NotAllowed)
    );
    bot.gm_command("war open 7").unwrap();
    assert!(
        matches!(next(&mut bot, |msg| matches!(msg, S::WarState(_))).await,
        S::WarState(row) if row.state == p::WarPhase::Open && row.zones == [2, 3])
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_11_rulers_election_impeachment_treasury_and_map_vote() {
    use super::super::clans::{Fixture, seed_clan};
    let release = release();
    let people: Vec<_> = NAMES
        .into_iter()
        .map(|name| (name, 1, 1))
        .chain([
            ("Admin", 1, 1),
            ("Enemy", 2, 1),
            ("Guest", 3, 1),
            ("Observer", 1, 1),
        ])
        .collect();
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let mut clock = None;
    let fixture = Fixture::launch_release(
        &release,
        &people,
        |db, ids, path| {
            let sql = rusqlite::Connection::open(path).unwrap();
            for (index, clan) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                let clan = seed_clan(db, &[ids[index]], clan);
                sql.execute(
                    "UPDATE clans SET ranking=? WHERE id=?",
                    (u16::try_from(index + 1).unwrap(), clan),
                )
                .unwrap();
            }
            for (index, &id) in ids.iter().enumerate() {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.money = match index {
                    0 => PURSE,
                    1 => 0,
                    5 => 20_000,
                    _ => 100,
                };
                state.level = if index == 11 { 2 } else { 3 };
                if index == 2 {
                    state.inventory = (0..4)
                        .map(|slot| cs_storage::InventorySlot {
                            place: cs_storage::ItemPlace { area: 1, index: slot },
                            item: cs_storage::ItemInstance {
                                serial: 100 + u64::from(slot),
                                item: 1001,
                                count: 1,
                                durability: 0,
                                state: 0,
                                expires: None,
                                props: Vec::new(),
                            },
                        })
                        .collect::<Vec<_>>()
                        .into();
                }
                db.save_character_state(id, &state).unwrap();
            }
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
        },
        |config| {
            clock = Some(config.war.set_clock_for_test(NOW));
            config.war.election =
                Some(cs_server::config::ElectionSchedule::new("month", 8, "00:00").unwrap());
            config.limits.rate_war_burst = 100;
            config.limits.rate_gm_burst = 20;
            config.limits.rate_items_burst = 128;
        },
        Some(delay.clone()),
    )
    .await;
    let clock = clock.unwrap();
    let (mut gm, _) = fixture.enter("Admin", 12).await;
    let mut voters = Vec::new();
    let mut npcs = BTreeMap::new();
    for (index, name) in NAMES.into_iter().enumerate() {
        let mut voter = world(&fixture.server, fixture.tls.clone(), name).await;
        let entry = voter.select_character(fixture.ids[index].0).await.unwrap();
        let ready = voter.zone_ready(entry.zone).await.unwrap();
        for npc in ready
            .entities
            .iter()
            .filter(|npc| (7..=10).contains(&npc.template))
        {
            npcs.insert(npc.template, npc.id);
        }
        voters.push(voter);
    }
    let election = npcs[&7];
    let funds = npcs[&8];
    let map_npc = npcs[&9];
    let shop = npcs[&10];

    elect(
        &mut voters[0],
        election,
        Election::Nominees,
        None,
        None,
        Code::NotAllowed,
    )
    .await;
    for voter in &mut voters {
        open(voter, election, p::RulerWindow::Election).await;
    }
    let schedule = elect(&mut voters[0], election, Election::Schedule, None, None, Code::Ok).await;
    assert_eq!(schedule.starts, Some((NOW + 7 * 24 * HOUR) as u64));
    elect(
        &mut voters[0],
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::NotOpen,
    )
    .await;
    impeach(
        &mut voters[0],
        Some(election),
        Impeach::Propose,
        None,
        Code::NoRuler,
    )
    .await;
    let (ok, detail) = command(&mut gm, "election start 1").await;
    assert!(ok, "{detail}");
    elect(
        &mut voters[3],
        election,
        Election::Nominate,
        Some("Daisy"),
        None,
        Code::NotAllowed,
    )
    .await;
    elect(
        &mut voters[0],
        election,
        Election::Nominate,
        Some("Nobody"),
        None,
        Code::NotFound,
    )
    .await;
    elect(
        &mut voters[0],
        election,
        Election::Nominate,
        Some("Enemy"),
        None,
        Code::OtherNation,
    )
    .await;
    slowed_war_write(
        &delay,
        elect(
            &mut voters[0],
            election,
            Election::Nominate,
            Some("Alice"),
            None,
            Code::Ok,
        ),
    )
    .await;
    elect(
        &mut voters[0],
        election,
        Election::Nominate,
        Some("Cedar"),
        None,
        Code::Already,
    )
    .await;
    elect(
        &mut voters[1],
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::Already,
    )
    .await;
    elect(
        &mut voters[1],
        election,
        Election::Nominate,
        Some("Daisy"),
        None,
        Code::Ok,
    )
    .await;
    elect(
        &mut voters[2],
        election,
        Election::Nominate,
        Some("Cedar"),
        None,
        Code::Full,
    )
    .await;
    slowed_war_write(
        &delay,
        elect(&mut voters[3], election, Election::TurnDown, None, None, Code::Ok),
    )
    .await;
    elect(
        &mut voters[3],
        election,
        Election::TurnDown,
        None,
        None,
        Code::NotNominee,
    )
    .await;
    elect(
        &mut voters[2],
        election,
        Election::Nominate,
        Some("Cedar"),
        None,
        Code::Ok,
    )
    .await;
    elect(
        &mut voters[0],
        election,
        Election::PostPlan,
        None,
        Some("An oversized plan"),
        Code::TooLong,
    )
    .await;
    slowed_war_write(
        &delay,
        elect(
            &mut voters[0],
            election,
            Election::PostPlan,
            None,
            Some("First plan"),
            Code::Ok,
        ),
    )
    .await;
    elect(
        &mut voters[0],
        election,
        Election::PostPlan,
        None,
        Some("Better plan"),
        Code::Ok,
    )
    .await;
    let plan = elect(
        &mut voters[1],
        election,
        Election::Plan,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    assert_eq!(plan.text.as_deref(), Some("Better plan"));
    let list = elect(&mut voters[2], election, Election::Plans, None, None, Code::Ok).await;
    assert_eq!(
        list.nominees.into_iter().map(|row| row.name).collect::<Vec<_>>(),
        ["Alice", "Cedar"]
    );
    assert!(command(&mut gm, "election end 1").await.0);
    elect(
        &mut voters[0],
        election,
        Election::Vote,
        Some("Daisy"),
        None,
        Code::NotNominee,
    )
    .await;
    for (index, voter) in voters.iter_mut().enumerate() {
        let choice = if index < 6 { "Alice" } else { "Cedar" };
        let reply = elect(
            voter,
            election,
            Election::Vote,
            Some(choice),
            None,
            if index == 11 { Code::Level } else { Code::Ok },
        );
        if index == 0 {
            slowed_war_write(&delay, reply).await;
        } else {
            reply.await;
        }
    }
    elect(
        &mut voters[0],
        election,
        Election::Vote,
        Some("Cedar"),
        None,
        Code::Already,
    )
    .await;
    assert!(command(&mut gm, "election end 1").await.0);
    next(
        &mut voters[0],
        |msg| matches!(msg, S::Notice(row) if row.text.as_deref() == Some("war.elected")),
    )
    .await;

    let state = open(&mut voters[0], funds, p::RulerWindow::Treasury).await;
    assert!(state.is_ruler);
    assert_eq!(state.ruler.as_deref(), Some("Alice"));
    assert_eq!(state.fund, Some(0));
    assert!(
        open(&mut voters[3], funds, p::RulerWindow::Treasury)
            .await
            .fund
            .is_none()
    );
    treasury(&mut voters[3], funds, Treasury::Rate, None, None, Code::NotRuler).await;
    treasury(
        &mut voters[0],
        funds,
        Treasury::SetRate,
        Some(11),
        None,
        Code::Invalid,
    )
    .await;
    slowed_war_write(
        &delay,
        treasury(&mut voters[0], funds, Treasury::SetRate, Some(10), None, Code::Ok),
    )
    .await;
    next(
        &mut voters[0],
        |msg| matches!(msg, S::ZoneRules(row) if row.tax_percent == 10),
    )
    .await;
    slowed_war_write(
        &delay,
        treasury(
            &mut voters[0],
            funds,
            Treasury::WriteIntroduction,
            None,
            Some("Welcome"),
            Code::Ok,
        ),
    )
    .await;
    assert_eq!(
        treasury(
            &mut voters[0],
            funds,
            Treasury::Introduction,
            None,
            None,
            Code::Ok
        )
        .await
        .text
        .as_deref(),
        Some("Welcome")
    );
    slowed_war_write(
        &delay,
        treasury(&mut voters[0], funds, Treasury::RulerItem, None, None, Code::Ok),
    )
    .await;
    treasury(
        &mut voters[0],
        funds,
        Treasury::RulerItem,
        None,
        None,
        Code::Already,
    )
    .await;
    let mut login = begin(fixture.server.login_addr().unwrap(), fixture.tls.clone()).await;
    login.login("Observer", PASSWORD).await.unwrap().unwrap();
    let list = login.server_list().await.unwrap();
    assert!(
        list.rulers
            .unwrap()
            .iter()
            .any(|row| row.name == "Alice" && row.introduction == "Welcome")
    );

    voters[5].interact(shop).unwrap();
    let S::ShopOpen(quote) = next(&mut voters[5], |msg| matches!(msg, S::ShopOpen(_))).await else {
        unreachable!()
    };
    assert_eq!(quote.tax_percent, 10);
    assert_eq!(quote.entries[0].price, 110);
    for seq in 1..=100 {
        let reply = send(
            &mut voters[5],
            C::ShopBuy(p::ShopBuy {
                seq,
                npc: shop,
                shop: 1,
                item: 2001,
                count: 1,
                to: None,
                price: 110,
                page: 0,
                place: 0,
            }),
            |msg| matches!(msg, S::ItemResult(row) if row.seq == seq),
        )
        .await;
        assert!(
            matches!(&reply, S::ItemResult(row) if row.code == p::ItemCode::Ok),
            "{reply:?}"
        );
    }
    assert_eq!(
        treasury(&mut voters[0], funds, Treasury::Check, None, None, Code::Ok)
            .await
            .amount,
        Some(900)
    );
    assert_eq!(
        open(&mut voters[0], funds, p::RulerWindow::Treasury).await.fund,
        Some(100)
    );
    treasury(
        &mut voters[0],
        funds,
        Treasury::Collect,
        None,
        None,
        Code::MoneyLimit,
    )
    .await;

    king(
        &mut voters[3],
        p::RulerCommand {
            rate: Some(2),
            ..order(King::CoinEvent)
        },
        Code::NotRuler,
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            rate: Some(99),
            ..order(King::CoinEvent)
        },
        Code::Invalid,
    )
    .await;
    slowed_war_write(
        &delay,
        king(
            &mut voters[0],
            p::RulerCommand {
                rate: Some(2),
                ..order(King::CoinEvent)
            },
            Code::Ok,
        ),
    )
    .await;
    slowed_war_write(
        &delay,
        king(
            &mut voters[0],
            p::RulerCommand {
                rate: Some(10),
                ..order(King::ExpEvent)
            },
            Code::Ok,
        ),
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            amount: Some(10),
            name: Some("Nobody".into()),
            ..order(King::Prize)
        },
        Code::NotFound,
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            amount: Some(0),
            name: Some("Bobby".into()),
            ..order(King::Prize)
        },
        Code::Limit,
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            amount: Some(1_000),
            name: Some("Bobby".into()),
            ..order(King::Prize)
        },
        Code::NotEnoughTreasury,
    )
    .await;
    slowed_war_write(
        &delay,
        king(
            &mut voters[0],
            p::RulerCommand {
                amount: Some(10),
                name: Some("Bobby".into()),
                ..order(King::Prize)
            },
            Code::Ok,
        ),
    )
    .await;
    slowed_war_write(
        &delay,
        king(
            &mut voters[0],
            p::RulerCommand {
                weather: Some(7),
                ..order(King::Weather)
            },
            Code::Ok,
        ),
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            weather: Some(7),
            ..order(King::Weather)
        },
        Code::Already,
    )
    .await;
    king(
        &mut voters[0],
        p::RulerCommand {
            text: Some("x".repeat(101)),
            ..order(King::RoyalOrder)
        },
        Code::Invalid,
    )
    .await;
    let broadcast = "@old your ground. ".repeat(5) + "Stay here.";
    assert_eq!(broadcast.len(), 100);
    slowed_war_write(
        &delay,
        king(
            &mut voters[0],
            p::RulerCommand {
                text: Some(broadcast.clone()),
                ..order(King::RoyalOrder)
            },
            Code::Ok,
        ),
    )
    .await;
    let S::Notice(notice) = next(
        &mut voters[4],
        |msg| matches!(msg, S::Notice(row) if row.text.as_deref() == Some("war.order")),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(notice.args, ["@war.test", "@nation.one"]);
    assert_eq!(notice.literal.as_deref(), Some(broadcast.as_str()));
    assert_eq!(
        treasury(&mut voters[0], funds, Treasury::Check, None, None, Code::Ok)
            .await
            .amount,
        Some(870)
    );

    for voter in &mut voters {
        open(voter, election, p::RulerWindow::Election).await;
    }
    impeach(
        &mut voters[3],
        Some(election),
        Impeach::Propose,
        None,
        Code::NotSenator,
    )
    .await;
    slowed_war_write(
        &delay,
        impeach(&mut voters[0], Some(election), Impeach::Propose, None, Code::Ok),
    )
    .await;
    next(
        &mut voters[2],
        |msg| matches!(msg, S::ImpeachReply(row) if row.op == p::ImpeachReplyOp::Prompt),
    )
    .await;
    impeach(
        &mut voters[0],
        Some(election),
        Impeach::Propose,
        None,
        Code::InProgress,
    )
    .await;
    slowed_war_write(
        &delay,
        impeach(&mut voters[0], None, Impeach::SenateVote, Some(true), Code::Ok),
    )
    .await;
    impeach(
        &mut voters[0],
        None,
        Impeach::SenateVote,
        Some(true),
        Code::Already,
    )
    .await;
    impeach(
        &mut voters[3],
        Some(election),
        Impeach::SenateVote,
        Some(true),
        Code::NotSenator,
    )
    .await;
    clock.set(NOW + HOUR);
    impeach(
        &mut voters[2],
        None,
        Impeach::SenateVote,
        Some(true),
        Code::NotInProgress,
    )
    .await;
    next(
        &mut voters[0],
        |msg| matches!(msg, S::TimeOfDay(row) if row.weather != 7),
    )
    .await;
    assert!(command(&mut gm, "money 0 Bobby").await.0);
    impeach(
        &mut voters[1],
        Some(election),
        Impeach::Propose,
        None,
        Code::NotEnoughMoney,
    )
    .await;
    impeach(&mut voters[0], Some(election), Impeach::Propose, None, Code::Ok).await;
    impeach(&mut voters[0], None, Impeach::SenateVote, Some(true), Code::Ok).await;
    let result = impeach(&mut voters[2], None, Impeach::SenateVote, Some(true), Code::Ok).await;
    assert_eq!(result.phase, Some(p::ImpeachPhase::Public));
    assert_eq!(
        impeach(
            &mut voters[0],
            Some(election),
            Impeach::Supporters,
            None,
            Code::Ok
        )
        .await
        .names,
        ["Alice", "Cedar"]
    );
    impeach(
        &mut voters[11],
        Some(election),
        Impeach::PublicVote,
        Some(true),
        Code::Level,
    )
    .await;
    slowed_war_write(
        &delay,
        impeach(
            &mut voters[3],
            Some(election),
            Impeach::PublicVote,
            Some(true),
            Code::Ok,
        ),
    )
    .await;
    impeach(
        &mut voters[3],
        Some(election),
        Impeach::PublicVote,
        Some(false),
        Code::Already,
    )
    .await;
    clock.set(NOW + 2 * HOUR);
    impeach(
        &mut voters[3],
        Some(election),
        Impeach::Status,
        None,
        Code::NotInProgress,
    )
    .await;
    let special = elect(&mut voters[2], election, Election::Schedule, None, None, Code::Ok).await;
    assert_eq!(special.phase, Some(p::ElectionPhase::ImpeachmentElection));
    assert_eq!(special.starts, Some((NOW + 3 * HOUR) as u64));
    elect(
        &mut voters[2],
        election,
        Election::Nominate,
        Some("Cedar"),
        None,
        Code::Ok,
    )
    .await;
    clock.set(NOW + 3 * HOUR);
    elect(
        &mut voters[0],
        election,
        Election::Vote,
        Some("Cedar"),
        None,
        Code::Ok,
    )
    .await;
    clock.set(NOW + 4 * HOUR);
    elect(
        &mut voters[2],
        election,
        Election::Nominees,
        None,
        None,
        Code::NotOpen,
    )
    .await;
    assert!(
        open(&mut voters[2], funds, p::RulerWindow::Treasury)
            .await
            .is_ruler
    );
    assert_eq!(
        slowed_war_write(
            &delay,
            treasury(&mut voters[2], funds, Treasury::Collect, None, None, Code::Ok)
        )
        .await
        .amount,
        Some(100)
    );

    treasury(
        &mut voters[2],
        funds,
        Treasury::RulerItem,
        None,
        None,
        Code::NoSpace,
    )
    .await;
    let clans = fixture.server.clans(WORLD).unwrap();
    timeout(WAIT, async {
        while clans.ranking_computed_for_test(1).is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let (mut enemy, _) = fixture.enter("Enemy", 13).await;
    let (mut guest, _) = fixture.enter("Guest", 14).await;
    open_map_window(&mut voters[0], map_npc).await;
    open_map_window(&mut voters[11], map_npc).await;
    open_map_window(&mut enemy, map_npc).await;
    open_map_window(&mut guest, map_npc).await;
    assert_eq!(
        map(&mut voters[0], map_npc, Map::Time, None, Code::Ok)
            .await
            .closes_in,
        Some(8 * 3600)
    );
    map(&mut voters[0], map_npc, Map::Vote, Some(3), Code::NotAllowed).await;
    map(&mut voters[11], map_npc, Map::Vote, Some(1), Code::NotAllowed).await;
    map(&mut guest, map_npc, Map::Vote, Some(2), Code::NotAllowed).await;
    slowed_war_write(&delay, map(&mut voters[0], map_npc, Map::Vote, Some(1), Code::Ok)).await;
    map(&mut enemy, map_npc, Map::Vote, Some(2), Code::Ok).await;
    map(&mut voters[0], map_npc, Map::Vote, Some(2), Code::Already).await;
    assert_eq!(
        map(&mut voters[0], map_npc, Map::Maps, None, Code::Ok)
            .await
            .zones
            .iter()
            .map(|entry| (entry.zone, entry.votes))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 1)]
    );
    assert_map_opening(&mut gm, &mut voters[0], &fixture.server, 2).await;

    clock.set(NOW + 12 * HOUR);
    map(&mut voters[0], map_npc, Map::Vote, Some(2), Code::NotOpen).await;
    assert_map_opening(&mut gm, &mut voters[0], &fixture.server, 1).await;

    clock.set(NOW + 36 * HOUR);
    let empty = map(&mut voters[0], map_npc, Map::Maps, None, Code::Ok).await;
    assert_eq!(empty.voted, None);
    assert!(empty.zones.iter().all(|entry| entry.votes == 0));
    assert_map_opening(&mut gm, &mut voters[0], &fixture.server, 1).await;

    clock.set(NOW + 52 * HOUR);
    map(&mut voters[0], map_npc, Map::Vote, Some(2), Code::Ok).await;
    assert_map_opening(&mut gm, &mut voters[0], &fixture.server, 1).await;
    clock.set(NOW + 60 * HOUR);
    assert_map_opening(&mut gm, &mut voters[0], &fixture.server, 2).await;

    clock.set(NOW + 3 * 24 * HOUR);
    open(&mut voters[2], election, p::RulerWindow::Election).await;
    impeach(
        &mut voters[2],
        Some(election),
        Impeach::Propose,
        None,
        Code::TooSoon,
    )
    .await;
    assert!(command(&mut gm, "ruler clear 1").await.0);
    assert!(
        !open(&mut voters[2], funds, p::RulerWindow::Treasury)
            .await
            .is_ruler
    );
    assert!(command(&mut gm, "ruler set 1 Alice").await.0);
    assert!(
        open(&mut voters[0], funds, p::RulerWindow::Treasury)
            .await
            .is_ruler
    );

    fixture.server.shutdown().await.unwrap();
}
