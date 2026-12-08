//! Wire coverage for the M13 companion, stall, mall, item-extra and sale-board ranges.

use cs_proto::*;

fn is_m13(id: u16) -> bool {
    matches!(id, 0x0900..=0x09ff | 0x0f00..=0x10ff | 0x1101..=0x1105) && id != 0x1030
}

fn len(max: usize, full: bool) -> usize {
    if full { max } else { 0 }
}

fn bound<T: Default>(max: T, full: bool) -> T {
    if full { max } else { T::default() }
}

fn text(max: usize, full: bool) -> String {
    "é".repeat(len(max / 2, full))
}

fn familiar_record(full: bool) -> FamiliarRecord {
    FamiliarRecord {
        serial: bound(u64::MAX, full),
        kind: bound(u16::MAX, full),
        name: text(32, full),
        level: bound(u16::MAX, full),
        progress: if full { 10000 } else { 0 },
        satiety: if full { 10000 } else { 0 },
    }
}

fn stall_place(full: bool) -> StallPlace {
    StallPlace {
        place: if full { 31 } else { 0 },
        inst: item_inst(full),
        price: if full { u64::MAX } else { 1 },
    }
}

fn stall_own_place(full: bool) -> StallOwnPlace {
    StallOwnPlace {
        place: if full { 31 } else { 0 },
        at: Pos {
            area: bound(u8::MAX, full),
            index: bound(u16::MAX, full),
        },
        serial: bound(u64::MAX, full),
        count: bound(u32::MAX, full),
        price: bound(u64::MAX, full),
    }
}

fn mall_offer(full: bool) -> MallOffer {
    MallOffer {
        offer: bound(u32::MAX, full),
        item: bound(u32::MAX, full),
        count: bound(u32::MAX, full),
        price: bound(u64::MAX, full),
        page: bound(u8::MAX, full),
        place: bound(u8::MAX, full),
        state: bound(u8::MAX, full),
        lifetime: bound(u32::MAX, full),
        left: full.then_some(u32::MAX),
    }
}

fn seal_record(full: bool) -> SealRecord {
    SealRecord {
        serial: bound(u64::MAX, full),
        name: text(32, full),
        nation: bound(u8::MAX, full),
        race: bound(u16::MAX, full),
        class: bound(u16::MAX, full),
        level: bound(u16::MAX, full),
        progress: if full { 10000 } else { 0 },
    }
}

fn seal_place(full: bool) -> SealPlace {
    SealPlace {
        pos: Pos {
            area: bound(u8::MAX, full),
            index: bound(u16::MAX, full),
        },
        item: bound(u32::MAX, full),
        count: bound(u32::MAX, full),
        durability: bound(u32::MAX, full),
        state: bound(u8::MAX, full),
    }
}

fn seal_candidate(full: bool) -> SealCandidate {
    SealCandidate {
        slot: bound(u8::MAX, full),
        character: full.then(|| char_summary(full)),
        selectable: full,
    }
}

fn seal_skill_page(full: bool) -> SealSkillPage {
    SealSkillPage {
        page: bound(u8::MAX, full),
        points: bound(u16::MAX, full),
    }
}

fn sale_post(full: bool) -> SalePost {
    SalePost {
        post: bound(u32::MAX, full),
        owner: bound(u64::MAX, full),
        name: text(32, full),
        title: text(64, full),
        memo: text(128, full),
        price: bound(u64::MAX, full),
    }
}

fn item_inst(full: bool) -> ItemInst {
    ItemInst {
        serial: bound(u64::MAX, full),
        item: bound(u32::MAX, full),
        count: bound(u32::MAX, full),
        durability: bound(u32::MAX, full),
        state: bound(u8::MAX, full),
        expires: full.then_some(u64::MAX),
        props: vec![
            ItemProp {
                id: u16::MAX,
                value: if full { i32::MAX } else { i32::MIN }
            };
            len(8, full)
        ],
    }
}

fn char_summary(full: bool) -> CharSummary {
    CharSummary {
        id: bound(u64::MAX, full),
        name: text(32, full),
        nation: bound(u8::MAX, full),
        race: bound(u16::MAX, full),
        class: bound(u16::MAX, full),
        level: bound(u16::MAX, full),
        zone: bound(u16::MAX, full),
        appearance: vec![u16::MAX; len(16, full)],
        equipment: (0..len(32, full) as u8)
            .map(|slot| EquipmentEntry { slot, item: u32::MAX })
            .collect(),
    }
}

fn item_detail(full: bool) -> ItemDetail {
    ItemDetail {
        text: text(128, full),
        args: vec![text(64, full); len(8, full)],
    }
}

fn client_messages(full: bool) -> [ClientMessage; 28] {
    use ClientMessage as M;
    [
        M::CompanionCommand(CompanionCommand {
            seq: bound(u16::MAX, full),
            companion: bound(u32::MAX, full),
            command: if full {
                CompanionCommandKind::CancelStatus
            } else {
                CompanionCommandKind::Stance
            },
            stance: full.then_some(Stance::Rest),
            target: full.then_some(u32::MAX),
            status: full.then_some(u32::MAX),
        }),
        M::FamiliarFeed(FamiliarFeed {
            seq: bound(u16::MAX, full),
            at: Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            },
            serial: bound(u64::MAX, full),
        }),
        M::FamiliarSpeak(FamiliarSpeak {
            message: bound(u32::MAX, full),
        }),
        M::FamiliarLootFilter(FamiliarLootFilter {
            stackable: full,
            min_value: bound(u64::MAX, full),
            enabled: full,
        }),
        M::StallOpen(StallOpen {
            seq: bound(u16::MAX, full),
        }),
        M::StallAdd(StallAdd {
            seq: bound(u16::MAX, full),
            place: if full { 31 } else { 0 },
            at: Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            },
            serial: bound(u64::MAX, full),
            count: if full { 4294967295 } else { 1 },
            price: if full { u64::MAX } else { 1 },
        }),
        M::StallRemove(StallRemove {
            seq: bound(u16::MAX, full),
            place: if full { 31 } else { 0 },
        }),
        M::StallStart(StallStart {
            seq: bound(u16::MAX, full),
            title: text(64, full),
        }),
        M::StallClose(StallClose {}),
        M::StallBrowse(StallBrowse {
            seq: bound(u16::MAX, full),
            owner: bound(u32::MAX, full),
        }),
        M::StallBuy(StallBuy {
            seq: bound(u16::MAX, full),
            owner: bound(u32::MAX, full),
            place: if full { 31 } else { 0 },
            serial: bound(u64::MAX, full),
            count: if full { 4294967295 } else { 1 },
            price: if full { u64::MAX } else { 1 },
            to: full.then(|| Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            }),
        }),
        M::StallLeave(StallLeave {}),
        M::MallRequest(MallRequest {
            seq: bound(u16::MAX, full),
        }),
        M::MallBuy(MallBuy {
            seq: bound(u16::MAX, full),
            offer: bound(u32::MAX, full),
            price: bound(u64::MAX, full),
        }),
        M::MallClose(MallClose {}),
        M::FormChoose(FormChoose {
            seq: bound(u16::MAX, full),
            token: bound(u32::MAX, full),
            row: bound(u32::MAX, full),
        }),
        M::FormChoiceClose(FormChoiceClose {
            token: bound(u32::MAX, full),
            reason: FormChoiceCloseReason::Closed,
        }),
        M::FortuneDraw(FortuneDraw {
            seq: bound(u16::MAX, full),
            token: bound(u32::MAX, full),
            pick: if full { 31 } else { 0 },
        }),
        M::FortuneAccept(FortuneAccept {
            seq: bound(u16::MAX, full),
            token: bound(u32::MAX, full),
        }),
        M::FortuneClose(FortuneClose {
            token: bound(u32::MAX, full),
            reason: FortuneCloseReason::Closed,
        }),
        M::SealList(SealList {
            seq: bound(u16::MAX, full),
            mode: if full { SealMode::Unseal } else { SealMode::Seal },
            at: Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            },
            serial: bound(u64::MAX, full),
        }),
        M::SealCharacter(SealCharacter {
            seq: bound(u16::MAX, full),
            at: Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            },
            serial: bound(u64::MAX, full),
            character: bound(u64::MAX, full),
            name: text(32, full),
            code: text(32, full),
        }),
        M::UnsealCharacter(UnsealCharacter {
            seq: bound(u16::MAX, full),
            at: Pos {
                area: bound(u8::MAX, full),
                index: bound(u16::MAX, full),
            },
            serial: bound(u64::MAX, full),
            slot: if full { 15 } else { 0 },
        }),
        M::SealInfoRequest(SealInfoRequest {
            seq: bound(u16::MAX, full),
            serial: bound(u64::MAX, full),
        }),
        M::SaleBoardQuery(SaleBoardQuery {
            seq: bound(u16::MAX, full),
            kind: if full { SaleKind::Sell } else { SaleKind::Buy },
            page: bound(u16::MAX, full),
            open: !full,
        }),
        M::SaleBoardRegister(SaleBoardRegister {
            seq: bound(u16::MAX, full),
            kind: if full { SaleKind::Sell } else { SaleKind::Buy },
            title: text(64, full),
            memo: text(128, full),
            price: bound(u64::MAX, full),
        }),
        M::SaleBoardRemove(SaleBoardRemove {
            seq: bound(u16::MAX, full),
            kind: if full { SaleKind::Sell } else { SaleKind::Buy },
            post: bound(u32::MAX, full),
        }),
        M::SaleBoardTrade(SaleBoardTrade {
            seq: bound(u16::MAX, full),
            kind: if full { SaleKind::Sell } else { SaleKind::Buy },
            post: bound(u32::MAX, full),
            fee: bound(u64::MAX, full),
        }),
    ]
}

fn server_messages(full: bool) -> [ServerMessage; 27] {
    use ServerMessage as M;
    [
        M::FamiliarRecords(FamiliarRecords {
            full,
            records: vec![familiar_record(full); len(256, full)],
            removed: vec![u64::MAX; len(64, full)],
        }),
        M::CompanionInfo(CompanionInfo {
            id: bound(u32::MAX, full),
            role: if full {
                CompanionRole::Guard
            } else {
                CompanionRole::Familiar
            },
            kind: bound(u16::MAX, full),
            serial: full.then_some(u64::MAX),
            name: text(32, full),
            level: bound(u16::MAX, full),
            stance: if full { Stance::Rest } else { Stance::Assist },
            stances: vec![if full { Stance::Rest } else { Stance::Assist }; len(16, full)],
            hp: bound(u32::MAX, full),
            hp_max: bound(u32::MAX, full),
            mp: bound(u32::MAX, full),
            mp_max: bound(u32::MAX, full),
            satiety: full.then_some(10000),
            progress: full.then_some(10000),
            attack: bound(u32::MAX, full),
            defence: bound(u32::MAX, full),
            resists: vec![u16::MAX; len(8, full)],
            expires: full.then_some(u32::MAX),
            replaced: full,
        }),
        M::CompanionGone(CompanionGone {
            id: bound(u32::MAX, full),
            serial: full.then_some(u64::MAX),
            reason: if full {
                CompanionGoneReason::Other
            } else {
                CompanionGoneReason::Dismissed
            },
        }),
        M::CompanionVitals(CompanionVitals {
            id: bound(u32::MAX, full),
            hp: bound(u32::MAX, full),
            hp_max: bound(u32::MAX, full),
            mp: bound(u32::MAX, full),
            mp_max: bound(u32::MAX, full),
            satiety: full.then_some(10000),
        }),
        M::FamiliarProgress(FamiliarProgress {
            id: bound(u32::MAX, full),
            level: bound(u16::MAX, full),
            progress: if full { 10000 } else { 0 },
            change: if full { i64::MAX } else { i64::MIN },
            levelled: full,
            attack: bound(u32::MAX, full),
            defence: bound(u32::MAX, full),
            resists: vec![u16::MAX; len(8, full)],
        }),
        M::CompanionCommandResult(CompanionCommandResult {
            seq: bound(u16::MAX, full),
            companion: full.then_some(u32::MAX),
            command: if full {
                CompanionCommandKind::CancelStatus
            } else {
                CompanionCommandKind::Stance
            },
            code: if full {
                CompanionCode::Other
            } else {
                CompanionCode::Ok
            },
            stance: full.then_some(Stance::Rest),
            detail: full.then(|| item_detail(full)),
        }),
        M::CompanionStanceChanged(CompanionStanceChanged {
            id: bound(u32::MAX, full),
            stance: if full { Stance::Rest } else { Stance::Assist },
            reason: if full {
                CompanionStanceReason::Owner
            } else {
                CompanionStanceReason::Rule
            },
        }),
        M::CompanionTarget(CompanionTarget {
            id: bound(u32::MAX, full),
            target: full.then_some(u32::MAX),
        }),
        M::FamiliarFeedResult(FamiliarFeedResult {
            seq: bound(u16::MAX, full),
            code: if full { ItemCode::Ok } else { ItemCode::Unavailable },
            gain: if full { 10000 } else { 0 },
            satiety: if full { 10000 } else { 0 },
            detail: full.then(|| item_detail(full)),
        }),
        M::CompanionSpeech(CompanionSpeech {
            id: bound(u32::MAX, full),
            message: bound(u32::MAX, full),
            owner: text(32, full),
        }),
        M::StallPlaces(StallPlaces {
            state: if full { StallState::Open } else { StallState::None },
            places: vec![stall_own_place(full); len(32, full)],
        }),
        M::StallSign(StallSign {
            owner: bound(u32::MAX, full),
            open: full,
            style: bound(u8::MAX, full),
            title: text(64, full),
            board: vec![u32::MAX; len(16, full)],
        }),
        M::StallContents(StallContents {
            owner: bound(u32::MAX, full),
            open: full,
            code: if full { ItemCode::Other } else { ItemCode::Ok },
            title: text(64, full),
            places: vec![stall_place(full); len(32, full)],
        }),
        M::StallSold(StallSold {
            buyer: text(32, full),
            item: bound(u32::MAX, full),
            count: bound(u32::MAX, full),
            price: bound(u64::MAX, full),
            received: bound(u64::MAX, full),
        }),
        M::MallOpen(MallOpen {
            balance: bound(u64::MAX, full),
            offers: vec![mall_offer(full); len(1024, full)],
        }),
        M::MallBalance(MallBalance {
            balance: bound(u64::MAX, full),
        }),
        M::MallClosed(MallClosed {
            code: if full { ItemCode::Other } else { ItemCode::Ok },
            detail: full.then(|| item_detail(full)),
        }),
        M::FormChoiceOpen(FormChoiceOpen {
            token: bound(u32::MAX, full),
            list: bound(u16::MAX, full),
            skill: bound(u32::MAX, full),
            rows: vec![u32::MAX; len(256, full)],
        }),
        M::FormChoiceClose(FormChoiceClose {
            token: bound(u32::MAX, full),
            reason: if full {
                FormChoiceCloseReason::Replaced
            } else {
                FormChoiceCloseReason::Closed
            },
        }),
        M::FortuneOpen(FortuneOpen {
            npc: full.then_some(u32::MAX),
            token: bound(u32::MAX, full),
            cards: if full { 32 } else { 1 },
        }),
        M::FortuneCard(FortuneCard {
            token: bound(u32::MAX, full),
            fortune: bound(u16::MAX, full),
        }),
        M::FortuneClose(FortuneClose {
            token: bound(u32::MAX, full),
            reason: if full {
                FortuneCloseReason::Replaced
            } else {
                FortuneCloseReason::Closed
            },
        }),
        M::ItemShowcase(ItemShowcase {
            item: bound(u32::MAX, full),
            durability: full.then_some(u32::MAX),
            delay: if full { 60.0 } else { 0.0 },
            text: full.then(|| item_detail(full)),
        }),
        M::SealCandidates(SealCandidates {
            mode: if full { SealMode::Unseal } else { SealMode::Seal },
            serial: bound(u64::MAX, full),
            slots: vec![seal_candidate(full); len(16, full)],
        }),
        M::SealInfo(SealInfo {
            serial: bound(u64::MAX, full),
            character: char_summary(full),
            stats: vec![
                StatValue {
                    id: u16::MAX,
                    value: if full { i32::MAX } else { i32::MIN }
                };
                len(16, full)
            ],
            free_stat_points: bound(u16::MAX, full),
            free_skill_points: bound(u16::MAX, full),
            pages: vec![seal_skill_page(full); len(15, full)],
            money: bound(u64::MAX, full),
            places: vec![seal_place(full); len(128, full)],
        }),
        M::SealRecords(SealRecords {
            full,
            records: vec![seal_record(full); len(256, full)],
            removed: vec![u64::MAX; len(64, full)],
        }),
        M::SaleBoardList(SaleBoardList {
            kind: if full { SaleKind::Sell } else { SaleKind::Buy },
            page: if full { u16::MAX - 1 } else { 0 },
            pages: if full { 65535 } else { 1 },
            total: bound(u16::MAX, full),
            posts: vec![sale_post(full); len(32, full)],
            open: full,
            npc: full.then_some(u32::MAX),
        }),
    ]
}

#[test]
fn t_msg_01_64_68_73_77_m13_round_trips_at_bounds() {
    for full in [false, true] {
        let client = client_messages(full);
        let server = server_messages(full);
        assert_eq!(
            client.each_ref().map(ClientMessage::id).as_slice(),
            ClientMessage::IDS
                .iter()
                .copied()
                .filter(|&id| is_m13(id))
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            server.each_ref().map(ServerMessage::id).as_slice(),
            ServerMessage::IDS
                .iter()
                .copied()
                .filter(|&id| is_m13(id))
                .collect::<Vec<_>>(),
        );
        for message in client {
            let id = message.id();
            let mut body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len(), "{id:#06x}");
            assert_eq!(ClientMessage::decode(id, &body, 0).unwrap(), message);
            if let Some((_, truncated)) = body.split_last() {
                assert!(ClientMessage::decode(id, truncated, 0).is_err(), "{id:#06x}");
            }
            body.push(0);
            assert!(ClientMessage::decode(id, &body, 0).is_err(), "{id:#06x}");
        }
        for message in server {
            let id = message.id();
            let mut body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len(), "{id:#06x}");
            assert_eq!(ServerMessage::decode(id, &body, 0).unwrap(), message);
            assert!(
                ServerMessage::decode(id, &body[..body.len() - 1], 0).is_err(),
                "{id:#06x}"
            );
            body.push(0);
            assert!(ServerMessage::decode(id, &body, 0).is_err(), "{id:#06x}");
        }
    }
}

#[test]
fn m13_nested_options_can_be_absent_in_nonempty_lists() {
    for message in [
        ServerMessage::MallOpen(MallOpen {
            balance: 0,
            offers: vec![mall_offer(false), mall_offer(true)],
        }),
        ServerMessage::SealCandidates(SealCandidates {
            mode: SealMode::Seal,
            serial: 5,
            slots: vec![
                seal_candidate(false),
                SealCandidate {
                    slot: 1,
                    ..seal_candidate(true)
                },
            ],
        }),
        ServerMessage::StallContents(StallContents {
            owner: 1,
            open: true,
            code: ItemCode::Ok,
            title: "Items".into(),
            places: vec![stall_place(false), stall_place(true)],
        }),
    ] {
        assert_eq!(
            ServerMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap(),
            message
        );
    }
}

#[test]
fn t_msg_04_65_68_69_73_74_77_78_m13_states_and_classes() {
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
    for message in client_messages(false) {
        assert_eq!(message.states(), &[InWorld]);
        assert!(message.reliable());
        assert_eq!(message.since(), 0);
        let class = match message {
            ClientMessage::CompanionCommand(_) => MessageClass::Combat,
            ClientMessage::FamiliarSpeak(_) => MessageClass::Chat,
            ClientMessage::FamiliarLootFilter(_) => MessageClass::Other,
            _ => MessageClass::Items,
        };
        assert_eq!(message.class(), class);
        for state in states {
            for left_world in [false, true] {
                let expected = match state {
                    InWorld => StateCheck::Accept,
                    Entering | ZoneLoading => StateCheck::DropAndCount,
                    CharacterSelect if left_world => StateCheck::DropAndCount,
                    _ => StateCheck::ProtocolError,
                };
                assert_eq!(check_client_state(message.id(), state, left_world), expected);
            }
        }
    }
    for message in server_messages(false) {
        assert_eq!(message.states(), &[InWorld, Entering, ZoneLoading]);
        assert_eq!(message.class(), MessageClass::Other);
        assert!(message.reliable());
        assert_eq!(message.since(), 0);
    }
}

#[test]
fn t_msg_64_68_73_77_m13_protocol_error_bounds() {
    let seed = |name: &str| {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fuzz/corpus/message_decode")
                .join(name),
        )
        .unwrap()
    };
    use WireError::{InvalidField, UnknownEnum};

    let invalid_client_fields: &[(&str, usize, &[u8], &str)] = &[
        ("m13_0f02_stall_add", 2, &[32], "place"),
        ("m13_0f02_stall_add", 14, &[0; 4], "count"),
        ("m13_0f02_stall_add", 18, &[0; 8], "price"),
        ("m13_0f03_stall_remove", 2, &[32], "place"),
        ("m13_0f0a_stall_buy", 6, &[32], "place"),
        ("m13_0f0a_stall_buy", 15, &[0; 4], "count"),
        ("m13_0f0a_stall_buy", 19, &[0; 8], "price"),
        ("m13_1003_form_choice_close", 4, &[1], "reason"),
        ("m13_1003_form_choice_close", 4, &[2], "reason"),
        ("m13_1003_form_choice_close", 4, &[3], "reason"),
        ("m13_1011_fortune_draw", 6, &[32], "pick"),
        ("m13_1014_fortune_close", 4, &[1], "reason"),
        ("m13_1014_fortune_close", 4, &[2], "reason"),
        ("m13_1014_fortune_close", 4, &[3], "reason"),
        ("m13_1014_fortune_close", 4, &[4], "reason"),
        ("m13_1043_unseal_character", 13, &[16], "slot"),
    ];
    let invalid_server_fields: &[(&str, usize, &[u8], &str)] = &[
        ("m13_0f09_stall_contents", 11, &[32], "place"),
        ("m13_1010_fortune_open", 9, &[0], "cards"),
        ("m13_1010_fortune_open", 9, &[33], "cards"),
        ("m13_1020_item_showcase", 9, &(-0.1f32).to_le_bytes(), "delay"),
        ("m13_1020_item_showcase", 9, &60.1f32.to_le_bytes(), "delay"),
        ("m13_1102_sale_board_list", 1, &[1, 0], "page"),
        ("m13_1102_sale_board_list", 3, &[0, 0], "pages"),
    ];
    for (cases, client) in [(invalid_client_fields, true), (invalid_server_fields, false)] {
        for &(name, offset, invalid, field) in cases {
            let mut bytes = seed(name);
            let id = u16::from_le_bytes([bytes[0], bytes[1]]);
            let body = &mut bytes[4..];
            body[offset..offset + invalid.len()].copy_from_slice(invalid);
            let error = if client {
                ClientMessage::decode(id, body, 0).unwrap_err()
            } else {
                ServerMessage::decode(id, body, 0).unwrap_err()
            };
            assert!(
                matches!(error.reason, InvalidField { field: actual, .. } if actual == field),
                "{name}: {error}"
            );
        }
    }
    for (name, offset, ty) in [
        ("m13_0906_companion_command", 7 + 1, "Stance"),
        ("m13_0906_companion_command", 6, "CompanionCommandKind"),
        ("m13_1003_form_choice_close", 4, "FormChoiceCloseReason"),
        ("m13_1014_fortune_close", 4, "FortuneCloseReason"),
        ("m13_1040_seal_list", 2, "SealMode"),
        ("m13_1101_sale_board_query", 2, "SaleKind"),
        ("m13_1103_sale_board_register", 2, "SaleKind"),
        ("m13_1104_sale_board_remove", 2, "SaleKind"),
        ("m13_1105_sale_board_trade", 2, "SaleKind"),
    ] {
        let mut bytes = seed(name);
        let id = u16::from_le_bytes([bytes[0], bytes[1]]);
        bytes[4 + offset] = u8::MAX;
        assert_eq!(
            ClientMessage::decode(id, &bytes[4..], 0).unwrap_err().reason,
            UnknownEnum { name: ty, value: 255 }
        );
    }
    let mut list = seed("m13_1102_sale_board_list");
    list[11..13].copy_from_slice(&33u16.to_le_bytes());
    assert!(ServerMessage::decode(0x1102, &list[4..], 0).is_err());
    let mut mall = seed("m13_0f21_mall_open");
    mall[12..14].copy_from_slice(&1025u16.to_le_bytes());
    assert!(ServerMessage::decode(0x0f21, &mall[4..], 0).is_err());

    for client in [
        ClientMessage::FormChoiceClose(FormChoiceClose {
            token: 7,
            reason: FormChoiceCloseReason::Dead,
        }),
        ClientMessage::FortuneClose(FortuneClose {
            token: 7,
            reason: FortuneCloseReason::TooFar,
        }),
        ClientMessage::StallBuy(StallBuy {
            seq: 7,
            owner: 2,
            place: 0,
            serial: 1,
            count: 1,
            price: 0,
            to: None,
        }),
        ClientMessage::SaleBoardRegister(SaleBoardRegister {
            seq: 7,
            kind: SaleKind::Buy,
            title: "é".repeat(33),
            memo: String::new(),
            price: 0,
        }),
    ] {
        assert!(client.encode(0).is_err());
    }
}

#[test]
fn m13_fuzz_seeds_decode_and_cover_each_id() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/message_decode");
    let mut ids = Vec::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        let name = file.file_name();
        if !name.to_string_lossy().starts_with("m13_") {
            continue;
        }
        let bytes = std::fs::read(file.path()).unwrap();
        let [id_lo, id_hi, 0, 0, body @ ..] = bytes.as_slice() else {
            panic!("invalid seed header: {name:?}");
        };
        let id = u16::from_le_bytes([*id_lo, *id_hi]);
        assert!(name.to_string_lossy().starts_with(&format!("m13_{id:04x}_")));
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
        .filter(|&id| is_m13(id))
        .collect();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(ids, expected);
}
