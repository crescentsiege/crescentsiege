//! Durable reports, votes and detentions (WAR-086, WAR-087, WAR-130).

use crate::{CharId, WorldId, ZoneId};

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
    Detain(Detention),
    Release(CharId),
    Detentions,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub world: WorldId,
    pub action: Action,
}

impl Request {
    pub(crate) const fn is_write(&self) -> bool {
        !matches!(self.action, Action::List { .. } | Action::Detentions)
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

#[derive(Debug)]
pub enum Response {
    Ok,
    Already,
    NotFound,
    NotAllowed,
    OtherNation,
    Reports { pages: u16, rows: Vec<ReportRow> },
    Flagged(CharId),
    Expired(Vec<CharId>),
    Detentions(Vec<Detention>),
}
