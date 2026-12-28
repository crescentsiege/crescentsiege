//! Statuses (specs/47 SKS-055 to SKS-059, SKS-070, SKS-071) and the skill state a zone change and a
//! logout carry (SKS-090). Ports of the socket tests in `tests/zone/skills_cast.rs`.

use super::*;

async fn layers(a: &Arena, expected: &[u8]) {
    let Reply::StatusLayers(layers) = a.command(Command::StatusLayers(a.owner)).await else {
        unreachable!()
    };
    assert_eq!(layers, expected);
}

/// Skill 601: the `refuse` status 2 of skill 102 on everyone within 1 m of an NPC target.
const AREA_REFUSE_SKILL: &str = "[[row]]\nid = 601\nname = \"test.area_refuse\"\naim = \"target\"\naffects = \"npcs\"\nrange_mode = \"unlimited\"\n";
const AREA_REFUSE_EFFECT: &str = "[[row]]\nskill = 601\norder = 0\nkind = \"status\"\nstatus = 2\nduration = -1\nradius = 1\naffects = \"npcs\"\n";

/// SKS-056: a status refused on an area only marks the entry: the second area cast of the `refuse`
/// status on the same NPC says `refused` for it and sends no `SkillFailed { already }`, which a
/// single-target cast would; the caster's next cast is answered as usual.
#[tokio::test]
async fn sks_056_a_status_refused_on_an_area_only_marks_its_entry() {
    let _timed = Timed::start("sks_056_area_refusal");
    let skills = format!(
        "{}\n{}\n{AREA_REFUSE_SKILL}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{AREA_REFUSE_EFFECT}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
    ];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, true, None, extras).await;
    let npc = a.npc;
    let first = land(&mut a.caster, 601, Some(npc), None).await;
    assert!(
        first
            .entries
            .iter()
            .any(|entry| entry.target == npc && entry.result == SkillHitResult::Hit),
        "{first:?}"
    );
    let second = land(&mut a.caster, 601, Some(npc), None).await;
    assert!(
        second
            .entries
            .iter()
            .any(|entry| entry.target == npc && entry.result == SkillHitResult::Refused),
        "{second:?}"
    );
    // No `SkillFailed` follows: the next casting message is the next cast's own fire.
    let next = land(&mut a.caster, 104, Some(a.owner), None).await;
    assert_eq!(next.entries[0].result, SkillHitResult::Hit);
    a.server.shutdown().await.unwrap();
}

/// SKS-055 and SKS-056: a `status` effect applies its instance by the slot's policy, `repeat` for
/// an enemy or NPC caster and `repeat_friendly` for self: `replace`, `refuse` (entry `refused` and
/// `SkillFailed { already }`), `refuse_same_kind` by the beneficial flag, `separate` up to
/// `max_instances` (the oldest ends) and `keep_stronger`.
#[tokio::test]
async fn sks_055_056_repeat_policies_use_relation_beneficial_flag_and_strength() {
    let _timed = Timed::start("sks_056");
    let mut a = Arena::with_effects(1, false, false, true).await;
    let owner = a.owner;
    let npc = a.npc;
    let mut oldest = None;
    for (skill, friendly_refused, hostile_refused) in [
        (101, true, false),
        (102, false, true),
        (103, true, true),
        (104, false, false),
        (105, true, true),
    ] {
        for (target, refuse) in [(owner, friendly_refused), (npc, hostile_refused)] {
            let first = land(&mut a.caster, skill, Some(target), None).await;
            assert_eq!(first.entries[0].result, SkillHitResult::Hit);
            if target == owner {
                let update = status_update(&mut a.caster).await;
                if skill == 104 {
                    oldest = Some(update.set[0].instance);
                }
            }
            let second = land(&mut a.caster, skill, Some(target), None).await;
            if refuse {
                assert_eq!(second.entries[0].result, SkillHitResult::Refused);
                let failure = failed(&mut a.caster, SkillCode::Already).await;
                assert_eq!((failure.cast, failure.seq), (Some(second.cast), None));
            } else {
                assert_eq!(second.entries[0].result, SkillHitResult::Hit);
                if target == owner {
                    let update = status_update(&mut a.caster).await;
                    assert_eq!(update.removed.is_empty(), skill == 104);
                }
            }
        }
    }
    assert_eq!(
        land(&mut a.caster, 135, Some(owner), None).await.entries[0].result,
        SkillHitResult::Hit
    );
    assert_eq!(
        land(&mut a.caster, 134, Some(npc), None).await.entries[0].result,
        SkillHitResult::Hit
    );
    land(&mut a.caster, 104, Some(owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [oldest.unwrap()]);
    a.server.shutdown().await.unwrap();
}

/// SKS-055 and SKS-057: mods change the derived values and cast speed; `status_values` changes the
/// duration and mods. SKS-058: `stunned`, `rooted`, `silenced`, `no_cooldown`, `disarmed`,
/// `invulnerable` and `blocks_stealth` act as the table says. SKS-084: a status with `npc_effect`
/// false is held by an NPC without effect. SKS-059: instances expire each on its own.
#[tokio::test]
async fn sks_055_057_058_084_modifiers_states_and_independent_expiry() {
    let _timed = Timed::start("sks_058");
    use cs_bot::proto::entity_state_bits::{ROOTED, SILENCED, STUNNED};
    let mut a = Arena::with_effects(1, false, false, true).await;
    let owner = a.owner;
    let npc = a.npc;
    let row = own_status(&mut a.caster, 136, owner).await;
    let stats = world_message(&mut a.caster, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats),
        _ => None,
    })
    .await;
    for (id, expected) in [(19, 75), (20, 50)] {
        assert_eq!(
            stats.stats.iter().find(|stat| stat.id == id).unwrap().value,
            expected
        );
    }
    let Reply::RuleEntity(view) = a.command(Command::RuleEntity(owner)).await else {
        unreachable!()
    };
    assert_eq!(
        view.field("base_values")
            .unwrap()
            .field("attack")
            .unwrap()
            .as_real(),
        Some(10.0)
    );
    assert_eq!(
        view.field("stats").unwrap().field("attack").unwrap().as_real(),
        Some(12.0)
    );
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let fast = start(&mut a.caster, 9).await;
    assert_eq!(fast.cast_time, 1.0);
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, fast.cast, SkillInterruptedReason::Cancelled).await;
    a.caster.status_cancel(row.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [row.instance]);

    let two_hundred_twenty = own_status(&mut a.caster, 120, owner).await;
    assert_eq!(two_hundred_twenty.total, Some(1.0));
    let stats = world_message(&mut a.caster, |message| match message {
        ServerMessage::SelfStats(stats) if stats.hp_max == 220 => Some(stats),
        _ => None,
    })
    .await;
    assert_eq!(stats.hp, 100);
    let stun = own_status(&mut a.caster, 107, owner).await;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::Stunned).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & STUNNED != 0)
    );
    a.caster.status_cancel(stun.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [stun.instance]);

    let root = own_status(&mut a.caster, 108, owner).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & ROOTED != 0)
    );
    // WLD-010 (Q-1592): the root refuses moves applied more than `move.speed_grace` (1 s) after
    // it began.
    a.tick(21).await;
    a.caster
        .move_input(walk([6.1, 0.0, 4.0], 1, MoveMode::Walk))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::MoveCorrection(value) if value.seq == 1 => Some(value),
        _ => None,
    })
    .await;
    a.caster.status_cancel(root.instance).unwrap();
    status_update(&mut a.caster).await;

    let silence = own_status(&mut a.caster, 109, owner).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & SILENCED != 0)
    );
    a.caster.skill_cast(request(3, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Silenced).await;
    land(&mut a.caster, 138, Some(owner), None).await;
    a.caster.status_cancel(silence.instance).unwrap();
    status_update(&mut a.caster).await;

    let cooldown = own_status(&mut a.caster, 111, owner).await;
    for _ in 0..2 {
        a.caster.skill_cast(request(3, None, None)).unwrap();
        let fire = fire(&mut a.caster, 3).await;
        assert_eq!(fire.cooldown, None);
        effect(&mut a.caster, fire.cast).await;
    }
    a.caster.status_cancel(cooldown.instance).unwrap();
    status_update(&mut a.caster).await;

    let disarm = own_status(&mut a.caster, 110, owner).await;
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::State).await;
    assert!(matches!(
        a.command(Command::Strike {
            attacker: owner,
            target: npc
        })
        .await,
        Reply::Applied
    ));
    assert!(matches!(
        a.command(Command::Inspect(npc)).await,
        Reply::Npc { total_damage: 0, .. }
    ));
    a.caster.status_cancel(disarm.instance).unwrap();
    status_update(&mut a.caster).await;

    let invulnerable = own_status(&mut a.caster, 112, owner).await;
    assert_eq!(
        land(&mut a.caster, 126, Some(owner), None).await.entries[0].result,
        SkillHitResult::Immune
    );
    a.caster.status_cancel(invulnerable.instance).unwrap();
    status_update(&mut a.caster).await;
    land(&mut a.caster, 114, Some(npc), None).await;
    assert_eq!(land(&mut a.caster, 126, Some(npc), None).await.entries[0].hp, -14);

    let blind = own_status(&mut a.caster, 113, owner).await;
    assert!(blind.beneficial);
    let blocked_stealth = land(&mut a.caster, 125, Some(owner), None).await;
    assert_eq!(blocked_stealth.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::Already).await.cast,
        Some(blocked_stealth.cast)
    );
    assert_eq!(
        land(&mut a.caster, 137, Some(owner), None).await.entries[0].result,
        SkillHitResult::Hit
    );

    let first = own_status(&mut a.caster, 121, owner).await;
    let second = own_status(&mut a.caster, 121, owner).await;
    a.tick(4).await;
    zone_barrier(&mut a.caster, npc, no_status_or_cast).await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [first.instance]);
    assert_eq!(status_update(&mut a.caster).await.removed, [second.instance]);
    a.server.shutdown().await.unwrap();
}

/// SKS-059: an instance ends when its owner strikes (`attack`), fires a cast (`cast`), moves
/// (`move`), loses hp (`damage`) or dies (`death`), with `StatusUpdate` to the owner and
/// `EntityStatuses` to observers of a `visible` status.
#[tokio::test]
async fn sks_059_status_end_events_and_observer_snapshots() {
    let _timed = Timed::start("sks_059");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    let npc = a.npc;
    let shot = land(&mut a.caster, 144, Some(owner), None).await;
    assert_eq!(shot.entries[0].result, SkillHitResult::Hit);
    let attack = status_update(&mut a.caster).await.set[0].instance;
    let cast = status_update(&mut a.caster).await.set[0].instance;
    a.command(Command::Strike {
        attacker: owner,
        target: npc,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [attack]);
    land(&mut a.caster, 138, Some(owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [cast]);

    let move_end = own_status(&mut a.caster, 118, owner).await;
    a.caster
        .move_input(walk([6.1, 0.0, 4.0], 1, MoveMode::Walk))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [move_end.instance]);

    let damage = own_status(&mut a.caster, 117, owner).await;
    a.command(Command::Strike {
        attacker: npc,
        target: owner,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [damage.instance]);

    let death = own_status(&mut a.caster, 107, owner).await;
    let visible = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == owner && !statuses.statuses.is_empty() => {
            Some(statuses)
        }
        _ => None,
    })
    .await;
    assert_eq!(visible.statuses[0].status, 7);
    a.command(Command::Kill(owner)).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [death.instance]);
    let cleared = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == owner => Some(statuses),
        _ => None,
    })
    .await;
    assert!(cleared.statuses.is_empty());
    a.server.shutdown().await.unwrap();
}

/// SKS-059, WLD-081: a strike that takes no hp does not end the target's `damage` statuses (the
/// next update the owner gets is the status landed after it); a strike that costs its attacker
/// hp (`attacker_hp_loss`) ends the attacker's, and its observers see the hp it lost.
#[tokio::test]
async fn sks_059_damage_statuses_end_only_when_a_strike_takes_hp() {
    let _timed = Timed::start("sks_059_hp_lost");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.damage = function(attacker)
    local loss = if attacker.kind == "player" then 5 else 0
    return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, attacker_hp_loss = loss, stun = 0}
end
"#,
        "",
    )
    .await;
    let owner = a.owner;
    let damage = own_status(&mut a.caster, 117, owner).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: owner,
    })
    .await;
    let move_end = own_status(&mut a.caster, 118, owner).await;
    a.caster
        .move_input(walk([6.1, 0.0, 4.0], 1, MoveMode::Walk))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [move_end.instance]);
    a.command(Command::Strike {
        attacker: owner,
        target: a.npc,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [damage.instance]);
    // The attacker's lost hp reaches its observers.
    let hp_pct = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == owner && state.hp_pct < 100 => Some(state.hp_pct),
        _ => None,
    })
    .await;
    assert_eq!(hp_pct, 95);
    a.server.shutdown().await.unwrap();
}

/// SKS-059, WLD-081: a strike that costs its attacker no hp (`attacker_hp_loss` 0) leaves the
/// attacker's `damage` statuses held: the next update the owner gets after its strike is the
/// status landed after it, and a later strike that takes the owner's hp ends the first one.
#[tokio::test]
async fn sks_059_a_strike_that_costs_its_attacker_no_hp_keeps_its_damage_statuses() {
    let _timed = Timed::start("sks_059_attacker_kept");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.damage = function(attacker)
    local hp = if attacker.kind == "player" then 0 else 5
    return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, attacker_hp_loss = 0, stun = 0}
end
"#,
        "",
    )
    .await;
    let owner = a.owner;
    let damage = own_status(&mut a.caster, 117, owner).await;
    a.command(Command::Strike {
        attacker: owner,
        target: a.npc,
    })
    .await;
    let later = own_status(&mut a.caster, 118, owner).await;
    assert_ne!(later.instance, damage.instance);
    a.command(Command::Strike {
        attacker: a.npc,
        target: owner,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [damage.instance]);
    a.server.shutdown().await.unwrap();
}

/// WLD-081, SKS-051: a strike whose `damage` result has `stun` > 0 gives a live struck player
/// the `skills.stun_status` status for that time.
#[tokio::test]
async fn wld_081_sks_051_a_strike_stun_gives_a_live_player_the_stun_status() {
    let _timed = Timed::start("wld_081_stun");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        true,
        r#"
rules.damage = function(attacker)
    local stun = if attacker.kind == "player" then 0 else 2
    return {hp = 5, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = stun}
end
"#,
        "",
    )
    .await;
    let owner = a.owner;
    a.command(Command::Strike {
        attacker: a.npc,
        target: owner,
    })
    .await;
    let stunned = status_update(&mut a.caster).await;
    let set: Vec<_> = stunned
        .set
        .iter()
        .map(|entry| (entry.status, entry.total))
        .collect();
    assert_eq!(set, [(7, Some(2.0))]);
    a.server.shutdown().await.unwrap();
}

/// SKS-070: a layer is on while a harmful instance of a status with that layer is held, and is
/// evaluated again at expiry, cure and death. SKS-071: an `extend` cast (or item) aimed
/// `own_status` lengthens the named instance by total × percent + duration and marks it extended;
/// `already`, `bad_target` (untimed or not `extendable`) and `no_target` refuse it.
#[tokio::test]
async fn sks_070_071_layers_and_extend_item_and_cast_refusals() {
    let _timed = Timed::start("sks_071");
    let mut a = Arena::wave_b(false).await;
    let beneficial = own_status(&mut a.caster, 212, a.owner).await;
    layers(&a, &[]).await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let over_time = own_status(&mut a.caster, 213, a.owner).await;
    layers(&a, &[1, 2]).await;

    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [over_time.instance]);
    layers(&a, &[2]).await;
    let cure = land(&mut a.caster, 200, Some(a.owner), None).await;
    assert_eq!(cure.entries[0].result, SkillHitResult::Hit);
    assert_eq!(status_update(&mut a.caster).await.removed, [timed.instance]);
    layers(&a, &[]).await;

    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let untimed = own_status(&mut a.caster, 211, a.owner).await;
    zone_barrier(&mut a.observer, a.npc, |_| false).await;
    let other = own_status(&mut a.observer, 210, a.peer).await;
    zone_barrier(&mut a.caster, a.npc, |_| false).await;
    let mut item = use_item(5, 15, None);
    item.status = Some(timed.instance);
    a.caster.use_item(item.clone()).unwrap();
    let fire = fire(&mut a.caster, 209).await;
    assert_eq!((fire.seq, fire.item), (None, Some(9006)));
    effect(&mut a.caster, fire.cast).await;
    let update = status_update(&mut a.caster).await;
    assert_eq!(update.set[0].instance, timed.instance);
    assert_eq!(
        (
            update.set[0].extended,
            update.set[0].total,
            update.set[0].remaining
        ),
        (true, Some(4.5), Some(4.5))
    );
    item_ok(&mut a.caster, item.seq).await;

    for (instance, code) in [
        (Some(timed.instance), SkillCode::Already),
        (Some(untimed.instance), SkillCode::BadTarget),
        (Some(beneficial.instance), SkillCode::BadTarget),
        (Some(other.instance), SkillCode::NoTarget),
        (None, SkillCode::NoTarget),
    ] {
        item.status = instance;
        a.caster.use_item(item.clone()).unwrap();
        assert_eq!(failed(&mut a.caster, code).await.seq, None);
        item_ok(&mut a.caster, item.seq).await;
        assert!(a.server.has_items_for_test(WORLD, 1, a.character, 9006, 1).await);
    }
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    assert_eq!(failed(&mut a.caster, SkillCode::Already).await.seq, Some(209));
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    let shot = next(&mut a.caster).await;
    let ServerMessage::SkillFire(shot) = shot else {
        panic!("{shot:?}")
    };
    effect(&mut a.caster, shot.cast).await;
    assert!(status_update(&mut a.caster).await.set[0].extended);
    a.command(Command::Kill(a.owner)).await;
    layers(&a, &[]).await;
    a.server.shutdown().await.unwrap();
}

/// The caster invites the observer and both read the party of two.
async fn party_of_two(a: &mut Arena) {
    use cs_bot::proto::{PartyAnswer, PartyInvite};
    a.caster
        .party_invite(PartyInvite {
            name: "Observer".into(),
        })
        .unwrap();
    let invite = world_message(&mut a.observer, |msg| match msg {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.from, a.character.0);
    a.observer
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    for bot in [&mut a.caster, &mut a.observer] {
        world_message(bot, |msg| {
            matches!(msg, ServerMessage::PartyInfo(_)).then_some(())
        })
        .await;
        for expected in [a.character, a.observer_character] {
            let member = world_message(bot, |msg| match msg {
                ServerMessage::PartyMember(m) => Some(m.member.id),
                _ => None,
            })
            .await;
            assert_eq!(member, expected.0);
        }
    }
}

/// The next `PartyStatus` `bot` gets is `member`'s layer `kind` turning `on`.
async fn layer(bot: &mut Bot, member: CharId, kind: u8, on: bool) {
    let status = world_message(bot, |msg| match msg {
        ServerMessage::PartyStatus(s) => Some(s),
        _ => None,
    })
    .await;
    assert_eq!((status.member, status.kind, status.on), (member.0, kind, on));
}

/// SKS-070: the owner's party members receive `PartyStatus` when a layer turns on or off, at a
/// start, an expiry, a cure and the owner's death.
#[tokio::test]
async fn sks_070_party_status_layers_expiry_cure_and_death() {
    let _timed = Timed::start("sks_070_party");
    let mut a = Arena::wave_b(false).await;
    party_of_two(&mut a).await;

    own_status(&mut a.caster, 212, a.owner).await;
    zone_barrier(&mut a.observer, a.npc, |msg| {
        matches!(msg, ServerMessage::PartyStatus(_))
    })
    .await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    layer(&mut a.observer, a.character, 2, true).await;
    zone_barrier(&mut a.caster, a.npc, |msg| {
        matches!(msg, ServerMessage::PartyStatus(_))
    })
    .await;
    let ailment = own_status(&mut a.caster, 213, a.owner).await;
    layer(&mut a.observer, a.character, 1, true).await;
    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [ailment.instance]);
    layer(&mut a.observer, a.character, 1, false).await;
    land(&mut a.caster, 200, Some(a.owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [timed.instance]);
    layer(&mut a.observer, a.character, 2, false).await;

    own_status(&mut a.caster, 210, a.owner).await;
    layer(&mut a.observer, a.character, 2, true).await;
    a.command(Command::Kill(a.owner)).await;
    layer(&mut a.observer, a.character, 2, false).await;
    session_barrier(&mut a.caster, |msg| matches!(msg, ServerMessage::PartyStatus(_))).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-070, NQS-064: a member who leaves the world (in its party's grace) is shown with no
/// layers: its party gets `PartyStatus` off for each layer it had on.
#[tokio::test]
async fn sks_070_nqs_064_a_member_leaving_the_world_turns_its_layers_off() {
    let _timed = Timed::start("sks_070_leave");
    let mut a = Arena::wave_b(false).await;
    party_of_two(&mut a).await;
    own_status(&mut a.caster, 210, a.owner).await;
    layer(&mut a.observer, a.character, 2, true).await;
    a.caster.return_to_character_select().await.unwrap();
    layer(&mut a.observer, a.character, 2, false).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-070, NQS-065: a player whose layer is already on when it forms a party is shown with it:
/// the joiner's party copy comes with `PartyStatus` on for that layer.
#[tokio::test]
async fn sks_070_nqs_065_a_joiner_sees_the_layers_already_on() {
    let _timed = Timed::start("sks_070_join");
    let mut a = Arena::wave_b(false).await;
    own_status(&mut a.caster, 210, a.owner).await;
    party_of_two(&mut a).await;
    layer(&mut a.observer, a.character, 2, true).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-090: on a zone change a status with `ends_on` `zone_change` ends and the others go with the
/// character keeping their remaining time; at logout and login SKS-091's `persist` applies.
#[tokio::test]
async fn sks_090_statuses_transfer_and_round_trip_through_logout() {
    let _timed = Timed::start("sks_090");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    a.tick(10).await;
    let online = own_status(&mut a.caster, 136, owner).await;
    let real = own_status(&mut a.caster, 123, owner).await;
    let transient = own_status(&mut a.caster, 119, owner).await;
    let zone = own_status(&mut a.caster, 122, owner).await;
    a.caster
        .move_input(walk([8.5, 0.0, 4.0], 1, MoveMode::Run))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [zone.instance]);
    world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let entry = a.caster.zone_ready(2).await.unwrap();
    let set = entry.statuses.unwrap().set;
    assert_eq!(
        set.iter().map(|status| status.instance).collect::<Vec<_>>(),
        [online.instance, real.instance, transient.instance]
    );
    assert_eq!(set[0].remaining, Some(0.95));

    a.caster
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    a.caster.select_character(a.character.0).await.unwrap();
    let entry = a.caster.zone_ready(2).await.unwrap();
    let set = entry.statuses.unwrap().set;
    assert_eq!(
        set.iter().map(|status| status.status).collect::<Vec<_>>(),
        [20, 23]
    );
    assert_eq!(set[0].remaining, Some(0.95));
    assert_ne!(set[0].instance, online.instance);
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_071_090_extended_status_survives_transfer_and_logout() {
    let _timed = Timed::start("sks_071_090");
    let mut a = Arena::wave_b(false).await;
    a.tick(10).await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    let fired = fire(&mut a.caster, 209).await;
    effect(&mut a.caster, fired.cast).await;
    assert!(status_update(&mut a.caster).await.set[0].extended);
    a.caster
        .move_input(walk([8.5, 0., 4.], 1, MoveMode::Run))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let entry = a.caster.zone_ready(2).await.unwrap().statuses.unwrap();
    assert_eq!(entry.set[0].instance, timed.instance);
    assert_eq!(
        (entry.set[0].extended, entry.set[0].total, entry.set[0].remaining),
        (true, Some(4.5), Some(4.45))
    );

    a.caster
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    a.caster.select_character(a.character.0).await.unwrap();
    let entry = a.caster.zone_ready(2).await.unwrap().statuses.unwrap();
    assert_ne!(entry.set[0].instance, timed.instance);
    assert_eq!(
        (entry.set[0].extended, entry.set[0].total, entry.set[0].remaining),
        (true, Some(4.5), Some(4.45))
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-090: on a zone change the caster's main and background casts are interrupted (`zone`) and
/// its cooldowns go with it, keeping their remaining time in the new zone.
#[tokio::test]
async fn sks_090_zone_change_interrupts_casts_and_keeps_cooldowns() {
    let _timed = Timed::start("sks_090_casts");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    // Skill 3 has a 1 s cooldown: 20 ticks, of which 5 pass in zone 1.
    let shot = land(&mut a.caster, 3, Some(owner), None).await;
    assert!(shot.entries.iter().all(|entry| entry.target == owner));
    a.tick(5).await;
    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 9).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    a.server
        .place_character_for_test(a.character, 2, [24.0, 0.0, 24.0], 0.0)
        .await
        .unwrap();
    let mut interrupted = BTreeMap::new();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillInterrupted(value) => {
            interrupted.insert(value.cast, value.reason);
            None
        }
        ServerMessage::SkillFire(value) => panic!("a cast fired: {value:?}"),
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    assert_eq!(
        interrupted,
        BTreeMap::from([
            (main.cast, SkillInterruptedReason::Zone),
            (background.cast, SkillInterruptedReason::Zone)
        ])
    );
    let entry = a.caster.zone_ready(2).await.unwrap();
    let cooldowns = entry.cooldowns.unwrap();
    let remaining = cooldowns
        .entries
        .iter()
        .find(|entry| entry.key == CooldownKey::Skill && entry.id == 3)
        .map(|entry| entry.remaining);
    assert_eq!(remaining, Some(0.75), "{cooldowns:?}");
    a.caster.skill_cast(request(3, Some(owner), None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.server.0.tick_zone(WORLD, 2, 15).await.unwrap();
    land(&mut a.caster, 3, Some(owner), None).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-084: statuses on an NPC follow §4: a `stunned` NPC faints (WLD-075), a `move_speed` mod
/// scales its run speed, a status with `npc_effect` false is held without effect, and its
/// statuses end at its death.
#[tokio::test]
async fn sks_084_npc_statuses_faint_scale_speed_hold_inert_and_end_at_death() {
    let _timed = Timed::start("sks_084");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            speed_mods: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let Reply::Spawned(npc) = a
        .command(Command::SpawnCopy {
            template: 7,
            at: [6.0, 0.0, 34.0],
        })
        .await
    else {
        unreachable!()
    };
    // The NPC chases the caster from 30 m; where it is after each of 10 ticks.
    let chase = async |a: &mut Arena| {
        a.command(Command::MoveNpc(npc, [6.0, 0.0, 34.0])).await;
        a.command(Command::OrderNpc {
            npc,
            target: a.owner,
            leash: 60.0,
        })
        .await;
        let mut path = Vec::with_capacity(10);
        for _ in 0..10 {
            a.tick(1).await;
            let Reply::Brain { position, .. } = a.command(Command::InspectBrain(npc)).await else {
                unreachable!()
            };
            path.push(34.0 - position[2]);
        }
        <[f32; 10]>::try_from(path).unwrap()
    };
    // One 7.5 m step at `run_speed` 5 m/s.
    let before = chase(&mut a).await;
    assert_eq!(before, [0.0, 0.0, 0.0, 7.5, 7.5, 7.5, 7.5, 7.5, 7.5, 7.5]);
    // Status 1 carries `move_speed` 200 %: the same step covers twice the distance.
    a.command(Command::MoveNpc(npc, [6.0, 0.0, 8.0])).await;
    land(&mut a.caster, 101, Some(npc), None).await;
    let after = chase(&mut a).await;
    assert_eq!(after, before.map(|metres| metres * 2.0));

    // Stunned, it faints.
    a.command(Command::MoveNpc(npc, [6.0, 0.0, 8.0])).await;
    land(&mut a.caster, 107, Some(npc), None).await;
    let Reply::Brain { state, .. } = a.command(Command::InspectBrain(npc)).await else {
        unreachable!()
    };
    assert_eq!(state, "fainting");

    // An `invulnerable` status with `npc_effect` false is held and changes nothing.
    land(&mut a.caster, 114, Some(npc), None).await;
    assert_eq!(land(&mut a.caster, 126, Some(npc), None).await.entries[0].hp, -14);
    // Its rule view lists only the statuses that act on it.
    let Reply::RuleEntity(view) = a.command(Command::RuleEntity(npc)).await else {
        unreachable!()
    };
    let Some(cs_script::Value::List(active)) = view.field("statuses") else {
        panic!("{view:?}")
    };
    let active: Vec<_> = active
        .iter()
        .map(|status| {
            status
                .field("status")
                .and_then(|key| key.as_str().map(str::to_owned))
        })
        .collect();
    assert_eq!(active, [Some("replace".to_owned()), Some("stun".to_owned())]);
    // The observer sees both visible ones held, and sees them end at the NPC's death.
    let shown = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == npc && statuses.statuses.len() == 2 => {
            Some(statuses)
        }
        _ => None,
    })
    .await;
    assert_eq!(
        shown.statuses.iter().map(|held| held.status).collect::<Vec<_>>(),
        [7, 14]
    );
    a.command(Command::Kill(npc)).await;
    let cleared = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == npc => Some(statuses),
        _ => None,
    })
    .await;
    assert!(cleared.statuses.is_empty(), "{cleared:?}");
    a.server.shutdown().await.unwrap();
}

/// SKS-084 with WLD-075: a `stunned` NPC faints, and a fainting NPC "does not act, search, react
/// or change target"; it stands only when the stun ends. Under an untimed stun it is still
/// `fainting` two seconds later, past the think passes that would stand up an NPC whose faint
/// had ended, and after another status lands on it.
#[tokio::test]
async fn sks_084_wld_075_a_stunned_npc_stays_fainting_while_the_stun_lasts() {
    let _timed = Timed::start("sks_084_stun_lasts");
    let mut a = Arena::configured(1, false, false, false, None, ArenaExtras::default()).await;
    let Reply::Spawned(npc) = a
        .command(Command::SpawnCopy {
            template: 7,
            at: [6.0, 0.0, 8.0],
        })
        .await
    else {
        unreachable!()
    };
    land(&mut a.caster, 107, Some(npc), None).await;
    let state = async |a: &Arena| {
        let Reply::Brain { state, .. } = a.command(Command::InspectBrain(npc)).await else {
            unreachable!()
        };
        state
    };
    assert_eq!(state(&a).await, "fainting");
    a.tick(40).await;
    assert_eq!(state(&a).await, "fainting");
    // Another status landing during the stun does not stand it up either.
    land(&mut a.caster, 101, Some(npc), None).await;
    assert_eq!(state(&a).await, "fainting");
    a.server.shutdown().await.unwrap();
}

/// SKS-084: an NPC's statuses end at its respawn. Death ends the statuses whose `ends_on` has
/// `death` (SKS-092); one without it (status 19, `ends_on = []`) is still held by the corpse, and
/// the respawned NPC holds none (its rule view lists no status).
#[tokio::test]
async fn sks_084_npc_statuses_end_at_respawn() {
    let _timed = Timed::start("sks_084_respawn");
    let spawns = include_str!("../../zone/combat_spawns.toml").replacen(
        "template = 7\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n",
        "template = 7\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn = 1.0\n",
        1,
    );
    assert!(spawns.contains("respawn = 1.0"));
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            files: &[("zones/synthetic.cszsrv", &spawns)],
            ..ArenaExtras::default()
        },
    )
    .await;
    let Reply::NpcSpawn { id: npc, .. } = a.command(Command::SpawnedNpc(7)).await else {
        unreachable!()
    };
    let held = async |a: &Arena| {
        let Reply::RuleEntity(view) = a.command(Command::RuleEntity(npc)).await else {
            unreachable!()
        };
        let Some(cs_script::Value::List(active)) = view.field("statuses") else {
            panic!("{view:?}")
        };
        active
            .iter()
            .filter_map(|status| status.field("status")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    // Status 1 ends at death (the default `ends_on`); status 19 does not.
    land(&mut a.caster, 101, Some(npc), None).await;
    land(&mut a.caster, 119, Some(npc), None).await;
    assert_eq!(held(&a).await, ["replace", "no_cancel"]);
    a.command(Command::Kill(npc)).await;
    assert_eq!(held(&a).await, ["no_cancel"]);

    // One second later (and well past it) the spawn brings it back under its id, holding nothing.
    a.tick(100).await;
    world_message(&mut a.observer, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == npc => Some(()),
        _ => None,
    })
    .await;
    let Reply::NpcSpawn { id: back, .. } = a.command(Command::SpawnedNpc(7)).await else {
        unreachable!()
    };
    assert_eq!(back, npc);
    assert!(held(&a).await.is_empty());
    a.server.shutdown().await.unwrap();
}

/// SKS-084: a status that outlives the death ends at the respawn, and so does what it changed.
/// Here the root (status 8) has `ends_on = []`: the corpse keeps it, and the copy that comes back
/// under the same id is spawned without the `rooted` state bit.
#[tokio::test]
async fn sks_084_a_respawned_npc_comes_back_without_the_states_of_its_outlived_statuses() {
    use cs_bot::proto::entity_state_bits::ROOTED;
    let _timed = Timed::start("sks_084_respawn_states");
    let spawns = include_str!("../../zone/combat_spawns.toml").replacen(
        "template = 7\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n",
        "template = 7\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn = 1.0\n",
        1,
    );
    assert!(spawns.contains("respawn = 1.0"));
    let root = "key = \"root\"\nstates = [\"rooted\"]\n";
    let statuses =
        include_str!("../../zone/skills_statuses.toml").replacen(root, &format!("{root}ends_on = []\n"), 1);
    assert!(statuses.contains("rooted\"]\nends_on = []"));
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            files: &[
                ("zones/synthetic.cszsrv", &spawns),
                ("tables/statuses.toml", &statuses),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let Reply::NpcSpawn { id: npc, .. } = a.command(Command::SpawnedNpc(7)).await else {
        unreachable!()
    };
    land(&mut a.caster, 108, Some(npc), None).await;
    world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == npc && state.state & ROOTED != 0 => Some(()),
        _ => None,
    })
    .await;
    a.command(Command::Kill(npc)).await;

    a.tick(100).await;
    let back = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == npc => Some(spawn),
        _ => None,
    })
    .await;
    assert_eq!(back.state & ROOTED, 0, "{back:?}");
    a.server.shutdown().await.unwrap();
}

/// The next `SkillEffect` of `skill` cast by `caster`, skipping everything else.
async fn effect_of(bot: &mut Bot, skill: u32, caster: EntityId) -> SkillEffect {
    world_message(bot, |message| match message {
        ServerMessage::SkillEffect(value) if value.skill == skill && value.caster == Some(caster) => {
            Some(value)
        }
        _ => None,
    })
    .await
}

/// SKS-059 `ends_on` `struck` (Q-1607) on synthetic rows: a stealthed
/// player seen by a hostile player holding `detect`. A monster strike and a player strike refused
/// by WLD-083 (here `strike_allowed`) leave stealth on; the hostile player's basic strike graded
/// `miss` ends it (`StatusUpdate` to the owner, `hidden` cleared in `EntityState`), and so does a
/// harmful skill of that player that misses; a beneficial skill of that player leaves it on.
#[tokio::test]
async fn sks_059_q_1607_hostile_player_strike_or_harmful_skill_ends_stealth() {
    use cs_bot::proto::Posture;
    use cs_bot::proto::entity_state_bits::{HIDDEN, SITTING};
    let _timed = Timed::start("sks_059_stealth");
    let stealth_row = "key = \"stealth\"\nstates = [\"stealth\"]\n";
    let statuses = include_str!("../../zone/skills_statuses.toml").replace(
        stealth_row,
        &format!("{stealth_row}ends_on = [\"death\", \"struck\"]\n"),
    );
    assert!(statuses.contains("\"struck\""));
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(true),
        ArenaExtras {
            rules: r#"
rules.hit_chance = function() return "miss" end
rules.strike_allowed = function(attacker, target, skill) return attacker.posture ~= "sitting" end
"#,
            files: &[("tables/statuses.toml", &statuses)],
            ..ArenaExtras::default()
        },
    )
    .await;
    let (owner, peer, npc) = (a.owner, a.peer, a.npc);
    let hidden = async |a: &Arena| {
        let Reply::PlayerVitals { state, .. } = a.command(Command::PlayerVitals(owner)).await else {
            unreachable!()
        };
        state & HIDDEN != 0
    };
    let sit = async |a: &mut Arena, sitting: bool| {
        a.observer
            .send(ClientMessage::Posture(Posture { sitting }))
            .unwrap();
        world_message(&mut a.observer, |message| match message {
            ServerMessage::EntityState(state)
                if state.id == peer && (state.state & SITTING != 0) == sitting =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    };
    let stealth_self = async |a: &mut Arena| {
        a.caster.skill_cast(request(217, Some(owner), None)).unwrap();
        effect_of(&mut a.caster, 217, owner).await;
        let update = status_update(&mut a.caster).await;
        assert_eq!(update.set.len(), 1, "{update:?}");
        update.set[0].instance
    };
    a.observer.skill_cast(request(218, Some(peer), None)).unwrap();
    effect_of(&mut a.observer, 218, peer).await;
    let stealth = stealth_self(&mut a).await;
    assert!(hidden(&a).await);

    // A monster's strike does not end it.
    a.command(Command::Strike {
        attacker: npc,
        target: owner,
    })
    .await;
    assert!(hidden(&a).await);
    // Nor does an attempt that WLD-083 refuses.
    sit(&mut a, true).await;
    a.command(Command::Strike {
        attacker: peer,
        target: owner,
    })
    .await;
    assert!(hidden(&a).await);
    sit(&mut a, false).await;

    // The hostile player's strike, graded `miss`, ends it.
    a.command(Command::Strike {
        attacker: peer,
        target: owner,
    })
    .await;
    let update = status_update(&mut a.caster).await;
    assert_eq!(update.removed, vec![stealth]);
    world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == owner && state.state & HIDDEN == 0 => Some(()),
        _ => None,
    })
    .await;
    assert!(!hidden(&a).await);

    // A harmful skill of that player ends it as well, a miss included.
    let again = stealth_self(&mut a).await;
    assert!(hidden(&a).await);
    a.observer.skill_cast(request(127, Some(owner), None)).unwrap();
    let healed = effect_of(&mut a.observer, 127, peer).await;
    assert_eq!(healed.entries[0].result, SkillHitResult::Hit);
    assert!(hidden(&a).await, "a beneficial skill leaves stealth on");
    a.observer.skill_cast(request(28, Some(owner), None)).unwrap();
    let missed = effect_of(&mut a.observer, 28, peer).await;
    assert_eq!(missed.entries[0].result, SkillHitResult::Miss);
    let update = status_update(&mut a.caster).await;
    assert_eq!(update.removed, vec![again]);
    assert!(!hidden(&a).await);
    a.server.shutdown().await.unwrap();
}

/// SKS-071: a cast names a status instance only when it is aimed `own_status`, and an `extend`
/// effect in a cast that names no instance does nothing: a skill aimed `self` with an `extend`
/// effect, sent with `SkillCast.status` naming the caster's timed instance, lands without
/// lengthening it (no `StatusUpdate`).
#[tokio::test]
async fn sks_071_an_extend_aimed_self_names_no_instance_and_extends_nothing() {
    let _timed = Timed::start("sks_071_self_extend");
    let skills = format!(
        "{}\n{}\n{}\n[[row]]\nid = 299\nname = \"test.self_extend\"\naim = \"self\"\n\
         affects = \"self\"\nrange_mode = \"unlimited\"\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
        include_str!("../../zone/skills_wave_b.toml"),
    );
    let effects = format!(
        "{}\n{}\n{}\n[[row]]\nskill = 299\norder = 0\nkind = \"extend\"\npercent = 50\n",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
        include_str!("../../zone/skills_wave_b_rows.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
    ];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, Some(false), extras).await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let mut cast = request(299, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    let fired = fire(&mut a.caster, 299).await;
    effect(&mut a.caster, fired.cast).await;
    zone_barrier(&mut a.caster, a.npc, |message| {
        matches!(message, ServerMessage::StatusUpdate(_))
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// specs/32 `SelfStats.attack_reach` (Q-1753): a status whose mods change `attack_reach` (here
/// `status_values` gives skill 101's status +2 m) sends the new reach in the next `SelfStats`,
/// and its end sends the old one back.
#[tokio::test]
async fn q_1753_a_status_that_changes_attack_reach_sends_it() {
    let _timed = Timed::start("q_1753_status_reach");
    let rules = r#"
local status_values = rules.status_values
rules.status_values = function(caster, target, skill, effect)
    if skill.id == 101 then
        return {duration = effect.duration, mods = {{value = "attack_reach", add = 2, percent = 100}}}
    end
    return status_values(caster, target, skill, effect)
end
"#;
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules,
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    let next_reach = |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.attack_reach),
        _ => None,
    };
    let longer = own_status(&mut a.caster, 101, owner).await;
    assert_eq!(world_message(&mut a.caster, next_reach).await, Some(4.0));
    a.caster.status_cancel(longer.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [longer.instance]);
    assert_eq!(world_message(&mut a.caster, next_reach).await, Some(2.0));
    a.server.shutdown().await.unwrap();
}

/// WLD-010, WLD-013, SKS-057: a GM lowered to level 0 while in the world (a live level change) is
/// bound at once by the speed factor it has, the product of its `move_speed` statuses: under the
/// 50 % slow of status 2 its run speed is 2.25 m/s. Run reports of 0.3 m on every tick each pass
/// WLD-010's per-input bound (2.25 m/s × 0.05 s × 1.2 + 0.5 m slack), and WLD-013's sustained
/// bound from the level change's fresh entries, 1.1 × 2.25 m/s × 0.05 s per tick + 0.25 s ×
/// 2.25 m/s + 0.5 m, holds for six of them: the seventh (2.1 m against 1.93 m) is corrected.
#[tokio::test]
async fn wld_013_sks_057_a_gm_lowered_to_level_0_is_bound_by_its_slowed_speed_at_once() {
    let _timed = Timed::start("wld_013_lowered_gm");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            speed_mods: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    assert!(
        a.server
            .set_character_gm_level_for_test(WORLD, 1, a.character, GmLevel::GameMaster)
            .await
    );
    own_status(&mut a.caster, 102, owner).await;
    a.tick(20).await;
    assert!(
        a.server
            .set_character_gm_level_for_test(WORLD, 1, a.character, GmLevel::Player)
            .await
    );
    zone_barrier(&mut a.caster, owner, |_| false).await;
    let corrected = |message: &ServerMessage| matches!(message, ServerMessage::MoveCorrection(_));
    for seq in 1..=6u16 {
        let to = [6.0, 0.0, 4.0 + 0.3 * f32::from(seq)];
        a.caster.move_input(walk(to, seq, MoveMode::Run)).unwrap();
        zone_barrier(&mut a.caster, owner, corrected).await;
        a.tick(1).await;
        zone_barrier(&mut a.caster, owner, corrected).await;
    }
    a.caster
        .move_input(walk([6.0, 0.0, 6.1], 7, MoveMode::Run))
        .unwrap();
    zone_barrier(&mut a.caster, owner, corrected).await;
    a.tick(1).await;
    let seq = world_message(&mut a.caster, |message| match message {
        ServerMessage::MoveCorrection(correction) => Some(correction.seq),
        _ => None,
    })
    .await;
    assert_eq!(seq, 7);
    a.server.shutdown().await.unwrap();
}

/// WLD-010, WLD-013, SKS-057: a speed factor set while a `move_speed` status holds combines with
/// the status at once: a factor of 2 under the 50 % slow of status 2 is the plain run speed,
/// 4.5 m/s, from the change on. Run reports of 0.45 m on every tick each pass WLD-010's bound
/// (4.5 m/s × 0.05 s × 1.2 + 0.5 m slack), and WLD-013's sustained bound, 1.1 × 4.5 m/s × 0.05 s
/// per tick + 0.25 s × 4.5 m/s + 0.5 m, holds for eight of them: the ninth (4.05 m against
/// 3.85 m) is corrected.
#[tokio::test]
async fn wld_013_sks_057_a_speed_factor_set_under_a_slow_combines_with_it_at_once() {
    let _timed = Timed::start("wld_013_factor_under_slow");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            speed_mods: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    own_status(&mut a.caster, 102, owner).await;
    assert!(
        a.server
            .set_character_speed_factor(WORLD, 1, a.character, 2.0)
            .await
    );
    zone_barrier(&mut a.caster, owner, |_| false).await;
    let corrected = |message: &ServerMessage| matches!(message, ServerMessage::MoveCorrection(_));
    for seq in 1..=8u16 {
        let to = [6.0, 0.0, 4.0 + 0.45 * f32::from(seq)];
        a.caster.move_input(walk(to, seq, MoveMode::Run)).unwrap();
        zone_barrier(&mut a.caster, owner, corrected).await;
        a.tick(1).await;
        zone_barrier(&mut a.caster, owner, corrected).await;
    }
    a.caster
        .move_input(walk([6.0, 0.0, 8.05], 9, MoveMode::Run))
        .unwrap();
    zone_barrier(&mut a.caster, owner, corrected).await;
    a.tick(1).await;
    let seq = world_message(&mut a.caster, |message| match message {
        ServerMessage::MoveCorrection(correction) => Some(correction.seq),
        _ => None,
    })
    .await;
    assert_eq!(seq, 9);
    a.server.shutdown().await.unwrap();
}

/// SKS-059, SKS-053: a skill ends the target's `damage` statuses only when it takes hp. A heal
/// (skill 127) that raises the hurt owner's hp and a spell that takes only mp (128) leave them
/// held: the next update the owner gets is the status landed after them. A spell that takes hp
/// (126, 14 hp) ends them, and its observers see the hp it left.
#[tokio::test]
async fn sks_059_053_a_skill_ends_damage_statuses_only_when_it_takes_hp() {
    let _timed = Timed::start("sks_059_skill_hp");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    // A monster strike of 10 hp first, so the heal raises the owner's hp.
    a.command(Command::Strike {
        attacker: a.npc,
        target: owner,
    })
    .await;
    let damage = own_status(&mut a.caster, 117, owner).await;
    let peer = a.peer;
    // The observer's own `SkillEffect` of `skill` on the owner, skipping the owner's casts.
    let hit = async |bot: &mut Bot, skill: u32| {
        bot.skill_cast(request(skill, Some(owner), None)).unwrap();
        world_message(bot, |message| {
            matches!(message, ServerMessage::SkillEffect(effect)
                if effect.skill == skill && effect.caster == Some(peer))
            .then_some(())
        })
        .await;
    };
    hit(&mut a.observer, 127).await;
    hit(&mut a.observer, 128).await;
    // The owner is sent the observer's casts, and no status removal.
    zone_barrier(
        &mut a.caster,
        a.npc,
        |message| matches!(message, ServerMessage::StatusUpdate(update) if !update.removed.is_empty()),
    )
    .await;
    let later = own_status(&mut a.caster, 118, owner).await;
    assert_ne!(later.instance, damage.instance);
    hit(&mut a.observer, 126).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [damage.instance]);
    // The strike's 90 % came first; the spell leaves 86 %.
    world_message(&mut a.observer, |message| {
        matches!(message, ServerMessage::EntityState(state) if state.id == owner && state.hp_pct == 86)
            .then_some(())
    })
    .await;
    a.server.shutdown().await.unwrap();
}
