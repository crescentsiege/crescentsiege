//! REF-030 replay placement in the server's saved ranking snapshots.

use std::collections::{BTreeMap, BTreeSet};

use cs_engine::assets::Result;
use cs_formats::table::Value;
use cs_profile::ProfileValue;
use cs_server::content::ContentBundle;
use cs_storage::{
    Character, SqliteStorage, Storage,
    clans::{Clan, Request, Response},
    rankings::{Entry, Snapshot},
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

pub(super) fn seed(
    storage: &SqliteStorage,
    content: &ContentBundle,
    player: &Character,
    clan: Option<&Clan>,
    mark: u16,
    now: i64,
) -> Result<()> {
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
            let text = |key| match definition.get(key) {
                Some(Value::Str(name) | Value::Enum { name, .. }) => name,
                _ => "",
            };
            let (subject, name) = match text("subject") {
                "clan" => {
                    let clan = clan?;
                    (u64::from(clan.id), &clan.name)
                }
                "clan_member" if clan.is_none() => return None,
                _ => (player.id.0, &player.name),
            };
            let size = match definition.get("size") {
                Some(Value::UInt(value)) => value as u16,
                _ => 100,
            };
            let place = (rule.from..=rule.to.min(size)).find(|place| {
                rules.iter().take(index).all(|earlier| {
                    earlier.ranking != rule.ranking || !(earlier.from..=earlier.to).contains(place)
                })
            })?;
            let partition = if text("partition") == "nation" {
                player.nation
            } else {
                0
            };
            let score = match definition.get("min_score") {
                Some(Value::Int(value)) => value,
                _ => 1,
            };
            let entry = Entry {
                subject,
                name: name.clone(),
                nation: player.nation,
                clan: clan.map_or(0, |clan| clan.id),
                place,
                score,
                change: 0,
            };
            Some((index, rule.ranking, partition, entry))
        });
    let Some((index, ranking, partition, entry)) = placement else {
        return Err(format!(
            "session.start.character.rank_mark {mark}: no rankings.marks row can produce it for nation {} with the session's clan membership",
            player.nation
        )
        .into());
    };

    // An earlier rule can win if the server computes its ranking at startup. Seed those
    // rankings with empty lists so the chosen placement supplies the initial tag.
    let competing: BTreeSet<_> = rules
        .iter()
        .take(index)
        .filter(|rule| rule.ranking != ranking && rule.mark != mark)
        .filter_map(|rule| {
            let definition = definition(rule.ranking)?;
            let computes_at_start = definition.get("every") != Some(Value::UInt(0))
                && definition.get("at_midnight") != Some(Value::Bool(true));
            computes_at_start.then_some(rule.ranking)
        })
        .collect();
    for other in competing {
        commit(storage, player.world, other, now, BTreeMap::new())?;
    }
    commit(
        storage,
        player.world,
        ranking,
        now,
        BTreeMap::from([(partition, vec![entry])]),
    )
}

fn commit(
    storage: &SqliteStorage,
    world: u16,
    ranking: u8,
    now: i64,
    lists: BTreeMap<u8, Vec<Entry>>,
) -> Result<()> {
    // The server restores this snapshot before world entry and derives the tag from its place.
    let response = storage.world_request(&WorldRequest::Clan(Box::new(Request::CommitRanking {
        world,
        ranking,
        snapshot: Snapshot { computed: now, lists },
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
