//! One valid sample of every client request that specs/32 makes valid only in `in_world`
//! (MSG-003), in message ID order. Each names objects the session cannot act on, or its own
//! entity and the merchant beside it, so the server's answer is a refusal, an ignore, or the
//! plain reply a request about the player's own state gets.

use cs_bot::proto::*;

/// What a sample may name: the sender's own entity and character, and the merchant beside it.
#[derive(Debug, Clone, Copy)]
pub struct Ids {
    pub me: EntityId,
    pub character: u64,
    pub merchant: EntityId,
}

/// An entity, bundle, token or serial that does not exist.
const NONE: u32 = 9_999;

const fn at(area: u8, index: u16) -> Pos {
    Pos { area, index }
}

/// Every in-world-only client request except `ReturnToCharacterSelect` and `Logout`, which start a
/// departure and have their own rows.
#[allow(clippy::too_many_lines)]
pub fn samples(ids: Ids) -> Vec<ClientMessage> {
    use ClientMessage as C;
    let Ids {
        me,
        character,
        merchant,
    } = ids;
    let nobody = || "Nobody".to_owned();
    vec![
        C::MoveInput(MoveInput {
            seq: 1,
            tick: u32::MAX,
            position: [6.0, 0.0, 4.0],
            heading: 0.0,
            mode: MoveMode::Stop,
            speed: None,
        }),
        C::Interact(Interact { target: merchant }),
        C::Emote(Emote { action: 1 }),
        C::Posture(Posture { sitting: false }),
        C::ChatSend(ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: "hello".to_owned(),
        }),
        C::WhisperBlock(WhisperBlock { blocked: false }),
        C::Target(Target { target: None }),
        C::AttackStart(AttackStart { target: merchant }),
        C::AttackStop(AttackStop {}),
        C::RespawnRequest(RespawnRequest {}),
        C::TargetHpRequest(TargetHpRequest { target: NONE }),
        C::GmCommand(GmCommand {
            line: "unit-session-request".to_owned(),
        }),
        C::ItemMove(ItemMove {
            seq: 11,
            from: at(1, 0),
            to: at(1, 1),
            serial: u64::from(NONE),
            count: 1,
        }),
        C::ItemDestroy(ItemDestroy {
            seq: 12,
            at: at(1, 0),
            serial: u64::from(NONE),
            count: 1,
        }),
        C::ItemUse(ItemUse {
            seq: 13,
            at: at(1, 0),
            serial: u64::from(NONE),
            target: None,
            point: None,
            status: None,
        }),
        C::ItemDrop(ItemDrop {
            seq: 14,
            at: at(1, 0),
            serial: u64::from(NONE),
            count: 1,
        }),
        C::MoneyMove(MoneyMove {
            seq: 15,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Storage,
            amount: 1,
        }),
        C::InventoryRequest(InventoryRequest {}),
        C::LootOpen(LootOpen { bundle: NONE }),
        C::LootTake(LootTake {
            seq: 16,
            bundle: NONE,
            index: None,
        }),
        C::NpcMenuChoice(NpcMenuChoice {
            npc: merchant,
            menu: 1,
            choice: 0,
        }),
        C::ShopBuy(ShopBuy {
            seq: 17,
            npc: NONE,
            shop: 1,
            item: 2001,
            count: 1,
            to: None,
            price: 7,
            page: 0,
            place: 1,
        }),
        C::ShopSell(ShopSell {
            seq: 18,
            npc: NONE,
            at: at(1, 0),
            serial: u64::from(NONE),
            count: 1,
            price: 1,
        }),
        C::Repair(Repair {
            seq: 19,
            npc: NONE,
            at: at(1, 0),
            serial: u64::from(NONE),
            price: 1,
        }),
        C::NpcWindowClose(NpcWindowClose {
            npc: merchant,
            window: NpcWindow::Shop,
            code: None,
            detail: None,
        }),
        C::TradeAsk(TradeAsk { target: me }),
        C::TradeAnswer(TradeAnswer { accept: false }),
        C::TradeOffer(TradeOffer {
            seq: 20,
            at: at(1, 0),
            serial: u64::from(NONE),
            count: 1,
        }),
        C::TradeDecide(TradeDecide {}),
        C::TradeCancel(TradeCancel {}),
        C::ServiceRequest(ServiceRequest {
            seq: 21,
            npc: NONE,
            service: 1,
            action: ServiceAction::Preview,
            inputs: Vec::new(),
            text: None,
        }),
        C::SpendStatPoint(SpendStatPoint {
            seq: 22,
            stat: 1,
            points: 1,
        }),
        C::SkillCast(SkillCast {
            seq: 23,
            skill: NONE,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        }),
        C::SkillCancel(SkillCancel {}),
        C::ProjectileHit(ProjectileHit {
            cast: NONE,
            target: None,
            point: [6.0, 0.0, 4.0],
            projectile: 0,
        }),
        C::StatusCancel(StatusCancel { instance: NONE }),
        C::SkillPointSpend(SkillPointSpend { page: 1, points: 1 }),
        C::SkillReset(SkillReset {
            npc: NONE,
            query: true,
            price: 0,
        }),
        C::ClassChangeQuery(ClassChangeQuery { npc: NONE }),
        C::ClassChange(ClassChange { npc: NONE, class: 2 }),
        C::NpcAnswer(NpcAnswer {
            token: NONE,
            choice: 0,
            pick: None,
        }),
        C::NpcPromptAnswer(NpcPromptAnswer {
            token: NONE,
            number: Some(1),
            text: None,
        }),
        C::NpcDialogClose(NpcDialogClose {
            token: NONE,
            reason: DialogCloseReason::Closed,
        }),
        C::NpcQuestChoose(NpcQuestChoose {
            npc: NONE,
            quest: NONE,
        }),
        C::StatReset(StatReset {
            npc: NONE,
            query: true,
            price: 0,
        }),
        C::WarpChoose(WarpChoose { token: NONE, id: 1 }),
        C::ObjectUse(ObjectUse { event_id: NONE }),
        C::QuestRequest(QuestRequest {
            seq: 24,
            action: QuestAction::Check,
            quest: NONE,
            npc: None,
            pick: None,
        }),
        C::PartyInvite(PartyInvite { name: nobody() }),
        C::PartyAnswer(PartyAnswer {
            from: u64::from(NONE),
            accept: false,
            blocked: false,
        }),
        C::PartyLeave(PartyLeave {}),
        C::PartyKick(PartyKick {
            member: u64::from(NONE),
        }),
        C::PartyDisband(PartyDisband {}),
        C::PartyPromote(PartyPromote {
            member: u64::from(NONE),
        }),
        C::PartyLoot(PartyLoot {
            mode: PartyLootMode::Taker,
        }),
        C::BoardQuery(BoardQuery {
            page: 0,
            kind: BoardQueryKind::All,
            zone: None,
            level_band: 0,
        }),
        C::BoardRegister(BoardRegister {
            kind: BoardKind::Seeker,
            wanted: 0,
            message: "group".to_owned(),
        }),
        C::BoardRemove(BoardRemove {}),
        C::BoardJoinAsk(BoardJoinAsk { leader: nobody() }),
        C::BoardJoinAnswer(BoardJoinAnswer {
            seeker: u64::from(NONE),
            accept: false,
        }),
        C::ClanCreate(ClanCreate {
            name: "Clan".to_owned(),
        }),
        C::ClanInvite(ClanInvite { target: NONE }),
        C::ClanInviteAnswer(ClanInviteAnswer {
            invite: NONE,
            accept: false,
        }),
        C::ClanLeave(ClanLeave {}),
        C::ClanRemove(ClanRemove { name: nobody() }),
        C::ClanSetDuty(ClanSetDuty {
            name: nobody(),
            duty: 1,
        }),
        C::ClanDisband(ClanDisband {}),
        C::ClanNoticeSet(ClanNoticeSet {
            text: "notice".to_owned(),
        }),
        C::ClanMembersRequest(ClanMembersRequest {}),
        C::ClanTransferCandidatesRequest(ClanTransferCandidatesRequest {}),
        C::ClanTransfer(ClanTransfer { name: nobody() }),
        C::ClanMemberNoteSet(ClanMemberNoteSet {
            text: "note".to_owned(),
        }),
        C::ClanPointsRequest(ClanPointsRequest {}),
        C::ClanDonate(ClanDonate { amount: 1 }),
        C::ClanMethodSet(ClanMethodSet {
            method: ClanMethod::Free,
        }),
        C::ClanDonationsRequest(ClanDonationsRequest {}),
        C::AllianceInvite(AllianceInvite { target: NONE }),
        C::AllianceAnswer(AllianceAnswer {
            invite: NONE,
            accept: false,
        }),
        C::AllianceRemove(AllianceRemove { clan: NONE }),
        C::AllianceLeave(AllianceLeave {}),
        C::AllianceListRequest(AllianceListRequest {}),
        C::AllianceNoticeSet(AllianceNoticeSet {
            text: "notice".to_owned(),
        }),
        C::SymbolCheck(SymbolCheck {}),
        C::SymbolUpload(SymbolUpload {
            width: 8,
            height: 8,
            pixels: vec![0; 8 * 8 * 4],
        }),
        C::SymbolRequest(SymbolRequest { clans: vec![NONE] }),
        C::ClanWarDeclare(ClanWarDeclare {
            kind: ClanWarKind::Battle,
            target: Some(NONE),
            name: None,
        }),
        C::ClanWarAnswer(ClanWarAnswer {
            challenge: NONE,
            accept: false,
        }),
        C::ClanWarWithdraw(ClanWarWithdraw {}),
        C::ClanWarSurrender(ClanWarSurrender {}),
        C::FriendListRequest(FriendListRequest {}),
        C::FriendAdd(FriendAdd { name: nobody() }),
        C::FriendRemove(FriendRemove { name: nobody() }),
        C::BlockAdd(BlockAdd { name: nobody() }),
        C::BlockRemove(BlockRemove { name: nobody() }),
        C::MailListRequest(MailListRequest {}),
        C::MailRead(MailRead { id: u64::from(NONE) }),
        C::MailTake(MailTake { id: u64::from(NONE) }),
        C::MailDelete(MailDelete {
            ids: vec![u64::from(NONE)],
        }),
        C::MailSend(MailSend {
            to: nobody(),
            subject: "subject".to_owned(),
            text: "text".to_owned(),
            money: 0,
            item: None,
            postage: 0,
        }),
        C::RoomCreate(RoomCreate {
            name: "room".to_owned(),
            limit: 2,
            password: String::new(),
        }),
        C::RoomEnter(RoomEnter {
            owner: NONE,
            password: String::new(),
        }),
        C::RoomLeave(RoomLeave {}),
        C::RoomSay(RoomSay {
            text: "hello".to_owned(),
        }),
        C::RoomSetPassword(RoomSetPassword {
            password: "secret".to_owned(),
        }),
        C::RoomKick(RoomKick { name: nobody() }),
        C::NameChange(NameChange {
            ticket: NONE,
            name: "Renamed".to_owned(),
        }),
        C::RankingRequest(RankingRequest {
            ranking: 0,
            nation: 1,
            page: 0,
        }),
        C::TownReturn(TownReturn { seq: 25 }),
        C::Recommend(Recommend { target: NONE }),
        C::CompanionCommand(CompanionCommand {
            seq: 26,
            companion: NONE,
            command: CompanionCommandKind::Stop,
            stance: None,
            target: None,
            status: None,
        }),
        C::FamiliarFeed(FamiliarFeed {
            seq: 27,
            at: at(1, 0),
            serial: u64::from(NONE),
        }),
        C::FamiliarSpeak(FamiliarSpeak { message: 1 }),
        C::FamiliarLootFilter(FamiliarLootFilter {
            stackable: false,
            min_value: 0,
            enabled: false,
        }),
        C::StallOpen(StallOpen { seq: 28 }),
        C::StallAdd(StallAdd {
            seq: 29,
            place: 0,
            at: at(1, 0),
            serial: u64::from(NONE),
            count: 1,
            price: 1,
        }),
        C::StallRemove(StallRemove { seq: 30, place: 0 }),
        C::StallStart(StallStart {
            seq: 31,
            title: "stall".to_owned(),
        }),
        C::StallClose(StallClose {}),
        C::StallBrowse(StallBrowse { seq: 32, owner: NONE }),
        C::StallBuy(StallBuy {
            seq: 33,
            owner: NONE,
            place: 0,
            serial: u64::from(NONE),
            count: 1,
            price: 1,
            to: None,
        }),
        C::StallLeave(StallLeave {}),
        C::MallRequest(MallRequest { seq: 34 }),
        C::MallBuy(MallBuy {
            seq: 35,
            offer: NONE,
            price: 1,
        }),
        C::MallClose(MallClose {}),
        C::FormChoose(FormChoose {
            seq: 36,
            token: NONE,
            row: 0,
        }),
        C::FormChoiceClose(FormChoiceClose {
            token: NONE,
            reason: FormChoiceCloseReason::Closed,
        }),
        C::FortuneDraw(FortuneDraw {
            seq: 37,
            token: NONE,
            pick: 0,
        }),
        C::FortuneAccept(FortuneAccept { seq: 38, token: NONE }),
        C::FortuneClose(FortuneClose {
            token: NONE,
            reason: FortuneCloseReason::Closed,
        }),
        C::SealList(SealList {
            seq: 39,
            mode: SealMode::Seal,
            at: at(1, 0),
            serial: u64::from(NONE),
        }),
        C::SealCharacter(SealCharacter {
            seq: 40,
            at: at(1, 0),
            serial: u64::from(NONE),
            character,
            name: nobody(),
            code: "code".to_owned(),
        }),
        C::UnsealCharacter(UnsealCharacter {
            seq: 41,
            at: at(1, 0),
            serial: u64::from(NONE),
            slot: 1,
        }),
        C::SealInfoRequest(SealInfoRequest {
            seq: 42,
            serial: u64::from(NONE),
        }),
        C::SaleBoardQuery(SaleBoardQuery {
            seq: 43,
            kind: SaleKind::Buy,
            page: 0,
            open: true,
        }),
        C::SaleBoardRegister(SaleBoardRegister {
            seq: 44,
            kind: SaleKind::Buy,
            title: "title".to_owned(),
            memo: "memo".to_owned(),
            price: 1,
        }),
        C::SaleBoardRemove(SaleBoardRemove {
            seq: 45,
            kind: SaleKind::Buy,
            post: NONE,
        }),
        C::SaleBoardTrade(SaleBoardTrade {
            seq: 46,
            kind: SaleKind::Buy,
            post: NONE,
            fee: 0,
        }),
        C::WarInfoRequest(WarInfoRequest { war: 1 }),
        C::EventJoin(EventJoin { war: 1, join: true }),
        C::RoomEventJoin(RoomEventJoin { event: 1, join: true }),
        C::DuelChallenge(DuelChallenge { target: nobody() }),
        C::DuelAnswer(DuelAnswer { accept: false }),
        C::ArenaListRequest(ArenaListRequest { npc: NONE, page: 0 }),
        C::ArenaCreate(ArenaCreate {
            npc: NONE,
            kind: ArenaKind::Single,
            name: "arena".to_owned(),
            password: None,
        }),
        C::ArenaJoin(ArenaJoin {
            npc: NONE,
            room: 1,
            spectate: true,
            password: None,
        }),
        C::LobbyAction(LobbyAction {
            action: LobbyActionKind::Leave,
        }),
        C::LobbyChat(LobbyChat {
            from: None,
            text: "hello".to_owned(),
        }),
        C::LobbyBet(LobbyBet {
            slot: 0,
            op: LobbyBetOp::Remove,
            at: None,
            serial: None,
            count: 0,
        }),
        C::Report(Report {
            name: nobody(),
            charge: "charge".to_owned(),
        }),
        C::ReportListRequest(ReportListRequest { page: 0 }),
        C::ReportVote(ReportVote {
            report: NONE,
            vote: ReportVoteKind::Consent,
        }),
        C::Question(Question {
            op: QuestionOp::Ask,
            name: Some(nobody()),
            text: Some("question".to_owned()),
            count: None,
            code: None,
        }),
        C::ElectionRequest(ElectionRequest {
            npc: NONE,
            op: ElectionOp::Nominees,
            name: None,
            text: None,
        }),
        C::ImpeachRequest(ImpeachRequest {
            npc: None,
            op: ImpeachRequestOp::Status,
            in_favour: None,
        }),
        C::RulerCommand(RulerCommand {
            command: RulerCommandKind::Weather,
            rate: None,
            name: None,
            amount: None,
            weather: Some(1),
            text: None,
        }),
        C::TreasuryRequest(TreasuryRequest {
            npc: NONE,
            op: TreasuryOp::Check,
            rate: None,
            text: None,
        }),
        C::MapVoteRequest(MapVoteRequest {
            npc: NONE,
            op: MapVoteRequestOp::Time,
            zone: None,
        }),
        C::SiegeRequest(SiegeRequest {
            npc: NONE,
            castle: 1,
            op: SiegeOp::Cancel,
            town: None,
            rate: None,
            fee: None,
        }),
        C::CloakBuy(CloakBuy {
            npc: NONE,
            cloak: 1,
            colour: 0,
        }),
    ]
}
