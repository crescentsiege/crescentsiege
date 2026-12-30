use std::time::Duration;

use cs_formats::table::{KeyRef, RowRef, Value};
use cs_profile::ProfileValue;
use cs_proto::{OwnRank, RankClan, RankEntry, RankingPage, RankingRequest};
use cs_storage::rankings::{Compute, Definition, Metric, OnlineValues, Snapshot, Subject};
use cs_world::environment::Date;

use crate::content::{ContentBundle, ContentError};

use super::{
    api::{ClanError, ClanService, RankingPlace, RankingSubject},
    *,
};

#[derive(Debug)]
pub(super) struct Settings {
    rows: BTreeMap<u8, Row>,
    page_size: u16,
    request_interval: Duration,
    marks: Vec<Mark>,
    best_mark_place: bool,
    month_reset: bool,
}

#[derive(Debug)]
struct Row {
    definition: Definition,
    every: i64,
    at_midnight: bool,
    public: bool,
    clan_places: Option<u16>,
}

#[derive(Debug)]
struct Mark {
    ranking: u8,
    nation: u8,
    from: u32,
    to: u32,
    mark: u16,
}

impl Settings {
    pub(super) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let profile = &content.profile;
        let page_size = profile.int("rankings.page_size").unwrap_or(10) as u16;
        let nations = content
            .tables
            .get("nations")
            .map_or(2, |table| table.rows().count());
        let mut rows = BTreeMap::new();
        for row in content
            .tables
            .get("rankings")
            .into_iter()
            .flat_map(|table| table.rows())
        {
            let KeyRef::U32(id) = row.key() else { continue };
            let id = id as u8;
            let definition = Row::load(content, row)
                .map_err(|error| ContentError::Profile(format!("ranking {id}: {error}")))?;
            if definition.public
                && definition.definition.by_nation
                && nations * usize::from(page_size.min(definition.definition.size)) > 400
            {
                return Err(ContentError::Profile(format!(
                    "ranking {id} exceeds the combined public page limit"
                )));
            }
            rows.insert(id, definition);
        }
        let marks = profile
            .list("rankings.marks")
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let field = |name| match fields.get(name)? {
                    ProfileValue::Int(value) => Some(*value),
                    _ => None,
                };
                Some(Mark {
                    ranking: field("ranking")? as u8,
                    nation: field("nation")? as u8,
                    from: field("from")? as u32,
                    to: field("to")? as u32,
                    mark: field("mark")? as u16,
                })
            })
            .collect();
        Ok(Self {
            rows,
            page_size,
            marks,
            best_mark_place: profile.str("rankings.mark_choice") == Some("best_place"),
            month_reset: profile.bool("points.month_reset").unwrap_or(true),
            request_interval: Duration::from_secs_f64(
                profile.float("rankings.request_interval").unwrap_or(1.0),
            ),
        })
    }
}

impl Row {
    fn load(content: &ContentBundle, row: RowRef<'_>) -> Result<Self, String> {
        let uint = |key, fallback| match row.get(key) {
            Some(Value::UInt(number)) => number,
            _ => fallback,
        };
        let text = |key| match row.get(key) {
            Some(Value::Str(name) | Value::Enum { name, .. }) => Some(name),
            _ => None,
        };
        let boolean = |key, fallback| match row.get(key) {
            Some(Value::Bool(value)) => value,
            _ => fallback,
        };
        let subject = match text("subject") {
            Some("clan") => Subject::Clan,
            Some("clan_member") => Subject::ClanMember,
            _ => Subject::Character,
        };
        let points = crate::war::points::counter_name(&content.profile);
        let monthly = content
            .profile
            .str("points.month_stat")
            .unwrap_or("national_points_month");
        let metric = |score: &str| {
            let metric = match (subject, score) {
                (Subject::Clan, "points") => Some(Metric::Points),
                (Subject::Clan, "members") => Some(Metric::Members),
                (Subject::Clan, "grade") => Some(Metric::Grade),
                (Subject::Clan, _) => None,
                (_, "level") => Some(Metric::Level),
                (_, "experience") => Some(Metric::Experience),
                (_, name) => crate::war::ranking_metric(content, name).or_else(|| {
                    name.split_once('.').and_then(|(kind, key)| match kind {
                        "stat" | "counter" if key == points => Some(Metric::NationalPoints),
                        "stat" | "counter" if key == monthly => Some(Metric::NationalPointsMonth),
                        "stat" => content
                            .tables
                            .get(cs_profile::engine::server::STATS)?
                            .rows()
                            .find_map(|row| {
                                let KeyRef::U32(id) = row.key() else { return None };
                                (row.get("key") == Some(Value::Str(key))).then_some(Metric::Stat(id as u16))
                            }),
                        _ => None,
                    })
                }),
            };
            metric.ok_or_else(|| format!("unknown value key {score}"))
        };
        let score = metric(text("score").unwrap_or_default())?;
        let tiebreak = text("tiebreak").map(metric).transpose()?;
        let min_score = match row.get("min_score") {
            Some(Value::Int(value)) => value,
            _ => 1,
        };
        Ok(Self {
            definition: Definition {
                subject,
                score,
                tiebreak,
                min_score,
                by_nation: text("partition") == Some("nation"),
                size: uint("size", 100) as u16,
                exclude_gm: boolean("exclude_gm", true),
            },
            every: uint("every", 86_400) as i64,
            public: boolean("public", true),
            at_midnight: boolean("at_midnight", false),
            clan_places: (subject == Subject::Clan && boolean("sets_clan_ranking", false))
                .then(|| uint("clan_places", 5) as u16),
        })
    }
}

impl ClanService {
    /// The timestamp of the snapshot published to RankingRequest.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn ranking_computed_for_test(&self, id: u8) -> Option<i64> {
        self.0
            .lock()
            .rank_lists
            .get(&id)
            .map(|snapshot| snapshot.computed)
    }

    /// REF-030 (Q-1035, Q-1987): a capture start's `rank_mark` becomes the character's tag rank mark (CSS-095)
    /// without a place in any list, so the ranking's pages and the board's `ranking:` section show only what a
    /// computation listed (CSS-090, CSS-093, WAR-075). The next computation of `ranking` ends it, as a
    /// computation sets every mark. Held in memory only; set it before the character enters.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn seed_rank_mark_for_test(&self, character: CharId, ranking: u8, mark: u16) -> Result<(), String> {
        if !self.0.settings.ranks.rows.contains_key(&ranking) {
            return Err(format!("ranking {ranking} is not defined"));
        }
        let mut state = self.0.lock();
        state.seeded_marks.insert(character, (ranking, mark));
        state.revision = state.revision.wrapping_add(1);
        Ok(())
    }

    pub(crate) fn has_rankings(&self) -> bool {
        !self.0.settings.ranks.rows.is_empty()
    }

    /// `sets` counts the world clock's `clock` sets: only a midnight the running clock crosses computes an
    /// `at_midnight` ranking, and a set re-bases the remembered day without computing (Q-1988).
    pub(crate) fn tick_rankings(&self, (day, sets): (Date, u64), now: i64) {
        let mut state = self.0.lock();
        // At startup midnight rankings wait for the next game day; after a clock set, for the day after the set one.
        let rebase = state.rank_clock_sets.replace(sets) != Some(sets);
        for (&id, row) in &self.0.settings.ranks.rows {
            if row.at_midnight {
                if rebase {
                    state.rank_days.insert(id, day);
                } else {
                    state.rank_days.entry(id).or_insert(day);
                }
            }
        }
        if state.rank_running {
            return;
        }
        let Some((&id, row)) = self.0.settings.ranks.rows.iter().find(|&(&id, row)| {
            if row.at_midnight {
                state.rank_days.get(&id) != Some(&day)
            } else {
                row.every != 0
                    && state
                        .rank_lists
                        .get(&id)
                        .is_none_or(|list| now.saturating_sub(list.computed) >= row.every)
            }
        }) else {
            return;
        };
        if row.at_midnight {
            state.rank_days.insert(id, day);
        }
        state.rank_running = true;
        let service = self.clone();
        tokio::spawn(async move {
            if let Err(error) = service.run_ranking(id, now).await {
                tracing::warn!(ranking = id, %error, "ranking computation failed");
            }
        });
    }

    pub(crate) async fn compute_ranking(&self, id: u8) -> Result<(), ClanError> {
        if !self.0.settings.ranks.rows.contains_key(&id) {
            return Err(ClanError::Refused(SocialCode::NotAllowed));
        }
        {
            let mut state = self.0.lock();
            if state.rank_running {
                return Err(ClanError::Refused(SocialCode::Busy));
            }
            state.rank_running = true;
        }
        let service = self.clone();
        tokio::spawn(crate::panics::handled(async move {
            service.run_ranking(id, crate::login::now()).await
        }))
        .await
        .map_err(|_| ClanError::Refused(SocialCode::Other))?
    }

    async fn run_ranking(&self, id: u8, started: i64) -> Result<(), ClanError> {
        let result = self.compute_snapshot(id, started).await;
        let mut state = self.0.lock();
        state.rank_running = false;
        state.rank_clan_write = false;
        result
    }

    async fn compute_snapshot(&self, id: u8, started: i64) -> Result<(), ClanError> {
        let settings = &self.0.settings;
        let row = settings
            .ranks
            .rows
            .get(&id)
            .ok_or(ClanError::Refused(SocialCode::NotAllowed))?;
        let request = {
            let state = self.0.lock();
            let online = if row.definition.subject == Subject::Clan {
                BTreeMap::new()
            } else {
                state
                    .online
                    .values()
                    .filter(|peer| peer.resident_zone().is_some())
                    .map(|peer| {
                        let saved = peer.state.borrow();
                        (
                            peer.char_id,
                            OnlineValues {
                                level: saved.level,
                                experience: saved.experience,
                                stats: saved.stats.clone(),
                                standing: saved.standing,
                                gm: peer.gm_level() != cs_storage::GmLevel::Player,
                            },
                        )
                    })
                    .collect()
            };
            let previous = state
                .rank_places
                .get(&id)
                .into_iter()
                .flatten()
                .map(|(&id, place)| (id, place.place as u16))
                .collect();
            self.0.submit(store::Request::ComputeRanking(Box::new(Compute {
                world: self.0.world,
                started,
                definition: row.definition.clone(),
                month_reset: settings.ranks.month_reset,
                online,
                previous,
            })))
        };
        let reply = request.map_err(|_| ClanError::Refused(SocialCode::Other))?;
        let WorldResponse::Clan(store::Response::Ranking(snapshot)) =
            reply.await.map_err(|_| ClanError::Refused(SocialCode::Other))?
        else {
            return Err(ClanError::Refused(SocialCode::Other));
        };
        self.commit_ranking(id, row.clan_places, snapshot).await
    }

    async fn commit_ranking(
        &self,
        id: u8,
        clan_places: Option<u16>,
        snapshot: Snapshot,
    ) -> Result<(), ClanError> {
        let places = places(&snapshot);
        let (changes, write) = loop {
            {
                let mut state = self.0.lock();
                if clan_places.is_none() || state.busy_clans.is_empty() && state.creating.is_empty() {
                    state.rank_clan_write = clan_places.is_some();
                    let changes = clan_places
                        .map_or_else(Vec::new, |max| self.ranking_clan_changes(&state, max, &places));
                    let write = self
                        .0
                        .submit(store::Request::CommitRanking {
                            world: self.0.world,
                            ranking: id,
                            snapshot: snapshot.clone(),
                            clan_changes: changes.clone(),
                        })
                        .map_err(|_| ClanError::Refused(SocialCode::Other))?;
                    break (changes, write);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let WorldResponse::Clan(store::Response::Done) =
            write.await.map_err(|_| ClanError::Refused(SocialCode::Other))?
        else {
            return Err(ClanError::Refused(SocialCode::Other));
        };
        let mut state = self.0.lock();
        state.rank_places.insert(id, places);
        self.war_ranking(&state, id, &snapshot);
        state.rank_lists.insert(id, snapshot);
        #[cfg(feature = "test-hooks")]
        state.seeded_marks.retain(|_, &mut (ranking, _)| ranking != id);
        state.revision = state.revision.wrapping_add(1);
        let mut alliances = BTreeSet::new();
        for change in changes {
            let clan = change.clan.id;
            let previous = state
                .clans
                .get(&clan)
                .map(|group| (group.record.tier, group.record.grade));
            alliances.extend(state.alliance_affected(&change.alliances));
            state.apply(&change);
            if previous != Some((change.clan.tier, change.clan.grade)) {
                if let Some(group) = state.clans.get(&clan) {
                    for &id in group.members.keys() {
                        state.send_info(&self.0.settings, id);
                    }
                }
                state.event(
                    clan,
                    None,
                    event(ClanEventKind::Tier, None, None, Some(i64::from(change.clan.tier))),
                );
            }
        }
        for clan in alliances {
            if let Some(group) = state.clans.get(&clan) {
                for &id in group.members.keys() {
                    state.send(id, state.relations(id));
                    state.send_info(&self.0.settings, id);
                }
            }
        }
        Ok(())
    }

    fn ranking_clan_changes(
        &self,
        state: &State,
        max: u16,
        places: &BTreeMap<u64, RankingPlace>,
    ) -> Vec<store::Change> {
        let settings = &self.0.settings;
        let mut changes = Vec::new();
        let mut leaving = BTreeSet::new();
        for group in state.clans.values() {
            let mut change = group.change();
            let clan = &mut change.clan;
            clan.ranking = places
                .get(&u64::from(clan.id))
                .filter(|place| place.place <= u32::from(max))
                .map_or(0, |place| place.place as u16);
            self.regrade(clan, group.member_count(), &self.0.rules, true);
            let old = &group.record;
            if clan.alliance != 0 && !settings.feature(clan.tier, "alliance") {
                leaving.insert(clan.id);
            }
            if (clan.tier, clan.grade, clan.ranking, clan.automatic)
                != (old.tier, old.grade, old.ranking, old.automatic)
            {
                changes.push(change);
            }
        }
        let mut edits = BTreeSet::new();
        for clan in leaving.iter().copied() {
            let mut detached = state.detach_alliance(clan);
            if let Some(alliance) = state.clans.get(&clan).map(|group| group.record.alliance) {
                let remaining = state
                    .clans
                    .values()
                    .filter(|group| group.record.alliance == alliance && !leaving.contains(&group.record.id))
                    .take(2)
                    .count();
                if remaining < 2 {
                    detached.extend(
                        state
                            .clans
                            .values()
                            .filter(|group| group.record.alliance == alliance)
                            .map(|group| (group.record.id, 0)),
                    );
                }
            }
            edits.extend(detached);
        }
        if let Some(change) = changes.first_mut() {
            change.alliances.extend(edits);
        }
        changes
    }

    pub(super) fn ranking_request(
        &self,
        state: &mut State,
        id: CharId,
        q: RankingRequest,
        now: Instant,
    ) -> Result<(), SocialCode> {
        let settings = &self.0.settings;
        if !state.admit_interval(id, RequestInterval::Ranking, now, settings.ranks.request_interval) {
            return Ok(());
        }
        if settings.ranks.rows.get(&q.ranking).is_none_or(|row| !row.public) {
            return Err(SocialCode::NotAllowed);
        }
        let page = state
            .rank_page(settings, q.ranking, q.nation, q.page, id)
            .ok_or(SocialCode::NotAllowed)?;
        state.send(id, ServerMessage::RankingPage(page));
        Ok(())
    }

    pub(crate) fn ranking_report(&self, ranking: u8, nation: u8, id: CharId) -> Option<Vec<String>> {
        let state = self.0.lock();
        let page = state.rank_page(&self.0.settings, ranking, nation, 0, id)?;
        Some(
            page.entries
                .into_iter()
                .map(|entry| format!("{} {} {} {}", entry.nation, entry.place, entry.name, entry.score))
                .collect(),
        )
    }
}

pub(super) fn places(snapshot: &Snapshot) -> BTreeMap<u64, RankingPlace> {
    snapshot
        .lists
        .values()
        .flatten()
        .map(|entry| {
            (
                entry.subject,
                RankingPlace {
                    nation: entry.nation,
                    place: u32::from(entry.place),
                    score: entry.score,
                    change: entry.change,
                },
            )
        })
        .collect()
}

impl Settings {
    pub(super) fn national_clan(&self, id: u8) -> bool {
        self.rows
            .get(&id)
            .is_some_and(|row| row.definition.subject == Subject::Clan && row.definition.by_nation)
    }
}

impl State {
    pub(super) fn rank_place(
        &self,
        settings: &super::Settings,
        ranking: u8,
        subject: RankingSubject,
    ) -> Option<RankingPlace> {
        let row = settings.ranks.rows.get(&ranking)?;
        let id = match (row.definition.subject, subject) {
            (Subject::Clan, RankingSubject::Clan(id)) => u64::from(id),
            (Subject::Character | Subject::ClanMember, RankingSubject::Character(id)) => id.0,
            _ => return None,
        };
        self.rank_places.get(&ranking)?.get(&id).copied()
    }

    fn rank_subject(&self, subject: Subject, id: CharId) -> RankingSubject {
        match subject {
            Subject::Clan => RankingSubject::Clan(self.membership.get(&id).copied().unwrap_or(0)),
            _ => RankingSubject::Character(id),
        }
    }

    pub(super) fn rank_mark(&self, settings: &super::Settings, id: CharId) -> u16 {
        #[cfg(feature = "test-hooks")]
        if let Some(&(_, mark)) = self.seeded_marks.get(&id) {
            return mark;
        }
        let mut matching = settings.ranks.marks.iter().filter_map(|mark| {
            let row = settings.ranks.rows.get(&mark.ranking)?;
            let place = self.rank_place(
                settings,
                mark.ranking,
                self.rank_subject(row.definition.subject, id),
            )?;
            ((mark.from..=mark.to).contains(&place.place)
                && (mark.nation == 0 || mark.nation == place.nation))
                .then_some((place.place, mark.mark))
        });
        let selected = if settings.ranks.best_mark_place {
            // min_by_key keeps the earlier row on ties.
            matching.min_by_key(|&(place, _)| place)
        } else {
            matching.next()
        };
        selected.map_or(0, |(_, mark)| mark)
    }

    fn rank_page(
        &self,
        settings: &super::Settings,
        ranking: u8,
        nation: u8,
        request_page: u16,
        id: CharId,
    ) -> Option<RankingPage> {
        let row = settings.ranks.rows.get(&ranking)?;
        let size = usize::from(settings.ranks.page_size);
        let mut reply = RankingPage {
            ranking,
            page: 0,
            pages: 1,
            computed: 0,
            entries: Vec::new(),
            own: None,
        };
        let Some(snapshot) = self.rank_lists.get(&ranking) else {
            return Some(reply);
        };
        reply.computed = snapshot.computed.max(0) as u64;
        let selected = || {
            snapshot
                .lists
                .iter()
                .filter(|&(partition, _)| !row.definition.by_nation || nation == 0 || nation == *partition)
        };
        reply.pages = selected()
            .map(|(_, list)| list.len().div_ceil(size) as u16)
            .max()
            .unwrap_or(1)
            .max(1);
        reply.page = request_page.min(reply.pages - 1);
        let offset = usize::from(reply.page) * size;
        reply.entries = selected()
            .flat_map(|(_, list)| list.iter().skip(offset).take(size))
            .take(400)
            .map(|entry| {
                let clan = self.clans.get(&entry.clan).map(|group| RankClan {
                    id: entry.clan,
                    name: group.record.name.clone(),
                    symbol: group.record.symbol.version,
                });
                RankEntry {
                    place: u32::from(entry.place),
                    nation: entry.nation,
                    name: entry.name.clone(),
                    clan,
                    score: entry.score,
                    change: entry.change,
                }
            })
            .collect();
        reply.own = self
            .rank_place(settings, ranking, self.rank_subject(row.definition.subject, id))
            .map(|place| OwnRank {
                place: place.place,
                score: place.score,
                change: place.change,
            });
        Some(reply)
    }
}
