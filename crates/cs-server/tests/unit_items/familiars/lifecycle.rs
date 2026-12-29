//! specs/4C §3, §4, §12 and §13: summoning, placing and dismissing familiars and guards, the
//! companion entity, guards' lifetimes and familiar speech. Ports of the socket tests in
//! `tests/zone/familiars.rs` and `tests/zone/familiars/lifecycle.rs`.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::{CharacterState, GmLevel};

use super::super::{Timed, World, message, zone_barrier};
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

/// SKS-034, FMS-110 (Q-2534): a guard summoned by an instant fire 17 ms into its tick lives its
/// 2 s from the fire's own moment: it is still there 40 ticks after and expires on the 41st
/// boundary, the first at or after the fire + 2 s. Old code counted from the boundary before the
/// fire and let it expire on the 40th.
#[tokio::test]
async fn sks_034_fms_110_q_2534_a_guard_lives_from_the_fire_moment() {
    let _timed = Timed::start("fms_110_q_2534");
    let world = start(&[]).await;
    let id = owner(&world, "Warden", GmLevel::Player, CharacterState::default()).await;
    let (mut bot, _, _) = world.join("Warden", id).await;
    run(
        &world,
        Command::RequestOffset(std::time::Duration::from_millis(17)),
    )
    .await;
    let guard = summon(&mut bot, 1, 3).await;
    assert_eq!(guard.expires, Some(2));
    ticks(&world, 40).await;
    assert!(
        matches!(run(&world, Command::Inspect(guard.id)).await, Reply::Npc { .. }),
        "the guard expired before 2 s after the fire"
    );
    ticks(&world, 1).await;
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Expired).await.id,
        guard.id
    );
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

/// FMS-023: without `familiars.summon_at_login` (false by default), a familiar whose record was
/// dismissed by `logout` is not summoned at entry; the owner summons it as usual.
#[tokio::test]
async fn fms_023_a_logout_record_stays_dismissed_at_entry_by_default() {
    let _timed = Timed::start("fms_023_a");
    let world = start(&[]).await;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, id, 700, 1, "Flint", |record| {
        record.summon_at_login = true
    })
    .await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::CompanionInfo(_))
    })
    .await;
    assert_eq!(summon(&mut bot, 1, 1).await.serial, Some(700));
    world.end().await;
}

/// FMS-022 and FMS-032: only a teleport farther than `companions.leash` dismisses the familiar
/// (`zone`) and summons it again; one exactly the leash away keeps it, placed next to the owner.
/// The teleport places only that owner's companions, not another owner's.
#[tokio::test]
async fn fms_022_032_a_teleport_exactly_the_leash_away_keeps_the_familiar() {
    let _timed = Timed::start("fms_022_032_a");
    let world = start(&[("profile/world/companions.toml", "[companions]\nleash=10")]).await;
    let keeper = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, keeper, 700, 1, "Quick", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    let place = |at: [f32; 3]| world.server().place_character_for_test(keeper, 1, at, 0.0);
    place([12.0, 0.0, 12.0]).await.unwrap();
    let pet = summon(&mut bot, 1, 1).await;
    // Another owner's familiar, away from its owner, is not placed by this owner's teleport.
    let other = owner(&world, "Other", GmLevel::Player, holding(vec![worn(701, 600)])).await;
    record(&world, other, 701, 1, "Slow", |_| ()).await;
    let (mut other_bot, _, _) = world.join("Other", other).await;
    let other_pet = summon(&mut other_bot, 1, 1).await;
    let strayed = [8.0, 0.0, 8.0];
    run(&world, Command::MoveNpc(other_pet.id, strayed)).await;

    place([22.0, 0.0, 12.0]).await.unwrap();
    zone_barrier(&mut bot, entity, |message| {
        matches!(
            message,
            ServerMessage::CompanionGone(_) | ServerMessage::CompanionInfo(_)
        )
    })
    .await;
    let kept = npc_position(&world, pet.id).await;
    assert!(
        ((kept[0] - 22.0).powi(2) + (kept[2] - 12.0).powi(2)).sqrt() < 3.0,
        "not placed next to the owner: {kept:?}"
    );
    assert_eq!(npc_position(&world, other_pet.id).await, strayed);

    place([32.5, 0.0, 12.0]).await.unwrap();
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Zone).await.id, pet.id);
    assert_eq!(info(&mut bot).await.serial, Some(700));
    world.end().await;
}

/// FMS-022: without `familiars.follow_zone`, a familiar dismissed by a teleport farther than the
/// leash stays dismissed until a separate summon.
#[tokio::test]
async fn fms_022_a_without_follow_zone_a_far_teleport_leaves_the_familiar_dismissed() {
    let _timed = Timed::start("fms_022_a");
    let world = start(&[(
        "profile/world/companions.toml",
        "[familiars]\nfollow_zone=false\n[companions]\nleash=10",
    )])
    .await;
    let keeper = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, keeper, 700, 1, "Quick", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    let pet = summon(&mut bot, 1, 1).await;
    world
        .server()
        .place_character_for_test(keeper, 1, [24.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Zone).await.id, pet.id);
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::CompanionInfo(_))
    })
    .await;
    assert_eq!(summon(&mut bot, 2, 1).await.serial, Some(700));
    world.end().await;
}

fn unix_now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// FMS-020 and FMS-055: a familiar whose stored record died within `familiars.revive_delay` (30 s)
/// before this server saw it is refused `familiars.resting`; one that died longer ago is summoned,
/// and so is one that died exactly the delay ago (the rest is strictly within it).
#[tokio::test]
async fn fms_020_055_a_a_stored_death_rests_out_the_revive_delay() {
    let _timed = Timed::start("fms_020_055_a");
    let world = start(&[]).await;
    let now = unix_now();
    for (name, serial, died, rests) in [
        ("Recent", 700, now - 5, true),
        ("Former", 701, now - 3_600, false),
    ] {
        let id = owner(&world, name, GmLevel::Player, holding(vec![worn(serial, 600)])).await;
        record(&world, id, serial, 1, &format!("{name}Pet"), |record| {
            record.hp = 0;
            record.died_at = Some(died);
        })
        .await;
        let (mut bot, _, _) = world.join(name, id).await;
        if rests {
            bot.skill_cast(skill(1, 1)).unwrap();
            failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.resting")).await;
        } else {
            assert_eq!(summon(&mut bot, 1, 1).await.serial, Some(serial));
        }
    }
    // Died exactly 30 s before the check. The clock is the wall clock, so a try counts only when
    // the summon's reply comes within the second the death was dated from; at most five tries.
    for (index, serial) in (702..707).enumerate() {
        let name = format!("Bound{index}");
        let id = owner(&world, &name, GmLevel::Player, holding(vec![worn(serial, 600)])).await;
        let died = unix_now() - 30;
        record(&world, id, serial, 1, &format!("{name}Pet"), |record| {
            record.hp = 0;
            record.died_at = Some(died);
        })
        .await;
        let (mut bot, _, _) = world.join(&name, id).await;
        assert_eq!(summon(&mut bot, 1, 1).await.serial, Some(serial));
        if unix_now() == died + 30 {
            break;
        }
    }
    world.end().await;
}

/// FMS-020 and FMS-013: a summon that replaces a familiar of another serial writes the replaced
/// familiar's record before anything is told; when that write fails the cast fails `other`, the
/// replaced familiar stays out and nothing new is summoned.
#[tokio::test]
async fn fms_013_020_a_replacement_whose_record_write_fails_fails_the_cast() {
    let _timed = Timed::start("fms_013_020_a");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = start_on_file(&[], &db).await;
    const HARE: u64 = 700;
    const HOUND: u64 = 701;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(HARE, 600), super::super::instance(1, 0, HOUND, 601, 1)]),
    )
    .await;
    record(&world, id, HARE, 1, "Falcon", |_| ()).await;
    record(&world, id, HOUND, 2, "Kestrel", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let hare = summon(&mut bot, 1, 1).await;
    equip(&mut bot, 2, (1, 0), HOUND).await;
    let lock = rusqlite::Connection::open(&db).unwrap();
    lock.execute_batch(&format!(
        "CREATE TRIGGER refuse_hare_update BEFORE UPDATE ON familiars WHEN OLD.serial = {HARE}
         BEGIN SELECT RAISE(ABORT, 'test write failure'); END;
         CREATE TRIGGER refuse_hare_insert BEFORE INSERT ON familiars WHEN NEW.serial = {HARE}
         BEGIN SELECT RAISE(ABORT, 'test write failure'); END;"
    ))
    .unwrap();
    bot.skill_cast(skill(3, 1)).unwrap();
    // The cast fired; its landing fails (SKS-031: the failure names the cast, not the request).
    let failed = message(&mut bot, |message| match message {
        ServerMessage::SkillFailed(failed) if failed.skill == 1 => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!((failed.code, failed.seq), (SkillCode::Other, None), "{failed:?}");
    zone_barrier(&mut bot, entity, |message| {
        matches!(
            message,
            ServerMessage::CompanionGone(_) | ServerMessage::CompanionInfo(_)
        )
    })
    .await;
    assert!(matches!(
        run(&world, Command::Inspect(hare.id)).await,
        Reply::Npc { .. }
    ));
    world.end().await;
}

/// FMS-022: a logout removes the familiar from the world even when writing its record fails.
#[tokio::test]
async fn fms_022_b_a_logout_whose_record_write_fails_still_removes_the_familiar() {
    let _timed = Timed::start("fms_022_b");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = start_on_file(&[], &db).await;
    const HARE: u64 = 700;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(HARE, 600)])).await;
    record(&world, id, HARE, 1, "Falcon", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let hare = summon(&mut bot, 1, 1).await;
    let lock = rusqlite::Connection::open(&db).unwrap();
    lock.execute_batch(&format!(
        "CREATE TRIGGER refuse_hare_update BEFORE UPDATE ON familiars WHEN OLD.serial = {HARE}
         BEGIN SELECT RAISE(ABORT, 'test write failure'); END;"
    ))
    .unwrap();
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    drop(bot);
    world.released("Keeper").await;
    let inspected = world
        .server()
        .test_combat(super::super::WORLD, 1, Command::Inspect(hare.id))
        .await;
    assert!(inspected.is_none(), "{inspected:?}");
    world.end().await;
}

/// FMS-020: a summon whose familiar is out by the time it lands replaces nothing. The owner wears
/// another familiar item when the cast fires (so it is not refused `already`) and the summoned
/// one's item again while the spell flies: the familiar stays out, with no `CompanionGone` and no
/// new `CompanionInfo`. A cast with a cast time is checked again when it fires, and refused
/// `already` there.
#[tokio::test]
async fn fms_020_a_a_summon_landing_on_the_same_serial_replaces_nothing() {
    let _timed = Timed::start("fms_020_a");
    let spells = SKILLS.replace(
        "name='skill.call_hare'\naim='self'\naffects='self'",
        "name='skill.call_hare'\naim='ground'\naffects='self'\nrange=20\nflight_speed=2.0",
    ) + "\n[[row]]\nid=9\nname='skill.slow_call'\naim='self'\naffects='self'\ncast_time=0.5";
    let effects = format!("{EFFECTS}\n[[row]]\nskill=9\norder=0\nkind='familiar'\nfamiliar_action='summon'");
    let world = start(&[
        ("tables/skills.toml", &spells),
        ("tables/skill_effects.toml", &effects),
    ])
    .await;
    const HARE: u64 = 700;
    const HOUND: u64 = 701;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(HARE, 600), super::super::instance(1, 0, HOUND, 601, 1)]),
    )
    .await;
    record(&world, id, HARE, 1, "Falcon", |_| ()).await;
    record(&world, id, HOUND, 2, "Kestrel", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let aimed = |seq| SkillCast {
        point: Some([5.0, 0.0, 4.0]),
        ..skill(seq, 1)
    };
    bot.skill_cast(aimed(1)).unwrap();
    fired(&mut bot, 1).await;
    ticks(&world, 20).await;
    let hare = info(&mut bot).await;
    assert_eq!(hare.serial, Some(HARE));

    // Fired with the hound worn; the hare's item is back in the slot before it lands.
    equip(&mut bot, 2, (1, 0), HOUND).await;
    bot.skill_cast(aimed(3)).unwrap();
    fired(&mut bot, 3).await;
    equip(&mut bot, 4, (1, 0), HARE).await;
    ticks(&world, 20).await;
    zone_barrier(&mut bot, entity, |message| {
        matches!(
            message,
            ServerMessage::CompanionGone(_) | ServerMessage::CompanionInfo(_)
        )
    })
    .await;
    assert!(matches!(
        run(&world, Command::Inspect(hare.id)).await,
        Reply::Npc { .. }
    ));

    // A cast time: started with the hound worn, it fires with the hare's item back, and is
    // refused `already` then.
    equip(&mut bot, 5, (1, 0), HOUND).await;
    bot.skill_cast(skill(6, 9)).unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::SkillCastStart(start) if start.seq == Some(6) => Some(()),
        ServerMessage::SkillFailed(failed) if failed.seq == Some(6) => panic!("{failed:?}"),
        _ => None,
    })
    .await;
    equip(&mut bot, 7, (1, 0), HARE).await;
    ticks(&world, 20).await;
    let refused = message(&mut bot, |message| match message {
        ServerMessage::SkillFailed(failed) if failed.skill == 9 => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!(refused.code, SkillCode::Already, "{refused:?}");
    assert!(matches!(
        run(&world, Command::Inspect(hare.id)).await,
        Reply::Npc { .. }
    ));
    world.end().await;
}

/// The `SkillFire` of request `seq`; its refusal fails the test.
async fn fired(bot: &mut Bot, seq: u16) {
    message(bot, |message| match message {
        ServerMessage::SkillFire(fire) if fire.seq == Some(seq) => Some(()),
        ServerMessage::SkillFailed(failed) if failed.seq == Some(seq) => panic!("{failed:?}"),
        _ => None,
    })
    .await;
}

/// FMS-022 and FMS-021: a dismissal writes the familiar's record with its stance, and the next
/// summon of the same serial in the same session takes that stance.
#[tokio::test]
async fn fms_021_022_a_the_next_summon_keeps_the_dismissed_stance() {
    let _timed = Timed::start("fms_021_022_a");
    let world = start(&[]).await;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, id, 700, 1, "Quick", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    assert_ne!(pet.stance, Stance::Protect);
    set_stance(&mut bot, 2, pet.id, Stance::Protect, CompanionCode::Ok).await;
    dismiss_command(&mut bot, 3, pet.id).await;
    assert_eq!(stored(&world, id).await[0].stance.as_deref(), Some("protect"));
    assert_eq!(summon(&mut bot, 4, 1).await.stance, Stance::Protect);
    world.end().await;
}

/// The names one summon shows: the `EntitySpawn` to its owner, to a player who saw the summon and to one who
/// enters after it, and the owner's `CompanionInfo` (the familiar window).
async fn summoned_names(overrides: &[(&str, &str)]) -> ([String; 3], String) {
    let world = start(overrides).await;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(720, 600)])).await;
    record(&world, id, 720, 1, "KeeperPet", |_| {}).await;
    let before = owner(&world, "Before", GmLevel::Player, holding(Vec::new())).await;
    let after = owner(&world, "After", GmLevel::Player, holding(Vec::new())).await;
    let (mut watcher, _, _) = join_entered(&world, "Before", before).await;
    let (mut bot, entered, _) = join_entered(&world, "Keeper", id).await;
    bot.skill_cast(skill(1, 1)).unwrap();
    let companion_spawn = |message: ServerMessage| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn),
        ServerMessage::SkillFailed(failure) => panic!("the summon was refused: {failure:?}"),
        _ => None,
    };
    let own = message(&mut bot, companion_spawn).await;
    let info = info(&mut bot).await;
    let seen = message(&mut watcher, companion_spawn).await;
    let (_late, _, entry) = join_entered(&world, "After", after).await;
    let late = entry
        .entities
        .into_iter()
        .find(|spawn| spawn.companion.is_some())
        .expect("a player entering the zone sees the familiar");
    for spawn in [&own, &seen, &late] {
        assert_eq!(
            (
                spawn.id,
                spawn.kind,
                spawn.template,
                spawn.companion.as_ref().map(|c| c.owner)
            ),
            (info.id, EntityKind::Npc, 1, Some(entered.entity)),
            "every viewer gets the same companion entity of the kind's template"
        );
    }
    world.end().await;
    ([own.name, seen.name, late.name], info.name)
}

/// FMS-030, FMS-150, Q-2243: with `familiars.entity_name` = `template` a familiar's `EntitySpawn` carries no
/// literal name, to its owner, to a player who sees the summon and to one entering after it, so every client
/// shows its template's name (MSG-009A); the familiar window (`CompanionInfo`) keeps the record's name. With
/// the default `record` every spawn carries the record's name.
#[tokio::test]
async fn fms_030_fms_150_q_2243_entity_name_record_or_template() {
    let _timed = Timed::start("fms_030_q_2243");
    let template = summoned_names(&[(
        "profile/world/companions.toml",
        "[familiars]\nentity_name='template'",
    )])
    .await;
    assert_eq!(
        template,
        (
            [String::new(), String::new(), String::new()],
            "KeeperPet".to_owned()
        ),
        "template: the spawns name no one, the window the record"
    );
    let record = summoned_names(&[]).await;
    let pet = "KeeperPet".to_owned();
    assert_eq!(
        record,
        ([pet.clone(), pet.clone(), pet.clone()], pet),
        "record: every spawn and the window carry the record's name"
    );
}
