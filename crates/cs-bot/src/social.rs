//! World requests for clans and social features.

use cs_proto::ClientMessage;

use crate::{Bot, BotError};

impl Bot {
    /// Confirm a clan name entered through the local CSC-030 social action.
    /// The action itself sends no packet. Use this path only with direct creation enabled.
    pub fn confirm_social_clan_create(&self, name: String) -> Result<(), BotError> {
        self.clan_create(cs_proto::ClanCreate { name })
    }

    pub fn clan_create(&self, request: cs_proto::ClanCreate) -> Result<(), BotError> {
        self.send(ClientMessage::ClanCreate(request))
    }

    pub fn clan_invite(&self, request: cs_proto::ClanInvite) -> Result<(), BotError> {
        self.send(ClientMessage::ClanInvite(request))
    }

    pub fn clan_invite_answer(&self, request: cs_proto::ClanInviteAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::ClanInviteAnswer(request))
    }

    pub fn clan_leave(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanLeave(cs_proto::ClanLeave {}))
    }

    pub fn clan_remove(&self, request: cs_proto::ClanRemove) -> Result<(), BotError> {
        self.send(ClientMessage::ClanRemove(request))
    }

    pub fn clan_set_duty(&self, request: cs_proto::ClanSetDuty) -> Result<(), BotError> {
        self.send(ClientMessage::ClanSetDuty(request))
    }

    pub fn clan_disband(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanDisband(cs_proto::ClanDisband {}))
    }

    pub fn clan_notice_set(&self, request: cs_proto::ClanNoticeSet) -> Result<(), BotError> {
        self.send(ClientMessage::ClanNoticeSet(request))
    }

    /// CSS-050A: set the sender's own note in its clan's member list.
    pub fn clan_member_note_set(&self, request: cs_proto::ClanMemberNoteSet) -> Result<(), BotError> {
        self.send(ClientMessage::ClanMemberNoteSet(request))
    }

    pub fn clan_members_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanMembersRequest(cs_proto::ClanMembersRequest {}))
    }

    pub fn clan_transfer_candidates_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanTransferCandidatesRequest(
            cs_proto::ClanTransferCandidatesRequest {},
        ))
    }

    pub fn clan_transfer(&self, request: cs_proto::ClanTransfer) -> Result<(), BotError> {
        self.send(ClientMessage::ClanTransfer(request))
    }

    pub fn clan_points_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanPointsRequest(cs_proto::ClanPointsRequest {}))
    }

    pub fn clan_donate(&self, request: cs_proto::ClanDonate) -> Result<(), BotError> {
        self.send(ClientMessage::ClanDonate(request))
    }

    pub fn clan_method_set(&self, request: cs_proto::ClanMethodSet) -> Result<(), BotError> {
        self.send(ClientMessage::ClanMethodSet(request))
    }

    pub fn clan_donations_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanDonationsRequest(
            cs_proto::ClanDonationsRequest {},
        ))
    }

    pub fn alliance_invite(&self, request: cs_proto::AllianceInvite) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceInvite(request))
    }

    pub fn alliance_answer(&self, request: cs_proto::AllianceAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceAnswer(request))
    }

    pub fn alliance_remove(&self, request: cs_proto::AllianceRemove) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceRemove(request))
    }

    pub fn alliance_leave(&self) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceLeave(cs_proto::AllianceLeave {}))
    }

    /// CSS-072A: set the notice of the alliance the sender's clan leads.
    pub fn alliance_notice_set(&self, request: cs_proto::AllianceNoticeSet) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceNoticeSet(request))
    }

    pub fn alliance_list_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::AllianceListRequest(
            cs_proto::AllianceListRequest {},
        ))
    }

    pub fn symbol_check(&self) -> Result<(), BotError> {
        self.send(ClientMessage::SymbolCheck(cs_proto::SymbolCheck {}))
    }

    pub fn symbol_upload(&self, request: cs_proto::SymbolUpload) -> Result<(), BotError> {
        self.send(ClientMessage::SymbolUpload(request))
    }

    pub fn symbol_request(&self, request: cs_proto::SymbolRequest) -> Result<(), BotError> {
        self.send(ClientMessage::SymbolRequest(request))
    }

    pub fn clan_war_declare(&self, request: cs_proto::ClanWarDeclare) -> Result<(), BotError> {
        self.send(ClientMessage::ClanWarDeclare(request))
    }

    pub fn clan_war_answer(&self, request: cs_proto::ClanWarAnswer) -> Result<(), BotError> {
        self.send(ClientMessage::ClanWarAnswer(request))
    }

    pub fn clan_war_withdraw(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanWarWithdraw(cs_proto::ClanWarWithdraw {}))
    }

    pub fn clan_war_surrender(&self) -> Result<(), BotError> {
        self.send(ClientMessage::ClanWarSurrender(cs_proto::ClanWarSurrender {}))
    }

    pub fn friend_list_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::FriendListRequest(cs_proto::FriendListRequest {}))
    }

    pub fn friend_add(&self, request: cs_proto::FriendAdd) -> Result<(), BotError> {
        self.send(ClientMessage::FriendAdd(request))
    }

    pub fn friend_remove(&self, request: cs_proto::FriendRemove) -> Result<(), BotError> {
        self.send(ClientMessage::FriendRemove(request))
    }

    pub fn block_add(&self, request: cs_proto::BlockAdd) -> Result<(), BotError> {
        self.send(ClientMessage::BlockAdd(request))
    }

    pub fn block_remove(&self, request: cs_proto::BlockRemove) -> Result<(), BotError> {
        self.send(ClientMessage::BlockRemove(request))
    }

    pub fn mail_list_request(&self) -> Result<(), BotError> {
        self.send(ClientMessage::MailListRequest(cs_proto::MailListRequest {}))
    }

    pub fn mail_read(&self, request: cs_proto::MailRead) -> Result<(), BotError> {
        self.send(ClientMessage::MailRead(request))
    }

    pub fn mail_take(&self, request: cs_proto::MailTake) -> Result<(), BotError> {
        self.send(ClientMessage::MailTake(request))
    }

    pub fn mail_delete(&self, request: cs_proto::MailDelete) -> Result<(), BotError> {
        self.send(ClientMessage::MailDelete(request))
    }

    pub fn mail_send(&self, request: cs_proto::MailSend) -> Result<(), BotError> {
        self.send(ClientMessage::MailSend(request))
    }

    pub fn room_create(&self, request: cs_proto::RoomCreate) -> Result<(), BotError> {
        self.send(ClientMessage::RoomCreate(request))
    }

    pub fn room_enter(&self, request: cs_proto::RoomEnter) -> Result<(), BotError> {
        self.send(ClientMessage::RoomEnter(request))
    }

    pub fn room_leave(&self) -> Result<(), BotError> {
        self.send(ClientMessage::RoomLeave(cs_proto::RoomLeave {}))
    }

    pub fn room_say(&self, request: cs_proto::RoomSay) -> Result<(), BotError> {
        self.send(ClientMessage::RoomSay(request))
    }

    pub fn room_set_password(&self, request: cs_proto::RoomSetPassword) -> Result<(), BotError> {
        self.send(ClientMessage::RoomSetPassword(request))
    }

    pub fn room_kick(&self, request: cs_proto::RoomKick) -> Result<(), BotError> {
        self.send(ClientMessage::RoomKick(request))
    }

    pub fn name_change(&self, request: cs_proto::NameChange) -> Result<(), BotError> {
        self.send(ClientMessage::NameChange(request))
    }

    pub fn ranking_request(&self, request: cs_proto::RankingRequest) -> Result<(), BotError> {
        self.send(ClientMessage::RankingRequest(request))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use cs_net::Event;
    use cs_net::testing::{MemoryPair, memory_pair};
    use cs_proto::{ClanCreate, ClientMessage, GmCommand};

    use crate::Bot;

    /// CSC-030: starting a clan creation is local to the client (the checks and the name
    /// window send nothing); the one message of the flow is the `ClanCreate` that confirms the
    /// name the player typed, carried unchanged.
    #[tokio::test(start_paused = true)]
    async fn csc_030_clan_creation_sends_only_the_confirmed_name_as_clan_create() {
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        let (_server, mut inbound) = incoming.split();
        let bot = Bot::from_connection(client);

        // The name as typed, multi-byte characters included, up to the wire's `Name` bound.
        bot.confirm_social_clan_create("Órden of Ash".to_owned()).unwrap();
        // A marker after it shows nothing else was sent in between.
        bot.gm_command("marker").unwrap();

        let Some(Event::Message(first)) = inbound.recv().await else {
            panic!("the server end received nothing");
        };
        assert_eq!(
            first,
            ClientMessage::ClanCreate(ClanCreate {
                name: "Órden of Ash".to_owned()
            })
        );
        let Some(Event::Message(second)) = inbound.recv().await else {
            panic!("the marker did not arrive");
        };
        assert_eq!(
            second,
            ClientMessage::GmCommand(GmCommand {
                line: "marker".to_owned()
            })
        );
    }
}
