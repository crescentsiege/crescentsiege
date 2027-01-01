use cs_proto::*;

fn client_messages(full: bool) -> [ClientMessage; 22] {
    [
        ClientMessage::NpcAnswer(NpcAnswer {
            token: if full { u32::MAX } else { 0 },
            choice: if full { 11 } else { 0 },
            pick: full.then_some(u8::MAX),
        }),
        ClientMessage::NpcPromptAnswer(NpcPromptAnswer {
            token: if full { u32::MAX } else { 0 },
            number: (!full).then_some(i64::MIN),
            text: full.then(|| "x".repeat(64)),
        }),
        ClientMessage::NpcDialogClose(NpcDialogClose {
            token: if full { u32::MAX } else { 0 },
            reason: if full {
                DialogCloseReason::Timeout
            } else {
                DialogCloseReason::Closed
            },
        }),
        ClientMessage::NpcQuestChoose(NpcQuestChoose {
            npc: if full { u32::MAX } else { 0 },
            quest: if full { u32::MAX } else { 0 },
        }),
        ClientMessage::StatReset(StatReset {
            npc: if full { u32::MAX } else { 0 },
            query: !full,
            price: if full { u64::MAX } else { 0 },
        }),
        ClientMessage::WarpChoose(WarpChoose {
            token: if full { u32::MAX } else { 0 },
            id: if full { u32::MAX } else { 0 },
        }),
        ClientMessage::ObjectUse(ObjectUse {
            event_id: if full { u32::MAX } else { 0 },
        }),
        ClientMessage::QuestRequest(QuestRequest {
            seq: if full { u16::MAX } else { 0 },
            action: if full {
                QuestAction::Abandon
            } else {
                QuestAction::Start
            },
            quest: if full { u32::MAX } else { 0 },
            npc: full.then_some(u32::MAX),
            pick: full.then_some(u8::MAX),
        }),
        ClientMessage::PartyInvite(PartyInvite {
            name: "x".repeat(if full { 32 } else { 0 }),
        }),
        ClientMessage::PartyAnswer(PartyAnswer {
            from: if full { u64::MAX } else { 0 },
            accept: full,
            blocked: full,
        }),
        ClientMessage::PartyLeave(PartyLeave {}),
        ClientMessage::PartyKick(PartyKick {
            member: if full { u64::MAX } else { 0 },
        }),
        ClientMessage::PartyDisband(PartyDisband {}),
        ClientMessage::PartyPromote(PartyPromote {
            member: if full { u64::MAX } else { 0 },
        }),
        ClientMessage::PartyLoot(PartyLoot {
            mode: if full {
                PartyLootMode::Random
            } else {
                PartyLootMode::Taker
            },
        }),
        ClientMessage::BoardQuery(BoardQuery {
            page: if full { u16::MAX } else { 0 },
            kind: if full {
                BoardQueryKind::Parties
            } else {
                BoardQueryKind::All
            },
            zone: full.then_some(u16::MAX),
            level_band: if full { u8::MAX } else { 0 },
        }),
        ClientMessage::BoardRegister(BoardRegister {
            kind: if full { BoardKind::Party } else { BoardKind::Seeker },
            wanted: if full { u32::MAX } else { 0 },
            message: "x".repeat(if full { 64 } else { 1 }),
        }),
        ClientMessage::BoardRemove(BoardRemove {}),
        ClientMessage::BoardJoinAsk(BoardJoinAsk {
            leader: "x".repeat(if full { 32 } else { 0 }),
        }),
        ClientMessage::BoardJoinAnswer(BoardJoinAnswer {
            seeker: if full { u64::MAX } else { 0 },
            accept: full,
        }),
        ClientMessage::TownReturn(TownReturn {
            seq: if full { u16::MAX } else { 0 },
        }),
        ClientMessage::Recommend(Recommend {
            target: if full { u32::MAX } else { 0 },
        }),
    ]
}

fn server_messages(full: bool) -> [ServerMessage; 33] {
    [
        ServerMessage::NpcDialog(NpcDialog {
            npc: full.then_some(u32::MAX),
            token: if full { u32::MAX } else { 0 },
            style: if full {
                DialogStyle::Story
            } else {
                DialogStyle::Talk
            },
            window: full.then(|| "x".repeat(32)),
            title: full.then(|| "t".repeat(128)),
            text: "t".repeat(if full { 128 } else { 0 }),
            args: if full { vec!["x".repeat(64); 8] } else { vec![] },
            portrait: if full { u32::MAX } else { 0 },
            choices: if full {
                vec![dialog_choice(full); 12]
            } else {
                vec![]
            },
            quest: full.then(|| dialog_quest(full)),
            close_after: full.then_some(u16::MAX),
            sound: if full { u32::MAX } else { 0 },
            fallback_title: full.then(|| "t".repeat(128)),
            pages: full.then(|| vec!["p".repeat(128); 7]),
        }),
        ServerMessage::NpcPrompt(NpcPrompt {
            npc: full.then_some(u32::MAX),
            token: if full { u32::MAX } else { 0 },
            text: "t".repeat(if full { 128 } else { 0 }),
            args: if full { vec!["x".repeat(64); 8] } else { vec![] },
            kind: if full {
                PromptKind::Text
            } else {
                PromptKind::Number
            },
            min: i64::MIN,
            max: i64::MAX,
            max_len: if full { 64 } else { 1 },
        }),
        ServerMessage::NpcDialogClose(NpcDialogClose {
            token: if full { u32::MAX } else { 0 },
            reason: if full {
                DialogCloseReason::Timeout
            } else {
                DialogCloseReason::Closed
            },
        }),
        ServerMessage::NpcQuestList(NpcQuestList {
            npc: if full { u32::MAX } else { 0 },
            title: full.then(|| "t".repeat(128)),
            text: "t".repeat(if full { 128 } else { 0 }),
            args: if full { vec!["x".repeat(64); 8] } else { vec![] },
            quests: if full { vec![npc_quest(full); 32] } else { vec![] },
            more: full,
            extra: full.then(|| vec![npc_quest(full); 32]),
            portrait: full.then_some(u32::MAX),
        }),
        ServerMessage::StatResetResult(StatResetResult {
            query: full,
            code: if full {
                StatResetCode::Other
            } else {
                StatResetCode::Ok
            },
            price: if full { u64::MAX } else { 0 },
            free_points: if full { u32::MAX } else { 0 },
            detail: full.then(|| item_detail(full)),
        }),
        ServerMessage::WarpList(WarpList {
            token: if full { u32::MAX } else { 0 },
            source: if full { WarpSource::Npc } else { WarpSource::Object },
            source_id: if full { u32::MAX } else { 0 },
            entries: if full { vec![warp_entry(full); 64] } else { vec![] },
        }),
        ServerMessage::WarpResult(WarpResult {
            id: if full { u32::MAX } else { 0 },
            name: full.then(|| "t".repeat(128)),
            code: if full { WarpCode::Other } else { WarpCode::Ok },
            args: if full { vec!["x".repeat(64); 8] } else { vec![] },
            detail: full.then(|| item_detail(full)),
        }),
        ServerMessage::ObjectResult(ObjectResult {
            event_id: if full { u32::MAX } else { 0 },
            service: if full {
                ObjectService::Switch
            } else {
                ObjectService::Bind
            },
            code: if full {
                ObjectCode::NotAllowed
            } else {
                ObjectCode::Ok
            },
        }),
        ServerMessage::QuestList(QuestList {
            part: if full { 15 } else { 0 },
            parts: if full { 16 } else { 1 },
            records: if full {
                vec![quest_record(full); 1024]
            } else {
                vec![]
            },
        }),
        ServerMessage::QuestUpdate(QuestUpdate {
            record: quest_record(full),
            deleted: full,
            reason: if full {
                QuestUpdateReason::Gm
            } else {
                QuestUpdateReason::Start
            },
        }),
        ServerMessage::QuestCounter(QuestCounter {
            quest: if full { u32::MAX } else { 0 },
            index: if full { 3 } else { 0 },
            value: if full { u32::MAX } else { 0 },
        }),
        ServerMessage::QuestResult(QuestResult {
            seq: full.then_some(u16::MAX),
            quest: if full { u32::MAX } else { 0 },
            code: if full { QuestCode::Other } else { QuestCode::Ok },
            detail: full.then(|| item_detail(full)),
        }),
        ServerMessage::QuestReward(QuestReward {
            quest: if full { u32::MAX } else { 0 },
            rewards: if full {
                vec![quest_reward_entry(full); 4]
            } else {
                vec![]
            },
        }),
        ServerMessage::QuestMapOpen(QuestMapOpen {
            location: if full { u32::MAX } else { 0 },
        }),
        ServerMessage::PartyInvited(PartyInvited {
            from: if full { u64::MAX } else { 0 },
            name: "x".repeat(if full { 32 } else { 0 }),
            level: if full { u16::MAX } else { 0 },
            class: if full { u16::MAX } else { 0 },
            expires: if full { u16::MAX } else { 0 },
        }),
        ServerMessage::PartyRefused(PartyRefused {
            name: "x".repeat(if full { 32 } else { 0 }),
            code: if full { PartyCode::Other } else { PartyCode::Ok },
            detail: full.then(|| item_detail(full)),
        }),
        ServerMessage::PartyMember(PartyMember { member: member(full) }),
        ServerMessage::PartyRemoved(PartyRemoved {
            member: if full { u64::MAX } else { 0 },
            reason: if full {
                PartyRemovedReason::Offline
            } else {
                PartyRemovedReason::Left
            },
        }),
        ServerMessage::PartyDisbanded(PartyDisbanded {
            reason: if full {
                PartyDisbandedReason::EventOver
            } else {
                PartyDisbandedReason::Leader
            },
        }),
        ServerMessage::PartyLeader(PartyLeader {
            member: if full { u64::MAX } else { 0 },
        }),
        ServerMessage::PartyVitals(PartyVitals {
            vitals: if full { vec![party_vital(full); 64] } else { vec![] },
        }),
        ServerMessage::PartyMemberInfo(PartyMemberInfo {
            member: if full { u64::MAX } else { 0 },
            level: if full { u16::MAX } else { 0 },
            class: if full { u16::MAX } else { 0 },
            zone: if full { u16::MAX } else { 0 },
            online: full,
            entity: full.then_some(u32::MAX),
        }),
        ServerMessage::PartyStatus(PartyStatus {
            member: if full { u64::MAX } else { 0 },
            kind: if full { 255 } else { 1 },
            on: full,
        }),
        ServerMessage::PartyPositions(PartyPositions {
            positions: if full {
                vec![party_position(full); 64]
            } else {
                vec![]
            },
        }),
        ServerMessage::PartyInfo(PartyInfo {
            party: if full { u32::MAX } else { 0 },
            leader: if full { u64::MAX } else { 0 },
            loot: if full {
                PartyLootMode::Random
            } else {
                PartyLootMode::Taker
            },
            max_size: if full { u8::MAX } else { 0 },
        }),
        ServerMessage::PartyResult(PartyResult {
            code: if full { PartyCode::Other } else { PartyCode::Ok },
            detail: full.then(|| item_detail(full)),
        }),
        ServerMessage::BoardList(BoardList {
            page: if full { 65534 } else { 0 },
            pages: if full { 65535 } else { 1 },
            entries: if full { vec![board_entry(full); 32] } else { vec![] },
        }),
        ServerMessage::BoardResult(BoardResult {
            action: if full {
                BoardAction::Removed
            } else {
                BoardAction::Register
            },
            kind: if full { BoardKind::Party } else { BoardKind::Seeker },
            code: if full { PartyCode::Other } else { PartyCode::Ok },
        }),
        ServerMessage::BoardJoinAsked(BoardJoinAsked {
            from: if full { u64::MAX } else { 0 },
            name: "x".repeat(if full { 32 } else { 0 }),
            level: if full { u16::MAX } else { 0 },
            class: if full { u16::MAX } else { 0 },
        }),
        ServerMessage::BoardJoinDeclined(BoardJoinDeclined {
            leader: "x".repeat(if full { 32 } else { 0 }),
            code: if full { PartyCode::Other } else { PartyCode::Ok },
        }),
        ServerMessage::TownResult(TownResult {
            seq: if full { u16::MAX } else { 0 },
            code: if full { TownCode::Other } else { TownCode::Ok },
        }),
        ServerMessage::MoneyBonus(MoneyBonus {
            id: if full { u32::MAX } else { 0 },
            times: if full { 10000 } else { 2 },
        }),
        ServerMessage::StoryScene(StoryScene {
            scene: if full { u32::MAX } else { 0 },
        }),
    ]
}

fn dialog_choice(full: bool) -> DialogChoice {
    DialogChoice {
        label: "t".repeat(if full { 128 } else { 0 }),
        args: if full { vec!["x".repeat(64); 8] } else { vec![] },
    }
}

fn dialog_quest(full: bool) -> DialogQuest {
    DialogQuest {
        quest: if full { u32::MAX } else { 0 },
        step: if full { 32 } else { 1 },
        variant: if full { 15 } else { 0 },
    }
}

fn npc_quest(full: bool) -> NpcQuest {
    NpcQuest {
        quest: if full { u32::MAX } else { 0 },
        status: full.then_some(QuestStatus::Ready),
    }
}

fn warp_entry(full: bool) -> WarpEntry {
    WarpEntry {
        id: if full { u32::MAX } else { 0 },
        name: "t".repeat(if full { 128 } else { 0 }),
        notice: full.then(|| "t".repeat(128)),
        price: if full { u64::MAX } else { 0 },
        zone: if full { u16::MAX } else { 0 },
        min_level: if full { u16::MAX } else { 0 },
    }
}

fn quest_record(full: bool) -> QuestRecord {
    QuestRecord {
        quest: if full { u32::MAX } else { 0 },
        status: if full {
            QuestStatus::Ready
        } else {
            QuestStatus::Available
        },
        step: if full { 32 } else { 1 },
        variant: if full { 15 } else { 0 },
        counters: if full { vec![u32::MAX; 4] } else { vec![] },
        completions: if full { u32::MAX } else { 0 },
        completed_at: full.then_some(u64::MAX),
    }
}

fn quest_reward_entry(full: bool) -> QuestRewardEntry {
    QuestRewardEntry {
        kind: if full {
            QuestRewardKind::NationalPoints
        } else {
            QuestRewardKind::Item
        },
        item: if full { u32::MAX } else { 0 },
        count: if full { u64::MAX } else { 0 },
    }
}

fn member(full: bool) -> Member {
    Member {
        id: if full { u64::MAX } else { 0 },
        entity: full.then_some(u32::MAX),
        name: "x".repeat(if full { 32 } else { 0 }),
        leader: full,
        level: if full { u16::MAX } else { 0 },
        class: if full { u16::MAX } else { 0 },
        race: if full { u16::MAX } else { 300 },
        nation: if full { u8::MAX } else { 0 },
        hp: if full { u32::MAX } else { 0 },
        hp_max: if full { u32::MAX } else { 0 },
        mp: if full { u32::MAX } else { 0 },
        mp_max: if full { u32::MAX } else { 0 },
        zone: if full { u16::MAX } else { 0 },
        online: full,
    }
}

fn party_vital(full: bool) -> PartyVital {
    PartyVital {
        member: if full { u64::MAX } else { 0 },
        hp: if full { u32::MAX } else { 0 },
        hp_max: if full { u32::MAX } else { 0 },
        mp: if full { u32::MAX } else { 0 },
        mp_max: if full { u32::MAX } else { 0 },
    }
}

fn party_position(full: bool) -> PartyPosition {
    PartyPosition {
        member: if full { u64::MAX } else { 0 },
        zone: if full { u16::MAX } else { 0 },
        x: if full { f32::MAX } else { f32::MIN },
        z: if full { f32::MAX } else { f32::MIN },
    }
}

fn board_entry(full: bool) -> BoardEntry {
    BoardEntry {
        owner: if full { u64::MAX } else { 0 },
        name: "x".repeat(if full { 32 } else { 0 }),
        kind: if full { BoardKind::Party } else { BoardKind::Seeker },
        level: if full { u16::MAX } else { 0 },
        class: if full { u16::MAX } else { 0 },
        wanted: if full { u32::MAX } else { 0 },
        zone: if full { u16::MAX } else { 0 },
        members: if full { u8::MAX } else { 0 },
        nation: if full { u8::MAX } else { 0 },
        message: "x".repeat(if full { 64 } else { 0 }),
    }
}

fn item_detail(full: bool) -> ItemDetail {
    ItemDetail {
        text: "t".repeat(if full { 128 } else { 0 }),
        args: if full { vec!["x".repeat(64); 8] } else { vec![] },
    }
}

fn is_m10(id: u16) -> bool {
    matches!(id, 0x0a00..=0x0aff | 0x0e00..=0x0eff | 0x1120)
}

#[test]
fn t_msg_01_50_60_77_m10_round_trips_at_bounds() {
    for full in [false, true] {
        let requests = client_messages(full);
        let replies = server_messages(full);
        assert_eq!(
            requests.each_ref().map(ClientMessage::id).as_slice(),
            ClientMessage::IDS
                .iter()
                .copied()
                .filter(|&id| is_m10(id))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            replies.each_ref().map(ServerMessage::id).as_slice(),
            ServerMessage::IDS
                .iter()
                .copied()
                .filter(|&id| is_m10(id))
                .collect::<Vec<_>>()
        );
        for message in requests {
            let id = message.id();
            let body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len());
            assert_eq!(ClientMessage::decode(id, &body, 0).unwrap(), message);
            if let Some((_, truncated)) = body.split_last() {
                assert!(ClientMessage::decode(id, truncated, 0).is_err(), "{id:#06x}");
            }
        }
        for message in replies {
            let id = message.id();
            let body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len());
            assert_eq!(ServerMessage::decode(id, &body, 0).unwrap(), message);
            let (_, truncated) = body.split_last().unwrap();
            assert!(ServerMessage::decode(id, truncated, 0).is_err(), "{id:#06x}");
        }
    }
}

#[test]
fn t_msg_50_nested_options_can_be_absent_in_a_nonempty_list() {
    for message in [
        ServerMessage::NpcQuestList(NpcQuestList {
            npc: 1,
            title: None,
            text: "npc.quests".into(),
            args: vec![],
            quests: vec![npc_quest(false), npc_quest(true)],
            more: false,
            extra: Some(vec![npc_quest(true), npc_quest(false)]),
            portrait: None,
        }),
        ServerMessage::WarpList(WarpList {
            token: 1,
            source: WarpSource::Npc,
            source_id: 2,
            entries: vec![warp_entry(false), warp_entry(true)],
        }),
    ] {
        let body = message.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(message.id(), &body, 0).unwrap(), message);
    }
}

#[test]
fn t_msg_04_50_55_60_77_m10_states_classes_and_reliability() {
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
    for request in client_messages(false) {
        let id = request.id();
        let info = client_message_info(id).unwrap();
        assert!(info.reliable);
        assert_eq!(
            info.class,
            if id == 0x0e01 {
                MessageClass::Other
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
    }
    for message in server_messages(false) {
        let id = message.id();
        let info = server_message_info(id).unwrap();
        assert_eq!(info.class, MessageClass::Other);
        assert_eq!(info.reliable, !matches!(id, 0x0a3c | 0x0a3f));
        for state in states {
            assert_eq!(
                info.states.contains(&state),
                matches!(state, Entering | InWorld | ZoneLoading),
                "{id:#06x}, {state:?}"
            );
        }
    }
}

#[test]
fn t_msg_50_rejects_invalid_fields_but_accepts_contextual_values() {
    for (id, body, field) in [
        (0x0a02, vec![0, 0, 0, 0, 12, 0], "choice"),
        (0x0a04, vec![0, 0, 0, 0, 0, 0], "number/text"),
        (
            0x0a04,
            {
                let mut body = vec![0; 16];
                body[4] = 1;
                body[13] = 1;
                body
            },
            "number/text",
        ),
        (0x0a14, vec![0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0], "price"),
        (0x0a52, vec![0; 7], "message"),
    ] {
        assert!(
            matches!(
                ClientMessage::decode(id, &body, 0).unwrap_err().reason,
                WireError::InvalidField { field: rejected, .. } if rejected == field
            ),
            "{id:#06x}"
        );
    }
    for (id, body, field) in [
        (0x0a03, vec![0; 27], "max_len"),
        (0x0a20, vec![0, 0, 0, 0], "parts"),
        (0x0a20, vec![0, 17, 0, 0], "parts"),
        (0x0a20, vec![1, 1, 0, 0], "part"),
        (0x0a22, vec![0, 0, 0, 0, 4, 0, 0, 0, 0], "index"),
        (0x0a3e, vec![0; 10], "kind"),
        (0x0a51, vec![0; 6], "pages"),
        (0x0a51, vec![1, 0, 1, 0, 0, 0], "page"),
    ] {
        assert!(
            matches!(
                ServerMessage::decode(id, &body, 0).unwrap_err().reason,
                WireError::InvalidField { field: rejected, .. } if rejected == field
            ),
            "{id:#06x}"
        );
    }

    let invalid_requests = [
        ClientMessage::NpcAnswer(NpcAnswer {
            token: 1,
            choice: 12,
            pick: None,
        }),
        ClientMessage::NpcPromptAnswer(NpcPromptAnswer {
            token: 1,
            number: None,
            text: None,
        }),
        ClientMessage::NpcPromptAnswer(NpcPromptAnswer {
            token: 1,
            number: Some(1),
            text: Some(String::new()),
        }),
        ClientMessage::StatReset(StatReset {
            npc: 1,
            query: true,
            price: 1,
        }),
        ClientMessage::BoardRegister(BoardRegister {
            kind: BoardKind::Seeker,
            wanted: 0,
            message: String::new(),
        }),
    ];
    for request in invalid_requests {
        assert!(matches!(
            request.encode(0).unwrap_err().reason,
            WireError::InvalidField { .. }
        ));
    }

    // Only the feature handler can check live tokens, the active step's rewards, and offered warps.
    for request in [
        ClientMessage::NpcAnswer(NpcAnswer {
            token: u32::MAX,
            choice: 11,
            pick: Some(255),
        }),
        ClientMessage::WarpChoose(WarpChoose {
            token: u32::MAX,
            id: u32::MAX,
        }),
        ClientMessage::QuestRequest(QuestRequest {
            seq: 17,
            action: QuestAction::Complete,
            quest: u32::MAX,
            npc: None,
            pick: Some(4),
        }),
        ClientMessage::PartyKick(PartyKick { member: u64::MAX }),
        ClientMessage::Recommend(Recommend { target: u32::MAX }),
    ] {
        assert_eq!(
            ClientMessage::decode(request.id(), &request.encode(0).unwrap(), 0).unwrap(),
            request
        );
    }
}

#[test]
fn t_msg_50_rejects_oversized_lists_strings_and_nested_fields() {
    for (id, offset, max) in [
        (0x0a01, 8, 128),  // NpcDialog.text
        (0x0a01, 10, 8),   // NpcDialog.args
        (0x0a01, 16, 12),  // NpcDialog.choices
        (0x0a06, 9, 32),   // NpcQuestList.quests
        (0x0a18, 9, 64),   // WarpList.entries
        (0x0a20, 2, 1024), // QuestList.records
        (0x0a21, 7, 4),    // QuestUpdate.record.counters
        (0x0a25, 4, 4),    // QuestReward.rewards
        (0x0a3c, 0, 64),   // PartyVitals.vitals
        (0x0a3f, 0, 64),   // PartyPositions.positions
        (0x0a51, 4, 32),   // BoardList.entries
    ] {
        let message = server_messages(false)
            .into_iter()
            .find(|message| message.id() == id)
            .unwrap();
        let mut body = message.encode(0).unwrap();
        body[offset..offset + 2].copy_from_slice(&(max + 1_u16).to_le_bytes());
        assert_eq!(
            ServerMessage::decode(id, &body, 0).unwrap_err().reason,
            WireError::Bound {
                actual: usize::from(max + 1),
                max: usize::from(max)
            },
            "{id:#06x}"
        );
    }
    for (id, offset, max) in [
        (0x0a04, 6, 64), // NpcPromptAnswer.text
        (0x0a30, 0, 32), // PartyInvite.name
        (0x0a52, 5, 64), // BoardRegister.message
        (0x0a55, 0, 32), // BoardJoinAsk.leader
    ] {
        let request = client_messages(true)
            .into_iter()
            .find(|message| message.id() == id)
            .unwrap();
        let mut body = request.encode(0).unwrap();
        body[offset..offset + 2].copy_from_slice(&(max + 1_u16).to_le_bytes());
        assert_eq!(
            ClientMessage::decode(id, &body, 0).unwrap_err().reason,
            WireError::Bound {
                actual: usize::from(max + 1),
                max: usize::from(max)
            }
        );
    }
    let update = ServerMessage::QuestUpdate(QuestUpdate {
        record: quest_record(false),
        deleted: true,
        reason: QuestUpdateReason::Abandon,
    });
    for (offset, value, field) in [(5, 0, "step"), (5, 33, "step"), (6, 16, "variant")] {
        let mut body = update.encode(0).unwrap();
        body[offset] = value;
        assert!(matches!(
            ServerMessage::decode(update.id(), &body, 0).unwrap_err().reason,
            WireError::InvalidField { field: bad, .. } if bad == field
        ));
    }
}

#[test]
fn t_msg_50_party_positions_reject_non_finite_coordinates() {
    let make = |position| {
        ServerMessage::PartyPositions(PartyPositions {
            positions: vec![position],
        })
    };
    let position = PartyPosition {
        member: 7,
        zone: 2,
        x: 1.5,
        z: -2.5,
    };
    let message = make(position.clone());
    let body = message.encode(0).unwrap();
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for offset in [12, 16] {
            let mut body = body.clone();
            body[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                ServerMessage::decode(message.id(), &body, 0).unwrap_err().reason,
                WireError::NonFinite
            );
        }
        for invalid in [
            PartyPosition { x: value, ..position },
            PartyPosition { z: value, ..position },
        ] {
            assert_eq!(make(invalid).encode(0).unwrap_err().reason, WireError::NonFinite);
        }
    }
}

#[test]
fn t_msg_60_rejects_invalid_money_multiplier_and_unknown_town_code() {
    for times in [1_u16, 10_001] {
        let message = ServerMessage::MoneyBonus(MoneyBonus { id: 1, times });
        let mut body = vec![1, 0, 0, 0];
        body.extend(times.to_le_bytes());
        assert!(matches!(
            message.encode(0).unwrap_err().reason,
            WireError::InvalidField { field: "times", .. }
        ));
        assert!(matches!(
            ServerMessage::decode(message.id(), &body, 0).unwrap_err().reason,
            WireError::InvalidField { field: "times", .. }
        ));
    }
    assert_eq!(
        ServerMessage::decode(0x0e02, &[1, 0, 10], 0).unwrap_err().reason,
        WireError::UnknownEnum {
            name: "TownCode",
            value: 10
        }
    );
}

#[test]
fn t_msg_53_quest_snapshot_parts_and_deleted_record_round_trip() {
    let mut next_id = 0;
    for (part, count) in [(0, 1024), (1, 1024), (2, 452)] {
        let message = ServerMessage::QuestList(QuestList {
            part,
            parts: 3,
            records: (0..count)
                .map(|_| {
                    next_id += 1;
                    QuestRecord {
                        quest: next_id,
                        ..quest_record(true)
                    }
                })
                .collect(),
        });
        assert_eq!(
            ServerMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap(),
            message
        );
    }
    assert_eq!(next_id, 2500);
    for message in [
        ServerMessage::QuestList(QuestList {
            part: 0,
            parts: 1,
            records: vec![],
        }),
        ServerMessage::QuestUpdate(QuestUpdate {
            record: QuestRecord {
                quest: 2500,
                ..quest_record(true)
            },
            deleted: true,
            reason: QuestUpdateReason::Abandon,
        }),
    ] {
        assert_eq!(
            ServerMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap(),
            message
        );
    }
}

#[test]
fn t_msg_54_party_and_recruit_state_bits_round_trip() {
    use entity_state_bits::*;
    assert_eq!(PARTY_LEADER, 1 << 9);
    assert_eq!(IN_PARTY, 1 << 10);
    assert_eq!(RECRUIT_MASK, 3 << 11);
    for (recruit, value) in [(RECRUIT_NONE, 0), (RECRUIT_SEEKING, 1), (RECRUIT_RECRUITING, 2)] {
        assert_eq!(recruit, value << 11);
        let message = ServerMessage::EntityState(EntityState {
            id: 1,
            hp_pct: 100,
            state: PARTY_LEADER | IN_PARTY | recruit | (1 << 31),
        });
        assert_eq!(
            ServerMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap(),
            message
        );
    }
}

#[test]
fn audit_popup_sound_and_refusal_codes_keep_their_wire_positions() {
    let [dialogue, ..] = server_messages(false);
    let ServerMessage::NpcDialog(mut dialogue) = dialogue else {
        unreachable!()
    };
    dialogue.style = DialogStyle::Popup;
    dialogue.close_after = Some(30);
    dialogue.sound = 0x89ab_cdef;
    let message = ServerMessage::NpcDialog(dialogue);
    let body = message.encode(0).unwrap();
    assert!(body.ends_with(&[1, 30, 0, 0xef, 0xcd, 0xab, 0x89]));
    assert_eq!(ServerMessage::decode(message.id(), &body, 0).unwrap(), message);
    assert!(ServerMessage::decode(message.id(), &body[..body.len() - 1], 0).is_err());

    let switch = ServerMessage::ObjectResult(ObjectResult {
        event_id: 6,
        service: ObjectService::Switch,
        code: ObjectCode::NotAllowed,
    });
    assert_eq!(switch.encode(0).unwrap(), [6, 0, 0, 0, 5, 2]);
    assert_eq!(
        ServerMessage::decode(switch.id(), &[6, 0, 0, 0, 5, 2], 0).unwrap(),
        switch
    );

    for (code, wire) in [
        (PartyCode::Region, 12),
        (PartyCode::Other, 16),
        (PartyCode::Clan, 17),
        (PartyCode::ClanZone, 18),
    ] {
        let refusal = ServerMessage::PartyRefused(PartyRefused {
            name: "A".into(),
            code,
            detail: None,
        });
        let body = [1, 0, b'A', wire, 0];
        assert_eq!(refusal.encode(0).unwrap(), body);
        assert_eq!(ServerMessage::decode(refusal.id(), &body, 0).unwrap(), refusal);
    }
}

#[test]
fn q_1503_npc_dialog_fallback_title_is_trailing() {
    let seed = include_bytes!("../fuzz/corpus/message_decode/audit4_0a01_npc_dialog_fallback_title");
    for full in [false, true] {
        let [dialogue, ..] = server_messages(full);
        let ServerMessage::NpcDialog(mut dialogue) = dialogue else {
            unreachable!()
        };
        // Bodies from before Q-2070 have no pages.
        dialogue.pages = None;
        dialogue.fallback_title = None;
        let absent = ServerMessage::NpcDialog(dialogue.clone());
        let legacy = absent.encode(0).unwrap();
        // A body from before Q-1503 ends at `sound` and decodes as absent.
        assert!(legacy.ends_with(&dialogue.sound.to_le_bytes()));
        assert_eq!(ServerMessage::decode(0x0a01, &legacy, 0).unwrap(), absent);
        for title in [String::new(), "t".repeat(128)] {
            dialogue.fallback_title = Some(title.clone());
            let present = ServerMessage::NpcDialog(dialogue.clone());
            let body = present.encode(0).unwrap();
            assert!(body.len() <= present.max_body_len());
            let tail = [&[1][..], &(title.len() as u16).to_le_bytes(), title.as_bytes()].concat();
            assert_eq!(body, [&legacy[..], &tail].concat());
            assert_eq!(ServerMessage::decode(0x0a01, &body, 0).unwrap(), present);
            for len in legacy.len() + 1..body.len() {
                assert!(ServerMessage::decode(0x0a01, &body[..len], 0).is_err());
            }
        }
        dialogue.fallback_title = Some("t".repeat(129));
        assert!(ServerMessage::NpcDialog(dialogue).encode(0).is_err());
        let long = [&legacy[..], &[1, 129, 0], "t".repeat(129).as_bytes()].concat();
        assert!(ServerMessage::decode(0x0a01, &long, 0).is_err());
    }
    let [0x01, 0x0a, 0, 0, body @ ..] = seed.as_slice() else {
        panic!("invalid seed header");
    };
    let decoded = ServerMessage::decode(0x0a01, body, 0).unwrap();
    assert!(matches!(
        decoded,
        ServerMessage::NpcDialog(ref row) if row.title.is_none() && row.fallback_title.as_deref() == Some("npc.title")
    ));
    assert_eq!(decoded.encode(0).unwrap(), body);
}

/// NQP-029 (Q-2070): `NpcDialog.pages` is a trailing option after `fallback_title`. Absent, the body is the one
/// without it and decodes as absent; present (empty, or up to 7 pages), `fallback_title` is sent too (as absent when
/// it is none), then the option's tag and list, so an older decoder reads every earlier field from the same bytes and
/// stops before it. A cut list and an eighth page are refused.
#[test]
fn q_2070_npc_dialog_pages_are_trailing_after_fallback_title() {
    let seed = include_bytes!("../fuzz/corpus/message_decode/q2070_0a01_npc_dialog_pages");
    for full in [false, true] {
        let [dialogue, ..] = server_messages(full);
        let ServerMessage::NpcDialog(mut dialogue) = dialogue else {
            unreachable!()
        };
        dialogue.pages = None;
        let absent = ServerMessage::NpcDialog(dialogue.clone());
        let legacy = absent.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(0x0a01, &legacy, 0).unwrap(), absent);
        // With no fallback title the earlier body ends at `sound`; pages then send its absent tag first.
        let with_title = if dialogue.fallback_title.is_some() {
            legacy.clone()
        } else {
            [&legacy[..], &[0]].concat()
        };
        for pages in [vec![], vec!["p".repeat(128); 7]] {
            dialogue.pages = Some(pages.clone());
            let present = ServerMessage::NpcDialog(dialogue.clone());
            let body = present.encode(0).unwrap();
            assert!(body.len() <= present.max_body_len());
            let mut tail = vec![1];
            tail.extend_from_slice(&(pages.len() as u16).to_le_bytes());
            for page in &pages {
                tail.extend_from_slice(&(page.len() as u16).to_le_bytes());
                tail.extend_from_slice(page.as_bytes());
            }
            assert_eq!(body, [&with_title[..], &tail].concat());
            assert_eq!(ServerMessage::decode(0x0a01, &body, 0).unwrap(), present);
            for len in with_title.len() + 1..body.len() {
                assert!(ServerMessage::decode(0x0a01, &body[..len], 0).is_err(), "{len}");
            }
        }
        dialogue.pages = Some(vec!["p".into(); 8]);
        assert!(ServerMessage::NpcDialog(dialogue).encode(0).is_err());
    }
    let [0x01, 0x0a, 0, 0, body @ ..] = seed.as_slice() else {
        panic!("invalid seed header");
    };
    let decoded = ServerMessage::decode(0x0a01, body, 0).unwrap();
    assert!(matches!(
        decoded,
        ServerMessage::NpcDialog(ref row) if row.fallback_title.is_none()
            && row.pages.as_deref() == Some(&["npc.page".to_owned()][..])
    ));
    assert_eq!(decoded.encode(0).unwrap(), body);
}

/// Q-1828 (VER-003): `NpcQuestList.extra` is a trailing option after `more`. Absent, the body is the one without it,
/// ending at `more`, and decodes as absent; present (empty, or up to 32 entries), it is that body followed by the
/// option's tag and list, so an older decoder reads every earlier field from the same bytes and stops before it.
/// A cut list and a 33-entry list are refused.
#[test]
fn q_1828_npc_quest_list_extra_is_trailing_after_more() {
    let decode = |body: &[u8]| ServerMessage::decode(0x0a06, body, 0);
    for full in [false, true] {
        let [_, _, _, list, ..] = server_messages(full);
        let ServerMessage::NpcQuestList(mut list) = list else {
            unreachable!()
        };
        list.extra = None;
        list.portrait = None;
        let absent = ServerMessage::NpcQuestList(list.clone());
        let legacy = absent.encode(0).unwrap();
        // A body from before Q-1828 ends at `more`.
        assert_eq!(legacy.last(), Some(&u8::from(list.more)));
        assert_eq!(decode(&legacy).unwrap(), absent);
        for count in [0_u16, 1, 32] {
            let entries: Vec<_> = (0..u32::from(count))
                .map(|quest| NpcQuest {
                    quest: quest + 33,
                    status: (quest % 2 == 0).then_some(QuestStatus::Active),
                })
                .collect();
            list.extra = Some(entries.clone());
            let present = ServerMessage::NpcQuestList(list.clone());
            let body = present.encode(0).unwrap();
            assert!(body.len() <= present.max_body_len());
            let mut tail = vec![1];
            tail.extend_from_slice(&count.to_le_bytes());
            for entry in &entries {
                tail.extend_from_slice(&entry.quest.to_le_bytes());
                match entry.status {
                    Some(_) => tail.extend_from_slice(&[1, 1]),
                    None => tail.push(0),
                }
            }
            assert_eq!(body, [&legacy[..], &tail].concat(), "{count}");
            assert_eq!(decode(&body).unwrap(), present);
            for len in legacy.len() + 1..body.len() {
                assert!(decode(&body[..len]).is_err(), "{count} cut at {len}");
            }
        }
        list.extra = Some(vec![npc_quest(full); 33]);
        assert!(ServerMessage::NpcQuestList(list).encode(0).is_err());
        let mut long = [&legacy[..], &[1], &33_u16.to_le_bytes()].concat();
        for _ in 0..33 {
            long.extend_from_slice(&[0; 5]);
        }
        assert!(decode(&long).is_err());
    }
}

/// Q-1938 (VER-003): `NpcQuestList.portrait` follows `extra` in the trailing block. Absent, the body is the one
/// without it (ending at `more`, or at `extra`) and decodes as absent, so a body from before Q-1938 reads as no
/// portrait; present, it is that body followed by `extra`'s tag (0 when `extra` is absent) and its own tag and
/// value. A body cut inside the portrait is refused.
#[test]
fn q_1938_npc_quest_list_portrait_follows_extra() {
    let decode = |body: &[u8]| ServerMessage::decode(0x0a06, body, 0);
    for full in [false, true] {
        let [_, _, _, list, ..] = server_messages(full);
        let ServerMessage::NpcQuestList(mut list) = list else {
            unreachable!()
        };
        for extra in [None, Some(vec![npc_quest(full); 2])] {
            list.extra = extra.clone();
            list.portrait = None;
            let absent = ServerMessage::NpcQuestList(list.clone());
            let legacy = absent.encode(0).unwrap();
            assert_eq!(decode(&legacy).unwrap(), absent);
            for portrait in [0, 7, u32::MAX] {
                list.portrait = Some(portrait);
                let present = ServerMessage::NpcQuestList(list.clone());
                let body = present.encode(0).unwrap();
                assert!(body.len() <= present.max_body_len());
                let mut tail = if extra.is_none() { vec![0] } else { vec![] };
                tail.push(1);
                tail.extend_from_slice(&portrait.to_le_bytes());
                assert_eq!(body, [&legacy[..], &tail].concat(), "{extra:?} {portrait}");
                assert_eq!(decode(&body).unwrap(), present);
                for len in body.len() - 4..body.len() {
                    assert!(decode(&body[..len]).is_err(), "{portrait} cut at {len}");
                }
            }
        }
    }
}

#[test]
fn q_1498_quest_reward_national_points_is_added_last() {
    let seed = include_bytes!("../fuzz/corpus/message_decode/audit4_0a25_quest_reward_national_points");
    for (kind, wire) in [
        (QuestRewardKind::Item, 0),
        (QuestRewardKind::SkillPoints, 4),
        (QuestRewardKind::NationalPoints, 5),
    ] {
        let reward = ServerMessage::QuestReward(QuestReward {
            quest: 1,
            rewards: vec![QuestRewardEntry {
                kind,
                item: 0,
                count: u64::MAX,
            }],
        });
        let body = [&[1, 0, 0, 0, 1, 0, wire, 0, 0, 0, 0][..], &[0xff; 8]].concat();
        assert_eq!(reward.encode(0).unwrap(), body);
        assert_eq!(ServerMessage::decode(0x0a25, &body, 0).unwrap(), reward);
    }
    let unknown = [&[1, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0][..], &[0; 8]].concat();
    assert!(ServerMessage::decode(0x0a25, &unknown, 0).is_err());
    let [0x25, 0x0a, 0, 0, body @ ..] = seed.as_slice() else {
        panic!("invalid seed header");
    };
    let decoded = ServerMessage::decode(0x0a25, body, 0).unwrap();
    assert!(matches!(
        decoded,
        ServerMessage::QuestReward(ref row)
            if row.rewards.iter().map(|reward| (reward.kind, reward.count)).eq([(QuestRewardKind::NationalPoints, 250)])
    ));
    assert_eq!(decoded.encode(0).unwrap(), body);
}

#[test]
fn m10_fuzz_seeds_decode_and_cover_each_id() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/message_decode");
    let mut ids = Vec::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        if !file.file_name().to_string_lossy().starts_with("m10_") {
            continue;
        }
        let bytes = std::fs::read(file.path()).unwrap();
        let [id_lo, id_hi, 0, 0, body @ ..] = bytes.as_slice() else {
            panic!("invalid seed header: {:?}", file.file_name());
        };
        let id = u16::from_le_bytes([*id_lo, *id_hi]);
        if client_message_info(id).is_some() {
            assert_eq!(
                ClientMessage::decode(id, body, 0).unwrap().encode(0).unwrap(),
                body
            );
        }
        if server_message_info(id).is_some() {
            assert_eq!(
                ServerMessage::decode(id, body, 0).unwrap().encode(0).unwrap(),
                body
            );
        }
        ids.push(id);
    }
    ids.sort_unstable();
    let mut expected: Vec<_> = ClientMessage::IDS
        .iter()
        .chain(ServerMessage::IDS)
        .copied()
        .filter(|&id| is_m10(id))
        .collect();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(ids, expected);
}
