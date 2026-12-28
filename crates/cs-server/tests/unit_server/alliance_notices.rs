//! CSS-072A (Q-2447) on the running server (TST-007): each clan's officers in `AllianceList`, and
//! the alliance's notice, set by `AllianceNoticeSet` and shown in `AllianceList`.
use cs_bot::proto::{
    AllianceAnswer, AllianceInvite, AllianceList, AllianceNoticeSet, SocialAction, SocialCode,
};

use super::clans::{Player, Social, link_alliance, seed_clan, seed_clan_with};
use super::*;

/// Duties 1 (chief, every permission, sort 0), 2 (none, sort 100), 3 (`alliance`, sort 10) and 4
/// (none, sort 20).
const DUTIES: &str = "
[[row]]
id=1
chief=true
sort=0
permissions=['invite','remove','appoint','notice','disband','transfer','alliance','symbol','points_method','clan_war','donate']
[[row]]
id=2
sort=100
[[row]]
id=3
sort=10
appointable=true
permissions=['alliance']
[[row]]
id=4
sort=20
appointable=true
";

fn social(text: &str) -> Content {
    Content::new()
        .part("social", text)
        .file("tables/clan_duties.toml", DUTIES)
}

/// Asks for the alliance list and waits for it.
async fn list(f: &Social, bot: &mut Bot) -> AllianceList {
    bot.alliance_list_request().unwrap();
    answer(f, bot).await
}

/// Waits for the next alliance list `bot` is sent.
async fn answer(f: &Social, bot: &mut Bot) -> AllianceList {
    f.receive(bot, |message| match message {
        ServerMessage::AllianceList(list) => Some(list),
        _ => None,
    })
    .await
}

/// Sends `text` as the alliance's notice and waits for the alliance list it is answered with.
async fn set_notice(f: &Social, bot: &mut Bot, text: &str) -> AllianceList {
    bot.alliance_notice_set(AllianceNoticeSet { text: text.into() })
        .unwrap();
    answer(f, bot).await
}

/// Sends `text` as the alliance's notice and waits for its refusal.
async fn refused_notice(f: &Social, bot: &mut Bot, text: &str, code: SocialCode) {
    bot.alliance_notice_set(AllianceNoticeSet { text: text.into() })
        .unwrap();
    f.result(bot, SocialAction::AllianceNotice, code).await;
}

/// The officers `list` shows for the clan `clan`, as (name, duty).
fn officers(list: &AllianceList, clan: u32) -> Vec<(String, u8)> {
    list.clans
        .iter()
        .find(|entry| entry.clan == clan)
        .unwrap_or_else(|| panic!("clan {clan} is not listed: {list:?}"))
        .officers
        .iter()
        .map(|officer| (officer.name.clone(), officer.duty))
        .collect()
}

/// The stored notice of the alliance the clan `name` leads.
async fn stored_notice(f: &Social, name: &str) -> String {
    f.stored_clan(name).await.unwrap().alliance_notice
}

/// The players of the officer tests: Blue's chief Alice, then Darryl and Carol (duty 3), Bobby and
/// Frank (duty 4) and Erin (duty 2), joined in that order; Gold's chief Gina.
const OFFICER_PLAYERS: &[Player] = &[
    ("Alice", 1, 1),
    ("Darryl", 1, 1),
    ("Carol", 1, 1),
    ("Bobby", 1, 1),
    ("Frank", 1, 1),
    ("Erin", 1, 1),
    ("Gina", 1, 1),
];

async fn launch_officers(text: &str) -> (Social, u32, u32) {
    let f = Social::launch(social(text), OFFICER_PLAYERS, |db, ids| {
        let blue = seed_clan_with(db, &ids[..6], "Blue", |_, members| {
            for (member, duty) in members.iter_mut().zip([1, 3, 3, 4, 4, 2]) {
                member.duty = duty;
            }
        });
        let gold = seed_clan(db, &ids[6..], "Gold");
        link_alliance(db, blue, gold);
    })
    .await;
    let blue = f.clans().membership(f.ids[0]).unwrap().clan;
    let gold = f.clans().membership(f.ids[6]).unwrap().clan;
    (f, blue, gold)
}

/// CSS-072A: each clan's officers are its members whose duty is in `alliances.officer_duties`
/// (whatever order the key lists them in), online or not, ordered by the duty's `sort`, then as
/// `ClanMembers` orders them (online first, then by join time), and the first
/// `alliances.officers` of them (4 by default). A clan with none of those duties has none.
#[tokio::test]
async fn css_072a_officers_are_chosen_ordered_and_capped_online_or_not() {
    let _timed = Timed::start("css_072a_officers");
    let owned = |rows: &[(&str, u8)]| -> Vec<(String, u8)> {
        rows.iter().map(|&(name, duty)| (name.to_owned(), duty)).collect()
    };
    // Darryl joined before Carol, but Carol is in the world and Darryl is not.
    let (f, blue, gold) = launch_officers("[alliances]\nofficer_duties=[4, 3]\nofficers=3\n").await;
    let (_c, _) = f.enter(2).await;
    let (mut e, _) = f.enter(5).await;
    let shown = list(&f, &mut e).await;
    assert_eq!(
        officers(&shown, blue),
        owned(&[("Carol", 3), ("Darryl", 3), ("Bobby", 4)]),
        "{shown:?}"
    );
    assert_eq!(officers(&shown, gold), [], "{shown:?}");
    f.world.harness.shutdown().await.unwrap();

    // The default of four, with the chief's duty listed too.
    let (f, blue, gold) = launch_officers("[alliances]\nofficer_duties=[1, 3, 4]\n").await;
    let (_c, _) = f.enter(2).await;
    let (mut g, _) = f.enter(6).await;
    let shown = list(&f, &mut g).await;
    assert_eq!(
        officers(&shown, blue),
        owned(&[("Alice", 1), ("Carol", 3), ("Darryl", 3), ("Bobby", 4)]),
        "{shown:?}"
    );
    assert_eq!(officers(&shown, gold), owned(&[("Gina", 1)]), "{shown:?}");
    f.world.harness.shutdown().await.unwrap();

    // `officers = 0` lists none.
    let (f, blue, _) = launch_officers("[alliances]\nofficer_duties=[3]\nofficers=0\n").await;
    let (mut e, _) = f.enter(5).await;
    assert_eq!(officers(&list(&f, &mut e).await, blue), []);
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-072A: by default no duty is an officer's and `alliances.notice_max` is 0: the list shows
/// no officers and no notice, and a notice is refused `not_allowed` (after `no_permission`, and
/// before `too_long`) with nothing stored.
#[tokio::test]
async fn css_072a_by_default_no_officers_and_notices_are_refused_not_allowed() {
    let _timed = Timed::start("css_072a_defaults");
    let f = Social::launch(
        social(""),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Gina", 1, 1)],
        |db, ids| {
            let blue = seed_clan(db, &ids[..2], "Blue");
            let gold = seed_clan(db, &ids[2..], "Gold");
            link_alliance(db, blue, gold);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    refused_notice(&f, &mut a, "Hello", SocialCode::NotAllowed).await;
    refused_notice(&f, &mut a, &"x".repeat(1024), SocialCode::NotAllowed).await;
    // Bobby's duty 2 has no `alliance`.
    refused_notice(&f, &mut b, "Hello", SocialCode::NoPermission).await;
    assert_eq!(stored_notice(&f, "Blue").await, "");
    let shown = list(&f, &mut a).await;
    assert_eq!(shown.clans.len(), 2, "{shown:?}");
    assert!(
        shown.clans.iter().all(|clan| clan.officers.is_empty()),
        "{shown:?}"
    );
    assert_eq!(shown.notice, "");
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-072A: a member of the leading clan whose duty has `alliance` sets the notice: cleaned as a
/// clan's notice (control characters removed, line breaks kept, NFC), then held to
/// `alliances.notice_max` bytes (not graphemes; `too_long` past it, changing nothing); an empty
/// text clears it. Refusals come in the order `not_in_clan`, `not_member` (a clan in no
/// alliance), `no_permission` (a member of another clan of the alliance, or of the leading clan
/// without `alliance`), `too_long`. A success is answered with the new `AllianceList` alone, also
/// inside the 3 s of a list just answered, which it leaves running; a list it answers first starts
/// none. The other members get nothing, and see the notice with their next list.
#[tokio::test]
async fn css_072a_a_leading_member_sets_the_notice_and_others_are_refused_in_order() {
    let _timed = Timed::start("css_072a_set");
    let f = Social::launch(
        social("[alliances]\nnotice_max=10\n"),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Dora", 1, 1),
            ("Erin", 1, 1),
            ("Fay", 1, 1),
        ],
        |db, ids| {
            // Blue: Alice (chief), Bobby (duty 3, `alliance`), Carol (duty 2); Gold: Dora.
            let blue = seed_clan_with(db, &ids[..3], "Blue", |_, members| members[1].duty = 3);
            let gold = seed_clan(db, &ids[3..4], "Gold");
            link_alliance(db, blue, gold);
            // Erin's clan Green is in no alliance; Fay is in no clan.
            seed_clan(db, &ids[4..5], "Green");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let (mut d, de) = f.enter(3).await;
    let (mut e, _) = f.enter(4).await;
    let (mut x, _) = f.enter(5).await;
    let blue = f.clans().membership(f.ids[0]).unwrap().clan;

    refused_notice(&f, &mut x, "Hi", SocialCode::NotInClan).await;
    // Erin's duty has `alliance`, but her clan is in no alliance.
    refused_notice(&f, &mut e, "Hi", SocialCode::NotMember).await;
    // Dora leads Gold with every permission, but Gold does not lead the alliance.
    refused_notice(&f, &mut d, "Hi", SocialCode::NoPermission).await;
    refused_notice(&f, &mut c, "Hi", SocialCode::NoPermission).await;
    refused_notice(&f, &mut c, "Far too long a notice", SocialCode::NoPermission).await;
    assert_eq!(stored_notice(&f, "Blue").await, "");

    // Bobby's list starts its 3 s; the notice is answered with the new list inside them.
    assert_eq!(list(&f, &mut b).await.notice, "");
    // Twelve bytes with a decomposed ü and a bell, ten once cleaned ("Grüße 12" in NFC).
    let shown = set_notice(&f, &mut b, "Gru\u{308}\u{7}ße 12").await;
    assert_eq!(shown.leader, blue);
    assert_eq!(shown.notice, "Grüße 12");
    assert_eq!(shown.clans.len(), 2);
    assert_eq!(stored_notice(&f, "Blue").await, "Grüße 12");
    // The 3 s still run from Bobby's request: his next one is ignored.
    let before = f.server().stale_world_requests();
    b.alliance_list_request().unwrap();
    let seen = f.drain(&mut b, be.entity, 2).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::AllianceList(_) | ServerMessage::SocialResult(_)
        )),
        "{seen:?}"
    );
    assert_eq!(f.server().stale_world_requests() - before, 1);

    // Nine graphemes in eleven bytes.
    refused_notice(&f, &mut b, "Grüße 123", SocialCode::TooLong).await;
    assert_eq!(stored_notice(&f, "Blue").await, "Grüße 12");
    // Line breaks are kept, a CR LF as one.
    assert_eq!(set_notice(&f, &mut b, "Meet\r\nat 9").await.notice, "Meet\nat 9");

    // Dora got nothing, and sees the notice with her next list.
    let seen = f.drain(&mut d, de.entity, 1).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::AllianceList(_) | ServerMessage::SocialResult(_) | ServerMessage::ClanEvent(_)
        )),
        "{seen:?}"
    );
    assert_eq!(list(&f, &mut d).await.notice, "Meet\nat 9");

    // Alice's answer starts no interval: her first request right after it is answered.
    assert_eq!(set_notice(&f, &mut a, "").await.notice, "");
    assert_eq!(stored_notice(&f, "Blue").await, "");
    assert_eq!(list(&f, &mut a).await.notice, "");
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-072A: the notice is stored with the alliance, so it is in the list after a restart, and
/// it ends with the alliance: once the leader leaves (dissolving it) it is gone from storage and
/// the leader's notice is refused `not_member`, and an alliance the same clan forms again starts
/// without one, in the list and in storage.
#[tokio::test]
async fn css_072a_the_notice_survives_a_restart_and_ends_with_the_alliance() {
    let _timed = Timed::start("css_072a_restart");
    let content = || social("[alliances]\nnotice_max=64\n");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cs.db");
    let f = Social::launch_on_file(
        content(),
        &[("Alice", 1, 1), ("Gina", 1, 1), ("Hugo", 1, 1)],
        |db, ids| {
            // Blue: Alice (chief) and Hugo; Gold: Gina.
            let blue = seed_clan(db, &[ids[0], ids[2]], "Blue");
            let gold = seed_clan(db, &ids[1..2], "Gold");
            link_alliance(db, blue, gold);
        },
        |_| (),
        &db,
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    set_notice(&f, &mut a, "Hold the bridge").await;
    drop(a);

    let f = f.restart_on_file(content(), &db).await;
    let (mut a, _) = f.enter(0).await;
    let (mut g, ge) = f.enter(1).await;
    assert_eq!(list(&f, &mut g).await.notice, "Hold the bridge");
    assert_eq!(stored_notice(&f, "Blue").await, "Hold the bridge");

    a.alliance_leave().unwrap();
    f.result(&mut a, SocialAction::AllianceLeave, SocialCode::Ok)
        .await;
    assert_eq!(stored_notice(&f, "Blue").await, "");
    refused_notice(&f, &mut a, "Again", SocialCode::NotMember).await;
    let shown = list(&f, &mut a).await;
    assert_eq!((shown.leader, shown.notice.as_str()), (0, ""));

    // Blue leads a new alliance with Gold.
    a.alliance_invite(AllianceInvite { target: ge.entity }).unwrap();
    let invite = f
        .receive(&mut g, |message| match message {
            ServerMessage::AllianceInvited(invite) => Some(invite.invite),
            _ => None,
        })
        .await;
    g.alliance_answer(AllianceAnswer { invite, accept: true })
        .unwrap();
    f.result(&mut g, SocialAction::AllianceJoin, SocialCode::Ok).await;
    let blue = f.clans().membership(f.ids[0]).unwrap().clan;
    let (mut h, _) = f.enter(2).await;
    let shown = list(&f, &mut h).await;
    assert_eq!(
        (shown.leader, shown.clans.len(), shown.notice.as_str()),
        (blue, 2, "")
    );
    assert_eq!(stored_notice(&f, "Blue").await, "");
    f.world.harness.shutdown().await.unwrap();
}
