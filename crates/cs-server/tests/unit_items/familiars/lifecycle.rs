//! specs/4C §3, §4, §12 and §13: summoning, placing and dismissing familiars and guards, the
//! companion entity, guards' lifetimes and familiar speech. Ports of the socket tests in
//! `tests/zone/familiars.rs` and `tests/zone/familiars/lifecycle.rs`.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::{CharacterState, GmLevel};

use super::super::{Timed, World, message};
use super::kit::*;

async fn enter_zone(bot: &mut Bot, zone: u16) {
    let change = message(bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, zone);
    assert_eq!(bot.zone_ready(zone).await.unwrap().entered.zone, zone);
}

async fn two_gone(bot: &mut Bot, reason: CompanionGoneReason) -> [EntityId; 2] {
    [wait_gone(bot, reason).await.id, wait_gone(bot, reason).await.id]
}

async fn dismiss_command(bot: &mut Bot, seq: u16, companion: EntityId) {
    bot.companion_command(CompanionCommand {
        seq,
        companion,
        command: CompanionCommandKind::Dismiss,
        stance: None,
        target: None,
        status: None,
    })
    .unwrap();
    assert_eq!(wait_gone(bot, CompanionGoneReason::Dismissed).await.id, companion);
    let reply = message(bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == seq => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.code, CompanionCode::Ok);
}

async fn player_mp(world: &World, zone: u16, entity: EntityId) -> u32 {
    match world
        .server()
        .test_combat(1, zone, Command::PlayerVitals(entity))
        .await
        .unwrap()
    {
        Reply::PlayerVitals { mp, .. } => mp,
        reply => panic!("expected player vitals: {reply:?}"),
    }
}

/// FMS-020: summoning without a worn familiar, with the same familiar out, in a refused zone and
/// during the revive delay is refused with the stated details; a second familiar replaces the
/// first (`replaced`). FMS-022: each dismissal cause sends `CompanionGone` with its reason (the
/// dismiss effect, `unequipped`, a `dismiss` command, `gm`, `died`, `logout`, `owner_died`,
/// `zone`); a permitted destination summons the familiar again without cost, and a refused one
/// leaves it dismissed after the next zone change too. FMS-023: with `summon_at_login`, a familiar
/// dismissed by `logout` is summoned at entry. FMS-111: guards end at a zone change, a dismiss,
/// their death, a logout and the owner's death when `guards.dismiss_on_owner_death`.
#[tokio::test]
async fn fms_020_022_023_111_summon_checks_and_every_dismissal_cause() {
    let _timed = Timed::start("fms_020_022_023_111");
    let zones = format!(
        "{}
[[row]]
id=3
name='zone.refused.name'
label='zone.refused.label'
zone='zones/synthetic.cszone'
environment='environment/synthetic.csenv'
server='zones/synthetic-second.cszsrv'",
        zone_rows()
    );
    let spells = SKILLS.replace("name='skill.call_hare'", "name='skill.call_hare'\nmp_cost=1");
    let world = start(&[
        ("tables/zones.toml", &zones),
        ("tables/skills.toml", &spells),
        (
            "profile/world/companions.toml",
            "[familiars]\nzones=[1,2]\nsummon_at_login=true\n[guards]\ndismiss_on_owner_death=true",
        ),
    ])
    .await;
    const HARE: u64 = 700;
    const HOUND: u64 = 701;
    let character = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            mp: 20,
            ..holding(vec![
                super::super::instance(1, 0, HARE, 600, 1),
                super::super::instance(1, 1, HOUND, 601, 1),
            ])
        },
    )
    .await;
    record(&world, character, HARE, 1, "Falcon", |_| ()).await;
    record(&world, character, HOUND, 2, "Kestrel", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", character).await;

    bot.skill_cast(skill(1, 1)).unwrap();
    failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.none_worn")).await;
    equip(&mut bot, 2, (1, 0), HARE).await;
    let first = summon(&mut bot, 3, 1).await;
    assert_eq!(first.serial, Some(HARE));
    bot.skill_cast(skill(4, 1)).unwrap();
    failure(&mut bot, 4, SkillCode::Already, None).await;
    equip(&mut bot, 5, (1, 1), HOUND).await;
    bot.skill_cast(skill(6, 1)).unwrap();
    let replaced = wait_gone(&mut bot, CompanionGoneReason::Replaced).await;
    assert_eq!((replaced.id, replaced.serial), (first.id, Some(HARE)));
    let replacement = info(&mut bot).await;
    assert_eq!(replacement.serial, Some(HOUND));
    assert!(replacement.replaced);

    // A zone change dismisses both companions; the familiar follows into a permitted zone
    // without paying the summon's mp again, and stays dismissed after a refused one.
    let guard = summon(&mut bot, 7, 3).await;
    let mp_before = player_mp(&world, 1, entity).await;
    world
        .server()
        .place_character_for_test(character, 2, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    let gone = two_gone(&mut bot, CompanionGoneReason::Zone).await;
    assert!(gone.contains(&replacement.id) && gone.contains(&guard.id));
    enter_zone(&mut bot, 2).await;
    let followed = info(&mut bot).await;
    assert_eq!(
        (followed.serial, followed.role),
        (Some(HOUND), CompanionRole::Familiar)
    );
    assert_eq!(player_mp(&world, 2, entity).await, mp_before);
    world
        .server()
        .place_character_for_test(character, 3, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Zone).await.id,
        followed.id
    );
    enter_zone(&mut bot, 3).await;
    bot.skill_cast(skill(8, 1)).unwrap();
    failure(&mut bot, 8, SkillCode::NotAllowed, Some("familiars.zone_refused")).await;
    world
        .server()
        .place_character_for_test(character, 1, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    enter_zone(&mut bot, 1).await;
    bot.skill_cast(skill(9, 2)).unwrap();
    failure(&mut bot, 9, SkillCode::NotAllowed, Some("familiars.none")).await;

    // The dismiss effect, the item leaving the slot, the dismiss command and the GM.
    let familiar = summon(&mut bot, 10, 1).await;
    bot.skill_cast(skill(11, 2)).unwrap();
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Dismissed).await.id,
        familiar.id
    );
    let familiar = summon(&mut bot, 12, 1).await;
    move_between(&mut bot, 13, (0, 1), (1, 12), HOUND, ItemCode::Ok).await;
    ticks(&world, 1).await;
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Unequipped).await.id,
        familiar.id
    );
    equip(&mut bot, 14, (1, 12), HOUND).await;
    let familiar = summon(&mut bot, 15, 1).await;
    let guard = summon(&mut bot, 16, 3).await;
    dismiss_command(&mut bot, 17, familiar.id).await;
    dismiss_command(&mut bot, 18, guard.id).await;
    let familiar = summon(&mut bot, 19, 1).await;
    bot.gm_command("companiondismiss").unwrap();
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Gm).await.id, familiar.id);
    let reply = message(&mut bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(reply.ok);

    // A guard's death, then logout and the summon at the next entry.
    let guard = summon(&mut bot, 20, 3).await;
    run(&world, Command::Kill(guard.id)).await;
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Died).await.id, guard.id);
    let familiar = summon(&mut bot, 21, 1).await;
    let guard = summon(&mut bot, 22, 3).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    let gone = two_gone(&mut bot, CompanionGoneReason::Logout).await;
    assert!(gone.contains(&familiar.id) && gone.contains(&guard.id));
    drop(bot);
    // The dismissal comes before the logout's save, and the account stays online until that
    // save and the session's teardown have finished (SES-003).
    world.released("Keeper").await;
    let (mut bot, again, _) = world.join("Keeper", character).await;
    let restored = info(&mut bot).await;
    assert_eq!(restored.serial, Some(HOUND));

    // The owner's death dismisses the familiar and (with the key set) the guard.
    let guard = summon(&mut bot, 23, 3).await;
    run(&world, Command::Kill(again)).await;
    let gone = two_gone(&mut bot, CompanionGoneReason::OwnerDied).await;
    assert!(gone.contains(&restored.id) && gone.contains(&guard.id));
    world.end().await;
}

/// FMS-021: a summoned familiar spawns `companions.spawn_offset` m behind its owner with the
/// owner's heading, or at the owner's position when that point is off the walkable ground; its
/// hp and mp are its record's (`familiars.revive_hp` percent of hp_max when the record's hp is 0,
/// mp capped at mp_max) and its stance the record's, or the kind's when the kind does not accept
/// it. FMS-030: the companion is an NPC entity of its kind's template with `companion` naming its
/// owner, the record's name and level, and the owner's nation.
#[tokio::test]
async fn fms_021_030_summon_placement_heading_vitals_stance_and_entity() {
    let _timed = Timed::start("fms_021_030");
    // 50 m behind an owner at (4, 4) facing -z is (4, 54), inside the synthetic terrain; facing +z
    // it is (4, -46), past the terrain's edge. A long leash keeps the far familiar in place.
    let world = start(&[(
        "profile/world/companions.toml",
        "[companions]\nspawn_offset=50.0\nleash=1000.0",
    )])
    .await;
    let owners = [
        ("Front", std::f32::consts::PI, 700, 0, 7, "protect", 1),
        ("Edge", 0.0, 701, 40, 50, "hold", 12),
    ];
    let mut seen = Vec::new();
    for (name, heading, serial, hp, mp, stance, level) in owners {
        let id = owner(
            &world,
            name,
            GmLevel::Player,
            CharacterState {
                heading,
                ..holding(vec![worn(serial, 600)])
            },
        )
        .await;
        record(&world, id, serial, 1, &format!("{name}Pet"), |record| {
            record.hp = hp;
            record.mp = mp;
            record.level = level;
            record.stance = Some(stance.to_owned());
        })
        .await;
        let (mut bot, entered, _) = join_entered(&world, name, id).await;
        let (entity, owner_at) = (entered.entity, entered.position);
        assert_eq!(entered.heading, heading, "{name} enters with its stored heading");
        bot.skill_cast(skill(1, 1)).unwrap();
        let spawn = message(&mut bot, |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn),
            ServerMessage::SkillFailed(failure) => panic!("{name}'s summon was refused: {failure:?}"),
            _ => None,
        })
        .await;
        let info = info(&mut bot).await;
        assert_eq!((info.id, info.serial), (spawn.id, Some(serial)));
        let companion = spawn.companion.clone().unwrap();
        assert_eq!(
            (
                spawn.kind,
                spawn.template,
                spawn.name.as_str(),
                spawn.level,
                spawn.nation,
                companion.owner,
                companion.role,
                companion.kind
            ),
            (
                EntityKind::Npc,
                1,
                format!("{name}Pet").as_str(),
                level,
                1,
                entity,
                CompanionRole::Familiar,
                1
            )
        );
        assert_eq!(
            spawn.heading, heading,
            "{name}'s familiar takes the owner's heading"
        );
        seen.push((
            owner_at,
            spawn.position,
            info.hp,
            info.hp_max,
            info.mp,
            info.mp_max,
            info.stance,
        ));
        drop(bot);
    }
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);

    let (owner_at, at, hp, hp_max, mp, _, stance) = seen[0];
    assert!(
        close(at, [owner_at[0], owner_at[1], owner_at[2] + 50.0]),
        "spawned at {at:?}, 50 m behind an owner at {owner_at:?} facing -z"
    );
    assert_eq!(
        (hp, mp, stance),
        (hp_max / 10, 7, Stance::Protect),
        "a dead record revives at 10 percent"
    );
    let (owner_at, at, hp, _, mp, mp_max, stance) = seen[1];
    assert!(
        close(at, owner_at),
        "off the walkable ground: {at:?} instead of the owner's {owner_at:?}"
    );
    assert_eq!(
        (hp, mp, stance),
        (40, mp_max, Stance::Assist),
        "the record's hp, mp capped at mp_max, and the kind's stance for a guard-only stance"
    );
    world.end().await;
}

/// FMS-034: a companion is not a participant. Whispering or inviting its name finds no player,
/// asking it to trade is refused `not_allowed`, and an `Interact` with it opens no NPC service
/// (and so no quest list), although a whisper and a trade reach a player and the same `Interact`
/// opens an ordinary NPC of the same template.
#[tokio::test]
async fn fms_034_companion_is_not_a_party_trade_chat_or_service_participant() {
    let _timed = Timed::start("fms_034");
    let world = start(&[]).await;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    let peer_id = owner(&world, "Peer", GmLevel::Player, CharacterState::default()).await;
    record(&world, id, 700, 1, "Fluff", |_| ()).await;
    let (mut bot, _, entry) = world.join("Keeper", id).await;
    let (mut peer, peer_entity, _) = world.join("Peer", peer_id).await;
    let keeper_npc = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 1 && spawn.companion.is_none())
        .map(|spawn| spawn.id)
        .expect("the zone's own template-1 NPC");
    let fluff = summon(&mut bot, 1, 1).await;
    assert_eq!(fluff.name, "Fluff");

    let whisper = |to: &str| ChatSend {
        channel: ChatChannel::Whisper,
        to: Some(to.into()),
        text: "hello".into(),
    };
    bot.send_chat(whisper("Fluff")).unwrap();
    let failed = message(&mut bot, |message| match message {
        ServerMessage::ChatFail(failed) => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!(failed.reason, ChatFailReason::NoSuchPlayer);
    bot.send_chat(whisper("Peer")).unwrap();
    let heard = message(&mut peer, |message| match message {
        ServerMessage::ChatReceive(heard) => Some(heard),
        _ => None,
    })
    .await;
    assert_eq!(heard.text, "hello");

    bot.party_invite(PartyInvite { name: "Fluff".into() }).unwrap();
    let refused = message(&mut bot, |message| match message {
        ServerMessage::PartyRefused(refused) => Some(refused),
        _ => None,
    })
    .await;
    assert_eq!(
        (refused.name.as_str(), refused.code),
        ("Fluff", PartyCode::NotFound)
    );

    bot.ask_trade(fluff.id).unwrap();
    let refused = message(&mut bot, |message| match message {
        ServerMessage::TradeState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!(refused.reason, Some(TradeReason::NotAllowed), "{refused:?}");
    bot.ask_trade(peer_entity).unwrap();
    message(&mut peer, |message| match message {
        ServerMessage::TradeAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    bot.cancel_trade().unwrap();

    // Only the ordinary NPC serves; its reply follows the companion's ignored one in order.
    bot.interact(fluff.id).unwrap();
    bot.interact(keeper_npc).unwrap();
    let opened = message(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(open) => Some(open),
        ServerMessage::QuestList(list) => panic!("quest list before the service: {list:?}"),
        _ => None,
    })
    .await;
    assert_eq!((opened.npc, opened.service), (keeper_npc, 1));
    world.end().await;
}

/// FMS-110: a guard summoned by a `summon` effect has full vitals, stance `guard`, no name and
/// `CompanionInfo.expires` = the effect's duration; a second while one lives is refused
/// `already` with `guards.limit`. FMS-111: it ends `expired` when its time runs out, and the
/// owner's death leaves it when `guards.dismiss_on_owner_death` is false (the default).
/// FMS-003: the `summon` effect's `companion` and `duration` columns.
#[tokio::test]
async fn fms_003_110_111_guard_duration_limit_stance_and_owner_death() {
    let _timed = Timed::start("fms_110_111");
    let world = start(&[]).await;
    let id = owner(&world, "Warden", GmLevel::Player, CharacterState::default()).await;
    let (mut bot, entity, _) = world.join("Warden", id).await;
    let guard = summon(&mut bot, 1, 3).await;
    assert_eq!(
        (
            guard.role,
            guard.kind,
            guard.stance,
            guard.expires,
            guard.name.as_str(),
            guard.serial
        ),
        (CompanionRole::Guard, 3, Stance::Guard, Some(2), "", None)
    );
    assert_eq!((guard.hp, guard.mp), (guard.hp_max, guard.mp_max));
    bot.skill_cast(skill(2, 3)).unwrap();
    failure(&mut bot, 2, SkillCode::Already, Some("guards.limit")).await;

    run(&world, Command::Kill(entity)).await;
    ticks(&world, 1).await;
    assert!(
        matches!(run(&world, Command::Inspect(guard.id)).await, Reply::Npc { .. }),
        "the guard outlives its owner by default"
    );
    // Two seconds after the summon the guard expires.
    ticks(&world, 40).await;
    let gone = wait_gone(&mut bot, CompanionGoneReason::Expired).await;
    assert_eq!(gone.id, guard.id);
    world.end().await;
}

/// FMS-032: a familiar dragged past `companions.leash` (40) is placed back next to its owner.
/// FMS-120: `FamiliarSpeak` goes to viewers as `CompanionSpeech`, at most once per
/// `companions.speech_interval` (5 s). FMS-055: a familiar killed is dismissed `died` and cannot
/// be summoned for `familiars.revive_delay` (30 s); then a new entity of the same serial comes.
#[tokio::test]
async fn fms_032_055_120_leash_speech_interval_and_revive_delay() {
    let _timed = Timed::start("fms_032_055_120");
    let world = start_hz(&[], 10).await;
    let hz = 10;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(700, 600)]),
    )
    .await;
    let viewer_id = owner(&world, "Viewer", GmLevel::Player, CharacterState::default()).await;
    record(&world, id, 700, 1, "Flint", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let (mut viewer, _, _) = world.join("Viewer", viewer_id).await;
    let pet = summon(&mut bot, 1, 1).await;
    let spawn_position = npc_position(&world, pet.id).await;
    run(&world, Command::MoveNpc(pet.id, [45.0, 0.0, 4.0])).await;
    ticks(&world, hz).await;
    assert_eq!(npc_position(&world, pet.id).await, spawn_position);

    bot.familiar_speak(FamiliarSpeak { message: 143 }).unwrap();
    let speech = message(&mut viewer, |message| match message {
        ServerMessage::CompanionSpeech(speech) => Some(speech),
        _ => None,
    })
    .await;
    assert_eq!(
        (speech.id, speech.message, speech.owner.as_str()),
        (pet.id, 143, "Keeper")
    );
    // Within 5 s the next speech is dropped; after them the next is sent.
    bot.familiar_speak(FamiliarSpeak { message: 144 }).unwrap();
    gm_as(&mut bot, "familiar", true).await;
    ticks(&world, hz * 5).await;
    bot.familiar_speak(FamiliarSpeak { message: 145 }).unwrap();
    let speech = message(&mut viewer, |message| match message {
        ServerMessage::CompanionSpeech(speech) => Some(speech),
        _ => None,
    })
    .await;
    assert_eq!(speech.message, 145);

    run(&world, Command::Kill(pet.id)).await;
    let gone = wait_gone(&mut bot, CompanionGoneReason::Died).await;
    assert_eq!(gone.id, pet.id);
    bot.skill_cast(skill(2, 1)).unwrap();
    failure(&mut bot, 2, SkillCode::NotAllowed, Some("familiars.resting")).await;
    ticks(&world, hz * 30).await;
    let restored = summon(&mut bot, 3, 1).await;
    assert_ne!(restored.id, pet.id);
    assert_eq!(restored.serial, pet.serial);
    world.end().await;
}
