//! Effects (specs/47 §4 and §4.1): areas, order, strikes, spells, effects over time, death by a
//! skill, heal notices, cures, resurrection, warps, forms, stealth, taunts, wear and scripts.
//! Ports of the socket tests in `tests/zone/skills_cast.rs`.

use super::*;

async fn teleport(bot: &mut Bot) -> [f32; 3] {
    world_message(bot, |message| match message {
        ServerMessage::Teleport(value) => Some(value.position),
        _ => None,
    })
    .await
}

async fn form(bot: &mut Bot, entity: EntityId) -> u32 {
    world_message(bot, |message| match message {
        ServerMessage::EntityLooks(looks) if looks.id == entity => Some(looks.form),
        _ => None,
    })
    .await
}

/// SKS-051: an `after_hit` effect is skipped after a missed strike (0 hp); an area lists the
/// nearest first, equal distances by ascending id, at most `max_targets`; `area_skip_protected`
/// skips a protected player and a protected single target is `immune`. SKS-052: `strike` hits for
/// the `damage` rule's hp. SKS-053: `spell` harms or heals hp and mp by `amount`, capped at the
/// maximum. SKS-068: death by a skill names the caster as killer.
#[tokio::test]
async fn sks_051_052_053_068_area_ties_immunity_spells_and_death_by_a_skill() {
    let _timed = Timed::start("sks_051_053");
    let mut a = Arena::with_effects(1, false, false, true).await;
    let target = a.npc;
    let hit = land(&mut a.caster, 131, Some(target), None).await;
    assert_eq!(
        (hit.entries[0].target, hit.entries[0].result, hit.entries[0].hp),
        (target, SkillHitResult::Miss, 0)
    );

    // The lower ID wins both permutations of an exact horizontal tie.
    let Reply::Spawned(copy) = a
        .command(Command::SpawnCopy {
            template: 1,
            at: [13.0, 0.0, 4.0],
        })
        .await
    else {
        unreachable!()
    };
    for (left, right) in [(target, copy), (copy, target)] {
        a.command(Command::MoveNpc(left, [10.0, 0.0, 4.0])).await;
        a.command(Command::MoveNpc(right, [12.0, 0.0, 4.0])).await;
        let area = land(&mut a.caster, 130, None, Some([11.0, 0.0, 4.0])).await;
        let rows: Vec<_> = area
            .entries
            .iter()
            .map(|entry| (entry.target, entry.hp))
            .collect();
        assert_eq!(rows, [(target.min(copy), -1), (a.passive, -10)]);
    }

    a.command(Command::Protect(a.peer, true)).await;
    let area = land(&mut a.caster, 139, None, Some([9.0, 0.0, 4.0])).await;
    assert!(area.entries.iter().all(|entry| entry.target != a.peer));
    let immune = land(&mut a.caster, 132, Some(a.peer), None).await;
    assert_eq!(
        (immune.entries[0].result, immune.entries[0].hp),
        (SkillHitResult::Immune, 0)
    );
    a.command(Command::Protect(a.peer, false)).await;

    assert_eq!(
        land(&mut a.caster, 126, Some(a.peer), None).await.entries[0].hp,
        -14
    );
    assert_eq!(
        land(&mut a.caster, 127, Some(a.peer), None).await.entries[0].hp,
        14
    );
    assert_eq!(
        land(&mut a.caster, 128, Some(a.peer), None).await.entries[0].mp,
        -50
    );
    assert_eq!(
        land(&mut a.caster, 129, Some(a.peer), None).await.entries[0].mp,
        50
    );
    assert_eq!(
        land(&mut a.caster, 142, Some(a.peer), None).await.entries[0].hp,
        -100
    );
    let death = world_message(&mut a.caster, |message| match message {
        ServerMessage::Death(death) => Some(death),
        _ => None,
    })
    .await;
    assert_eq!((death.id, death.killer), (a.peer, Some(a.owner)));
    a.server.shutdown().await.unwrap();
}

/// SKS-054: an over-time instance ticks at apply tick + ⌈20 × k × interval⌉ without any input
/// (0.125 s: 3, 2, 3, 2 ticks); a second instance beyond `skills.over_time_max` is `refused` with
/// `SkillFailed { already }`. SKS-068: the source of a fatal tick is the killer.
#[tokio::test]
async fn sks_054_068_over_time_ticks_fractions_cap_and_killer() {
    let _timed = Timed::start("sks_054");
    let mut a = Arena::with_effects(1, false, false, true).await;
    let periodic = land(&mut a.caster, 133, Some(a.npc), None).await;
    assert_eq!(periodic.entries[0].hp, 0);
    let refused = land(&mut a.caster, 143, Some(a.npc), None).await;
    assert_eq!(refused.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::Already).await.cast,
        Some(refused.cast)
    );
    a.tick(39).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(effect(&mut a.caster, periodic.cast).await.entries[0].hp, -12);

    // 0.125 seconds at 20 Hz requires rounding cumulative deadlines, not each interval.
    let periodic = land(&mut a.caster, 146, Some(a.npc), None).await;
    for gap in [3, 2, 3, 2] {
        a.tick(gap - 1).await;
        a.quiet_cast().await;
        a.tick(1).await;
        assert_eq!(effect(&mut a.caster, periodic.cast).await.entries[0].hp, -6);
    }

    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    let periodic = land(&mut a.caster, 133, Some(a.npc), None).await;
    a.tick(40).await;
    let final_tick = effect(&mut a.caster, periodic.cast).await;
    assert_eq!(final_tick.entries[0].hp_pct, 0);
    let death = world_message(&mut a.caster, |message| match message {
        ServerMessage::Death(death) => Some(death),
        _ => None,
    })
    .await;
    assert_eq!((death.id, death.killer), (a.npc, Some(a.owner)));
    a.server.shutdown().await.unwrap();
}

/// SKS-069: a player's `spell` heal and each `over_time` heal tick of another player run
/// `retarget` on an NPC within `npc.heal_notice_range` fighting the patient, with the healer as
/// the attacker. SKS-053: a positive `spell` heals.
#[tokio::test]
async fn sks_069_spell_and_periodic_heals_call_retarget_for_fighting_npcs() {
    let _timed = Timed::start("sks_069");
    let mut a = Arena::start(1, false, false).await;
    let (healer, patient, npc) = (a.owner, a.peer, a.npc);
    for skill in [127, 143] {
        a.command(Command::OrderNpc {
            npc,
            target: patient,
            leash: 20.0,
        })
        .await;
        land(&mut a.caster, 126, Some(patient), None).await;
        a.command(Command::WatchRuleInputs(vec!["retarget".into()])).await;
        let heal = land(&mut a.caster, skill, Some(patient), None).await;
        if skill == 143 {
            a.tick(39).await;
            a.command(Command::OrderNpc {
                npc,
                target: patient,
                leash: 20.0,
            })
            .await;
            a.tick(1).await;
            effect(&mut a.caster, heal.cast).await;
        }
        let Reply::RuleInputs(rules) = a.command(Command::TakeRuleInputs).await else {
            unreachable!()
        };
        let args = &rules["retarget"][0];
        assert_eq!(args[0].field("id").unwrap().as_int(), Some(npc.into()));
        assert_eq!(args[1].field("id").unwrap().as_int(), Some(patient.into()));
        assert_eq!(args[2].field("id").unwrap().as_int(), Some(healer.into()));
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-060: a cure ends up to `cure_max` matching instances of its side, list and over-time
/// filter, oldest first; a beneficial instance and an over-time one it does not match stay.
#[tokio::test]
async fn sks_060_cure_filters_side_list_and_over_time_and_ends_oldest() {
    let _timed = Timed::start("sks_060");
    let mut a = Arena::wave_b(false).await;
    let beneficial = own_status(&mut a.caster, 212, a.owner).await;
    let first = own_status(&mut a.caster, 210, a.owner).await;
    let second = own_status(&mut a.caster, 210, a.owner).await;
    let ailment = own_status(&mut a.caster, 213, a.owner).await;
    for instance in [first.instance, second.instance] {
        land(&mut a.caster, 200, Some(a.owner), None).await;
        assert_eq!(status_update(&mut a.caster).await.removed, [instance]);
    }
    a.caster.status_cancel(beneficial.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [beneficial.instance]);
    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [ailment.instance]);
    a.server.shutdown().await.unwrap();
}

/// SKS-061: `resurrect` takes the item from the dead target (`InventoryUpdate { skill }`), brings it
/// back where it lies with `resurrect_vitals` (`Respawn`), protected for `respawn.protect_time`,
/// and returns experience from the death snapshot both rules see; without the item the entry is
/// `refused` and the single-target cast answers `no_item`.
#[tokio::test]
async fn sks_061_resurrection_uses_target_inventory_death_snapshot_and_protection() {
    let _timed = Timed::start("sks_061");
    use cs_bot::proto::entity_state_bits::{DEAD, PROTECTED};
    let mut a = Arena::wave_b(false).await;
    a.command(Command::WatchRuleInputs(vec![
        "resurrect_vitals".into(),
        "resurrect_experience".into(),
        "experience_gain".into(),
    ]))
    .await;
    a.command(Command::Kill(a.peer)).await;
    let result = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!((result.entries[0].hp, result.entries[0].mp), (42, -40));
    let taken = world_message(&mut a.observer, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Skill => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(taken.changes.len(), 1);
    assert!(taken.changes[0].inst.is_none());
    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(
        (respawn.zone, respawn.position, respawn.hp, respawn.mp),
        (1, [9., 0., 4.], 42, 10)
    );
    assert!(matches!(a.command(Command::PlayerVitals(a.peer)).await,
        Reply::PlayerVitals { state, .. } if state & (DEAD | PROTECTED) == PROTECTED));
    let experience = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await;
    assert_eq!(experience, 62);
    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let gains = &inputs["experience_gain"];
    assert_eq!(gains.len(), 1);
    assert_eq!(gains[0][1].as_int(), Some(11));
    let death = inputs["resurrect_vitals"][0][0].field("last_death").unwrap();
    let eligible_death = inputs["resurrect_experience"][0][0].field("last_death").unwrap();
    assert_eq!(death, eligible_death);
    assert_eq!(death.field("experience_loss").unwrap().as_int(), Some(20));
    assert!(
        !a.server
            .has_items_for_test(WORLD, 1, a.observer_character, 9001, 1)
            .await
    );
    assert!(!a.server.has_items_for_test(WORLD, 1, a.character, 9001, 1).await);
    a.tick(20).await;
    assert!(matches!(a.command(Command::PlayerVitals(a.peer)).await,
        Reply::PlayerVitals { state, .. } if state & (DEAD | PROTECTED) == 0));
    a.command(Command::Kill(a.peer)).await;
    let result = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!(result.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::NoItem).await.cast,
        Some(result.cast)
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-061: the death snapshot records a player killer (`source_kind`), and the profile's
/// `resurrect_experience` then refuses the experience: no `experience_gain`.
#[tokio::test]
async fn sks_061_player_killer_disallows_resurrection_experience() {
    let _timed = Timed::start("sks_061_killer");
    let mut a = Arena::wave_b(false).await;
    a.command(Command::WatchRuleInputs(vec![
        "resurrect_vitals".into(),
        "resurrect_experience".into(),
        "experience_gain".into(),
    ]))
    .await;
    assert_eq!(
        land(&mut a.caster, 221, Some(a.peer), None).await.entries[0].hp,
        -100
    );
    let hit = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!(hit.entries[0].hp, 42);
    world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn),
        _ => None,
    })
    .await;
    let experience = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await;
    assert_eq!(experience, 40);
    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    assert!(!inputs.contains_key("experience_gain"));
    for rule in ["resurrect_vitals", "resurrect_experience"] {
        let death = inputs[rule][0][0].field("last_death").unwrap();
        assert_eq!(death.field("source_kind").unwrap().as_str(), Some("player"));
        assert_eq!(death.field("experience_loss").unwrap().as_int(), Some(20));
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-062: `warp` `home` teleports to `warp_home`'s point, `to_caster` brings a player in the
/// caster's zone (others `refused`), `jump` lands within `jump_radius` at ground height, and
/// `to_caster_any_zone` follows the caster through a zone change. SKS-090: a landing pending when
/// its caster changed zone still lands in the zone where it fired.
#[tokio::test]
async fn sks_062_090_warp_home_jump_and_summons_and_landings_after_a_zone_change() {
    let _timed = Timed::start("sks_062");
    let mut a = Arena::wave_b(false).await;
    let refused = land(&mut a.caster, 203, Some(a.peer), None).await;
    assert_eq!(refused.entries[0].result, SkillHitResult::Refused);
    land(&mut a.caster, 202, None, None).await;
    assert_eq!(teleport(&mut a.caster).await, [4., 0., 7.]);
    land(&mut a.caster, 203, Some(a.peer), None).await;
    assert_eq!(teleport(&mut a.observer).await, [4., 0., 7.]);
    land(&mut a.caster, 205, None, None).await;
    let [x, y, z] = teleport(&mut a.caster).await;
    assert_eq!(y, 0.0);
    assert!((x - 4.).hypot(z - 7.) <= 1.0);
    a.server.shutdown().await.unwrap();

    let mut a = Arena::wave_b(false).await;
    a.tick(10).await;
    a.caster.skill_cast(request(219, Some(a.peer), None)).unwrap();
    let refused = fire(&mut a.caster, 219).await;
    a.caster.skill_cast(request(204, Some(a.peer), None)).unwrap();
    let transferred = fire(&mut a.caster, 204).await;
    assert_eq!((refused.landing, transferred.landing), (1.5, 1.5));
    a.caster
        .move_input(walk([8.5, 0., 4.], 1, MoveMode::Run))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    let change = world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    a.caster.zone_ready(2).await.unwrap();
    a.tick(29).await;
    for (cast, result) in [
        (refused.cast, SkillHitResult::Refused),
        (transferred.cast, SkillHitResult::Hit),
    ] {
        let landed = world_message(&mut a.observer, |message| match message {
            ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
            _ => None,
        })
        .await;
        assert_eq!(landed.entries[0].result, result);
    }
    let change = world_message(&mut a.observer, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    a.observer.zone_ready(2).await.unwrap();
    a.server.shutdown().await.unwrap();
}

/// SKS-063: `transform` applies the form as a status (`EntityLooks` with the form to the owner
/// and observers), the newest form counts, a form whose `nation` excludes the caster is refused
/// (`form`), and the end returns no form. SKS-065: `taunt` makes a fighting NPC target the caster
/// (an `object` does not). SKS-066: `wear` costs durability. SKS-067: `script` applies the rule's
/// hp, mp, statuses and result. SKS-003: the effect kinds.
#[tokio::test]
async fn sks_003_063_065_066_067_forms_taunt_wear_and_script_follow_the_effect_result() {
    let _timed = Timed::start("sks_063");
    let mut a = Arena::wave_b(false).await;
    for (skill, expected) in [(214, 5), (215, 6)] {
        let status = own_status(&mut a.caster, skill, a.owner).await;
        assert_eq!(status.form, Some(expected));
        assert_eq!(form(&mut a.caster, a.owner).await, expected);
        assert_eq!(form(&mut a.observer, a.owner).await, expected);
    }
    assert_eq!(
        land(&mut a.caster, 216, None, None).await.entries[0].result,
        SkillHitResult::Refused
    );
    failed(&mut a.caster, SkillCode::Form).await;
    a.tick(10).await;
    assert_eq!(form(&mut a.caster, a.owner).await, 0);

    let Reply::Spawned(npc) = a
        .command(Command::SpawnCopy {
            template: 3,
            at: GROUND,
        })
        .await
    else {
        unreachable!()
    };
    land(&mut a.caster, 208, Some(npc), None).await;
    assert!(matches!(a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { state: "attacking", target: Some(target), .. } if target == a.owner));
    land(&mut a.caster, 208, Some(a.npc), None).await;
    assert!(matches!(
        a.command(Command::InspectBrain(a.npc)).await,
        Reply::Brain { target: None, .. }
    ));

    land(&mut a.caster, 206, None, None).await;
    let update = world_message(&mut a.caster, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Wear => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.changes[0].inst.as_ref().unwrap().durability, 69);

    let result = land(&mut a.caster, 207, None, None).await;
    let hit = &result.entries[0];
    assert_eq!((hit.hp, hit.mp, hit.result), (-9, -3, SkillHitResult::Critical));
    let update = status_update(&mut a.caster).await;
    assert!(
        update
            .set
            .iter()
            .any(|status| status.status == 28 && status.total == Some(2.))
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-064: a `stealth` holder gets the `hidden` bit, an enemy NPC loses it as target and an
/// enemy player receives `EntityDespawn { out_of_range }` after the delay and no area hits it; a
/// `detect` holder in range sees it again (`EntitySpawn` with `hidden`).
#[tokio::test]
async fn sks_064_stealth_fades_skips_area_and_npc_search_and_reveals_to_detector() {
    let _timed = Timed::start("sks_064");
    use cs_bot::proto::{EntityDespawnReason, entity_state_bits::HIDDEN};
    let mut a = Arena::wave_b(true).await;
    let npc = match a
        .command(Command::SpawnCopy {
            template: 3,
            at: [6., 0., 5.],
        })
        .await
    {
        Reply::Spawned(id) => id,
        other => panic!("{other:?}"),
    };
    a.command(Command::SetNpcNation(npc, 2)).await;
    land(&mut a.caster, 208, Some(npc), None).await;
    let status = own_status(&mut a.caster, 217, a.owner).await;
    world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == a.owner && state.state & HIDDEN != 0 => Some(()),
        _ => None,
    })
    .await;
    assert!(matches!(
        a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { target: None, .. }
    ));
    let area = land(&mut a.observer, 220, None, None).await;
    assert!(!area.entries.iter().any(|hit| hit.target == a.owner));
    a.tick(6).await;
    assert!(matches!(a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { target, .. } if target != Some(a.owner)));
    let reason = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityDespawn(event) if event.id == a.owner => Some(event.reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, EntityDespawnReason::OutOfRange);
    land(&mut a.observer, 218, Some(a.peer), None).await;
    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntitySpawn(event) if event.id == a.owner => Some(event),
        _ => None,
    })
    .await;
    assert_ne!(respawn.state & HIDDEN, 0);
    let area = land(&mut a.observer, 220, None, None).await;
    assert!(area.entries.iter().any(|hit| hit.target == a.owner));
    a.caster.status_cancel(status.instance).unwrap();
    a.server.shutdown().await.unwrap();
}

/// SKS-008: the form columns the server applies. `clears_statuses`: casting the form on oneself
/// first ends one's own instances; `uninterruptible`: a hit does not interrupt a main cast in the
/// form; `classes` and `nation`: a form that excludes the caster is refused (`form`, SKS-063).
#[tokio::test]
async fn sks_008_form_columns_clear_statuses_keep_casts_and_limit_classes_and_nations() {
    let _timed = Timed::start("sks_008");
    let forms = "
[[row]]
id = 5
uninterruptible = true
clears_statuses = true
scale = 1.5
grow_from = 0.5
grow_rate = 2.0
[[row]]
id = 6
classes = [2]
[[row]]
id = 7
nation = 2
";
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(false),
        ArenaExtras {
            files: &[
                ("tables/forms.toml", forms),
                (
                    "tables/classes.toml",
                    "[[row]]\nid = 1\nname = 'class.one'\n[[row]]\nid = 2\nname = 'class.two'",
                ),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let buff = own_status(&mut a.caster, 212, a.owner).await;
    let ailment = own_status(&mut a.caster, 210, a.owner).await;
    land(&mut a.caster, 214, None, None).await;
    let mut removed = Vec::new();
    let held = loop {
        let update = status_update(&mut a.caster).await;
        removed.extend(update.removed);
        if let Some(entry) = update.set.into_iter().find(|entry| entry.form == Some(5)) {
            break entry;
        }
    };
    removed.sort_unstable();
    assert_eq!(removed, [buff.instance, ailment.instance]);
    assert_eq!(held.status, 29);
    assert_eq!(form(&mut a.caster, a.owner).await, 5);

    // A hit would interrupt this main cast (`cast_keep` 0) outside the form.
    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 9).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    a.quiet_cast().await;
    a.tick(40).await;
    assert_eq!(fire(&mut a.caster, 9).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;

    // Form 6 is for class 2 only and form 7 for nation 2 only; the caster is class 1, nation 1.
    for skill in [215, 216] {
        let refused = land(&mut a.caster, skill, None, None).await;
        assert_eq!(refused.entries[0].result, SkillHitResult::Refused);
        assert_eq!(
            failed(&mut a.caster, SkillCode::Form).await.cast,
            Some(refused.cast)
        );
    }
    a.server.shutdown().await.unwrap();
}
