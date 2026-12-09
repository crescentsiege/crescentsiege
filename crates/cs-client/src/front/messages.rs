//! Client-local messages for the front-end subset of specs/31 and 32 (GST-195, GST-197).

use std::fmt;

use cs_formats::strings::StringId;

/// Messages the front end sends through a session port (GST-195, MSG-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    Hello {
        protocol: [u16; 2],
        client_build: String,
        platform: ClientPlatform,
        realm: String,
        role: SessionRole,
    },
    Login {
        account: Credential,
        password: Credential,
    },
    CreateAccount {
        account: Credential,
        password: Credential,
    },
    ServerListRequest,
    SelectServer {
        world: u16,
    },
    Ticket {
        ticket: Ticket,
    },
    CreateCharacter {
        slot: u8,
        name: String,
        nation: u8,
        race: u16,
        class: u16,
        appearance: Vec<u16>,
        stats: Vec<StatPoints>,
    },
    DeleteCharacter {
        id: u64,
        confirm_name: String,
    },
    SelectCharacter {
        id: u64,
    },
    /// Offline extension for the GST-130 window.
    RenameCharacter {
        id: u64,
        name: String,
    },
    ZoneReady {
        zone: u16,
    },
    Disconnect {
        reason: DisconnectReason,
        detail: Option<StringId>,
    },
    ReturnToCharacterSelect,
    Logout,
}

/// Messages the front end receives through a session port (GST-195, MSG-001).
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    HelloOk {
        protocol: [u16; 2],
        realm_name: String,
        content_release: u64,
        release_hash: [u8; 32],
        motd: Option<StringId>,
        /// Whether the server allows open registration (SES-004); false on the world role (Q-1666).
        registration: bool,
    },
    HelloReject {
        reason: HelloRejectReason,
        min_client_build: Option<String>,
    },
    LoginOk {
        account_id: u64,
        gm_level: u8,
    },
    LoginFail {
        reason: LoginFailReason,
        until: Option<u64>,
        retry_after: Option<u32>,
    },
    CreateAccountResult {
        result: RegistrationResult,
    },
    ServerList {
        worlds: Vec<WorldSummary>,
        rulers: Option<Vec<WorldRuler>>,
    },
    WorldTicket {
        ticket: Ticket,
        host: String,
        port: u16,
        expires_in: u16,
    },
    CharacterList {
        slots: Vec<Option<CharacterSummary>>,
    },
    CreateCharacterResult {
        result: CreateResult,
        summary: Option<CharacterSummary>,
    },
    DeleteCharacterResult {
        result: DeleteResult,
    },
    /// Offline extension for the GST-130 window.
    RenameRequired {
        id: u64,
    },
    RenameCharacterResult {
        id: u64,
        result: RenameResult,
    },
    EnterWorld {
        zone: u16,
        position: [f32; 3],
        heading: f32,
        character: Box<CharacterState>,
        tick: u32,
        tick_rate: u16,
        time_of_day: f32,
    },
    ZoneEntered {
        zone: u16,
    },
    ZoneChange {
        zone: u16,
        position: [f32; 3],
        heading: f32,
    },
    Teleport {
        position: [f32; 3],
        heading: f32,
    },
    Disconnect {
        reason: DisconnectReason,
        detail: Option<StringId>,
    },
    SystemMessage {
        text: StringId,
        args: Vec<String>,
        style: SystemMessageStyle,
    },
    /// War state available to the loading window selector.
    WarState {
        last_winner: u8,
        open: bool,
    },
    LogoutCountdown {
        seconds: u16,
    },
}

/// The connection role for a front-end message (SES-001, SES-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionRole {
    Login,
    World,
}

/// The platform reported when opening a session (SES-001, PLAT-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPlatform {
    Windows,
    Linux,
    Macos,
    Other,
}

/// An account name or password carried in memory (SES-003, SES-004, GST-045).
#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(transparent)]
pub struct Credential(pub String);

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential(..)")
    }
}

/// The token exchanged when handing off from the login role to the world role (SES-006, SES-010).
#[derive(Clone, PartialEq, Eq)]
pub struct Ticket(pub [u8; 32]);

impl fmt::Debug for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ticket(..)")
    }
}

/// Refusal to open the requested session (SES-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelloRejectReason {
    Version,
    Realm,
    Maintenance,
    Full,
}

/// Refusal to authenticate an account (SES-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginFailReason {
    BadCredentials,
    Banned,
    AlreadyOnline,
    RateLimited,
    Maintenance,
}

/// The result of registering an account (SES-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationResult {
    Ok,
    NameTaken,
    NameInvalid,
    PasswordWeak,
    Disabled,
    RateLimited,
}

/// A world's entry in the login server's world list (SES-005, GST-050).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldSummary {
    pub id: u16,
    pub name: String,
    pub population: Population,
    pub status: WorldStatus,
    pub characters: u8,
}

/// A world's population band (SES-005, GST-055).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Population {
    Low,
    Medium,
    High,
    Full,
}

/// A world's availability (SES-005, GST-060).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldStatus {
    Open,
    Locked,
    Maintenance,
}

/// A nation ruler's display data, keyed by world and nation (GST-053, WAR-090).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldRuler {
    pub world: u16,
    pub nation: u8,
    pub name: String,
    pub introduction: String,
}

/// The contents of a used slot in character select (SES-011, GST-090).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterSummary {
    #[serde(deserialize_with = "crate::session::items::read_u64")]
    pub id: u64,
    pub name: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub level: u16,
    pub zone: u16,
    pub appearance: Vec<u16>,
    pub equipment: Vec<EquippedItem>,
}

/// An item worn in a character's equipment slot (SES-011, GST-091).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquippedItem {
    pub slot: u8,
    pub item: u32,
}

/// Spent creation points for a profile stat (CHA-002, GST-122).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatPoints {
    pub id: u16,
    pub points: u16,
}

/// The outcome of a character creation request (SES-012, GST-123).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateResult {
    Ok,
    NameTaken,
    NameInvalid,
    SlotUsed,
    NotAllowed,
    Other,
}

/// The outcome of a character deletion request (SES-013, GST-132).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteResult {
    Ok,
    NameMismatch,
    NotFound,
    LevelTooHigh,
    NotAllowed,
}

/// Result carried by the offline extension to the GST-130 select exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameResult {
    Accepted,
    NameTaken,
    Failed,
}

/// The entering player's state (SES-014, MSG-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterState {
    pub summary: CharacterSummary,
    pub hp: u32,
    pub hp_max: u32,
    pub mp: u32,
    pub mp_max: u32,
    /// Stat ID and effective value pairs.
    pub stats: Vec<(u16, i32)>,
    pub experience: u64,
    pub experience_next: u64,
    pub flags: u32,
    pub social: Option<SocialTag>,
}

/// Optional social display state sent with the entering player (CSS-080, MSG-001).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialTag {
    pub clan: Option<SocialClan>,
    pub mark: u16,
    pub room: Option<SocialRoom>,
}

/// The entering player's clan display data (CSS-080, MSG-001).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialClan {
    pub id: u32,
    pub name: String,
    pub duty: u8,
    pub tier: u8,
    pub grade: u8,
    pub alliance: u32,
    pub symbol: u16,
    pub cloak: u16,
    pub cloak_colour: u32,
    #[serde(default)]
    pub place: Option<u8>,
}

/// The entering player's room display data (CSS-080, MSG-001).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialRoom {
    pub room: u32,
    pub title: String,
    pub locked: bool,
}

/// The reason sent before closing a connection (NET-033, GST-171).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisconnectReason {
    Shutdown,
    Kicked,
    Banned,
    DuplicateLogin,
    ProtocolError,
    Timeout,
    Version,
    Maintenance,
    Other,
}

/// Presentation style for a server system message (MSG-001, GST-172).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemMessageStyle {
    Chat,
    Box,
    Banner,
}

impl DisconnectReason {
    pub(super) fn message_role(self) -> &'static str {
        match self {
            Self::Shutdown => "disconnect.shutdown",
            Self::Kicked => "disconnect.kicked",
            Self::Banned => "disconnect.banned",
            Self::DuplicateLogin => "disconnect.duplicate_login",
            Self::ProtocolError => "disconnect.protocol_error",
            Self::Timeout => "disconnect.timeout",
            Self::Version => "disconnect.version",
            Self::Maintenance => "disconnect.maintenance",
            Self::Other => "disconnect.other",
        }
    }
}
