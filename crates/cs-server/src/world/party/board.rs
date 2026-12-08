use super::*;
use cs_proto::{
    BoardAction, BoardEntry, BoardJoinAnswer, BoardJoinAsked, BoardJoinDeclined, BoardList, BoardQuery,
    BoardQueryKind, BoardRegister, BoardResult, Notice,
};

use super::settings::BoardSettings;

#[derive(Debug)]
pub(super) struct Entry {
    pub kind: BoardKind,
    wanted: u32,
    message: String,
    order: u64,
    registered: Instant,
    next_advert: Instant,
}

#[derive(Debug)]
pub(super) struct JoinAsk {
    pub party: u32,
    until: Instant,
}

pub(super) type Advert = (u8, ServerMessage);

impl State {
    pub(super) fn register(
        &mut self,
        owner: CharId,
        request: BoardRegister,
        settings: &Settings,
        now: Instant,
    ) {
        let kind = request.kind;
        let previous = self.board.get(&owner);
        let action = if previous.is_some() {
            BoardAction::Update
        } else {
            BoardAction::Register
        };
        let message = settings.board.text.sanitize(&request.message);
        let party = self.party(owner);
        let code = match kind {
            BoardKind::Seeker if party.is_some() => PartyCode::Busy,
            BoardKind::Party if party.is_none_or(|party| party.leader != owner) => PartyCode::NotLeader,
            BoardKind::Party if party.is_some_and(|p| p.members.len() >= usize::from(settings.max_size)) => {
                PartyCode::Full
            }
            _ if previous.is_none() && self.board.len() >= settings.board.max_entries => PartyCode::Full,
            _ if message.is_empty() => PartyCode::NotAllowed,
            _ => PartyCode::Ok,
        };
        if code == PartyCode::Ok {
            self.next_entry = self.next_entry.saturating_add(1);
            self.board.insert(
                owner,
                Entry {
                    kind,
                    wanted: if kind == BoardKind::Party {
                        request.wanted & settings.board.wanted_mask
                    } else {
                        0
                    },
                    message,
                    order: self.next_entry,
                    registered: now,
                    next_advert: now + settings.board.advert_interval,
                },
            );
        }
        self.send(
            owner,
            ServerMessage::BoardResult(BoardResult { action, kind, code }),
        );
    }

    pub(super) fn remove_entry(&mut self, owner: CharId, leaving: Option<&ZoneSession>) {
        let Some(entry) = self.board.remove(&owner) else {
            return;
        };
        let message = ServerMessage::BoardResult(BoardResult {
            action: BoardAction::Removed,
            kind: entry.kind,
            code: PartyCode::Ok,
        });
        if let Some(session) = leaving {
            session.send_party(message);
        } else {
            self.send(owner, message);
        }
    }

    pub(super) fn manual_remove(&mut self, owner: CharId) {
        let (kind, code) = self
            .board
            .remove(&owner)
            .map_or((BoardKind::Seeker, PartyCode::NotMember), |entry| {
                (entry.kind, PartyCode::Ok)
            });
        self.send(
            owner,
            ServerMessage::BoardResult(BoardResult {
                action: BoardAction::Remove,
                kind,
                code,
            }),
        );
    }

    pub(super) fn query(
        &mut self,
        viewer: CharId,
        request: BoardQuery,
        settings: &BoardSettings,
        now: Instant,
    ) {
        let Some(player) = self.players.get_mut(&viewer) else {
            return;
        };
        if player.next_query.is_some_and(|until| until > now) {
            return;
        }
        player.next_query = Some(now + settings.query_interval);
        let nation = player.session.nation;
        let mut rows: Vec<_> = self
            .board
            .iter()
            .filter_map(|(&owner, entry)| {
                let player = self.players.get(&owner)?;
                let member = player.member(owner, None);
                if (!settings.world_scope && nation != member.nation)
                    || !matches!(
                        (request.kind, entry.kind),
                        (BoardQueryKind::All, _)
                            | (BoardQueryKind::Seekers, BoardKind::Seeker)
                            | (BoardQueryKind::Parties, BoardKind::Party)
                    )
                    || request.zone.is_some_and(|zone| zone != member.zone)
                    || (request.level_band != 0
                        && !settings
                            .level_bands
                            .get(usize::from(request.level_band - 1))
                            .is_some_and(|&(low, high)| (low..=high).contains(&member.level)))
                {
                    return None;
                }
                Some((
                    entry.order,
                    BoardEntry {
                        owner: owner.0,
                        name: member.name,
                        kind: entry.kind,
                        level: member.level,
                        class: member.class,
                        wanted: entry.wanted,
                        zone: member.zone,
                        nation: member.nation,
                        message: entry.message.clone(),
                        members: self.party(owner).map_or(0, |p| p.members.len() as u8),
                    },
                ))
            })
            .collect();
        rows.sort_unstable_by_key(|(order, _)| *order);
        let pages = rows.len().div_ceil(settings.page_size).max(1) as u16;
        let page = request.page.min(pages - 1);
        let entries = rows
            .into_iter()
            .skip(usize::from(page) * settings.page_size)
            .take(settings.page_size)
            .map(|(_, entry)| entry)
            .collect();
        self.send(
            viewer,
            ServerMessage::BoardList(BoardList { page, pages, entries }),
        );
    }

    pub(super) fn ask(
        &mut self,
        service: &Parties,
        seeker: CharId,
        name: &str,
        views: &RuleViews,
        now: Instant,
    ) {
        let result = self.check_ask(service, seeker, name, views);
        let (leader, party) = match result {
            Ok(pair) => pair,
            Err(code) => {
                self.decline_ask(seeker, name, code);
                return;
            }
        };
        if self.asks.contains_key(&(leader, seeker)) {
            return;
        }
        if self.asks.keys().filter(|(target, _)| *target == leader).count() >= 16 {
            self.decline_ask(seeker, name, PartyCode::Busy);
            return;
        }
        let Some(player) = self.players.get(&seeker) else {
            return;
        };
        let from = BoardJoinAsked {
            from: seeker.0,
            name: player.session.name(),
            level: player.session.state.borrow().level,
            class: player.session.party_vitals().class,
        };
        self.asks.insert(
            (leader, seeker),
            JoinAsk {
                party,
                until: now + service.settings.board.join_timeout,
            },
        );
        self.send(leader, ServerMessage::BoardJoinAsked(from));
    }

    fn check_ask(
        &self,
        service: &Parties,
        seeker: CharId,
        name: &str,
        views: &RuleViews,
    ) -> Result<(CharId, u32), PartyCode> {
        if self.membership.contains_key(&seeker) {
            return Err(PartyCode::Busy);
        }
        let leader = self.find(name).ok_or(PartyCode::NotFound)?;
        let party = self
            .party(leader)
            .filter(|p| p.leader == leader)
            .ok_or(PartyCode::NotFound)?;
        if self.asks.contains_key(&(leader, seeker)) {
            return Ok((leader, party.id));
        }
        if !service.settings.board.join_any_leader && !self.board.contains_key(&leader) {
            return Err(PartyCode::NotFound);
        }
        self.has_room(leader, &service.settings)?;
        let inviter = self.players.get(&leader).ok_or(PartyCode::NotFound)?;
        let invitee = self.players.get(&seeker).ok_or(PartyCode::NotFound)?;
        if inviter.blocks(invitee, service.settings.blocks_max) {
            return Err(PartyCode::Declined);
        }
        self.check_rules(service, inviter, invitee, views, true)?;
        Ok((leader, party.id))
    }

    pub(super) fn answer_ask(
        &mut self,
        service: &Parties,
        leader: CharId,
        request: BoardJoinAnswer,
        views: &RuleViews,
        now: Instant,
    ) {
        let seeker = CharId(request.seeker);
        let Some(ask) = self.asks.remove(&(leader, seeker)) else {
            return;
        };
        let Some(player) = self.players.get(&leader) else {
            return;
        };
        let name = player.session.name();
        let result = if !request.accept {
            Err(PartyCode::Declined)
        } else if self.party(leader).is_none_or(|p| p.leader != leader) {
            Err(PartyCode::NotFound)
        } else {
            self.accept(service, (leader, seeker), Some(ask.party), views, now)
        };
        if let Err(code) = result {
            self.decline_ask(seeker, &name, code);
        }
    }

    fn decline_ask(&self, seeker: CharId, name: &str, code: PartyCode) {
        self.send(
            seeker,
            ServerMessage::BoardJoinDeclined(BoardJoinDeclined {
                leader: name.into(),
                code,
            }),
        );
    }

    pub(super) fn close_asks(&mut self, leader: CharId) {
        let seekers: Vec<_> = self
            .asks
            .keys()
            .filter_map(|&(target, seeker)| (target == leader).then_some(seeker))
            .collect();
        for seeker in seekers {
            self.asks.remove(&(leader, seeker));
            if let Some(player) = self.players.get(&leader) {
                self.decline_ask(seeker, &player.session.name(), PartyCode::NotFound);
            }
        }
    }

    pub(super) fn expire_board(&mut self, settings: &BoardSettings, now: Instant) {
        if !settings.entry_lifetime.is_zero() {
            let expired: Vec<_> = self
                .board
                .iter()
                .filter_map(|(&owner, entry)| {
                    (now.duration_since(entry.registered) >= settings.entry_lifetime).then_some(owner)
                })
                .collect();
            for owner in expired {
                self.remove_entry(owner, None);
            }
        }
        let expired: Vec<_> = self
            .asks
            .iter()
            .filter_map(|(&pair, ask)| (ask.until <= now).then_some(pair))
            .collect();
        for (leader, seeker) in expired {
            self.asks.remove(&(leader, seeker));
            if let Some(player) = self.players.get(&leader) {
                self.decline_ask(seeker, &player.session.name(), PartyCode::Timeout);
            }
        }
    }

    pub(super) fn take_adverts(&mut self, settings: &BoardSettings, now: Instant) -> Vec<Advert> {
        if settings.advert_interval.is_zero() {
            return Vec::new();
        }
        let mut adverts = Vec::new();
        for (&owner, entry) in &mut self.board {
            if entry.kind != BoardKind::Party || entry.next_advert > now {
                continue;
            }
            entry.next_advert = now + settings.advert_interval;
            if let Some(player) = self.players.get(&owner) {
                let args = vec![
                    crate::notice_args::plain_arg(&player.session.name()),
                    crate::notice_args::plain_arg(&entry.message),
                ];
                if args.iter().any(|arg| arg.len() > 64) {
                    continue;
                }
                adverts.push((
                    entry.order,
                    player.session.nation,
                    ServerMessage::Notice(Notice {
                        kind: settings.advert_notice.clone(),
                        text: Some("board.advert".into()),
                        args,
                        literal: None,
                        from: None,
                    }),
                ));
            }
        }
        adverts.sort_unstable_by_key(|(order, _, _)| *order);
        adverts
            .into_iter()
            .map(|(_, nation, message)| (nation, message))
            .collect()
    }
}
