//! Clan administration over the same committed clan records used by gameplay.

use cs_proto::SocialCode;
use cs_storage::{
    CharId, Character, WorldId,
    clans::{self as store, Clan, Member},
    fold_name,
    world::WorldResponse,
};

use super::{Group, Settings, State, api::ClanService, event, requests::add_pending};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Edit<'a> {
    Chief(u32, CharId),
    Duty(CharId, u8),
    Add(u32, &'a Character, Option<u8>),
    Remove(CharId),
    Tier(u32, u8),
    Points(u32, crate::gm::Money),
    Dissolve(u32),
    ClearNotice(u32),
    Disband(u32),
}

impl ClanService {
    pub(crate) fn admin_clan_id(&self, name: &str) -> Option<u32> {
        self.0.lock().names.get(&fold_name(name)).copied()
    }

    pub(crate) fn admin_info(&self, id: u32) -> Result<Vec<String>, SocialCode> {
        let state = self.0.lock();
        let group = state.clans.get(&id).ok_or(SocialCode::NotFound)?;
        Ok(report(&group.record, group.members.values()))
    }

    pub(crate) async fn admin_edit(&self, actor: Option<CharId>, edit: Edit<'_>) -> Result<(), SocialCode> {
        let write = {
            let mut state = self.0.lock();
            let (mut change, effect) = prepare(&self.0.settings, &state, actor, edit, crate::login::now())?;
            if let Edit::Points(id, _) = edit
                && let Some(group) = state.clans.get(&id)
            {
                self.regrade(&mut change.clan, group.member_count(), &self.0.rules, true);
            }
            let plan = super::Planned::update(actor, change, super::ChangeReply::Administrative(effect));
            self.begin(&mut state, plan)?
        };
        self.finish_api(write).await.map_err(|err| match err {
            super::api::ClanError::Refused(code) => code,
            _ => SocialCode::Other,
        })
    }

    pub(crate) async fn admin_end_conflict(
        &self,
        clan: u32,
        result: WarDecision,
        actor: CharId,
    ) -> Result<(), super::api::ClanError> {
        self.edit(|state| {
            let war = state
                .conflict(clan)
                .ok_or(super::api::ClanError::Refused(SocialCode::NotInProgress))?;
            let [first, _] = war.clans;
            let outcome = match (result, clan == first) {
                (WarDecision::Win, true) | (WarDecision::Lose, false) => store::Outcome::WinA,
                (WarDecision::Lose, true) | (WarDecision::Win, false) => store::Outcome::WinB,
                (WarDecision::Draw, _) => store::Outcome::Draw,
            };
            let end = store::ConflictEnd {
                id: war.id,
                clans: war.clans,
                time: crate::login::now(),
                outcome,
                by_surrender: false,
            };
            Ok((Self::end_plan(war, end, Some(actor), self.war_scores(war.id)), ()))
        })
        .await
    }

    pub(crate) async fn admin_rename(
        &self,
        actor: Option<CharId>,
        id: u32,
        raw: &str,
    ) -> Result<String, SocialCode> {
        use cs_storage::world::NameSubject;
        let subject = NameSubject::Clan(id);
        let name = self.checked_name(subject, raw)?;
        let write = self.begin_rename(actor, subject, name, None, None)?;
        let service = self.clone();
        tokio::spawn(async move {
            let response = write.reply.await;
            service.finish_rename(&write.request, write.actor, write.ticket, response)?;
            Ok(write.request.name)
        })
        .await
        .map_err(|_| SocialCode::Other)?
    }

    pub(crate) async fn admin_restore(&self, actor: Option<CharId>, name: &str) -> Result<u32, SocialCode> {
        let response = self
            .0
            .submit(store::Request::Inactive(self.0.world, name.to_owned()))
            .map_err(|_| SocialCode::Other)?
            .await
            .map_err(|_| SocialCode::Other)?;
        let WorldResponse::Clan(store::Response::Inactive(Some(clan))) = response else {
            return Err(SocialCode::NotFound);
        };
        let (reply, key) = {
            let mut state = self.0.lock();
            let key = fold_name(&clan.name);
            if state.rank_clan_write
                || state.busy_characters.contains(&clan.chief)
                || state.busy_clans.contains(&clan.id)
                || state.creating.contains(&key)
            {
                return Err(SocialCode::Busy);
            }
            let reply = self
                .0
                .submit(restore_request(
                    &self.0.settings,
                    self.0.world,
                    &clan,
                    crate::login::now(),
                ))
                .map_err(|_| SocialCode::Other)?;
            state.busy_characters.insert(clan.chief);
            state.busy_clans.insert(clan.id);
            state.creating.insert(key.clone());
            (reply, key)
        };
        let service = self.clone();
        tokio::spawn(async move {
            let response = reply.await;
            let mut state = service.0.lock();
            state.busy_characters.remove(&clan.chief);
            state.busy_clans.remove(&clan.id);
            state.creating.remove(&key);
            let (restored, chief) = restored(response.map_err(|error| {
                tracing::warn!(%error, clan = clan.id, "clan restore write failed");
                SocialCode::Other
            })?)?;
            let id = restored.id;
            let chief_id = chief.character;
            state.holds.remove(&key);
            state.names.insert(key, id);
            state.clans.insert(
                id,
                Group {
                    record: *restored,
                    members: Default::default(),
                },
            );
            state.insert_member(chief);
            state.revision = state.revision.wrapping_add(1);
            state.send_info(&service.0.settings, chief_id);
            state.send(chief_id, state.relations(chief_id));
            tracing::info!(?actor, clan = id, chief = %chief_id, "clan restored");
            Ok(id)
        })
        .await
        .map_err(|_| SocialCode::Other)?
    }

    pub(super) fn notify_admin(
        &self,
        state: &State,
        change: &store::Change,
        effect: &Effect,
        actor: Option<CharId>,
    ) {
        let clan = change.clan.id;
        for &id in &change.remove {
            state.send_info(&self.0.settings, id);
            state.send(id, state.relations(id));
        }
        if let Some(group) = state.clans.get(&clan) {
            for &id in group.members.keys() {
                state.send_info(&self.0.settings, id);
                if change.upsert.iter().any(|member| member.character == id) {
                    state.send(id, state.relations(id));
                }
            }
        }
        match effect {
            Effect::Chief(old, new) => {
                state.event(
                    clan,
                    Some(new.character),
                    event(
                        cs_proto::ClanEventKind::Chief,
                        Some(&old.name),
                        Some(&new.name),
                        None,
                    ),
                );
                tracing::info!(?actor, clan, old_chief = %old.character, chief = %new.character, "clan chief changed");
            }
            Effect::Disband => tracing::info!(?actor, clan, "clan disbanded"),
            Effect::Notice => state.event(
                clan,
                None,
                event(cs_proto::ClanEventKind::Notice, None, None, None),
            ),
            Effect::Other => {}
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum WarDecision {
    Win,
    Lose,
    Draw,
}

#[derive(Debug)]
pub(crate) enum Effect {
    Chief(Member, Member),
    Disband,
    Notice,
    Other,
}

pub(super) fn prepare(
    settings: &Settings,
    state: &State,
    actor: Option<CharId>,
    edit: Edit<'_>,
    now: i64,
) -> Result<(store::Change, Effect), SocialCode> {
    let group = match edit {
        Edit::Chief(id, _)
        | Edit::Add(id, ..)
        | Edit::Tier(id, _)
        | Edit::Points(id, _)
        | Edit::Dissolve(id)
        | Edit::ClearNotice(id)
        | Edit::Disband(id) => state.clans.get(&id).ok_or(SocialCode::NotFound)?,
        Edit::Duty(id, _) | Edit::Remove(id) => state.group(id).ok_or(SocialCode::NotInClan)?,
    };
    let mut change = group.change();
    let effect = match edit {
        Edit::Chief(_, id) => transfer_chief(settings, group, &mut change, id, now)?,
        Edit::Duty(id, duty) if duty == settings.chief => {
            transfer_chief(settings, group, &mut change, id, now)?
        }
        Edit::Duty(id, duty) => {
            if id == change.clan.chief {
                return Err(SocialCode::NoPermission);
            }
            check_duty(settings, group, duty, id)?;
            let mut member = group.members.get(&id).ok_or(SocialCode::NotMember)?.clone();
            member.duty = duty;
            change.upsert.push(member);
            Effect::Other
        }
        Edit::Add(_, character, duty) => {
            if state.membership.contains_key(&character.id) {
                return Err(SocialCode::AlreadyInClan);
            }
            let duty = duty.unwrap_or(settings.join);
            if duty == settings.chief {
                return Err(SocialCode::NoPermission);
            }
            check_duty(settings, group, duty, character.id)?;
            if change.clan.nation != character.nation {
                return Err(SocialCode::OtherNation);
            }
            change.upsert.push(Member {
                character: character.id,
                clan: change.clan.id,
                name: character.name.clone(),
                level: character.state.level,
                class: character.class,
                duty,
                joined: now,
                donated: 0,
                last_online: now,
                note: String::new(),
            });
            Effect::Other
        }
        Edit::Remove(id) => {
            if id == change.clan.chief {
                let Some(successor) = group.candidates(settings, false).into_iter().next() else {
                    return disband(settings, state, change, now);
                };
                let effect = set_chief(settings, group, &mut change, successor.character, now)?;
                change.upsert.retain(|member| member.character != id);
                change.remove.push(id);
                add_pending(&mut change, id, store::PendingKind::Removed, now);
                return Ok((change, effect));
            }
            change.remove.push(id);
            add_pending(&mut change, id, store::PendingKind::Removed, now);
            Effect::Other
        }
        Edit::Tier(_, tier) => {
            if !settings.tier_exists(tier) {
                return Err(SocialCode::NotFound);
            }
            change.clan.tier = tier;
            if !settings.feature(tier, "points_method") {
                change.clan.automatic = false;
            }
            Effect::Other
        }
        Edit::Points(_, points) => {
            use crate::gm::Money;
            let current = change.clan.points;
            change.clan.points = match points {
                Money::Set(amount) => amount,
                Money::Add(amount) => current.checked_add(amount).ok_or(SocialCode::AmountTooHigh)?,
                Money::Subtract(amount) => current.checked_sub(amount).ok_or(SocialCode::PointsTooLow)?,
            };
            Effect::Other
        }
        Edit::Dissolve(_) => {
            let alliance = group.record.alliance;
            if alliance == 0 {
                return Err(SocialCode::NotFound);
            }
            change.alliances = state
                .alliance_clans(alliance)
                .map(|member| (member.record.id, 0))
                .collect();
            Effect::Other
        }
        Edit::ClearNotice(_) => {
            change.clan.notice.clear();
            change.clan.notice_time = Some(now);
            change.clan.notice_setter = actor;
            Effect::Notice
        }
        Edit::Disband(_) => return disband(settings, state, change, now),
    };
    Ok((change, effect))
}

fn check_duty(settings: &Settings, group: &Group, duty: u8, except: CharId) -> Result<(), SocialCode> {
    let max = settings.duty(duty).ok_or(SocialCode::NoPermission)?.max;
    if max > 0 && group.duty_count(duty, except) >= usize::from(max) {
        return Err(SocialCode::ClanFull);
    }
    Ok(())
}

fn transfer_chief(
    settings: &Settings,
    group: &Group,
    change: &mut store::Change,
    id: CharId,
    now: i64,
) -> Result<Effect, SocialCode> {
    if id != group.record.chief {
        check_duty(settings, group, settings.transfer_old, id)?;
    }
    set_chief(settings, group, change, id, now)
}

fn set_chief(
    settings: &Settings,
    group: &Group,
    change: &mut store::Change,
    id: CharId,
    now: i64,
) -> Result<Effect, SocialCode> {
    let mut new = group.members.get(&id).ok_or(SocialCode::NotMember)?.clone();
    let mut old = group
        .members
        .get(&group.record.chief)
        .ok_or(SocialCode::Other)?
        .clone();
    if old.character == new.character {
        return Ok(Effect::Other);
    }
    old.duty = settings.transfer_old;
    new.duty = settings.chief;
    change.clan.chief = id;
    change.clan.last_transfer = Some(now);
    change.upsert.extend([old.clone(), new.clone()]);
    add_pending(change, id, store::PendingKind::Chief, now);
    Ok(Effect::Chief(old, new))
}

fn disband(
    settings: &Settings,
    state: &State,
    mut change: store::Change,
    now: i64,
) -> Result<(store::Change, Effect), SocialCode> {
    change.alliances = state.detach_alliance(change.clan.id);
    if let Some(war) = state.conflict(change.clan.id) {
        change.conflict_end = Some(super::conflicts::loss(war, change.clan.id, now, false));
    }
    change.disband = Some(store::Disband {
        time: now,
        hold_until: now.saturating_add(settings.name_hold),
    });
    if let Some(group) = state.clans.get(&change.clan.id) {
        for id in group.members.keys().copied() {
            change.remove.push(id);
            add_pending(&mut change, id, store::PendingKind::Disbanded, now);
        }
    }
    Ok((change, Effect::Disband))
}

pub(crate) fn report<'a>(clan: &Clan, members: impl IntoIterator<Item = &'a Member>) -> Vec<String> {
    let mut rows = vec![format!(
        "clan {} (id {}, nation {}, tier {}, grade {}, rank {}, points {}, alliance {}, chief {}, created {}, {} wins, {} losses)",
        clan.name,
        clan.id,
        clan.nation,
        clan.tier,
        clan.grade,
        clan.ranking,
        clan.points,
        clan.alliance,
        clan.chief,
        clan.created,
        clan.wins,
        clan.losses
    )];
    rows.push(format!(
        "method {} | symbol version {} ({}×{}) | cloak {} #{:06x}",
        if clan.automatic { "auto" } else { "free" },
        clan.symbol.version,
        clan.symbol.width,
        clan.symbol.height,
        clan.cloak,
        clan.cloak_colour
    ));
    rows.push(format!(
        "last transfer {:?} | notice setter {:?} at {:?} | symbol setter {:?} at {:?}",
        clan.last_transfer, clan.notice_setter, clan.notice_time, clan.symbol.setter, clan.symbol.time
    ));
    rows.extend(clan.notice.lines().flat_map(|line| {
        line.as_bytes()
            .chunks(200)
            .map(|chunk| format!("notice {}", String::from_utf8_lossy(chunk)))
    }));
    rows.extend(members.into_iter().map(|member| {
        format!(
            "{} (id {}, duty {}, level {}, class {}, joined {}, donated {}, last online {})",
            member.name,
            member.character,
            member.duty,
            member.level,
            member.class,
            member.joined,
            member.donated,
            member.last_online
        )
    }));
    rows
}

pub(super) fn restore_request(settings: &Settings, world: WorldId, clan: &Clan, now: i64) -> store::Request {
    store::Request::Restore {
        world,
        clan: clan.id,
        chief: clan.chief,
        duty: settings.chief,
        now,
        before: now.saturating_sub(settings.purge_age),
        hold_seconds: settings.name_hold,
    }
}

pub(super) fn restored(response: WorldResponse) -> Result<(Box<Clan>, Member), SocialCode> {
    match response {
        WorldResponse::Clan(store::Response::Restored(clan, member)) => Ok((clan, member)),
        WorldResponse::Clan(store::Response::AlreadyInClan) => Err(SocialCode::AlreadyInClan),
        WorldResponse::Clan(store::Response::NameTaken) => Err(SocialCode::NameTaken),
        WorldResponse::Clan(store::Response::NotFound) => Err(SocialCode::NotFound),
        WorldResponse::Clan(store::Response::Limit) => Err(SocialCode::Limit),
        _ => Err(SocialCode::Other),
    }
}

pub(crate) fn stopped(
    storage: &dyn cs_storage::Storage,
    settings: Option<&Settings>,
    world: WorldId,
    now: i64,
    command: &crate::admin::social::ClanCommand,
) -> Result<Vec<String>, crate::admin::AdminError> {
    use crate::admin::social::ClanCommand;
    use cs_storage::world::{NameSource, NameSubject, Rename, WorldRequest};
    let submit = |request| storage.world_request(&WorldRequest::Clan(Box::new(request)));
    let WorldResponse::Clan(store::Response::Snapshot {
        clans,
        members,
        active_wars,
        ..
    }) = submit(store::Request::Load(world))?
    else {
        return Err(crate::admin::social::refused(SocialCode::Other));
    };
    let mut state = State::default();
    for clan in clans {
        if clan.alliance != 0 {
            state.alliances.entry(clan.alliance).or_default().insert(clan.id);
        }
        state.clans.insert(
            clan.id,
            Group {
                record: clan,
                members: Default::default(),
            },
        );
    }
    for war in active_wars {
        state.add_conflict(war, settings.map_or(0, |settings| settings.war.duration));
    }
    for member in members {
        state.insert_member(member);
    }
    let find = |name: &str| {
        let key = fold_name(name);
        state
            .clans
            .values()
            .find(|group| fold_name(&group.record.name) == key)
            .ok_or(crate::admin::social::refused(SocialCode::NotFound))
    };
    let settings = || settings.ok_or(crate::admin::AdminError::ContentRequired);
    let refuse = crate::admin::social::refused;
    match command {
        ClanCommand::List => Ok(state
            .clans
            .values()
            .map(|group| {
                format!(
                    "{} | {} | nation {} | {} members",
                    group.record.id,
                    group.record.name,
                    group.record.nation,
                    group.members.len()
                )
            })
            .collect()),
        ClanCommand::Show { clan } => {
            let group = find(clan)?;
            Ok(report(&group.record, group.members.values()))
        }
        ClanCommand::Rename { clan, name } => {
            let group = find(clan)?;
            let settings = settings()?;
            let subject = NameSubject::Clan(group.record.id);
            let name = settings.clan_name(name).map_err(refuse)?;
            match storage.world_request(&WorldRequest::Rename(Box::new(Rename {
                world,
                subject,
                name: name.clone(),
                payment: None,
                clan_hold_seconds: settings.name_hold,
                source: NameSource::Administrator,
            })))? {
                WorldResponse::Renamed(old) => {
                    tracing::info!(actor = "local operator", ?subject, old_name = %old, new_name = %name, time = now, "name change");
                    Ok(vec![format!("renamed clan to {name}")])
                }
                WorldResponse::NameTaken => Err(refuse(SocialCode::NameTaken)),
                _ => Err(refuse(SocialCode::Other)),
            }
        }
        ClanCommand::Restore { clan } => {
            let settings = settings()?;
            let WorldResponse::Clan(store::Response::Inactive(Some(clan))) =
                submit(store::Request::Inactive(world, clan.clone()))?
            else {
                return Err(refuse(SocialCode::NotFound));
            };
            let (clan, chief) =
                restored(submit(restore_request(settings, world, &clan, now))?).map_err(refuse)?;
            tracing::info!(actor = "local operator", clan = clan.id, chief = %chief.character, "clan restored");
            Ok(vec![format!("restored clan {}", clan.id)])
        }
        ClanCommand::Disband { clan } | ClanCommand::SetChief { clan, .. } => {
            let group = find(clan)?;
            let edit = match command {
                ClanCommand::SetChief { character, .. } => {
                    let member = group.named(character).ok_or(refuse(SocialCode::NotMember))?;
                    Edit::Chief(group.record.id, member.character)
                }
                _ => Edit::Disband(group.record.id),
            };
            let (change, effect) = prepare(settings()?, &state, None, edit, now).map_err(refuse)?;
            let response = submit(store::Request::Change { actor: None, change })?;
            if !matches!(response, WorldResponse::Clan(store::Response::Changed(_))) {
                return Err(refuse(SocialCode::Other));
            }
            match effect {
                Effect::Chief(old, new) => tracing::info!(actor = "local operator", clan = group.record.id,
                    old_chief = %old.character, chief = %new.character, "clan chief changed"),
                Effect::Disband => {
                    tracing::info!(actor = "local operator", clan = group.record.id, "clan disbanded")
                }
                _ => {}
            }
            Ok(vec![format!("updated clan {}", group.record.id)])
        }
    }
}

impl ClanService {
    pub(crate) fn admin_list(&self) -> Vec<String> {
        self.0
            .lock()
            .clans
            .values()
            .map(|group| {
                format!(
                    "{} | {} | nation {} | {} members",
                    group.record.id,
                    group.record.name,
                    group.record.nation,
                    group.members.len()
                )
            })
            .collect()
    }

    pub(crate) fn admin_member_id(&self, clan: u32, name: &str) -> Option<CharId> {
        Some(self.0.lock().clans.get(&clan)?.named(name)?.character)
    }
}
