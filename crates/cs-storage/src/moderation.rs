//! Durable reports, votes and detentions (WAR-086, WAR-087, WAR-130), and the records GM-010
//! to GM-012 add (Q-1700): stored mutes, who detained a character and when, closed reports and
//! the ban history.

use crate::{AccountId, CharId, WorldId, ZoneId};

/// The longest reason a mute, a report's close or a ban stores, in bytes.
pub const MAX_REASON_BYTES: usize = crate::model::DEFAULT_MAX_BAN_REASON_BYTES;

/// Who made a moderation record (a GM's character name, or the operator) and when (UTC seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub since: i64,
    pub author: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Detention {
    pub character: CharId,
    pub zone: ZoneId,
    pub position: [f32; 3],
    pub heading: f32,
}

#[derive(Debug, Clone, Copy)]
pub enum Vote {
    Consent,
    Object,
    Cancel,
}

#[derive(Debug, Clone)]
pub enum Action {
    File {
        reporter: CharId,
        target: CharId,
        charge: String,
        now: i64,
        repeat_after: i64,
    },
    List {
        page: u16,
        newer_than: i64,
    },
    Vote {
        report: u32,
        voter: CharId,
        authority: bool,
        vote: Vote,
        needed: u16,
        flag_until: i64,
        newer_than: i64,
    },
    Sweep {
        now: i64,
        newer_than: i64,
        repeat_after: i64,
    },
    Detain(Detention, Stamp),
    Release(CharId),
    Detentions,
    /// GM-010: detained characters with who detained them and when.
    Detained,
    /// GM-010: mutes `character` until `until` (UTC seconds), replacing any mute it had.
    Mute {
        character: CharId,
        stamp: Stamp,
        until: i64,
        reason: Option<String>,
    },
    /// Ends `character`'s mute; `NotFound` when it had none.
    Unmute(CharId),
    /// The world's mutes still running at `now`.
    Mutes {
        now: i64,
    },
    /// GM-010, GM-012: closes an open report; `NotFound` for none open (closed, cancelled,
    /// expired or another world's).
    Close {
        report: u32,
        stamp: Stamp,
        reason: Option<String>,
        newer_than: i64,
    },
    /// GM-012: bans an account (as `Storage::ban_account`) and records it in the ban history.
    Ban {
        account: AccountId,
        stamp: Stamp,
        until: Option<i64>,
        reason: Option<String>,
    },
    /// GM-012: lifts an account's ban and records it in the ban history.
    Unban {
        account: AccountId,
        stamp: Stamp,
    },
    /// GM-012: the ban history, newest first, at most `limit` rows.
    BanHistory {
        limit: u32,
    },
}

#[derive(Debug, Clone)]
pub struct Request {
    pub world: WorldId,
    pub action: Action,
}

impl Request {
    pub(crate) const fn is_write(&self) -> bool {
        !matches!(
            self.action,
            Action::List { .. }
                | Action::Detentions
                | Action::Detained
                | Action::Mutes { .. }
                | Action::BanHistory { .. }
        )
    }
}

#[derive(Debug)]
pub struct ReportRow {
    pub id: u32,
    pub target: String,
    pub reporter: String,
    pub reporter_id: CharId,
    pub filed: i64,
    pub charge: String,
    pub consents: u16,
    pub objections: u16,
}

/// A running mute (GM-010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuteRow {
    pub character: CharId,
    pub name: String,
    pub since: i64,
    pub until: i64,
    pub author: String,
    pub reason: Option<String>,
}

/// A detained character (GM-010); detentions stored before the record was kept have no time or
/// author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetainedRow {
    pub character: CharId,
    pub name: String,
    pub since: Option<i64>,
    pub author: Option<String>,
}

/// One ban or unban of the history (GM-012). A ban stored before the history was kept has no
/// time or author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanRecord {
    pub account: AccountId,
    pub name: String,
    pub banned: bool,
    pub time: Option<i64>,
    pub until: Option<i64>,
    pub author: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug)]
pub enum Response {
    Ok,
    /// A report was filed with this id.
    Filed(u32),
    Already,
    NotFound,
    NotAllowed,
    OtherNation,
    Reports {
        pages: u16,
        rows: Vec<ReportRow>,
    },
    Flagged(CharId),
    Expired(Vec<CharId>),
    Detentions(Vec<Detention>),
    Detained(Vec<DetainedRow>),
    Mutes(Vec<MuteRow>),
    /// The report a `Close` closed.
    Closed(ReportRow),
    BanHistory(Vec<BanRecord>),
}
