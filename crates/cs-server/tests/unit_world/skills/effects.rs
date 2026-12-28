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

/// The skill and effect tables of [`Arena::configured`] without wave B, with `skills` and
/// `effects` rows added.
fn tables_with(skills: &str, effects: &str) -> (String, String) {
    (
        format!(
            "{}\n{}\n{skills}",
            include_str!("../../zone/skills_cast.toml"),
            include_str!("../../zone/skills_effects.toml"),
        ),
        format!(
            "{}\n{}\n{effects}",
            include_str!("../../zone/skills_cast_effects.toml"),
            include_str!("../../zone/skills_effects_rows.toml"),
        ),
    )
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

/// SKS-051: an area takes in no dead target unless its effect affects `dead_friends` or
/// resurrects: the area spell landed on a monster's corpse finds nothing, and the same spell on a
/// live copy finds it.
#[tokio::test]
async fn sks_051_an_area_passes_over_a_corpse() {
    let _timed = Timed::start("sks_051_corpse");
    let mut a = Arena::with_effects(1, false, false, true).await;
    let mut copies = Vec::new();
    for at in [[11.0, 0.0, 4.0], [12.0, 0.0, 4.0]] {
        let Reply::Spawned(copy) = a.command(Command::SpawnCopy { template: 1, at }).await else {
            unreachable!()
        };
        a.command(Command::MoveNpc(copy, at)).await;
        copies.push((copy, at));
    }
    a.command(Command::Kill(copies[0].0)).await;
    let mut found = Vec::new();
    for (_, at) in &copies {
        let area = land(&mut a.caster, 130, None, Some(*at)).await;
        found.push(
            (area.entries.iter())
                .filter(|hit| copies.iter().any(|(copy, _)| hit.target == *copy))
                .map(|hit| hit.target)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(found, [vec![], vec![copies[1].0]]);
    a.server.shutdown().await.unwrap();
}

/// SKS-051: an area passes over a player hidden from its caster: the hostile observer's area on
/// the owner's spot takes hp from the owner, and none once the owner is in stealth.
#[tokio::test]
async fn sks_051_an_area_passes_over_a_player_hidden_from_its_caster() {
    use cs_bot::proto::entity_state_bits::HIDDEN;
    let _timed = Timed::start("sks_051_hidden");
    let (skills, effects) = tables_with(
        "[[row]]\nid = 154\nname = \"test.area_everyone\"\naim = \"ground\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n",
        "[[row]]\nskill = 154\norder = 0\nkind = \"spell\"\namount = -1\nhit_mode = \"always\"\nradius = 1\n",
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules: r#"
rules.relation = function(a, b)
    if a.id == b.id then return "self" end
    return "enemy"
end
"#,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    let hp = async |a: &Arena| {
        let Reply::PlayerVitals { hp, state, .. } = a.command(Command::PlayerVitals(owner)).await else {
            unreachable!()
        };
        (hp, state & HIDDEN != 0)
    };
    let mut seen = Vec::new();
    for stealth in [false, true] {
        if stealth {
            land(&mut a.caster, 125, Some(owner), None).await;
        }
        let before = hp(&a).await;
        a.observer.skill_cast(request(154, None, Some(ORIGIN))).unwrap();
        world_message(&mut a.observer, |message| match message {
            ServerMessage::SkillEffect(effect) if effect.skill == 154 => Some(()),
            _ => None,
        })
        .await;
        let after = hp(&a).await;
        seen.push((before.1, before.0 - after.0));
        if !stealth {
            world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillEffect(effect) if effect.skill == 154 => Some(()),
                _ => None,
            })
            .await;
        }
    }
    assert_eq!(seen, [(false, 1), (true, 0)]);
    a.server.shutdown().await.unwrap();
}

/// SKS-051: a single target that died while the skill flew is no longer taken in: the spell
/// lands on nothing.
#[tokio::test]
async fn sks_051_a_flight_lands_on_nothing_when_its_target_died() {
    let _timed = Timed::start("sks_051_flight");
    let mut a = Arena::start(1, false, false).await;
    let npc = a.npc;
    a.caster.skill_cast(request(6, Some(npc), None)).unwrap();
    let shot = fire(&mut a.caster, 6).await;
    assert!(shot.landing > 0.0);
    a.command(Command::Kill(npc)).await;
    a.tick(((shot.landing + 1.0) * 20.0) as u64).await;
    let landed = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.cast == shot.cast => Some(effect),
        _ => None,
    })
    .await;
    assert_eq!(landed.entries, []);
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
/// the attacker; a spell or tick that leaves hp and mp no higher raises no notice. SKS-053: a positive
/// `spell` heals.
#[tokio::test]
async fn sks_069_spell_and_periodic_heals_call_retarget_for_fighting_npcs() {
    let _timed = Timed::start("sks_069");
    // Skill 152: one tick of -10 mp two seconds after it lands.
    let (skills, effects) = tables_with(
        "[[row]]\nid = 152\nname = \"test.periodic_drain\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n",
        "[[row]]\nskill = 152\norder = 0\nkind = \"over_time\"\nstatus = 21\nstat = \"mp\"\ntotal = -10\nduration = 1\ninterval = 2\n",
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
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
    // Spells that take the patient's hp or its mp heal nothing: no notice.
    a.command(Command::OrderNpc {
        npc,
        target: patient,
        leash: 20.0,
    })
    .await;
    a.command(Command::WatchRuleInputs(vec!["retarget".into()])).await;
    let mut taken = Vec::new();
    for skill in [126, 128] {
        let entry = &land(&mut a.caster, skill, Some(patient), None).await.entries[0];
        taken.push((entry.hp, entry.mp));
    }
    assert_eq!(taken, [(-14, 0), (0, -50)]);
    let Reply::RuleInputs(rules) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    assert_eq!(rules.get("retarget").map_or(0, Vec::len), 0, "{rules:?}");
    // Nor does an over-time tick that harms hp or mp, or one that heals a patient already at
    // full hp.
    for (skill, hp) in [(133, 72), (143, 100), (152, 100)] {
        if skill != 133 {
            land(
                &mut a.caster,
                if skill == 143 { 127 } else { 129 },
                Some(patient),
                None,
            )
            .await;
        }
        let periodic = land(&mut a.caster, skill, Some(patient), None).await;
        a.tick(39).await;
        a.command(Command::OrderNpc {
            npc,
            target: patient,
            leash: 20.0,
        })
        .await;
        a.command(Command::WatchRuleInputs(vec!["retarget".into()])).await;
        a.tick(1).await;
        effect(&mut a.caster, periodic.cast).await;
        let Reply::PlayerVitals { hp: left, .. } = a.command(Command::PlayerVitals(patient)).await else {
            unreachable!()
        };
        let Reply::RuleInputs(rules) = a.command(Command::TakeRuleInputs).await else {
            unreachable!()
        };
        let notices = rules.get("retarget").map_or(0, Vec::len);
        assert_eq!((skill, left, notices), (skill, hp, 0), "{rules:?}");
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-053, SKS-054 (specs/32 `SelfStats.hp_source`, `TargetHp`): a spell or an over-time tick
/// that changes a player's hp names its caster in that player's `SelfStats`, a heal as well as a
/// harm, and pushes `TargetHp` to the caster; a spell that changes only mp does neither.
#[tokio::test]
async fn sks_053_054_hp_changed_by_a_spell_names_its_caster_and_pushes_target_hp() {
    let _timed = Timed::start("sks_053_hp_source");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            files: &[
                (
                    "profile/profile.toml",
                    "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'skills', 'npc', 'combat']",
                ),
                ("profile/combat.toml", "target_hp_push = true"),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let (caster, patient) = (a.owner, a.peer);
    // The patient's next `SelfStats` with these vitals: its `hp_source`.
    let source = async |bot: &mut Bot, hp: u32, mp: u32| {
        world_message(bot, |message| match message {
            ServerMessage::SelfStats(stats) if (stats.hp, stats.mp) == (hp, mp) => Some(stats.hp_source),
            _ => None,
        })
        .await
    };
    // The caster's next `TargetHp` for the patient: its change.
    let pushed = async |bot: &mut Bot| {
        world_message(bot, |message| match message {
            ServerMessage::TargetHp(hp) if hp.id == patient => Some(hp.change),
            _ => None,
        })
        .await
    };
    let mut seen = Vec::new();
    for (skill, hp, mp) in [(126, 86, 50), (127, 100, 50)] {
        land(&mut a.caster, skill, Some(patient), None).await;
        let named = source(&mut a.observer, hp, mp).await;
        seen.push((skill, named, Some(pushed(&mut a.caster).await)));
    }
    // Only mp: no source, and the next push is the following harm's.
    land(&mut a.caster, 128, Some(patient), None).await;
    let named = source(&mut a.observer, 100, 0).await;
    a.caster.skill_cast(request(126, Some(patient), None)).unwrap();
    seen.push((128, named, None));
    seen.push((
        126,
        source(&mut a.observer, 86, 0).await,
        Some(pushed(&mut a.caster).await),
    ));
    // An over-time heal tick of 12, two seconds after it lands.
    land(&mut a.caster, 143, Some(patient), None).await;
    a.tick(40).await;
    let named = source(&mut a.observer, 98, 0).await;
    seen.push((143, named, Some(pushed(&mut a.caster).await)));
    let caster = Some(caster);
    assert_eq!(
        seen,
        [
            (126, caster, Some(-14)),
            (127, caster, Some(14)),
            (128, None, None),
            (126, caster, Some(-14)),
            (143, caster, Some(12)),
        ]
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-052: a `strike` skill applies `skill_damage`'s attacker outputs as WLD-081 does: the caster
/// gains `attacker_hp`, then `attacker_mp`, and loses `attacker_hp_loss`, each given alone; a hp
/// change pushes the caster its own `TargetHp`, and a loss that takes its last hp kills it.
#[tokio::test]
async fn sks_052_a_strike_skill_gives_and_takes_its_casters_vitals() {
    let _timed = Timed::start("sks_052_attacker");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules: r#"
rules.skill_damage = function(caster, target, skill)
    local out = {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, attacker_hp_loss = 0, stun = 0}
    if skill.id ~= 132 then
        out.mp = 999
    elseif caster.hp == 90 then
        out.attacker_hp = 4
    elseif caster.mp == 0 then
        out.attacker_mp = 3
    elseif caster.hp == 94 then
        out.attacker_hp_loss = 2
    else
        out.attacker_hp_loss = 1000
    end
    return out
end
"#,
            files: &[
                (
                    "profile/profile.toml",
                    "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'skills', 'npc', 'combat']",
                ),
                ("profile/combat.toml", "target_hp_push = true"),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let (owner, npc) = (a.owner, a.npc);
    let vitals = async |a: &Arena| {
        let Reply::PlayerVitals { hp, mp, .. } = a.command(Command::PlayerVitals(owner)).await else {
            unreachable!()
        };
        (hp, mp)
    };
    // The caster's next `TargetHp` about itself: its change.
    let pushed = async |bot: &mut Bot| {
        world_message(bot, |message| match message {
            ServerMessage::TargetHp(hp) if hp.id == owner => Some(hp.change),
            _ => None,
        })
        .await
    };
    a.command(Command::Strike {
        attacker: npc,
        target: owner,
    })
    .await;
    land(&mut a.observer, 128, Some(owner), None).await;
    world_message(&mut a.caster, |message| {
        matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 128).then_some(())
    })
    .await;
    assert_eq!(vitals(&a).await, (90, 0));
    let mut seen = Vec::new();
    land(&mut a.caster, 132, Some(npc), None).await;
    seen.push((vitals(&a).await, Some(pushed(&mut a.caster).await)));
    // Only mp: no push, so the next one is the following loss's.
    land(&mut a.caster, 132, Some(npc), None).await;
    seen.push((vitals(&a).await, None));
    a.caster.skill_cast(request(132, Some(npc), None)).unwrap();
    let change = pushed(&mut a.caster).await;
    seen.push((vitals(&a).await, Some(change)));
    land(&mut a.caster, 132, Some(npc), None).await;
    seen.push((vitals(&a).await, Some(pushed(&mut a.caster).await)));
    assert_eq!(
        seen,
        [
            ((94, 0), Some(4)),
            ((94, 3), None),
            ((92, 3), Some(-2)),
            ((0, 3), Some(-92))
        ]
    );
    let death = world_message(&mut a.caster, |message| match message {
        ServerMessage::Death(death) if death.id == owner => Some(death),
        _ => None,
    })
    .await;
    assert_eq!(death.killer, None);
    a.server.shutdown().await.unwrap();
}

/// SKS-052, SKS-051: a `strike` skill whose `skill_damage` gives `stun` > 0 gives a live struck
/// player the `skills.stun_status` status for that time; one whose `stun` is 0 gives none.
/// SKS-053: a `spell` on `mp` takes the rule's mp loss alone, and its stun too.
#[tokio::test]
async fn sks_052_a_strike_skills_stun_stuns_a_live_player() {
    let _timed = Timed::start("sks_052_stun");
    let (skills, effects) = tables_with(
        "[[row]]\nid = 150\nname = \"test.stun_strike\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n\
         [[row]]\nid = 153\nname = \"test.stun_drain\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n",
        "[[row]]\nskill = 150\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n\
         [[row]]\nskill = 153\norder = 0\nkind = \"spell\"\nstat = \"mp\"\namount = -1\nhit_mode = \"always\"\n",
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        true,
        None,
        ArenaExtras {
            rules: r#"
rules.skill_damage = function(caster, target, skill)
    if skill.id == 153 then
        return {hp = 9, mp = 7, attacker_hp = 0, attacker_mp = 0, stun = 3}
    end
    local stun = if target.hp == 100 then 0 else 2
    return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = stun}
end
"#,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let peer = a.peer;
    // A spell takes only its stat's loss, and the stun.
    let drain = land(&mut a.caster, 153, Some(peer), None).await;
    assert_eq!((drain.entries[0].hp, drain.entries[0].mp), (0, -7));
    let stunned = status_update(&mut a.observer).await;
    let set: Vec<_> = (stunned.set.iter())
        .map(|entry| (entry.status, entry.total))
        .collect();
    assert_eq!(set, [(7, Some(3.0))]);
    a.tick(80).await;
    let mut struck = Vec::new();
    for _ in 0..2 {
        struck.push(land(&mut a.caster, 150, Some(peer), None).await.entries[0].hp);
    }
    assert_eq!(struck, [-1, -1]);
    // The next status the struck player is given is the second strike's stun.
    let stunned = loop {
        let update = status_update(&mut a.observer).await;
        if !update.set.is_empty() {
            break update;
        }
    };
    let set: Vec<_> = stunned
        .set
        .iter()
        .map(|entry| (entry.status, entry.total))
        .collect();
    assert_eq!(set, [(7, Some(2.0))]);
    a.server.shutdown().await.unwrap();
}

/// SKS-053: a heal is not a hit: a `spell` heal of a monster leaves it calm, while a harmful
/// spell of the same caster makes it fight back (WLD-066).
#[tokio::test]
async fn sks_053_a_heal_draws_no_reaction_from_a_monster() {
    let _timed = Timed::start("sks_053_heal_calm");
    let mut a = Arena::start(1, false, false).await;
    let Reply::Spawned(monster) = a
        .command(Command::SpawnCopy {
            template: 5,
            at: GROUND,
        })
        .await
    else {
        unreachable!()
    };
    let mut targets = Vec::new();
    for skill in [127, 126] {
        land(&mut a.caster, skill, Some(monster), None).await;
        let Reply::Brain { target, .. } = a.command(Command::InspectBrain(monster)).await else {
            unreachable!()
        };
        targets.push((skill, target));
    }
    assert_eq!(targets, [(127, None), (126, Some(a.owner))]);
    a.server.shutdown().await.unwrap();
}

/// SKS-054: protection is checked on each scheduled tick, and only a harmful tick is `immune`.
/// Once its target is protected, a harming over-time instance's tick is `immune` and takes
/// nothing, while a healing one's tick and a tick of change 0 are hits.
#[tokio::test]
async fn sks_054_only_a_harmful_tick_on_a_protected_player_is_immune() {
    let _timed = Timed::start("sks_054_protected");
    // Skill 151: ten ticks of -1 ÷ 10, truncated to 0, one a second.
    let (skills, effects) = tables_with(
        "[[row]]\nid = 151\nname = \"test.periodic_zero\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n",
        "[[row]]\nskill = 151\norder = 0\nkind = \"over_time\"\nstatus = 21\ntotal = -1\nduration = 10\ninterval = 1\n",
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let peer = a.peer;
    land(&mut a.caster, 126, Some(peer), None).await;
    let mut casts = BTreeMap::new();
    for skill in [133, 143, 151] {
        casts.insert(land(&mut a.caster, skill, Some(peer), None).await.cast, skill);
    }
    a.command(Command::Protect(peer, true)).await;
    // A second on: the zero tick; two seconds on: one tick of each instance.
    a.tick(40).await;
    let mut ticks = BTreeMap::new();
    while ticks.len() < 3 {
        let effect = world_message(&mut a.caster, |message| match message {
            ServerMessage::SkillEffect(effect) => Some(effect),
            _ => None,
        })
        .await;
        let hit = &effect.entries[0];
        ticks.entry(casts[&effect.cast]).or_insert((hit.result, hit.hp));
    }
    assert_eq!(
        ticks.into_iter().collect::<Vec<_>>(),
        [
            (133, (SkillHitResult::Immune, 0)),
            (143, (SkillHitResult::Hit, 12)),
            (151, (SkillHitResult::Hit, 0)),
        ]
    );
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

/// SKS-067: a `script` effect harms when its rule takes hp or mp: a rule that takes only hp, and
/// then one that takes only mp, each cost the target what they take. A target the script kills
/// gains none of the mp it gives, as a spell heals only the living.
#[tokio::test]
async fn sks_067_a_script_that_takes_only_hp_or_only_mp_harms() {
    let _timed = Timed::start("sks_067_one_sided");
    let extras = ArenaExtras {
        rules: r#"
rules.signed_effect = function(caster)
    if caster.hp == 100 then return {hp = -9, mp = 0, statuses = {}, result = "hit"} end
    if caster.mp == 50 then return {hp = 0, mp = -3, statuses = {}, result = "hit"} end
    return {hp = -1000, mp = 3, statuses = {}, result = "hit"}
end
"#,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, Some(false), extras).await;
    let mut taken = Vec::new();
    for _ in 0..3 {
        let hit = &land(&mut a.caster, 207, None, None).await.entries[0];
        taken.push((hit.hp, hit.mp, hit.result));
    }
    assert_eq!(
        taken,
        [
            (-9, 0, SkillHitResult::Hit),
            (0, -3, SkillHitResult::Hit),
            (-91, 0, SkillHitResult::Hit)
        ]
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-053: a `spell` harms only when its `amount` is below 0. On a protected player a harmful
/// spell is `immune`, while a spell of amount 0 is a `hit` that changes nothing.
#[tokio::test]
async fn sks_053_a_spell_of_amount_0_is_not_harmful() {
    let _timed = Timed::start("sks_053_zero");
    let heal = "skill = 127\norder = 0\nkind = \"spell\"\namount = 999\n";
    let effects = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml")
    );
    assert!(effects.contains(heal));
    let effects = effects.replacen(heal, &heal.replace("999", "0"), 1);
    let mut a = Arena::configured(
        1,
        false,
        false,
        true,
        None,
        ArenaExtras {
            files: &[("tables/skill_effects.toml", &effects)],
            ..ArenaExtras::default()
        },
    )
    .await;
    a.command(Command::Protect(a.peer, true)).await;
    let mut landed = Vec::new();
    for skill in [126, 127] {
        let hit = &land(&mut a.caster, skill, Some(a.peer), None).await.entries[0];
        landed.push((skill, hit.result, hit.hp));
    }
    assert_eq!(
        landed,
        [(126, SkillHitResult::Immune, 0), (127, SkillHitResult::Hit, 0)]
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

/// Every message `bot` is sent up to a zone round trip (a `TargetHp` of `entity`), in order.
async fn sent_until_barrier(bot: &mut Bot, entity: EntityId) -> Vec<ServerMessage> {
    bot.target_hp(entity).unwrap();
    timeout(WATCHDOG, async {
        let mut seen = Vec::new();
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::TargetHp(reply) if reply.id == entity => return seen,
                message => seen.push(message),
            }
        }
    })
    .await
    .unwrap()
}

/// SRV-010A, SKS-064: the move reports a tick applies recheck the stealth pairs they change, as
/// every move does: a detector walking out of its `detect_range` (5 m) of a stealth holder sees
/// it fade (`EntityState` with `hidden`, then `EntityDespawn { out_of_range }` after the delay),
/// and the holder walking back into range is shown to it again (`EntitySpawn` with `hidden`).
#[tokio::test]
async fn srv_010a_sks_064_tick_moves_fade_and_reveal_a_stealth_holder_by_detect_range() {
    let _timed = Timed::start("srv_010a_stealth_moves");
    use cs_bot::proto::{EntityDespawnReason, MoveMode, entity_state_bits::HIDDEN};
    let mut a = Arena::wave_b(true).await;
    own_status(&mut a.caster, 217, a.owner).await;
    a.tick(6).await;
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

    // The observer (at x = 9, 3 m from the holder at x = 6) walks east, 0.2 m a tick, to 11.4.
    let mut seen = Vec::new();
    for step in 1..=12u16 {
        let x = 9.0 + 0.2 * f32::from(step);
        a.observer
            .move_input(super::super::input([x, 0.0, 4.0], step, MoveMode::Run))
            .unwrap();
        seen.extend(sent_until_barrier(&mut a.observer, a.npc).await);
        a.tick(1).await;
    }
    a.tick(8).await;
    seen.extend(sent_until_barrier(&mut a.observer, a.npc).await);
    let about_owner: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityState(state) if state.id == a.owner => {
                Some(("state", state.state & HIDDEN != 0))
            }
            ServerMessage::EntityDespawn(event) if event.id == a.owner => Some(("despawn", false)),
            ServerMessage::EntitySpawn(event) if event.id == a.owner => Some(("spawn", false)),
            _ => None,
        })
        .collect();
    assert_eq!(about_owner, [("state", true), ("despawn", false)], "{seen:?}");

    // The holder walks east to x = 6.6, within 5 m of the observer at 11.4.
    for step in 1..=3u16 {
        let x = 6.0 + 0.2 * f32::from(step);
        a.caster
            .move_input(super::super::input([x, 0.0, 4.0], step, MoveMode::Run))
            .unwrap();
        sent_until_barrier(&mut a.caster, a.npc).await;
        a.tick(1).await;
    }
    let seen = sent_until_barrier(&mut a.observer, a.npc).await;
    let shown: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntitySpawn(event) if event.id == a.owner => Some(event.state & HIDDEN != 0),
            _ => None,
        })
        .collect();
    assert_eq!(shown, [true], "{seen:?}");
    a.server.shutdown().await.unwrap();
}

/// SRV-010A, SKS-064: a tick's moves of a stealth holder still reach a player it is not hidden
/// from: a friend in range receives each of the holder's moves; only players the stealth hides
/// it from lose them.
#[tokio::test]
async fn srv_010a_sks_064_a_friend_receives_a_stealth_holders_tick_moves() {
    let _timed = Timed::start("srv_010a_stealth_friend_moves");
    use cs_bot::proto::MoveMode;
    let mut a = Arena::wave_b(false).await;
    own_status(&mut a.caster, 217, a.owner).await;
    sent_until_barrier(&mut a.observer, a.npc).await;
    for step in 1..=3u16 {
        let x = 6.0 + 0.2 * f32::from(step);
        a.caster
            .move_input(super::super::input([x, 0.0, 4.0], step, MoveMode::Run))
            .unwrap();
        sent_until_barrier(&mut a.caster, a.npc).await;
        a.tick(1).await;
    }
    let seen = sent_until_barrier(&mut a.observer, a.npc).await;
    let moves = seen
        .iter()
        .filter(|message| matches!(message, ServerMessage::EntityMove(movement) if movement.id == a.owner))
        .count();
    assert!(moves > 0, "{seen:?}");
    a.server.shutdown().await.unwrap();
}

/// SKS-064, SRV-010A: a stealth that ends shows its holder again to the players it was hidden
/// from: an observer that lost the holder (`EntityDespawn { out_of_range }`) is sent its
/// `EntitySpawn`, without the `hidden` bit, once the holder cancels the stealth.
#[tokio::test]
async fn srv_010a_sks_064_a_stealth_that_ends_shows_its_holder_to_those_it_hid_from() {
    let _timed = Timed::start("srv_010a_stealth_ends");
    use cs_bot::proto::{EntityDespawnReason, entity_state_bits::HIDDEN};
    let mut a = Arena::wave_b(true).await;
    let status = own_status(&mut a.caster, 217, a.owner).await;
    a.tick(6).await;
    let reason = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityDespawn(event) if event.id == a.owner => Some(event.reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, EntityDespawnReason::OutOfRange);
    a.caster.status_cancel(status.instance).unwrap();
    let shown = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntitySpawn(event) if event.id == a.owner => Some(event.state & HIDDEN),
        _ => None,
    })
    .await;
    assert_eq!(shown, 0);
    a.server.shutdown().await.unwrap();
}

/// SRV-010A: a timed tick reports the entity updates the zone queued for viewers since the tick
/// before (`fanout`), and splits its time by phase. A form's looks sent to the owner's observers
/// count, and so does a tick's move sent to each viewer.
#[tokio::test]
async fn srv_010a_a_timed_tick_counts_the_updates_queued_for_viewers() {
    let _timed = Timed::start("srv_010a_fanout");
    use cs_bot::proto::MoveMode;
    let mut a = Arena::wave_b(false).await;
    let timed = |reply: Reply| match reply {
        Reply::Phases(mut ticks) if ticks.len() == 1 => ticks.remove(0),
        other => panic!("{other:?}"),
    };
    timed(a.command(Command::AdvanceTicksTimed(1)).await);
    own_status(&mut a.caster, 214, a.owner).await;
    assert_eq!(form(&mut a.observer, a.owner).await, 5);
    let (_, looks) = timed(a.command(Command::AdvanceTicksTimed(1)).await);
    assert!(looks.fanout > 0, "{looks:?}");

    a.caster
        .move_input(super::super::input([6.2, 0.0, 4.0], 1, MoveMode::Run))
        .unwrap();
    sent_until_barrier(&mut a.caster, a.npc).await;
    let (_, moved) = timed(a.command(Command::AdvanceTicksTimed(1)).await);
    assert!(moved.fanout > 0, "{moved:?}");
    let phases = [
        moved.commands,
        moved.before_moves,
        moved.moves,
        moved.move_broadcast,
        moved.casts,
        moved.npcs,
        moved.after_npcs,
        moved.npc_move_broadcast,
    ];
    assert!(phases.iter().any(|phase| !phase.is_zero()), "{moved:?}");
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
                // The names of the creation tables below (GST-110).
                (
                    "strings/en/class.toml",
                    "'class.one' = 'One'\n'class.two' = 'Two'\n",
                ),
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

/// GM-002, T-GM-02 (Q-1779): an `immortal on` character keeps 1 hp against a skill's hit and
/// against damage over time, and is still hit by both: the spell of -100 hp on 86 hp leaves 1
/// (its entry shows the 85 hp taken), and the over-time ticks of -12 on 1 hp are hits that leave
/// it at 1, alive. Neither raises a `Death`.
#[tokio::test]
async fn t_gm_02_an_immortal_character_keeps_1_hp_against_skills_and_over_time() {
    let _timed = Timed::start("t_gm_02_immortal_skills");
    let mut a = Arena::with_effects(1, false, false, true).await;
    let warden = seed(
        &a.server.0,
        "Warden",
        GmLevel::GameMaster,
        placed([4.0, 0.0, 4.0]),
    )
    .await;
    let (mut gm, _, _) = join(&a.server.0, "Warden", warden).await;
    gm.gm_command("immortal on Observer").unwrap();
    let answer = world_message(&mut gm, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((answer.ok, answer.text.as_str()), (true, "Observer immortal on"));
    let peer = a.peer;
    let vitals = async |a: &Arena| match a.command(Command::PlayerVitals(peer)).await {
        Reply::PlayerVitals { hp, state, .. } => (hp, state & cs_bot::proto::entity_state_bits::DEAD),
        other => panic!("{other:?}"),
    };

    assert_eq!(
        land(&mut a.caster, 126, Some(peer), None).await.entries[0].hp,
        -14
    );
    let hit = land(&mut a.caster, 142, Some(peer), None).await;
    assert_eq!(
        (hit.entries[0].result, hit.entries[0].hp, hit.entries[0].hp_pct),
        (SkillHitResult::Hit, -85, 1)
    );
    assert_eq!(vitals(&a).await, (1, 0));

    let periodic = land(&mut a.caster, 133, Some(peer), None).await;
    a.tick(39).await;
    a.quiet_cast().await;
    a.tick(1).await;
    let tick = effect(&mut a.caster, periodic.cast).await;
    assert_eq!(
        (tick.entries[0].result, tick.entries[0].hp, tick.entries[0].hp_pct),
        (SkillHitResult::Hit, 0, 1)
    );
    a.tick(40).await;
    assert_eq!(vitals(&a).await, (1, 0));
    zone_barrier(&mut a.observer, peer, |message| {
        matches!(message, ServerMessage::Death(_))
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// Skills 960 to 963 hit `everyone` at any range: a `spell` of -7 (961) and three `strike`s.
const SKILL_HIT_SKILLS: &str = "[[row]]\nid = 960\nname = \"test.empty_strike\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n\
    [[row]]\nid = 961\nname = \"test.harm_spell\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n\
    [[row]]\nid = 962\nname = \"test.hurting_strike\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n\
    [[row]]\nid = 963\nname = \"test.stunning_strike\"\naim = \"target\"\naffects = \"everyone\"\nrange_mode = \"unlimited\"\n";
const SKILL_HIT_EFFECTS: &str = "[[row]]\nskill = 960\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n\
    [[row]]\nskill = 961\norder = 0\nkind = \"spell\"\namount = -7\nhit_mode = \"always\"\n\
    [[row]]\nskill = 962\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n\
    [[row]]\nskill = 963\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n";

/// ISV-040, SKS-052: a `strike` skill wears the target's worn `defence` items only when it takes
/// hp: a strike of 0 hp and a spell of 7 hp wear nothing, a strike of 5 hp wears the caster's
/// armour by the rule's loss (amount + 1), so the first wear the owner is told of leaves 94.
/// WLD-075: a strike skill whose `skill_damage` gives `stun` faints a live NPC it hits.
#[tokio::test]
async fn isv_040_sks_052_a_strike_skill_wears_defence_only_when_it_takes_hp_and_its_stun_faints_an_npc() {
    let _timed = Timed::start("isv_040_skill_wear");
    let skills = format!(
        "{}\n{}\n{}\n{SKILL_HIT_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
        include_str!("../../zone/skills_wave_b.toml"),
    );
    let effects = format!(
        "{}\n{}\n{}\n{SKILL_HIT_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
        include_str!("../../zone/skills_wave_b_rows.toml"),
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(false),
        ArenaExtras {
            rules: r#"
rules.skill_damage = function(caster, target, skill)
    local hp = if skill.id == 961 then 7 elseif skill.id == 962 then 5 elseif skill.id == 963 then 1 else 0
    local stun = if skill.id == 963 then 2 else 0
    return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = stun}
end
rules.wear_amount = function(event, c, item, amount)
    if event == "defence" then return amount + 1 end
    return 0
end
"#,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    for (skill, hp) in [(960, 0), (961, -7), (962, -5)] {
        let hit = land(&mut a.observer, skill, Some(owner), None).await;
        assert_eq!(hit.entries[0].hp, hp, "skill {skill}");
    }
    let update = world_message(&mut a.caster, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Wear => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.changes[0].inst.as_ref().unwrap().durability, 94);

    // Template 1 is an `object`, which never faints: a copy of template 3.
    let Reply::Spawned(npc) = a
        .command(Command::SpawnCopy {
            template: 3,
            at: GROUND,
        })
        .await
    else {
        unreachable!()
    };
    let hit = land(&mut a.caster, 963, Some(npc), None).await;
    assert_eq!(hit.entries[0].hp, -1, "{hit:?}");
    let brain = a.command(Command::InspectBrain(npc)).await;
    assert!(
        matches!(
            brain,
            Reply::Brain {
                state: "fainting",
                ..
            }
        ),
        "{brain:?}"
    );
    a.server.shutdown().await.unwrap();
}
