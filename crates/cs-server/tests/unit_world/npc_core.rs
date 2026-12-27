//! The zone's NPC core (specs/43 §3, §6; specs/47 §5; specs/4G): template columns as the NPC
//! takes them, its state and spawn messages, statuses, taunts and lost targets.

use cs_bot::proto::{AttackKind, AttackResult, EntityAction};

use super::npc::ai;
use super::*;

/// The rule script of the NPC fight tests: plain strikes 2 hp, ranged ones (action 17) 3.
const RULES: &str = include_str!("../zone/npc_fight.luau");

/// Two skills an NPC template may name (SKS-009): a single-target strike and a heal.
const SKILLS: &str = "
[[row]]
id = 102
name = 'test.single'
aim = 'target'
affects = 'enemies'
range_mode = 'reach'
cast_time = 0.01

[[row]]
id = 104
name = 'test.heal'
aim = 'friend_or_self'
affects = 'friends'
range = 5.0
";

/// The `EntityAction`s and `AttackResult`s of `npc` among `messages`.
fn acts_of(npc: EntityId, messages: Vec<ServerMessage>) -> (Vec<EntityAction>, Vec<AttackResult>) {
    let mut actions = Vec::new();
    let mut hits = Vec::new();
    for message in messages {
        match message {
            ServerMessage::AttackResult(hit) if hit.attacker == npc => hits.push(hit),
            ServerMessage::EntityAction(action) if action.id == npc => actions.push(action),
            _ => {}
        }
    }
    (actions, hits)
}

/// SVD-002, SKS-009: `cast_time` is the casting phase of a ranged attack only for templates that
/// name no skill. A ranged template without a `cast_skill` that names only a `heal_skill`, or only
/// a `special_skill`, still acts by the interim ranged action (WLD-073), but with no casting
/// phase: the hit resolves on the tick its cast is shown, while a skill-less one waits 0.3 s.
#[tokio::test]
async fn svd_002_sks_009_cast_time_is_used_only_by_templates_without_skills() {
    let _timed = Timed::start("svd_002_sks_009");
    let ranged = "aggression = 'aggressive'\nattack_style = 'ranged'\nattack_range = 8.0\nattack_interval = 0.6\ncast_time = 0.3\nsearch_range = 7.0\nflags = ['fight_in_range']";
    let content = ai()
        .part("npc", "cast_action = 17\nranged_reach = 1.5\n")
        .rules(RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (3, "nation = 2")]))
        .combat(&rows(&[
            (1, &format!("{ranged}\nheal_skill = 104")),
            (2, &format!("{ranged}\nspecial_skill = 102")),
            (3, ranged),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 10.0, 60.0), (3, 10.0, 110.0)]))
        .file("tables/skills.toml", SKILLS);
    let mut arena = Arena::start(
        content,
        &[
            player("Healed", 11.0, 10.0),
            player("Special", 11.0, 60.0),
            player("Plain", 11.0, 110.0),
        ],
    )
    .await;
    // Found at tick 2, fighting at 4, the cast shown at 6 (WLD-073's timeline).
    arena.tick(6).await;
    for (player, template) in [(0, 1), (1, 2)] {
        let npc = arena.npc(template).await;
        let (actions, hits) = acts_of(npc, arena.messages(player).await);
        assert_eq!(actions.len(), 1, "template {template}: {actions:?}");
        assert_eq!(
            hits.iter()
                .map(|hit| (hit.target, hit.kind, hit.damage))
                .collect::<Vec<_>>(),
            vec![(arena.ids[player], Some(AttackKind::Ranged), 3)],
            "template {template}"
        );
    }
    let plain = arena.npc(3).await;
    let (actions, hits) = acts_of(plain, arena.messages(2).await);
    assert_eq!((actions.len(), hits.len()), (1, 0));
    arena.tick(6).await;
    let (_, hits) = acts_of(plain, arena.messages(2).await);
    assert_eq!(hits.len(), 1);
    arena.stop().await;
}

/// WLD-066, WLD-067: a strike changes nothing in a dead NPC's targeting. A `passive_family` NPC
/// that a player's strike leaves alive calls its family, whose `passive` member takes the striker;
/// one that the strike kills (the rules deal template 3 its whole hp) calls no one.
#[tokio::test]
async fn wld_066_067_a_lethal_strike_calls_no_family() {
    let _timed = Timed::start("wld_066_067_lethal");
    const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        local hp = if target.template.id == 3 then target.hp_max else 1
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;
    let caller = |family: u16| {
        format!("aggression = 'passive_family'\nfamily = {family}\nsearch_range = 6.0\nchase_range = 10.0")
    };
    let helper = |family: u16| format!("aggression = 'passive'\nfamily = {family}");
    let content = ai()
        .part("npc", "corpse_time = 5.0\n")
        .rules(RULES)
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
        ]))
        .combat(&rows(&[
            (1, &caller(7)),
            (2, &helper(7)),
            (3, &caller(8)),
            (4, &helper(8)),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (2, 12.0, 10.0),
            (3, 10.0, 60.0),
            (4, 12.0, 60.0),
        ]));
    let arena = Arena::start(content, &[player("Near", 9.0, 10.0), player("Far", 9.0, 60.0)]).await;

    arena.strike(0, 1).await;
    assert_ne!(arena.vitals(1).await.hp, 0);
    assert_eq!(arena.brain(2).await.target, Some(arena.ids[0]));

    arena.strike(1, 3).await;
    assert_eq!(arena.vitals(3).await.hp, 0);
    assert_eq!(arena.brain(3).await.state, "dead");
    let helper = arena.brain(4).await;
    assert_eq!((helper.target, helper.state), (None, "standing"));
    arena.stop().await;
}

/// FMS-046, MSG-010: a guard whose kind's `stance` at summon is `hide` comes into play with the `hidden`
/// state bit, so its owner's `EntitySpawn` already carries it and no later `EntityState` has to
/// add it; a guard summoned at another stance spawns without it.
#[tokio::test]
async fn fms_046_msg_010_a_guard_summoned_at_hide_spawns_with_the_hidden_bit() {
    use cs_bot::proto::entity_state_bits::HIDDEN;
    let _timed = Timed::start("fms_046_hidden_spawn");
    let kinds = "[[row]]\nid = 1\nkey = 'test_lurker'\nrole = 'guard'\ntemplate = 9\nstances = ['hide', 'guard']\nstance = 'hide'\n\
                 [[row]]\nid = 2\nkey = 'test_sentry'\nrole = 'guard'\ntemplate = 9\nstances = ['guard', 'hide']\n";
    let content = ai()
        .file("tables/companion_kinds.toml", kinds)
        .templates(&rows(&[(9, "")]))
        .combat(&rows(&[(9, "aggression = 'peaceful'")]));
    let mut arena = Arena::start(
        content,
        &[player("Lurking", 10.0, 10.0), player("Watching", 40.0, 10.0)],
    )
    .await;
    // One guard for each owner.
    for (index, kind, hidden) in [(0, 1, HIDDEN), (1, 2, 0)] {
        let owner = arena.ids[index];
        arena.messages(index).await;
        let guard = match arena
            .command(Command::SummonGuard {
                owner,
                kind,
                at: [arena.entered[index].position[0] + 1.0, 0.0, 10.0],
            })
            .await
        {
            Some(Reply::Spawned(id)) => id,
            other => panic!("kind {kind}: {other:?}"),
        };
        let seen = arena.messages(index).await;
        let spawned: Vec<_> = seen
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntitySpawn(spawn) if spawn.id == guard => Some(spawn.state & HIDDEN),
                _ => None,
            })
            .collect();
        assert_eq!(spawned, [hidden], "kind {kind}: {seen:?}");
        let states: Vec<_> = seen
            .iter()
            .filter(|message| matches!(message, ServerMessage::EntityState(state) if state.id == guard))
            .collect();
        assert!(states.is_empty(), "kind {kind}: {states:?}");
    }
    arena.stop().await;
}

/// WLD-051: a square's "has players" flag counts only live players. With the NPCs' square holding
/// only a dead player, a standing NPC that is not a guard never searches, also after the refresh,
/// and leaves the live player in the next square alone.
#[tokio::test]
async fn wld_051_a_dead_player_does_not_flag_its_activity_square() {
    let _timed = Timed::start("wld_051_dead");
    let content = ai()
        .part("npc", "activity_region = 8.0\nactivity_refresh = 1.0\n")
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(
            1,
            "search_range = 16.0\nchase_range = 5.0\naggression = 'aggressive'",
        )]))
        .zone(&spawns(&[(1, 10.0, 10.0)]));
    // The NPC stands in square (1, 1). The live player is in square (0, 1), the dead one in (1, 1).
    let arena = Arena::start(
        content,
        &[player("Outside", 7.5, 10.0), player("Fallen", 13.0, 10.0).dead()],
    )
    .await;
    arena.tick(60).await;
    assert_eq!(arena.brain(1).await.target, None);
    arena.stop().await;
}

/// SKS-084, SKS-057: a status's mods act on an NPC: `move_speed` scales its walk, `attack_speed`
/// divides its attack interval and `cast_speed` its casting phase. Under one status of `move_speed`
/// 200 %, `attack_speed` 150 % and `cast_speed` 200 %: a path walker of `walk_speed` 1 m/s steps
/// 1 × 2 × 1.5 s = 3 m; a ranged caster of `attack_interval` 1 s and `cast_time` 0.4 s casts every
/// ⌈1 ÷ 1.5 × 20⌉ = 14 ticks and hits 0.4 ÷ 2 s = 4 ticks after each cast.
#[tokio::test]
async fn sks_084_057_a_status_scales_an_npcs_walk_attack_interval_and_casting_phase() {
    let _timed = Timed::start("sks_084_057_scales");
    let content = ai()
        .part("npc", "cast_action = 17\nranged_reach = 1.5\n")
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2\nwalk_speed = 1.0")]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'aggressive'\nattack_style = 'ranged'\nattack_range = 8.0\nattack_interval = 1.0\ncast_time = 0.4\nsearch_range = 7.0\nflags = ['fight_in_range']",
            ),
            (2, "aggression = 'peaceful'\nidle_time = 0.1"),
        ]))
        .zone(
            "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0

[[spawn]]
template = 2
position = [10.0, 0.0, 40.0]
heading = 0.0
move = 'path_loop'
path = [[10.0, 60.0], [10.0, 40.0]]
",
        )
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 201\nname = 'test.haste'\naim = 'target'\naffects = 'everyone'\nrange_mode = 'unlimited'\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 201\norder = 0\nkind = 'status'\nstatus = 1\nduration = -1\nmods = [{ value = 'move_speed', add = 0, percent = 200 }, { value = 'attack_speed', add = 0, percent = 150 }, { value = 'cast_speed', add = 0, percent = 200 }]\n",
        )
        .file("tables/statuses.toml", "[[row]]\nid = 1\nkey = 'haste'\n");
    let mut arena = Arena::start(
        content,
        &[player("Target", 11.0, 10.0), player("Watcher", 11.0, 40.0)],
    )
    .await;
    let (caster, walker) = (arena.npc(1).await, arena.npc(2).await);
    arena.land_status(0, 1, caster).await;
    arena.land_status(1, 2, walker).await;
    arena.messages(0).await;
    let start = arena.brain_of(walker).await.position;
    let (mut casts, mut hits, mut step) = (Vec::new(), Vec::new(), None);
    for tick in 1..=40u32 {
        arena.tick(1).await;
        for message in arena.messages(0).await {
            match message {
                ServerMessage::EntityAction(action) if action.id == caster => casts.push(tick),
                ServerMessage::AttackResult(hit) if hit.attacker == caster => hits.push(tick),
                _ => {}
            }
        }
        if step.is_none() {
            let at = arena.brain_of(walker).await.position;
            if at != start {
                step = Some(((at[0] - start[0]).powi(2) + (at[2] - start[2]).powi(2)).sqrt());
            }
        }
    }
    let step = step.expect("the walker took no step");
    assert!((step - 3.0).abs() < 0.01, "{step}");
    assert!(casts.len() >= 2, "{casts:?}");
    assert_eq!(casts[1] - casts[0], 14, "{casts:?}");
    assert_eq!(
        hits[..2],
        [casts[0] + 4, casts[1] + 4],
        "casts {casts:?}, hits {hits:?}"
    );
    arena.stop().await;
}

/// SKS-084 with WLD-052: a status without `stunned` leaves an NPC's state as it is. An NPC
/// ordered onto a player is `attacking` with delay 0; a status landing on it then keeps it
/// `attacking` on its target (only the end of a stun stands a fainting NPC up).
#[tokio::test]
async fn sks_084_wld_052_a_status_keeps_an_attacking_npc_attacking() {
    let _timed = Timed::start("sks_084_keeps_state");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 10.0, 10.0)]))
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 201\nname = 'test.mark'\naim = 'target'\naffects = 'everyone'\nrange_mode = 'unlimited'\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 201\norder = 0\nkind = 'status'\nstatus = 1\nduration = -1\n",
        )
        .file("tables/statuses.toml", "[[row]]\nid = 1\nkey = 'mark'\nvisible = true\n");
    let mut arena = Arena::start(content, &[player("Target", 14.0, 10.0)]).await;
    let (npc, target) = (arena.npc(1).await, arena.ids[0]);
    arena
        .apply(Command::OrderNpc {
            npc,
            target,
            leash: 30.0,
        })
        .await;
    let before = arena.brain_of(npc).await;
    assert_eq!(
        (before.state, before.target, before.delay),
        ("attacking", Some(target), 0)
    );
    arena.land_status(0, 1, npc).await;
    let after = arena.brain_of(npc).await;
    assert_eq!((after.state, after.target), ("attacking", Some(target)));
    arena.stop().await;
}

/// A status-landing skill (201) on any entity, with the status table `statuses`; `effect` is the
/// effect row's tail (status 1 and its duration and mods).
fn status_content(content: Content, effect: &str, statuses: &str) -> Content {
    content
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 201\nname = 'test.status'\naim = 'target'\naffects = 'everyone'\nrange_mode = 'unlimited'\n",
        )
        .file(
            "tables/skill_effects.toml",
            &format!("[[row]]\nskill = 201\norder = 0\nkind = 'status'\n{effect}\n"),
        )
        .file("tables/statuses.toml", statuses)
}

impl Arena {
    /// Player `player` lands skill 201 on `target` (request `seq`). The landing's `SkillEffect`
    /// may leave out a target the caster no longer sees (SKS-064), so any one ends the wait.
    async fn land_status(&mut self, player: usize, seq: u16, target: EntityId) {
        self.land_skill(player, seq, 201, target).await;
    }

    /// Player `player` lands `skill` on `target` (request `seq`), as `land_status` does.
    async fn land_skill(&mut self, player: usize, seq: u16, skill: u32, target: EntityId) {
        use cs_bot::proto::SkillCast;
        self.bots[player]
            .skill_cast(SkillCast {
                seq,
                skill,
                target: Some(target),
                point: None,
                power: None,
                status: None,
                familiar: None,
            })
            .unwrap();
        self.wait(player, |message| match message {
            ServerMessage::SkillEffect(_) => Some(()),
            ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => panic!("{failure:?}"),
            _ => None,
        })
        .await;
    }
}

/// SKS-084, WLD-075: a stunned NPC faints and stands (delay 0) when the stun ends, at that tick,
/// not at a later think pass. With think passes 1 s apart, a 0.5 s stun's NPC is `fainting`
/// during the stun and `standing` once it has ended.
#[tokio::test]
async fn sks_084_wld_075_a_stunned_npc_stands_when_the_stun_ends() {
    let _timed = Timed::start("sks_084_stun_ends");
    let content = status_content(
        ai().part("npc", "think_interval = 1.0\n")
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(1, "aggression = 'peaceful'")]))
            .zone(&spawns(&[(1, 10.0, 10.0)])),
        "status = 1\nduration = 0.5",
        "[[row]]\nid = 1\nkey = 'daze'\nstates = ['stunned']\n",
    );
    let mut arena = Arena::start(content, &[player("Caster", 14.0, 10.0)]).await;
    let npc = arena.npc(1).await;
    arena.land_status(0, 1, npc).await;
    let brain = arena.brain_of(npc).await;
    assert_eq!((brain.state, brain.delay), ("fainting", 0));
    arena.tick(8).await;
    assert_eq!(arena.brain_of(npc).await.state, "fainting");
    arena.tick(4).await;
    assert_eq!(arena.brain_of(npc).await.state, "standing");
    arena.stop().await;
}

/// SKS-084 with WLD-073: only `silenced` breaks an NPC's casting phase. A status without it that
/// lands on a ranged caster between its cast (`EntityAction`) and the strike 0.3 s later leaves
/// the strike to resolve on time.
#[tokio::test]
async fn sks_084_wld_073_a_status_without_silence_keeps_an_npcs_cast() {
    let _timed = Timed::start("sks_084_cast_kept");
    let content = status_content(
        ai().part("npc", "cast_action = 17\nranged_reach = 1.5\n")
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(
                1,
                "aggression = 'aggressive'\nattack_style = 'ranged'\nattack_range = 8.0\nattack_interval = 2.0\ncast_time = 0.3\nsearch_range = 7.0\nflags = ['fight_in_range']",
            )]))
            .zone(&spawns(&[(1, 10.0, 10.0)])),
        "status = 1\nduration = -1",
        "[[row]]\nid = 1\nkey = 'mark'\n",
    );
    let mut arena = Arena::start(content, &[player("Target", 11.0, 10.0)]).await;
    let npc = arena.npc(1).await;
    // Found at tick 2, fighting at 4, the cast shown at 6 (WLD-073's timeline).
    arena.tick(6).await;
    let (actions, hits) = acts_of(npc, arena.messages(0).await);
    assert_eq!((actions.len(), hits.len()), (1, 0));
    arena.land_status(0, 1, npc).await;
    arena.tick(6).await;
    let (_, hits) = acts_of(npc, arena.messages(0).await);
    assert_eq!(hits.len(), 1, "{hits:?}");
    arena.stop().await;
}

/// SKS-064 with WLD-061: an NPC whose NPC target takes `stealth` loses it at the landing, before
/// its next think pass.
#[tokio::test]
async fn sks_064_wld_061_an_npc_loses_an_npc_target_that_takes_stealth_at_once() {
    let _timed = Timed::start("sks_064_npc_target");
    let content = status_content(
        ai().templates(&rows(&[(1, "nation = 2"), (2, "nation = 1")]))
            .combat(&rows(&[
                (1, "aggression = 'peaceful'"),
                (2, "aggression = 'peaceful'"),
            ]))
            .zone(&spawns(&[(1, 10.0, 10.0), (2, 12.0, 10.0)])),
        "status = 1\nduration = -1",
        "[[row]]\nid = 1\nkey = 'veil'\nstates = ['stealth']\n",
    );
    let mut arena = Arena::start(content, &[player("Caster", 14.0, 10.0)]).await;
    let (chaser, quarry) = (arena.npc(1).await, arena.npc(2).await);
    arena
        .apply(Command::OrderNpc {
            npc: chaser,
            target: quarry,
            leash: 30.0,
        })
        .await;
    assert_eq!(arena.brain_of(chaser).await.target, Some(quarry));
    arena.land_status(0, 1, quarry).await;
    assert_eq!(arena.brain_of(chaser).await.target, None);
    arena.stop().await;
}

/// SKS-064 with WLD-061: an NPC holding `detect` keeps a stealthy target inside its
/// `detect_range` (5 m), and loses it at the move that takes it out of range.
#[tokio::test]
async fn sks_064_wld_061_a_detecting_npc_loses_its_target_when_it_moves_out_of_range() {
    let _timed = Timed::start("sks_064_detect_move");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 10.0, 10.0)]))
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 201\nname = 'test.veil'\naim = 'target'\naffects = 'everyone'\nrange_mode = 'unlimited'\n\n[[row]]\nid = 202\nname = 'test.sight'\naim = 'target'\naffects = 'everyone'\nrange_mode = 'unlimited'\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 201\norder = 0\nkind = 'status'\nstatus = 1\nduration = -1\n\n[[row]]\nskill = 202\norder = 0\nkind = 'status'\nstatus = 2\nduration = -1\n",
        )
        .file(
            "tables/statuses.toml",
            "[[row]]\nid = 1\nkey = 'veil'\nstates = ['stealth']\n\n[[row]]\nid = 2\nkey = 'sight'\nstates = ['detect']\ndetect_range = 5.0\n",
        );
    let mut arena = Arena::start(content, &[player("Hider", 11.0, 10.0)]).await;
    let (npc, hider) = (arena.npc(1).await, arena.ids[0]);
    arena
        .apply(Command::OrderNpc {
            npc,
            target: hider,
            leash: 30.0,
        })
        .await;
    arena.bots[0]
        .skill_cast(cs_bot::proto::SkillCast {
            seq: 1,
            skill: 202,
            target: Some(npc),
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    arena
        .wait(0, |message| match message {
            ServerMessage::SkillEffect(_) => Some(()),
            ServerMessage::SkillFailed(failure) => panic!("{failure:?}"),
            _ => None,
        })
        .await;
    arena.land_status(0, 2, hider).await;
    assert_eq!(arena.brain_of(npc).await.target, Some(hider));
    arena.apply(Command::MoveNpc(npc, [10.0, 0.0, 30.0])).await;
    assert_eq!(arena.brain_of(npc).await.target, None);
    arena.stop().await;
}

/// WLD-061: a death makes the NPCs chasing the dead give up on it, and only them. One NPC chases
/// a player and another chases a third NPC; when the third dies, the first keeps its target.
#[tokio::test]
async fn wld_061_a_death_makes_only_the_deads_chasers_give_up() {
    let _timed = Timed::start("wld_061_death_chasers");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (3, "nation = 1")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
            (3, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 20.0, 10.0), (3, 22.0, 10.0)]));
    let arena = Arena::start(content, &[player("Target", 12.0, 10.0)]).await;
    let (keeper, chaser, dead) = (arena.npc(1).await, arena.npc(2).await, arena.npc(3).await);
    let target = arena.ids[0];
    for (npc, target) in [(keeper, target), (chaser, dead)] {
        arena
            .apply(Command::OrderNpc {
                npc,
                target,
                leash: 30.0,
            })
            .await;
    }
    arena.apply(Command::Kill(dead)).await;
    assert_eq!(arena.brain_of(chaser).await.target, None);
    assert_eq!(arena.brain_of(keeper).await.target, Some(target));
    arena.stop().await;
}

/// SKS-058 with WLD-073: a `silenced` NPC starts no cast. A ranged NPC without a `cast_skill`
/// silenced before it finds its target still fights it (`fighting`, the target kept) but shows
/// no cast (`EntityAction`) and resolves no ranged strike while the silence lasts.
#[tokio::test]
async fn sks_058_wld_073_a_silenced_ranged_npc_starts_no_cast() {
    let _timed = Timed::start("sks_058_silenced_ranged");
    let content = status_content(
        ai().part("npc", "cast_action = 17\nranged_reach = 1.5\n")
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(
                1,
                "aggression = 'aggressive'\nattack_style = 'ranged'\nattack_range = 8.0\nattack_interval = 0.6\ncast_time = 0.3\nsearch_range = 7.0\nflags = ['fight_in_range']",
            )]))
            .zone(&spawns(&[(1, 10.0, 10.0)])),
        "status = 1\nduration = -1",
        "[[row]]\nid = 1\nkey = 'hush'\nstates = ['silenced']\n",
    );
    let mut arena = Arena::start(content, &[player("Target", 11.0, 10.0)]).await;
    let (npc, target) = (arena.npc(1).await, arena.ids[0]);
    arena.land_status(0, 1, npc).await;
    // Unsilenced, the cast is shown at tick 6 and strikes 0.3 s later (the test above).
    arena.tick(20).await;
    let (actions, hits) = acts_of(npc, arena.messages(0).await);
    assert_eq!((actions.len(), hits.len()), (0, 0), "{actions:?} {hits:?}");
    let brain = arena.brain_of(npc).await;
    assert_eq!((brain.state, brain.target), ("fighting", Some(target)));
    arena.stop().await;
}

/// SKS-058 with WLD-074: a `silenced` healer without a `heal_skill` starts no heal (its heal
/// shows `npc.heal_action` and lands after `cast_time`, a cast as WLD-073's ranged action is).
/// Beside an ally at 40 % it shows nothing while the silence lasts, and the ally's hp stays.
#[tokio::test]
async fn sks_058_wld_074_a_silenced_healer_without_a_heal_skill_does_not_heal() {
    let _timed = Timed::start("sks_058_silenced_healer");
    let content = status_content(
        ai().part("npc", "heal_action = 18\n")
            .rules(RULES)
            .templates(&rows(&[(1, "nation = 2\nrun_speed = 0.0"), (2, "nation = 2\nrun_speed = 0.0")]))
            .combat(&rows(&[
                (
                    1,
                    "aggression = 'peaceful'\nflags = ['healer']\nhp_max = 100\nidle_time = 0.1\ncast_time = 0.2\nattack_interval = 0.4\nattack_range = 3.0",
                ),
                (2, "aggression = 'peaceful'\nhp_max = 200"),
            ]))
            .zone(&spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0)])),
        "status = 1\nduration = -1",
        "[[row]]\nid = 1\nkey = 'hush'\nstates = ['silenced']\n",
    );
    let mut arena = Arena::start(content, &[player("Witness", 14.0, 10.0)]).await;
    let healer = arena.npc(1).await;
    arena.land_status(0, 1, healer).await;
    // The script takes 60 % of template 2: 80 of 200 hp left.
    arena.strike(0, 2).await;
    assert_eq!(arena.vitals(2).await.hp, 80);
    arena.messages(0).await;
    arena.tick(10).await;
    let (actions, _) = acts_of(healer, arena.messages(0).await);
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(arena.vitals(2).await.hp, 80);
    arena.stop().await;
}

/// The content of the silenced-fighter tests (WLD-072 with SKS-058, Q-2372): one aggressive NPC
/// per entry, 1 m from its own player and 50 m from the other pairs; `special_skill` 102 where
/// asked. The rule `npc_action` answers skill 102 for templates 1, 2 and 9, skill 105 (flagged
/// `usable_silenced`) for 5, and special 23 for 3, 4, 6 and 10, each with 1 s of extra delay.
/// Players land skill 201 (`silenced`), 202 (`disarmed`) or 203 (both) with `land_skill`.
fn silenced_fighters(npcs: &[(u32, bool)]) -> (Content, Vec<Player<'static>>) {
    let rules = RULES.replacen(
        "        if npc.template.id == 8 then",
        r#"        local id = npc.template.id
        if id == 1 or id == 2 or id == 9 then
            return {kind = "skill", skill = 102, area = false, extra_delay = 1.0}
        elseif id == 5 then
            return {kind = "skill", skill = 105, area = false, extra_delay = 1.0}
        elseif id == 3 or id == 4 or id == 6 or id == 10 then
            return {kind = "special", action = 23, area = false, extra_delay = 1.0}
        end
        if npc.template.id == 8 then"#,
        1,
    );
    assert_ne!(rules, RULES);
    let fighter = "aggression = 'aggressive'\nsearch_range = 2.0\nattack_range = 3.0\nattack_interval = 0.4";
    let templates: Vec<(u32, &str)> = npcs
        .iter()
        .map(|&(id, _)| (id, "nation = 2\nrun_speed = 0.0"))
        .collect();
    let combat: Vec<(u32, String)> = npcs
        .iter()
        .map(|&(id, special)| {
            let skill = if special { "\nspecial_skill = 102" } else { "" };
            (id, format!("{fighter}{skill}"))
        })
        .collect();
    let combat: Vec<(u32, &str)> = combat.iter().map(|(id, row)| (*id, row.as_str())).collect();
    let places: Vec<(u32, f32, f32)> = npcs
        .iter()
        .zip(0u8..)
        .map(|(&(id, _), i)| (id, 10.0 + 50.0 * f32::from(i / 3), 10.0 + 50.0 * f32::from(i % 3)))
        .collect();
    let players = places
        .iter()
        .zip(["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"])
        .map(|(&(_, x, z), name)| player(name, x + 1.0, z))
        .collect();
    let content = ai()
        .rules(&rules)
        .templates(&rows(&templates))
        .combat(&rows(&combat))
        .zone(&spawns(&places))
        .file(
            "tables/skills.toml",
            &format!(
                "{SKILLS}
[[row]]
id = 105
name = 'test.unhushed'
aim = 'target'
affects = 'enemies'
range_mode = 'reach'
cast_time = 0.01
flags = ['usable_silenced']

[[row]]
id = 201
name = 'test.hush'
aim = 'target'
affects = 'everyone'
range_mode = 'unlimited'

[[row]]
id = 202
name = 'test.bind'
aim = 'target'
affects = 'everyone'
range_mode = 'unlimited'

[[row]]
id = 203
name = 'test.hush_bind'
aim = 'target'
affects = 'everyone'
range_mode = 'unlimited'
"
            ),
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 201\norder = 0\nkind = 'status'\nstatus = 1\nduration = -1\n\n\
             [[row]]\nskill = 202\norder = 0\nkind = 'status'\nstatus = 2\nduration = -1\n\n\
             [[row]]\nskill = 203\norder = 0\nkind = 'status'\nstatus = 3\nduration = -1\n",
        )
        .file(
            "tables/statuses.toml",
            "[[row]]\nid = 1\nkey = 'hush'\nstates = ['silenced']\n\n\
             [[row]]\nid = 2\nkey = 'bind'\nstates = ['disarmed']\n\n\
             [[row]]\nid = 3\nkey = 'hush_bind'\nstates = ['silenced', 'disarmed']\n",
        );
    (content, players)
}

/// The `SkillCastStart` skills of `npc` among `messages`.
fn casts_of(npc: EntityId, messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillCastStart(start) if start.caster == npc => Some(start.skill),
            _ => None,
        })
        .collect()
}

/// WLD-072 with SKS-058 (Q-2372): a special and a skill are casts, so a `silenced` NPC whose
/// rule `npc_action` picks one strikes plainly in that round instead, at the plain strike's
/// delay (`attack_interval`, 8 ticks, without the answer's 1 s), and strikes again 8 ticks later:
/// it never skips the round. That holds for a skill (template 1) and for a legacy special, with
/// or without a `special_skill` (templates 3 and 6); unsilenced, the same answers cast the
/// skill (2) or show and resolve the special with its extra delay (4). A skill flagged
/// `usable_silenced` is still cast while silenced (5).
#[tokio::test]
async fn wld_072_sks_058_q_2372_a_silenced_npc_strikes_plainly_when_its_rule_picks_a_cast() {
    let _timed = Timed::start("wld_072_silenced_strikes");
    let (content, players) =
        silenced_fighters(&[(1, true), (2, true), (3, true), (4, true), (5, true), (6, false)]);
    let mut arena = Arena::start(content, &players).await;
    let order = [1, 2, 3, 4, 5, 6];
    for (i, template) in order.into_iter().enumerate() {
        if template != 2 && template != 4 {
            let npc = arena.npc(template).await;
            arena.land_skill(i, 1, 201, npc).await;
        }
    }
    for i in 0..order.len() {
        arena.messages(i).await;
    }
    // Found at tick 2, fighting at 4, the first action by 6 (wld_071's timeline).
    arena.tick(6).await;
    let mut first = Vec::new();
    for (i, template) in order.into_iter().enumerate() {
        let npc = arena.npc(template).await;
        let messages = arena.messages(i).await;
        let casts = casts_of(npc, &messages);
        let (actions, hits) = acts_of(npc, messages);
        let hits: Vec<_> = hits
            .iter()
            .map(|hit| (hit.target, hit.kind, hit.damage))
            .collect();
        first.push((template, casts, actions.len(), hits));
    }
    let ids = arena.ids.clone();
    let strike = |i: usize| (ids[i], Some(AttackKind::Strike), 2);
    assert_eq!(first[0], (1, vec![], 0, vec![strike(0)]));
    assert_eq!(
        (first[1].1.as_slice(), first[1].2),
        ([102].as_slice(), 0),
        "{:?}",
        first[1]
    );
    assert!(
        first[1].3.iter().all(|hit| hit.1 != Some(AttackKind::Strike)),
        "{:?}",
        first[1]
    );
    assert_eq!(first[2], (3, vec![], 0, vec![strike(2)]));
    assert_eq!((first[3].1.len(), first[3].2), (0, 1), "{:?}", first[3]);
    assert!(
        first[3].3.len() == 1 && first[3].3[0].1 == Some(AttackKind::Special),
        "{:?}",
        first[3]
    );
    assert_eq!(
        (first[4].1.as_slice(), first[4].2),
        ([105].as_slice(), 0),
        "{:?}",
        first[4]
    );
    assert!(
        first[4].3.iter().all(|hit| hit.1 != Some(AttackKind::Strike)),
        "{:?}",
        first[4]
    );
    assert_eq!(first[5], (6, vec![], 0, vec![strike(5)]));
    for template in [1, 3, 6] {
        let brain = arena.brain(template).await;
        assert_eq!((brain.state, brain.delay), ("fighting", 8), "template {template}");
    }
    assert_eq!(arena.brain(4).await.delay, 28);

    // The next plain strike comes one attack interval later.
    arena.tick(8).await;
    for (i, template) in [(0, 1), (2, 3), (5, 6)] {
        let npc = arena.npc(template).await;
        let (actions, hits) = acts_of(npc, arena.messages(i).await);
        let hits: Vec<_> = hits
            .iter()
            .map(|hit| (hit.target, hit.kind, hit.damage))
            .collect();
        assert_eq!((actions.len(), hits), (0, vec![strike(i)]), "template {template}");
    }
    arena.stop().await;
}

/// WLD-072 with SKS-058 (Q-2372): `disarmed` still means no strikes. A disarmed NPC whose rule
/// picks a legacy special (template 10), or a silenced and disarmed one whose rule picks a skill
/// (9), neither strikes nor shows nor casts anything, and keeps the plain strike's delay.
#[tokio::test]
async fn wld_072_sks_058_q_2372_a_disarmed_npc_does_not_strike_whatever_its_rule_picks() {
    let _timed = Timed::start("wld_072_disarmed");
    let (content, players) = silenced_fighters(&[(9, true), (10, true)]);
    let mut arena = Arena::start(content, &players).await;
    for (i, template, skill) in [(0, 9, 203), (1, 10, 202)] {
        let npc = arena.npc(template).await;
        arena.land_skill(i, 1, skill, npc).await;
        arena.messages(i).await;
    }
    arena.tick(14).await;
    for (i, template) in [(0, 9), (1, 10)] {
        let npc = arena.npc(template).await;
        let messages = arena.messages(i).await;
        assert_eq!(casts_of(npc, &messages), Vec::<u32>::new(), "template {template}");
        let (actions, hits) = acts_of(npc, messages);
        assert_eq!(
            (actions.len(), hits.len()),
            (0, 0),
            "template {template}: {actions:?} {hits:?}"
        );
        let brain = arena.brain(template).await;
        assert_eq!(
            (brain.state, brain.target, brain.delay),
            ("fighting", Some(arena.ids[i]), 8),
            "template {template}"
        );
    }
    arena.stop().await;
}

/// WLD-072 (Q-2382): the rule `npc_action` chooses only before a strike against a player. Every
/// NPC here has a `special_skill` (102), and the rule, which counts its calls per template,
/// always answers a skill (templates 1, 5 and 7: skill 102) or a special (3 and 6: special 23,
/// 1 s of extra delay); a plain strike deals 2 hp plus 10 per call so far. The guards 1 and 3
/// fighting NPC targets strike plainly, 2 hp each time, at the plain delay (`attack_interval`, 8
/// ticks): the rule is never called and nothing is cast or shown. A disarmed guard (7) neither
/// strikes nor casts at its NPC target. The same templates against a player (5 and 6) still cast
/// the skill or show and resolve the special with its extra delay.
#[tokio::test]
async fn wld_072_q_2382_an_npc_target_gets_plain_strikes_without_npc_action() {
    let _timed = Timed::start("wld_072_q_2382");
    let rules = r#"
local calls = {}
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target, action)
        local hp = 0
        if attacker.kind ~= "player" then
            if action.kind == "strike" then
                hp = 2 + 10 * (calls[attacker.template.id] or 0)
            elseif action.kind == "special" then
                hp = 4
            end
        end
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    npc_action = function(npc, target, rng)
        local id = npc.template.id
        calls[id] = (calls[id] or 0) + 1
        if id == 3 or id == 6 then
            return {kind = "special", action = 23, area = false, extra_delay = 1.0}
        end
        return {kind = "skill", skill = 102, area = false, extra_delay = 1.0}
    end,
}
"#;
    let guard = "aggression = 'aggressive'\nattack_range = 3.0\nsearch_range = 4.0\nattack_interval = 0.4\nflags = ['guard', 'ignore_players']\nspecial_skill = 102";
    let fighter = "aggression = 'aggressive'\nsearch_range = 2.0\nattack_range = 3.0\nattack_interval = 0.4\nspecial_skill = 102";
    let opponent = "aggression = 'peaceful'";
    let still = "nation = 2\nrun_speed = 0.0";
    let foe = "nation = 1\nrun_speed = 0.0";
    let content = ai()
        .rules(rules)
        .templates(&rows(&[
            (1, still),
            (3, still),
            (7, still),
            (5, still),
            (6, still),
            (11, foe),
            (13, foe),
            (17, foe),
        ]))
        .combat(&rows(&[
            (1, guard),
            (3, guard),
            (7, guard),
            (5, fighter),
            (6, fighter),
            (11, opponent),
            (13, opponent),
            (17, opponent),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (11, 11.0, 10.0),
            (3, 10.0, 60.0),
            (13, 11.0, 60.0),
            (7, 10.0, 110.0),
            (17, 11.0, 110.0),
            (5, 60.0, 10.0),
            (6, 60.0, 60.0),
        ]))
        .file(
            "tables/skills.toml",
            &format!(
                "{SKILLS}
[[row]]
id = 202
name = 'test.bind'
aim = 'target'
affects = 'everyone'
range_mode = 'unlimited'
"
            ),
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 202\norder = 0\nkind = 'status'\nstatus = 2\nduration = -1\n",
        )
        .file(
            "tables/statuses.toml",
            "[[row]]\nid = 2\nkey = 'bind'\nstates = ['disarmed']\n",
        );
    let mut arena = Arena::start(
        content,
        &[
            player("Alpha", 9.0, 10.0),
            player("Bravo", 9.0, 60.0),
            player("Charlie", 9.0, 110.0),
            player("Delta", 61.0, 10.0),
            player("Echo", 61.0, 60.0),
        ],
    )
    .await;
    let bound = arena.npc(7).await;
    arena.land_skill(2, 1, 202, bound).await;
    for i in 0..5 {
        arena.messages(i).await;
    }
    // Found at tick 2, fighting at 4, the first action by 6 (wld_071's timeline).
    arena.tick(6).await;
    let mut seen = Vec::new();
    for (i, template) in [(0, 1), (1, 3), (2, 7), (3, 5), (4, 6)] {
        let npc = arena.npc(template).await;
        let messages = arena.messages(i).await;
        let casts = casts_of(npc, &messages);
        let (actions, hits) = acts_of(npc, messages);
        let hits: Vec<_> = hits
            .iter()
            .map(|hit| (hit.target, hit.kind, hit.damage))
            .collect();
        seen.push((template, casts, actions.len(), hits));
    }
    let npcs = arena.npcs.clone();
    let plain = |template| (npcs[&template], Some(AttackKind::Strike), 2);
    assert_eq!(seen[0], (1, vec![], 0, vec![plain(11)]));
    assert_eq!(seen[1], (3, vec![], 0, vec![plain(13)]));
    assert_eq!(seen[2], (7, vec![], 0, vec![]));
    assert_eq!(arena.brain(7).await.target, Some(arena.npcs[&17]));
    assert_eq!(
        (seen[3].1.as_slice(), seen[3].2),
        ([102].as_slice(), 0),
        "{:?}",
        seen[3]
    );
    assert!(
        seen[3].3.iter().all(|hit| hit.1 != Some(AttackKind::Strike)),
        "{:?}",
        seen[3]
    );
    assert_eq!(
        (seen[4].1.len(), seen[4].2, seen[4].3.clone()),
        (0, 1, vec![(arena.ids[4], Some(AttackKind::Special), 4)])
    );
    for template in [1, 3, 7] {
        let brain = arena.brain(template).await;
        assert_eq!((brain.state, brain.delay), ("fighting", 8), "template {template}");
    }
    assert_eq!(arena.brain(6).await.delay, 28);

    // One attack interval later the guards strike plainly again, and the rule is still uncalled.
    arena.tick(8).await;
    for (i, template, opponent) in [(0, 1, 11), (1, 3, 13)] {
        let npc = arena.npc(template).await;
        let messages = arena.messages(i).await;
        assert_eq!(casts_of(npc, &messages), Vec::<u32>::new(), "template {template}");
        let (actions, hits) = acts_of(npc, messages);
        let hits: Vec<_> = hits
            .iter()
            .map(|hit| (hit.target, hit.kind, hit.damage))
            .collect();
        assert_eq!(
            (actions.len(), hits),
            (0, vec![plain(opponent)]),
            "template {template}"
        );
    }
    arena.stop().await;
}
