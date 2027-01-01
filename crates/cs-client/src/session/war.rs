//! Client-local war, nation and siege messages (specs/32, 0x0D00).

use serde::Deserialize;

use super::{
    items::{Name, Pos, read_optional_u64, read_u64},
    messages::{EntityId, ZoneId},
    social::{ClanId, ClanName},
};

pub use super::{
    messages::Standing,
    scenes::{Text, UtcTime, WarId, WkcCode},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    DuelChallenge {
        target: Name,
    },
    DuelAnswer {
        accept: bool,
    },
    ArenaListRequest {
        npc: EntityId,
        page: u8,
    },
    ArenaCreate {
        npc: EntityId,
        kind: ArenaKind,
        name: String,
        password: Option<String>,
    },
    ArenaJoin {
        npc: EntityId,
        room: u16,
        spectate: bool,
        password: Option<String>,
    },
    LobbyAction {
        action: LobbyAction,
    },
    LobbyChat {
        from: Option<Name>,
        text: String,
    },
    LobbyBet {
        slot: u8,
        op: LobbyBetOp,
        at: Option<Pos>,
        #[serde(default, deserialize_with = "read_optional_u64")]
        serial: Option<u64>,
        count: u32,
    },
    Report {
        name: Name,
        charge: String,
    },
    ReportListRequest {
        page: u16,
    },
    ReportVote {
        report: u32,
        vote: ReportVote,
    },
    Question {
        op: QuestionOp,
        name: Option<Name>,
        text: Option<String>,
        count: Option<u16>,
        code: Option<WkcCode>,
    },
    ElectionRequest {
        npc: EntityId,
        op: ElectionOp,
        name: Option<Name>,
        text: Option<String>,
    },
    ImpeachRequest {
        npc: Option<EntityId>,
        op: ImpeachRequestOp,
        in_favour: Option<bool>,
    },
    RulerCommand {
        command: RulerCommand,
        rate: Option<u8>,
        name: Option<Name>,
        #[serde(default, deserialize_with = "read_optional_u64")]
        amount: Option<u64>,
        weather: Option<u16>,
        text: Option<String>,
    },
    TreasuryRequest {
        npc: EntityId,
        op: TreasuryOp,
        rate: Option<u8>,
        text: Option<String>,
    },
    MapVoteRequest {
        npc: EntityId,
        op: MapVoteRequestOp,
        zone: Option<ZoneId>,
    },
    SiegeRequest {
        npc: EntityId,
        castle: u8,
        op: SiegeOp,
        town: Option<u8>,
        rate: Option<u8>,
        #[serde(default, deserialize_with = "read_optional_u64")]
        fee: Option<u64>,
    },
    CloakBuy {
        npc: EntityId,
        cloak: u16,
        colour: u32,
    },
}

macro_rules! choices {
    ($($name:ident { $($variant:ident),+ $(,)? })+) => {
        $(
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum $name {
                $($variant),+
            }
        )+
    };
}

choices! {
    WarPhase { Closed, Open, Closing }
    DuelPhase { None, Challenged, Waiting, Fighting }
    DuelResult { Won, Lost, Draw }
    ArenaKind { Clan, Single }
    ArenaState { Waiting, Playing }
    ArenaOp { Create, Join, Spectate, Leave, List }
    LobbyAction {
        Enter, Leave, Ready, NotReady, GroupReady, StadiumUp, StadiumDown,
        RuleUp, RuleDown, StakeUp, StakeDown, Start,
    }
    LobbyBetOp { Place, Remove }
    ReportVote { Consent, Object, Cancel }
    QuestionOp { Ask, Asked, Answer, Answered, Detain, Status }
    RulerWindow { Election, Treasury }
    ElectionOp { Schedule, Nominate, TurnDown, Nominees, Vote, Plans, Plan, PostPlan }
    ElectionPhase { None, Nomination, Election, ImpeachmentElection }
    ImpeachRequestOp { Propose, SenateVote, PublicVote, Status, Supporters }
    ImpeachReplyOp { Propose, SenateVote, PublicVote, Status, Supporters, Prompt }
    ImpeachPhase { None, Senate, Public }
    RulerCommand { CoinEvent, ExpEvent, Prize, Weather, RoyalOrder }
    TreasuryOp { Check, Collect, Rate, SetRate, RulerItem, Introduction, WriteIntroduction }
    MapVoteRequestOp { Time, Maps, Vote }
    MapVoteReplyOp { Open, Time, Maps, Vote }
    SiegeWindow { Guard, Administration }
    SiegeOp { Apply, Cancel, Schedule, Assault, Challengers, Defenders, Collect, Tariff, SetRate, SetFee }
    SiegeScheduleKind { RegisterFrom, RegisterUntil, Siege }
    RoomEventPhase { None, SignUp, Playing, Decided }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClanTag {
    pub clan: ClanId,
    pub name: ClanName,
    pub symbol: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectiveOwner {
    pub index: u8,
    pub owner: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NationScore {
    pub nation: u8,
    pub score: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NationCount {
    pub nation: u8,
    pub players: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardSection {
    pub section: u8,
    pub rows: Vec<BoardRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardRow {
    pub row: u8,
    pub name: Name,
    pub clan: Option<ClanTag>,
    pub value: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArenaRoom {
    pub room: u16,
    pub kind: ArenaKind,
    pub state: ArenaState,
    pub locked: bool,
    pub name: String,
    pub manager: Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LobbyGroup {
    pub group: u8,
    pub ready: bool,
    pub members: Vec<LobbyMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LobbyMember {
    pub name: Name,
    pub first: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BetSlot {
    pub slot: u8,
    pub item: u32,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportRow {
    pub report: u32,
    pub name: Name,
    pub reporter: Name,
    pub consents: u16,
    pub objections: u16,
    #[serde(deserialize_with = "read_u64")]
    pub date: UtcTime,
    pub charge: String,
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElectionNominee {
    pub name: Name,
    pub clan: Option<ClanTag>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapVotes {
    pub zone: ZoneId,
    pub votes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiegeClan {
    pub clan: ClanTag,
    pub nation: u8,
    pub members: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiegeSchedule {
    pub kind: SiegeScheduleKind,
    pub weekday: u8,
    pub minute: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiegeRate {
    pub town: u8,
    pub rate: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloakOffer {
    pub cloak: u16,
    #[serde(deserialize_with = "read_u64")]
    pub price: u64,
    #[serde(deserialize_with = "read_u64")]
    pub clan_points: u64,
}
