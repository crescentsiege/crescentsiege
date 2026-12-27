use std::collections::BTreeMap;

use cs_profile::ProfileValue;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subject {
    Clan,
    Character,
    Member,
}

struct Ranking {
    id: u8,
    every: u64,
    midnight: bool,
    public: bool,
    subject: Subject,
    score: String,
    tiebreak: Option<String>,
    min_score: i64,
    size: usize,
    clan_places: Option<u16>,
    exclude_gm: bool,
}

pub(super) struct Schedule {
    rows: Vec<Ranking>,
    before: BTreeMap<u8, [RankingPage; 2]>,
    now: u64,
}

impl Schedule {
    pub(super) async fn start(zone: Zone<'_>, db: &rusqlite::Connection) -> Self {
        let content = zone.server.content();
        let rows: Vec<_> = content
            .tables
            .get("rankings")
            .expect("T-CSS-20 needs the rankings table")
            .rows()
            .filter_map(|row| {
                let KeyRef::U32(id) = row.key() else {
                    unreachable!()
                };
                let unsigned = |key, default| match row.get(key) {
                    Some(Cell::UInt(value)) => value,
                    _ => default,
                };
                let flag = |key, default| match row.get(key) {
                    Some(Cell::Bool(value)) => value,
                    _ => default,
                };
                let key = |column| match row.get(column) {
                    Some(Cell::Str(value)) => Some(value.to_owned()),
                    _ => None,
                };
                let every = unsigned("every", 86400);
                let midnight = flag("at_midnight", false);
                if !midnight && every == 0 {
                    eprintln!("T-CSS-20 ranking {id} skipped: its row has no automatic schedule");
                    return None;
                }
                Some(Ranking {
                    id: id.try_into().unwrap(),
                    every,
                    midnight,
                    public: flag("public", true),
                    subject: match row.get("subject") {
                        Some(Cell::Enum { name: "clan", .. }) => Subject::Clan,
                        Some(Cell::Enum {
                            name: "character", ..
                        }) => Subject::Character,
                        Some(Cell::Enum {
                            name: "clan_member", ..
                        }) => Subject::Member,
                        _ => unreachable!(),
                    },
                    score: key("score").unwrap(),
                    tiebreak: key("tiebreak"),
                    min_score: match row.get("min_score") {
                        Some(Cell::Int(n)) => n,
                        _ => 1,
                    },
                    size: unsigned("size", 100).try_into().unwrap(),
                    clan_places: flag("sets_clan_ranking", false)
                        .then(|| unsigned("clan_places", 5).try_into().unwrap()),
                    exclude_gm: flag("exclude_gm", true),
                })
            })
            .collect();
        assert!(
            rows.iter().any(|row| row.public),
            "T-CSS-20 needs a public scheduled ranking"
        );
        let now = zone.clock(Duration::ZERO, Duration::ZERO).await;
        await_computations(zone, db, rows.iter().filter(|row| !row.midnight), now).await;
        Self {
            rows,
            before: BTreeMap::new(),
            now,
        }
    }

    pub(super) async fn record_initial_pages(&mut self, session: &mut Session<'_>) {
        for row in &self.rows {
            let pages = pages(session, row).await;
            let expected = if row.midnight { 0 } else { self.now };
            assert!(
                pages.iter().all(|page| page.computed == expected),
                "ranking {} startup: {pages:?}",
                row.id
            );
            assert!(
                pages
                    .iter()
                    .all(|page| page.entries.is_empty() && page.own.is_none())
            );
            self.before.insert(row.id, pages);
        }
    }

    pub(super) async fn play(mut self, session: &mut Session<'_>) {
        let original_standing = session.clan_standing();
        assert_eq!(original_standing.2, 0, "clan place before first schedule");
        if session.scenario.synthetic {
            assert!(
                session.b.trace.iter().all(|message| {
                    !matches!(message, ServerMessage::EntitySocial(tag) if tag.social.mark != 0)
                }),
                "a rank mark arrived before the first scheduled list containing either bot"
            );
        }
        self.unchanged(session).await;

        let mut intervals: Vec<_> = self
            .rows
            .iter()
            .filter(|row| !row.midnight)
            .map(|row| row.every)
            .collect();
        intervals.sort_unstable();
        intervals.dedup();
        let mut elapsed = 0;
        for every in intervals {
            if every > elapsed + 1 {
                self.advance_interval(session, Duration::from_secs(every - elapsed - 1))
                    .await;
                elapsed = every - 1;
            }
            self.advance_interval(session, Duration::from_millis((every - elapsed) * 1000 + 1))
                .await;
            elapsed = every;
        }

        let midnight: Vec<_> = self.rows.iter().filter(|row| row.midnight).collect();
        if !midnight.is_empty() {
            let date = session.gm.require_gm(session.zone, "clock").await;
            let date = date.text.split_whitespace().next().unwrap().replace('-', " ");
            let time = session
                .gm
                .require_gm(session.zone, &format!("clock {date} 23 59"))
                .await;
            assert!(time.text.ends_with("23:59"), "{time:?}");
            self.unchanged(session).await;
            let clock = cs_world::environment::ClockSettings::from_profile(&session.content().profile);
            let seconds = f64::from(clock.day_length) / 1440.0 / clock.scale;
            let before = Duration::from_secs_f64(seconds * 0.9);
            let across = Duration::from_secs_f64(seconds * 0.2).max(Duration::from_millis(2));
            session.zone.clock(Duration::ZERO, before).await;
            self.unchanged(session).await;
            session.zone.clock(Duration::ZERO, across).await;
            let midnight_now = session.gm.require_gm(session.zone, "clock").await;
            assert!(
                midnight_now.text.ends_with("00:00"),
                "midnight crossing: {midnight_now:?}"
            );
            await_computations(session.zone, &session.db, midnight.iter().copied(), self.now).await;
            verify_computations(session, &self.rows, &midnight, &mut self.before, self.now).await;
        }
        if !session.scenario.synthetic {
            for row in self.rows {
                eprintln!("T-CSS-20 packaged ranking {} passed", row.id);
            }
        }
    }

    async fn advance_interval(&mut self, session: &mut Session<'_>, advance: Duration) {
        self.now = session.zone.clock(advance, Duration::ZERO).await;
        let due: Vec<_> = self
            .rows
            .iter()
            .filter(|row| !row.midnight && self.now - self.before[&row.id][0].computed >= row.every)
            .collect();
        if due.is_empty() {
            self.unchanged(session).await;
        } else {
            await_computations(session.zone, &session.db, due.iter().copied(), self.now).await;
            verify_computations(session, &self.rows, &due, &mut self.before, self.now).await;
        }
    }

    async fn unchanged(&self, session: &mut Session<'_>) {
        let tag_start = session.b.trace.len();
        let standing = session.clan_standing();
        for row in &self.rows {
            let current = pages(session, row).await;
            let before = &self.before[&row.id];
            // The requester's own row can change when the requester joins a clan.
            // The list itself and the computing time always stay frozen until its deadline.
            for (current, before) in current.iter().zip(before) {
                assert_eq!(
                    (current.computed, &current.entries, current.pages),
                    (before.computed, &before.entries, before.pages),
                    "ranking {} changed before its schedule",
                    row.id
                );
            }
        }
        session.check("before ranking schedule").await;
        assert_eq!(
            session.clan_standing(),
            standing,
            "clan standing changed before computation"
        );
        assert!(
            !session.b.trace[tag_start..]
                .iter()
                .any(|msg| matches!(msg, ServerMessage::EntitySocial(_))),
            "tag changed before computation: {:?}",
            &session.b.trace[tag_start..]
        );
    }
}

async fn await_computations<'a>(
    zone: Zone<'_>,
    db: &rusqlite::Connection,
    rows: impl Iterator<Item = &'a Ranking>,
    now: u64,
) {
    let clans = zone.server.clans(WORLD).unwrap();
    let now = i64::try_from(now).unwrap();
    for row in rows {
        timeout(WAIT, async {
            loop {
                zone.tick().await;
                if let Some(computed) = clans.ranking_computed_for_test(row.id) {
                    if computed == now {
                        break;
                    }
                    assert!(
                        computed < now,
                        "unexpected computing time {computed} for ranking {}",
                        row.id
                    );
                }
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("ranking {} did not run on schedule at {now}", row.id));
        let saved: i64 = db
            .query_row(
                "SELECT computed FROM rankings_state WHERE world = ? AND ranking = ?",
                [WORLD, u16::from(row.id)],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(saved, now, "ranking {} saved computing time", row.id);
    }
    // The snapshot commit updates ClanService. The next zone tick publishes
    // the resulting player tags before any client requests a page.
    zone.tick().await;
}

async fn pages(session: &mut Session<'_>, row: &Ranking) -> [RankingPage; 2] {
    if !row.public {
        return stored_page(session, row);
    }
    // The two connections have independent request throttles.
    let interval = session
        .content()
        .profile
        .float("rankings.request_interval")
        .unwrap_or(1.0);
    if interval > 0.0 {
        sleep(Duration::from_secs_f64(interval)).await;
    }
    for peer in [&session.a, &session.b] {
        peer.bot
            .ranking_request(RankingRequest {
                ranking: row.id,
                nation: session.scenario.nation,
                page: 0,
            })
            .unwrap();
    }
    let mut pages = Vec::with_capacity(2);
    for peer in [&mut session.a, &mut session.b] {
        let page = peer
            .receive(session.zone, "scheduled RankingPage", |msg| match msg {
                ServerMessage::RankingPage(page) => Some(page.clone()),
                ServerMessage::SocialResult(result) => panic!("RankingRequest {}: {result:?}", row.id),
                _ => None,
            })
            .await;
        assert_eq!((page.ranking, page.page), (row.id, 0));
        pages.push(page);
    }
    let [a, b]: [RankingPage; 2] = pages.try_into().unwrap();
    assert_eq!((a.computed, &a.entries), (b.computed, &b.entries));
    [a, b]
}

fn stored_page(session: &Session<'_>, row: &Ranking) -> [RankingPage; 2] {
    // CSS-093 limits RankingRequest to public rows. Verify the same scheduled
    // snapshot through storage for private rows, without sending a refused request.
    let key = [WORLD, u16::from(row.id)];
    let computed: i64 = session
        .db
        .query_row(
            "SELECT COALESCE(MAX(computed), 0) FROM rankings_state WHERE world = ? AND ranking = ?",
            key,
            |row| row.get(0),
        )
        .unwrap();
    let mut query = session
        .db
        .prepare(
            "SELECT place, nation, name, score, change FROM ranking_entries
         WHERE world = ?1 AND ranking = ?2 AND partition IN (0, ?3) ORDER BY place",
        )
        .unwrap();
    let entries: Vec<_> = query
        .query_map([key[0], key[1], u16::from(session.scenario.nation)], |row| {
            Ok(RankEntry {
                place: row.get(0)?,
                nation: row.get(1)?,
                name: row.get(2)?,
                score: row.get(3)?,
                change: row.get(4)?,
                clan: None,
            })
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let size = session.number("rankings.page_size", 10) as usize;
    [A, B].map(|bot| {
        let name = if row.subject == Subject::Clan {
            &session.scenario.clan
        } else {
            bot
        };
        let own = entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| OwnRank {
                place: entry.place,
                score: entry.score,
                change: entry.change,
            });
        RankingPage {
            ranking: row.id,
            page: 0,
            pages: entries.len().div_ceil(size).max(1).try_into().unwrap(),
            computed: computed.try_into().unwrap(),
            entries: entries.iter().take(size).cloned().collect(),
            own,
        }
    })
}

async fn verify_computations(
    session: &mut Session<'_>,
    rows: &[Ranking],
    due: &[&Ranking],
    prior: &mut BTreeMap<u8, [RankingPage; 2]>,
    now: u64,
) {
    let old_tag = session.b.tag(session.a.entity).unwrap().clone();
    let old_clan = session
        .a
        .trace
        .iter()
        .rev()
        .find_map(|msg| match msg {
            ServerMessage::ClanInfo(info) => info.clan.clone(),
            _ => None,
        })
        .unwrap();
    let mut expected_standing = (old_clan.tier, old_clan.grade, old_clan.ranking);
    for row in rows {
        let current = pages(session, row).await;
        if due.iter().any(|due| due.id == row.id) {
            let page = &current[0];
            assert_eq!(page.computed, now);
            assert_ne!(
                page.computed, prior[&row.id][0].computed,
                "ranking {} timestamp did not move",
                row.id
            );
            verify_page(session, row, &current, &prior[&row.id], expected_standing.1).await;
            if let Some(max) = row.clan_places {
                let place = page
                    .own
                    .as_ref()
                    .and_then(|rank| (rank.place <= u32::from(max)).then(|| rank.place.try_into().unwrap()))
                    .unwrap_or(0);
                expected_standing = expected_grade_tier(session, expected_standing, place);
            }
        } else {
            assert_eq!(
                current[0].computed, prior[&row.id][0].computed,
                "ranking {} computed early",
                row.id
            );
            assert_eq!(current[0].entries, prior[&row.id][0].entries);
        }
        prior.insert(row.id, current);
    }
    session.check("scheduled ranking computed").await;
    assert_eq!(
        session.clan_standing(),
        expected_standing,
        "CSS-092 saved place, tier and grade"
    );
    if (old_clan.tier, old_clan.grade) != (expected_standing.0, expected_standing.1) {
        for peer in [&session.a, &session.b] {
            let record = peer
                .trace
                .iter()
                .rev()
                .find_map(|msg| match msg {
                    ServerMessage::ClanInfo(info) => info.clan.as_ref(),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                (record.tier, record.grade, record.ranking),
                expected_standing,
                "{} CSS-065 ClanInfo",
                peer.name
            );
        }
    }
    let expected_marks = [0, 1].map(|bot| mark(session, prior, bot));
    for (peer, mark) in [(&session.a, expected_marks[0]), (&session.b, expected_marks[1])] {
        let tag = session.b.tag(peer.entity).unwrap();
        let clan = tag.clan.as_ref().unwrap();
        assert_eq!(
            (clan.tier, clan.grade, tag.mark),
            (expected_standing.0, expected_standing.1, mark)
        );
    }
    if session.scenario.synthetic {
        let expected = if due[0].midnight {
            (3, 3, 2, 72)
        } else {
            (2, 2, 1, 61)
        };
        let current = session.b.tag(session.a.entity).unwrap();
        assert_eq!(
            (
                expected_standing.0,
                expected_standing.1,
                expected_standing.2,
                current.mark
            ),
            expected
        );
        let old = old_tag.clan.unwrap();
        assert_ne!(old.tier, expected_standing.0);
        assert_ne!(old.grade, expected_standing.1);
        assert_ne!(old_clan.ranking, expected_standing.2);
        assert_ne!(old_tag.mark, current.mark);
    }
}

fn expected_grade_tier(
    session: &Session<'_>,
    (tier, old_grade, _): (u8, u8, u16),
    place: u16,
) -> (u8, u8, u16) {
    let profile = &session.content().profile;
    let grade = if session.rules.is_scripted("clan_grade") {
        let params = session.clan_rule_input(Some((tier, old_grade, place)));
        uint(&session.rules.evaluate("clan_grade", &[params]), "grade")
            .try_into()
            .unwrap()
    } else {
        profile
            .list("clans.grades")
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let (ProfileValue::Int(points), ProfileValue::Int(grade)) =
                    (fields.get("points")?, fields.get("grade")?)
                else {
                    return None;
                };
                (u64::try_from(*points).ok()? <= session.points).then_some((*points, *grade))
            })
            .max_by_key(|&(points, _)| points)
            .map(|(_, grade)| grade.try_into().unwrap())
            .unwrap_or_else(|| session.number("clans.grade_max", 5).try_into().unwrap())
    };
    let tier = if session.rules.is_scripted("clan_tier") {
        let params = session.clan_rule_input(Some((tier, grade, place)));
        uint(&session.rules.evaluate("clan_tier", &[params]), "tier")
            .try_into()
            .unwrap()
    } else {
        tier
    };
    (tier, grade, place)
}

async fn verify_page(
    session: &Session<'_>,
    row: &Ranking,
    pages: &[RankingPage; 2],
    prior: &[RankingPage; 2],
    grade: u8,
) {
    let mut scores = Vec::<(&str, i64, i64)>::new();
    if row.subject == Subject::Clan {
        let metric = |key: &str| match key {
            "points" => session.points.try_into().unwrap(),
            "members" => 2,
            "grade" => i64::from(grade),
            _ => panic!("unsupported clan ranking metric {key}"),
        };
        let score = metric(&row.score);
        let tie = row.tiebreak.as_deref().map_or(0, metric);
        if session.scenario.synthetic && row.midnight {
            scores.push((fixture::RIVAL, 2, 0));
        }
        scores.push((&session.scenario.clan, score, tie));
    } else {
        let profile = &session.content().profile;
        let points = profile.str("points.stat").unwrap_or("national_points");
        let monthly = profile
            .str("points.month_stat")
            .unwrap_or("national_points_month");
        let period = if profile.bool("points.month_reset").unwrap_or(true) {
            session
                .db
                .query_row(
                    "SELECT COALESCE((SELECT period FROM war_months WHERE world = ?), 0)",
                    [WORLD],
                    |row| row.get(0),
                )
                .unwrap()
        } else {
            i32::MIN
        };
        for peer in [&session.gm, &session.a, &session.b] {
            if peer.name == GM && (row.exclude_gm || row.subject == Subject::Member) {
                continue;
            }
            let state = session
                .zone
                .server
                .storage()
                .load_character(peer.id)
                .unwrap()
                .await
                .unwrap()
                .unwrap()
                .state;
            let metric = |key: &str| match key {
                "level" => i64::from(state.level),
                "experience" => state.experience.try_into().unwrap(),
                _ => {
                    let name = key
                        .strip_prefix("stat.")
                        .or_else(|| key.strip_prefix("counter."))
                        .unwrap_or_else(|| panic!("unsupported character ranking metric {key}"));
                    if name == points {
                        return state.standing.points;
                    }
                    if name == monthly {
                        return if state.standing.month_period < period {
                            0
                        } else {
                            state.standing.points_month
                        };
                    }
                    let id = session.stat_id(name).unwrap();
                    i64::from(
                        state
                            .stats
                            .iter()
                            .find(|stat| stat.id == id)
                            .map_or(0, |stat| stat.value),
                    )
                }
            };
            scores.push((
                peer.name,
                metric(&row.score),
                row.tiebreak.as_deref().map_or(0, metric),
            ));
        }
    }
    scores.retain(|&(_, score, _)| score >= row.min_score);
    scores.sort_by_key(|&(_, score, tie)| {
        (
            if row.score == "grade" {
                i128::from(score)
            } else {
                -i128::from(score)
            },
            if row.tiebreak.as_deref() == Some("grade") {
                i128::from(tie)
            } else {
                -i128::from(tie)
            },
        )
    });
    scores.truncate(row.size);
    let page_size: usize = session.number("rankings.page_size", 10).try_into().unwrap();
    let expected: Vec<_> = scores
        .iter()
        .take(page_size)
        .enumerate()
        .map(|(i, &(name, score, _))| {
            let place = u32::try_from(i + 1).unwrap();
            let change = prior[0]
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .map_or(0, |entry| entry.place as i32 - place as i32);
            (name, score, place, change)
        })
        .collect();
    let page = &pages[0];
    let actual: Vec<_> = page
        .entries
        .iter()
        .map(|entry| {
            assert_eq!(entry.nation, session.scenario.nation);
            (entry.name.as_str(), entry.score, entry.place, entry.change)
        })
        .collect();
    assert_eq!(actual, expected, "ranking {} row scores", row.id);
    assert_eq!(usize::from(page.pages), scores.len().div_ceil(page_size).max(1));
    let mut ranked = false;
    for (page, bot) in pages.iter().zip([A, B]) {
        let name = if row.subject == Subject::Clan {
            session.scenario.clan.as_str()
        } else {
            bot
        };
        let expected = scores.iter().position(|&(entry, _, _)| entry == name).map(|i| {
            let place: u32 = (i + 1).try_into().unwrap();
            // CSS-091 (Q-2432): the own place carries its change as the entries do.
            let change = prior[0]
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .map_or(0, |entry| entry.place as i32 - place as i32);
            OwnRank {
                place,
                score: scores[i].1,
                change,
            }
        });
        ranked |= expected.is_some();
        assert_eq!(page.own, expected, "ranking {} own place for {bot}", row.id);
    }
    assert!(
        ranked,
        "ranking {} lists neither bot nor their clan; adjust the exit scenario for its score/min_score",
        row.id
    );
}

fn mark(session: &Session<'_>, pages: &BTreeMap<u8, [RankingPage; 2]>, bot: usize) -> u16 {
    let profile = &session.content().profile;
    let best_place = profile.str("rankings.mark_choice") == Some("best_place");
    profile
        .list("rankings.marks")
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let ProfileValue::Record(fields) = row else {
                return None;
            };
            let field = |name| match fields.get(name)? {
                ProfileValue::Int(n) => Some(*n),
                _ => None,
            };
            let nation = field("nation")?;
            let ranking: u8 = field("ranking")?.try_into().ok()?;
            let place = i64::from(pages.get(&ranking)?[bot].own.as_ref()?.place);
            ((nation == 0 || nation == i64::from(session.scenario.nation))
                && (field("from")?..=field("to")?).contains(&place))
            .then(|| (if best_place { place } else { 0 }, field("mark").unwrap()))
        })
        .min_by_key(|&(priority, _)| priority)
        .map_or(0, |(_, mark)| mark.try_into().unwrap())
}
