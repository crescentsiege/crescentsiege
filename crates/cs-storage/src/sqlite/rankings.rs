use std::{cmp::Ordering, collections::BTreeMap};

use crate::rankings::{Compute, Definition, Entry, Metric, Snapshot, Subject};

use super::*;

struct Scored {
    entry: Entry,
    tiebreak: i64,
}

pub(super) fn compute(conn: &mut Connection, query: &Compute) -> Result<Snapshot, StorageError> {
    let tx = conn.transaction().map_err(map_sqlite_err)?;
    let mut lists = BTreeMap::<u8, Vec<Scored>>::new();
    let mut add = |scored: Scored| {
        if scored.entry.score >= query.definition.min_score {
            let partition = if query.definition.by_nation {
                scored.entry.nation
            } else {
                0
            };
            lists.entry(partition).or_default().push(scored);
        }
    };
    if query.definition.subject == Subject::Clan {
        let mut rows = tx
            .prepare(
                "SELECT c.id, c.name, c.nation, c.points, c.grade, count(m.character)
             FROM clans c LEFT JOIN clan_members m ON c.id = m.clan
             WHERE c.world = ? AND c.disbanded IS NULL GROUP BY c.id",
            )
            .map_err(map_sqlite_err)?;
        let mut rows = rows.query([query.world]).map_err(map_sqlite_err)?;
        while let Some(row) = rows.next().map_err(map_sqlite_err)? {
            let clan: u32 = row.get(0).map_err(map_sqlite_err)?;
            let points: [u8; 8] = row.get(3).map_err(map_sqlite_err)?;
            let grade: i64 = row.get(4).map_err(map_sqlite_err)?;
            let members: i64 = row.get(5).map_err(map_sqlite_err)?;
            let value = |metric| match metric {
                Metric::Points => signed(u64::from_be_bytes(points)),
                Metric::Members => members,
                Metric::Grade => grade,
                _ => 0,
            };
            add(Scored {
                entry: Entry {
                    subject: u64::from(clan),
                    clan,
                    place: 0,
                    change: 0,
                    name: row.get(1).map_err(map_sqlite_err)?,
                    nation: row.get(2).map_err(map_sqlite_err)?,
                    score: value(query.definition.score),
                },
                tiebreak: query.definition.tiebreak.map_or(0, value),
            });
        }
    } else {
        characters(&tx, query, add)?;
    }
    let max = usize::from(query.definition.size);
    let lists = lists
        .into_iter()
        .map(|(nation, mut entries)| {
            let order = |a: &Scored, b: &Scored| {
                compare(query.definition.score, a.entry.score, b.entry.score)
                    .then_with(|| {
                        query
                            .definition
                            .tiebreak
                            .map_or(Ordering::Equal, |metric| compare(metric, a.tiebreak, b.tiebreak))
                    })
                    .then_with(|| a.entry.subject.cmp(&b.entry.subject))
            };
            if max > 0 && entries.len() > max {
                entries.select_nth_unstable_by(max, order);
                entries.truncate(max);
            }
            entries.sort_unstable_by(order);
            let entries = entries
                .into_iter()
                .enumerate()
                .map(|(i, scored)| {
                    let mut entry = scored.entry;
                    entry.place = (i + 1) as u16;
                    entry.change = query
                        .previous
                        .get(&entry.subject)
                        .map_or(0, |&old| i32::from(old) - i32::from(entry.place));
                    entry
                })
                .collect();
            (nation, entries)
        })
        .collect();
    Ok(Snapshot {
        computed: query.started,
        lists,
    })
}

fn characters(
    tx: &rusqlite::Transaction<'_>,
    query: &Compute,
    mut add: impl FnMut(Scored),
) -> Result<(), StorageError> {
    let metrics = [Some(query.definition.score), query.definition.tiebreak];
    let needs_stats = metrics
        .iter()
        .any(|metric| matches!(metric, Some(Metric::Stat(_))));
    // Use the war reset's period from the same snapshot as the stored characters.
    let period: Option<i32> = if query.month_reset && metrics.contains(&Some(Metric::NationalPointsMonth)) {
        Some(
            tx.query_row(
                "SELECT COALESCE((SELECT period FROM war_months WHERE world = ?), 0)",
                [query.world],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?,
        )
    } else {
        None
    };
    let monthly_points = |month_period, points| {
        if period.is_some_and(|period| month_period < period) {
            0
        } else {
            points
        }
    };
    let mut rows = tx.prepare(
        "SELECT p.id, p.name, p.nation, coalesce(m.clan, 0), p.level, p.experience, p.stats, coalesce(a.gm_level, 0),
                p.points, p.points_month, p.points_month_period
         FROM characters p LEFT JOIN accounts a ON a.id = p.account_id
         LEFT JOIN clan_members m ON m.character = p.id
         WHERE p.world = ?1 AND p.slot IS NOT NULL AND p.deleted_at IS NULL
           AND (?2 OR m.character IS NOT NULL)",
    ).map_err(map_sqlite_err)?;
    let war_scores = super::war::RankingScores::load(tx, query)?;
    let all = query.definition.subject == Subject::Character;
    let mut rows = rows.query(params![query.world, all]).map_err(map_sqlite_err)?;
    while let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let id = u64::try_from(row.get::<_, i64>(0).map_err(map_sqlite_err)?)
            .map_err(|_| StorageError::non_retryable("negative ranked character id"))?;
        let online = query.online.get(&CharId(id));
        if query.definition.exclude_gm
            && match online {
                Some(online) => online.gm,
                None => row.get::<_, u8>(7).map_err(map_sqlite_err)? > 0,
            }
        {
            continue;
        }
        let war_values = war_scores.character(CharId(id));
        let (score, tiebreak) = if let Some(online) = online {
            let standing = online.standing;
            character_scores(
                &query.definition,
                i64::from(online.level),
                signed(online.experience),
                &online.stats,
                standing.points,
                monthly_points(standing.month_period, standing.points_month),
                war_values,
            )
        } else {
            let level = row.get(4).map_err(map_sqlite_err)?;
            let experience = row.get(5).map_err(map_sqlite_err)?;
            let stats: Vec<crate::StatValue> = if needs_stats {
                deserialize_json(
                    row.get_ref(6)
                        .and_then(|field| Ok(field.as_str()?))
                        .map_err(map_sqlite_err)?,
                    "stats",
                )?
            } else {
                Vec::new()
            };
            let points = row.get(8).map_err(map_sqlite_err)?;
            let monthly = monthly_points(
                row.get(10).map_err(map_sqlite_err)?,
                row.get(9).map_err(map_sqlite_err)?,
            );
            character_scores(
                &query.definition,
                level,
                experience,
                &stats,
                points,
                monthly,
                war_values,
            )
        };
        add(Scored {
            entry: Entry {
                subject: id,
                place: 0,
                change: 0,
                score,
                name: row.get(1).map_err(map_sqlite_err)?,
                nation: row.get(2).map_err(map_sqlite_err)?,
                clan: row.get(3).map_err(map_sqlite_err)?,
            },
            tiebreak,
        });
    }
    Ok(())
}

fn character_scores(
    definition: &Definition,
    level: i64,
    experience: i64,
    stats: &[crate::StatValue],
    points: i64,
    monthly: i64,
    war_values: impl Fn(Metric) -> i64,
) -> (i64, i64) {
    let value = |metric| match metric {
        Metric::Level => level,
        Metric::Experience => experience,
        Metric::NationalPoints => points,
        Metric::NationalPointsMonth => monthly,
        Metric::Stat(id) => stats
            .iter()
            .find(|stat| stat.id == id)
            .map_or(0, |stat| i64::from(stat.value)),
        metric => war_values(metric),
    };
    (value(definition.score), definition.tiebreak.map_or(0, value))
}

fn compare(metric: Metric, a: i64, b: i64) -> Ordering {
    if metric == Metric::Grade {
        a.cmp(&b)
    } else {
        b.cmp(&a)
    }
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(super) fn load(conn: &Connection, world: WorldId) -> Result<BTreeMap<u8, Snapshot>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT s.ranking, s.computed, e.partition, e.place, e.subject, e.name, e.nation, e.clan, e.score, e.change
         FROM rankings_state s LEFT JOIN ranking_entries e USING (world, ranking)
         WHERE s.world = ? ORDER BY s.ranking, e.partition, e.place",
    ).map_err(map_sqlite_err)?;
    let mut rows = stmt.query([world]).map_err(map_sqlite_err)?;
    let mut snapshots = BTreeMap::new();
    while let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let id = row.get(0).map_err(map_sqlite_err)?;
        let computed = row.get(1).map_err(map_sqlite_err)?;
        let snapshot = snapshots.entry(id).or_insert_with(|| Snapshot {
            computed,
            lists: BTreeMap::new(),
        });
        let Some(partition) = row.get::<_, Option<u8>>(2).map_err(map_sqlite_err)? else {
            continue;
        };
        let subject = u64::try_from(row.get::<_, i64>(4).map_err(map_sqlite_err)?)
            .map_err(|_| StorageError::non_retryable("negative ranked subject id"))?;
        snapshot.lists.entry(partition).or_default().push(Entry {
            place: row.get(3).map_err(map_sqlite_err)?,
            subject,
            name: row.get(5).map_err(map_sqlite_err)?,
            nation: row.get(6).map_err(map_sqlite_err)?,
            clan: row.get(7).map_err(map_sqlite_err)?,
            score: row.get(8).map_err(map_sqlite_err)?,
            change: row.get(9).map_err(map_sqlite_err)?,
        });
    }
    Ok(snapshots)
}

pub(super) fn replace(
    tx: &rusqlite::Transaction<'_>,
    world: WorldId,
    ranking: u8,
    snapshot: &Snapshot,
) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO rankings_state (world, ranking, computed) VALUES (?, ?, ?)
         ON CONFLICT (world, ranking) DO UPDATE SET computed = excluded.computed",
        params![world, ranking, snapshot.computed],
    )
    .map_err(map_sqlite_err)?;
    tx.execute(
        "DELETE FROM ranking_entries WHERE world = ? AND ranking = ?",
        params![world, ranking],
    )
    .map_err(map_sqlite_err)?;
    let mut insert = tx.prepare(
        "INSERT INTO ranking_entries (world, ranking, partition, place, subject, name, nation, clan, score, change)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    ).map_err(map_sqlite_err)?;
    for (&partition, entries) in &snapshot.lists {
        for entry in entries {
            insert
                .execute(params![
                    world,
                    ranking,
                    partition,
                    entry.place,
                    i64_from_u64(entry.subject, "ranking subject")?,
                    entry.name,
                    entry.nation,
                    entry.clan,
                    entry.score,
                    entry.change,
                ])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}
