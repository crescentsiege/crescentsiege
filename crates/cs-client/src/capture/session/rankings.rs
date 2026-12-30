//! REF-030 replay start rank marks (Q-1035, Q-1987) and the ranking snapshots stored for them.

use std::collections::{BTreeMap, BTreeSet};

use cs_engine::assets::Result;
use cs_formats::table::Value;
use cs_profile::ProfileValue;
use cs_server::content::ContentBundle;
use cs_storage::{
    Character, SqliteStorage, Storage,
    clans::{Clan, Request, Response},
    rankings::Snapshot,
    world::{WorldRequest, WorldResponse},
};

use crate::m11::clan::{records, uint_field};

struct MarkRule {
    ranking: u8,
    from: u16,
    to: u16,
    mark: u16,
}

impl MarkRule {
    fn for_nation(row: &ProfileValue, nation: u8) -> Option<Self> {
        let field = |key| uint_field(Some(row), key);
        let rule_nation = field("nation")?;
        if rule_nation != 0 && rule_nation != u32::from(nation) {
            return None;
        }
        Some(Self {
            ranking: field("ranking")?.try_into().ok()?,
            from: field("from")?.try_into().ok()?,
            to: field("to")?.try_into().ok()?,
            mark: field("mark")?.try_into().ok()?,
        })
    }
}

/// The start's `rank_mark` and the ranking whose `rankings.marks` row gives it, which the running server takes as
/// the character's tag mark (`seed_rank_mark_for_test`).
#[derive(Clone, Copy, Debug)]
pub(super) struct SeededMark {
    pub(super) ranking: u8,
    pub(super) mark: u16,
}

/// REF-030 (Q-1035, Q-1987): checks the start's `rank_mark` against the profile and picks the first
/// `rankings.marks` row that gives it for the character's nation and clan membership. No stored list places the
/// character: a GM or a character below the ranking's `min_score` is never listed (CSS-090), so the ranking's
/// pages and the board (WAR-075) show only what the server computes; the server holds the mark itself.
pub(super) fn seed(
    storage: &SqliteStorage,
    content: &ContentBundle,
    player: &Character,
    clan: Option<&Clan>,
    mark: u16,
    now: i64,
) -> Result<SeededMark> {
    let profile = &content.profile;
    if !records(profile, "rankings.mark_textures")
        .any(|row| uint_field(Some(row), "mark") == Some(u32::from(mark)))
    {
        return Err(format!(
            "session.start.character.rank_mark {mark} is missing from rankings.mark_textures"
        )
        .into());
    }
    if mark == 0 {
        return Err("session.start.character.rank_mark 0 is reserved for no mark".into());
    }

    let rules: Vec<_> = records(profile, "rankings.marks")
        .filter_map(|row| MarkRule::for_nation(row, player.nation))
        .collect();
    let definition = |ranking| content.tables.get("rankings")?.get(u32::from(ranking));
    let placement = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.mark == mark)
        .find_map(|(index, rule)| {
            let definition = definition(rule.ranking)?;
            let subject = match definition.get("subject") {
                Some(Value::Str(name) | Value::Enum { name, .. }) => name,
                _ => "",
            };
            if matches!(subject, "clan" | "clan_member") && clan.is_none() {
                return None;
            }
            let size = match definition.get("size") {
                Some(Value::UInt(value)) => value as u16,
                _ => 100,
            };
            // A place of the row that no earlier row of the same ranking claims.
            let free = (rule.from..=rule.to.min(size)).any(|place| {
                rules.iter().take(index).all(|earlier| {
                    earlier.ranking != rule.ranking || !(earlier.from..=earlier.to).contains(&place)
                })
            });
            free.then_some((index, rule.ranking))
        });
    let Some((index, ranking)) = placement else {
        return Err(format!(
            "session.start.character.rank_mark {mark}: no rankings.marks row can produce it for nation {} with the session's clan membership",
            player.nation
        )
        .into());
    };

    // The rankings of the chosen row and of earlier rows that the server computes at start-up are stored empty,
    // computed now: a start-up computation of the chosen one would end the seeded mark (CSS-095), and the earlier
    // ones list no one before entry, as with the list seed this replaces.
    let at_start: BTreeSet<_> = rules
        .iter()
        .take(index)
        .filter(|rule| rule.ranking != ranking && rule.mark != mark)
        .map(|rule| rule.ranking)
        .chain([ranking])
        .filter(|&ranking| {
            definition(ranking).is_some_and(|definition| {
                definition.get("every") != Some(Value::UInt(0))
                    && definition.get("at_midnight") != Some(Value::Bool(true))
            })
        })
        .collect();
    for other in at_start {
        commit(storage, player.world, other, now)?;
    }
    Ok(SeededMark { ranking, mark })
}

fn commit(storage: &SqliteStorage, world: u16, ranking: u8, now: i64) -> Result<()> {
    // The server restores this empty snapshot before world entry, so its first computation is `every` s later.
    let response = storage.world_request(&WorldRequest::Clan(Box::new(Request::CommitRanking {
        world,
        ranking,
        snapshot: Snapshot {
            computed: now,
            lists: BTreeMap::new(),
        },
        clan_changes: Vec::new(),
    })))?;
    if !matches!(response, WorldResponse::Clan(Response::Done)) {
        return Err(format!(
            "session.start.character.rank_mark: ranking {ranking} seed refused: {response:?}"
        )
        .into());
    }
    Ok(())
}
