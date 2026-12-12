//! REF-020A's start fields (Q-1726) seeded through the storage's own writers before the server
//! loads, as the capture replay seeds them, and the server's helpers that turn a start's values
//! into stored ones: the GM level (Q-1728: the higher of `hud.gm_level` and `controls.gm_level`),
//! the experience percent (Q-1728: HUD-032's bar), national points and the clan's type, points and
//! cloak.

use cs_storage::clans as db_clans;

use super::clans::{Social, seed_clan_with, seed_gm, seed_state};
use super::*;

const LEVELS: &str = "[[row]]\nlevel=1\nexperience=1000\n[[row]]\nlevel=2\nexperience=20000\n\
                      [[row]]\nlevel=3\nexperience=40000\n";

/// The rule grades a clan by its tier; tiers past `clans.grade_max` fall back to `clans.grades`.
const GRADE_RULE: &str = "return { clan_grade = function(clan) return clan.tier end }";

fn content(mode: &str) -> Content {
    Content::new()
        .part("social", "[clans]\ngrades=[{points=100,grade=2}]\n")
        .part("level", &format!("experience_mode = '{mode}'\n"))
        .file("tables/levels.toml", LEVELS)
        .file("tables/clan_tiers.toml", "[[row]]\nid=1\n[[row]]\nid=7\n")
        .file("tables/stats.toml", "[[row]]\nid=40\nkey='national_points'\n")
        .file("profile/rules/clan_grade.luau", GRADE_RULE)
}

/// REF-020A (Q-1726, Q-1728): a start's `gm = true` is the account's GM level, the higher of the
/// profile's `hud.gm_level` and `controls.gm_level` (the lowest level with both the GM view and the
/// GM controls; the replay computes it), `experience_percent` the experience
/// `ContentBundle::experience_at_percent` gives for the level, at which HUD-032's bar (⌊experience ×
/// 10,000 ÷ experience_next⌋ over the `SelfStats` the player enters with) shows the percent, per_level
/// and cumulative, `national_points` the saved war standing, sent as the `points.stat` stat, and
/// `[clan]` `type`, `points` and `cloak` the clan record's tier, points and cloak, written by
/// `Create` and `Change`; `cs_server::clans::seed_grade` gives the grade CSS-023 would (the rule
/// `clan_grade`, else `clans.grades`) and refuses a tier without a row. The player enters with
/// every seeded value.
#[tokio::test]
async fn ref_020a_start_fields_seed_through_public_storage_and_server_calls() {
    let _timed = Timed::start("ref_020a_start_seeds");
    let f = Social::launch(content("per_level"), &[("Alice", 1, 1)], |db, ids| {
        // `gm = true`: the higher of `hud.gm_level` (2) and `controls.gm_level` (1), checked below.
        seed_gm(db, "Alice", GmLevel::GameMaster);
        seed_state(db, ids[0], |state| {
            state.level = 2;
            state.experience = 5_000;
            state.standing.points = 4_321;
        });
        seed_clan_with(db, &ids[..1], "Seeded", |clan, _| {
            clan.tier = 7;
            clan.grade = 2;
            clan.points = 150;
            clan.cloak = 3;
            clan.cloak_colour = 0x0011_2233;
        });
    })
    .await;
    let bundle = f.server().content();
    let profile = &bundle.profile;
    let gm = profile
        .int("hud.gm_level")
        .unwrap()
        .max(profile.int("controls.gm_level").unwrap());
    assert_eq!(gm, i64::from(GmLevel::GameMaster.as_u8()));
    assert_eq!(bundle.experience_at_percent(2, 25.0), Some(5_000));
    assert_eq!(bundle.experience_at_percent(4, 25.0), None);
    assert_eq!(bundle.experience_at_percent(2, 101.0), None);

    let grade = |tier, points| {
        let mut clan = db_clans::Clan::new(1, "Graded".into(), f.ids[0], tier, 0, 0);
        clan.points = points;
        cs_server::clans::seed_grade(bundle, &clan, 1).unwrap()
    };
    // The rule's grade; past `grade_max` (5) the `clans.grades` row the points reach, else `grade_max`.
    assert_eq!(grade(1, 0), Some(1));
    assert_eq!(grade(7, 150), Some(2));
    assert_eq!(grade(7, 50), Some(5));
    assert_eq!(grade(9, 150), None);

    let (logged, (mut bot, _)) = f.world_session_as("Alice").await;
    assert_eq!(logged.gm_level, GmLevel::GameMaster.as_u8());
    let entered = bot.select_character(f.ids[0].0).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    let me = &entered.self_state;
    assert_eq!((me.level, me.experience, me.experience_next), (2, 5_000, 20_000));
    assert_eq!(hud_032_bar(me.experience, me.experience_next), 2_500);
    assert_eq!(
        me.stats.iter().find(|stat| stat.id == 40).map(|stat| stat.value),
        Some(4_321)
    );
    let tag = me.social.as_ref().unwrap().clan.as_ref().unwrap();
    assert_eq!(
        (tag.tier, tag.grade, tag.cloak, tag.cloak_colour),
        (7, 2, 3, 0x0011_2233)
    );
    let record = entry
        .social_events
        .iter()
        .find_map(|message| match message {
            ServerMessage::ClanInfo(info) => info.clan.clone(),
            _ => None,
        })
        .expect("the clan record at entry");
    assert_eq!(
        (record.tier, record.grade, record.points, record.cloak),
        (7, 2, 150, 3)
    );
    f.world.harness.shutdown().await.unwrap();

    // Cumulative: HUD-032's bar is the share of the level's row, not of the span from the row of the level
    // below (that would seed 1,000 + 62.5 % of 19,000 = 12,875).
    let f = Social::launch(content("cumulative"), &[("Bobby", 1, 1)], |db, ids| {
        seed_state(db, ids[0], |state| {
            state.level = 2;
            state.experience = 12_500;
        });
    })
    .await;
    assert_eq!(f.server().content().experience_at_percent(2, 62.5), Some(12_500));
    // Q-1730: a bar value below level 2's start (1,000) seeds the start; 2 % of 20,000 would be 400.
    assert_eq!(f.server().content().experience_at_percent(2, 2.0), Some(1_000));
    let (_, (mut bot, _)) = f.world_session_as("Bobby").await;
    let entered = bot.select_character(f.ids[0].0).await.unwrap();
    let me = &entered.self_state;
    assert_eq!((me.level, me.experience, me.experience_next), (2, 12_500, 20_000));
    assert_eq!(hud_032_bar(me.experience, me.experience_next), 6_250);
    f.world.harness.shutdown().await.unwrap();
}

/// HUD-032's experience bar: ⌊experience × 10,000 ÷ experience_next⌋, 0 when experience_next is 0.
fn hud_032_bar(experience: u64, next: u64) -> u64 {
    (u128::from(experience) * 10_000)
        .checked_div(u128::from(next))
        .map_or(0, |bar| bar.min(10_000) as u64)
}
