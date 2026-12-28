//! specs/32 MSG-053, specs/49 CSS-035 (Q-2485): an `ok` `SocialResult` repeats the character or
//! clan its request named, in the stored spelling, in `name`, and an amount paid or given in
//! `amount`, so a client's `{name}` and `{amount}` are never empty. Every request types the name
//! in another case than the stored one.
//!
//! The engine's own test profile has no `social.results` rows (its `results` is empty), so the
//! actions are listed here: `clan_create`, `clan_remove`, `clan_duty`, `clan_transfer`,
//! `clan_donate`, `alliance_remove`, `friend_add`, `friend_remove`, `block_add`, `block_remove`,
//! `mail_send`, `room_enter` and `room_kick`.

use cs_bot::proto::{
    AllianceRemove, BlockAdd, BlockRemove, ClanDonate, ClanRemove, ClanSetDuty, ClanTransfer, FriendAdd,
    FriendRemove, MailSend, RoomCreate, RoomEnter, RoomKick, SocialAction as Action, SocialCode as Code,
    SocialResult,
};
use cs_storage::StatValue;

use super::clans::{Social, clan_create, link_alliance, seed_clan, seed_state};
use super::*;

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

/// What an `ok` result carried: its action, `name` and `amount`.
type Carried = (Action, Option<String>, Option<u64>);

/// The next `ok` result for `action`, as [`Carried`].
async fn ok(f: &Social, bot: &mut Bot, action: Action) -> Carried {
    let SocialResult { name, amount, .. } = f.result(bot, action, Code::Ok).await;
    (action, name, amount)
}

/// The expected [`Carried`] of each action, so a failure shows every action at once.
fn expected(rows: &[(Action, Option<&str>, Option<u64>)]) -> Vec<Carried> {
    rows.iter()
        .map(|&(action, name, amount)| (action, name.map(str::to_owned), amount))
        .collect()
}

/// The chief (1), the join duty (2) and an appointable one (3), each allowed to donate.
const DUTIES: &str = "
[[row]]
id=1
chief=true
sort=0
permissions=['invite','remove','appoint','notice','disband','transfer','alliance','donate']
[[row]]
id=2
sort=100
permissions=['donate']
[[row]]
id=3
sort=10
appointable=true
permissions=['donate']
";

/// MSG-053, CSS-035, CSS-060 (Q-2485): a creation repeats the new clan's name and its price; a
/// removal, an appointment and a handover repeat the member's stored name (the handover the new
/// chief's); a donation repeats the amount added.
#[tokio::test]
async fn msg_053_q_2485_clan_ok_results_repeat_the_stored_name_and_the_amount() {
    let _timed = Timed::start("msg_053_q_2485_clan");
    let f = Social::launch(
        social("[clans]\ncreate_cost=40\ncreate_level=3\npoints_counter='clan_credit'\n")
            .file("tables/stats.toml", "[[row]]\nid=31\nkey='clan_credit'")
            .file("tables/clan_duties.toml", DUTIES),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..3], "Blue");
            seed_state(db, ids[2], |state| {
                state.stats.push(StatValue { id: 31, value: 60 })
            });
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut c, _) = f.enter(2).await;
    let (mut d, _) = f.enter(3).await;
    let mut seen = Vec::new();
    clan_create(&d, "Gold");
    seen.push(ok(&f, &mut d, Action::ClanCreate).await);
    a.clan_remove(ClanRemove { name: "bOBBY".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::ClanRemove).await);
    a.clan_set_duty(ClanSetDuty {
        name: "cAROL".into(),
        duty: 3,
    })
    .unwrap();
    seen.push(ok(&f, &mut a, Action::ClanDuty).await);
    c.clan_donate(ClanDonate { amount: 26 }).unwrap();
    seen.push(ok(&f, &mut c, Action::ClanDonate).await);
    a.clan_transfer(ClanTransfer { name: "cAROL".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::ClanTransfer).await);
    assert_eq!(
        seen,
        expected(&[
            (Action::ClanCreate, Some("Gold"), Some(40)),
            (Action::ClanRemove, Some("Bobby"), None),
            (Action::ClanDuty, Some("Carol"), None),
            (Action::ClanDonate, None, Some(26)),
            (Action::ClanTransfer, Some("Carol"), None),
        ])
    );
    f.world.harness.shutdown().await.unwrap();
}

/// MSG-053 (Q-2485): removing a clan from the alliance names it by id; the result repeats the
/// removed clan's stored name.
#[tokio::test]
async fn msg_053_q_2485_an_alliance_removal_repeats_the_removed_clans_name() {
    let _timed = Timed::start("msg_053_q_2485_alliance");
    let f = Social::launch(social(""), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        let blue = seed_clan(db, &ids[..1], "Blue");
        let gold = seed_clan(db, &ids[1..], "Gold");
        link_alliance(db, blue, gold);
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let gold = f.clans().membership(f.ids[1]).unwrap().clan;
    a.alliance_remove(AllianceRemove { clan: gold }).unwrap();
    let seen = vec![ok(&f, &mut a, Action::AllianceRemove).await];
    assert_eq!(seen, expected(&[(Action::AllianceRemove, Some("Gold"), None)]));
    f.world.harness.shutdown().await.unwrap();
}

/// MSG-053 (Q-2485): adding and removing a friend or a block repeats the listed character's
/// stored name.
#[tokio::test]
async fn msg_053_q_2485_friend_and_block_changes_repeat_the_stored_name() {
    let _timed = Timed::start("msg_053_q_2485_contacts");
    let f = Social::launch(
        social("[friends]\ninterval=0\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let mut seen = Vec::new();
    a.friend_add(FriendAdd { name: "bOBBY".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::FriendAdd).await);
    a.friend_remove(FriendRemove { name: "BOBBY".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::FriendRemove).await);
    a.block_add(BlockAdd { name: "bobby".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::BlockAdd).await);
    a.block_remove(BlockRemove { name: "bObBy".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::BlockRemove).await);
    assert_eq!(
        seen,
        expected(&[
            (Action::FriendAdd, Some("Bobby"), None),
            (Action::FriendRemove, Some("Bobby"), None),
            (Action::BlockAdd, Some("Bobby"), None),
            (Action::BlockRemove, Some("Bobby"), None),
        ])
    );
    f.world.harness.shutdown().await.unwrap();
}

/// MSG-053 (Q-2485): a letter's result repeats the receiver's stored name and the money the
/// letter gives; a letter without money has no amount (the postage is not given).
#[tokio::test]
async fn msg_053_q_2485_a_sent_letter_repeats_the_receiver_and_the_money_given() {
    let _timed = Timed::start("msg_053_q_2485_mail");
    let f = Social::launch(
        social("[mail]\ninterval=0\ncapacity=5\n").file(
            "profile/rules/mail.luau",
            "return { mail_postage = function(_, money, item) return if money > 0 then 3 else 2 end }",
        ),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let letter = |money, postage| MailSend {
        to: "bOBBY".into(),
        subject: "Hello".into(),
        text: String::new(),
        money,
        item: None,
        postage,
    };
    let mut seen = Vec::new();
    a.mail_send(letter(15, 3)).unwrap();
    seen.push(ok(&f, &mut a, Action::MailSend).await);
    a.mail_send(letter(0, 2)).unwrap();
    seen.push(ok(&f, &mut a, Action::MailSend).await);
    assert_eq!(
        seen,
        expected(&[
            (Action::MailSend, Some("Bobby"), Some(15)),
            (Action::MailSend, Some("Bobby"), None),
        ])
    );
    f.world.harness.shutdown().await.unwrap();
}

/// MSG-053 (Q-2485): entering a room names its owner (by id) and a kick names a member; each
/// result repeats that character's stored name.
#[tokio::test]
async fn msg_053_q_2485_room_entry_and_kick_repeat_the_stored_name() {
    let _timed = Timed::start("msg_053_q_2485_rooms");
    let f = Social::launch(social(""), &[("Alice", 1, 1), ("Bobby", 1, 1)], |_, _| {}).await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let mut seen = Vec::new();
    a.room_create(RoomCreate {
        name: "Room".into(),
        limit: 2,
        password: String::new(),
    })
    .unwrap();
    seen.push(ok(&f, &mut a, Action::RoomCreate).await);
    b.room_enter(RoomEnter {
        owner: alice.entity,
        password: String::new(),
    })
    .unwrap();
    seen.push(ok(&f, &mut b, Action::RoomEnter).await);
    a.room_kick(RoomKick { name: "bOBBY".into() }).unwrap();
    seen.push(ok(&f, &mut a, Action::RoomKick).await);
    assert_eq!(
        seen,
        expected(&[
            (Action::RoomCreate, None, None),
            (Action::RoomEnter, Some("Alice"), None),
            (Action::RoomKick, Some("Bobby"), None),
        ])
    );
    f.world.harness.shutdown().await.unwrap();
}
