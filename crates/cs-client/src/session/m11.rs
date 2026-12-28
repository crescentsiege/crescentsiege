//! M11 requests awaiting live wire support (specs/32, 0x0B00 and 0x0C00).

use serde::Deserialize;

use super::{
    items::{Name, read_u64, read_u64_list},
    messages::EntityId,
    social::{ClanId, ClanMethod, ClanName, ClanWarKind, MailAttachment, Text1k},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    // Clans: membership, duties, notice, lists, transfer.
    ClanCreate {
        name: ClanName,
    },
    ClanInvite {
        target: EntityId,
    },
    ClanInviteAnswer {
        invite: u32,
        accept: bool,
    },
    ClanLeave {},
    ClanRemove {
        name: Name,
    },
    ClanSetDuty {
        name: Name,
        duty: u8,
    },
    ClanDisband {},
    ClanNoticeSet {
        text: Text1k,
    },
    ClanMembersRequest {},
    ClanTransferCandidatesRequest {},
    /// CSC-025 (Q-2425): sets the player's own note (CSS-050A).
    ClanMemberNoteSet {
        text: String,
    },
    ClanTransfer {
        name: Name,
    },

    // Clan points.
    ClanPointsRequest {},
    ClanDonate {
        #[serde(deserialize_with = "read_u64")]
        amount: u64,
    },
    ClanMethodSet {
        method: ClanMethod,
    },
    ClanDonationsRequest {},

    // Alliances.
    AllianceInvite {
        target: EntityId,
    },
    AllianceAnswer {
        invite: u32,
        accept: bool,
    },
    AllianceRemove {
        clan: ClanId,
    },
    AllianceLeave {},
    AllianceListRequest {},
    /// CSC-052, CSS-072A (Q-2447): sets the alliance's notice; an empty text clears it.
    AllianceNoticeSet {
        text: String,
    },

    // Symbols.
    SymbolCheck {},
    SymbolUpload {
        width: u8,
        height: u8,
        pixels: Vec<u8>,
    },
    SymbolRequest {
        clans: Vec<ClanId>,
    },

    // Clan wars and battles.
    ClanWarDeclare {
        kind: ClanWarKind,
        target: Option<EntityId>,
        name: Option<Name>,
    },
    ClanWarAnswer {
        challenge: u32,
        accept: bool,
    },
    ClanWarWithdraw {},
    ClanWarSurrender {},

    // Friends and block list.
    FriendListRequest {},
    FriendAdd {
        name: Name,
    },
    FriendRemove {
        name: Name,
    },
    BlockAdd {
        name: Name,
    },
    BlockRemove {
        name: Name,
    },

    // Letters.
    MailListRequest {},
    MailRead {
        #[serde(deserialize_with = "read_u64")]
        id: u64,
    },
    MailTake {
        #[serde(deserialize_with = "read_u64")]
        id: u64,
    },
    MailDelete {
        #[serde(deserialize_with = "read_u64_list")]
        ids: Vec<u64>,
    },
    MailSend {
        to: Name,
        subject: String,
        text: Text1k,
        #[serde(deserialize_with = "read_u64")]
        money: u64,
        item: Option<MailAttachment>,
        #[serde(deserialize_with = "read_u64")]
        postage: u64,
    },

    // Chat rooms.
    RoomCreate {
        name: String,
        limit: u8,
        password: String,
    },
    RoomEnter {
        owner: EntityId,
        password: String,
    },
    RoomLeave {},
    RoomSay {
        text: String,
    },
    RoomSetPassword {
        password: String,
    },
    RoomKick {
        name: Name,
    },

    // Name changes and rankings.
    NameChange {
        ticket: u32,
        name: ClanName,
    },
    RankingRequest {
        ranking: u8,
        nation: u8,
        page: u16,
    },
}
