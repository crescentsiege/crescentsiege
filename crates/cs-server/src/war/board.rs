//! WAR-072 ranking source keys and WAR-075 board sections.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, MutexGuard, PoisonError};

use cs_formats::table::{KeyRef, Table, Value};
use cs_profile::Profile;
use cs_proto::{Board, BoardRow, BoardSection, ClanTag, EntityId, ServerMessage};
use cs_storage::{WarBoardResult, WorldId, rankings::Metric};
use serde::Deserialize;

use crate::content::{ContentBundle, ContentError};

use super::{Context, Error, Wars, World, data::toml_value};

#[derive(Default)]
pub(super) struct Settings {
    sections: Vec<(Section, Source)>,
    npcs: BTreeSet<u32>,
}

#[derive(Deserialize)]
struct Section {
    section: u8,
    source: String,
    rows: u8,
}

#[derive(Clone, Copy)]
enum Source {
    Ruler,
    Ranking(u8),
    Heroes(u16),
    Kills(u16),
}

impl Settings {
    pub(super) fn load(
        profile: &Profile,
        tables: &BTreeMap<String, Arc<Table>>,
    ) -> Result<Self, ContentError> {
        let mut settings = Self::default();
        let mut ids = BTreeSet::new();
        for value in profile.list("board.sections").unwrap_or_default() {
            let section: Section = toml_value(value)
                .try_into()
                .map_err(|error| ContentError::Profile(format!("board.sections: {error}")))?;
            if !ids.insert(section.section) {
                return Err(ContentError::Profile(format!(
                    "duplicate board section {}",
                    section.section
                )));
            }
            let source = match section.source.split_once(':') {
                None if section.source == "ruler" => Some(Source::Ruler),
                Some(("ranking", id)) => id.parse().ok().map(Source::Ranking),
                Some(("war_heroes", id)) => id.parse().ok().map(Source::Heroes),
                Some(("war_kills", id)) => id.parse().ok().map(Source::Kills),
                _ => None,
            }
            .ok_or_else(|| ContentError::Profile(format!("unknown board source {}", section.source)))?;
            settings.sections.push((section, source));
        }
        settings.npcs = tables
            .get(cs_profile::engine::npcs::NPC_COMBAT)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| match (row.key(), row.get("feature")) {
                (KeyRef::U32(id), Some(Value::Enum { name: "board", .. })) => Some(id),
                _ => None,
            })
            .collect();
        Ok(settings)
    }

    pub(super) fn has_history(&self) -> bool {
        self.sections
            .iter()
            .any(|(_, source)| matches!(source, Source::Heroes(_) | Source::Kills(_)))
    }
}

pub(crate) fn ranking_metric(content: &ContentBundle, key: &str) -> Option<Metric> {
    let profile = &content.profile;
    let (war, field) = key.strip_prefix("war.")?.split_once('.')?;
    let war = war.parse().ok()?;
    if !profile
        .list("war.definitions")
        .unwrap_or_default()
        .iter()
        .any(|row| {
            matches!(row, cs_profile::ProfileValue::Record(fields)
            if fields.get("id") == Some(&cs_profile::ProfileValue::Int(i64::from(war))))
        })
    {
        return None;
    }
    match field {
        "kills" => Some(Metric::WarKills(war)),
        "points" => Some(Metric::WarPoints(war)),
        _ => None,
    }
}

type Rows = BTreeMap<u8, Vec<BoardRow>>;

#[derive(Default)]
pub(super) struct Cache {
    rankings: BTreeMap<u8, Rows>,
    kills: BTreeMap<u16, Rows>,
    heroes: BTreeMap<u16, Rows>,
    by_nation: BTreeMap<u8, Vec<BoardSection>>,
}

impl Cache {
    fn rebuild(&mut self, settings: &Settings) {
        let nations: BTreeSet<_> = self
            .rankings
            .values()
            .chain(self.kills.values())
            .chain(self.heroes.values())
            .flat_map(|rows| rows.keys().copied())
            .chain([0])
            .collect();
        self.by_nation = nations
            .into_iter()
            .map(|nation| {
                (
                    nation,
                    settings
                        .sections
                        .iter()
                        .map(|(section, source)| {
                            let rows = match source {
                                Source::Ruler => None,
                                Source::Ranking(id) => self.rankings.get(id),
                                Source::Heroes(id) => self.heroes.get(id),
                                Source::Kills(id) => self.kills.get(id),
                            };
                            let rows = rows
                                .and_then(|rows| rows.get(&nation))
                                .into_iter()
                                .flatten()
                                .take_while(|row| row.row < section.rows)
                                .cloned()
                                .collect();
                            BoardSection {
                                section: section.section,
                                rows,
                            }
                        })
                        .collect(),
                )
            })
            .collect();
    }
}

impl World {
    fn board(&self) -> MutexGuard<'_, Cache> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Wars {
    pub(crate) fn board_npc(&self, template: u32) -> bool {
        self.data.board.npcs.contains(&template)
    }

    pub(crate) fn board(&self, world: WorldId, nation: u8, npc: EntityId) -> ServerMessage {
        let mut sections = self
            .worlds
            .get(&world)
            .map(|world| {
                let cache = world.board();
                cache.by_nation.get(&nation).cloned().unwrap_or_else(|| {
                    self.data
                        .board
                        .sections
                        .iter()
                        .map(|(section, _)| BoardSection {
                            section: section.section,
                            rows: Vec::new(),
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        if let Some(name) = self.ruler_name(world, nation) {
            for ((setting, source), section) in self.data.board.sections.iter().zip(&mut sections) {
                if matches!(source, Source::Ruler) && setting.rows != 0 {
                    section.rows.push(BoardRow {
                        row: 0,
                        name: name.clone(),
                        clan: None,
                        value: None,
                    });
                }
            }
        }
        ServerMessage::Board(Board { npc, sections })
    }

    pub(crate) fn war_board_ranking(
        &self,
        world: WorldId,
        id: u8,
        snapshot: &cs_storage::rankings::Snapshot,
        clan: impl Fn(u32) -> Option<ClanTag>,
    ) {
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        if !self
            .data
            .board
            .sections
            .iter()
            .any(|(_, source)| matches!(source, Source::Ranking(ranking) if *ranking == id))
        {
            return;
        }
        let mut rows = Rows::new();
        for entry in snapshot.lists.values().flatten() {
            let nation = rows.entry(entry.nation).or_default();
            if nation.len() < 16 {
                nation.push(BoardRow {
                    row: nation.len() as u8,
                    name: entry.name.clone(),
                    clan: clan(entry.clan),
                    value: Some(entry.score),
                });
            }
        }
        let mut cache = world.board();
        cache.rankings.insert(id, rows);
        cache.rebuild(&self.data.board);
    }

    pub(super) async fn refresh_war_board(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        if world.state().board_dirty {
            let results = ctx.storage.stored_wars(ctx.world)?.await?.board_results;
            self.war_board_history(ctx, world, results);
            world.state().board_dirty = false;
        }
        Ok(())
    }

    pub(super) fn war_board_history(
        &self,
        ctx: &Context<'_>,
        world: &World,
        results: BTreeMap<u16, Vec<WarBoardResult>>,
    ) {
        let clans = ctx.simulation.clans(ctx.world);
        let mut kills = BTreeMap::<_, Rows>::new();
        let mut heroes = BTreeMap::<_, Rows>::new();
        for (war, instances) in results {
            for (index, result) in instances.into_iter().enumerate() {
                for (sections, entries) in [(&mut kills, result.kills), (&mut heroes, result.heroes)] {
                    let rows = sections.entry(war).or_default();
                    for (nation, players) in entries {
                        rows.entry(nation)
                            .or_default()
                            .extend(players.into_iter().enumerate().map(|(place, entry)| {
                                BoardRow {
                                    row: (index * 3 + place) as u8,
                                    name: entry.name,
                                    clan: clans.and_then(|clans| clans.tag(entry.character).clan).map(
                                        |tag| ClanTag {
                                            clan: tag.id,
                                            name: tag.name,
                                            symbol: tag.symbol,
                                        },
                                    ),
                                    value: Some(entry.value),
                                }
                            }));
                    }
                }
            }
        }
        let mut cache = world.board();
        cache.kills = kills;
        cache.heroes = heroes;
        cache.rebuild(&self.data.board);
    }
}
