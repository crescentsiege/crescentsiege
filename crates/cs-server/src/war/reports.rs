//! Player reports, review, and the visible report flag (WAR-086).

use cs_formats::{
    strings::player::{NameFilter, NameFilterCase, NameUse, TextLimits},
    table::Value as TableValue,
};
use cs_proto::{self as proto, ServerMessage, WkcCode};
use cs_storage::{
    CharId, GmLevel,
    moderation::{self, Action, Response},
    world::{WorldRequest, WorldResponse},
};

use super::{Clock, Context, Error, Wars, World};
use crate::{content::ContentBundle, zone::ZoneSession};

#[derive(Default)]
pub(super) struct Settings {
    charge_max: usize,
    repeat_seconds: i64,
    consents: u16,
    flag_seconds: i64,
    keep_seconds: i64,
    filter: NameFilter,
}

impl Settings {
    pub(super) fn load(content: &ContentBundle) -> Self {
        let int = |name, default| content.profile.int(name).unwrap_or(default);
        let words = content
            .tables
            .get(cs_profile::engine::fonts::CHAT_FILTER)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| match row.get("word") {
                Some(TableValue::Str(word)) => Some(word),
                _ => None,
            });
        Self {
            charge_max: int("report.charge_max", 30) as usize,
            repeat_seconds: int("report.repeat_hours", 24) * 3_600,
            consents: int("report.consents", 3) as u16,
            flag_seconds: int("report.flag_days", 7) * 86_400,
            keep_seconds: int("report.keep_days", 30) * 86_400,
            filter: NameFilter::new(NameFilterCase::Fold, vec![NameUse::Character], words),
        }
    }

    pub(super) const fn keep_seconds(&self) -> i64 {
        self.keep_seconds
    }

    fn charge(&self, raw: &str) -> Result<String, WkcCode> {
        let text = clean(raw);
        if text.len() > self.charge_max {
            return Err(WkcCode::TooLong);
        }
        if text.is_empty() || self.filter.is_blocked(NameUse::Character, &text) {
            return Err(WkcCode::Invalid);
        }
        Ok(text)
    }
}

pub(super) fn clean(raw: &str) -> String {
    TextLimits {
        max_bytes: usize::MAX,
        max_graphemes: usize::MAX,
        allow_line_breaks: false,
    }
    .sanitize(raw)
    .trim()
    .to_owned()
}

/// A stored report date (seconds since 1970, signed in storage) as the wire's `UtcTime`; a date
/// before 1970 cannot be stored by the war clock and reads as 0.
fn wire_date(filed: i64) -> u64 {
    filed.try_into().unwrap_or_default()
}

pub(super) async fn store(ctx: &Context<'_>, action: Action) -> Result<Response, Error> {
    let request = moderation::Request {
        world: ctx.world,
        action,
    };
    match ctx
        .storage
        .world_request(WorldRequest::Moderation(request))?
        .await?
    {
        WorldResponse::Moderation(response) => Ok(response),
        _ => Err(Error::ModerationReply),
    }
}

impl Wars {
    pub(crate) async fn report(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: proto::Report,
    ) -> ServerMessage {
        let code = self.file_report(ctx, player, request).await;
        ServerMessage::ReportResult(proto::ReportResult { code })
    }

    async fn file_report(&self, ctx: &Context<'_>, player: &ZoneSession, request: proto::Report) -> WkcCode {
        let settings = &self.data.reports;
        let charge = match settings.charge(&request.charge) {
            Ok(charge) => charge,
            Err(code) => return code,
        };
        let Some(target) = ctx.simulation.session_by_name(ctx.world, &request.name) else {
            return WkcCode::NotFound;
        };
        if target.nation != player.nation {
            return WkcCode::OtherNation;
        }
        let now = self.wall_time();
        let action = Action::File {
            reporter: player.char_id,
            target: target.char_id,
            charge: charge.clone(),
            now,
            repeat_after: now.saturating_sub(settings.repeat_seconds),
        };
        let stored = store(ctx, action).await;
        let report = match &stored {
            Ok(Response::Filed(id)) => Some(*id),
            _ => None,
        };
        let code = code(stored);
        // GM-011: filing is an audit line.
        tracing::info!(
            event = "report_file",
            world = ctx.world,
            report,
            reporter_id = %player.char_id,
            reporter = %player.name(),
            target_id = %target.char_id,
            target = %target.name(),
            charge = %charge,
            ok = code == WkcCode::Ok,
            result = ?code,
            "report filed"
        );
        if code == WkcCode::Ok {
            // Q-2533: the reporter's name and the stored report's date (`now` is what `file` stores
            // as `filed`), sent as `ReportList` sends that date.
            target.send_war(ServerMessage::Reported(proto::Reported {
                reporter: player.name(),
                charge,
                date: wire_date(now),
            }));
            self.notify_report(ctx, &target.name(), &player.name()).await;
        }
        code
    }

    pub(super) async fn report_authority(&self, ctx: &Context<'_>, player: &ZoneSession) -> bool {
        let gm = player.gm_level() >= GmLevel::GameMaster;
        let Some(zone) = player
            .resident_key()
            .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
        else {
            return gm;
        };
        let Some(view) = zone.party_rule_view(player.char_id).await else {
            return gm;
        };
        let fallback = crate::zone::rules::default_report_authority(&view);
        self.call_rule("report_authority", &[view])
            .await
            .and_then(|value| value.as_bool().or_else(|| value.field("allowed")?.as_bool()))
            .unwrap_or(fallback)
    }

    pub(crate) async fn report_list(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: proto::ReportListRequest,
    ) -> ServerMessage {
        let page = request.page;
        let mut reply = proto::ReportList {
            page,
            pages: 1,
            rows: Vec::new(),
            code: WkcCode::NotAllowed,
        };
        if self.report_authority(ctx, player).await {
            if !(1..=1000).contains(&page) {
                reply.code = WkcCode::Invalid;
            } else {
                let newer_than = self.wall_time().saturating_sub(self.data.reports.keep_seconds);
                let response = store(ctx, Action::List { page, newer_than }).await;
                match response {
                    Ok(Response::Reports { pages, rows }) => {
                        reply.pages = pages;
                        reply.code = WkcCode::Ok;
                        reply.rows = rows
                            .into_iter()
                            .map(|row| proto::ReportRow {
                                report: row.id,
                                name: row.target,
                                reporter: row.reporter,
                                consents: row.consents,
                                objections: row.objections,
                                date: wire_date(row.filed),
                                charge: row.charge,
                                mine: row.reporter_id == player.char_id,
                            })
                            .collect();
                    }
                    other => reply.code = code(other),
                }
            }
        }
        ServerMessage::ReportList(reply)
    }

    pub(crate) async fn report_vote(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: proto::ReportVote,
    ) -> ServerMessage {
        let vote = match request.vote {
            proto::ReportVoteKind::Consent => moderation::Vote::Consent,
            proto::ReportVoteKind::Object => moderation::Vote::Object,
            proto::ReportVoteKind::Cancel => moderation::Vote::Cancel,
        };
        let authority = !matches!(vote, moderation::Vote::Cancel) && self.report_authority(ctx, player).await;
        let code = if let Some(world) = self.worlds.get(&ctx.world) {
            let _actor = world.actor.lock().await;
            let now = self.wall_time();
            let settings = &self.data.reports;
            match store(
                ctx,
                Action::Vote {
                    report: request.report,
                    voter: player.char_id,
                    authority,
                    vote,
                    needed: settings.consents,
                    flag_until: now.saturating_add(settings.flag_seconds),
                    newer_than: now.saturating_sub(settings.keep_seconds),
                },
            )
            .await
            {
                Ok(Response::Flagged(character)) => {
                    world.state().pending_report_flags.insert(character, true);
                    Self::deliver_report_flags(ctx, world).await;
                    WkcCode::Ok
                }
                other => code(other),
            }
        } else {
            WkcCode::Failed
        };
        // GM-011: votes and cancels are audit lines.
        let (event, vote) = match request.vote {
            proto::ReportVoteKind::Consent => ("report_vote", "consent"),
            proto::ReportVoteKind::Object => ("report_vote", "object"),
            proto::ReportVoteKind::Cancel => ("report_cancel", "cancel"),
        };
        tracing::info!(
            event,
            world = ctx.world,
            report = request.report,
            character_id = %player.char_id,
            character = %player.name(),
            vote,
            ok = code == WkcCode::Ok,
            result = ?code,
            "report vote"
        );
        ServerMessage::ReportVoteResult(proto::ReportVoteResult {
            report: request.report,
            code,
        })
    }

    pub(super) async fn sweep_reports(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        now: i64,
    ) -> Result<(), Error> {
        if clock.next_report_sweep.is_none_or(|next| now >= next) {
            let newer_than = now.saturating_sub(self.data.reports.keep_seconds);
            let repeat_after = now.saturating_sub(self.data.reports.repeat_seconds);
            let Response::Expired(expired) = store(
                ctx,
                Action::Sweep {
                    now,
                    newer_than,
                    repeat_after,
                },
            )
            .await?
            else {
                return Err(Error::ModerationReply);
            };
            world
                .state()
                .pending_report_flags
                .extend(expired.into_iter().map(|id| (id, false)));
            clock.next_report_sweep = Some(now.saturating_add(60));
        }
        Self::deliver_report_flags(ctx, world).await;
        Ok(())
    }

    async fn deliver_report_flags(ctx: &Context<'_>, world: &World) {
        let pending = std::mem::take(&mut world.state().pending_report_flags);
        for (id, value) in pending {
            if !Self::deliver_report_flag(ctx, id, value).await
                && ctx.simulation.selecting_or_present(ctx.world, id)
            {
                world.state().pending_report_flags.insert(id, value);
            }
        }
    }

    async fn deliver_report_flag(ctx: &Context<'_>, id: CharId, value: bool) -> bool {
        let Some(zone) = ctx
            .simulation
            .session_by_character(ctx.world, id)
            .and_then(|player| ctx.simulation.zone_at(ctx.world, player.resident_key()?))
        else {
            return false;
        };
        zone.report_flag(id, value).await
    }
}

pub(super) fn code(response: Result<Response, Error>) -> WkcCode {
    match response {
        Ok(Response::Ok | Response::Filed(_)) => WkcCode::Ok,
        Ok(Response::Already) => WkcCode::Already,
        Ok(Response::NotFound) => WkcCode::NotFound,
        Ok(Response::NotAllowed) => WkcCode::NotAllowed,
        Ok(Response::OtherNation) => WkcCode::OtherNation,
        Err(error) => {
            tracing::warn!(%error, "moderation storage operation failed");
            WkcCode::Failed
        }
        _ => WkcCode::Failed,
    }
}
