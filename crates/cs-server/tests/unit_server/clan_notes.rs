//! CSS-050A and CSS-037 (Q-2425) on the running server (TST-007): a member's own note, set by
//! `ClanMemberNoteSet` and shown in `ClanMembers`, and the last online time the list carries for
//! a member not in the world.
use cs_bot::proto::{ClanInvite, ClanMemberNoteSet, ClanMembers, ClanRemove, SocialAction, SocialCode};

use super::clans::{Social, answer, seed_clan, seed_clan_with, to_character_select};
use super::*;

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

/// Sends `text` as the note of `bot` and waits for the member list it is answered with.
async fn set_note(f: &Social, bot: &mut Bot, text: &str) -> ClanMembers {
    bot.clan_member_note_set(ClanMemberNoteSet { text: text.into() })
        .unwrap();
    f.receive(bot, |message| match message {
        ServerMessage::ClanMembers(list) => Some(list),
        _ => None,
    })
    .await
}

/// Sends `text` as the note of `bot` and waits for its refusal, answered as a notice is.
async fn refused_note(f: &Social, bot: &mut Bot, text: &str, code: SocialCode) {
    bot.clan_member_note_set(ClanMemberNoteSet { text: text.into() })
        .unwrap();
    f.result(bot, SocialAction::ClanNotice, code).await;
}

/// The note `list` shows for `name`.
fn note<'a>(list: &'a ClanMembers, name: &str) -> &'a str {
    &list
        .members
        .iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed: {list:?}"))
        .note
}

/// The stored note of `character`.
async fn stored_note(f: &Social, character: CharId) -> Option<String> {
    let (_, members) = f.stored().await;
    members
        .into_iter()
        .find(|member| member.character == character)
        .map(|member| member.note)
}

/// CSS-050A: `clans.note_max` is 0 by default, and a member's note is then refused
/// `not_allowed` and nothing is stored.
#[tokio::test]
async fn css_050a_notes_are_off_by_default_and_refused_not_allowed() {
    let _timed = Timed::start("css_050a_off");
    let f = Social::launch(social(""), &[("Alice", 1, 1)], |db, ids| {
        seed_clan(db, ids, "Blue");
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    refused_note(&f, &mut a, "Hi", SocialCode::NotAllowed).await;
    assert_eq!(stored_note(&f, f.ids[0]).await.as_deref(), Some(""));
    assert_eq!(note(&f.members(&mut a).await, "Alice"), "");
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-050A: a note is cleaned as a notice but without line breaks (they are removed), counted
/// in graphemes up to `clans.note_max` (`too_long` past it, changing nothing), and an empty text
/// clears it. The sender gets the new `ClanMembers` at once, inside the interval of CSS-037,
/// and no other member gets an event or a list. A sender without a clan gets `not_in_clan`, as
/// a notice does.
#[tokio::test]
async fn css_050a_a_note_is_cleaned_limited_cleared_and_answered_with_the_list() {
    let _timed = Timed::start("css_050a_set");
    let f = Social::launch(
        social("[clans]\nnote_max=5\nlist_interval=600\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    // The list starts its interval; the next request inside it is ignored.
    assert_eq!(note(&f.members(&mut a).await, "Alice"), "");
    a.clan_members_request().unwrap();
    f.drain(&mut b, be.entity, 1).await;

    // Five graphemes in seven bytes.
    let list = set_note(&f, &mut a, "Grüße").await;
    assert_eq!(note(&list, "Alice"), "Grüße");
    assert_eq!(note(&list, "Bobby"), "");
    assert_eq!(stored_note(&f, f.ids[0]).await.as_deref(), Some("Grüße"));
    refused_note(&f, &mut a, "Grüße!", SocialCode::TooLong).await;
    assert_eq!(stored_note(&f, f.ids[0]).await.as_deref(), Some("Grüße"));
    // Five graphemes of two code points each: a letter and a combining accent NFC keeps apart.
    let accents = "x\u{301}".repeat(5);
    assert_eq!(note(&set_note(&f, &mut a, &accents).await, "Alice"), accents);
    // Line breaks are removed, so seven graphemes with them make five.
    let list = set_note(&f, &mut a, "Ab\ncd\r\nE").await;
    assert_eq!(note(&list, "Alice"), "AbcdE");
    let list = set_note(&f, &mut a, "").await;
    assert_eq!(note(&list, "Alice"), "");
    assert_eq!(stored_note(&f, f.ids[0]).await.as_deref(), Some(""));

    let seen = f.drain(&mut b, be.entity, 2).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::ClanEvent(_) | ServerMessage::ClanMembers(_) | ServerMessage::SocialResult(_)
        )),
        "{seen:?}"
    );
    // Bobby's own note is his alone.
    let list = set_note(&f, &mut b, "Scout").await;
    assert_eq!((note(&list, "Alice"), note(&list, "Bobby")), ("", "Scout"));

    refused_note(&f, &mut c, "Hi", SocialCode::NotInClan).await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-037 (Q-2425): a member not in the world carries its last online time in `ClanMembers`,
/// and a member in the world none; a member who leaves the world carries the time stored then.
#[tokio::test]
async fn css_037_q2425_an_offline_member_carries_its_last_online_and_an_online_one_none() {
    let _timed = Timed::start("css_037_last_online_sent");
    const T: i64 = 1_700_000_123;
    let f = Social::launch(
        social("[clans]\nlist_interval=0\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids| {
            seed_clan_with(db, ids, "Blue", |_, members| members[1].last_online = T);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let list = f.members(&mut a).await;
    let rows: Vec<_> = list
        .members
        .iter()
        .map(|member| (member.name.as_str(), member.online, member.last_online))
        .collect();
    assert_eq!(rows, [("Alice", true, None), ("Bobby", false, Some(T as u64))]);

    let (mut b, _) = f.enter(1).await;
    let list = f.members(&mut a).await;
    assert_eq!(list.members[1].last_online, None, "{list:?}");
    to_character_select(&f, &mut b).await;
    let (_, members) = f.stored().await;
    let left = members
        .iter()
        .find(|m| m.character == f.ids[1])
        .unwrap()
        .last_online;
    assert!(left > T, "{left}");
    let list = f.members(&mut a).await;
    assert_eq!(
        (list.members[1].online, list.members[1].last_online),
        (false, Some(left as u64)),
        "{list:?}"
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-050A: a note is stored with the member, so it is in the list after a restart (the
/// offline member's too), and it ends with the membership: a member who leaves, or is removed,
/// and joins again has none, in the list and in storage.
#[tokio::test]
async fn css_050a_a_note_survives_a_restart_and_ends_with_the_membership() {
    let _timed = Timed::start("css_050a_restart");
    let content = || social("[clans]\nnote_max=10\nlist_interval=0\n");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cs.db");
    let f = Social::launch_on_file(
        content(),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids| {
            seed_clan(db, ids, "Blue");
        },
        |_| (),
        &db,
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    set_note(&f, &mut a, "Chief").await;
    set_note(&f, &mut b, "Scout").await;
    drop((a, b));

    let f = f.restart_on_file(content(), &db).await;
    let (mut a, _) = f.enter(0).await;
    let list = f.members(&mut a).await;
    assert_eq!((note(&list, "Alice"), note(&list, "Bobby")), ("Chief", "Scout"));

    // Leaving ends the note.
    let (mut b, be) = f.enter(1).await;
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    assert_eq!(stored_note(&f, f.ids[1]).await, None);
    let invite = f.invite(&a, &mut b, be.entity).await;
    answer(&b, invite, true);
    f.result(&mut b, SocialAction::ClanJoin, SocialCode::Ok).await;
    assert_eq!(note(&f.members(&mut a).await, "Bobby"), "");
    assert_eq!(stored_note(&f, f.ids[1]).await.as_deref(), Some(""));

    // So does being removed.
    set_note(&f, &mut b, "Again").await;
    a.clan_remove(ClanRemove { name: "Bobby".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    a.clan_invite(ClanInvite { target: be.entity }).unwrap();
    let invite = f
        .receive(&mut b, |message| match message {
            ServerMessage::ClanInvited(invite) => Some(invite.invite),
            _ => None,
        })
        .await;
    answer(&b, invite, true);
    f.result(&mut b, SocialAction::ClanJoin, SocialCode::Ok).await;
    let list = f.members(&mut a).await;
    assert_eq!((note(&list, "Alice"), note(&list, "Bobby")), ("Chief", ""));
    assert_eq!(stored_note(&f, f.ids[1]).await.as_deref(), Some(""));
    f.world.harness.shutdown().await.unwrap();
}
