use cs_bot::proto::{
    AttackOutcome, AttackResult, ExperienceBonus, ItemCode, LevelExperience, SpendStatPoint,
};

use super::*;

const LEVELS: &str = "
[[row]]
level = 1
experience = 10
[[row]]
level = 2
experience = 20
[[row]]
level = 3
experience = 30
[[row]]
level = 4
experience = 50
";
const CAP_ROW: &str = "[[row]]\nlevel = 5\nexperience = 100\n";
const POINTS: &str = "
[[row]]
id = 30
key = 'free_stat_points'
[[row]]
id = 31
key = 'free_skill_points'
";
const ENEMY_AND_OTHER: &str = "
[[spawn]]
template = 2
position = [6.0, 0.0, 5.0]
heading = 0.0
";
const TWO_TEMPLATES: &str = "
[[row]]
id = 1
nation = 2
[[row]]
id = 2
";

#[allow(
    clippy::panic,
    reason = "report a packet arriving out of order in acceptance tests"
)]
async fn level_before_stats(bot: &mut Bot) -> LevelChange {
    receive(bot, |message| match message {
        ServerMessage::LevelChange(change) => Some(change),
        ServerMessage::SelfStats(stats) => panic!("SelfStats before LevelChange: {stats:?}"),
        _ => None,
    })
    .await
}

fn assert_level(change: LevelChange, id: EntityId, level: u16, experience: u64, experience_next: u64) {
    assert_eq!((change.id, change.level), (id, level));
    assert_eq!(
        change.own,
        Some(LevelExperience {
            experience,
            experience_next
        })
    );
}

fn point_stats(stats: &SelfStats) -> Vec<(u16, i32)> {
    stats.stats.iter().map(|stat| (stat.id, stat.value)).collect()
}

const AWARD_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        local hp = if attacker.name == "First" then 20 elseif attacker.name == "Departed" then 10 else 50
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    experience = function(victim, total, entries, parties)
        print("progression experience snapshot", total, #entries, #parties)
        assert(victim.kind == "monster" and victim.template.id == 1)
        assert(victim.zone == 1 and victim.hp == 0 and victim.state == "dead")
        assert(total == 60 and #entries == 3 and #parties == 0 and victim.position[2] == 3)
        -- The departed character struck first, before either of the remaining players.
        local departed, first, second = entries[1], entries[2], entries[3]
        assert(first.id == "1" and first.player.name == "First" and first.player.kind == "player")
        assert(first.player.hp == 100 and first.player.level == 3 and first.player.zone == 1)
        assert(first.player.position[1] == 6 and first.player.position[3] == 4 and first.player.position[2] < 1)
        local distance = math.sqrt(1 + (3 - first.player.position[2]) ^ 2)
        assert(first.damage == 20 and math.abs(first.distance - distance) < 0.001)
        assert(second.id == "2" and second.player.name == "Second" and second.damage == 30)
        assert(math.abs(second.distance - distance) < 0.001)
        assert(departed.id == "3" and departed.player == nil and departed.distance == nil and departed.damage == 10)
        assert(first.party == nil and second.party == nil and departed.party == nil)
        return {
            {player = first.id, amount = 500, bonus = 10},
            {player = second.id, amount = 1, bonus = 1},
            {player = departed.id, amount = 999},
            {player = "4", amount = 999, bonus = 10},
        }
    end,
    experience_gain = function(character, amount)
        print("experience gain snapshot", character.name, amount)
        assert(character.level == 3)
        return if character.name == "Second" then amount + 2 else amount
    end,
    derive_stats = function(character)
        return {
            hp_max = if character.level == 5 then 10 else 100 + character.level * 10,
            mp_max = if character.level == 5 then 12 else 60,
            attack_interval = 0.1, attack_reach = 2, values = { attack = character.level * 4 },
        }
    end,
    carry_capacity = function(character)
        return 1000 + character.level
    end,
    level_rewards = function(character, new_level)
        print("progression rewards snapshot", new_level)
        assert(character.name == "First" and character.level == new_level and character.zone == 1)
        assert(character.race == 1 and character.class == 1 and character.stats.attack == new_level * 4)
        assert(#character.equipment == 0 and #character.statuses == 0)
        assert(character.skill_pages["1"] == nil and character.quest_events["1"] == nil)
        if new_level == 4 then
            assert(character.hp == 100 and character.base_stats.free_stat_points == 0)
            assert(character.base_stats.free_skill_points == 0)
            return {stat_points = 7, skill_points = 3}
        end
        assert(new_level == 5 and character.hp == 20 and character.base_stats.free_stat_points == 7)
        assert(character.base_stats.free_skill_points == 3)
        return {stat_points = 9, skill_points = 4}
    end,
}
"#;

#[tokio::test]
async fn t_wld_14_t_wld_16_cumulative_shares_rewards_and_rule_inputs() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_wld_14_t_wld_16_cumulative_shares_rewards_and_rule_inputs"
    )) {
        return;
    }
    let log = SeedLog::default();
    let writer = log.clone();
    let _subscriber = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let levels = format!("{LEVELS}{CAP_ROW}");
    let spawns = format!("{START}{ONE_NPC}{ENEMY_AND_OTHER}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/level.toml", "max = 5\nrefill = false\n"),
            ("profile/stats.toml", "hp_floor = 20\n"),
            ("profile/rules/progression.luau", AWARD_RULES),
            ("tables/stats.toml", POINTS),
            ("tables/levels.toml", levels.as_str()),
            ("tables/npc_templates.toml", TWO_TEMPLATES),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\nhp_max = 60\naggression = 'peaceful'\n[[row]]\nid = 2\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(
        &release,
        &[("First", 1), ("Second", 1), ("Departed", 1), ("Watcher", 1)],
    )
    .await;
    assert_eq!(chars, [CharId(1), CharId(2), CharId(3), CharId(4)]);
    let (mut first, a, nearby) = fixture.login("First", chars[0]).await;
    let (mut second, b, _) = fixture.login("Second", chars[1]).await;
    let (mut departed, gone, _) = fixture.login("Departed", chars[2]).await;
    let (mut watcher, _, _) = fixture.login("Watcher", chars[3]).await;
    let npc = nearby.iter().find(|npc| npc.template == 1).unwrap().id;
    let untouched = nearby.iter().find(|npc| npc.template == 2).unwrap().id;
    fixture.apply(1, Command::Kill(untouched)).await;
    assert_eq!(death(&mut watcher, untouched).await.killer, None);
    without(&mut watcher, progression_message).await;

    fixture
        .apply(
            1,
            Command::Strike {
                attacker: gone.entity,
                target: npc,
            },
        )
        .await;
    command_barrier(&mut departed, npc).await;
    assert!(matches!(
        departed.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    receive(&mut watcher, |message| match message {
        ServerMessage::EntityDespawn(left) if left.id == gone.entity => Some(()),
        _ => None,
    })
    .await;
    fixture
        .apply(
            1,
            Command::Strike {
                attacker: a.entity,
                target: npc,
            },
        )
        .await;
    fixture.apply(1, Command::MoveNpc(npc, [5.0, 3.0, 4.0])).await;
    fixture
        .apply(
            1,
            Command::Strike {
                attacker: b.entity,
                target: npc,
            },
        )
        .await;

    {
        let bytes = log.0.lock().unwrap();
        let messages = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(messages.matches("progression experience snapshot").count(), 1);
        assert_eq!(messages.matches("experience gain snapshot").count(), 2);
        assert_eq!(
            messages.matches("progression rewards snapshot").count(),
            2,
            "{messages}"
        );
        assert!(messages.lines().any(|line| {
            line.contains("WARN")
                && line.contains("experience rule awarded a character outside the damage list")
        }));
    }
    for bot in [&mut first, &mut watcher] {
        let bonus = receive(bot, |message| match message {
            ServerMessage::ExperienceBonus(bonus) => Some(bonus),
            ServerMessage::SelfStats(_) | ServerMessage::LevelChange(_) => panic!("bonus arrived late"),
            _ => None,
        })
        .await;
        assert_eq!(
            bonus,
            ExperienceBonus {
                id: a.entity,
                times: 10
            }
        );
    }
    assert_level(level_before_stats(&mut first).await, a.entity, 5, 99, 100);
    let observed = level_before_stats(&mut watcher).await;
    assert_eq!((observed.id, observed.level, observed.own), (a.entity, 5, None));
    let capacity = receive(&mut first, |message| match message {
        ServerMessage::InventoryUpdate(update) => update.weight.map(|weight| weight.capacity),
        ServerMessage::SkillPoints(_) | ServerMessage::SelfStats(_) => {
            panic!("level reward or stats arrived before the capacity update")
        }
        _ => None,
    })
    .await;
    assert_eq!(capacity, 1005);
    let points = receive(&mut first, |message| match message {
        ServerMessage::SkillPoints(points) => Some(points),
        ServerMessage::SelfStats(_) => panic!("SelfStats before the skill-point reward"),
        _ => None,
    })
    .await;
    assert_eq!(points.reason, cs_bot::proto::SkillPointsReason::Level);
    assert_eq!(points.free, 7);
    assert!(points.pages.is_empty());
    let stats = self_stats(&mut first).await;
    assert_eq!(
        (stats.hp, stats.hp_max, stats.mp, stats.mp_max, stats.experience),
        (20, 10, 12, 12, 99)
    );
    assert_eq!(point_stats(&stats), [(30, 16), (31, 7)]);
    let stats = receive(&mut second, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats),
        ServerMessage::ExperienceBonus(bonus) => {
            assert_eq!(
                bonus,
                ExperienceBonus {
                    id: a.entity,
                    times: 10
                }
            );
            None
        }
        _ => None,
    })
    .await;
    assert_eq!(stats.experience, 28);
    for bot in [&mut first, &mut second, &mut watcher] {
        without(bot, progression_message).await;
    }
    fixture.server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let saved: Vec<_> = chars
        .iter()
        .map(|&id| db.load_character(id).unwrap().unwrap().state)
        .collect();
    assert_eq!(
        saved
            .iter()
            .map(|state| (state.level, state.experience))
            .collect::<Vec<_>>(),
        [(5, 99), (3, 28), (3, 25), (3, 25)]
    );
    assert_eq!(
        saved[0]
            .stats
            .iter()
            .map(|stat| (stat.id, stat.value))
            .collect::<Vec<_>>(),
        [(30, 16), (31, 7)]
    );
}

fn progression_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SelfStats(_) | ServerMessage::LevelChange(_) | ServerMessage::ExperienceBonus(_)
    )
}

const FALLBACK_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        return {hp = if attacker.kind == "player" then 9 else 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    experience = function(_, _, entries)
        return {{player = entries[1].id, amount = 1, bonus = 10001}}
    end,
    level_rewards = function() return {stat_points = 1, skill_points = 65536} end,
    death_penalty = function() return 37 end,
}
"#;

#[tokio::test]
async fn t_wld_14_t_wld_16_per_level_refill_loss_and_fallbacks() {
    let spawns = format!("{START}{ONE_NPC}{ENEMY_AND_OTHER}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/level.toml",
                "experience_mode = 'per_level'\ncan_lose = true\nlose_min = 3\n",
            ),
            ("profile/rules/progression.luau", FALLBACK_RULES),
            ("tables/stats.toml", POINTS),
            ("tables/levels.toml", LEVELS),
            ("tables/npc_templates.toml", TWO_TEMPLATES),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\nhp_max = 10\nexperience = 101\naggression = 'peaceful'\n[[row]]\nid = 2\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(&release, &[("Fighter", 1)]).await;
    let (mut bot, entry, nearby) = fixture.login("Fighter", chars[0]).await;
    let npc = nearby.iter().find(|npc| npc.template == 1).unwrap().id;
    let finisher = nearby.iter().find(|npc| npc.template == 2).unwrap().id;
    fixture
        .apply(
            1,
            Command::Strike {
                attacker: entry.entity,
                target: npc,
            },
        )
        .await;
    fixture
        .apply(
            1,
            Command::NpcStrike {
                attacker: finisher,
                target: npc,
                skill: None,
            },
        )
        .await;
    assert_eq!(death(&mut bot, npc).await.killer, Some(finisher));
    // ceil(101 * 9 / 10) = 91. The NPC's hit is in total damage only.
    assert_level(level_before_stats(&mut bot).await, entry.entity, 5, 36, 0);
    let stats = self_stats(&mut bot).await;
    assert_eq!(
        (stats.hp, stats.hp_max, stats.mp, stats.mp_max, stats.experience),
        (140, 140, 70, 70, 36)
    );
    // The out-of-range reward falls back to none: only the always-carried skill pool, empty (specs/32 "Stats").
    assert_eq!(point_stats(&stats), [(31, 0)]);
    without(&mut bot, progression_message).await;

    fixture.apply(1, Command::Kill(entry.entity)).await;
    death(&mut bot, entry.entity).await;
    assert_level(level_before_stats(&mut bot).await, entry.entity, 4, 49, 50);
    let stats = self_stats(&mut bot).await;
    assert_eq!(
        (stats.hp, stats.hp_max, stats.mp, stats.mp_max, stats.experience),
        (0, 130, 65, 65, 49)
    );
    assert_eq!(point_stats(&stats), [(31, 0)]);
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_14_party_experience_shares() {
    use super::party::{Player, form, join};
    let spawns = format!("{START}{ONE_NPC}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/world/quests_party.toml",
                "[party]\ninvite_interval=0.0\nshare_range=6.0",
            ),
            ("profile/level.toml", "max=20"),
            (
                "profile/rules/party_experience.luau",
                r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        local hp = if attacker.name == "Chief" then 20 elseif attacker.name == "Far" then 30 else 10
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    drop_money = function(_, owner)
        assert(owner.kind == "party" and owner.representative == "1")
        return 11
    end,
}
"#,
            ),
            ("tables/npc_templates.toml", "[[row]]\nid=1\nnation=2"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\nhp_max=60\nexperience=101\naggression='peaceful'",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player {
            level: 2,
            ..Player::at("Near", 1)
        },
        Player {
            level: 4,
            position: [15.0, 0.0, 4.0],
            ..Player::at("Far", 1)
        },
        Player::at("Solo", 1),
        Player::at("Outsider", 1),
    ];
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut chief, a, nearby) = f.login("Chief", ids[0]).await;
    let (mut near, b, _) = f.login("Near", ids[1]).await;
    let (mut far, c, _) = f.login("Far", ids[2]).await;
    let (mut solo, d, _) = f.login("Solo", ids[3]).await;
    let (mut outsider, _, _) = f.login("Outsider", ids[4]).await;
    let party = form(&mut chief, &mut near, [ids[0], ids[1]], "Near").await;
    join(&mut chief, &mut far, ids[0], &ids[..3], "Far").await;
    let victim = nearby.iter().find(|npc| npc.template == 1).unwrap().id;
    f.apply(
        1,
        Command::WatchRuleInputs(vec!["experience".into(), "loot_owner".into()]),
    )
    .await;
    f.apply(1, Command::Kill(b.entity)).await;
    death(&mut near, b.entity).await;
    self_stats(&mut near).await;

    // Chief and Far supply 50/60 damage. Far is out of range and Near is dead.
    for attacker in [a.entity, c.entity, d.entity] {
        f.apply(
            1,
            Command::Strike {
                attacker,
                target: victim,
            },
        )
        .await;
    }
    death(&mut chief, victim).await;
    assert_eq!(self_stats(&mut chief).await.experience, 85);
    assert_eq!(self_stats(&mut solo).await.experience, 17);
    let loot = receive(&mut chief, |message| match message {
        ServerMessage::LootAvailable(loot) => Some(loot),
        _ => None,
    })
    .await;
    assert_eq!(loot.corpse, Some(victim));
    let peer_loot = receive(&mut far, |message| match message {
        ServerMessage::LootAvailable(loot) => Some(loot.bundle),
        _ => None,
    })
    .await;
    assert_eq!(peer_loot, loot.bundle);
    without(&mut outsider, |msg| {
        progression_message(msg) || matches!(msg, ServerMessage::LootAvailable(_))
    })
    .await;

    let Some(Reply::RuleInputs(inputs)) = f.command(1, Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let shot = &inputs["experience"][0];
    assert_eq!(shot[1].as_int(), Some(60));
    let cs_script::Value::List(entries) = &shot[2] else {
        unreachable!()
    };
    for entry in &entries[..2] {
        assert_eq!(
            entry.field("party").unwrap().as_int(),
            Some(i64::from(party.party))
        );
    }
    assert_eq!(entries[2].field("party"), Some(cs_script::Value::Nil));
    let cs_script::Value::List(parties) = &shot[3] else {
        unreachable!()
    };
    assert_eq!(parties.len(), 1);
    assert_eq!(parties[0].field("leader").unwrap().as_str(), Some("1"));
    let cs_script::Value::List(members) = parties[0].field("members").unwrap() else {
        unreachable!()
    };
    assert_eq!(members.len(), 3);
    for (member, (id, level, alive)) in members.iter().zip([(1, 3, true), (2, 2, false), (3, 4, true)]) {
        assert_eq!(member.field("id").unwrap().as_str().unwrap(), id.to_string());
        assert_eq!(member.field("level").unwrap().as_int(), Some(level));
        assert_eq!(member.field("alive").unwrap().as_bool(), Some(alive));
        assert_eq!(member.field("same_zone").unwrap().as_bool(), Some(true));
        assert_eq!(member.field("online").unwrap().as_bool(), Some(true));
        assert!(matches!(member.field("entity"), Some(cs_script::Value::View(_))));
    }
    assert!(members[2].field("distance").unwrap().as_real().unwrap() > 6.0);

    chief.open_loot(loot.bundle).unwrap();
    let contents = receive(&mut chief, |message| match message {
        ServerMessage::LootContents(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(contents.money, 11);
    chief.take_loot(1, loot.bundle, None).unwrap();
    // ISV-053 (Q-1413): each credited player is told only its own share.
    for (bot, name, count) in [(&mut chief, "Chief", 6), (&mut far, "Far", 5)] {
        let notice = receive(bot, |message| match message {
            ServerMessage::LootNotice(notice) => Some(notice),
            _ => None,
        })
        .await;
        assert_eq!(
            (
                notice.taker.as_str(),
                notice.receiver.as_str(),
                notice.item,
                notice.count
            ),
            ("Chief", name, 0, count)
        );
    }
    let result = receive(&mut chief, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 1 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(result, cs_bot::proto::ItemCode::Ok);

    // Bring all three players within the share radius. Near never strikes:
    // ceil(85 * {3, 2, 4}/9) produces {29, 19, 38}.
    request_respawn(&mut near, 1, 1).await;
    self_stats(&mut near).await;
    let Some(Reply::Spawned(second)) = f
        .command(
            1,
            Command::SpawnCopy {
                template: 1,
                at: [9.75, 0.0, 4.0],
            },
        )
        .await
    else {
        unreachable!()
    };
    for attacker in [a.entity, c.entity, d.entity] {
        f.apply(
            1,
            Command::Strike {
                attacker,
                target: second,
            },
        )
        .await;
    }
    assert_eq!(self_stats(&mut chief).await.experience, 114);
    assert_eq!(self_stats(&mut near).await.experience, 19);
    assert_eq!(self_stats(&mut far).await.experience, 38);
    assert_eq!(self_stats(&mut solo).await.experience, 34);
    let second_bundle = receive(&mut far, |msg| match msg {
        ServerMessage::LootAvailable(loot) if loot.corpse == Some(second) => Some(loot.bundle),
        _ => None,
    })
    .await;
    far.party_leave().unwrap();
    receive(&mut far, |msg| {
        matches!(msg, ServerMessage::PartyRemoved(_)).then_some(())
    })
    .await;
    f.advance(1, 1).await;
    far.open_loot(second_bundle).unwrap();
    let contents = receive(&mut far, |msg| match msg {
        ServerMessage::LootContents(contents) if contents.bundle == second_bundle => Some(contents),
        ServerMessage::LootClosed(closed) if closed.bundle == second_bundle => {
            unreachable!("claim lost when a death-time owner left the party")
        }
        _ => None,
    })
    .await;
    assert_eq!(contents.money, 11);
    f.server.shutdown().await.unwrap();
}

const FIGHT_RULES: &str = r#"
return {
    derive_stats = function(c)
        return {hp_max = 100 + c.level * 10, mp_max = 60, attack_interval = 0.1, attack_reach = 2, values = {}}
    end,
    hit_chance = function(_, _, _, rng)
        return if rng:real() > 0.7 then "critical" else "normal"
    end,
    damage = function(_, _, _, rng)
        return {hp = 11 + math.floor(rng:real() * 4), mp = 0, attacker_hp = 0,
                attacker_mp = 0, attacker_hp_loss = 10, stun = 0}
    end,
    regen = function(entity, context)
        if entity.kind == "player" and entity.level == 4 and context.in_combat then
            return {hp = 7, mp = 3}
        end
        return {hp = 0, mp = 0}
    end,
}
"#;

#[tokio::test]
async fn t_wld_04_seeded_fight_death_respawn_regeneration_and_level_up() {
    let spawns = format!("{START}{ONE_NPC}respawn = 0.45\n");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/level.toml", "refill = false\n"),
            ("profile/npc.toml", "corpse_time = 0.2\n"),
            ("profile/regen.toml", "interval = 0.75\n"),
            ("profile/rules/fight.luau", FIGHT_RULES),
            ("tables/levels.toml", LEVELS),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\nhp_max = 22\nexperience = 15\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(&release, &[("Fighter", 1)]).await;
    let (mut bot, entry, nearby) = fixture.login("Fighter", chars[0]).await;
    let npc = nearby[0].id;
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553), the next an
    // interval (2 ticks) later.
    bot.attack_start(npc).unwrap();
    for (ticks, grade, damage, hp_pct, hp) in [
        (0, AttackOutcome::Hit, 14, 36, 90),
        (2, AttackOutcome::Critical, 8, 0, 80),
    ] {
        if ticks > 0 {
            fixture.advance(1, ticks).await;
        }
        assert_eq!(self_stats(&mut bot).await.hp, hp);
        let hit: AttackResult = receive(&mut bot, |message| match message {
            ServerMessage::AttackResult(hit) => Some(hit),
            _ => None,
        })
        .await;
        assert_eq!(
            (
                hit.attacker,
                hit.target,
                hit.result,
                hit.damage,
                hit.target_hp_pct
            ),
            (entry.entity, npc, grade, damage, hp_pct)
        );
    }
    assert_eq!(death(&mut bot, npc).await.killer, Some(entry.entity));
    assert_level(level_before_stats(&mut bot).await, entry.entity, 4, 40, 50);
    let levelled = self_stats(&mut bot).await;
    assert_eq!(
        (levelled.hp, levelled.hp_max, levelled.mp, levelled.experience),
        (80, 140, 50, 40)
    );
    fixture.advance(1, 4).await;
    let corpse = receive(&mut bot, |message| match message {
        ServerMessage::EntityDespawn(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!(
        (corpse.id, corpse.reason),
        (npc, cs_bot::proto::EntityDespawnReason::Died)
    );
    fixture.advance(1, 5).await;
    let respawn = npc_respawn(&mut bot).await;
    assert_eq!((respawn.id, respawn.hp_pct), (npc, 100));
    // The regen interval (0.75 s) ends on tick 15.
    fixture.advance(1, 4).await;
    let regen = self_stats(&mut bot).await;
    assert_eq!((regen.hp, regen.mp, regen.experience), (87, 53, 40));
    fixture.server.shutdown().await.unwrap();
}

/// Stats: raisable base stats with bonus rows, then the engine's free pools.
const SPEND_STATS: &str = "
[[row]]
id = 1
key = 'might'
bonus = 11
[[row]]
id = 2
key = 'grace'
[[row]]
id = 11
key = 'might_bonus'
[[row]]
id = 60
key = 'free_stat_points'
[[row]]
id = 61
key = 'free_skill_points'
";
const SPEND_PROFILE: &str = "[stats]\nraisable = ['might', 'grace']\npoints_stat = 'free_stat_points'\n";
/// Levels award `free_stat_points` (WLD-094) and `stat_point_cost` stops a stored stat at 255 (Q-1333).
const SPEND_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1000, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    experience = function(_, _, entries) return {{player = entries[1].id, amount = 10}} end,
    derive_stats = function(c)
        return {
            hp_max = 100 + c.stats.might * 10, mp_max = 50 + c.stats.grace,
            attack_interval = 0.1, attack_reach = 2, values = { might_bonus = 3 },
        }
    end,
    level_rewards = function(c, new_level)
        assert(new_level == 4 and c.base_stats.free_stat_points == 0)
        return {stat_points = 10, skill_points = 0}
    end,
    stat_point_cost = function(c, stat, points)
        if c.base_stats[stat] + points <= 255 then return points end
        return 4294967295
    end,
}
"#;

/// Sends one `SpendStatPoint` and returns the `SelfStats` sent before its `ItemResult`, checking the code.
async fn spend(bot: &mut Bot, seq: u16, stat: u16, points: u16, code: ItemCode) -> Option<SelfStats> {
    bot.spend_stat_point(SpendStatPoint { seq, stat, points })
        .unwrap();
    timeout(WAIT, async {
        let mut stats = None;
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::SelfStats(sent) => stats = Some(sent),
                ServerMessage::ItemResult(result) if result.seq == seq => {
                    assert_eq!(result.code, code, "SpendStatPoint {seq}");
                    return stats;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

fn stat(stats: &SelfStats, id: u16) -> Option<i32> {
    stats
        .stats
        .iter()
        .find(|stat| stat.id == id)
        .map(|stat| stat.value)
}

/// ISV-037 (Q-1330, Q-1333): the points a level awards in `free_stat_points` can be spent.
#[tokio::test]
async fn isv_037_q_1330_level_award_points_are_spendable() {
    let spawns = format!("{START}{ONE_NPC}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/items.toml", SPEND_PROFILE),
            ("profile/rules/progression.luau", SPEND_RULES),
            ("tables/stats.toml", SPEND_STATS),
            ("tables/levels.toml", LEVELS),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\nhp_max = 10\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start_with(&release, &[("Spender", 1)], |state| {
        state.stats = vec![
            cs_storage::StatValue { id: 1, value: 250 },
            cs_storage::StatValue { id: 2, value: 5 },
        ];
    })
    .await;
    let (mut bot, entry, nearby) = fixture.login("Spender", chars[0]).await;
    let npc = nearby.iter().find(|npc| npc.template == 1).unwrap().id;

    // Before any award the pool is empty, and SelfStats still carries it and the skill pool (specs/32 "Stats").
    spend(&mut bot, 1, 1, 1, ItemCode::NotAllowed).await;
    fixture
        .apply(
            1,
            Command::Strike {
                attacker: entry.entity,
                target: npc,
            },
        )
        .await;
    assert_eq!(death(&mut bot, npc).await.killer, Some(entry.entity));
    assert_level(level_before_stats(&mut bot).await, entry.entity, 4, 35, 50);
    let levelled = self_stats(&mut bot).await;
    assert_eq!(
        (stat(&levelled, 1), stat(&levelled, 60), stat(&levelled, 61)),
        (Some(250), Some(10), Some(0))
    );
    assert_eq!(levelled.hp_max, 2600);

    // The stat rises by the points, the pool falls by the cost, derive_stats reruns and SelfStats is sent.
    let spent = spend(&mut bot, 2, 1, 2, ItemCode::Ok).await.unwrap();
    assert_eq!((stat(&spent, 1), stat(&spent, 60)), (Some(252), Some(8)));
    assert_eq!(spent.hp_max, 2620);
    // Q-1333: past 255 the rule answers 4,294,967,295, which no pool covers; nothing changes.
    assert!(spend(&mut bot, 3, 1, 4, ItemCode::NotAllowed).await.is_none());
    let spent = spend(&mut bot, 4, 2, 8, ItemCode::Ok).await.unwrap();
    assert_eq!(
        (stat(&spent, 1), stat(&spent, 2), stat(&spent, 60), spent.mp_max),
        (Some(252), Some(13), Some(0), 63)
    );
    spend(&mut bot, 5, 2, 1, ItemCode::NotAllowed).await;
    // A stat outside `stats.raisable` is refused whatever the pool holds.
    spend(&mut bot, 6, 11, 1, ItemCode::NotAllowed).await;
    fixture.server.shutdown().await.unwrap();

    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let mut saved: Vec<_> = db
        .load_character(chars[0])
        .unwrap()
        .unwrap()
        .state
        .stats
        .iter()
        .map(|stat| (stat.id, stat.value))
        .collect();
    saved.sort_unstable();
    assert_eq!(saved, [(1, 252), (2, 13), (60, 0)]);
}
