use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

use super::*;

#[path = "loot.rs"]
mod loot;

const LIMITS: &str = "[limits]\nrate_gm_burst=60\nrate_combat_burst=80\nrate_items_burst=80";
const NPCS: &str = "
[[row]]
id=1
kind='npc'
name='npc.sentry'
nation=1
[[row]]
id=2
kind='monster'
name='npc.enemy'
nation=2
[[row]]
id=3
kind='monster'
name='npc.veteran'
nation=2
";
const COMBAT: &str = "
[[row]]
id=1
hp_max=100
mp_max=20
attack=11
defence=1
aggression='peaceful'
service=1
[[row]]
id=2
hp_max=100
aggression='peaceful'
[[row]]
id=3
hp_max=100
aggression='peaceful'
";

#[tokio::test]
async fn t_tst_044_familiar_self_buff_and_periodic_status_without_npc_effect() {
    let skills = format!(
        "{SKILLS}
[[row]]
id=5
name='skill.familiar_buff'
caster='familiar'
aim='self'
affects='self'
[[row]]
id=6
name='skill.npc_buff'
aim='target'
affects='npcs'
range=10
"
    );
    let effects = format!(
        "{EFFECTS}
[[row]]
skill=5
order=0
kind='status'
status=1
duration=-1
mods=[{{value='attack', add=6, percent=100}}, {{value='hp_max', add=20, percent=100}}]
[[row]]
skill=5
order=1
kind='over_time'
status=2
duration=1
interval=1
total=8
[[row]]
skill=6
order=0
kind='status'
status=1
duration=-1
mods=[{{value='attack', add=6, percent=100}}, {{value='hp_max', add=20, percent=100}}]
"
    );
    let release = release_with(
        BTreeMap::from([
            ("tables/skills.toml", skills.as_str()),
            ("tables/skill_effects.toml", effects.as_str()),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='buff'\nvisible=true\nnpc_effect=false\n\
                 [[row]]\nid=2\nkey='healing'\nnpc_effect=false",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Keeper"]);
    let owner = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", owner).await;
    gm(&mut bot, "familiarmake hare Flint", true).await;
    equip(&mut bot, 1, 600).await;
    let familiar = summon(&mut bot, 2, 1).await;
    let Reply::NpcSpawn { id: npc, .. } = server.test_combat(1, 1, Command::SpawnedNpc(1)).await.unwrap()
    else {
        unreachable!()
    };

    bot.familiar_cast(skill(3, 5)).unwrap();
    let landing = receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.skill == 5 => Some(effect),
        _ => None,
    })
    .await;
    assert_eq!(landing.caster, Some(familiar.id));
    assert_eq!(landing.entries[0].target, familiar.id);
    assert_eq!(landing.entries[0].result, SkillHitResult::Hit);
    let statuses = receive(&mut bot, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == familiar.id => Some(statuses),
        _ => None,
    })
    .await;
    assert_eq!(statuses.statuses[0].status, 1);
    assert_eq!(statuses.statuses[0].skill, Some(5));

    let Reply::RuleEntity(view) = server
        .test_combat(1, 1, Command::RuleEntity(familiar.id))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(
        view.field("stats").unwrap().field("attack").unwrap().as_real(),
        Some(18.0)
    );
    assert_eq!(view.field("hp_max").unwrap().as_int(), Some(120));

    let periodic = receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.cast == landing.cast => Some(effect),
        _ => None,
    })
    .await;
    assert_eq!(periodic.entries[0].target, familiar.id);
    assert_eq!(periodic.entries[0].hp, 8);

    bot.skill_cast(SkillCast {
        target: Some(npc),
        ..skill(4, 6)
    })
    .unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == npc => Some(statuses),
        _ => None,
    })
    .await;
    let Reply::RuleEntity(view) = server.test_combat(1, 1, Command::RuleEntity(npc)).await.unwrap() else {
        unreachable!()
    };
    assert_eq!(
        view.field("stats").unwrap().field("attack").unwrap().as_real(),
        Some(11.0)
    );
    assert_eq!(view.field("hp_max").unwrap().as_int(), Some(100));

    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_04_running_follow_teleport_monster_search_retaliation_and_no_rewards() {
    let kinds = KINDS.replace("hp=100", "hp=100\nfollow_distance=2");
    let combat = COMBAT.replace(
        "id=2\nhp_max=100\naggression='peaceful'",
        "id=2\nhp_max=100\naggression='aggressive'\nsearch_range=5\nattack_range=2",
    );
    let zones = super::super::zone_rows().replacen("id = 1", "id = 1\nhostility = 1", 1);
    let release = release_with(
        BTreeMap::from([
            ("tables/companion_kinds.toml", kinds.as_str()),
            ("profile/world/companions.toml", "[companions]\nleash=10"),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", combat.as_str()),
            ("tables/hostility.toml", "[[row]]\nid=1\nplayers='all'"),
            (
                "profile/rules/follow_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function(attacker) return {hp=if attacker.name=='Hunter' then 200 else 8,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end, drop_money=function() return 77 end }",
            ),
        ]),
        Some(zones),
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    let database = config.storage.path.clone();
    config.manual_zone_ticks_for_test = true;
    let hz = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper", "Hunter"]);
    let owner = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let hunter = seed_player(&config, "Hunter", GmLevel::Player, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", owner).await;
    gm(&mut bot, "familiarmake hare Quick", true).await;
    equip(&mut bot, 1, 600).await;
    let heading = std::f32::consts::FRAC_PI_2;
    server
        .place_character_for_test(owner, 1, [12.0, 0.0, 12.0], heading)
        .await
        .unwrap();
    let pet = summon(&mut bot, 2, 1).await;
    let start = npc_position(&server, pet.id).await;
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
        // Synchronize the network command with the zone before advancing its clock.
        gm(&mut bot, "familiar", true).await;
        run(&server, Command::AdvanceTicks(hz / 5)).await;
    }
    let followed = npc_position(&server, pet.id).await;
    assert!(
        followed[0] > start[0] + 2.0,
        "familiar failed to keep pace from {start:?}: {followed:?}"
    );
    run(&server, Command::AdvanceTicks(hz * 2)).await;
    let settled = npc_position(&server, pet.id).await;
    assert!((settled[0] - (owner_at[0] - 2.0)).abs() < 1.0, "{settled:?}");

    server
        .place_character_for_test(owner, 1, [28.0, 0.0, 27.0], 0.0)
        .await
        .unwrap();
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (pet.id, CompanionGoneReason::Zone));
    let pet = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(pet.serial, gone.serial);
    let near_arrival = npc_position(&server, pet.id).await;
    assert!((near_arrival[0] - 28.0).abs() < 0.1 && (near_arrival[2] - 25.0).abs() < 0.1);
    let enemy = spawn(&server, 2, [28.0, 0.0, 24.0]).await;
    run(&server, Command::AdvanceTicks(hz)).await;
    assert_eq!(target_of(&server, enemy).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: pet.id,
            target: enemy,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, enemy).await, Some(pet.id));
    let (mut hunter_bot, hunter_entity, _) = login(&server, &tls, "Hunter", hunter).await;
    server
        .place_character_for_test(hunter, 1, [28.0, 0.0, 25.0], 0.0)
        .await
        .unwrap();
    assert!(
        server
            .set_character_gm_level_for_test(1, 1, owner, GmLevel::Player)
            .await
    );
    run(
        &server,
        Command::Strike {
            attacker: hunter_entity.entity,
            target: pet.id,
        },
    )
    .await;
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (pet.id, CompanionGoneReason::Died));
    hunter_bot.request_inventory().unwrap();
    let inventory = receive(&mut hunter_bot, |message| match message {
        ServerMessage::Inventory(inventory) => Some(inventory),
        ServerMessage::LootAvailable(loot) if loot.corpse == Some(pet.id) => {
            panic!("companion left loot: {loot:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(inventory.money, 0);
    server.shutdown().await.unwrap();
    use cs_storage::Storage;
    let db = cs_storage::SqliteStorage::open_default(&database).unwrap();
    assert_eq!(db.load_character(hunter).unwrap().unwrap().state.experience, 0);
}

async fn npc_position(server: &Server, id: EntityId) -> [f32; 3] {
    match run(server, Command::InspectBrain(id)).await {
        Reply::Brain { position, .. } => position,
        reply => panic!("unexpected NPC position: {reply:?}"),
    }
}

#[tokio::test]
async fn t_fms_05_stance_reactions_and_command_refusals() {
    let kinds = KINDS.replace("role='guard'", "role='guard'\nsearch_range=8");
    let skills = format!(
        "{SKILLS}\n[[row]]\nid=9\nname='skill.self_ward'\ncaster='familiar'\npage=0\naim='self'\naffects='self'\n[[row]]\nid=10\nname='skill.harm'\npage=0\naim='target'\naffects='enemies'\nrange=10\n[[row]]\nid=11\nname='skill.familiar_harm'\ncaster='familiar'\npage=0\naim='target'\naffects='enemies'\nrange=10"
    );
    let effects = format!(
        "{}\n[[row]]\nskill=9\norder=0\nkind='status'\nstatus=1\nduration=20\n[[row]]\nskill=10\norder=0\nkind='spell'\namount=-1\n[[row]]\nskill=11\norder=0\nkind='spell'\namount=-1",
        EFFECTS.replace("duration=2", "duration=-1")
    );
    let release = release_with(
        BTreeMap::from([
            ("tables/companion_kinds.toml", kinds.as_str()),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skills.toml", skills.as_str()),
            ("tables/skill_effects.toml", effects.as_str()),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='self_ward'\nvisible=true\ncancellable='always'",
            ),
            (
                "profile/rules/stance_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=1,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, companion_command_allowed=function(_, companion, command) if companion.name=='Blocked' and command=='attack' then return {code='not_allowed',detail={text='test.denied',args={'attack'}}} end return {code='ok'} end }",
            ),
        ]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let ticks = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper", "Admin"]);
    let id = seed_player(
        &config,
        "Keeper",
        GmLevel::Player,
        CharacterState {
            inventory: vec![bag_slot(7, 545, 604, 1)].into(),
            ..Default::default()
        },
    );
    let admin_id = seed_player(&config, "Admin", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", id).await;
    let (mut admin, _, _) = login(&server, &tls, "Admin", admin_id).await;
    gm(&mut admin, "familiarmake hare Penny Keeper", true).await;
    gm(&mut admin, "familiarmake hound Blocked Keeper", true).await;
    equip(&mut bot, 1, 600).await;
    let pet = summon(&mut bot, 2, 1).await;
    let enemy = spawn(&server, 2, [5.0, 0.0, 4.0]).await;
    let owner = entered.entity;
    set_stance(&mut bot, 3, pet.id, Stance::Assist, CompanionCode::Ok).await;
    bot.skill_cast(SkillCast {
        target: Some(enemy),
        ..skill(32, 10)
    })
    .unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.skill == 10 => Some(effect),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(32) => {
            panic!("owner cast failed: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(target_of(&server, pet.id).await, Some(enemy));
    run(
        &server,
        Command::Strike {
            attacker: owner,
            target: enemy,
        },
    )
    .await;
    assert_eq!(target_of(&server, pet.id).await, Some(enemy));
    set_stance(&mut bot, 4, pet.id, Stance::Protect, CompanionCode::Ok).await;
    assert_eq!(target_of(&server, pet.id).await, Some(enemy));
    assert_eq!(
        command(&mut bot, 5, pet.id, CompanionCommandKind::Stop, None, None, None)
            .await
            .code,
        CompanionCode::Ok
    );
    assert_eq!(target_of(&server, pet.id).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: owner,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, pet.id).await, Some(enemy));
    set_stance(&mut bot, 6, pet.id, Stance::Loot, CompanionCode::NoSupply).await;
    set_stance(&mut bot, 7, pet.id, Stance::Guard, CompanionCode::Stance).await;
    assert_eq!(
        command(&mut bot, 8, enemy, CompanionCommandKind::Stop, None, None, None)
            .await
            .code,
        CompanionCode::None
    );
    assert_eq!(
        command(
            &mut bot,
            9,
            pet.id,
            CompanionCommandKind::Attack,
            None,
            Some(owner),
            None
        )
        .await
        .code,
        CompanionCode::NoTarget
    );
    assert_eq!(
        command(
            &mut bot,
            10,
            pet.id,
            CompanionCommandKind::Attack,
            None,
            Some(enemy),
            None
        )
        .await
        .code,
        CompanionCode::Ok
    );
    run(&server, Command::MoveNpc(pet.id, [110.0, 0.0, 4.0])).await;
    assert_eq!(
        command(&mut bot, 11, pet.id, CompanionCommandKind::Stop, None, None, None)
            .await
            .code,
        CompanionCode::TooFar
    );
    run(&server, Command::MoveNpc(pet.id, [4.0, 0.0, 3.0])).await;
    gm(&mut admin, "familiarfeed 0 Keeper", true).await;
    assert_eq!(
        command(
            &mut bot,
            12,
            pet.id,
            CompanionCommandKind::Attack,
            None,
            Some(enemy),
            None
        )
        .await
        .code,
        CompanionCode::Hungry
    );
    gm(&mut admin, "familiarfeed 100 Keeper", true).await;
    assert_eq!(
        command(
            &mut bot,
            13,
            pet.id,
            CompanionCommandKind::CancelStatus,
            None,
            None,
            Some(1)
        )
        .await
        .code,
        CompanionCode::NotAllowed
    );
    bot.familiar_cast(skill(14, 9)).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.caster == Some(pet.id) => Some(effect),
        _ => None,
    })
    .await;
    // SKS-086: the familiar's own skill aimed at the enemy lands on the enemy.
    bot.familiar_cast(SkillCast {
        target: Some(enemy),
        ..skill(30, 11)
    })
    .unwrap();
    let harm = receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.skill == 11 => Some(effect),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(30) => {
            panic!("familiar cast failed: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(
        (
            harm.caster,
            harm.entries.iter().map(|hit| hit.target).collect::<Vec<_>>()
        ),
        (Some(pet.id), vec![enemy])
    );
    assert_eq!(
        command(
            &mut bot,
            15,
            pet.id,
            CompanionCommandKind::CancelStatus,
            None,
            None,
            Some(1)
        )
        .await
        .code,
        CompanionCode::Ok
    );
    assert_eq!(
        command(
            &mut bot,
            16,
            pet.id,
            CompanionCommandKind::CancelStatus,
            None,
            None,
            Some(1)
        )
        .await
        .code,
        CompanionCode::NotAllowed
    );
    bot.move_item(ItemMove {
        seq: 17,
        from: Pos { area: 1, index: 7 },
        to: Pos { area: 5, index: 0 },
        serial: 545,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 17).await.code, ItemCode::Ok);
    set_stance(&mut bot, 18, pet.id, Stance::Loot, CompanionCode::Ok).await;
    assert_eq!(target_of(&server, pet.id).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: owner,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, pet.id).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: pet.id,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, pet.id).await, Some(enemy));

    let guard = summon(&mut bot, 19, 3).await;
    run(&server, Command::AdvanceTicks(ticks)).await;
    assert_eq!(target_of(&server, guard.id).await, Some(enemy));
    set_stance(&mut bot, 20, guard.id, Stance::Watch, CompanionCode::Ok).await;
    assert_eq!(target_of(&server, guard.id).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: owner,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, guard.id).await, None);
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: guard.id,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, guard.id).await, Some(enemy));
    set_stance(&mut bot, 21, guard.id, Stance::Rest, CompanionCode::Ok).await;
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: guard.id,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, guard.id).await, None);
    assert_eq!(
        command(
            &mut bot,
            22,
            guard.id,
            CompanionCommandKind::Attack,
            None,
            Some(enemy),
            None
        )
        .await
        .code,
        CompanionCode::NotAllowed
    );
    bot.companion_command(CompanionCommand {
        seq: 23,
        companion: guard.id,
        command: CompanionCommandKind::Stance,
        stance: Some(Stance::Hide),
        target: None,
        status: None,
    })
    .unwrap();
    receive(&mut bot, |message| match message {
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
    let hide = receive(&mut bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == 23 => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!((hide.code, hide.stance), (CompanionCode::Ok, Some(Stance::Hide)));
    assert_eq!(
        command(
            &mut bot,
            24,
            guard.id,
            CompanionCommandKind::Attack,
            None,
            Some(enemy),
            None
        )
        .await
        .code,
        CompanionCode::NotAllowed
    );
    assert_eq!(target_of(&server, guard.id).await, None);
    let hold = npc_position(&server, guard.id).await;
    set_stance(&mut bot, 25, guard.id, Stance::Hold, CompanionCode::Ok).await;
    run(&server, Command::AdvanceTicks(ticks)).await;
    assert_eq!(target_of(&server, guard.id).await, Some(enemy));
    run(
        &server,
        Command::MoveNpc(guard.id, [hold[0] + 3.0, hold[1], hold[2]]),
    )
    .await;
    run(&server, Command::Kill(enemy)).await;
    run(&server, Command::AdvanceTicks(ticks * 2)).await;
    let returned = npc_position(&server, guard.id).await;
    assert!(
        (returned[0] - hold[0]).abs() < 0.2 && (returned[2] - hold[2]).abs() < 0.2,
        "guard should return to {hold:?}, reached {returned:?}"
    );
    server
        .place_character_for_test(id, 1, [12.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    set_stance(&mut bot, 26, guard.id, Stance::Formation, CompanionCode::Ok).await;
    assert_eq!(target_of(&server, guard.id).await, None);
    run(&server, Command::AdvanceTicks(ticks * 2)).await;
    let formed = npc_position(&server, guard.id).await;
    assert!((formed[0] - 10.0).abs() < 0.2 && (formed[2] - 10.0).abs() < 0.2);
    let enemy = spawn(&server, 2, [13.0, 0.0, 12.0]).await;
    run(
        &server,
        Command::NpcStrike {
            attacker: enemy,
            target: owner,
            skill: None,
        },
    )
    .await;
    assert_eq!(target_of(&server, guard.id).await, Some(enemy));

    equip(&mut bot, 27, 601).await;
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
    run(&server, Command::Kill(owner)).await;
    assert_eq!(
        command(
            &mut bot,
            30,
            guard.id,
            CompanionCommandKind::Stop,
            None,
            None,
            None
        )
        .await
        .code,
        CompanionCode::Dead
    );
    assert_eq!(
        command(
            &mut bot,
            31,
            guard.id,
            CompanionCommandKind::Dismiss,
            None,
            None,
            None
        )
        .await
        .code,
        CompanionCode::Ok
    );
    server.shutdown().await.unwrap();
}

#[allow(clippy::too_many_arguments, reason = "exercise the full wire request")]
async fn command(
    bot: &mut Bot,
    seq: u16,
    companion: EntityId,
    command: CompanionCommandKind,
    stance: Option<Stance>,
    target: Option<EntityId>,
    status: Option<u32>,
) -> CompanionCommandResult {
    bot.companion_command(CompanionCommand {
        seq,
        companion,
        command,
        stance,
        target,
        status,
    })
    .unwrap();
    receive(bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == seq => Some(reply),
        _ => None,
    })
    .await
}

async fn set_stance(bot: &mut Bot, seq: u16, companion: EntityId, stance: Stance, expected: CompanionCode) {
    let reply = command(
        bot,
        seq,
        companion,
        CompanionCommandKind::Stance,
        Some(stance),
        None,
        None,
    )
    .await;
    assert_eq!(reply.code, expected, "{reply:?}");
    if expected == CompanionCode::Ok {
        assert_eq!(reply.stance, Some(stance));
    }
}

async fn target_of(server: &Server, id: EntityId) -> Option<EntityId> {
    match run(server, Command::InspectBrain(id)).await {
        Reply::Brain { target, .. } => target,
        reply => panic!("unexpected brain snapshot: {reply:?}"),
    }
}

#[tokio::test]
async fn t_fms_06_cast_refusals_owner_buff_scaled_stats_and_death_loss() {
    let skills = format!(
        "{SKILLS}
[[row]]
id=5
name='skill.owner_ward'
caster='familiar'
page=0
aim='target'
affects='owner'
range=10
familiar_kinds=[1]
[[row]]
id=6
name='skill.other_kind'
caster='familiar'
page=0
aim='self'
affects='self'
familiar_kinds=[2]
[[row]]
id=7
name='skill.too_costly'
caster='familiar'
page=0
aim='self'
affects='self'
mp_cost=21
[[row]]
id=8
name='skill.short_cast'
caster='familiar'
page=0
aim='target'
affects='enemies'
range=1
[[row]]
id=11
name='skill.costly_health'
caster='familiar'
page=0
aim='self'
affects='self'
hp_cost=128
"
    );
    let effects = format!("{EFFECTS}\n[[row]]\nskill=5\norder=0\nkind='status'\nstatus=1\nduration=5");
    let release = release_with(
        BTreeMap::from([
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skills.toml", skills.as_str()),
            ("tables/skill_effects.toml", effects.as_str()),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='owner_ward'\nvisible=true\ncancellable='always'",
            ),
            (
                "profile/rules/companion_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end }",
            ),
        ]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let ticks = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper"]);
    let id = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", id).await;
    cast_failure(
        &mut bot,
        1,
        4,
        None,
        SkillCode::NotAllowed,
        Some("familiars.none"),
    )
    .await;
    gm(&mut bot, "familiarmake hare Flint", true).await;
    equip(&mut bot, 2, 600).await;
    let pet = summon(&mut bot, 3, 1).await;
    assert_stats(&pet, 1, 100, 12);
    cast_failure(
        &mut bot,
        4,
        1,
        None,
        SkillCode::NotAllowed,
        Some("familiars.not_familiar_skill"),
    )
    .await;
    cast_failure(&mut bot, 5, 4, None, SkillCode::NotKnown, None).await;
    cast_failure(&mut bot, 6, 6, None, SkillCode::NotKnown, None).await;
    cast_failure(&mut bot, 7, 7, None, SkillCode::NoMp, None).await;
    cast_failure(&mut bot, 8, 8, None, SkillCode::NoTarget, None).await;
    let target = spawn(&server, 2, [7.0, 0.0, 4.0]).await;
    cast_failure(&mut bot, 9, 8, Some(target), SkillCode::TooFar, None).await;
    bot.familiar_cast(skill(10, 5)).unwrap();
    let ward = receive(&mut bot, |message| match message {
        ServerMessage::StatusUpdate(update) if update.set.iter().any(|entry| entry.status == 1) => {
            Some(update)
        }
        ServerMessage::SkillFailed(failure) if failure.seq == Some(10) => {
            panic!("owner buff failed: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(ward.set[0].status, 1);
    run(&server, Command::FaintNpc(pet.id)).await;
    cast_failure(&mut bot, 11, 5, None, SkillCode::Stunned, None).await;
    gm(&mut bot, "familiarfeed 0", true).await;
    cast_failure(&mut bot, 12, 5, None, SkillCode::State, Some("familiars.hungry")).await;
    gm(&mut bot, "familiarfeed 100", true).await;
    run(&server, Command::AdvanceTicks(ticks * 10)).await;

    let enemy = spawn(&server, 2, [5.0, 0.0, 4.0]).await;
    run(
        &server,
        Command::Strike {
            attacker: pet.id,
            target: enemy,
        },
    )
    .await;
    match run(&server, Command::Inspect(enemy)).await {
        Reply::Npc { damage, .. } => assert_eq!(damage.get(&id), Some(&10)),
        reply => panic!("unexpected NPC snapshot: {reply:?}"),
    }
    run(&server, Command::Kill(enemy)).await;
    assert_eq!(progress(&mut bot, pet.id).await.change, 65);
    run(&server, Command::Kill(pet.id)).await;
    let loss = progress(&mut bot, pet.id).await;
    assert_eq!((loss.level, loss.change, loss.progress), (1, -5, 6000));
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (pet.id, CompanionGoneReason::Died));
    bot.skill_cast(skill(13, 1)).unwrap();
    failure(&mut bot, 13, SkillCode::NotAllowed, Some("familiars.resting")).await;
    run(&server, Command::AdvanceTicks(ticks * 30)).await;
    gm(&mut bot, "familiarlevel 10", true).await;
    assert_stats(&summon(&mut bot, 14, 1).await, 10, 106, 18);
    gm(&mut bot, "companiondismiss", true).await;
    gm(&mut bot, "familiarlevel 40", true).await;
    assert_stats(&summon(&mut bot, 15, 1).await, 40, 127, 39);
    cast_failure(&mut bot, 16, 11, None, SkillCode::NoHp, None).await;
    cast_failure(&mut bot, 17, 4, None, SkillCode::NoItem, None).await;
    server.shutdown().await.unwrap();
    assert_ne!(entered.entity, pet.id);
}

#[tokio::test]
async fn t_fms_07_kill_share_carry_cap_hunger_distance_decay_and_feed_refusals() {
    let release = release_with(
        BTreeMap::from([
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/companion_progress.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(victim, _, entries) return {{player=entries[1].id, amount=if victim.template.id==3 then 2000000 else 650}} end }",
            ),
        ]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let ticks = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper"]);
    let id = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(7, 992, 603, 2), bag_slot(8, 993, 604, 1)].into(),
            ..Default::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", id).await;
    feed_denied(&mut bot, 1, 7, 992, "familiars.none", 0).await;
    gm(&mut bot, "familiarmake hare Penny", true).await;
    let serial = equip(&mut bot, 2, 600).await;
    let pet = summon(&mut bot, 3, 1).await;
    feed_denied(&mut bot, 4, 8, 993, "familiars.not_food", 10000).await;
    feed_denied(&mut bot, 5, 7, 992, "familiars.full", 10000).await;
    run(&server, Command::AdvanceTicks(ticks * 60 - 1)).await;
    assert!(gm(&mut bot, "familiar", true).await.text.contains("100.00%"));
    run(&server, Command::AdvanceTicks(1)).await;
    assert!(gm(&mut bot, "familiar", true).await.text.contains("99.50%"));
    let kill = |template| kill_with_credit(&server, entered.entity, template);
    kill(2).await;
    let first = progress(&mut bot, pet.id).await;
    assert_eq!(
        (first.level, first.progress, first.change, first.levelled),
        (1, 6500, 65, false)
    );
    kill(2).await;
    let next = progress(&mut bot, pet.id).await;
    assert_eq!(
        (next.level, next.progress, next.change, next.levelled),
        (2, 750, 65, true)
    );
    gm(&mut bot, "familiarfeed 0", true).await;
    kill(2).await;
    assert!(
        gm(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 30")
    );
    gm(&mut bot, "familiarfeed 50", true).await;
    run(&server, Command::MoveNpc(pet.id, [75.0, 0.0, 4.0])).await;
    kill(2).await;
    assert!(
        gm(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 30")
    );
    run(&server, Command::MoveNpc(pet.id, [4.0, 0.0, 2.0])).await;
    gm(&mut bot, "familiarlevel 40", true).await;
    kill(3).await;
    let capped = progress(&mut bot, pet.id).await;
    assert_eq!(
        (capped.level, capped.change, capped.levelled),
        (40, 159999, false)
    );
    kill(2).await;
    assert!(
        gm(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 159999")
    );
    assert_eq!(find_item(&mut bot, 603).await.inst.count, 2);
    gm(&mut bot, "familiarfeed 99.9", true).await;
    bot.familiar_feed(FamiliarFeed {
        seq: 6,
        at: Pos { area: 1, index: 7 },
        serial: 992,
    })
    .unwrap();
    // The feed's use arrives at once. Its vitals fall inside the GM feed's 250 ms window (MSG-097), so the
    // zone sends them, and then the reply (MSG-093), when the window ends.
    receive(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Use => Some(()),
        ServerMessage::FamiliarFeedResult(result) if result.seq == 6 => {
            panic!("feed result preceded its use: {result:?}")
        }
        _ => None,
    })
    .await;
    run(&server, Command::AdvanceTicks(ticks.div_ceil(4))).await;
    receive(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.satiety == Some(10000) => Some(vitals),
        ServerMessage::FamiliarFeedResult(result) if result.seq == 6 => {
            panic!("feed result preceded vitals: {result:?}")
        }
        _ => None,
    })
    .await;
    let fed = feed_result(&mut bot, 6).await;
    assert_eq!((fed.code, fed.gain, fed.satiety), (ItemCode::Ok, 10, 10000));
    assert_eq!(find_item(&mut bot, 603).await.inst.count, 1);
    bot.skill_cast(skill(7, 2)).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    let record = server
        .storage()
        .load_familiars(id)
        .unwrap()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.serial == serial)
        .unwrap();
    assert_eq!(
        (record.level, record.experience, record.satiety),
        (40, 159999, 10000)
    );
    server.shutdown().await.unwrap();
}

async fn run(server: &Server, command: Command) -> Reply {
    let label = format!("{command:?}");
    server
        .test_combat(1, 1, command)
        .await
        .unwrap_or_else(|| panic!("zone refused {label}"))
}

async fn spawn(server: &Server, template: u32, at: [f32; 3]) -> EntityId {
    match run(server, Command::SpawnCopy { template, at }).await {
        Reply::Spawned(id) => id,
        reply => panic!("spawn returned {reply:?}"),
    }
}

async fn kill_with_credit(server: &Server, owner: EntityId, template: u32) {
    let enemy = spawn(server, template, [5.0, 0.0, 4.0]).await;
    run(
        server,
        Command::Strike {
            attacker: owner,
            target: enemy,
        },
    )
    .await;
    run(server, Command::Kill(enemy)).await;
}

async fn progress(bot: &mut Bot, id: EntityId) -> FamiliarProgress {
    receive(bot, |message| match message {
        ServerMessage::FamiliarProgress(progress) if progress.id == id => Some(progress),
        ServerMessage::CompanionGone(gone) if gone.id == id && gone.reason == CompanionGoneReason::Died => {
            panic!("death dismissal before progress: {gone:?}")
        }
        _ => None,
    })
    .await
}

fn assert_stats(pet: &CompanionInfo, level: u16, hp: u32, attack: u32) {
    assert_eq!(
        (
            pet.level,
            pet.hp_max,
            pet.mp_max,
            pet.attack,
            pet.defence,
            pet.resists.as_slice()
        ),
        (level, hp, 20, attack, 7, &[2, 4][..])
    );
}

async fn cast_failure(
    bot: &mut Bot,
    seq: u16,
    spell: u32,
    target: Option<EntityId>,
    code: SkillCode,
    detail: Option<&str>,
) {
    bot.familiar_cast(SkillCast {
        target,
        ..skill(seq, spell)
    })
    .unwrap();
    failure(bot, seq, code, detail).await;
}

async fn feed_result(bot: &mut Bot, seq: u16) -> FamiliarFeedResult {
    receive(bot, |message| match message {
        ServerMessage::FamiliarFeedResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

async fn feed_denied(bot: &mut Bot, seq: u16, index: u16, serial: u64, detail: &str, satiety: u16) {
    bot.familiar_feed(FamiliarFeed {
        seq,
        at: Pos { area: 1, index },
        serial,
    })
    .unwrap();
    let result = feed_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str()),
            result.gain,
            result.satiety
        ),
        (ItemCode::NotAllowed, Some(detail), 0, satiety)
    );
}

async fn vitals(server: &Server, id: EntityId) -> (u32, u32) {
    match run(server, Command::Inspect(id)).await {
        Reply::Npc { hp, mp, .. } => (hp, mp),
        reply => panic!("unexpected companion snapshot: {reply:?}"),
    }
}

/// FMS-054: out of combat, a companion struck 10 s ago regains `regen` hp a second and mp at
/// the same share of mp_max, and nothing before those 10 s. FMS-045: at `rest` it regains
/// `regen` × `companions.rest_factor` (2) and takes no target although struck.
#[tokio::test]
async fn fms_045_054_regeneration_after_ten_quiet_seconds_and_doubled_at_rest() {
    const HZ: u16 = 10;
    const REGEN: u32 = 20;
    let kinds = KINDS
        .replace("mp=20\n", "mp=20\nregen=20\n")
        .replace("role='guard'", "role='guard'\nregen=20");
    let effects = EFFECTS.replace("duration=2", "duration=-1");
    let release = release_with(
        BTreeMap::from([
            ("tables/companion_kinds.toml", kinds.as_str()),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skill_effects.toml", effects.as_str()),
            // WLD-078 regenerates every live NPC, companions included; switch it off so only
            // FMS-054's own regeneration is measured.
            ("profile/rules/regen.luau", crate::NO_REGEN),
            (
                "profile/rules/regen_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=60,mp=10,attacker_hp=0,attacker_mp=0,stun=0} end }",
            ),
        ]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].tick_rate_hz = HZ;
    seed(&config, &["Keeper", "Admin"]);
    let id = seed_player(&config, "Keeper", GmLevel::Player, Default::default());
    let admin_id = seed_player(&config, "Admin", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", id).await;
    let (mut admin, _, _) = login(&server, &tls, "Admin", admin_id).await;
    gm(&mut admin, "familiarmake hare Penny Keeper", true).await;
    equip(&mut bot, 1, 600).await;
    let pet = summon(&mut bot, 2, 1).await;
    let guard = summon(&mut bot, 3, 3).await;
    set_stance(&mut bot, 4, pet.id, Stance::Assist, CompanionCode::Ok).await;
    set_stance(&mut bot, 5, guard.id, Stance::Rest, CompanionCode::Ok).await;
    let enemy = spawn(&server, 2, [5.0, 0.0, 4.0]).await;
    let full = [vitals(&server, pet.id).await, vitals(&server, guard.id).await];

    for target in [pet.id, guard.id] {
        run(
            &server,
            Command::NpcStrike {
                attacker: enemy,
                target,
                skill: None,
            },
        )
        .await;
    }
    let struck = [vitals(&server, pet.id).await, vitals(&server, guard.id).await];
    for ((full_hp, full_mp), (hp, mp)) in full.into_iter().zip(struck) {
        assert_eq!((hp, mp), (full_hp - 60, full_mp - 10), "struck");
    }
    assert_eq!(
        target_of(&server, guard.id).await,
        None,
        "a resting guard takes no target"
    );
    assert_eq!(target_of(&server, pet.id).await, None);

    // Nothing in the 10 s after the strike ...
    let ticks = u64::from(HZ);
    run(&server, Command::AdvanceTicks(10 * ticks - 1)).await;
    assert_eq!(
        [vitals(&server, pet.id).await, vitals(&server, guard.id).await],
        struck,
        "regenerated within 10 s of a strike"
    );
    // ... then one second of regeneration: `regen` hp, mp at the same share, twice at rest.
    run(&server, Command::AdvanceTicks(ticks)).await;
    let (hp, mp) = vitals(&server, pet.id).await;
    assert_eq!(hp, struck[0].0 + REGEN);
    let share = f64::from(REGEN) * f64::from(full[0].1) / f64::from(full[0].0);
    assert!(
        (f64::from(mp - struck[0].1) - share).abs() <= 1.0,
        "mp {} -> {mp}, expected about +{share}",
        struck[0].1
    );
    let (hp, _) = vitals(&server, guard.id).await;
    assert_eq!(hp, struck[1].0 + 2 * REGEN, "rest doubles regeneration");
}
