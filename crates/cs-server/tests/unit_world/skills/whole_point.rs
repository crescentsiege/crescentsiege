//! An aim point in whole metres (specs/47 SKS-050, Q-2570): with `skills.whole_point` the x and z
//! of a `SkillCast`'s point lose their fraction, toward 0, when the request is accepted, before
//! SKS-033's range test; the flight, the landing, the area and every message use that point.
//! Without it (the default) the point is used as sent.

use super::*;

/// Skills 951 and 952: instant ground skills with a 2 m and a 2.95 m range; 953: an instant
/// ground skill of unlimited range. Each lands a 1 m spell on the NPCs about its point.
const WHOLE_SKILLS: &str = "
[[row]]
id = 951
name = 'test.whole_near'
aim = 'ground'
affects = 'everyone'
range = 2.0

[[row]]
id = 952
name = 'test.whole_edge'
aim = 'ground'
affects = 'everyone'
range = 2.95

[[row]]
id = 953
name = 'test.whole_area'
aim = 'ground'
affects = 'everyone'
range_mode = 'unlimited'
";

/// The effects of [`WHOLE_SKILLS`].
const WHOLE_EFFECTS: &str = "
[[row]]
skill = 951
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
radius = 1
affects = 'npcs'

[[row]]
skill = 952
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
radius = 1
affects = 'npcs'

[[row]]
skill = 953
order = 0
kind = 'spell'
amount = -1
hit_mode = 'always'
radius = 1
affects = 'npcs'
";

/// The caster arena with [`WHOLE_SKILLS`], no range tolerance and `skills.whole_point = whole`.
async fn whole_arena(whole: bool) -> Arena {
    let skills = format!(
        "{}\n{}\n{WHOLE_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{WHOLE_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let settings = format!("range_tolerance = 0.0\nwhole_point = {whole}\n");
    Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            settings: &settings,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await
}

/// SKS-050 (Q-2570): with `skills.whole_point` the projectile of ground skill 7 (4 m/s) sent at
/// (-0.6, 0.4, 12.73) and at (-13.9, 0.25, 9.04) flies to, lands at and is shown to the caster and
/// the observer at (0, 0.4, 12) and (-13, 0.25, 9): x and z toward 0, y kept, and its flight
/// takes as long as one sent at the whole point. By default each is used as sent. Old code used
/// the sent point with the key on too.
#[tokio::test]
async fn sks_050_q_2570_a_whole_point_is_flown_landed_and_sent_without_its_fraction() {
    let _timed = Timed::start("sks_050_q_2570_whole_point_sent");
    for whole in [false, true] {
        let mut a = whole_arena(whole).await;
        for (sent, kept) in [
            ([-0.6, 0.4, 12.73], [0.0, 0.4, 12.0]),
            ([-13.9, 0.25, 9.04], [-13.0, 0.25, 9.0]),
        ] {
            let used = if whole { kept } else { sent };
            a.caster.skill_cast(request(7, None, Some(sent))).unwrap();
            let shot = fire(&mut a.caster, 7).await;
            assert_eq!(shot.point, Some(used), "whole {whole}: {shot:?}");
            let seen = fire(&mut a.observer, 7).await;
            assert_eq!((seen.cast, seen.point), (shot.cast, shot.point), "whole {whole}");
            assert!(shot.landing > 0.0, "{shot:?}");
            a.tick((f64::from(shot.landing) * 20.0).ceil() as u64 + 1).await;
            let landing = effect(&mut a.caster, shot.cast).await;
            assert_eq!(landing.point, Some(used), "whole {whole}: {landing:?}");
            assert_eq!(effect(&mut a.observer, shot.cast).await, landing);

            // The flight to the whole point sent as such takes the same time only with the key.
            a.caster.skill_cast(request(7, None, Some(kept))).unwrap();
            let exact = fire(&mut a.caster, 7).await;
            fire(&mut a.observer, 7).await;
            assert_eq!(
                (exact.landing - shot.landing).abs() < 1e-6,
                whole,
                "whole {whole}: {} against {}",
                exact.landing,
                shot.landing
            );
            a.tick((f64::from(exact.landing) * 20.0).ceil() as u64 + 1).await;
            effect(&mut a.caster, exact.cast).await;
            effect(&mut a.observer, exact.cast).await;
        }
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-050, SKS-033 (Q-2570): the range test measures the whole point. From the caster at
/// (6, 0, 4), with no tolerance or margin: (8.9, 0, 4) is 2.9 m away, out of skill 951's 2 m,
/// and (8, 0, 4) is 2 m, in it; (3.1, 0, 4) is 2.9 m, in skill 952's 2.95 m, and (3, 0, 4) is
/// 3 m, out of it. With the key the first is accepted and the second refused `too_far`; by
/// default the other way round. Old code refused the first and accepted the second with the key.
#[tokio::test]
async fn sks_050_q_2570_the_range_test_measures_the_whole_point() {
    let _timed = Timed::start("sks_050_q_2570_whole_point_range");
    for whole in [false, true] {
        let mut a = whole_arena(whole).await;
        for (skill, sent, within) in [(951, [8.9, 0.0, 4.0], whole), (952, [3.1, 0.0, 4.0], !whole)] {
            a.caster.skill_cast(request(skill, None, Some(sent))).unwrap();
            if within {
                let shot = fire(&mut a.caster, skill).await;
                let used = if whole { [sent[0].trunc(), 0.0, 4.0] } else { sent };
                assert_eq!(shot.point, Some(used), "whole {whole}: {shot:?}");
                effect(&mut a.caster, shot.cast).await;
            } else {
                let refusal = failed(&mut a.caster, SkillCode::TooFar).await;
                assert_eq!(refusal.skill, skill, "whole {whole}");
            }
        }
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-050 (Q-2570): the area lies about the whole point. Skill 953's 1 m area sent at
/// (11.8, 0, 4) hits, with the key, the monster at (10, 0, 4), 1 m from (11, 0, 4), and not its
/// copy at (12.6, 0, 4), 1.6 m from it; by default the copy, 0.8 m from the sent point, and not
/// the monster, 1.8 m from it. Old code hit the copy with the key too.
#[tokio::test]
async fn sks_050_q_2570_the_area_lies_about_the_whole_point() {
    let _timed = Timed::start("sks_050_q_2570_whole_point_area");
    for whole in [false, true] {
        let mut a = whole_arena(whole).await;
        let npc = a.npc;
        a.command(Command::MoveNpc(npc, [10.0, 0.0, 4.0])).await;
        let Reply::Spawned(copy) = a
            .command(Command::SpawnCopy {
                template: 1,
                at: [12.6, 0.0, 4.0],
            })
            .await
        else {
            unreachable!()
        };
        let area = land(&mut a.caster, 953, None, Some([11.8, 0.0, 4.0])).await;
        let hit: Vec<_> = area.entries.iter().map(|entry| entry.target).collect();
        let expected = if whole { npc } else { copy };
        assert_eq!(hit, [expected], "whole {whole}: {area:?}");
        let centre = if whole { [11.0, 0.0, 4.0] } else { [11.8, 0.0, 4.0] };
        assert_eq!(area.point, Some(centre), "whole {whole}");
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-050 (Q-2570): an item use's placed skill takes the whole point too. Item 9004 casts ground
/// skill 32; used at (10.7, 0.4, 5.6), its `SkillFire` to the caster and the observer and its
/// `SkillEffect` carry (10, 0.4, 5) with the key, and the point as sent by default. Old code
/// used the sent point with the key on too.
#[tokio::test]
async fn sks_050_q_2570_an_item_s_placed_skill_takes_the_whole_point() {
    let _timed = Timed::start("sks_050_q_2570_whole_point_item");
    for whole in [false, true] {
        let mut a = whole_arena(whole).await;
        let sent = [10.7, 0.4, 5.6];
        let used = if whole { [10.0, 0.4, 5.0] } else { sent };
        a.caster.use_item(use_item(3, 13, Some(sent))).unwrap();
        let shot = fire(&mut a.caster, 32).await;
        assert_eq!(
            (shot.item, shot.point, shot.seq),
            (Some(9004), Some(used), None),
            "whole {whole}"
        );
        let seen = fire(&mut a.observer, 32).await;
        assert_eq!((seen.cast, seen.point), (shot.cast, Some(used)), "whole {whole}");
        let landing = effect(&mut a.caster, shot.cast).await;
        assert_eq!(landing.point, Some(used), "whole {whole}");
        item_ok(&mut a.caster, 3).await;
        a.server.shutdown().await.unwrap();
    }
}
