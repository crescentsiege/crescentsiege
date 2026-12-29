//! specs/49 clan points, alliances, clan wars, symbols and rankings on the running server
//! (TST-007, TST-040): ports of `tests/zone/clans/extensions.rs` to the in-process harness.

use cs_bot::proto::{
    AllianceAnswer, AllianceInvite, AllianceRemove, ClanDonate, ClanEventKind, ClanMethod, ClanMethodSet,
    ClanWarAnswer, ClanWarDeclare, ClanWarKind, ClanWarPhase, ClanWarResult, RankingRequest, SocialAction,
    SocialCode, SymbolRequest, SymbolUpload,
};
use cs_server::clans::api::{ClanRelation, ConflictResult, ConflictScores, RankingSubject};
use cs_storage::world::WorldRequest;
use cs_storage::{SqliteStorage, StatValue, Storage, clans as db_clans};

use super::clans::{Social, link_alliance, seed_clan, seed_clan_with, seed_gm, seed_state};
use super::*;

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

async fn points(f: &Social, bot: &mut Bot) -> cs_bot::proto::ClanPoints {
    f.receive(bot, |message| match message {
        ServerMessage::ClanPoints(points) => Some(points),
        _ => None,
    })
    .await
}

/// The `clan_credit` counter (stat 31) of a saved character.
async fn credit(f: &Social, id: CharId) -> i64 {
    f.saved(id)
        .await
        .stats
        .iter()
        .find(|stat| stat.id == 31)
        .map_or(0, |stat| i64::from(stat.value))
}

fn credit_content(text: &str, rules: &str) -> Content {
    social(&format!("[clans]\npoints_counter='clan_credit'\n{text}"))
        .file("tables/stats.toml", "[[row]]\nid=31\nkey='clan_credit'")
        .file("profile/rules/clan_points.luau", rules)
}

fn seed_credit(db: &SqliteStorage, id: CharId, value: i32) {
    seed_state(db, id, |state| state.stats.push(StatValue { id: 31, value }));
}

/// CSS-060, CSS-062, CSS-063, CSS-064, CSS-065, CSS-158 (T-CSS-07): the points window with and
/// without a clan, donations with each refusal and the interval, the counter and the clan's
/// points moving together, the donation list, the grade from `clans.grades`, the automatic
/// method and its share, and spending clan points through the interface.
#[tokio::test]
async fn t_css_07_points_windows_donation_method_grade_and_spending() {
    let _timed = Timed::start("t_css_07_points");
    let content = credit_content(
        "donate_max=100\ndonate_min_counter=25\ngrades=[{points=25,grade=1}]\n",
        "return {clan_auto_share = function(character, clan, gain) return math.floor(gain / 3) end}",
    );
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
            seed_credit(db, ids[1], 60);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    c.clan_points_request().unwrap();
    let none = points(&f, &mut c).await;
    assert_eq!(
        (none.ok, none.counter, none.points, none.method),
        (false, 0, 0, ClanMethod::Free)
    );
    c.clan_donations_request().unwrap();
    let empty = f
        .receive(&mut c, |message| match message {
            ServerMessage::ClanDonations(list) => Some(list.entries),
            _ => None,
        })
        .await;
    assert!(empty.is_empty());
    c.clan_donate(ClanDonate { amount: 1 }).unwrap();
    f.result(&mut c, SocialAction::ClanDonate, SocialCode::NotInClan)
        .await;
    b.clan_points_request().unwrap();
    let before = points(&f, &mut b).await;
    assert_eq!(
        (before.ok, before.counter, before.points, before.method),
        (true, 60, 0, ClanMethod::Free)
    );

    for (amount, code) in [(101, SocialCode::AmountTooHigh), (61, SocialCode::PointsTooLow)] {
        b.clan_donate(ClanDonate { amount }).unwrap();
        f.result(&mut b, SocialAction::ClanDonate, code).await;
    }
    b.clan_donate(ClanDonate { amount: 26 }).unwrap();
    let donated = points(&f, &mut b).await;
    assert_eq!((donated.counter, donated.points), (34, 26));
    assert_eq!(
        f.result(&mut b, SocialAction::ClanDonate, SocialCode::Ok)
            .await
            .amount,
        Some(26)
    );
    assert_eq!(credit(&f, f.ids[1]).await, 34);
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 26);
    // The default interval is 5 s.
    b.clan_donate(ClanDonate { amount: 1 }).unwrap();
    f.result(&mut b, SocialAction::ClanDonate, SocialCode::TooSoon)
        .await;
    b.clan_donations_request().unwrap();
    let donations = f
        .receive(&mut b, |message| match message {
            ServerMessage::ClanDonations(list) => Some(list.entries),
            _ => None,
        })
        .await;
    assert_eq!(
        donations
            .iter()
            .map(|entry| (entry.name.as_str(), entry.donated))
            .collect::<Vec<_>>(),
        [("Bobby", 26)]
    );
    // CSS-065: 26 points reach grade 1.
    let api = f.clans();
    assert_eq!(api.membership(f.ids[1]).unwrap().grade, 1);

    b.clan_method_set(ClanMethodSet {
        method: ClanMethod::Auto,
    })
    .unwrap();
    f.result(&mut b, SocialAction::ClanMethod, SocialCode::NoPermission)
        .await;
    a.clan_method_set(ClanMethodSet {
        method: ClanMethod::Auto,
    })
    .unwrap();
    let after = points(&f, &mut a).await;
    assert_eq!((after.points, after.method), (26, ClanMethod::Auto));
    f.result(&mut a, SocialAction::ClanMethod, SocialCode::Ok).await;
    a.clan_method_set(ClanMethodSet {
        method: ClanMethod::Free,
    })
    .unwrap();
    f.result(&mut a, SocialAction::ClanMethod, SocialCode::TooSoon)
        .await;

    use cs_script::{Value, View};
    let character = Value::View(View::new([
        ("race", Value::Int(1)),
        ("class", Value::Int(1)),
        ("level", Value::Int(3)),
        ("zone", Value::Int(1)),
        ("stats", Value::map::<&str>([])),
        ("equipment", Value::map::<&str>([])),
    ]));
    assert_eq!(
        api.report_counter_gain(f.ids[1], "clan_credit", 9, &character)
            .await
            .unwrap(),
        6
    );
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 29);

    // CSS-063: spending tells every online member.
    let clan = api.membership(f.ids[0]).unwrap().clan;
    api.spend_points(clan, 4, "cloak").await.unwrap();
    for bot in [&mut a, &mut b] {
        let used = f.clan_event(bot, ClanEventKind::PointsUsed).await;
        assert_eq!(used.value, Some(4));
    }
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 25);
    f.world.harness.shutdown().await.unwrap();
}

/// The national-points counter of the war spec (WAR-042) as `clans.points_counter`, with
/// `rules` as a rule script.
fn national_content(clans: &str, rules: &str) -> Content {
    Content::new()
        .part(
            "social",
            &format!("[clans]\npoints_counter='war_credit'\ndonate_interval=0\n{clans}"),
        )
        .part(
            "war",
            "[points]\nstat = \"war_credit\"\nmin = 10\nmax = 65\nmonth_reset = false\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid=31\nkey='war_credit'\n[[row]]\nid=32\nkey='national_points_month'",
        )
        .file("profile/rules/clan_points.luau", rules)
}

/// The saved national points of a character.
async fn national(f: &Social, id: CharId) -> i64 {
    f.saved(id).await.standing.points
}

const REFUND_ALL: &str =
    "return { clan_leave_refund = function(character, clan, donated) return donated end }";

/// CSS-061 (T-CSS-07): a member who leaves and a member who is removed get `clan_leave_refund`
/// back on the counter, the clan's points fall by it (not below 0), and `donated` is cleared.
#[tokio::test]
async fn t_css_07_refunds_on_leave_and_removal() {
    let _timed = Timed::start("t_css_07_refunds");
    let f = Social::launch(
        national_content("", REFUND_ALL),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan_with(db, ids, "Blue", |clan, members| {
                clan.points = 5;
                members[2].donated = 10;
            });
            seed_state(db, ids[1], |state| state.standing.points = 60);
            seed_state(db, ids[2], |state| state.standing.points = 20);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (_c, _) = f.enter(2).await;
    b.clan_donate(ClanDonate { amount: 26 }).unwrap();
    f.result(&mut b, SocialAction::ClanDonate, SocialCode::Ok).await;
    assert_eq!(
        (
            national(&f, f.ids[1]).await,
            f.stored_clan("Blue").await.unwrap().points
        ),
        (34, 31)
    );
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    assert_eq!(
        (
            national(&f, f.ids[1]).await,
            f.stored_clan("Blue").await.unwrap().points
        ),
        (60, 5)
    );
    a.clan_remove(cs_bot::proto::ClanRemove { name: "Carol".into() })
        .unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    // A refund of 10 against 5 points leaves 0.
    assert_eq!(
        (
            national(&f, f.ids[2]).await,
            f.stored_clan("Blue").await.unwrap().points
        ),
        (30, 0)
    );
    let (_, members) = f.stored().await;
    assert_eq!(
        members.iter().map(|member| member.character).collect::<Vec<_>>(),
        [f.ids[0]]
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-042 (T-CSS-05): a disband refunds the members, online and offline, by
/// `clan_leave_refund` only under `clans.refund_on_disband`.
#[tokio::test]
async fn t_css_05_refund_on_disband_gates_member_refunds() {
    let _timed = Timed::start("t_css_05_refunds");
    for refund in [false, true] {
        let f = Social::launch(
            national_content(&format!("refund_on_disband={refund}\n"), REFUND_ALL),
            &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
            |db, ids| {
                seed_clan_with(db, ids, "Blue", |clan, members| {
                    clan.points = 10;
                    members[2].donated = 10;
                });
                seed_state(db, ids[1], |state| state.standing.points = 60);
                seed_state(db, ids[2], |state| state.standing.points = 40);
            },
        )
        .await;
        let (mut a, _) = f.enter(0).await;
        let (mut b, _) = f.enter(1).await;
        b.clan_donate(ClanDonate { amount: 26 }).unwrap();
        f.result(&mut b, SocialAction::ClanDonate, SocialCode::Ok).await;
        a.clan_disband().unwrap();
        f.result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
        let expected = if refund { (60, 50) } else { (34, 40) };
        assert_eq!(
            (national(&f, f.ids[1]).await, national(&f, f.ids[2]).await),
            expected,
            "refund_on_disband={refund}"
        );
        assert!(f.clans().membership(f.ids[1]).is_none());
        f.world.harness.shutdown().await.unwrap();
    }
}

/// CSS-065 (T-CSS-07): a `clan_tier` script demotes a clan when a member leaves; the tier and the
/// features follow at once (the alliance it led is dissolved, the method falls back to `free`),
/// and the members, the ally and the viewers are told.
#[tokio::test]
async fn t_css_07_demotion_drops_the_led_alliance_and_auto_method() {
    let _timed = Timed::start("t_css_07_demotion");
    let content = Content::new()
        .file(
            "tables/clan_tiers.toml",
            "[[row]]\nid=1\nfeatures=['symbol','alliance','donate','points_method','clan_war','clan_battle']\n[[row]]\nid=2\nfeatures=['donate']",
        )
        .file(
            "profile/rules/clan_tier.luau",
            "return { clan_tier = function(clan) if clan.members >= 2 then return 1 end return 2 end }",
        );
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            let blue = seed_clan_with(db, &ids[..2], "Blue", |clan, _| clan.automatic = true);
            let gold = seed_clan(db, &ids[2..], "Gold");
            link_alliance(db, blue, gold);
        },
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let api = f.clans();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    assert_eq!(api.membership(f.ids[0]).unwrap().alliance, Some(blue));
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    let mut info = None;
    let tier = f
        .receive(&mut a, |message| match message {
            ServerMessage::ClanInfo(update) => {
                if let Some(clan) = update.clan.filter(|clan| clan.tier == 2) {
                    info.get_or_insert(clan);
                }
                None
            }
            ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Tier => Some(event),
            _ => None,
        })
        .await;
    assert_eq!(tier.value, Some(2));
    let info = info.expect("the demoted clan record before the tier event");
    assert_eq!(
        (info.alliance, info.method, info.members),
        (0, ClanMethod::Free, 1)
    );
    let (mut tag, mut relations) = (None, None);
    f.receive(&mut c, |message| {
        match message {
            ServerMessage::EntitySocial(update) if update.id == alice.entity => {
                if let Some(clan) = update.social.clan.filter(|clan| clan.tier == 2) {
                    tag.get_or_insert(clan);
                }
            }
            ServerMessage::ClanRelations(update) => relations = Some(update.relations),
            _ => {}
        }
        (tag.is_some() && relations.as_ref().is_some_and(Vec::is_empty)).then_some(())
    })
    .await;
    assert_eq!(tag.unwrap().alliance, 0);
    let membership = api.membership(f.ids[0]).unwrap();
    assert_eq!((membership.tier, membership.alliance), (2, None));
    assert!(api.membership(f.ids[2]).unwrap().alliance.is_none());
    let stored = f.stored_clan("Blue").await.unwrap();
    assert_eq!((stored.tier, stored.automatic, stored.alliance), (2, false, 0));
    f.world.harness.shutdown().await.unwrap();
}

async fn alliance_invite(f: &Social, from: &Bot, to: &mut Bot, target: EntityId) -> u32 {
    from.alliance_invite(AllianceInvite { target }).unwrap();
    f.receive(to, |message| match message {
        ServerMessage::AllianceInvited(invite) => Some(invite.invite),
        _ => None,
    })
    .await
}

/// CSS-070, CSS-071, CSS-072 (T-CSS-08): forming an alliance, inviting up to the limit, the
/// leader's cloak shared with the joining clan, relations and tags sent to the members,
/// `AllianceList`, removing a clan, and the leader leaving dissolving it.
#[tokio::test]
async fn t_css_08_alliance_invites_capacity_removal_and_leave() {
    let _timed = Timed::start("t_css_08");
    let f = Social::launch(
        social("[alliances]\nmax_clans=3"),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
            ("Erin", 2, 1),
        ],
        |db, ids| {
            for (&id, name) in ids.iter().zip(["Blue", "Gold", "Green", "Grey", "Red"]) {
                seed_clan(db, &[id], name);
            }
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, b_entry) = f.enter(1).await;
    let (mut c, c_entry) = f.enter(2).await;
    let (_d, d_entry) = f.enter(3).await;
    let (_e, e_entry) = f.enter(4).await;
    let api = f.clans();
    let a_clan = api.membership(f.ids[0]).unwrap().clan;
    let b_clan = api.membership(f.ids[1]).unwrap().clan;
    let c_clan = api.membership(f.ids[2]).unwrap().clan;
    api.set_cloak(a_clan, 7, 0x113355).await.unwrap();
    a.alliance_invite(AllianceInvite {
        target: e_entry.entity,
    })
    .unwrap();
    f.result(&mut a, SocialAction::AllianceInvite, SocialCode::OtherNation)
        .await;
    let invitation = alliance_invite(&f, &a, &mut b, b_entry.entity).await;
    b.alliance_answer(AllianceAnswer {
        invite: invitation,
        accept: true,
    })
    .unwrap();
    let cloak = f
        .receive(&mut a, |message| match message {
            ServerMessage::EntitySocial(update) if update.id == b_entry.entity => {
                update.social.clan.filter(|tag| tag.alliance == a_clan)
            }
            _ => None,
        })
        .await;
    assert_eq!((cloak.cloak, cloak.cloak_colour), (7, 0x113355));
    f.result(&mut a, SocialAction::AllianceInvite, SocialCode::Ok)
        .await;
    f.result(&mut b, SocialAction::AllianceJoin, SocialCode::Ok).await;
    assert_eq!(api.relation(b_clan, a_clan), ClanRelation::Allied);
    // Only the leading clan invites.
    b.alliance_invite(AllianceInvite {
        target: c_entry.entity,
    })
    .unwrap();
    f.result(&mut b, SocialAction::AllianceInvite, SocialCode::NoPermission)
        .await;
    let invitation = alliance_invite(&f, &a, &mut c, c_entry.entity).await;
    c.alliance_answer(AllianceAnswer {
        invite: invitation,
        accept: true,
    })
    .unwrap();
    f.result(&mut a, SocialAction::AllianceInvite, SocialCode::Ok)
        .await;
    f.result(&mut c, SocialAction::AllianceJoin, SocialCode::Ok).await;
    a.alliance_invite(AllianceInvite {
        target: d_entry.entity,
    })
    .unwrap();
    f.result(&mut a, SocialAction::AllianceInvite, SocialCode::ClanFull)
        .await;
    b.alliance_list_request().unwrap();
    let list = f
        .receive(&mut b, |message| match message {
            ServerMessage::AllianceList(list) => Some(list),
            _ => None,
        })
        .await;
    assert_eq!(list.leader, a_clan);
    assert_eq!(list.clans.len(), 3);
    a.alliance_remove(AllianceRemove { clan: 999_999 }).unwrap();
    f.result(&mut a, SocialAction::AllianceRemove, SocialCode::NotMember)
        .await;
    // CSS-071: a clan that exists but is in no alliance is not a member to remove either.
    let d_clan = api.membership(f.ids[3]).unwrap().clan;
    a.alliance_remove(AllianceRemove { clan: d_clan }).unwrap();
    f.result(&mut a, SocialAction::AllianceRemove, SocialCode::NotMember)
        .await;
    a.alliance_remove(AllianceRemove { clan: b_clan }).unwrap();
    let relations = f
        .receive(&mut b, |message| match message {
            ServerMessage::ClanRelations(update) => Some(update.relations),
            _ => None,
        })
        .await;
    assert!(relations.is_empty(), "{relations:?}");
    f.result(&mut a, SocialAction::AllianceRemove, SocialCode::Ok)
        .await;
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::None);
    assert_eq!(api.relation(a_clan, c_clan), ClanRelation::Allied);
    a.alliance_leave().unwrap();
    f.result(&mut a, SocialAction::AllianceLeave, SocialCode::Ok)
        .await;
    assert!(api.membership(f.ids[2]).unwrap().alliance.is_none());
    let (clans, _) = f.stored().await;
    assert!(clans.iter().all(|clan| clan.alliance == 0), "{clans:?}");
    // Bobby's list request is inside its interval (CSS-175); Carol asks for the first time.
    c.alliance_list_request().unwrap();
    let list = f
        .receive(&mut c, |message| match message {
            ServerMessage::AllianceList(list) => Some(list),
            _ => None,
        })
        .await;
    assert_eq!((list.leader, list.clans.len()), (0, 0));
    f.world.harness.shutdown().await.unwrap();
}

async fn war_phase(f: &Social, bot: &mut Bot, phase: ClanWarPhase) -> cs_bot::proto::ClanWarState {
    f.receive(bot, |message| match message {
        ServerMessage::ClanWarState(war) if war.state == phase => Some(war),
        _ => None,
    })
    .await
}

async fn war_offer(f: &Social, bot: &mut Bot) -> u32 {
    f.receive(bot, |message| match message {
        ServerMessage::ClanWarChallenged(request) => Some(request.challenge),
        _ => None,
    })
    .await
}

/// CSS-040, CSS-075, CSS-076, CSS-158 (T-CSS-09): challenges with refusals, withdraw, decline and
/// the answer timeout; the war begins, a disband is refused `in_progress`, a surrender ends it
/// with records; a battle started and ended through the interface.
#[tokio::test]
async fn t_css_09_challenges_timeout_surrender_and_interface_wars() {
    let _timed = Timed::start("t_css_09_war");
    let f = Social::launch(
        social("[clans.war]\nanswer_timeout=2\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..2], "Gold");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, entry) = f.enter(1).await;
    let (_c, carol) = f.enter(2).await;
    let api = f.clans();
    let a_clan = api.membership(f.ids[0]).unwrap().clan;
    let b_clan = api.membership(f.ids[1]).unwrap().clan;
    let challenge = |kind, target| ClanWarDeclare {
        kind,
        target: Some(target),
        name: None,
    };
    a.clan_war_surrender().unwrap();
    f.result(&mut a, SocialAction::ClanWar, SocialCode::NotInProgress)
        .await;
    a.clan_war_withdraw().unwrap();
    f.result(&mut a, SocialAction::ClanWar, SocialCode::NotInProgress)
        .await;
    a.clan_war_declare(challenge(ClanWarKind::Battle, entry.entity))
        .unwrap();
    f.result(&mut a, SocialAction::ClanBattle, SocialCode::Unavailable)
        .await;
    a.clan_war_declare(challenge(ClanWarKind::War, carol.entity))
        .unwrap();
    f.result(&mut a, SocialAction::ClanWar, SocialCode::NotMember)
        .await;

    a.clan_war_declare(challenge(ClanWarKind::War, entry.entity))
        .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Pending).await;
    war_offer(&f, &mut b).await;
    a.clan_war_withdraw().unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Withdrawn).await;
    war_phase(&f, &mut b, ClanWarPhase::Withdrawn).await;

    a.clan_war_declare(challenge(ClanWarKind::War, entry.entity))
        .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Pending).await;
    let declined = war_offer(&f, &mut b).await;
    b.clan_war_answer(ClanWarAnswer {
        challenge: declined,
        accept: false,
    })
    .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Declined).await;
    war_phase(&f, &mut b, ClanWarPhase::Declined).await;

    a.clan_war_declare(challenge(ClanWarKind::War, entry.entity))
        .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Pending).await;
    let expired = war_offer(&f, &mut b).await;
    paused(async {
        tokio::time::advance(Duration::from_secs(3)).await;
        war_phase(&f, &mut a, ClanWarPhase::Declined).await;
        war_phase(&f, &mut b, ClanWarPhase::Declined).await;
    })
    .await;
    // An answer to the expired challenge is ignored.
    b.clan_war_answer(ClanWarAnswer {
        challenge: expired,
        accept: true,
    })
    .unwrap();
    let seen = f.drain(&mut b, entry.entity, 2).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::ClanWarState(_))),
        "{seen:?}"
    );

    a.clan_war_declare(challenge(ClanWarKind::War, entry.entity))
        .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Pending).await;
    let accepted = war_offer(&f, &mut b).await;
    b.clan_war_answer(ClanWarAnswer {
        challenge: accepted,
        accept: true,
    })
    .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Begun).await;
    war_phase(&f, &mut b, ClanWarPhase::Begun).await;
    assert_eq!(api.relation(b_clan, a_clan), ClanRelation::War);
    a.clan_war_declare(challenge(ClanWarKind::War, entry.entity))
        .unwrap();
    f.result(&mut a, SocialAction::ClanWar, SocialCode::InProgress)
        .await;
    a.clan_disband().unwrap();
    f.result(&mut a, SocialAction::ClanDisband, SocialCode::InProgress)
        .await;
    a.clan_war_surrender().unwrap();
    let ended = war_phase(&f, &mut b, ClanWarPhase::Ended).await;
    assert_eq!(
        (ended.result, ended.by_surrender, ended.wins),
        (Some(ClanWarResult::Won), true, 1)
    );
    let ended = war_phase(&f, &mut a, ClanWarPhase::Ended).await;
    assert_eq!((ended.result, ended.losses), (Some(ClanWarResult::Lost), 1));
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::None);
    let id = api
        .start_conflict(ClanWarKind::Battle, b_clan, a_clan)
        .await
        .unwrap();
    war_phase(&f, &mut a, ClanWarPhase::Begun).await;
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::Battle);
    api.end_conflict(
        id,
        ConflictResult::WinB,
        ConflictScores {
            kills_by_clan: [(a_clan, 3)].into(),
            scores: [("objective".to_owned(), -1)].into(),
        },
        false,
    )
    .await
    .unwrap();
    let ended = war_phase(&f, &mut a, ClanWarPhase::Ended).await;
    assert_eq!(
        (ended.kind, ended.result, ended.by_surrender, ended.wins),
        (ClanWarKind::Battle, Some(ClanWarResult::Won), false, 1)
    );
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::None);
    let gold = f.stored_clan("Gold").await.unwrap();
    assert_eq!((gold.wins, gold.losses), (1, 1));
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-040 (T-CSS-05): a disband and a chief's leave under `chief_leave = disband` are refused
/// `in_progress` during a war and a battle, and the leave disbands once it has ended.
#[tokio::test]
async fn t_css_05_disband_and_chief_leave_wait_for_wars_and_battles() {
    let _timed = Timed::start("t_css_05_conflict");
    let f = Social::launch(
        social("[clans]\nchief_leave='disband'\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..], "Gold");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let api = f.clans();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let gold = api.membership(f.ids[1]).unwrap().clan;
    for kind in [ClanWarKind::War, ClanWarKind::Battle] {
        let id = api.start_conflict(kind, gold, blue).await.unwrap();
        war_phase(&f, &mut a, ClanWarPhase::Begun).await;
        a.clan_disband().unwrap();
        f.result(&mut a, SocialAction::ClanDisband, SocialCode::InProgress)
            .await;
        a.clan_leave().unwrap();
        f.result(&mut a, SocialAction::ClanLeave, SocialCode::InProgress)
            .await;
        assert_eq!(api.membership(f.ids[0]).unwrap().clan, blue);
        api.end_conflict(id, ConflictResult::Draw, ConflictScores::default(), false)
            .await
            .unwrap();
        war_phase(&f, &mut b, ClanWarPhase::Ended).await;
    }
    a.clan_leave().unwrap();
    f.result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    assert!(api.membership(f.ids[0]).is_none());
    f.world.harness.shutdown().await.unwrap();
}

/// A finished war between `a` and `b` written by the storage's conflict writers.
fn seed_war(db: &SqliteStorage, clans: [(u32, &str); 2], ended: i64) {
    let started = ended - 600;
    let conflict = db_clans::Conflict {
        id: 0,
        battle: false,
        clans: [clans[0].0, clans[1].0],
        names: [clans[0].1.to_owned(), clans[1].1.to_owned()],
        started,
        end: None,
    };
    let response = db
        .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::StartConflict {
            world: WORLD,
            conflict,
        })))
        .unwrap();
    let cs_storage::world::WorldResponse::Clan(db_clans::Response::ConflictStarted(id)) = response else {
        panic!("{response:?}")
    };
    db.world_request(&WorldRequest::Clan(Box::new(db_clans::Request::EndConflict(
        db_clans::ConflictEnd {
            id,
            clans: [clans[0].0, clans[1].0],
            time: ended,
            outcome: db_clans::Outcome::WinA,
            by_surrender: true,
        },
    ))))
    .unwrap();
}

/// CSS-077 (T-CSS-09): with `clans.war.record_on_entry`, a member entering gets its clan's last
/// war of the last `record_days` days as `ClanWarState { record }`; an older war, or the key
/// off, sends none.
#[tokio::test]
async fn t_css_09_entry_record_line_honours_record_days() {
    let _timed = Timed::start("t_css_09_record");
    for record in [true, false] {
        let text = format!("[clans.war]\nrecord_on_entry={record}\nrecord_days=2\n");
        let f = Social::launch(
            social(&text),
            &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
            |db, ids| {
                let clans: Vec<_> = ids
                    .iter()
                    .zip(["Blue", "Gold", "Green", "Grey"])
                    .map(|(&id, name)| (seed_clan(db, &[id], name), name))
                    .collect();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                seed_war(db, [clans[0], clans[1]], now - 86_400);
                seed_war(db, [clans[2], clans[3]], now - 3 * 86_400);
            },
        )
        .await;
        for (index, name, expected) in [
            (0, "Alice", Some((ClanWarResult::Won, "Gold"))),
            (1, "Bobby", Some((ClanWarResult::Lost, "Blue"))),
            (2, "Carol", None),
        ] {
            let (mut bot, entered, entry) = f.enter_with_entry(index).await;
            let mut seen = entry.social_events.clone();
            seen.extend(f.drain(&mut bot, entered.entity, 1).await);
            let records: Vec<_> = seen
                .iter()
                .filter_map(|message| match message {
                    ServerMessage::ClanWarState(war) if war.state == ClanWarPhase::Record => Some(war),
                    _ => None,
                })
                .collect();
            let expected = expected.filter(|_| record);
            assert_eq!(
                records
                    .iter()
                    .map(|war| (war.result.unwrap(), war.opponent_name.as_str(), war.by_surrender))
                    .collect::<Vec<_>>(),
                expected
                    .map(|(result, opponent)| (result, opponent, true))
                    .into_iter()
                    .collect::<Vec<_>>(),
                "{name}, record_on_entry={record}"
            );
        }
        f.world.harness.shutdown().await.unwrap();
    }
}

/// CSS-086, CSS-087, CSS-088 (T-CSS-11): permission, size and payment checks, the stored
/// pixels of each pixel format, the version wrapping from 65,535 to 1, the cooldown, the
/// distribution of the symbol and the GM clear.
#[tokio::test]
async fn t_css_11_symbol_upload_pixels_versions_payment_and_clear() {
    let _timed = Timed::start("t_css_11_symbol");
    for (format, expected) in [("rgba8", [17, 47, 127, 128]), ("a1r5g5b5", [16, 41, 123, 255])] {
        let text =
            format!("[clans.symbol]\nsize=[8,8]\npixel_format='{format}'\ncost=9\ncooldown=60\nsend_rate=2");
        let f = Social::launch(social(&text), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
            seed_clan_with(db, ids, "Blue", |clan, _| clan.symbol.version = 65_535);
            seed_gm(db, "Alice", GmLevel::GameMaster);
        })
        .await;
        let (mut a, _) = f.enter(0).await;
        let (mut b, be) = f.enter(1).await;
        let clan = f.clans().membership(f.ids[0]).unwrap().clan;
        b.symbol_check().unwrap();
        let refused = f
            .receive(&mut b, |message| match message {
                ServerMessage::SymbolAllowed(allowed) => Some(allowed.code),
                _ => None,
            })
            .await;
        assert_eq!(refused, SocialCode::NoPermission);
        a.symbol_check().unwrap();
        let allowed = f
            .receive(&mut a, |message| match message {
                ServerMessage::SymbolAllowed(allowed) => Some(allowed),
                _ => None,
            })
            .await;
        assert_eq!(
            (allowed.code, allowed.version, allowed.cost),
            (SocialCode::Ok, 65_535, 9)
        );
        a.symbol_upload(SymbolUpload {
            width: 16,
            height: 8,
            pixels: vec![0; 16 * 8 * 4],
        })
        .unwrap();
        f.result(&mut a, SocialAction::SymbolUpload, SocialCode::NotAllowed)
            .await;
        a.symbol_upload(SymbolUpload {
            width: 8,
            height: 8,
            pixels: [17, 47, 127, 128].repeat(64),
        })
        .unwrap();
        let mut order = Vec::new();
        f.receive(&mut a, |message| {
            match message {
                ServerMessage::InventoryUpdate(update)
                    if update.reason == cs_bot::proto::InventoryReason::Clan =>
                {
                    assert_eq!(update.money, Some(91));
                    order.push("money");
                }
                ServerMessage::ClanInfo(_) => order.push("info"),
                ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Symbol => order.push("event"),
                ServerMessage::SocialResult(result) if result.action == SocialAction::SymbolUpload => {
                    assert_eq!((result.code, result.amount), (SocialCode::Ok, Some(9)));
                    order.push("result");
                    return Some(());
                }
                _ => {}
            }
            None
        })
        .await;
        order.dedup();
        assert_eq!(order.first(), Some(&"money"), "{order:?}");
        assert_eq!(order.last(), Some(&"result"), "{order:?}");
        let stored = f.stored_clan("Blue").await.unwrap();
        assert_eq!(
            (stored.symbol.version, stored.symbol.pixels.clone()),
            (1, expected.repeat(64))
        );
        a.symbol_check().unwrap();
        let cooling = f
            .receive(&mut a, |message| match message {
                ServerMessage::SymbolAllowed(allowed) => Some(allowed.code),
                _ => None,
            })
            .await;
        assert_eq!(cooling, SocialCode::TooSoon);
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let symbol = f
            .receive(&mut b, |message| match message {
                ServerMessage::ClanSymbol(symbol) => Some(symbol),
                _ => None,
            })
            .await;
        assert_eq!((symbol.version, symbol.pixels), (1, expected.repeat(64)));
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let seen = f.drain(&mut b, be.entity, 2).await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::ClanSymbol(_)))
        );
        let cleared = gm(&mut a, "clan symbol Blue clear").await;
        assert!(cleared.contains("clan symbol cleared"), "{cleared}");
        let stored = f.stored_clan("Blue").await.unwrap().symbol;
        assert_eq!(stored.version, 0);
        // CSS-088: the clearing records who did it, and when.
        assert_eq!(stored.setter, Some(f.ids[0]));
        assert!(stored.time.is_some(), "{stored:?}");
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let symbol = f
            .receive(&mut b, |message| match message {
                ServerMessage::ClanSymbol(symbol) => Some(symbol),
                _ => None,
            })
            .await;
        assert_eq!((symbol.version, symbol.width, symbol.pixels), (0, 0, vec![]));
        f.world.harness.shutdown().await.unwrap();
    }
}

/// `ClanSymbol` answers received before the answer to a member-list request.
async fn symbols_before_members(f: &Social, bot: &mut Bot) -> Vec<cs_bot::proto::ClanSymbol> {
    bot.clan_members_request().unwrap();
    let mut symbols = Vec::new();
    f.receive(bot, |message| match message {
        ServerMessage::ClanSymbol(symbol) => {
            symbols.push(symbol);
            None
        }
        ServerMessage::ClanMembers(_) => Some(()),
        _ => None,
    })
    .await;
    symbols
}

/// CSS-087 (T-CSS-11): answers paced at `clans.symbol.send_rate` per second, at most 64 clans
/// waiting (the rest dropped), unknown clans and clans without a symbol answered empty, and a
/// clan sent in the last 60 s not sent again.
#[tokio::test]
async fn t_css_11_symbol_answers_paced_and_bounded() {
    let _timed = Timed::start("t_css_11_queue");
    let f = Social::launch(
        social("[clans]\nlist_interval=0\n[clans.symbol]\nsend_rate=8\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids| {
            seed_clan_with(db, &ids[..1], "Blue", |clan, _| {
                clan.symbol.version = 3;
                clan.symbol.width = 8;
                clan.symbol.height = 8;
                clan.symbol.pixels = vec![0; 256];
            });
            seed_clan(db, &ids[1..], "Gold");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let api = f.clans();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let gold = api.membership(f.ids[1]).unwrap().clan;
    let unknown = |range: std::ops::Range<u32>| range.map(|index| 1000 + index).collect::<Vec<_>>();
    let clans =
        |symbols: &[cs_bot::proto::ClanSymbol]| symbols.iter().map(|symbol| symbol.clan).collect::<Vec<_>>();
    paused(async {
        let mut first = vec![blue, gold];
        first.extend(unknown(0..30));
        a.symbol_request(SymbolRequest { clans: first }).unwrap();
        let sent = symbols_before_members(&f, &mut a).await;
        let mut expected = vec![blue, gold];
        expected.extend(unknown(0..6));
        assert_eq!(clans(&sent), expected);
        let shape = |symbol: &cs_bot::proto::ClanSymbol| {
            (symbol.version, symbol.width, symbol.height, symbol.pixels.len())
        };
        assert_eq!(shape(&sent[0]), (3, 8, 8, 256));
        assert!(sent[1..].iter().all(|symbol| shape(symbol) == (0, 0, 0, 0)));

        a.symbol_request(SymbolRequest {
            clans: unknown(30..62),
        })
        .unwrap();
        let mut third = unknown(62..72);
        third.extend([1000, 1010]);
        a.symbol_request(SymbolRequest { clans: third }).unwrap();
        assert!(symbols_before_members(&f, &mut a).await.is_empty());

        let mut delivered = Vec::new();
        for _ in 0..8 {
            tokio::time::advance(Duration::from_secs(1)).await;
            let mut window = Vec::new();
            while window.len() < 8 {
                window.push(
                    f.receive(&mut a, |message| match message {
                        ServerMessage::ClanSymbol(symbol) => Some(symbol),
                        _ => None,
                    })
                    .await,
                );
            }
            window.extend(symbols_before_members(&f, &mut a).await);
            assert_eq!(clans(&window).len(), 8, "{:?}", clans(&window));
            delivered.extend(clans(&window));
        }
        assert_eq!(delivered, unknown(6..70));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(symbols_before_members(&f, &mut a).await.is_empty());

        a.symbol_request(SymbolRequest {
            clans: vec![1070, 1069, blue],
        })
        .unwrap();
        let again = symbols_before_members(&f, &mut a).await;
        assert_eq!(clans(&again), [1070]);
        for _ in 0..14 {
            tokio::time::advance(Duration::from_secs(3)).await;
            assert!(symbols_before_members(&f, &mut a).await.is_empty());
        }
        a.symbol_request(SymbolRequest {
            clans: vec![blue, 1069, 1070],
        })
        .unwrap();
        assert!(symbols_before_members(&f, &mut a).await.is_empty());
    })
    .await;
    f.world.harness.shutdown().await.unwrap();
}

async fn ranking(f: &Social, bot: &mut Bot, id: u8, nation: u8, page: u16) -> cs_bot::proto::RankingPage {
    bot.ranking_request(RankingRequest {
        ranking: id,
        nation,
        page,
    })
    .unwrap();
    f.receive(bot, |message| match message {
        ServerMessage::RankingPage(page) if page.ranking == id => Some(page),
        _ => None,
    })
    .await
}

async fn compute(gm_bot: &mut Bot, id: u8) {
    assert_eq!(
        gm(gm_bot, &format!("ranking compute {id}")).await,
        "ranking computed"
    );
}

/// CSS-090, CSS-091, CSS-093, CSS-095 (T-CSS-12): a character ranking by level with an
/// experience tiebreak, `min_score` and `exclude_gm`, partitioned by nation; pages and own
/// places; a never-computed list; a non-public or unknown ranking refused; `change` across two
/// runs; and the rank mark of `rankings.marks` reaching the player.
#[tokio::test]
async fn t_css_12_ranking_pages_places_changes_and_marks() {
    let _timed = Timed::start("t_css_12_pages");
    let content = social(
        "[rankings]\npage_size=1\nrequest_interval=0\nmarks=[{ranking=1,nation=0,from=1,to=1,mark=5}]",
    )
    .file(
        "tables/rankings.toml",
        "
[[row]]
id=1
subject='character'
score='level'
tiebreak='experience'
min_score=3
partition='nation'
every=0
[[row]]
id=2
subject='clan'
score='points'
every=0
[[row]]
id=3
subject='character'
score='level'
public=false
every=0
",
    );
    let f = Social::launch(
        content,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 2, 1),
            ("Darryl", 1, 1),
            ("Low", 1, 1),
        ],
        |db, ids| {
            seed_gm(db, "Darryl", GmLevel::GameMaster);
            seed_state(db, ids[1], |state| state.experience = 5);
            seed_state(db, ids[4], |state| state.level = 2);
        },
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut d, _) = f.enter(3).await;
    let never = ranking(&f, &mut a, 1, 0, 3).await;
    assert_eq!(
        (never.computed, never.page, never.pages, never.entries.len()),
        (0, 0, 1, 0)
    );
    assert!(never.own.is_none());
    for id in [3, 9] {
        a.ranking_request(RankingRequest {
            ranking: id,
            nation: 0,
            page: 0,
        })
        .unwrap();
        f.result(&mut a, SocialAction::Ranking, SocialCode::NotAllowed)
            .await;
    }
    compute(&mut d, 1).await;
    let first = ranking(&f, &mut a, 1, 0, 0).await;
    assert!(first.computed > 0);
    assert_eq!(
        first.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Bobby", "Carol"]
    );
    let second = ranking(&f, &mut a, 1, 0, 1).await;
    assert_eq!((second.page, second.pages), (1, 2));
    assert_eq!(
        second.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Alice"]
    );
    assert_eq!(second.own.unwrap().place, 2);
    // One nation's list; the page is clamped to the last.
    let nation = ranking(&f, &mut a, 1, 1, 7).await;
    assert_eq!((nation.page, nation.pages), (1, 2));
    assert_eq!(
        nation.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Alice"]
    );
    let api = f.clans();
    assert_eq!(
        api.ranking_place(1, RankingSubject::Character(f.ids[1]))
            .unwrap()
            .place,
        1
    );
    // The GM and the character under `min_score` are left out.
    assert!(
        api.ranking_place(1, RankingSubject::Character(f.ids[3]))
            .is_none()
    );
    assert!(
        api.ranking_place(1, RankingSubject::Character(f.ids[4]))
            .is_none()
    );

    let mut bobby = f.saved(f.ids[1]).await;
    bobby.experience = 0;
    f.storage()
        .save_character_state(f.ids[1], bobby)
        .unwrap()
        .await
        .unwrap();
    compute(&mut d, 1).await;
    let mark = f
        .receive(&mut a, |message| match message {
            ServerMessage::EntitySocial(tag) if tag.id == alice.entity && tag.social.mark != 0 => {
                Some(tag.social.mark)
            }
            _ => None,
        })
        .await;
    assert_eq!(mark, 5);
    let changed = ranking(&f, &mut a, 1, 1, 0).await;
    assert_eq!(
        changed
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.change))
            .collect::<Vec<_>>(),
        [("Alice", 1)]
    );
    let changed = ranking(&f, &mut a, 1, 1, 1).await;
    assert_eq!(
        changed
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.change))
            .collect::<Vec<_>>(),
        [("Bobby", -1)]
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-091, CSS-093 (Q-2432): `RankingPage.own` carries the requester's `change` as its entry
/// does: after a second computation a character that moved up from 2 to 1 sees +1, the one it
/// passed -1, and a character first ranked by that computation 0.
#[tokio::test]
async fn css_093_q2432_the_own_place_carries_its_change() {
    let _timed = Timed::start("css_093_own_change");
    let content = social("[rankings]\nrequest_interval=0").file(
        "tables/rankings.toml",
        "[[row]]\nid=1\nsubject='character'\nscore='level'\ntiebreak='experience'\nmin_score=3\nevery=0\n",
    );
    let f = Social::launch(
        content,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
        ],
        |db, ids| {
            seed_gm(db, "Darryl", GmLevel::GameMaster);
            seed_state(db, ids[1], |state| state.experience = 5);
            seed_state(db, ids[2], |state| state.level = 2);
        },
    )
    .await;
    let (mut d, _) = f.enter(3).await;
    compute(&mut d, 1).await;
    let (mut b, _) = f.enter(1).await;
    let own = |page: cs_bot::proto::RankingPage| page.own.map(|own| (own.place, own.change));
    assert_eq!(own(ranking(&f, &mut b, 1, 0, 0).await), Some((1, 0)));
    // Alice passes Bobby and Carol is ranked for the first time, both while offline.
    for (index, level, experience) in [(0, 3, 10), (2, 3, 1)] {
        let mut state = f.saved(f.ids[index]).await;
        state.level = level;
        state.experience = experience;
        f.storage()
            .save_character_state(f.ids[index], state)
            .unwrap()
            .await
            .unwrap();
    }
    compute(&mut d, 1).await;
    assert_eq!(own(ranking(&f, &mut b, 1, 0, 0).await), Some((2, -1)));
    let (mut a, _) = f.enter(0).await;
    assert_eq!(own(ranking(&f, &mut a, 1, 0, 0).await), Some((1, 1)));
    let (mut c, _) = f.enter(2).await;
    assert_eq!(own(ranking(&f, &mut c, 1, 0, 0).await), Some((3, 0)));
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-065, CSS-092 (T-CSS-12): a clan ranking with `sets_clan_ranking` stores places up to
/// `clan_places` as the clans' ranking places (others 0), and the members' tags carry them.
#[tokio::test]
async fn t_css_12_clan_places_reach_the_tags() {
    let _timed = Timed::start("t_css_12_places");
    let content = Content::new().file(
        "tables/rankings.toml",
        "[[row]]\nid=1\nsubject='clan'\nscore='points'\nevery=0\nsets_clan_ranking=true\nclan_places=5\n\
         [[row]]\nid=2\nsubject='clan'\nscore='points'\nevery=0\nsets_clan_ranking=true\nclan_places=1",
    );
    let f = Social::launch(
        content,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Darryl", 1, 1),
            ("Viewer", 1, 1),
        ],
        |db, ids| {
            seed_clan_with(db, &ids[..1], "Blue", |clan, _| clan.points = 10);
            seed_clan_with(db, &ids[1..2], "Red", |clan, _| clan.points = 20);
            seed_gm(db, "Darryl", GmLevel::GameMaster);
        },
    )
    .await;
    let (mut alice, entry) = f.enter(0).await;
    let (mut gm_bot, _) = f.enter(2).await;
    let (mut viewer, _) = f.enter(3).await;
    assert_eq!(entry.self_state.social.unwrap().clan.unwrap().place, 0);
    for (ranking, place) in [(1, 2), (2, 0)] {
        compute(&mut gm_bot, ranking).await;
        for bot in [&mut alice, &mut viewer] {
            let clan = f
                .receive(bot, |message| match message {
                    ServerMessage::EntitySocial(tag) if tag.id == entry.entity => tag.social.clan,
                    _ => None,
                })
                .await;
            assert_eq!(clan.place, place);
        }
        assert_eq!(f.stored_clan("Blue").await.unwrap().ranking, u16::from(place));
        if ranking == 1 {
            let (_, bobby) = f.enter(1).await;
            assert_eq!(bobby.self_state.social.unwrap().clan.unwrap().place, 1);
        }
    }
    f.world.harness.shutdown().await.unwrap();
}

/// A data request's name, a sender of it and a test for its answer.
type DataRequest = (&'static str, Box<dyn Fn(&Bot)>, fn(&ServerMessage) -> bool);

/// Send a data request twice at once and step until the first has been answered and the second
/// counted: exactly one message `answer` accepts arrives, and the server counts one ignored
/// request (the note "49, ClanMembers", CSS-175).
async fn answered_once_then_ignored(
    f: &Social,
    name: &str,
    bot: &mut Bot,
    entity: EntityId,
    request: impl Fn(&Bot),
    answer: impl Fn(&ServerMessage) -> bool,
) {
    let before = f.server().stale_world_requests();
    request(bot);
    request(bot);
    let mut seen = stepped(
        f,
        async || {
            f.tick(1).await.unwrap();
            zone_barrier(bot, entity).await
        },
        |seen| seen.iter().any(&answer) && f.server().stale_world_requests() > before,
    )
    .await;
    seen.extend(f.drain(bot, entity, 2).await);
    assert_eq!(
        seen.iter().filter(|message| answer(message)).count(),
        1,
        "{name}: {seen:#?}"
    );
    assert_eq!(f.server().stale_world_requests() - before, 1, "{name}");
}

/// T-MSG-45 (the note "49, ClanMembers", CSS-175, MSG-053): each data request inside its interval
/// (`ClanMembersRequest`, `ClanPointsRequest`, `ClanDonationsRequest`, `AllianceListRequest`,
/// `FriendListRequest`, `MailListRequest`, `RankingRequest`, a repeated `SymbolRequest`) gets no
/// reply and is counted; each state-changing request inside its interval (`ClanDonate`,
/// `ClanMethodSet`, `ClanTransfer`, `FriendAdd`, `FriendRemove`, `BlockAdd`, `BlockRemove`,
/// `MailSend`, `SymbolUpload`) gets `SocialResult` with `too_soon`.
#[tokio::test]
async fn t_msg_45_requests_inside_their_intervals_are_ignored_or_too_soon() {
    use cs_bot::proto::{BlockAdd, BlockRemove, ClanTransfer, FriendAdd, FriendRemove, MailSend};

    let _timed = Timed::start("t_msg_45");
    // Every interval at its default; the symbol small enough to upload.
    let content = credit_content("[clans.symbol]\nsize=[8,8]\npixel_format='rgba8'\n", "return {}").file(
        "tables/rankings.toml",
        "[[row]]\nid=1\nsubject='character'\nscore='level'\nevery=0\n",
    );
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
            seed_credit(db, ids[1], 60);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let clan = f.clans().membership(f.ids[0]).unwrap().clan;

    // Data requests: the second of each pair is inside its interval.
    let data: [DataRequest; 8] = [
        (
            "ClanMembersRequest",
            Box::new(|bot| bot.clan_members_request().unwrap()),
            |m| matches!(m, ServerMessage::ClanMembers(_)),
        ),
        (
            "ClanPointsRequest",
            Box::new(|bot| bot.clan_points_request().unwrap()),
            |m| matches!(m, ServerMessage::ClanPoints(_)),
        ),
        (
            "ClanDonationsRequest",
            Box::new(|bot| bot.clan_donations_request().unwrap()),
            |m| matches!(m, ServerMessage::ClanDonations(_)),
        ),
        (
            "AllianceListRequest",
            Box::new(|bot| bot.alliance_list_request().unwrap()),
            |m| matches!(m, ServerMessage::AllianceList(_)),
        ),
        (
            "FriendListRequest",
            Box::new(|bot| bot.friend_list_request().unwrap()),
            |m| matches!(m, ServerMessage::FriendList(_)),
        ),
        (
            "MailListRequest",
            Box::new(|bot| bot.mail_list_request().unwrap()),
            |m| matches!(m, ServerMessage::MailList(_)),
        ),
        (
            "RankingRequest",
            Box::new(|bot| {
                bot.ranking_request(RankingRequest {
                    ranking: 1,
                    nation: 0,
                    page: 0,
                })
                .unwrap();
            }),
            |m| matches!(m, ServerMessage::RankingPage(_)),
        ),
        (
            "SymbolRequest",
            Box::new(move |bot| bot.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap()),
            |m| matches!(m, ServerMessage::ClanSymbol(_)),
        ),
    ];
    for (name, request, answer) in data {
        answered_once_then_ignored(&f, name, &mut b, be.entity, request, answer).await;
    }

    // State-changing requests: each accepted once, then refused `too_soon` inside its interval.
    b.clan_donate(ClanDonate { amount: 10 }).unwrap();
    f.result(&mut b, SocialAction::ClanDonate, SocialCode::Ok).await;
    b.clan_donate(ClanDonate { amount: 10 }).unwrap();
    f.result(&mut b, SocialAction::ClanDonate, SocialCode::TooSoon)
        .await;

    let method = |method| ClanMethodSet { method };
    a.clan_method_set(method(ClanMethod::Auto)).unwrap();
    f.result(&mut a, SocialAction::ClanMethod, SocialCode::Ok).await;
    a.clan_method_set(method(ClanMethod::Free)).unwrap();
    f.result(&mut a, SocialAction::ClanMethod, SocialCode::TooSoon)
        .await;

    let symbol = || SymbolUpload {
        width: 8,
        height: 8,
        pixels: [1, 2, 3, 255].repeat(64),
    };
    a.symbol_upload(symbol()).unwrap();
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    a.symbol_upload(symbol()).unwrap();
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::TooSoon)
        .await;

    a.clan_transfer(ClanTransfer { name: "Bobby".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanTransfer, SocialCode::Ok).await;
    b.clan_transfer(ClanTransfer { name: "Alice".into() }).unwrap();
    f.result(&mut b, SocialAction::ClanTransfer, SocialCode::TooSoon)
        .await;

    c.friend_add(FriendAdd { name: "Alice".into() }).unwrap();
    f.result(&mut c, SocialAction::FriendAdd, SocialCode::Ok).await;
    c.friend_add(FriendAdd { name: "Bobby".into() }).unwrap();
    f.result(&mut c, SocialAction::FriendAdd, SocialCode::TooSoon)
        .await;
    c.friend_remove(FriendRemove { name: "Alice".into() }).unwrap();
    f.result(&mut c, SocialAction::FriendRemove, SocialCode::TooSoon)
        .await;

    a.block_add(BlockAdd { name: "Carol".into() }).unwrap();
    f.result(&mut a, SocialAction::BlockAdd, SocialCode::Ok).await;
    a.block_remove(BlockRemove { name: "Carol".into() }).unwrap();
    f.result(&mut a, SocialAction::BlockRemove, SocialCode::TooSoon)
        .await;

    let letter = || MailSend {
        to: "Bobby".into(),
        subject: "Hello".into(),
        text: String::new(),
        money: 0,
        item: None,
        postage: 0,
    };
    c.mail_send(letter()).unwrap();
    f.result(&mut c, SocialAction::MailSend, SocialCode::Ok).await;
    c.mail_send(letter()).unwrap();
    f.result(&mut c, SocialAction::MailSend, SocialCode::TooSoon)
        .await;
    f.world.harness.shutdown().await.unwrap();
}
