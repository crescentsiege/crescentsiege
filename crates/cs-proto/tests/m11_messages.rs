#![allow(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

use cs_proto::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sample {
    Empty,
    Mixed,
    Full,
}

impl Sample {
    fn count(self, max: usize, min: usize) -> usize {
        match self {
            Self::Empty => min,
            Self::Mixed => 1,
            Self::Full => max,
        }
    }

    fn text(self, max: usize, min: usize) -> String {
        "x".repeat(self.count(max, min))
    }
}

fn alliance_clan(sample: Sample) -> AllianceClan {
    AllianceClan {
        clan: if sample == Sample::Full { u32::MAX } else { 0 },
        name: sample.text(48, 0),
        members: if sample == Sample::Full { u16::MAX } else { 0 },
        symbol: if sample == Sample::Full { u16::MAX } else { 0 },
        officers: vec![
            AllianceOfficer {
                name: sample.text(32, 0),
                duty: if sample == Sample::Full { u8::MAX } else { 0 },
            };
            sample.count(8, 0)
        ],
    }
}

fn clan_donation(sample: Sample) -> ClanDonation {
    ClanDonation {
        name: sample.text(32, 0),
        donated: if sample == Sample::Full { u64::MAX } else { 0 },
    }
}

fn clan_member(sample: Sample) -> ClanMember {
    ClanMember {
        name: sample.text(32, 0),
        duty: if sample == Sample::Full { u8::MAX } else { 0 },
        level: if sample == Sample::Full { u16::MAX } else { 0 },
        class: if sample == Sample::Full { u16::MAX } else { 0 },
        online: sample == Sample::Full,
        last_online: (sample != Sample::Empty).then_some(if sample == Sample::Full { u64::MAX } else { 0 }),
        note: sample.text(128, 0),
    }
}

fn clan_record(sample: Sample) -> ClanRecord {
    ClanRecord {
        id: if sample == Sample::Full { u32::MAX } else { 0 },
        name: sample.text(48, 0),
        nation: if sample == Sample::Full { u8::MAX } else { 0 },
        tier: if sample == Sample::Full { u8::MAX } else { 0 },
        grade: if sample == Sample::Full { u8::MAX } else { 0 },
        ranking: if sample == Sample::Full { u16::MAX } else { 0 },
        points: if sample == Sample::Full { u64::MAX } else { 0 },
        members: if sample == Sample::Full { u16::MAX } else { 0 },
        member_max: if sample == Sample::Full { u16::MAX } else { 0 },
        alliance: if sample == Sample::Full { u32::MAX } else { 0 },
        alliance_leader: sample == Sample::Full,
        symbol: if sample == Sample::Full { u16::MAX } else { 0 },
        notice: sample.text(1024, 0),
        method: ClanMethod::Auto,
        cloak: if sample == Sample::Full { u16::MAX } else { 0 },
        cloak_colour: if sample == Sample::Full { 16702650 } else { 0 },
        wins: if sample == Sample::Full { u32::MAX } else { 0 },
        losses: if sample == Sample::Full { u32::MAX } else { 0 },
    }
}

fn clan_relation(sample: Sample) -> ClanRelation {
    ClanRelation {
        clan: if sample == Sample::Full { u32::MAX } else { 0 },
        kind: ClanRelationKind::Battle,
    }
}

fn friend_entry(sample: Sample) -> FriendEntry {
    FriendEntry {
        name: sample.text(32, 0),
        online: sample == Sample::Full,
        party: sample == Sample::Full,
    }
}

fn item_detail(sample: Sample) -> ItemDetail {
    ItemDetail {
        text: sample.text(128, 0),
        args: vec![sample.text(64, 0); sample.count(8, 0)],
    }
}

fn item_inst(sample: Sample) -> ItemInst {
    ItemInst {
        serial: if sample == Sample::Full { u64::MAX } else { 0 },
        item: if sample == Sample::Full { u32::MAX } else { 0 },
        count: if sample == Sample::Full { u32::MAX } else { 0 },
        durability: if sample == Sample::Full { u32::MAX } else { 0 },
        state: if sample == Sample::Full { u8::MAX } else { 0 },
        expires: (sample == Sample::Full).then_some(u64::MAX),
        props: vec![item_prop(sample); sample.count(8, 0)],
    }
}

fn item_prop(sample: Sample) -> ItemProp {
    ItemProp {
        id: if sample == Sample::Full { u16::MAX } else { 0 },
        value: if sample == Sample::Full {
            i32::MAX
        } else {
            i32::MIN
        },
    }
}

fn letter_head(sample: Sample) -> LetterHead {
    LetterHead {
        id: if sample == Sample::Full { u64::MAX } else { 0 },
        kind: LetterKind::Player,
        from: sample.text(32, 0),
        subject: sample.text(96, 0),
        sent: if sample == Sample::Full { u64::MAX } else { 0 },
        expires: if sample == Sample::Full { u64::MAX } else { 0 },
        read: sample == Sample::Full,
        money: if sample == Sample::Full { u64::MAX } else { 0 },
        item: (sample == Sample::Full).then(|| letter_item(sample)),
    }
}

fn letter_item(sample: Sample) -> LetterItem {
    LetterItem {
        item: if sample == Sample::Full { u32::MAX } else { 0 },
        count: if sample == Sample::Full { u32::MAX } else { 0 },
    }
}

fn mail_attachment(sample: Sample) -> MailAttachment {
    MailAttachment {
        pos: pos(sample),
        count: if sample == Sample::Full { 4294967295 } else { 1 },
    }
}

fn own_rank(sample: Sample) -> OwnRank {
    OwnRank {
        place: if sample == Sample::Full { u32::MAX } else { 0 },
        score: if sample == Sample::Full {
            i64::MAX
        } else {
            i64::MIN
        },
        change: if sample == Sample::Full {
            i32::MAX
        } else {
            i32::MIN
        },
    }
}

fn pos(sample: Sample) -> Pos {
    Pos {
        area: if sample == Sample::Full { u8::MAX } else { 0 },
        index: if sample == Sample::Full { u16::MAX } else { 0 },
    }
}

fn rank_clan(sample: Sample) -> RankClan {
    RankClan {
        id: if sample == Sample::Full { u32::MAX } else { 0 },
        name: sample.text(48, 0),
        symbol: if sample == Sample::Full { u16::MAX } else { 0 },
    }
}

fn rank_entry(sample: Sample) -> RankEntry {
    RankEntry {
        place: if sample == Sample::Full { 4294967295 } else { 1 },
        nation: if sample == Sample::Full { u8::MAX } else { 0 },
        name: sample.text(48, 0),
        clan: (sample == Sample::Full).then(|| rank_clan(sample)),
        score: if sample == Sample::Full {
            i64::MAX
        } else {
            i64::MIN
        },
        change: if sample == Sample::Full {
            i32::MAX
        } else {
            i32::MIN
        },
    }
}

fn social_clan(sample: Sample) -> SocialClan {
    SocialClan {
        id: if sample == Sample::Full { 4294967295 } else { 1 },
        name: sample.text(48, 0),
        duty: if sample == Sample::Full { u8::MAX } else { 0 },
        tier: if sample == Sample::Full { u8::MAX } else { 0 },
        grade: if sample == Sample::Full { u8::MAX } else { 0 },
        alliance: if sample == Sample::Full { u32::MAX } else { 0 },
        symbol: if sample == Sample::Full { u16::MAX } else { 0 },
        cloak: if sample == Sample::Full { u16::MAX } else { 0 },
        cloak_colour: if sample == Sample::Full { 16702650 } else { 0 },
        place: if sample == Sample::Full { u8::MAX } else { 0 },
    }
}

fn social_room(sample: Sample) -> SocialRoom {
    SocialRoom {
        room: if sample == Sample::Full { u32::MAX } else { 0 },
        title: sample.text(64, 0),
        locked: sample == Sample::Full,
    }
}

fn social_tag(sample: Sample) -> SocialTag {
    SocialTag {
        clan: (sample == Sample::Full).then(|| social_clan(sample)),
        mark: if sample == Sample::Full { u16::MAX } else { 0 },
        room: (sample == Sample::Full).then(|| social_room(sample)),
    }
}

fn client_messages(sample: Sample) -> Vec<ClientMessage> {
    vec![
        ClientMessage::ClanCreate(ClanCreate {
            name: sample.text(48, 0),
        }),
        ClientMessage::ClanInvite(ClanInvite {
            target: if sample == Sample::Full { u32::MAX } else { 0 },
        }),
        ClientMessage::ClanInviteAnswer(ClanInviteAnswer {
            invite: if sample == Sample::Full { u32::MAX } else { 0 },
            accept: sample == Sample::Full,
        }),
        ClientMessage::ClanLeave(ClanLeave {}),
        ClientMessage::ClanRemove(ClanRemove {
            name: sample.text(32, 0),
        }),
        ClientMessage::ClanSetDuty(ClanSetDuty {
            name: sample.text(32, 0),
            duty: if sample == Sample::Full { 254 } else { 1 },
        }),
        ClientMessage::ClanDisband(ClanDisband {}),
        ClientMessage::ClanNoticeSet(ClanNoticeSet {
            text: sample.text(1024, 0),
        }),
        ClientMessage::ClanMembersRequest(ClanMembersRequest {}),
        ClientMessage::ClanTransferCandidatesRequest(ClanTransferCandidatesRequest {}),
        ClientMessage::ClanTransfer(ClanTransfer {
            name: sample.text(32, 0),
        }),
        ClientMessage::ClanMemberNoteSet(ClanMemberNoteSet {
            text: sample.text(128, 0),
        }),
        ClientMessage::ClanPointsRequest(ClanPointsRequest {}),
        ClientMessage::ClanDonate(ClanDonate {
            amount: if sample == Sample::Full {
                18446744073709551615
            } else {
                1
            },
        }),
        ClientMessage::ClanMethodSet(ClanMethodSet {
            method: ClanMethod::Auto,
        }),
        ClientMessage::ClanDonationsRequest(ClanDonationsRequest {}),
        ClientMessage::AllianceInvite(AllianceInvite {
            target: if sample == Sample::Full { u32::MAX } else { 0 },
        }),
        ClientMessage::AllianceAnswer(AllianceAnswer {
            invite: if sample == Sample::Full { u32::MAX } else { 0 },
            accept: sample == Sample::Full,
        }),
        ClientMessage::AllianceRemove(AllianceRemove {
            clan: if sample == Sample::Full { 4294967295 } else { 1 },
        }),
        ClientMessage::AllianceLeave(AllianceLeave {}),
        ClientMessage::AllianceListRequest(AllianceListRequest {}),
        ClientMessage::AllianceNoticeSet(AllianceNoticeSet {
            text: sample.text(1024, 0),
        }),
        ClientMessage::SymbolCheck(SymbolCheck {}),
        ClientMessage::SymbolUpload(SymbolUpload {
            width: if sample == Sample::Full { 64 } else { 8 },
            height: if sample == Sample::Full { 64 } else { 8 },
            pixels: vec![0xab; if sample == Sample::Full { 16384 } else { 256 }],
        }),
        ClientMessage::SymbolRequest(SymbolRequest {
            clans: (1..=u32::try_from(sample.count(32, 0)).unwrap()).collect(),
        }),
        ClientMessage::ClanWarDeclare(ClanWarDeclare {
            kind: ClanWarKind::Battle,
            target: (sample != Sample::Full).then_some(u32::MAX),
            name: (sample == Sample::Full).then(|| sample.text(32, 0)),
        }),
        ClientMessage::ClanWarAnswer(ClanWarAnswer {
            challenge: if sample == Sample::Full { u32::MAX } else { 0 },
            accept: sample == Sample::Full,
        }),
        ClientMessage::ClanWarWithdraw(ClanWarWithdraw {}),
        ClientMessage::ClanWarSurrender(ClanWarSurrender {}),
        ClientMessage::FriendListRequest(FriendListRequest {}),
        ClientMessage::FriendAdd(FriendAdd {
            name: sample.text(32, 1),
        }),
        ClientMessage::FriendRemove(FriendRemove {
            name: sample.text(32, 1),
        }),
        ClientMessage::BlockAdd(BlockAdd {
            name: sample.text(32, 1),
        }),
        ClientMessage::BlockRemove(BlockRemove {
            name: sample.text(32, 1),
        }),
        ClientMessage::MailListRequest(MailListRequest {}),
        ClientMessage::MailRead(MailRead {
            id: if sample == Sample::Full { u64::MAX } else { 0 },
        }),
        ClientMessage::MailTake(MailTake {
            id: if sample == Sample::Full { u64::MAX } else { 0 },
        }),
        ClientMessage::MailDelete(MailDelete {
            ids: (1..=u64::try_from(sample.count(100, 1)).unwrap()).collect(),
        }),
        ClientMessage::MailSend(MailSend {
            to: sample.text(32, 1),
            subject: sample.text(96, 1),
            text: sample.text(1024, 0),
            money: if sample == Sample::Full { u64::MAX } else { 0 },
            item: (sample == Sample::Full).then(|| mail_attachment(sample)),
            postage: if sample == Sample::Full { u64::MAX } else { 0 },
        }),
        ClientMessage::RoomCreate(RoomCreate {
            name: sample.text(64, 1),
            limit: if sample == Sample::Full { 32 } else { 2 },
            password: sample.text(16, 0),
        }),
        ClientMessage::RoomEnter(RoomEnter {
            owner: if sample == Sample::Full { u32::MAX } else { 0 },
            password: sample.text(16, 0),
        }),
        ClientMessage::RoomLeave(RoomLeave {}),
        ClientMessage::RoomSay(RoomSay {
            text: sample.text(512, 1),
        }),
        ClientMessage::RoomSetPassword(RoomSetPassword {
            password: sample.text(16, 0),
        }),
        ClientMessage::RoomKick(RoomKick {
            name: sample.text(32, 0),
        }),
        ClientMessage::NameChange(NameChange {
            ticket: if sample == Sample::Full { u32::MAX } else { 0 },
            name: sample.text(48, 1),
        }),
        ClientMessage::RankingRequest(RankingRequest {
            ranking: if sample == Sample::Full { u8::MAX } else { 0 },
            nation: if sample == Sample::Full { u8::MAX } else { 0 },
            page: if sample == Sample::Full { u16::MAX } else { 0 },
        }),
    ]
}

fn server_messages(sample: Sample) -> Vec<ServerMessage> {
    vec![
        ServerMessage::ClanCreateOpen(ClanCreateOpen {}),
        ServerMessage::ClanInvited(ClanInvited {
            invite: if sample == Sample::Full { u32::MAX } else { 0 },
            clan: sample.text(48, 0),
            inviter: sample.text(32, 0),
        }),
        ServerMessage::ClanMembers(ClanMembers {
            max: if sample == Sample::Full { u16::MAX } else { 0 },
            members: vec![clan_member(sample); sample.count(256, 0)],
        }),
        ServerMessage::ClanInfo(ClanInfo {
            duty: if sample == Sample::Full { u8::MAX } else { 0 },
            clan: (sample == Sample::Full).then(|| clan_record(sample)),
        }),
        ServerMessage::ClanEvent(ClanEvent {
            kind: ClanEventKind::Symbol,
            name: (sample == Sample::Full).then(|| sample.text(32, 0)),
            other: (sample == Sample::Full).then(|| sample.text(48, 0)),
            value: (sample == Sample::Full).then_some(i64::MAX),
        }),
        ServerMessage::ClanRelations(ClanRelations {
            relations: vec![clan_relation(sample); sample.count(64, 0)],
        }),
        ServerMessage::ClanTransferCandidates(ClanTransferCandidates {
            names: vec![sample.text(32, 0); sample.count(8, 0)],
        }),
        ServerMessage::ClanPoints(ClanPoints {
            ok: sample == Sample::Full,
            counter: if sample == Sample::Full { u64::MAX } else { 0 },
            points: if sample == Sample::Full { u64::MAX } else { 0 },
            method: ClanMethod::Auto,
        }),
        ServerMessage::ClanDonations(ClanDonations {
            entries: vec![clan_donation(sample); sample.count(256, 0)],
        }),
        ServerMessage::AllianceInvited(AllianceInvited {
            invite: if sample == Sample::Full { u32::MAX } else { 0 },
            clan: sample.text(48, 0),
            chief: sample.text(32, 0),
        }),
        ServerMessage::AllianceList(AllianceList {
            leader: if sample == Sample::Full { u32::MAX } else { 0 },
            clans: vec![alliance_clan(sample); sample.count(16, 0)],
            notice: sample.text(1024, 0),
        }),
        ServerMessage::SymbolAllowed(SymbolAllowed {
            code: SocialCode::Other,
            version: if sample == Sample::Full { u16::MAX } else { 0 },
            cost: if sample == Sample::Full { u64::MAX } else { 0 },
        }),
        ServerMessage::ClanSymbol(ClanSymbol {
            clan: if sample == Sample::Full { u32::MAX } else { 0 },
            version: if sample == Sample::Full { u16::MAX } else { 0 },
            width: if sample == Sample::Full { 64 } else { 0 },
            height: if sample == Sample::Full { 64 } else { 0 },
            pixels: vec![0x7f; if sample == Sample::Full { 16384 } else { 0 }],
        }),
        ServerMessage::ClanWarChallenged(ClanWarChallenged {
            challenge: if sample == Sample::Full { u32::MAX } else { 0 },
            kind: ClanWarKind::Battle,
            clan: sample.text(48, 0),
            chief: sample.text(32, 0),
        }),
        ServerMessage::ClanWarState(ClanWarState {
            kind: ClanWarKind::Battle,
            state: ClanWarPhase::Record,
            opponent: if sample == Sample::Full { u32::MAX } else { 0 },
            opponent_name: sample.text(48, 0),
            result: (sample == Sample::Full).then_some(ClanWarResult::Draw),
            by_surrender: sample == Sample::Full,
            wins: if sample == Sample::Full { u32::MAX } else { 0 },
            losses: if sample == Sample::Full { u32::MAX } else { 0 },
        }),
        ServerMessage::EntitySocial(EntitySocial {
            id: if sample == Sample::Full { u32::MAX } else { 0 },
            social: social_tag(sample),
        }),
        ServerMessage::SocialResult(SocialResult {
            action: SocialAction::MailDelete,
            code: SocialCode::Other,
            name: (sample == Sample::Full).then(|| sample.text(48, 0)),
            amount: (sample == Sample::Full).then_some(u64::MAX),
            ids: (1..=u64::try_from(sample.count(100, 0)).unwrap()).collect(),
            detail: (sample == Sample::Full).then(|| item_detail(sample)),
        }),
        ServerMessage::EntityName(EntityName {
            id: if sample == Sample::Full { u32::MAX } else { 0 },
            name: sample.text(32, 0),
        }),
        ServerMessage::FriendList(FriendList {
            friends: vec![friend_entry(sample); sample.count(200, 0)],
        }),
        ServerMessage::FriendStatus(FriendStatus {
            name: sample.text(32, 0),
            old_name: (sample == Sample::Full).then(|| sample.text(32, 0)),
            online: sample == Sample::Full,
            party: sample == Sample::Full,
            removed: sample == Sample::Full,
        }),
        ServerMessage::BlockList(BlockList {
            names: vec![sample.text(32, 0); sample.count(200, 0)],
        }),
        ServerMessage::MailNotify(MailNotify {
            unread: if sample == Sample::Full { u16::MAX } else { 0 },
            letters: if sample == Sample::Full { u16::MAX } else { 0 },
            capacity: if sample == Sample::Full { u16::MAX } else { 0 },
            arrived: sample == Sample::Full,
        }),
        ServerMessage::MailList(MailList {
            capacity: if sample == Sample::Full { u16::MAX } else { 0 },
            letters: vec![letter_head(sample); sample.count(200, 0)],
        }),
        ServerMessage::MailBody(MailBody {
            id: if sample == Sample::Full { u64::MAX } else { 0 },
            text: sample.text(1024, 0),
            item: (sample != Sample::Empty).then(|| item_inst(sample)),
        }),
        ServerMessage::RoomState(RoomState {
            room: if sample == Sample::Full { u32::MAX } else { 0 },
            name: sample.text(64, 0),
            owner: sample.text(32, 0),
            owner_id: if sample == Sample::Full { u32::MAX } else { 0 },
            limit: if sample == Sample::Full { u8::MAX } else { 0 },
            locked: sample == Sample::Full,
            members: vec![sample.text(32, 0); sample.count(32, 0)],
        }),
        ServerMessage::RoomEvent(RoomEvent {
            kind: RoomEventKind::PasswordCleared,
            name: (sample == Sample::Full).then(|| sample.text(32, 0)),
        }),
        ServerMessage::RoomLine(RoomLine {
            from: sample.text(32, 0),
            text: sample.text(512, 0),
        }),
        ServerMessage::NameChangeOpen(NameChangeOpen {
            ticket: if sample == Sample::Full { u32::MAX } else { 0 },
            kind: NameChangeKind::Clan,
            reason: NameChangeReason::Invalid,
        }),
        ServerMessage::RankingPage(RankingPage {
            ranking: if sample == Sample::Full { u8::MAX } else { 0 },
            page: if sample == Sample::Full { u16::MAX } else { 0 },
            pages: if sample == Sample::Full { u16::MAX } else { 0 },
            computed: if sample == Sample::Full { u64::MAX } else { 0 },
            entries: vec![rank_entry(sample); sample.count(400, 0)],
            own: (sample == Sample::Full).then(|| own_rank(sample)),
        }),
    ]
}

fn is_m11(id: u16) -> bool {
    (0x0b00..0x0d00).contains(&id)
}

#[test]
fn t_msg_01_40_m11_round_trips_at_wire_bounds() {
    for sample in [Sample::Empty, Sample::Mixed, Sample::Full] {
        for request in client_messages(sample) {
            let id = request.id();
            let body = request.encode(0).unwrap();
            assert_eq!(ClientMessage::decode(id, &body, 0).unwrap(), request);
            assert!(body.len() <= request.max_body_len());
            if let Some(prefix_len) = body.len().checked_sub(1) {
                assert!(
                    ClientMessage::decode(id, &body[..prefix_len], 0).is_err(),
                    "{id:#06x}"
                );
            }
        }
        for reply in server_messages(sample) {
            let id = reply.id();
            let body = reply.encode(0).unwrap();
            assert_eq!(ServerMessage::decode(id, &body, 0).unwrap(), reply);
            assert!(body.len() <= reply.max_body_len());
            if let Some(prefix_len) = body.len().checked_sub(1) {
                assert!(
                    ServerMessage::decode(id, &body[..prefix_len], 0).is_err(),
                    "{id:#06x}"
                );
            }
        }
    }

    // Mail take can identify a single deleted letter. An unrelated result has no IDs.
    for (action, ids) in [
        (SocialAction::MailTake, vec![42]),
        (SocialAction::MailTake, Vec::new()),
        (SocialAction::ClanCreate, Vec::new()),
    ] {
        let reply = ServerMessage::SocialResult(SocialResult {
            action,
            code: SocialCode::Ok,
            amount: Some(0),
            name: None,
            ids,
            detail: None,
        });
        assert_eq!(
            ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
            reply
        );
    }
}

#[test]
fn t_msg_02_40_m11_ids_direction_states_classes_and_reliability() {
    use SessionState::*;
    let states = [
        Hello,
        Login,
        ServerSelect,
        Ticket,
        CharacterSelect,
        Entering,
        InWorld,
        ZoneLoading,
    ];
    let clients: Vec<_> = client_messages(Sample::Empty)
        .iter()
        .map(ClientMessage::id)
        .collect();
    let servers: Vec<_> = server_messages(Sample::Empty)
        .iter()
        .map(ServerMessage::id)
        .collect();
    for id in 0x0b00..0x0d00 {
        assert_eq!(
            client_message_info(id).is_some(),
            clients.contains(&id),
            "{id:#06x}"
        );
        assert_eq!(
            server_message_info(id).is_some(),
            servers.contains(&id),
            "{id:#06x}"
        );
        if let Some(info) = client_message_info(id) {
            assert!(info.reliable);
            assert_eq!(
                info.class,
                if id == 0x0c33 {
                    MessageClass::Chat
                } else {
                    MessageClass::Social
                }
            );
            for state in states {
                assert_eq!(
                    check_client_state(id, state, false),
                    match state {
                        InWorld => StateCheck::Accept,
                        Entering | ZoneLoading => StateCheck::DropAndCount,
                        _ => StateCheck::ProtocolError,
                    },
                    "{id:#06x}, {state:?}"
                );
            }
            assert_eq!(
                check_client_state(id, CharacterSelect, true),
                StateCheck::DropAndCount
            );
            assert_eq!(
                ServerMessage::decode(id, &[], 0).unwrap_err().reason,
                WireError::UnknownMessage
            );
        } else {
            assert_eq!(
                ClientMessage::decode(id, &[], 0).unwrap_err().reason,
                WireError::UnknownMessage
            );
        }
        if let Some(info) = server_message_info(id) {
            assert_eq!(info.class, MessageClass::Other);
            // Every message of the range is reliable, `RoomLine` included (Q-1244).
            assert!(info.reliable);
            for state in states {
                assert_eq!(
                    info.states.contains(&state),
                    matches!(state, Entering | InWorld | ZoneLoading)
                );
            }
        } else {
            assert_eq!(
                ServerMessage::decode(id, &[], 0).unwrap_err().reason,
                WireError::UnknownMessage
            );
        }
    }
}

#[test]
fn t_msg_41_m11_rejects_wire_errors_before_allocating() {
    fn ids32(ids: &[u32]) -> Vec<u8> {
        let mut bytes = (ids.len() as u16).to_le_bytes().to_vec();
        bytes.extend(ids.iter().flat_map(|id| id.to_le_bytes()));
        bytes
    }
    fn ids64(ids: &[u64]) -> Vec<u8> {
        let mut bytes = (ids.len() as u16).to_le_bytes().to_vec();
        bytes.extend(ids.iter().flat_map(|id| id.to_le_bytes()));
        bytes
    }
    fn pixels(width: u8, height: u8, len: u16) -> Vec<u8> {
        let mut body = vec![width, height];
        body.extend(len.to_le_bytes());
        body.resize(4 + usize::from(len), 0xaa);
        body
    }
    let mut cases = vec![
        (0x0b08, vec![0, 0, 0]),
        (0x0b08, vec![0, 0, 255]),
        (0x0b22, 0u64.to_le_bytes().to_vec()),
        (0x0b33, 0u32.to_le_bytes().to_vec()),
        (0x0b42, pixels(8, 8, 255)),
        (0x0b42, pixels(7, 8, 224)),
        (0x0b42, pixels(8, 65, 2080)),
        (0x0b42, pixels(64, 64, 16385)),
        (0x0b43, ids32(&[1, 0])),
        (0x0b43, ids32(&[1, 3, 1])),
        (0x0b43, 33u16.to_le_bytes().to_vec()),
        (0x0b50, vec![0, 0, 0]),
        (0x0b50, vec![0, 1, 1, 0, 0, 0, 1, 1, 0, b'x']),
        (0x0b50, vec![2, 0, 1, 1, 0, b'x']),
        (0x0c26, ids64(&[])),
        (0x0c26, ids64(&[u64::MAX, 7, u64::MAX])),
        (0x0c26, 101u16.to_le_bytes().to_vec()),
        (0x0c27, vec![1, 0, b'x', 0, 0]),
        (0x0c30, vec![1, 0, b'x', 1, 0, 0]),
        (0x0c30, vec![1, 0, b'x', 33, 0, 0]),
        (0x0b01, 49u16.to_le_bytes().to_vec()),
        (0x0b0a, 1025u16.to_le_bytes().to_vec()),
        (0x0b37, 1025u16.to_le_bytes().to_vec()),
        (0x0b13, 129u16.to_le_bytes().to_vec()),
        (0x0c33, 513u16.to_le_bytes().to_vec()),
    ];
    let mail = |count| {
        ClientMessage::MailSend(MailSend {
            to: "recipient".into(),
            subject: "attachment".into(),
            text: String::new(),
            money: 0,
            item: Some(MailAttachment {
                pos: Pos { area: 1, index: 1 },
                count,
            }),
            postage: 2,
        })
    };
    let mut bad_attachment = mail(1).encode(0).unwrap();
    let end = bad_attachment.len() - 8;
    bad_attachment[end - 4..end].fill(0);
    cases.push((0x0c27, bad_attachment));
    for id in [0x0c12, 0x0c13, 0x0c15, 0x0c16, 0x0c27, 0x0c30, 0x0c33] {
        cases.push((id, vec![0, 0]));
    }
    cases.push((0x0c41, vec![1, 0, 0, 0, 0, 0]));

    for (id, body) in cases {
        let validation = allocation_counter::measure(|| {
            assert!(
                ClientMessage::decode(id, &body, 0).is_err(),
                "{id:#06x}, {body:?}"
            );
        });
        assert_eq!(validation.count_total, 0, "{id:#06x}");
    }

    for request in [
        ClientMessage::ClanCreate(ClanCreate {
            name: "é".repeat(25)
        }),
        ClientMessage::ClanSetDuty(ClanSetDuty {
            name: "name".into(),
            duty: 255,
        }),
        ClientMessage::SymbolRequest(SymbolRequest { clans: vec![3, 3] }),
        ClientMessage::SymbolUpload(SymbolUpload {
            width: 9,
            height: 8,
            pixels: vec![0; 256],
        }),
        ClientMessage::MailDelete(MailDelete { ids: vec![] }),
        ClientMessage::RoomSay(RoomSay { text: String::new() }),
        mail(0),
    ] {
        assert!(request.encode(0).is_err(), "{request:?}");
    }
    for reply in [
        ServerMessage::ClanSymbol(ClanSymbol {
            clan: 1,
            version: 0,
            width: 8,
            height: 8,
            pixels: vec![0; 256],
        }),
        ServerMessage::SocialResult(SocialResult {
            action: SocialAction::MailTake,
            code: SocialCode::Ok,
            name: None,
            amount: None,
            ids: vec![1, 2],
            detail: None,
        }),
        ServerMessage::RankingPage(RankingPage {
            ranking: 1,
            page: 0,
            pages: 1,
            computed: 1,
            entries: vec![rank_entry(Sample::Full); 401],
            own: None,
        }),
    ] {
        assert!(reply.encode(0).is_err(), "{reply:?}");
    }
}

#[test]
fn t_msg_04_css_144_dead_social_requests_follow_their_feature_rules() {
    for request in client_messages(Sample::Mixed) {
        for mail_dead_can_send in [false, true] {
            let action = match request {
                ClientMessage::RoomCreate(_) => Some(SocialAction::RoomCreate),
                ClientMessage::RoomEnter(_) => Some(SocialAction::RoomEnter),
                ClientMessage::MailSend(_) if !mail_dead_can_send => Some(SocialAction::MailSend),
                _ => None,
            };
            let refusal = dead_social_refusal(&request, mail_dead_can_send);
            assert_eq!(refusal.as_ref().map(|result| result.action), action);
            if let Some(result) = refusal {
                assert_eq!(result.code, SocialCode::Dead);
                let reply = ServerMessage::SocialResult(result);
                assert_eq!(
                    ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
                    reply
                );
            }
        }
    }
}

#[test]
fn t_msg_44_social_tags_chat_and_national_point_stats() {
    let state = CharState {
        id: 1,
        name: "Player".into(),
        nation: 1,
        race: 1,
        class: 1,
        level: 1,
        zone: 1,
        appearance: vec![],
        equipment: vec![],
        hp: 1,
        hp_max: 1,
        mp: 0,
        mp_max: 0,
        stats: vec![
            StatValue {
                id: 21,
                value: i32::MAX,
            },
            StatValue {
                id: 22,
                value: i32::MIN,
            },
        ],
        experience: 0,
        experience_next: 1,
        flags: 0,
        social: None,
    };
    for social in [
        None,
        Some(social_tag(Sample::Empty)),
        Some(social_tag(Sample::Full)),
    ] {
        let reply = ServerMessage::EnterWorld(EnterWorld {
            zone: 1,
            position: [1.0, 2.0, 3.0],
            heading: 0.5,
            self_state: CharState {
                social,
                ..state.clone()
            },
            tick: 772,
            tick_rate: 30,
            time_of_day: 10.0,
            entity: 14,
        });
        assert_eq!(
            ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
            reply
        );
    }
    let spawn = EntitySpawn {
        id: 14,
        kind: EntityKind::Player,
        template: 0,
        name: "Player".into(),
        position: [0.0; 3],
        heading: 0.0,
        nation: 1,
        level: 1,
        hp_pct: 100,
        state: 0,
        appearance: vec![],
        equipment: vec![],
        zone_object: None,
        form: None,
        player: Some(PlayerLooks { race: 1, class: 1 }),
        wear: None,
        social: Some(social_tag(Sample::Full)),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    };
    let tag = spawn.clone().social.unwrap();
    for (kind, player, social) in [
        (EntityKind::Player, spawn.player.clone(), Some(tag.clone())),
        (EntityKind::Player, spawn.player.clone(), None),
        (EntityKind::Npc, None, Some(tag)),
        (EntityKind::Npc, None, None),
    ] {
        let mismatched = (kind == EntityKind::Player) != social.is_some();
        let reply = ServerMessage::EntitySpawn(EntitySpawn {
            kind,
            player,
            social,
            ..spawn.clone()
        });
        if mismatched {
            assert!(reply.encode(0).is_err());
        } else {
            assert_eq!(
                ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
                reply
            );
        }
    }
    for channel in [ChatChannel::Clan, ChatChannel::Alliance] {
        let request = ClientMessage::ChatSend(ChatSend {
            channel,
            to: None,
            text: "hello".into(),
        });
        assert_eq!(
            ClientMessage::decode(request.id(), &request.encode(0).unwrap(), 0).unwrap(),
            request
        );
        let reply = ServerMessage::ChatReceive(ChatReceive {
            channel,
            from_id: Some(14),
            from: "Player".into(),
            text: "hello".into(),
            sender: Some(ChatSender { nation: 1, gm: false }),
            to: None,
        });
        assert_eq!(
            ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
            reply
        );
    }
    for reply in [
        ServerMessage::ChatFail(ChatFail {
            reason: ChatFailReason::NoChannel,
        }),
        ServerMessage::SelfStats(SelfStats {
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: state.stats,
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
        }),
    ] {
        assert_eq!(
            ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
            reply
        );
    }
    let request = ClientMessage::GmCommand(GmCommand {
        line: "points Player -2147483648".into(),
    });
    assert_eq!(
        ClientMessage::decode(request.id(), &request.encode(0).unwrap(), 0).unwrap(),
        request
    );
}

#[test]
fn q_1163_place_follows_cloak_colour_inside_the_social_tag() {
    let message = ServerMessage::EntitySocial(EntitySocial {
        id: 2,
        social: SocialTag {
            clan: Some(SocialClan {
                place: 5,
                cloak_colour: 0x0012_3456,
                ..social_clan(Sample::Empty)
            }),
            mark: 0x1234,
            room: None,
        },
    });
    let body = message.encode(0).unwrap();
    assert!(body.ends_with(&[0x56, 0x34, 0x12, 0, 5, 0x34, 0x12, 0]));
    assert_eq!(ServerMessage::decode(message.id(), &body, 0).unwrap(), message);
    let mut missing_place = body;
    missing_place.remove(missing_place.len() - 4);
    assert!(ServerMessage::decode(message.id(), &missing_place, 0).is_err());
}

#[test]
fn q_1163_enter_world_and_entity_spawn_seeds_carry_clan_place() {
    for seed in [
        include_bytes!("../fuzz/corpus/message_decode/audit_0208_enter_world_clan_place").as_slice(),
        include_bytes!("../fuzz/corpus/message_decode/audit_0303_entity_spawn_clan_place").as_slice(),
    ] {
        let [id_lo, id_hi, 0, 0, body @ ..] = seed else {
            unreachable!()
        };
        let message = ServerMessage::decode(u16::from_le_bytes([*id_lo, *id_hi]), body, 0).unwrap();
        assert_eq!(message.encode(0).unwrap(), body);
        let tag = match message {
            ServerMessage::EnterWorld(row) => row.self_state.social,
            ServerMessage::EntitySpawn(row) => row.social,
            _ => unreachable!(),
        };
        assert_eq!(tag.unwrap().clan.unwrap().place, 5);
    }
}

#[test]
fn m11_named_fuzz_seeds_decode_and_cover_every_id() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/message_decode");
    let mut seen = std::collections::BTreeSet::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        if !file.file_name().to_string_lossy().starts_with("m11_") {
            continue;
        }
        let bytes = std::fs::read(file.path()).unwrap();
        let [id_lo, id_hi, 0, 0, body @ ..] = bytes.as_slice() else {
            panic!("invalid seed header: {:?}", file.file_name());
        };
        let id = u16::from_le_bytes([*id_lo, *id_hi]);
        assert!(seen.insert(id), "duplicate seed ID {id:#06x}");
        let encoded = if client_message_info(id).is_some() {
            ClientMessage::decode(id, body, 0).unwrap().encode(0).unwrap()
        } else {
            ServerMessage::decode(id, body, 0).unwrap().encode(0).unwrap()
        };
        assert_eq!(encoded, body, "{id:#06x}");
    }
    assert_eq!(
        seen,
        ClientMessage::IDS
            .iter()
            .chain(ServerMessage::IDS)
            .copied()
            .filter(|&id| is_m11(id))
            .collect(),
    );
}

/// MSG-001, CSS-037, CSS-050A (Q-2425): each `ClanMembers` row ends with `last_online
/// option<UtcTime>` (a u8 tag, then u64 LE seconds) and `note string<128>` (u16 LE length, then the
/// bytes); `ClanMemberNoteSet` is 0x0B13, client to server, reliable, class `social`, accepted in
/// `in_world` only, its body the note as a `string<128>`. The named seeds decode to these and
/// re-encode byte for byte; a 129-byte note fails both ways.
#[test]
fn q_2425_clan_member_last_online_note_and_note_set_wire_shape() {
    use SessionState::*;
    let list = ServerMessage::ClanMembers(ClanMembers {
        max: 1,
        members: vec![ClanMember {
            name: "name".into(),
            duty: 3,
            level: 4,
            class: 5,
            online: false,
            last_online: Some(1_800_000_000),
            note: "note".into(),
        }],
    });
    let body = list.encode(0).unwrap();
    let mut expected = vec![1, 0, 1, 0, 4, 0];
    expected.extend(b"name");
    expected.extend([3, 4, 0, 5, 0, 0, 1]);
    expected.extend(1_800_000_000u64.to_le_bytes());
    expected.extend([4, 0]);
    expected.extend(b"note");
    assert_eq!(body, expected);
    let seed = include_bytes!("../fuzz/corpus/message_decode/m11_0b0c_clan_members");
    assert_eq!(seed[..4], [0x0c, 0x0b, 0, 0]);
    assert_eq!(&seed[4..], body.as_slice());
    assert_eq!(ServerMessage::decode(0x0b0c, &seed[4..], 0).unwrap(), list);

    // An online member has no time; its row ends with the tag 0 and the empty note.
    let online = ServerMessage::ClanMembers(ClanMembers {
        max: 1,
        members: vec![ClanMember {
            name: "name".into(),
            duty: 3,
            level: 4,
            class: 5,
            online: true,
            last_online: None,
            note: String::new(),
        }],
    });
    let online_body = online.encode(0).unwrap();
    assert_eq!(online_body[online_body.len() - 4..], [1, 0, 0, 0]);
    assert_eq!(ServerMessage::decode(0x0b0c, &online_body, 0).unwrap(), online);

    let set = ClientMessage::ClanMemberNoteSet(ClanMemberNoteSet { text: "note".into() });
    assert_eq!(set.id(), 0x0b13);
    let set_body = set.encode(0).unwrap();
    assert_eq!(set_body, [&[4, 0][..], b"note"].concat());
    assert_eq!(set.max_body_len(), 2 + 128);
    let info = client_message_info(0x0b13).unwrap();
    assert_eq!(info.name, "ClanMemberNoteSet");
    assert!(info.reliable);
    assert_eq!(info.class, MessageClass::Social);
    assert_eq!(info.states, &[InWorld]);
    assert!(server_message_info(0x0b13).is_none());
    let seed = include_bytes!("../fuzz/corpus/message_decode/m11_0b13_clan_member_note_set");
    assert_eq!(seed[..4], [0x13, 0x0b, 0, 0]);
    assert_eq!(&seed[4..], set_body.as_slice());
    assert_eq!(ClientMessage::decode(0x0b13, &seed[4..], 0).unwrap(), set);

    let longest = ClientMessage::ClanMemberNoteSet(ClanMemberNoteSet {
        text: "n".repeat(128),
    });
    assert_eq!(
        ClientMessage::decode(0x0b13, &longest.encode(0).unwrap(), 0).unwrap(),
        longest
    );
    assert!(
        ClientMessage::ClanMemberNoteSet(ClanMemberNoteSet {
            text: "n".repeat(129)
        })
        .encode(0)
        .is_err()
    );
    let mut wire = 129u16.to_le_bytes().to_vec();
    wire.extend(b"n".repeat(129));
    assert!(ClientMessage::decode(0x0b13, &wire, 0).is_err());
    let mut long_note = ClanMember {
        name: "name".into(),
        duty: 3,
        level: 4,
        class: 5,
        online: false,
        last_online: None,
        note: "n".repeat(129),
    };
    assert!(
        ServerMessage::ClanMembers(ClanMembers {
            max: 1,
            members: vec![long_note.clone()],
        })
        .encode(0)
        .is_err()
    );
    long_note.note.truncate(128);
    assert!(
        ServerMessage::ClanMembers(ClanMembers {
            max: 1,
            members: vec![long_note],
        })
        .encode(0)
        .is_ok()
    );
}

/// MSG-001, CSS-093 (Q-2432): `RankingPage.own` is `option<{place u32, score i64, change i32}>`:
/// after the tag, the place, the score and the change, each little-endian. The named seed ends
/// with an own place 6, score 7 and change 1, and re-encodes byte for byte; a cut change fails.
#[test]
fn q_2432_ranking_page_own_place_carries_its_change() {
    let page = ServerMessage::RankingPage(RankingPage {
        ranking: 1,
        page: 0,
        pages: 1,
        computed: 0,
        entries: Vec::new(),
        own: Some(OwnRank {
            place: 6,
            score: 7,
            change: -2,
        }),
    });
    let body = page.encode(0).unwrap();
    let mut own = vec![1];
    own.extend(6u32.to_le_bytes());
    own.extend(7i64.to_le_bytes());
    own.extend((-2i32).to_le_bytes());
    assert!(body.ends_with(&own), "{body:?}");
    assert_eq!(ServerMessage::decode(0x0c51, &body, 0).unwrap(), page);
    assert!(ServerMessage::decode(0x0c51, &body[..body.len() - 4], 0).is_err());

    let seed = include_bytes!("../fuzz/corpus/message_decode/m11_0c51_ranking_page");
    assert_eq!(seed[..4], [0x51, 0x0c, 0, 0]);
    let ServerMessage::RankingPage(decoded) = ServerMessage::decode(0x0c51, &seed[4..], 0).unwrap() else {
        panic!("not a ranking page");
    };
    assert_eq!(
        decoded.own,
        Some(OwnRank {
            place: 6,
            score: 7,
            change: 1
        })
    );
    assert_eq!(ServerMessage::RankingPage(decoded).encode(0).unwrap(), &seed[4..]);
}

/// MSG-001, CSS-072, CSS-072A (Q-2447): each `AllianceList` clan ends with `officers
/// list<{name Name, duty u8}, 8>` (u16 LE count, then each name as u16 LE length and bytes and its
/// duty), and the list ends with `notice Text1k` (u16 LE length, then the bytes);
/// `AllianceNoticeSet` is 0x0B37, client to server, reliable, class `social`, accepted in
/// `in_world` only, its body the notice as a `Text1k`. The named seeds decode to these and
/// re-encode byte for byte; a ninth officer and a 1,025-byte notice fail.
#[test]
fn q_2447_alliance_list_officers_notice_and_notice_set_wire_shape() {
    use SessionState::*;
    let officer = AllianceOfficer {
        name: "officer".into(),
        duty: 3,
    };
    let list = ServerMessage::AllianceList(AllianceList {
        leader: 1,
        clans: vec![AllianceClan {
            clan: 2,
            name: "name".into(),
            members: 4,
            symbol: 5,
            officers: vec![officer.clone()],
        }],
        notice: "notice".into(),
    });
    let body = list.encode(0).unwrap();
    let mut expected = vec![1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 4, 0];
    expected.extend(b"name");
    expected.extend([4, 0, 5, 0, 1, 0, 7, 0]);
    expected.extend(b"officer");
    expected.extend([3, 6, 0]);
    expected.extend(b"notice");
    assert_eq!(body, expected);
    let seed = include_bytes!("../fuzz/corpus/message_decode/m11_0b36_alliance_list");
    assert_eq!(seed[..4], [0x36, 0x0b, 0, 0]);
    assert_eq!(&seed[4..], body.as_slice());
    assert_eq!(ServerMessage::decode(0x0b36, &seed[4..], 0).unwrap(), list);
    // The old shape, without officers and notice, no longer decodes.
    assert!(ServerMessage::decode(0x0b36, &body[..body.len() - 8 - 2 - 7 - 1 - 2], 0).is_err());

    // Outside an alliance: leader 0, no clans and the empty notice.
    let none = ServerMessage::AllianceList(AllianceList {
        leader: 0,
        clans: Vec::new(),
        notice: String::new(),
    });
    assert_eq!(none.encode(0).unwrap(), [0, 0, 0, 0, 0, 0, 0, 0]);

    let set = ClientMessage::AllianceNoticeSet(AllianceNoticeSet {
        text: "notice".into(),
    });
    assert_eq!(set.id(), 0x0b37);
    let set_body = set.encode(0).unwrap();
    assert_eq!(set_body, [&[6, 0][..], b"notice"].concat());
    assert_eq!(set.max_body_len(), 2 + 1024);
    let info = client_message_info(0x0b37).unwrap();
    assert_eq!(info.name, "AllianceNoticeSet");
    assert!(info.reliable);
    assert_eq!(info.class, MessageClass::Social);
    assert_eq!(info.states, &[InWorld]);
    assert!(server_message_info(0x0b37).is_none());
    let seed = include_bytes!("../fuzz/corpus/message_decode/m11_0b37_alliance_notice_set");
    assert_eq!(seed[..4], [0x37, 0x0b, 0, 0]);
    assert_eq!(&seed[4..], set_body.as_slice());
    assert_eq!(ClientMessage::decode(0x0b37, &seed[4..], 0).unwrap(), set);

    let longest = ClientMessage::AllianceNoticeSet(AllianceNoticeSet {
        text: "n".repeat(1024),
    });
    assert_eq!(
        ClientMessage::decode(0x0b37, &longest.encode(0).unwrap(), 0).unwrap(),
        longest
    );
    assert!(
        ClientMessage::AllianceNoticeSet(AllianceNoticeSet {
            text: "n".repeat(1025)
        })
        .encode(0)
        .is_err()
    );
    let mut wire = 1025u16.to_le_bytes().to_vec();
    wire.extend(b"n".repeat(1025));
    assert!(ClientMessage::decode(0x0b37, &wire, 0).is_err());

    let list_with = |officers: usize, notice: usize| {
        ServerMessage::AllianceList(AllianceList {
            leader: 1,
            clans: vec![AllianceClan {
                clan: 2,
                name: "name".into(),
                members: 4,
                symbol: 5,
                officers: vec![officer.clone(); officers],
            }],
            notice: "n".repeat(notice),
        })
    };
    let full = list_with(8, 1024);
    assert_eq!(
        ServerMessage::decode(0x0b36, &full.encode(0).unwrap(), 0).unwrap(),
        full
    );
    assert!(list_with(9, 0).encode(0).is_err());
    assert!(list_with(0, 1025).encode(0).is_err());
}
