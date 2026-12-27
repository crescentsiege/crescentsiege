//! Clan and social replies (specs/32 MSG-053, MSG-054) on the running server.

use cs_bot::proto::{
    BlockAdd, BlockRemove, ClanCreate, FriendAdd, FriendRemove, InventoryReason, MailAttachment, MailDelete,
    MailSend, MailTake, Pos, SocialAction, SocialCode,
};

use super::*;

/// The clan and social messages in `seen`, in order.
fn social_kinds(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Clan => {
                Some(format!("inventory {:?}", update.money))
            }
            ServerMessage::ClanInfo(info) => Some(format!("info {}", info.clan.is_some())),
            ServerMessage::EntitySocial(social) => Some(format!("social {}", social.id)),
            ServerMessage::ClanMembers(members) => Some(format!("members {}", members.members.len())),
            ServerMessage::SocialResult(result) => {
                Some(format!("result {:?} {:?}", result.action, result.code))
            }
            _ => None,
        })
        .collect()
}

/// Everything `bot` is sent until `last` has arrived and a zone round trip after it, ticking
/// the zone between round trips (clan changes are applied by the zone's ticks).
async fn answered(
    world: &World,
    bot: &mut Bot,
    entity: EntityId,
    last: impl Fn(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    answered_by(world, async || zone_barrier(bot, entity).await, last).await
}

/// Round trips through `trip`, with a tick of zone 1 before each one after the first, until
/// `last` has arrived; everything the round trips collected. A request's answer can wait on
/// work off the zone (its storage write), so only the watchdog ends the wait, not a number of
/// ticks.
async fn answered_by(
    world: &World,
    mut trip: impl AsyncFnMut() -> Vec<ServerMessage>,
    last: impl Fn(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    let mut first = true;
    stepped(
        world,
        async || {
            if !std::mem::take(&mut first) {
                world.tick_zone(WORLD, 1, 1).await.unwrap();
            }
            trip().await
        },
        |seen| seen.iter().any(&last),
    )
    .await
}

/// MSG-053: every state-changing clan request gets exactly one `SocialResult` with its action,
/// after the updates of its change (the payment's `InventoryUpdate` first); a refusal gets the
/// result alone; a data request is answered by its data message only. MSG-054: the messages
/// follow the order of the changes: the creation's `InventoryUpdate`, then `ClanInfo` before the
/// `EntitySocial` of the same change, then the result; a player near by gets the `EntitySocial`.
#[tokio::test]
async fn msg_053_054_clan_creation_pays_then_informs_then_answers_once() {
    let _timed = Timed::start("msg_053_054");
    let world = World::start(Content::new().part(
        "social",
        "[clans]\ncreate_cost = 40\n[clans.name]\nchars = 'ascii_alnum'\n",
    ))
    .await;
    let alice = world.player(Seed::new("Alice").money(100)).await;
    let bobby = world.player(Seed::new("Bobby").at(6.5, 4.0).money(100)).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    let create = |bot: &Bot, name: &str| {
        bot.clan_create(ClanCreate {
            name: name.to_owned(),
        })
        .unwrap()
    };
    let result_of = |action: SocialAction| move |message: &ServerMessage| matches!(message, ServerMessage::SocialResult(result) if result.action == action);

    // A refused request: its result alone.
    create(&a, "!");
    assert_eq!(
        social_kinds(&answered(&world, &mut a, a_entity, result_of(SocialAction::ClanCreate)).await),
        ["result ClanCreate NameInvalid"]
    );
    // The creation: the payment, the clan, the tag, then the result.
    create(&a, "Blue");
    assert_eq!(
        social_kinds(&answered(&world, &mut a, a_entity, result_of(SocialAction::ClanCreate)).await),
        [
            "inventory Some(60)".to_owned(),
            "info true".to_owned(),
            format!("social {a_entity}"),
            "result ClanCreate Ok".to_owned(),
        ]
    );
    // Nothing more for either request.
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    let seen = zone_barrier(&mut a, a_entity).await;
    assert!(social_kinds(&seen).is_empty(), "{seen:?}");
    // The player near by sees the new tag and no clan reply.
    let seen = zone_barrier(&mut b, b_entity).await;
    assert_eq!(social_kinds(&seen), [format!("social {a_entity}")]);

    // A data request: the data alone.
    a.clan_members_request().unwrap();
    let seen = answered(&world, &mut a, a_entity, |message| {
        matches!(message, ServerMessage::ClanMembers(_))
    })
    .await;
    assert_eq!(social_kinds(&seen), ["members 1"]);
    let seen = zone_barrier(&mut a, a_entity).await;
    assert!(social_kinds(&seen).is_empty(), "{seen:?}");
    // A second creation is refused once, and changes nothing.
    create(&a, "Red");
    assert_eq!(
        social_kinds(&answered(&world, &mut a, a_entity, result_of(SocialAction::ClanCreate)).await),
        ["result ClanCreate AlreadyInClan"]
    );
    assert_eq!(world.saved(alice).await.money, 60);
    drop((a, b));
    world.end().await;
}

/// CSS-110's mail checks (Q-1559): a sender of nation 1 with 7 money, a `no_trade` item at (1, 0)
/// and a plain one at (1, 1); receivers of a one-letter mailbox, nations not crossed, a postage of
/// 2, money at most 1,000, a 5 s interval, and `mail_allowed` refusing a receiver in zone 2.
fn mail_content() -> Content {
    mail_content_with("", "")
}

/// [`mail_content`] with `extra` lines added to its `[mail]` table and `postage` lines to
/// `[mail.postage]`.
fn mail_content_with(extra: &str, postage: &str) -> Content {
    // `extra` may set its own capacity.
    let capacity = if extra.contains("capacity") {
        ""
    } else {
        "capacity = 1\n"
    };
    Content::new()
        .part(
            "social",
            &format!(
                "[friends]\ninterval = 0\n\
                 [mail]\n{capacity}money_max = 1000\ncross_nation = false\ninterval = 5\n{extra}\n\
                 [mail.postage]\nletter = 2\n{postage}"
            ),
        )
        .rules(
            "return {\n\
               regen = function() return {hp = 0, mp = 0} end,\n\
               mail_allowed = function(_, receiver) return if receiver.zone == 2 then 'level_too_low' else 'ok' end,\n\
             }",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid = 501\nname = 'test.letter'\nweight = 1\nstack_max = 20\n\
             [[row]]\nid = 502\nname = 'test.bound'\nweight = 1\nstack_max = 20\nflags = ['no_trade']\n\
             [[row]]\nid = 503\nname = 'test.parcel'\nweight = 1\nstack_max = 20\n\
             [[row]]\nid = 504\nname = 'test.anvil'\nweight = 9\nstack_max = 1\n",
        )
}

fn mail_items() -> Vec<cs_storage::InventorySlot> {
    vec![
        instance(1, 0, (1 << 48) + 7001, 502, 1),
        instance(1, 1, (1 << 48) + 7002, 501, 2),
    ]
}

/// A letter with no money, item or text.
fn letter(to: &str, postage: u64) -> MailSend {
    MailSend {
        to: to.to_owned(),
        subject: "Hello".to_owned(),
        text: String::new(),
        money: 0,
        item: None,
        postage,
    }
}

/// The code of the one `SocialResult` for `action` that `bot` gets next.
async fn social_code(world: &World, bot: &mut Bot, entity: EntityId, action: SocialAction) -> SocialCode {
    let seen = answered(
        world,
        bot,
        entity,
        |message| matches!(message, ServerMessage::SocialResult(result) if result.action == action),
    )
    .await;
    let codes: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SocialResult(result) if result.action == action => Some(result.code),
            _ => None,
        })
        .collect();
    assert_eq!(codes.len(), 1, "{seen:#?}");
    codes[0]
}

/// Send `letter` and return its result's code.
async fn mail(world: &World, bot: &mut Bot, entity: EntityId, letter: MailSend) -> SocialCode {
    bot.mail_send(letter).unwrap();
    social_code(world, bot, entity, SocialAction::MailSend).await
}

/// CSS-110 (Q-1559): the sender's own state is checked first. A dead sender's letter to a name
/// that does not exist, failing every other check too, is refused `dead`, and again on a retry
/// at once (the refusal starts no interval).
#[tokio::test]
async fn css_110_dead_sender_is_refused_dead_before_the_receiver_and_every_other_check() {
    let _timed = Timed::start("css_110_dead");
    let world = World::start(mail_content()).await;
    let alice = world
        .player(Seed::new("Alice").money(7).items(mail_items()))
        .await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    world.zone(CombatTestCommand::Kill(a_entity)).await;
    let mut all_wrong = letter("Nobody", 1);
    all_wrong.subject = "a".repeat(33);
    all_wrong.money = 1_001;
    all_wrong.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 5,
    });
    // A dead player's `TargetHpRequest` is not answered, so the round trips go through the session.
    for _ in 0..2 {
        a.mail_send(all_wrong.clone()).unwrap();
        let seen = answered_by(&world, async || session_barrier(&mut a).await, |message| {
            matches!(message, ServerMessage::SocialResult(result) if result.action == SocialAction::MailSend)
        })
        .await;
        let codes: Vec<_> = seen
            .iter()
            .filter_map(|message| match message {
                ServerMessage::SocialResult(result) if result.action == SocialAction::MailSend => {
                    Some(result.code)
                }
                _ => None,
            })
            .collect();
        assert_eq!(codes, [SocialCode::Dead]);
    }
    drop(a);
    world.end().await;
}

/// CSS-110: the bounds are inclusive: a subject of `mail.subject_max` (32) bytes, a text of
/// `mail.text_max` (512) bytes and money of exactly `mail.money_max` (1,000) are sent.
#[tokio::test]
async fn css_110_a_letter_at_every_bound_is_sent() {
    let _timed = Timed::start("css_110_bounds");
    let world = World::start(mail_content()).await;
    let alice = world.player(Seed::new("Alice").money(1_002)).await;
    world.player(Seed::new("Bobby")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let mut send = letter("Bobby", 2);
    send.subject = "s".repeat(32);
    send.text = "t".repeat(512);
    send.money = 1_000;
    assert_eq!(mail(&world, &mut a, a_entity, send).await, SocialCode::Ok);
    assert_eq!(world.saved(alice).await.money, 0);
    drop(a);
    world.end().await;
}

/// CSS-110: without a `mail_postage` rule the postage is the largest of `mail.postage.letter`,
/// `.money` when money is sent and `.item` when an item is attached (2, 3 and 4 here); a
/// different `postage` is `price_changed`.
#[tokio::test]
async fn css_110_default_postage_is_the_largest_part_that_applies() {
    let _timed = Timed::start("css_110_postage");
    let world = World::start(mail_content_with("", "money = 3\nitem = 4\n")).await;
    let alice = world
        .player(
            Seed::new("Alice")
                .money(100)
                .items(vec![instance(1, 1, (1 << 48) + 7002, 501, 2)]),
        )
        .await;
    for name in ["Bobby", "Carla", "Dania"] {
        world.player(Seed::new(name)).await;
    }
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let attached = Some(MailAttachment {
        pos: Pos { area: 1, index: 1 },
        count: 1,
    });
    for (to, money, item, postage) in [
        ("Bobby", 0, None, 2),
        ("Carla", 10, None, 3),
        ("Dania", 10, attached, 4),
    ] {
        let mut send = letter(to, postage + 1);
        send.money = money;
        send.item = item;
        assert_eq!(
            mail(&world, &mut a, a_entity, send.clone()).await,
            SocialCode::PriceChanged,
            "{send:?}"
        );
        send.postage = postage - 1;
        assert_eq!(
            mail(&world, &mut a, a_entity, send.clone()).await,
            SocialCode::PriceChanged,
            "{send:?}"
        );
        send.postage = postage;
        assert_eq!(
            mail(&world, &mut a, a_entity, send.clone()).await,
            SocialCode::Ok,
            "{send:?}"
        );
        world.advance(Duration::from_secs(5)).await.unwrap();
    }
    assert_eq!(world.saved(alice).await.money, 100 - 2 - 13 - 14);
    drop(a);
    world.end().await;
}

/// CSS-111, ISV-110: a sent letter logs what left the sender with kind `mail`: the money (to the
/// receiver) only when money or an item is sent, and the postage (to no one) only when it is not
/// zero. A plain letter with postage 2 logs just the postage; one with 10 money and postage 3
/// logs both. Taking logs the money taken (CSS-113) and nothing for a plain letter; the mail
/// list shows `mail.capacity` (CSS-112).
#[tokio::test]
async fn css_111_mail_logs_money_only_when_sent_and_postage_only_when_charged() {
    let _timed = Timed::start("css_111_mail_log");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = World::start_on_file(mail_content_with("capacity = 3", "money = 3\n"), |_| (), &db).await;
    let alice = world.player(Seed::new("Alice").money(100)).await;
    let bobby = world.player(Seed::new("Bobby")).await;
    let carla = world.player(Seed::new("Carla")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    let (mut c, c_entity, _) = world.join("Carla", carla).await;
    let rows = || -> Vec<(i64, Option<i64>)> {
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.prepare("SELECT money, to_character FROM item_log WHERE kind = 'mail' ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 2)).await,
        SocialCode::Ok
    );
    assert_eq!(rows(), [(2, None)]);
    world.advance(Duration::from_secs(5)).await.unwrap();
    let mut send = letter("Carla", 3);
    send.money = 10;
    assert_eq!(mail(&world, &mut a, a_entity, send).await, SocialCode::Ok);
    let carla_id = Some(i64::try_from(carla.0).unwrap());
    assert_eq!(rows(), [(2, None), (10, carla_id), (3, None)]);
    // Taking logs what the letter held: nothing for the plain letter, the money for Carla's.
    for (bot, entity) in [(&mut b, b_entity), (&mut c, c_entity)] {
        bot.mail_list_request().unwrap();
        let seen = answered(&world, bot, entity, |message| {
            matches!(message, ServerMessage::MailList(_))
        })
        .await;
        let (id, capacity) = seen
            .iter()
            .find_map(|message| match message {
                ServerMessage::MailList(list) => Some((list.letters[0].id, list.capacity)),
                _ => None,
            })
            .unwrap();
        // CSS-112: the list carries the mailbox capacity.
        assert_eq!(capacity, 3);
        bot.mail_take(MailTake { id }).unwrap();
        assert_eq!(
            social_code(&world, bot, entity, SocialAction::MailTake).await,
            SocialCode::Ok
        );
    }
    assert_eq!(rows(), [(2, None), (10, carla_id), (3, None), (10, carla_id)]);
    drop((a, b, c));
    world.end().await;
}

/// TST-007: a step of [`stepped`] that found nothing is followed by a storage round trip, so the
/// next step begins with every storage request queued before it taken up. A wait then spends a
/// round trip of the bot's (a rate-limited request, on a limits clock that stands still) per
/// hand-off of the work it waits for, however late the storage thread runs. Without it, the
/// letters of CSS-111's test, on a database file with a starved storage thread, outlasted the
/// combat bucket's 400 round trips, and the dropped one never returned.
#[tokio::test]
async fn tst_007_a_step_that_found_nothing_waits_for_the_storage_thread() {
    let _timed = Timed::start("tst_007_stepped_storage");
    let world = World::start(Content::new()).await;
    let steps = std::cell::Cell::new(0_u32);
    let mut written: Option<cs_storage::StorageReply<()>> = None;
    stepped(
        &world,
        async || {
            if let Some(mut reply) = written.take() {
                assert!(
                    reply.try_recv().unwrap().is_some(),
                    "step {} began before the storage thread took up the previous step's write",
                    steps.get() + 1
                );
            }
            steps.set(steps.get() + 1);
            let value = steps.get().to_string();
            written = Some(world.storage().kv_set("unit-test-step", value).unwrap());
            Vec::new()
        },
        |_| steps.get() == 16,
    )
    .await;
    written.unwrap().await.unwrap();
    world.end().await;
}

/// CSS-113: a take that does not fit is refused and leaves the letter: over the carried weight
/// (3 here) `too_heavy`, money over `inventory.money_max` (1,000) `money_limit`, and no free bag
/// place `no_space` (checked before the weight); one that fits is taken.
#[tokio::test]
async fn css_113_take_refusals_heavy_money_limit_and_no_space() {
    let _timed = Timed::start("css_113_take_refusals");
    let areas = "[[row]]\nid=0\nkey='equipment'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=3\n";
    let world = World::start(
        mail_content_with("capacity = 5", "")
            .file("tables/inventory_areas.toml", areas)
            .part("items", "[inventory]\nmoney_max=1000\ncapacity=3\n"),
    )
    .await;
    let alice = world
        .player(Seed::new("Alice").money(100).items(vec![
            instance(1, 0, (1 << 48) + 7101, 504, 1),
            instance(1, 1, (1 << 48) + 7102, 501, 2),
            instance(1, 2, (1 << 48) + 7103, 503, 1),
        ]))
        .await;
    let bobby = world
        .player(Seed::new("Bobby").money(995).items(vec![
            instance(1, 0, (1 << 48) + 7104, 502, 1),
            instance(1, 1, (1 << 48) + 7105, 502, 1),
        ]))
        .await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    for (money, index, code) in [
        (0, Some(0), SocialCode::TooHeavy),
        (10, None, SocialCode::MoneyLimit),
        (0, Some(1), SocialCode::Ok),
        (0, Some(2), SocialCode::NoSpace),
    ] {
        let mut send = letter("Bobby", 2);
        send.money = money;
        send.item = index.map(|index| MailAttachment {
            pos: Pos { area: 1, index },
            count: 1,
        });
        assert_eq!(mail(&world, &mut a, a_entity, send).await, SocialCode::Ok);
        b.mail_list_request().unwrap();
        let seen = answered(&world, &mut b, b_entity, |message| {
            matches!(message, ServerMessage::MailList(_))
        })
        .await;
        let id = seen
            .iter()
            .find_map(|message| match message {
                ServerMessage::MailList(list) => Some(list.letters[0].id),
                _ => None,
            })
            .unwrap();
        b.mail_take(MailTake { id }).unwrap();
        assert_eq!(
            social_code(&world, &mut b, b_entity, SocialAction::MailTake).await,
            code,
            "{money} {index:?}"
        );
        world.advance(Duration::from_secs(5)).await.unwrap();
    }
    let saved = world.saved(bobby).await;
    assert_eq!((saved.money, saved.inventory.len()), (995, 3));
    drop((a, b));
    world.end().await;
}

/// CSS-110: the attached item must be in a bag place the sender may use: one in a locked-out bag is
/// `stale`; one matching `mail.refuse_items` is `item_not_allowed`, and so is a whole stack whose
/// removal would strand items (the pouch enabling a non-empty area, ISV-010).
#[tokio::test]
async fn css_110_an_item_in_a_locked_bag_or_refused_by_condition_is_not_sent() {
    let _timed = Timed::start("css_110_item_places");
    let areas = "[[row]]\nid=0\nkey='equipment'\nkind='worn'\n\
                 [[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=32\n\
                 [[row]]\nid=3\nkey='locked'\nkind='bag'\nsize=4\nlocked_out=true\n\
                 [[row]]\nid=5\nkey='pouch'\nkind='extra'\nsize=2\nenabled_by={area=1, index=2}\n";
    let world = World::start(
        mail_content_with("refuse_items = 'number = 503'", "").file("tables/inventory_areas.toml", areas),
    )
    .await;
    let alice = world
        .player(Seed::new("Alice").money(7).items(vec![
            instance(3, 0, (1 << 48) + 7003, 501, 2),
            instance(1, 1, (1 << 48) + 7004, 503, 2),
            instance(1, 2, (1 << 48) + 7005, 501, 1),
            instance(5, 0, (1 << 48) + 7006, 501, 1),
        ]))
        .await;
    world.player(Seed::new("Bobby")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let mut send = letter("Bobby", 2);
    for (area, index, code) in [
        (3, 0, SocialCode::Stale),
        (1, 1, SocialCode::ItemNotAllowed),
        (1, 2, SocialCode::ItemNotAllowed),
    ] {
        send.item = Some(MailAttachment {
            pos: Pos { area, index },
            count: 1,
        });
        assert_eq!(mail(&world, &mut a, a_entity, send.clone()).await, code);
    }
    drop(a);
    world.end().await;
}

/// CSS-110: `mail.dead_can_send` lets a dead sender's letter pass the sender check, before and
/// after the receiver lookup, and still sends a living sender's letter.
#[tokio::test]
async fn css_110_a_dead_sender_may_send_with_dead_can_send() {
    let _timed = Timed::start("css_110_dead_can_send");
    let world = World::start(mail_content_with("dead_can_send = true", "")).await;
    let alice = world.player(Seed::new("Alice").money(7)).await;
    world.player(Seed::new("Bobby")).await;
    world.player(Seed::new("Carla")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Carla", 2)).await,
        SocialCode::Ok
    );
    world.advance(Duration::from_secs(5)).await.unwrap();
    world.zone(CombatTestCommand::Kill(a_entity)).await;
    a.mail_send(letter("Bobby", 2)).unwrap();
    let seen = answered_by(&world, async || session_barrier(&mut a).await, |message| {
        matches!(message, ServerMessage::SocialResult(result) if result.action == SocialAction::MailSend)
    })
    .await;
    let codes: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SocialResult(result) if result.action == SocialAction::MailSend => {
                Some(result.code)
            }
            _ => None,
        })
        .collect();
    assert_eq!(codes, [SocialCode::Ok]);
    drop(a);
    world.end().await;
}

/// CSS-110: a sender with an open trade is answered `busy`, and its letter is not sent.
#[tokio::test]
async fn css_110_a_trading_sender_is_busy() {
    let _timed = Timed::start("css_110_trading");
    let world = World::start(mail_content()).await;
    let alice = world.player(Seed::new("Alice").money(7)).await;
    let bobby = world.player(Seed::new("Bobby")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    a.ask_trade(b_entity).unwrap();
    answered(&world, &mut b, b_entity, |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    b.answer_trade(true).unwrap();
    answered(&world, &mut a, a_entity, |message| {
        matches!(message, ServerMessage::TradeState(state) if state.state == cs_bot::proto::TradePhase::Open)
    })
    .await;
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 2)).await,
        SocialCode::Busy
    );
    assert_eq!(world.saved(alice).await.money, 7);
    drop((a, b));
    world.end().await;
}

/// CSS-110: `mail.interval` runs from the last letter sent. A refused send (a mistyped name) does
/// not start it: the corrected letter right after it is sent.
#[tokio::test]
async fn css_110_refused_send_does_not_start_the_interval() {
    let _timed = Timed::start("css_110_refused");
    let world = World::start(mail_content()).await;
    let alice = world.player(Seed::new("Alice").money(7)).await;
    world.player(Seed::new("Bobby")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobyb", 2)).await,
        SocialCode::NotFound
    );
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 1)).await,
        SocialCode::PriceChanged
    );
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 2)).await,
        SocialCode::Ok
    );
    assert_eq!(world.saved(alice).await.money, 5);
    drop(a);
    world.end().await;
}

/// CSS-110: one letter per `mail.interval` (5 s): a second valid letter inside it is `too_soon`
/// and costs nothing; once the interval has passed on the stepped clock (TST-007) it is sent.
#[tokio::test]
async fn css_110_second_send_inside_the_interval_is_too_soon_until_it_passes() {
    let _timed = Timed::start("css_110_interval");
    let world = World::start(mail_content()).await;
    let alice = world.player(Seed::new("Alice").money(7)).await;
    world.player(Seed::new("Bobby")).await;
    world.player(Seed::new("Carla")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 2)).await,
        SocialCode::Ok
    );
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Carla", 2)).await,
        SocialCode::TooSoon
    );
    world.advance(Duration::from_millis(4_900)).await.unwrap();
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Carla", 2)).await,
        SocialCode::TooSoon
    );
    assert_eq!(world.saved(alice).await.money, 5);
    world.advance(Duration::from_millis(100)).await.unwrap();
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Carla", 2)).await,
        SocialCode::Ok
    );
    assert_eq!(world.saved(alice).await.money, 3);
    drop(a);
    world.end().await;
}

/// CSS-110 (Q-1559): the checks run in the stated order and the first failure answers. A letter
/// failing every check is corrected one field at a time; each answer is the next check's code:
/// `not_found`, `self`, `too_long` (subject, then text), `amount_too_high`, `mailbox_full`,
/// `not_allowed` (blocked), `stale`, `item_not_allowed`, `other_nation`, the `mail_allowed` code,
/// `price_changed`, `not_enough_money`, `too_soon`; then, after the interval, `ok`.
#[tokio::test]
async fn css_110_checks_run_in_the_stated_order_first_failure_answering() {
    let _timed = Timed::start("css_110_order");
    let world = World::start(mail_content()).await;
    let alice = world
        .player(Seed::new("Alice").money(7).items(mail_items()))
        .await;
    let bobby = world.player(Seed::new("Bobby").at(6.5, 4.0)).await;
    // Of the other nation, and in zone 2, which `mail_allowed` refuses.
    world
        .player(Seed {
            nation: 2,
            zone: 2,
            ..Seed::new("Carla")
        })
        .await;
    world
        .player(Seed {
            zone: 2,
            ..Seed::new("Dania")
        })
        .await;
    world.player(Seed::new("Ezra")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;

    // Alice's letter fills Bobby's one-letter mailbox and starts her interval; Bobby blocks her.
    assert_eq!(
        mail(&world, &mut a, a_entity, letter("Bobby", 2)).await,
        SocialCode::Ok
    );
    b.block_add(BlockAdd {
        name: "Alice".to_owned(),
    })
    .unwrap();
    assert_eq!(
        social_code(&world, &mut b, b_entity, SocialAction::BlockAdd).await,
        SocialCode::Ok
    );

    let mut send = letter("Nobody", 1);
    send.subject = "a".repeat(33);
    send.money = 1_001;
    send.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 2,
    });
    let mut expect = async |send: &MailSend, code: SocialCode| {
        assert_eq!(
            mail(&world, &mut a, a_entity, send.clone()).await,
            code,
            "{send:?}"
        );
    };
    expect(&send, SocialCode::NotFound).await;
    send.to = "Alice".to_owned();
    expect(&send, SocialCode::SelfTarget).await;
    send.to = "Bobby".to_owned();
    send.text = "b".repeat(513);
    expect(&send, SocialCode::TooLong).await;
    send.subject = "Parcel".to_owned();
    expect(&send, SocialCode::TooLong).await;
    send.text = String::new();
    expect(&send, SocialCode::AmountTooHigh).await;
    send.money = 10;
    expect(&send, SocialCode::MailboxFull).await;

    // Bobby empties his mailbox: the block answers next.
    b.mail_list_request().unwrap();
    let seen = answered(&world, &mut b, b_entity, |message| {
        matches!(message, ServerMessage::MailList(_))
    })
    .await;
    let ids: Vec<u64> = seen
        .iter()
        .find_map(|message| match message {
            ServerMessage::MailList(list) => Some(list.letters.iter().map(|head| head.id).collect()),
            _ => None,
        })
        .unwrap();
    assert_eq!(ids.len(), 1);
    b.mail_delete(MailDelete { ids }).unwrap();
    assert_eq!(
        social_code(&world, &mut b, b_entity, SocialAction::MailDelete).await,
        SocialCode::Ok
    );
    expect(&send, SocialCode::NotAllowed).await;
    b.block_remove(BlockRemove {
        name: "Alice".to_owned(),
    })
    .unwrap();
    assert_eq!(
        social_code(&world, &mut b, b_entity, SocialAction::BlockRemove).await,
        SocialCode::Ok
    );

    // The item: more than the place holds, then `no_trade`, then the plain item.
    expect(&send, SocialCode::Stale).await;
    send.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 1,
    });
    expect(&send, SocialCode::ItemNotAllowed).await;
    send.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 1 },
        count: 1,
    });
    send.to = "Carla".to_owned();
    expect(&send, SocialCode::OtherNation).await;
    send.to = "Dania".to_owned();
    expect(&send, SocialCode::LevelTooLow).await;
    send.to = "Ezra".to_owned();
    expect(&send, SocialCode::PriceChanged).await;
    send.postage = 2;
    expect(&send, SocialCode::NotEnoughMoney).await;
    send.money = 3;
    expect(&send, SocialCode::TooSoon).await;
    // None of the refusals cost anything or moved the item.
    let saved = world.saved(alice).await;
    assert_eq!(saved.money, 5);
    assert_eq!(saved.inventory.len(), 2);

    world.advance(Duration::from_secs(5)).await.unwrap();
    expect(&send, SocialCode::Ok).await;
    assert_eq!(world.saved(alice).await.money, 0);
    drop((a, b));
    world.end().await;
}

/// CSS-100, CSS-101: one friend or block change per `friends.interval`, here 5 s.
fn contact_content() -> Content {
    Content::new().part("social", "[friends]\ninterval = 5\n")
}

/// Which list a contact change in these tests is for.
#[derive(Clone, Copy, Debug)]
enum List {
    Friends,
    Blocks,
}

/// Send a friend or block add (`add`) or remove for `name`, and return its result's code with the
/// names of the last `BlockList` that came before it (CSS-101: sent on a block change that succeeds).
async fn contact(
    world: &World,
    bot: &mut Bot,
    entity: EntityId,
    list: List,
    add: bool,
    name: &str,
) -> (SocialCode, Option<Vec<String>>) {
    let name = name.to_owned();
    let action = match (list, add) {
        (List::Friends, true) => {
            bot.friend_add(FriendAdd { name }).unwrap();
            SocialAction::FriendAdd
        }
        (List::Friends, false) => {
            bot.friend_remove(FriendRemove { name }).unwrap();
            SocialAction::FriendRemove
        }
        (List::Blocks, true) => {
            bot.block_add(BlockAdd { name }).unwrap();
            SocialAction::BlockAdd
        }
        (List::Blocks, false) => {
            bot.block_remove(BlockRemove { name }).unwrap();
            SocialAction::BlockRemove
        }
    };
    let seen = answered(
        world,
        bot,
        entity,
        |message| matches!(message, ServerMessage::SocialResult(result) if result.action == action),
    )
    .await;
    let codes: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SocialResult(result) if result.action == action => Some(result.code),
            _ => None,
        })
        .collect();
    assert_eq!(codes.len(), 1, "{seen:#?}");
    let blocks = seen.iter().rev().find_map(|message| match message {
        ServerMessage::BlockList(blocks) => Some(blocks.names.clone()),
        _ => None,
    });
    (codes[0], blocks)
}

/// The friends `bot`'s character lists, from `FriendList` (CSS-102).
async fn friends(world: &World, bot: &mut Bot, entity: EntityId) -> Vec<String> {
    bot.friend_list_request().unwrap();
    let seen = answered(world, bot, entity, |message| {
        matches!(message, ServerMessage::FriendList(_))
    })
    .await;
    seen.iter()
        .find_map(|message| match message {
            ServerMessage::FriendList(list) => {
                Some(list.friends.iter().map(|friend| friend.name.clone()).collect())
            }
            _ => None,
        })
        .unwrap()
}

/// CSS-100, CSS-101 (Q-1564): refused adds and removes (`not_found` for a mistyped or unlisted
/// name, `self`) start no interval: the corrected add right after them succeeds. Then a second
/// change inside the interval is `too_soon`.
async fn refused_change_does_not_start_the_interval(list: List) {
    let world = World::start(contact_content()).await;
    let alice = world.player(Seed::new("Alice")).await;
    world.player(Seed::new("Bobby")).await;
    world.player(Seed::new("Carla")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let mut change = async |add: bool, name: &str| contact(&world, &mut a, a_entity, list, add, name).await.0;
    assert_eq!(change(true, "Bobyb").await, SocialCode::NotFound, "{list:?}");
    assert_eq!(change(true, "Alice").await, SocialCode::SelfTarget, "{list:?}");
    assert_eq!(change(false, "Bobby").await, SocialCode::NotFound, "{list:?}");
    assert_eq!(change(true, "Bobby").await, SocialCode::Ok, "{list:?}");
    assert_eq!(change(true, "Carla").await, SocialCode::TooSoon, "{list:?}");
    drop(a);
    world.end().await;
}

/// CSS-100, CSS-101 (Q-1564): a change that succeeds starts `friends.interval` (5 s); a second
/// change inside it is `too_soon` and changes nothing, until the interval has passed on the stepped
/// clock (TST-007). A refused request after it starts no new interval, and the next change succeeds.
async fn second_change_inside_the_interval_is_too_soon_until_it_passes(list: List) {
    let world = World::start(contact_content()).await;
    let alice = world.player(Seed::new("Alice")).await;
    world.player(Seed::new("Bobby")).await;
    world.player(Seed::new("Carla")).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let mut blocked = None;
    let mut change = async |add: bool, name: &str| {
        let (code, names) = contact(&world, &mut a, a_entity, list, add, name).await;
        if names.is_some() {
            blocked = names;
        }
        code
    };
    assert_eq!(change(true, "Bobby").await, SocialCode::Ok, "{list:?}");
    assert_eq!(change(true, "Carla").await, SocialCode::TooSoon, "{list:?}");
    world.advance(Duration::from_millis(4_900)).await.unwrap();
    assert_eq!(change(false, "Bobby").await, SocialCode::TooSoon, "{list:?}");
    world.advance(Duration::from_millis(100)).await.unwrap();
    assert_eq!(change(false, "Carla").await, SocialCode::NotFound, "{list:?}");
    assert_eq!(change(true, "Nobody").await, SocialCode::NotFound, "{list:?}");
    assert_eq!(change(true, "Carla").await, SocialCode::Ok, "{list:?}");
    assert_eq!(change(false, "Bobby").await, SocialCode::TooSoon, "{list:?}");
    world.advance(Duration::from_secs(5)).await.unwrap();
    assert_eq!(change(false, "Bobby").await, SocialCode::Ok, "{list:?}");
    match list {
        List::Friends => assert_eq!(friends(&world, &mut a, a_entity).await, ["Carla"]),
        List::Blocks => assert_eq!(blocked.as_deref(), Some(&["Carla".to_owned()][..])),
    }
    drop(a);
    world.end().await;
}

#[tokio::test]
async fn css_100_refused_friend_add_does_not_start_the_interval() {
    let _timed = Timed::start("css_100_refused");
    refused_change_does_not_start_the_interval(List::Friends).await;
}

#[tokio::test]
async fn css_100_second_friend_change_inside_the_interval_is_too_soon_until_it_passes() {
    let _timed = Timed::start("css_100_interval");
    second_change_inside_the_interval_is_too_soon_until_it_passes(List::Friends).await;
}

#[tokio::test]
async fn css_101_refused_block_add_does_not_start_the_interval() {
    let _timed = Timed::start("css_101_refused");
    refused_change_does_not_start_the_interval(List::Blocks).await;
}

#[tokio::test]
async fn css_101_second_block_change_inside_the_interval_is_too_soon_until_it_passes() {
    let _timed = Timed::start("css_101_interval");
    second_change_inside_the_interval_is_too_soon_until_it_passes(List::Blocks).await;
}

/// REF-020A (Q-1824): a capture replay's mailbox capacity for a character, set before it logs in,
/// goes before the `mail.capacity` rule in its mail list; `None` restores the rule, and a capacity
/// outside 1 – 200 is refused.
#[tokio::test]
async fn q_1824_a_replay_mail_capacity_goes_before_the_rule() {
    use cs_server::server::ReplayHookErrorKind;
    let _timed = Timed::start("q_1824_mail_capacity");
    let world = World::start(mail_content_with("capacity = 3", "")).await;
    let alice = world.player(Seed::new("Alice")).await;
    let server = world.server();
    server.set_mail_capacity_for_test(WORLD, alice, Some(10)).unwrap();
    for refused in [0, 201] {
        let error = server
            .set_mail_capacity_for_test(WORLD, alice, Some(refused))
            .unwrap_err();
        assert_eq!(error.kind(), ReplayHookErrorKind::Refused, "{refused}");
    }
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let capacity = async |bot: &mut Bot| {
        bot.mail_list_request().unwrap();
        answered(&world, bot, a_entity, |message| {
            matches!(message, ServerMessage::MailList(_))
        })
        .await
        .iter()
        .find_map(|message| match message {
            ServerMessage::MailList(list) => Some(list.capacity),
            _ => None,
        })
        .unwrap()
    };
    assert_eq!(capacity(&mut a).await, 10);
    world
        .server()
        .set_mail_capacity_for_test(WORLD, alice, None)
        .unwrap();
    // CSS-112's list requests are two seconds apart.
    world.advance(Duration::from_secs(2)).await.unwrap();
    assert_eq!(capacity(&mut a).await, 3);
    drop(a);
    world.end().await;
}
