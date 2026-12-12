//! specs/4C §4 and §5: following, leashes, sides, stances, targets, commands and regeneration.
//! Ports of the socket tests in `tests/zone/familiars/combat.rs`.

use cs_bot::proto::*;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::{CharacterState, GmLevel};

use super::super::{NO_REGEN, Timed, instance, message, session_barrier};
use super::kit::*;

/// FMS-031: a familiar with no target follows a running owner at the larger of its speed and the
/// owner's, and settles `follow_distance` behind it. FMS-032 and FMS-022: a teleport farther than
/// the leash dismisses it (`zone`) and summons it again next to the owner. FMS-033 (WLD-062):
/// an aggressive monster does not search for it, but answers its strike. FMS-030: killed by a
/// player, it gives that player no experience and drops nothing.
#[tokio::test]
async fn fms_030_031_032_running_follow_teleport_retaliation_and_no_rewards() {
    let _timed = Timed::start("fms_030_031_032");
    let kinds = KINDS.replace("hp=100", "hp=100\nfollow_distance=2");
    let combat = COMBAT.replace(
        "id=2\nhp_max=100\naggression='peaceful'",
        "id=2\nhp_max=100\naggression='aggressive'\nsearch_range=5\nattack_range=2",
    );
    let zones = zone_rows().replacen("id = 1", "id = 1\nhostility = 1", 1);
    let hz = 20;
    let world = start_hz(
        &[
            ("tables/companion_kinds.toml", &kinds),
            ("profile/world/companions.toml", "[companions]\nleash=10"),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", &combat),
            ("tables/zones.toml", &zones),
            ("tables/hostility.toml", "[[row]]\nid=1\nplayers='all'"),
            (
                "profile/rules/follow_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function(attacker) return {hp=if attacker.name=='Hunter' then 200 else 8,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end, drop_money=function() return 77 end }",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(700, 600)]),
    )
    .await;
    record(&world, keeper, 700, 1, "Quick", |_| ()).await;
    let hunter = owner(&world, "Hunter", GmLevel::Player, CharacterState::default()).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    let heading = std::f32::consts::FRAC_PI_2;
    world
        .server()
        .place_character_for_test(keeper, 1, [12.0, 0.0, 12.0], heading)
        .await
        .unwrap();
    let pet = summon(&mut bot, 2, 1).await;
    let start_at = npc_position(&world, pet.id).await;
    let mut owner_at = [12.0, 0.0, 12.0];
    for seq in 3..=12 {
        owner_at[0] += 0.5;
        bot.move_input(MoveInput {
            seq,
            tick: u32::MAX,
            position: owner_at,
            heading,
            mode: MoveMode::Run,
            speed: None,
        })
        .unwrap();
        // The GM round trip puts the move in the zone before its ticks run.
        gm_as(&mut bot, "familiar", true).await;
        ticks(&world, hz / 5).await;
    }
    let followed = npc_position(&world, pet.id).await;
    assert!(
        followed[0] > start_at[0] + 2.0,
        "familiar failed to keep pace from {start_at:?}: {followed:?}"
    );
    ticks(&world, hz * 2).await;
    let settled = npc_position(&world, pet.id).await;
    assert!((settled[0] - (owner_at[0] - 2.0)).abs() < 1.0, "{settled:?}");

    world
        .server()
        .place_character_for_test(keeper, 1, [28.0, 0.0, 27.0], 0.0)
        .await
        .unwrap();
    let gone = wait_gone(&mut bot, CompanionGoneReason::Zone).await;
    assert_eq!(gone.id, pet.id);
    let pet = info(&mut bot).await;
    assert_eq!(pet.serial, gone.serial);
    let near_arrival = npc_position(&world, pet.id).await;
    assert!(
        (near_arrival[0] - 28.0).abs() < 0.1 && (near_arrival[2] - 25.0).abs() < 0.1,
        "{near_arrival:?}"
    );
    let enemy = spawn(&world, 2, [28.0, 0.0, 24.0]).await;
    ticks(&world, hz).await;
    assert_eq!(target_of(&world, enemy).await, None);
    npc_strike(&world, pet.id, enemy).await;
    assert_eq!(target_of(&world, enemy).await, Some(pet.id));

    let (mut hunter_bot, hunter_entity, _) = world.join("Hunter", hunter).await;
    world
        .server()
        .place_character_for_test(hunter, 1, [28.0, 0.0, 25.0], 0.0)
        .await
        .unwrap();
    assert!(
        world
            .server()
            .set_character_gm_level_for_test(1, 1, keeper, GmLevel::Player)
            .await
    );
    run(
        &world,
        Command::Strike {
            attacker: hunter_entity,
            target: pet.id,
        },
    )
    .await;
    let gone = wait_gone(&mut bot, CompanionGoneReason::Died).await;
    assert_eq!(gone.id, pet.id);
    session_barrier(&mut hunter_bot, |message| match message {
        ServerMessage::LootAvailable(loot) => loot.corpse == Some(pet.id),
        ServerMessage::LevelChange(change) => change.own.is_some(),
        _ => false,
    })
    .await;
    world.end().await;
}

/// FMS-041 to FMS-046: `assist` takes what its owner casts a harmful skill at or strikes;
/// `protect` keeps its target and takes what strikes its owner; `loot` takes only what strikes
/// it; `guard` searches for enemies; `watch` takes only what strikes it; `rest` takes nothing;
/// `hide` sets the hidden bit; `hold` takes an enemy near its point and returns there; `formation`
/// follows at the formation offset and protects. FMS-040: a familiar kind refuses a guard stance
/// (`stance`). FMS-047 and FMS-048: `none`, `no_target`, `too_far`, `hungry`, `not_allowed` (no
/// status to cancel, a resting or hidden companion, the rule's refusal with its detail), `dead`
/// and `ok` for `stance`, `attack`, `stop`, `cancel_status` and `dismiss`. FMS-043: `loot` without
/// a supply is refused `no_supply`. FMS-049: an `attack` order makes the target the companion's.
#[tokio::test]
async fn fms_040_049_stance_reactions_and_command_codes() {
    let _timed = Timed::start("fms_040_049");
    let kinds = KINDS.replace("role='guard'", "role='guard'\nsearch_range=8");
    let skills = format!(
        "{SKILLS}\n[[row]]\nid=9\nname='skill.self_ward'\ncaster='familiar'\npage=0\naim='self'\naffects='self'\n[[row]]\nid=10\nname='skill.harm'\npage=0\naim='target'\naffects='enemies'\nrange=10"
    );
    let effects = format!(
        "{}\n[[row]]\nskill=9\norder=0\nkind='status'\nstatus=1\nduration=20\n[[row]]\nskill=10\norder=0\nkind='spell'\namount=-1",
        EFFECTS.replace("duration=2", "duration=-1")
    );
    let hz = 20;
    let world = start_hz(
        &[
            ("tables/companion_kinds.toml", &kinds),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skills.toml", &skills),
            ("tables/skill_effects.toml", &effects),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='self_ward'\nvisible=true\ncancellable='always'",
            ),
            (
                "profile/rules/stance_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=1,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, companion_command_allowed=function(_, companion, command) if companion.name=='Blocked' and command=='attack' then return {code='not_allowed',detail={text='test.denied',args={'attack'}}} end return {code='ok'} end }",
            ),
        ],
        hz,
    )
    .await;
    let ticks_per_second = u64::from(hz);
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![
            instance(1, 0, 700, 600, 1),
            instance(1, 1, 701, 601, 1),
            instance(1, 7, 545, 604, 1),
        ]),
    )
    .await;
    record(&world, id, 700, 1, "Penny", |_| ()).await;
    record(&world, id, 701, 2, "Blocked", |_| ()).await;
    let admin_id = owner(&world, "Admin", GmLevel::Administrator, CharacterState::default()).await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    let (mut admin, _, _) = world.join("Admin", admin_id).await;
    equip(&mut bot, 1, (1, 0), 700).await;
    let pet = summon(&mut bot, 2, 1).await;
    let enemy = spawn(&world, 2, [5.0, 0.0, 4.0]).await;

    // assist: the owner's harmful cast and strike.
    set_stance(&mut bot, 3, pet.id, Stance::Assist, CompanionCode::Ok).await;
    bot.skill_cast(SkillCast {
        target: Some(enemy),
        ..skill(32, 10)
    })
    .unwrap();
    let mut announced = None;
    message(&mut bot, |message| match message {
        ServerMessage::CompanionTarget(target) if target.id == pet.id => {
            announced = Some(target.target);
            None
        }
        ServerMessage::SkillEffect(effect) if effect.skill == 10 => Some(effect),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(32) => {
            panic!("owner cast failed: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    run(
        &world,
        Command::Strike {
            attacker: owner_entity,
            target: enemy,
        },
    )
    .await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    // protect keeps the target; stop drops it; a strike at the owner is taken.
    set_stance(&mut bot, 4, pet.id, Stance::Protect, CompanionCode::Ok).await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    assert_eq!(
        order(&mut bot, 5, pet.id, CompanionCommandKind::Stop).await,
        CompanionCode::Ok
    );
    assert_eq!(target_of(&world, pet.id).await, None);
    npc_strike(&world, enemy, owner_entity).await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    set_stance(&mut bot, 6, pet.id, Stance::Loot, CompanionCode::NoSupply).await;
    set_stance(&mut bot, 7, pet.id, Stance::Guard, CompanionCode::Stance).await;
    assert_eq!(
        order(&mut bot, 8, enemy, CompanionCommandKind::Stop).await,
        CompanionCode::None
    );
    assert_eq!(
        attack(&mut bot, 9, pet.id, owner_entity).await,
        CompanionCode::NoTarget
    );
    assert_eq!(attack(&mut bot, 10, pet.id, enemy).await, CompanionCode::Ok);
    run(&world, Command::MoveNpc(pet.id, [110.0, 0.0, 4.0])).await;
    assert_eq!(
        order(&mut bot, 11, pet.id, CompanionCommandKind::Stop).await,
        CompanionCode::TooFar
    );
    run(&world, Command::MoveNpc(pet.id, [4.0, 0.0, 3.0])).await;
    gm_as(&mut admin, "familiarfeed 0 Keeper", true).await;
    assert_eq!(attack(&mut bot, 12, pet.id, enemy).await, CompanionCode::Hungry);
    gm_as(&mut admin, "familiarfeed 100 Keeper", true).await;
    let cancel = CompanionCommandKind::CancelStatus;
    let code = command(&mut bot, 13, pet.id, cancel, None, None, Some(1))
        .await
        .code;
    assert_eq!(code, CompanionCode::NotAllowed, "no status to cancel");
    bot.familiar_cast(skill(14, 9)).unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.caster == Some(pet.id) => Some(effect),
        _ => None,
    })
    .await;
    for (seq, expected) in [(15, CompanionCode::Ok), (16, CompanionCode::NotAllowed)] {
        let code = command(&mut bot, seq, pet.id, cancel, None, None, Some(1))
            .await
            .code;
        assert_eq!(code, expected);
    }

    // loot: with a supply in the places; it takes only what strikes it.
    move_between(&mut bot, 17, (1, 7), (5, 0), 545, ItemCode::Ok).await;
    set_stance(&mut bot, 18, pet.id, Stance::Loot, CompanionCode::Ok).await;
    assert_eq!(target_of(&world, pet.id).await, None);
    npc_strike(&world, enemy, owner_entity).await;
    assert_eq!(target_of(&world, pet.id).await, None);
    npc_strike(&world, enemy, pet.id).await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));

    // guard searches; watch takes only what strikes it; rest takes nothing.
    let guard = summon(&mut bot, 19, 3).await;
    ticks(&world, ticks_per_second).await;
    assert_eq!(target_of(&world, guard.id).await, Some(enemy));
    set_stance(&mut bot, 20, guard.id, Stance::Watch, CompanionCode::Ok).await;
    assert_eq!(target_of(&world, guard.id).await, None);
    // FMS-044, FMS-045: only `guard` and `hold` search; at `watch` an enemy in its search range stays free.
    ticks(&world, ticks_per_second).await;
    assert_eq!(target_of(&world, guard.id).await, None);
    npc_strike(&world, enemy, owner_entity).await;
    assert_eq!(target_of(&world, guard.id).await, None);
    npc_strike(&world, enemy, guard.id).await;
    assert_eq!(target_of(&world, guard.id).await, Some(enemy));
    set_stance(&mut bot, 21, guard.id, Stance::Rest, CompanionCode::Ok).await;
    npc_strike(&world, enemy, guard.id).await;
    assert_eq!(target_of(&world, guard.id).await, None);
    assert_eq!(
        attack(&mut bot, 22, guard.id, enemy).await,
        CompanionCode::NotAllowed
    );

    // hide: the hidden bit before the reply, and no attack.
    bot.companion_command(CompanionCommand {
        seq: 23,
        companion: guard.id,
        command: CompanionCommandKind::Stance,
        stance: Some(Stance::Hide),
        target: None,
        status: None,
    })
    .unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::EntityState(state)
            if state.id == guard.id && state.state & entity_state_bits::HIDDEN != 0 =>
        {
            Some(state)
        }
        ServerMessage::CompanionCommandResult(reply) if reply.seq == 23 => {
            panic!("hidden state missing: {reply:?}")
        }
        _ => None,
    })
    .await;
    let hide = message(&mut bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == 23 => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!((hide.code, hide.stance), (CompanionCode::Ok, Some(Stance::Hide)));
    assert_eq!(
        attack(&mut bot, 24, guard.id, enemy).await,
        CompanionCode::NotAllowed
    );
    assert_eq!(target_of(&world, guard.id).await, None);

    // hold: an enemy near the point, and back to the point when it is lost.
    let hold = npc_position(&world, guard.id).await;
    set_stance(&mut bot, 25, guard.id, Stance::Hold, CompanionCode::Ok).await;
    ticks(&world, ticks_per_second).await;
    assert_eq!(target_of(&world, guard.id).await, Some(enemy));
    run(
        &world,
        Command::MoveNpc(guard.id, [hold[0] + 3.0, hold[1], hold[2]]),
    )
    .await;
    run(&world, Command::Kill(enemy)).await;
    ticks(&world, ticks_per_second * 2).await;
    let returned = npc_position(&world, guard.id).await;
    assert!(
        (returned[0] - hold[0]).abs() < 0.2 && (returned[2] - hold[2]).abs() < 0.2,
        "guard should return to {hold:?}, reached {returned:?}"
    );
    // FMS-045: `hold` searches around its point, not around the owner: held 7 m from the owner
    // (4, 0, 4), it takes an enemy 7 m beyond the point, 14 m from the owner.
    set_stance(&mut bot, 40, guard.id, Stance::Watch, CompanionCode::Ok).await;
    run(&world, Command::MoveNpc(guard.id, [4.0, 0.0, 11.0])).await;
    set_stance(&mut bot, 41, guard.id, Stance::Hold, CompanionCode::Ok).await;
    let far = spawn(&world, 2, [4.0, 0.0, 18.0]).await;
    ticks(&world, ticks_per_second).await;
    assert_eq!(target_of(&world, guard.id).await, Some(far));
    run(&world, Command::Kill(far)).await;
    ticks(&world, ticks_per_second).await;

    // formation: at (−2, −2) from an owner facing +z, protecting it.
    world
        .server()
        .place_character_for_test(id, 1, [12.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    set_stance(&mut bot, 26, guard.id, Stance::Formation, CompanionCode::Ok).await;
    assert_eq!(target_of(&world, guard.id).await, None);
    ticks(&world, ticks_per_second * 2).await;
    let formed = npc_position(&world, guard.id).await;
    assert!(
        (formed[0] - 10.0).abs() < 0.2 && (formed[2] - 10.0).abs() < 0.2,
        "{formed:?}"
    );
    // FMS-031: the offset turns with the owner: facing +x, (right −2, forward −2) is (−2, +2).
    world
        .server()
        .place_character_for_test(id, 1, [12.0, 0.0, 12.0], std::f32::consts::FRAC_PI_2)
        .await
        .unwrap();
    ticks(&world, ticks_per_second * 2).await;
    let turned = npc_position(&world, guard.id).await;
    assert!(
        (turned[0] - 10.0).abs() < 0.2 && (turned[2] - 14.0).abs() < 0.2,
        "{turned:?}"
    );
    let enemy = spawn(&world, 2, [13.0, 0.0, 12.0]).await;
    npc_strike(&world, enemy, owner_entity).await;
    assert_eq!(target_of(&world, guard.id).await, Some(enemy));

    // The rule refuses with its detail; an owner's death answers `dead` except to `dismiss`.
    equip(&mut bot, 27, (1, 1), 701).await;
    let blocked = summon(&mut bot, 28, 1).await;
    let refusal = command(
        &mut bot,
        29,
        blocked.id,
        CompanionCommandKind::Attack,
        None,
        Some(enemy),
        None,
    )
    .await;
    let detail = refusal.detail.unwrap();
    assert_eq!(
        (refusal.code, detail.text.as_str(), detail.args),
        (
            CompanionCode::NotAllowed,
            "test.denied",
            vec!["attack".to_owned()]
        )
    );
    run(&world, Command::Kill(owner_entity)).await;
    assert_eq!(
        order(&mut bot, 30, guard.id, CompanionCommandKind::Stop).await,
        CompanionCode::Dead
    );
    assert_eq!(
        order(&mut bot, 31, guard.id, CompanionCommandKind::Dismiss).await,
        CompanionCode::Ok
    );
    assert!(announced.is_some(), "no CompanionTarget for the assist");
    world.end().await;
}

/// FMS-054: out of combat, a companion struck 10 s ago regains `regen` hp a second and mp at
/// the same share of mp_max, and nothing before those 10 s. FMS-045: at `rest` it regains
/// `regen` × `companions.rest_factor` (2) and takes no target although struck.
#[tokio::test]
async fn fms_045_054_regeneration_after_ten_quiet_seconds_and_doubled_at_rest() {
    let _timed = Timed::start("fms_045_054");
    const HZ: u16 = 10;
    const REGEN: u32 = 20;
    let kinds = KINDS
        .replace("mp=20\n", "mp=20\nregen=20\n")
        .replace("role='guard'", "role='guard'\nregen=20");
    let effects = EFFECTS.replace("duration=2", "duration=-1");
    let world = start_hz(
        &[
            ("tables/companion_kinds.toml", &kinds),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skill_effects.toml", &effects),
            // WLD-078 regenerates every live NPC, companions included; switch it off so only
            // FMS-054's own regeneration is measured.
            ("profile/rules/regen.luau", NO_REGEN),
            (
                "profile/rules/regen_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=60,mp=10,attacker_hp=0,attacker_mp=0,stun=0} end }",
            ),
        ],
        HZ,
    )
    .await;
    let id = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, id, 700, 1, "Penny", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 2, 1).await;
    let guard = summon(&mut bot, 3, 3).await;
    set_stance(&mut bot, 4, pet.id, Stance::Assist, CompanionCode::Ok).await;
    set_stance(&mut bot, 5, guard.id, Stance::Rest, CompanionCode::Ok).await;
    let enemy = spawn(&world, 2, [5.0, 0.0, 4.0]).await;
    let full = [vitals(&world, pet.id).await, vitals(&world, guard.id).await];
    for target in [pet.id, guard.id] {
        npc_strike(&world, enemy, target).await;
    }
    let struck = [vitals(&world, pet.id).await, vitals(&world, guard.id).await];
    for ((full_hp, full_mp), (hp, mp)) in full.into_iter().zip(struck) {
        assert_eq!((hp, mp), (full_hp - 60, full_mp - 10), "struck");
    }
    assert_eq!(
        target_of(&world, guard.id).await,
        None,
        "a resting guard takes no target"
    );
    assert_eq!(target_of(&world, pet.id).await, None);

    // Nothing in the 10 s after the strike ...
    let ticks_per_second = u64::from(HZ);
    ticks(&world, 10 * ticks_per_second - 1).await;
    assert_eq!(
        [vitals(&world, pet.id).await, vitals(&world, guard.id).await],
        struck,
        "regenerated within 10 s of a strike"
    );
    // ... then one second of regeneration: `regen` hp, mp at the same share, twice at rest.
    ticks(&world, ticks_per_second).await;
    let (hp, mp) = vitals(&world, pet.id).await;
    assert_eq!(hp, struck[0].0 + REGEN);
    let share = f64::from(REGEN) * f64::from(full[0].1) / f64::from(full[0].0);
    assert!(
        (f64::from(mp - struck[0].1) - share).abs() <= 1.0,
        "mp {} -> {mp}, expected about +{share}",
        struck[0].1
    );
    let (hp, _) = vitals(&world, guard.id).await;
    assert_eq!(hp, struck[1].0 + 2 * REGEN, "rest doubles regeneration");
    // A gain that changes the hp percent is shown to viewers (WLD-078's `EntityState`).
    let shown = (hp - 2 * REGEN) * 100 / full[1].0;
    message(&mut bot, |message| match message {
        ServerMessage::EntityState(state) if state.id == guard.id && u32::from(state.hp_pct) > shown => {
            Some(())
        }
        _ => None,
    })
    .await;
    // FMS-055: a dead companion regains nothing while its corpse lies (its last strike was 11 s ago).
    session_barrier(&mut bot, |_| false).await;
    run(&world, Command::Kill(pet.id)).await;
    ticks(&world, ticks_per_second).await;
    session_barrier(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) => vitals.id == pet.id && vitals.hp > 0,
        ServerMessage::EntityState(state) => state.id == pet.id && state.hp_pct > 0,
        _ => false,
    })
    .await;
    world.end().await;
}

/// FMS-049 with FMS-051: the target an `attack` order gives a companion is fought: the companion
/// strikes it as an NPC strikes, so the monster's hp falls below its maximum.
#[tokio::test]
async fn fms_049_051_a_companion_strikes_the_target_of_an_attack_order() {
    let _timed = Timed::start("fms_049_051");
    let hz = 20;
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/strike_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=4,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end }",
            ),
        ],
        hz,
    )
    .await;
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(700, 600)]),
    )
    .await;
    record(&world, keeper, 700, 1, "Striker", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    let pet = summon(&mut bot, 1, 1).await;
    let enemy = spawn(&world, 2, [5.0, 0.0, 4.0]).await;
    assert_eq!(vitals(&world, enemy).await.0, 100);
    assert_eq!(attack(&mut bot, 2, pet.id, enemy).await, CompanionCode::Ok);
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    ticks(&world, u64::from(hz) * 3).await;
    let (hp, _) = vitals(&world, enemy).await;
    assert!(hp < 100, "{hp}");
    world.end().await;
}

/// FMS-031: a fainting companion does not follow until it stands again, and one with a `stunned`
/// status does not follow while the status lasts; then each follows. FMS-032: the leash pulls back
/// only a companion farther than `companions.leash`; one exactly that far walks back, a step each
/// `npc.step_time`. A companion within `follow_distance` stays, and so does one at `watch`
/// (FMS-045). FMS-044: a guard with no search range takes nothing by search.
#[tokio::test]
async fn fms_031_032_a_fainting_or_stunned_companion_waits_and_the_leash_is_strictly_farther() {
    let _timed = Timed::start("fms_031_032_waits");
    let kinds = KINDS.replace("hp=100", "hp=100\nfollow_distance=2");
    let skills = format!(
        "{SKILLS}\n[[row]]\nid=9\nname='skill.self_daze'\ncaster='familiar'\npage=0\naim='self'\naffects='self'"
    );
    let effects = format!(
        "{}\n[[row]]\nskill=9\norder=0\nkind='status'\nstatus=1\nduration=2",
        EFFECTS.replace("duration=2", "duration=-1")
    );
    let hz = 20;
    let world = start_hz(
        &[
            ("tables/companion_kinds.toml", &kinds),
            ("profile/world/companions.toml", "[companions]\nleash=10"),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skills.toml", &skills),
            ("tables/skill_effects.toml", &effects),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='daze'\nstates=['stunned']",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    let keeper = owner(&world, "Keeper", GmLevel::Player, holding(vec![worn(700, 600)])).await;
    record(&world, keeper, 700, 1, "Quick", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    world
        .server()
        .place_character_for_test(keeper, 1, [12.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    let pet = summon(&mut bot, 2, 1).await;
    ticks(&world, hz).await;
    let distance = |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();

    // Fainting (1 s) 6 m from its owner: it stays where it fell, then stands and follows.
    let owner_at = [12.0, 0.0, 12.0];
    let fell = [18.0, 0.0, 12.0];
    run(&world, Command::MoveNpc(pet.id, fell)).await;
    run(&world, Command::FaintNpc(pet.id)).await;
    ticks(&world, hz / 2).await;
    let fainting = npc_position(&world, pet.id).await;
    assert!(distance(fainting, fell) < 0.01, "{fainting:?}");
    ticks(&world, hz * 4).await;
    let stood = npc_position(&world, pet.id).await;
    assert!(distance(stood, owner_at) < 2.5, "{stood:?}");

    // Stunned (2 s, cast on itself): the same.
    bot.familiar_cast(skill(3, 9)).unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.caster == Some(pet.id) => Some(effect),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(3) => panic!("{failure:?}"),
        _ => None,
    })
    .await;
    run(&world, Command::MoveNpc(pet.id, fell)).await;
    ticks(&world, hz).await;
    let stunned = npc_position(&world, pet.id).await;
    assert!(distance(stunned, fell) < 0.01, "{stunned:?}");
    ticks(&world, hz * 4).await;
    let followed = npc_position(&world, pet.id).await;
    assert!(distance(followed, owner_at) < 2.5, "{followed:?}");

    // Exactly the leash away: no pull back to the owner; it walks back in WLD-053 steps, the next
    // one `npc.step_time` (1.5 s, 30 ticks) after the first.
    run(&world, Command::MoveNpc(pet.id, [22.0, 0.0, 12.0])).await;
    ticks(&world, 2).await;
    let first = npc_position(&world, pet.id).await;
    assert!(
        first[0] < 21.0 && distance(first, [12.0, 0.0, 10.0]) > 1.0,
        "pulled back by the leash, or no step: {first:?}"
    );
    ticks(&world, 29).await;
    assert_eq!(npc_position(&world, pet.id).await, first);
    ticks(&world, 1).await;
    let second = npc_position(&world, pet.id).await;
    assert!(distance(second, first) > 1.0, "{second:?}");

    // FMS-031: within `follow_distance` of its owner it stays where it is.
    let near = [13.0, 0.0, 12.0];
    run(&world, Command::MoveNpc(pet.id, near)).await;
    ticks(&world, hz * 2).await;
    assert_eq!(npc_position(&world, pet.id).await, near);
    // Exactly `follow_distance` (2 m) away, beside the owner: it stays too.
    let beside = [14.0, 0.0, 12.0];
    run(&world, Command::MoveNpc(pet.id, beside)).await;
    ticks(&world, hz * 2).await;
    assert_eq!(npc_position(&world, pet.id).await, beside);

    // FMS-044: a guard whose search range is 0 searches nothing, not even an enemy standing exactly
    // at its owner's point.
    let guard = summon(&mut bot, 4, 3).await;
    set_stance(&mut bot, 5, guard.id, Stance::Guard, CompanionCode::Ok).await;
    spawn(&world, 2, owner_at).await;
    ticks(&world, hz).await;
    assert_eq!(target_of(&world, guard.id).await, None);

    // FMS-045: at `watch` it stays at its point and does not follow.
    set_stance(&mut bot, 6, guard.id, Stance::Watch, CompanionCode::Ok).await;
    let watching = [18.0, 0.0, 12.0];
    run(&world, Command::MoveNpc(guard.id, watching)).await;
    ticks(&world, hz * 2).await;
    assert_eq!(npc_position(&world, guard.id).await, watching);
    world.end().await;
}

/// FMS-041 to FMS-043 and FMS-071: what a companion takes from a strike follows its stance, its
/// side and its hunger: at `protect` it does not take what its owner strikes, only what strikes its
/// owner; at `assist` it does not take a friendly NPC its owner strikes; hungry, at `protect`, it
/// takes nothing. MSG-097: two changes of its vitals inside 250 ms send one `CompanionVitals`, the
/// second when the window ends. FMS-055: its corpse stays `companions.corpse_time` (3 s).
#[tokio::test]
async fn fms_041_042_055_071_reactions_by_stance_side_and_hunger_vitals_window_and_corpse() {
    let _timed = Timed::start("fms_041_042_071");
    let hz = 20;
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("profile/rules/regen.luau", NO_REGEN),
            (
                "profile/rules/reaction_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=1,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end }",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(700, 600)]),
    )
    .await;
    record(&world, id, 700, 1, "Penny", |_| ()).await;
    let (mut bot, keeper, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 2, 1).await;
    let enemy = spawn(&world, 2, [5.0, 0.0, 4.0]).await;
    let friend = spawn(&world, 1, [3.0, 0.0, 4.0]).await;

    set_stance(&mut bot, 3, pet.id, Stance::Protect, CompanionCode::Ok).await;
    run(
        &world,
        Command::Strike {
            attacker: keeper,
            target: enemy,
        },
    )
    .await;
    assert_eq!(
        target_of(&world, pet.id).await,
        None,
        "protect assisted its owner"
    );
    npc_strike(&world, enemy, keeper).await;
    assert_eq!(target_of(&world, pet.id).await, Some(enemy));
    assert_eq!(
        order(&mut bot, 4, pet.id, CompanionCommandKind::Stop).await,
        CompanionCode::Ok
    );

    set_stance(&mut bot, 5, pet.id, Stance::Assist, CompanionCode::Ok).await;
    run(
        &world,
        Command::Strike {
            attacker: keeper,
            target: friend,
        },
    )
    .await;
    assert_eq!(target_of(&world, pet.id).await, None, "assist took a friend");

    set_stance(&mut bot, 6, pet.id, Stance::Protect, CompanionCode::Ok).await;
    gm_as(&mut bot, "familiarfeed 0", true).await;
    npc_strike(&world, enemy, keeper).await;
    assert_eq!(
        target_of(&world, pet.id).await,
        None,
        "a hungry companion took a target"
    );
    gm_as(&mut bot, "familiarfeed 100", true).await;

    // MSG-097: struck on two ticks in a row, the second vitals wait for the window.
    ticks(&world, hz).await;
    session_barrier(&mut bot, |_| false).await;
    let vitals_of_pet = |message: &ServerMessage| matches!(message, ServerMessage::CompanionVitals(vitals) if vitals.id == pet.id);
    run(&world, Command::Kill(enemy)).await;
    let striker = spawn(&world, 2, [5.0, 0.0, 4.0]).await;
    npc_strike(&world, striker, pet.id).await;
    ticks(&world, 1).await;
    message(&mut bot, |message| vitals_of_pet(&message).then_some(())).await;
    npc_strike(&world, striker, pet.id).await;
    ticks(&world, 1).await;
    session_barrier(&mut bot, vitals_of_pet).await;
    ticks(&world, hz / 4).await;
    message(&mut bot, |message| vitals_of_pet(&message).then_some(())).await;

    // FMS-055: the corpse stays 3 s.
    run(&world, Command::Kill(pet.id)).await;
    ticks(&world, hz).await;
    assert!(matches!(
        run(&world, Command::InspectBrain(pet.id)).await,
        Reply::Brain { .. }
    ));
    session_barrier(
        &mut bot,
        |message| matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == pet.id),
    )
    .await;
    ticks(&world, hz * 2).await;
    message(&mut bot, |message| match message {
        ServerMessage::EntityDespawn(despawn) if despawn.id == pet.id => Some(()),
        _ => None,
    })
    .await;
    world.end().await;
}
