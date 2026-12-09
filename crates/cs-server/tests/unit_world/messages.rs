//! Scenario tests of specs/32 for the skills range on the running server: who is sent which cast
//! message, with which fields and in which order (T-MSG-16), which `SkillEffect` entries each
//! receiver gets, and when `EntityStatuses` is sent (T-MSG-17).

use std::collections::BTreeSet;

use cs_bot::proto::{SkillCast, SkillEffect};

use super::*;

/// Skills: 1 an instant ground blast hitting NPCs within 5 m of the point; 2 a targeted cast
/// with a 0.5 s cast time and a 2 s cooldown; 3 an instant targeted cast with a 1 s cooldown; 4 a
/// self cast that applies the visible status 1.
const SKILLS: &str = "
[[row]]
id = 1
name = 'test.blast'
aim = 'ground'
affects = 'everyone'
range_mode = 'unlimited'
[[row]]
id = 2
name = 'test.charged'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cast_time = 0.5
cooldown = 2
[[row]]
id = 3
name = 'test.quick'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cooldown = 1
[[row]]
id = 4
name = 'test.mark'
aim = 'self'
affects = 'self'
";

const EFFECTS: &str = "
[[row]]
skill = 1
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
radius = 5
affects = 'npcs'
[[row]]
skill = 2
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
[[row]]
skill = 3
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
[[row]]
skill = 4
order = 0
kind = 'status'
status = 1
duration = -1
";

/// Two peaceful nation-2 NPCs, A (template 1) at x = 12 and B (template 2) at x = 20, with
/// 8 m interest regions seen one region away: a player at x < 8 knows A and not B, one at
/// 8 ≤ x < 16 knows both, one at 24 ≤ x < 32 knows B and not A.
fn content() -> Content {
    Content::new()
        .part("interest", "region_size = 8.0\nradius = 1\n")
        .part("skills", "global_cooldown = 0.0\n")
        .file("tables/skills.toml", SKILLS)
        .file("tables/skill_effects.toml", EFFECTS)
        .file(
            "tables/statuses.toml",
            "[[row]]\nid = 1\nkey = 'mark'\nvisible = true\n",
        )
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2")]))
        .combat(&rows(&[
            (1, "hp_max = 1000\naggression = 'peaceful'"),
            (2, "hp_max = 1000\naggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 12.0, 4.0), (2, 20.0, 4.0)]))
}

fn cast(
    arena: &Arena,
    player: usize,
    seq: u16,
    skill: u32,
    target: Option<EntityId>,
    point: Option<[f32; 3]>,
) {
    arena.bots[player]
        .skill_cast(SkillCast {
            seq,
            skill,
            target,
            point,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
}

/// The cast messages of `messages`, in order.
fn casts(messages: Vec<ServerMessage>) -> Vec<ServerMessage> {
    messages
        .into_iter()
        .filter(|message| {
            matches!(
                message,
                ServerMessage::SkillCastStart(_)
                    | ServerMessage::SkillFire(_)
                    | ServerMessage::SkillEffect(_)
                    | ServerMessage::SkillFailed(_)
                    | ServerMessage::SkillInterrupted(_)
            )
        })
        .collect()
}

/// T-MSG-16 (the note "Who receives what", "Order", "seq"): with two clients, a cast with a cast
/// time gives the caster `SkillCastStart` with `seq`, then at fire `SkillFire` with `cooldown`,
/// then `SkillEffect`; the other client gets the same three without `seq` and `cooldown`. An
/// instant cast gives the caster `SkillFire` with `seq` (no `SkillCastStart`), then `SkillEffect`
/// in the same tick: both arrive with no tick stepped after the request.
#[tokio::test]
async fn t_msg_16_cast_messages_order_and_own_copy_fields_for_two_clients() {
    let _timed = Timed::start("t_msg_16");
    let mut a = Arena::start(
        content(),
        &[player("Caster", 4.0, 4.0), player("Near", 10.0, 6.0)],
    )
    .await;
    let npc = a.npc(1).await;
    let caster = a.ids[0];

    // A cast time: the start now, the fire and the landing after 0.5 s.
    cast(&a, 0, 21, 2, Some(npc), None);
    let own = casts(a.messages(0).await);
    let other = casts(a.messages(1).await);
    let [ServerMessage::SkillCastStart(start)] = own.as_slice() else {
        panic!("{own:?}");
    };
    assert_eq!(
        (
            start.caster,
            start.skill,
            start.target,
            start.seq,
            start.cast_time
        ),
        (caster, 2, Some(npc), Some(21), 0.5)
    );
    assert_eq!(
        other,
        [ServerMessage::SkillCastStart(cs_bot::proto::SkillCastStart {
            seq: None,
            ..start.clone()
        })]
    );
    a.tick(HZ).await;
    let own = casts(a.messages(0).await);
    let other = casts(a.messages(1).await);
    let [ServerMessage::SkillFire(fire), ServerMessage::SkillEffect(effect)] = own.as_slice() else {
        panic!("{own:?}");
    };
    assert_eq!(
        (fire.cast, fire.seq, fire.cooldown, fire.landing),
        (start.cast, None, Some(2.0), 0.0)
    );
    assert_eq!((effect.cast, effect.caster), (start.cast, Some(caster)));
    assert_eq!(
        effect.entries.iter().map(|hit| hit.target).collect::<Vec<_>>(),
        [npc]
    );
    assert_eq!(
        other,
        [
            ServerMessage::SkillFire(cs_bot::proto::SkillFire {
                seq: None,
                cooldown: None,
                ..fire.clone()
            }),
            ServerMessage::SkillEffect(effect.clone()),
        ]
    );

    // Instant: `SkillFire` with `seq` and `SkillEffect`, with no tick in between.
    cast(&a, 0, 22, 3, Some(npc), None);
    let own = casts(a.messages(0).await);
    let other = casts(a.messages(1).await);
    let [ServerMessage::SkillFire(fire), ServerMessage::SkillEffect(effect)] = own.as_slice() else {
        panic!("{own:?}");
    };
    assert_eq!(
        (fire.skill, fire.seq, fire.cooldown, fire.landing),
        (3, Some(22), Some(1.0), 0.0)
    );
    assert_eq!(effect.cast, fire.cast);
    assert_eq!(
        other,
        [
            ServerMessage::SkillFire(cs_bot::proto::SkillFire {
                seq: None,
                cooldown: None,
                ..fire.clone()
            }),
            ServerMessage::SkillEffect(effect.clone()),
        ]
    );
    a.stop().await;
}

/// The entity ids that `entry` was sent spawns of.
fn known(entry: &ZoneEntry) -> BTreeSet<EntityId> {
    entry.entities.iter().map(|spawn| spawn.id).collect()
}

/// The one `SkillEffect` of `messages`.
fn effect_of(messages: Vec<ServerMessage>) -> SkillEffect {
    let effects: Vec<_> = messages
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::SkillEffect(effect) => Some(effect),
            _ => None,
        })
        .collect();
    let [effect] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    effect.clone()
}

fn targets(effect: &SkillEffect) -> BTreeSet<EntityId> {
    effect.entries.iter().map(|hit| hit.target).collect()
}

fn own_statuses(messages: &[ServerMessage], id: EntityId) -> bool {
    messages
        .iter()
        .any(|message| matches!(message, ServerMessage::EntityStatuses(statuses) if statuses.id == id))
}

/// T-MSG-17 (the note "Who receives what"): each copy of a `SkillEffect` carries only the entries
/// for entities its receiver knows, and `caster` only when the receiver knows the caster.
/// `EntityStatuses` with a visible status follows the entity's `EntitySpawn` for a player who
/// comes into view, goes to its viewers when it changes, and is never sent to the entity's own
/// player.
#[tokio::test]
async fn t_msg_17_effect_entries_per_receiver_and_entity_statuses_after_the_spawn() {
    let _timed = Timed::start("t_msg_17");
    let mut a = Arena::start(
        content(),
        &[
            player("Caster", 4.0, 4.0),
            player("Near", 10.0, 6.0),
            player("Far", 28.0, 4.0).gm(),
        ],
    )
    .await;
    let near_npc = a.spawned(1).await.0;
    let far_npc = a.spawned(2).await.0;
    let [caster, near, far] = [a.ids[0], a.ids[1], a.ids[2]];
    assert!(known(&a.entries[0]).contains(&near_npc) && !known(&a.entries[0]).contains(&far_npc));
    assert!(known(&a.entries[1]).is_superset(&BTreeSet::from([caster, near_npc, far_npc])));
    let far_knows = known(&a.entries[2]);
    assert!(far_knows.contains(&far_npc) && !far_knows.contains(&near_npc) && !far_knows.contains(&caster));

    // A blast between the two NPCs hits both.
    cast(&a, 0, 31, 1, None, Some([16.0, 0.0, 4.0]));
    let own = effect_of(a.messages(0).await);
    let near_copy = effect_of(a.messages(1).await);
    let far_copy = effect_of(a.messages(2).await);
    assert_eq!(targets(&near_copy), BTreeSet::from([near_npc, far_npc]));
    assert_eq!(near_copy.caster, Some(caster));
    assert_eq!(targets(&own), BTreeSet::from([near_npc]));
    assert_eq!(own.caster, Some(caster));
    assert_eq!(targets(&far_copy), BTreeSet::from([far_npc]));
    assert_eq!(far_copy.caster, None);
    for copy in [&own, &far_copy] {
        assert_eq!(
            (copy.cast, copy.skill, copy.point),
            (near_copy.cast, 1, near_copy.point)
        );
    }

    // A visible status on the caster: its viewer is sent the list, the caster is not.
    cast(&a, 0, 32, 4, None, None);
    let own = a.messages(0).await;
    assert!(
        own.iter()
            .any(|message| matches!(message, ServerMessage::StatusUpdate(update) if update.set.len() == 1)),
        "{own:?}"
    );
    assert!(!own_statuses(&own, caster), "{own:?}");
    let seen = a.messages(1).await;
    let statuses: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityStatuses(statuses) => Some(statuses.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        statuses,
        [cs_bot::proto::EntityStatuses {
            id: caster,
            statuses: vec![cs_bot::proto::EntityStatus {
                status: 1,
                skill: Some(4),
            }],
        }]
    );
    assert!(!own_statuses(&a.messages(2).await, caster));

    // A player who comes into view gets the caster's spawn and then its statuses; one without
    // a status gets no list, and nobody is sent its own.
    a.bots[2].gm_command("goto 1 8 4").unwrap();
    let mut arrived = Vec::new();
    let moved = a
        .wait(2, |message| match message {
            ServerMessage::GmResult(result) => Some(result),
            ServerMessage::ServerClock(_) => None,
            other => {
                arrived.push(other);
                None
            }
        })
        .await;
    assert!(moved.ok, "{moved:?}");
    arrived.extend(a.messages(2).await);
    let spawned = arrived
        .iter()
        .position(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == caster))
        .unwrap_or_else(|| panic!("{arrived:?}"));
    assert!(
        matches!(&arrived[spawned + 1], ServerMessage::EntityStatuses(statuses)
            if statuses.id == caster && statuses.statuses.len() == 1),
        "{arrived:?}"
    );
    assert!(!own_statuses(&arrived, far));
    assert!(!own_statuses(&arrived, near));
    let own = a.messages(0).await;
    assert!(
        own.iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == far)),
        "{own:?}"
    );
    assert!(!own_statuses(&own, caster), "{own:?}");
    assert!(!own_statuses(&own, far), "{own:?}");
    a.stop().await;
}
