//! Stored mutes, the moderation lists and report notices and closes (GM-010 to GM-012, Q-1700).
//!
//! A mute is a stored row (`mutes`), so it survives a restart and may name an offline
//! character. Each world keeps the running mutes in a [`MuteBook`] that its chat reads; every
//! change writes the row first and then the book.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use cs_proto::{Notice, ServerMessage};
use cs_storage::{
    CharId, WorldId,
    moderation::{Action, DetainedRow, MuteRow, ReportRow, Response, Stamp},
};

use super::{Context, Error, Wars, World, reports::store};

/// The notice text an authority gets when a report is filed (GM-011).
pub(crate) const REPORT_NOTICE: &str = "report.new";

/// The running mutes of one world: character → end (UTC seconds).
#[derive(Debug, Default)]
pub(crate) struct MuteBook(Mutex<BTreeMap<CharId, i64>>);

impl MuteBook {
    /// Whether `id` is muted now (GM-002, LIM-013).
    pub(crate) fn muted(&self, id: CharId) -> bool {
        self.muted_at(id, crate::login::now())
    }

    pub(crate) fn muted_at(&self, id: CharId, now: i64) -> bool {
        self.lock().get(&id).is_some_and(|&until| until > now)
    }

    /// Records `id`'s mute until `until`, or its end (`None`); ended mutes are forgotten.
    pub(crate) fn set(&self, id: CharId, until: Option<i64>, now: i64) {
        let mut book = self.lock();
        book.retain(|_, until| *until > now);
        match until {
            Some(until) if until > now => {
                book.insert(id, until);
            }
            _ => {
                book.remove(&id);
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<CharId, i64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why a moderation change was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No such character of the world, or no such open report.
    NotFound,
    /// Storage failed or answered unexpectedly; logged.
    Failed,
}

fn failed(error: impl std::fmt::Display) -> Refusal {
    tracing::warn!(%error, "moderation storage operation failed");
    Refusal::Failed
}

impl Wars {
    /// The world's mute book, which its chat reads.
    pub(crate) fn mute_book(&self, world: WorldId) -> Arc<MuteBook> {
        self.worlds
            .get(&world)
            .map_or_else(Arc::default, |world| world.mutes.clone())
    }

    /// Loads the world's running mutes at start (GM-010: a mute survives a restart).
    pub(super) async fn restore_mutes(ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let now = crate::login::now();
        let Response::Mutes(rows) = store(ctx, Action::Mutes { now }).await? else {
            return Err(Error::ModerationReply);
        };
        for row in rows {
            world.mutes.set(row.character, Some(row.until), now);
        }
        Ok(())
    }

    /// Mutes `character` for `minutes` (0 ends its mute), stored before it applies (GM-002,
    /// GM-010). Answers the mute's end, or `None` for an unmute.
    pub(crate) async fn set_mute(
        &self,
        ctx: &Context<'_>,
        character: CharId,
        minutes: u32,
        author: String,
        reason: Option<String>,
    ) -> Result<Option<i64>, Refusal> {
        let now = crate::login::now();
        let (action, until) = if minutes == 0 {
            (Action::Unmute(character), None)
        } else {
            let until = now.saturating_add(i64::from(minutes) * 60);
            let stamp = Stamp { since: now, author };
            (
                Action::Mute {
                    character,
                    stamp,
                    until,
                    reason,
                },
                Some(until),
            )
        };
        match store(ctx, action).await {
            // An unmute of a character without a mute is still an unmute.
            Ok(Response::Ok) | Ok(Response::NotFound) if until.is_none() => {}
            Ok(Response::Ok) => {}
            Ok(Response::NotFound) => return Err(Refusal::NotFound),
            Ok(other) => return Err(failed(format!("unexpected reply {other:?}"))),
            Err(error) => return Err(failed(error)),
        }
        self.mute_book(ctx.world).set(character, until, now);
        Ok(until)
    }

    /// Notes a mute or unmute that an operator stored while the server runs (GM-012).
    pub(crate) fn noted_mute(&self, world: WorldId, character: CharId, until: Option<i64>) {
        self.mute_book(world).set(character, until, crate::login::now());
    }

    /// Forgets a detention an operator ended while the server runs (GM-012).
    pub(crate) fn forget_detention(&self, world: WorldId, character: CharId) {
        if let Some(world) = self.worlds.get(&world) {
            let mut state = world.state();
            state.detentions.remove(&character);
            state.pending_detentions.remove(&character);
        }
    }

    /// GM-010 `mutes`: the world's running mutes.
    pub(crate) async fn mute_list(&self, ctx: &Context<'_>) -> Result<Vec<MuteRow>, Refusal> {
        match store(
            ctx,
            Action::Mutes {
                now: crate::login::now(),
            },
        )
        .await
        {
            Ok(Response::Mutes(rows)) => Ok(rows),
            Ok(other) => Err(failed(format!("unexpected reply {other:?}"))),
            Err(error) => Err(failed(error)),
        }
    }

    /// GM-010 `detained`: the world's detained characters.
    pub(crate) async fn detained_list(&self, ctx: &Context<'_>) -> Result<Vec<DetainedRow>, Refusal> {
        match store(ctx, Action::Detained).await {
            Ok(Response::Detained(rows)) => Ok(rows),
            Ok(other) => Err(failed(format!("unexpected reply {other:?}"))),
            Err(error) => Err(failed(error)),
        }
    }

    /// The oldest filing time a report may have and still be listed (WAR-086's `report.keep_days`).
    pub(crate) fn report_horizon(&self) -> i64 {
        self.wall_time().saturating_sub(self.data.reports.keep_seconds())
    }

    /// GM-010 `reports`: one page (8 rows, newest first) of the open reports, and the page count.
    pub(crate) async fn open_reports(
        &self,
        ctx: &Context<'_>,
        page: u16,
    ) -> Result<(u16, Vec<ReportRow>), Refusal> {
        let newer_than = self.report_horizon();
        match store(ctx, Action::List { page, newer_than }).await {
            Ok(Response::Reports { pages, rows }) => Ok((pages, rows)),
            Ok(other) => Err(failed(format!("unexpected reply {other:?}"))),
            Err(error) => Err(failed(error)),
        }
    }

    /// GM-010 `report close`: closes an open report, audited (GM-011).
    pub(crate) async fn close_report(
        &self,
        ctx: &Context<'_>,
        report: u32,
        author: String,
        reason: Option<String>,
    ) -> Result<ReportRow, Refusal> {
        let action = Action::Close {
            report,
            stamp: Stamp {
                since: self.wall_time(),
                author: author.clone(),
            },
            reason: reason.clone(),
            newer_than: self.report_horizon(),
        };
        let result = match store(ctx, action).await {
            Ok(Response::Closed(row)) => Ok(row),
            Ok(Response::NotFound) => Err(Refusal::NotFound),
            Ok(other) => Err(failed(format!("unexpected reply {other:?}"))),
            Err(error) => Err(failed(error)),
        };
        report_closed(
            ctx.world,
            report,
            &author,
            reason.as_deref(),
            result.as_ref().ok(),
        );
        result
    }

    /// GM-011: `Notice { kind: "gm", text: "report.new", args: { name, reporter } }` to every
    /// online character who is an authority for the report (WAR-086's `report_authority`).
    pub(super) async fn notify_report(&self, ctx: &Context<'_>, name: &str, reporter: &str) {
        let notice = ServerMessage::Notice(Notice {
            kind: "gm".into(),
            text: Some(REPORT_NOTICE.into()),
            args: vec![
                crate::notice_args::plain_arg(name),
                crate::notice_args::plain_arg(reporter),
            ],
            literal: None,
            from: None,
        });
        for player in ctx.simulation.world_sessions(ctx.world) {
            if player.online() && self.report_authority(ctx, &player).await {
                player.send_if_resident(notice.clone());
            }
        }
    }
}

/// The audit line of a report's close (GM-011), whoever closed it.
pub(crate) fn report_closed(
    world: WorldId,
    report: u32,
    author: &str,
    reason: Option<&str>,
    closed: Option<&ReportRow>,
) {
    tracing::info!(
        event = "report_close",
        world,
        report,
        by = %author,
        target = closed.map(|row| row.target.as_str()),
        reporter = closed.map(|row| row.reporter.as_str()),
        audit_reason = reason,
        ok = closed.is_some(),
        "report closed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GM-010: the book holds a mute until its end, a new mute replaces it, an unmute ends it,
    /// and ended mutes are forgotten.
    #[test]
    fn gm_010_the_mute_book_holds_a_mute_until_its_end() {
        let book = MuteBook::default();
        let (loud, quiet) = (CharId(1), CharId(2));
        book.set(loud, Some(160), 100);
        book.set(quiet, Some(110), 100);
        assert!(book.muted_at(loud, 159));
        assert!(!book.muted_at(loud, 160));
        assert!(book.muted_at(quiet, 105));
        // A mute already over is not recorded, and setting another forgets the ended one.
        book.set(quiet, Some(100), 100);
        assert!(!book.muted_at(quiet, 100));
        book.set(loud, Some(130), 120);
        assert!(!book.muted_at(loud, 130));
        book.set(loud, None, 120);
        assert!(!book.muted_at(loud, 121));
        assert!(book.lock().is_empty());
    }
}
