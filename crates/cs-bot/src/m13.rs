//! World requests for companions, stalls, mall, item extras and the sale board.

use cs_proto::ClientMessage;

use crate::{Bot, BotError};

impl Bot {
    /// Cast an available skill using the summoned familiar's vitals and cooldown.
    pub fn familiar_cast(&self, mut request: cs_proto::SkillCast) -> Result<(), BotError> {
        request.familiar = Some(true);
        self.skill_cast(request)
    }

    pub fn companion_command(&self, request: cs_proto::CompanionCommand) -> Result<(), BotError> {
        self.send(ClientMessage::CompanionCommand(request))
    }

    pub fn familiar_feed(&self, request: cs_proto::FamiliarFeed) -> Result<(), BotError> {
        self.send(ClientMessage::FamiliarFeed(request))
    }

    pub fn familiar_speak(&self, request: cs_proto::FamiliarSpeak) -> Result<(), BotError> {
        self.send(ClientMessage::FamiliarSpeak(request))
    }

    pub fn familiar_loot_filter(&self, request: cs_proto::FamiliarLootFilter) -> Result<(), BotError> {
        self.send(ClientMessage::FamiliarLootFilter(request))
    }

    pub fn stall_open(&self, request: cs_proto::StallOpen) -> Result<(), BotError> {
        self.send(ClientMessage::StallOpen(request))
    }

    pub fn stall_add(&self, request: cs_proto::StallAdd) -> Result<(), BotError> {
        self.send(ClientMessage::StallAdd(request))
    }

    pub fn stall_remove(&self, request: cs_proto::StallRemove) -> Result<(), BotError> {
        self.send(ClientMessage::StallRemove(request))
    }

    pub fn stall_start(&self, request: cs_proto::StallStart) -> Result<(), BotError> {
        self.send(ClientMessage::StallStart(request))
    }

    pub fn stall_close(&self) -> Result<(), BotError> {
        self.send(ClientMessage::StallClose(cs_proto::StallClose {}))
    }

    pub fn stall_browse(&self, request: cs_proto::StallBrowse) -> Result<(), BotError> {
        self.send(ClientMessage::StallBrowse(request))
    }

    pub fn stall_buy(&self, request: cs_proto::StallBuy) -> Result<(), BotError> {
        self.send(ClientMessage::StallBuy(request))
    }

    pub fn stall_leave(&self) -> Result<(), BotError> {
        self.send(ClientMessage::StallLeave(cs_proto::StallLeave {}))
    }

    /// Show or adjust an account's mall points through the GM command.
    pub fn mall_points(&self, arguments: &str) -> Result<(), BotError> {
        self.gm_command(&format!("mallpoints {arguments}"))
    }

    /// Deliver a mall offer through the GM command.
    pub fn mall_give(&self, offer: u32, target: &str) -> Result<(), BotError> {
        self.gm_command(&format!("mallgive {offer} {target}"))
    }

    pub fn mall_request(&self, request: cs_proto::MallRequest) -> Result<(), BotError> {
        self.send(ClientMessage::MallRequest(request))
    }

    pub fn mall_buy(&self, request: cs_proto::MallBuy) -> Result<(), BotError> {
        self.send(ClientMessage::MallBuy(request))
    }

    pub fn mall_close(&self) -> Result<(), BotError> {
        self.send(ClientMessage::MallClose(cs_proto::MallClose {}))
    }

    pub fn form_choose(&self, request: cs_proto::FormChoose) -> Result<(), BotError> {
        self.send(ClientMessage::FormChoose(request))
    }

    pub fn form_choice_close(&self, request: cs_proto::FormChoiceClose) -> Result<(), BotError> {
        self.send(ClientMessage::FormChoiceClose(request))
    }

    pub fn fortune_draw(&self, request: cs_proto::FortuneDraw) -> Result<(), BotError> {
        self.send(ClientMessage::FortuneDraw(request))
    }

    pub fn fortune_accept(&self, request: cs_proto::FortuneAccept) -> Result<(), BotError> {
        self.send(ClientMessage::FortuneAccept(request))
    }

    pub fn fortune_close(&self, request: cs_proto::FortuneClose) -> Result<(), BotError> {
        self.send(ClientMessage::FortuneClose(request))
    }

    pub fn seal_list(&self, request: cs_proto::SealList) -> Result<(), BotError> {
        self.send(ClientMessage::SealList(request))
    }

    pub fn seal_character(&self, request: cs_proto::SealCharacter) -> Result<(), BotError> {
        self.send(ClientMessage::SealCharacter(request))
    }

    pub fn unseal_character(&self, request: cs_proto::UnsealCharacter) -> Result<(), BotError> {
        self.send(ClientMessage::UnsealCharacter(request))
    }

    pub fn seal_info_request(&self, request: cs_proto::SealInfoRequest) -> Result<(), BotError> {
        self.send(ClientMessage::SealInfoRequest(request))
    }

    pub fn sale_board_query(&self, request: cs_proto::SaleBoardQuery) -> Result<(), BotError> {
        self.send(ClientMessage::SaleBoardQuery(request))
    }

    pub fn sale_board_register(&self, request: cs_proto::SaleBoardRegister) -> Result<(), BotError> {
        self.send(ClientMessage::SaleBoardRegister(request))
    }

    pub fn sale_board_remove(&self, request: cs_proto::SaleBoardRemove) -> Result<(), BotError> {
        self.send(ClientMessage::SaleBoardRemove(request))
    }

    pub fn sale_board_trade(&self, request: cs_proto::SaleBoardTrade) -> Result<(), BotError> {
        self.send(ClientMessage::SaleBoardTrade(request))
    }
}
