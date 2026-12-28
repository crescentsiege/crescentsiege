//! CSC-090 to CSC-092: ranking windows, request reuse and top-clan emblems.

#[path = "ranking_board.rs"]
pub(super) mod board;

use std::{collections::BTreeMap, num::NonZeroU8, sync::Arc};

use cs_formats::strings::format::{Formatter, Value};
use cs_world::zone::Emblem;

use crate::{
    front::{FrontRuntime, Screen},
    m11::{
        clan::uint_field,
        rankings::{self, Config, Group},
    },
    session::{
        m11::ClientMessage as Request,
        messages::ServerMessage as Reply,
        social::{OwnRank, RankClan, RankEntry},
    },
};

#[derive(Debug, Default)]
pub(super) struct State {
    windows: Vec<Window>,
    pages: BTreeMap<u8, Page>,
    sent: Option<f64>,
    top: Option<Top>,
    top_due: Option<f64>,
    /// CSC-090A (Q-2432): the ranking board.
    pub(super) board: board::State,
}

#[derive(Debug)]
struct Window {
    config: Arc<Config>,
    wanted: bool,
    down: bool,
    shown: Option<f64>,
}

#[derive(Debug)]
struct Page {
    received: f64,
    entries: Arc<[RankEntry]>,
    own: Option<OwnRank>,
}

#[derive(Debug)]
struct Top {
    ranking: u8,
    emblems: Vec<(NonZeroU8, u8, u32)>,
}

#[derive(Default)]
struct Row<'a> {
    place: Option<u32>,
    name: &'a str,
    clan: &'a str,
    score: Option<i64>,
    symbol: Option<String>,
}

impl FrontRuntime {
    pub(super) fn reset_rankings(&mut self) {
        let profile = &self.content.profile;
        self.clan.rankings = State {
            windows: rankings::rows(profile)
                .filter_map(|(name, row)| Config::new(name, row))
                .map(|config| Window {
                    config: Arc::new(config),
                    wanted: false,
                    down: false,
                    shown: None,
                })
                .collect(),
            top: profile.get("rankings.top_clans").and_then(|top| {
                Some(Top {
                    ranking: u8::try_from(uint_field(Some(top), "ranking")?).ok()?,
                    emblems: super::clan::list_field(Some(top), "emblems")
                        .into_iter()
                        .flatten()
                        .filter_map(|row| {
                            Some((
                                NonZeroU8::new(u8::try_from(uint_field(Some(row), "slot")?).ok()?)?,
                                u8::try_from(uint_field(Some(row), "nation")?).ok()?,
                                uint_field(Some(row), "place")?,
                            ))
                        })
                        .collect(),
                })
            }),
            ..State::default()
        };
    }

    pub(super) fn observe_rankings(&mut self, message: &Reply) {
        self.board_observe(message);
        match message {
            Reply::ZoneEntered { .. } if self.clan.rankings.top.is_some() => {
                self.clan.rankings.top_due = Some(self.time.now);
            }
            Reply::ZoneChange { .. } => {
                for window in &mut self.clan.rankings.windows {
                    window.wanted = false;
                    window.shown = None;
                }
                self.clan.rankings.top_due = None;
            }
            Reply::RankingPage {
                ranking,
                page: 0,
                entries,
                own,
                ..
            } if self
                .clan
                .rankings
                .top
                .as_ref()
                .is_some_and(|top| top.ranking == *ranking)
                || self
                    .clan
                    .rankings
                    .windows
                    .iter()
                    .any(|window| window.config.ranking == *ranking) =>
            {
                for row in entries {
                    if let Some(clan) = &row.clan {
                        self.advertise_symbol(clan.id, clan.symbol, false);
                    }
                }
                self.clan.rankings.pages.insert(
                    *ranking,
                    Page {
                        received: self.time.now,
                        entries: entries.clone().into(),
                        own: own.clone(),
                    },
                );
            }
            _ => {}
        }
    }

    pub(crate) fn ranking_input(&mut self, blocked: bool) {
        let Some(zone) = self
            .world_player()
            .map(|player| player.zone)
            .filter(|_| self.screen == Screen::World)
        else {
            return;
        };
        self.board_tick();
        let now = self.time.now;
        for index in 0..self.clan.rankings.windows.len() {
            let Some(window) = self.clan.rankings.windows.get(index) else {
                continue;
            };
            let config = Arc::clone(&window.config);
            let visible = self
                .clan_window(&config.name)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(cs_ui::windows::UiWindow::visible);
            let eligible = config.zones.is_empty() || config.zones.contains(&zone);
            let down = eligible && !blocked && self.input.frame.actions.contains(&config.action);
            let pressed = down && !window.down;
            let wanted = window.wanted && (visible || window.shown.is_none());
            let start = pressed && !wanted && self.clan_window(&config.name).is_some();
            let stop = !eligible || (if config.hold { !down } else { pressed && wanted });
            let open = start
                && (self
                    .clan
                    .rankings
                    .pages
                    .get(&config.ranking)
                    .is_some_and(|page| now - page.received <= 60.0)
                    || self.request_ranking(config.ranking));
            let Some(window) = self.clan.rankings.windows.get_mut(index) else {
                continue;
            };
            window.down = down;
            window.wanted = !stop && (wanted || open);
            if !window.wanted {
                window.shown = None;
                if visible {
                    self.clan_hide(&config.name);
                }
                continue;
            }
            let Some(page) = self.clan.rankings.pages.get(&config.ranking) else {
                continue;
            };
            // While waiting for a new answer an expired page must stay hidden.
            if window.shown.is_none() && now - page.received > 60.0 {
                continue;
            }
            window.shown = Some(page.received);
            if !visible {
                self.clan_show(&config.name, true);
            }
            self.render_ranking(&config);
        }
        let due = self.clan.rankings.top_due.is_some_and(|due| now >= due);
        if let Some(ranking) = self
            .clan
            .rankings
            .top
            .as_ref()
            .map(|top| top.ranking)
            .filter(|_| due)
        {
            self.request_ranking(ranking);
        }
    }

    /// CSC-091: a request through the gate `ranking` (1 s, never below `rankings.request_interval`), shared by every
    /// ranking request; false when the gate holds it back.
    fn send_ranking(&mut self, ranking: u8, nation: u8, page: u16) -> bool {
        let profile = &self.content.profile;
        let minimum = profile.float("rankings.request_interval").unwrap_or(1.0);
        let gate = profile.float("social.gates.ranking").unwrap_or(1.0).max(minimum);
        let now = self.time.now;
        if self.clan.rankings.sent.is_some_and(|last| now < last + gate)
            || !self.clan_send(Request::RankingRequest {
                ranking,
                nation,
                page,
            })
        {
            return false;
        }
        self.clan.rankings.sent = Some(now);
        true
    }

    fn request_ranking(&mut self, ranking: u8) -> bool {
        let refresh = self
            .content
            .profile
            .float("rankings.top_refresh")
            .unwrap_or(600.0);
        let now = self.time.now;
        if !self.send_ranking(ranking, 0, 0) {
            return false;
        }
        if self
            .clan
            .rankings
            .top
            .as_ref()
            .is_some_and(|top| top.ranking == ranking)
            && self.clan.rankings.top_due.is_some_and(|due| now >= due)
        {
            self.clan.rankings.top_due = Some(now + refresh);
        }
        true
    }

    fn render_ranking(&mut self, config: &Config) {
        let Some(page) = self.clan.rankings.pages.get(&config.ranking) else {
            return;
        };
        let entries = Arc::clone(&page.entries);
        let own = page.own.clone();
        let local = self.world_player().map(|p| &p.character.summary);
        let nation = local.map_or(0, |local| local.nation);
        let name = self
            .world_entities()
            .and_then(|entities| entities.own_entity())
            .map(|own| own.name.as_str())
            .or_else(|| local.map(|local| local.name.as_str()))
            .unwrap_or_default()
            .to_owned();
        let clan = self
            .clan
            .record
            .as_ref()
            .map(|record| (record.id, record.symbol, record.name.clone()));
        for group in &config.groups {
            let mut rows = entries.iter().filter(|row| row.nation == group.nation);
            for index in 0..config.rows {
                let row = rows.next().map_or_else(Row::default, |entry| Row {
                    name: &entry.name,
                    place: Some(entry.place),
                    score: Some(entry.score),
                    clan: entry.clan.as_ref().map_or("", |clan| &clan.name),
                    symbol: entry
                        .clan
                        .as_ref()
                        .and_then(|clan| self.symbol_texture(clan.id, clan.symbol)),
                });
                self.rank_row(config, group, index, row, true);
            }
            if let Some(index) = config.own {
                let show = group.nation == nation;
                let row = if show {
                    Row {
                        name: &name,
                        place: own.as_ref().map(|own| own.place),
                        score: own.as_ref().map(|own| own.score),
                        clan: clan.as_ref().map_or("", |(_, _, name)| name),
                        symbol: clan
                            .as_ref()
                            .and_then(|(id, symbol, _)| self.symbol_texture(*id, *symbol)),
                    }
                } else {
                    Row::default()
                };
                self.rank_row(config, group, index, row, show);
            }
        }
    }

    fn rank_row(&mut self, config: &Config, group: &Group, index: usize, row: Row<'_>, show: bool) {
        let [place, mark, name, clan, score] = config.cells(group, index);
        let score_text = row.score.map_or_else(String::new, |score| {
            let args = [("score", Value::Int(score))];
            config
                .score_text
                .as_deref()
                .and_then(|id| self.clan_string(id, &args))
                .unwrap_or_else(|| {
                    Formatter::new(&self.options.language)
                        .format("{score:int:grouped}", |_| Some(Value::Int(score)))
                })
        });
        for (control, value) in [
            (
                place,
                row.place.map(|place| place.to_string()).unwrap_or_default(),
            ),
            (name, row.name.to_owned()),
            (clan, row.clan.to_owned()),
            (score, score_text),
        ] {
            self.clan_control_show(&config.name, &control, show);
            self.clan_set_text(&config.name, &control, value);
        }
        self.clan_image(&config.name, &mark, row.symbol);
    }

    pub(crate) fn own_top_clan(&self) -> bool {
        let Some(record) = &self.clan.record else {
            return false;
        };
        self.top_ranking().is_some_and(|(_, entries)| {
            entries
                .iter()
                .any(|entry| entry.place == 1 && entry.clan.as_ref().is_some_and(|clan| clan.id == record.id))
        })
    }

    fn top_ranking(&self) -> Option<(&Top, &[RankEntry])> {
        let top = self.clan.rankings.top.as_ref()?;
        let page = self.clan.rankings.pages.get(&top.ranking)?;
        Some((top, &page.entries))
    }

    /// Flag slot overrides, available to both the live scene and headless acceptance hosts.
    pub fn top_clan_emblems(&self) -> Vec<(NonZeroU8, Emblem)> {
        let Some((top, entries)) = self.top_ranking() else {
            return Vec::new();
        };
        top.emblems
            .iter()
            .map(|&(slot, nation, place)| {
                let image = entries
                    .iter()
                    .find(|entry| entry.nation == nation && entry.place == place)
                    .and_then(|entry| entry.clan.as_ref())
                    .and_then(|RankClan { id, symbol, .. }| self.symbol_texture(*id, *symbol));
                (slot, image.map_or(Emblem::Hidden, Emblem::Texture))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

    use super::*;
    use crate::front::social_test::Fixture;

    fn fixture() -> Fixture {
        Fixture::new(
            r#"
rankings.request_interval=3
rankings.top_refresh=5
rankings.top_clans={ranking=2,emblems=[{nation=1,place=1,slot=1},{nation=2,place=1,slot=2}]}
rankings.windows=[{window="test_ranks", ranking=1, open="hold", action="show_ranks", groups=[], rows=1, ids={place="p{n}",mark="m{n}",name="n{n}",clan="c{n}",score="s{n}"}}]
clans.symbol.size=[8,8]
"#,
            &[("test_ranks", &[])],
            |_| {},
        )
    }

    fn page(ranking: u8, entries: Vec<p::RankEntry>) -> Reply {
        Reply::RankingPage(p::RankingPage {
            ranking,
            page: 0,
            pages: 1,
            computed: 25,
            entries,
            own: None,
        })
    }

    fn ranking(ranking: u8) -> Request {
        Request::RankingRequest(p::RankingRequest {
            ranking,
            nation: 0,
            page: 0,
        })
    }

    fn hold(f: &mut Fixture, down: bool) {
        f.front.input.frame.actions = if down { vec!["show_ranks".into()] } else { vec![] };
        f.front.ranking_input(false);
    }

    #[test]
    fn t_csc_091_ranking_reuses_reply_through_sixty_seconds() {
        let mut f = fixture();
        hold(&mut f, true);
        assert_eq!(f.requests(), [ranking(1)]);
        assert!(!f.visible("test_ranks"));
        f.reply(page(1, vec![]));
        hold(&mut f, true);
        assert!(f.visible("test_ranks"));
        hold(&mut f, false);
        f.at(60.0);
        hold(&mut f, true);
        assert!(f.visible("test_ranks"));
        assert!(f.requests().is_empty());
        hold(&mut f, false);
        f.at(60.1);
        hold(&mut f, true);
        assert!(!f.visible("test_ranks"));
        assert_eq!(f.requests(), [ranking(1)]);
    }

    #[test]
    fn t_csc_092_top_refresh_waits_for_shared_gate_and_maps_emblem_slots() {
        let mut f = fixture();
        hold(&mut f, true);
        assert_eq!(f.requests(), [ranking(1)]);
        f.reply(Reply::ZoneEntered(p::ZoneEntered { zone: 7 }));
        f.at(2.9);
        hold(&mut f, false);
        assert!(f.requests().is_empty());
        f.at(3.0);
        hold(&mut f, false);
        assert_eq!(f.requests(), [ranking(2)]);
        f.reply(page(
            2,
            vec![p::RankEntry {
                place: 1,
                nation: 1,
                name: "Paper Lanterns".into(),
                clan: Some(p::RankClan {
                    id: 9,
                    name: "Paper Lanterns".into(),
                    symbol: 1,
                }),
                score: 50,
                change: 0,
            }],
        ));
        f.reply(Reply::ClanSymbol(p::ClanSymbol {
            clan: 9,
            version: 1,
            width: 8,
            height: 8,
            pixels: vec![255; 256],
        }));
        assert_eq!(
            f.front.top_clan_emblems(),
            [
                (
                    NonZeroU8::new(1).unwrap(),
                    Emblem::Texture(crate::m11::symbols::texture_id(9))
                ),
                (NonZeroU8::new(2).unwrap(), Emblem::Hidden),
            ]
        );
        f.at(7.9);
        hold(&mut f, false);
        assert!(f.requests().is_empty());
        f.at(8.0);
        hold(&mut f, false);
        assert_eq!(f.requests(), [ranking(2)]);
    }
}
