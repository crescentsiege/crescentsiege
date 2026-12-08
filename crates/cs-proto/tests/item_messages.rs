use cs_proto::*;
use proptest::prelude::*;

#[derive(Clone, Copy)]
struct Sample {
    small: u8,
    seq: u16,
    number: u32,
    money: u64,
    tax: i16,
    prop: i32,
    point: [f32; 3],
    length: u16,
    present: bool,
}

impl Sample {
    const MIN: Self = Self {
        small: 0,
        seq: 0,
        number: 0,
        money: 0,
        tax: i16::MIN,
        prop: i32::MIN,
        point: [-1_000_000.0; 3],
        length: 0,
        present: false,
    };
    const MAX: Self = Self {
        small: u8::MAX,
        seq: u16::MAX,
        number: u32::MAX,
        money: u64::MAX,
        tax: i16::MAX,
        prop: i32::MAX,
        point: [1_000_000.0; 3],
        length: 1024,
        present: true,
    };

    fn len(self, bound: u16) -> usize {
        usize::from(self.length.min(bound))
    }

    fn pos(self) -> Pos {
        Pos {
            area: self.small,
            index: self.seq,
        }
    }

    fn instance(self) -> ItemInst {
        ItemInst {
            serial: self.money,
            item: self.number,
            count: self.number,
            durability: self.number,
            state: self.small,
            expires: self.present.then_some(self.money),
            props: vec![
                ItemProp {
                    id: self.seq,
                    value: self.prop,
                };
                self.len(8)
            ],
        }
    }

    fn detail(self) -> Detail {
        self.present.then(|| ItemDetail {
            text: "x".repeat(self.len(128)),
            args: vec!["á".repeat(self.len(32)); self.len(8)],
        })
    }

    fn clients(self) -> [ClientMessage; 20] {
        use ClientMessage as C;

        [
            C::ItemMove(ItemMove {
                seq: self.seq,
                from: self.pos(),
                to: Pos {
                    area: self.small.wrapping_add(1),
                    index: self.seq,
                },
                serial: self.money,
                count: self.number,
            }),
            C::ItemDestroy(ItemDestroy {
                seq: self.seq,
                at: self.pos(),
                serial: self.money,
                count: self.number,
            }),
            C::ItemUse(ItemUse {
                seq: self.seq,
                at: self.pos(),
                serial: self.money,
                target: self.present.then_some(self.number),
                point: self.present.then_some(self.point),
                status: self.present.then_some(self.number),
            }),
            C::ItemDrop(ItemDrop {
                seq: self.seq,
                at: self.pos(),
                serial: self.money,
                count: self.number,
            }),
            C::MoneyMove(MoneyMove {
                seq: self.seq,
                from: MoneyPlace::Carried,
                to: MoneyPlace::Storage,
                amount: self.money.max(1),
            }),
            C::InventoryRequest(InventoryRequest {}),
            C::LootOpen(LootOpen { bundle: self.number }),
            C::LootTake(LootTake {
                seq: self.seq,
                bundle: self.number,
                index: self.present.then_some(self.small),
            }),
            C::NpcMenuChoice(NpcMenuChoice {
                npc: self.number,
                menu: self.seq,
                choice: self.small,
            }),
            C::ShopBuy(ShopBuy {
                seq: self.seq,
                npc: self.number,
                shop: self.number,
                item: self.number,
                count: self.number,
                to: self.present.then(|| self.pos()),
                price: self.money,
                page: self.small,
                place: self.small,
            }),
            C::ShopSell(ShopSell {
                seq: self.seq,
                npc: self.number,
                at: self.pos(),
                serial: self.money,
                count: self.number,
                price: self.money,
            }),
            C::Repair(Repair {
                seq: self.seq,
                npc: self.number,
                at: self.pos(),
                serial: self.money,
                price: self.money,
            }),
            C::NpcWindowClose(NpcWindowClose {
                npc: self.number,
                window: NpcWindow::SaleBoard,
                code: None,
                detail: None,
            }),
            C::TradeAsk(TradeAsk { target: self.number }),
            C::TradeAnswer(TradeAnswer { accept: self.present }),
            C::TradeOffer(TradeOffer {
                seq: self.seq,
                at: self.pos(),
                serial: self.money,
                count: self.number,
            }),
            C::TradeDecide(TradeDecide {}),
            C::TradeCancel(TradeCancel {}),
            C::ServiceRequest(ServiceRequest {
                seq: self.seq,
                npc: self.number,
                service: self.seq,
                action: ServiceAction::Perform,
                inputs: vec![
                    ServiceInput {
                        role: self.small.min(15),
                        pos: self.pos(),
                        serial: self.money,
                        count: self.number,
                    };
                    self.len(16)
                ],
                text: self.present.then(|| "é".repeat(self.len(32))),
            }),
            C::SpendStatPoint(SpendStatPoint {
                seq: self.seq,
                stat: self.seq,
                points: self.seq.max(1),
            }),
        ]
    }

    fn servers(self) -> [ServerMessage; 18] {
        use ServerMessage as S;

        let slot = ItemSlot {
            pos: self.pos(),
            inst: self.instance(),
        };
        let areas = vec![
            AreaSize {
                area: self.small,
                size: self.seq
            };
            self.len(16)
        ];
        let code = if self.present {
            ItemCode::Ok
        } else {
            ItemCode::Stale
        };
        let name = "名".repeat(self.len(10)) + &"a".repeat(self.len(32) % 3);
        [
            S::Inventory(Inventory {
                money: self.money,
                weight: self.number,
                capacity: self.number,
                areas: areas.clone(),
                slots: vec![slot.clone(); self.len(1024)],
            }),
            S::InventoryUpdate(InventoryUpdate {
                reason: InventoryReason::Seal,
                changes: vec![
                    SlotChange {
                        pos: self.pos(),
                        inst: self.present.then(|| self.instance())
                    };
                    self.len(64)
                ],
                money: self.present.then_some(self.money),
                weight: self.present.then_some(InventoryWeight {
                    weight: self.number,
                    capacity: self.number,
                }),
                areas: self.present.then_some(areas),
                notice: self.detail(),
            }),
            S::ItemResult(ItemResult {
                seq: self.seq,
                code,
                detail: self.detail(),
            }),
            S::LootAvailable(LootAvailable {
                bundle: self.number,
                corpse: self.present.then_some(self.number),
            }),
            S::LootContents(LootContents {
                bundle: self.number,
                money: self.money,
                entries: (0..self.len(16))
                    .map(|index| LootEntry {
                        index: index as u8,
                        item: self.number,
                        count: self.number,
                    })
                    .collect(),
            }),
            S::LootClosed(LootClosed {
                bundle: self.number,
                reason: LootCloseReason::NotAllowed,
            }),
            S::LootNotice(LootNotice {
                taker: name.clone(),
                receiver: name.clone(),
                item: self.number,
                count: self.money,
            }),
            S::NpcMenu(NpcMenu {
                npc: self.number,
                menu: self.seq,
                mall_shown: self.present.then_some(self.small != 0),
            }),
            S::ShopOpen(ShopOpen {
                npc: self.number,
                shop: self.number,
                currency: self.small,
                tax_percent: self.tax,
                entries: (0..self.len(1024))
                    .map(|i| ShopEntry {
                        item: self.number,
                        page: (i / 64) as u8,
                        place: (i % 64) as u8,
                        price: self.money,
                        stock: self.present.then_some(self.number),
                    })
                    .collect(),
                grant: self.present.then_some(ShopGrant {
                    state: self.small,
                    lifetime: self.number,
                }),
                pages: if self.length == 0 { 1 } else { 32 },
                page_size: if self.length == 0 { 1 } else { 64 },
            }),
            S::RepairOpen(RepairOpen {
                npc: self.number,
                price_percent: self.seq,
            }),
            S::NpcWindowClose(NpcWindowClose {
                npc: self.number,
                window: NpcWindow::SaleBoard,
                code: self.present.then_some(ItemCode::TooFar),
                detail: self.detail(),
            }),
            S::StorageOpen(StorageOpen {
                npc: self.number,
                area: self.small,
                size: self.seq,
                pages: self.small,
                money: self.money,
                slots: vec![slot; self.len(1024)],
            }),
            S::TradeAsked(TradeAsked {
                from: self.number,
                name: name.clone(),
            }),
            S::TradeState(TradeState {
                state: if self.present {
                    TradePhase::Open
                } else {
                    TradePhase::None
                },
                partner: self.present.then_some(TradePartner {
                    id: self.number,
                    name,
                }),
                decided_self: self.present,
                decided_partner: self.present,
                reason: (!self.present).then_some(TradeReason::Declined),
                detail: self.detail(),
            }),
            S::TradeOffers(TradeOffers {
                side: TradeSide::Partner,
                items: (0..self.len(16))
                    .map(|index| TradeEntry {
                        index: index as u8,
                        inst: self.instance(),
                    })
                    .collect(),
                money: self.money,
            }),
            S::ServiceOpen(ServiceOpen {
                npc: self.number,
                service: self.seq,
            }),
            S::ServiceResult(ServiceResult {
                seq: self.seq,
                service: self.seq,
                action: ServiceAction::Perform,
                code,
                outcome: if self.present { self.small.max(1) } else { 0 },
                result: self.present.then(|| ServiceItem {
                    pos: Some(self.pos()),
                    inst: self.instance(),
                }),
                detail: self.detail(),
            }),
            S::ServiceEffect(ServiceEffect {
                npc: self.number,
                effect: self.number,
            }),
        ]
    }
}

fn round_trip(sample: Sample) -> Result<(), TestCaseError> {
    for message in sample.clients() {
        let body = message.encode(0)?;
        prop_assert!(body.len() <= message.max_body_len());
        prop_assert_eq!(ClientMessage::decode(message.id(), &body, 0)?, message);
    }
    for message in sample.servers() {
        let body = message.encode(0)?;
        prop_assert!(body.len() <= message.max_body_len());
        prop_assert_eq!(ServerMessage::decode(message.id(), &body, 0)?, message);
    }
    Ok(())
}

proptest! {
    #[test]
    fn t_msg_01_item_messages_round_trip_random_payloads(
        (small, seq, number, money, tax, prop) in any::<(u8, u16, u32, u64, i16, i32)>(),
        point in prop::array::uniform3(-1_000_000.0_f32..=1_000_000.0_f32),
        length in 1_u16..48,
        present in any::<bool>(),
    ) {
        round_trip(Sample { small, seq, number, money, tax, prop, point, length, present })?;
    }
}

#[test]
fn t_msg_11_item_messages_round_trip_at_bounds_and_reject_truncation() {
    round_trip(Sample::MIN).unwrap();
    round_trip(Sample::MAX).unwrap();
    round_trip(Sample {
        present: true,
        ..Sample::MIN
    })
    .unwrap();

    for message in Sample::MAX.clients() {
        let mut body = message.encode(0).unwrap();
        let id = message.id();
        if !body.is_empty() {
            assert!(ClientMessage::decode(id, &body[..body.len() - 1], 0).is_err());
        }
        body.push(0);
        assert!(matches!(
            ClientMessage::decode(id, &body, 0).unwrap_err().reason,
            WireError::TrailingBytes { .. }
        ));
    }
    for message in Sample::MAX.servers() {
        let mut body = message.encode(0).unwrap();
        let id = message.id();
        assert!(ServerMessage::decode(id, &body[..body.len() - 1], 0).is_err());
        body.push(0);
        assert!(matches!(
            ServerMessage::decode(id, &body, 0).unwrap_err().reason,
            WireError::TrailingBytes { .. }
        ));
    }
}

#[test]
fn t_msg_02_04_11_item_catalogue_directions_states_and_classes() {
    use SessionState::*;

    let client_ids = [
        0x0703, 0x0704, 0x0705, 0x0706, 0x0708, 0x0709, 0x0711, 0x0713, 0x0721, 0x0723, 0x0724, 0x0726,
        0x0727, 0x0740, 0x0742, 0x0744, 0x0746, 0x0747, 0x0751, 0x0760,
    ];
    let server_ids = [
        0x0701, 0x0702, 0x0707, 0x0710, 0x0712, 0x0714, 0x0715, 0x0720, 0x0722, 0x0725, 0x0727, 0x0730,
        0x0741, 0x0743, 0x0745, 0x0750, 0x0752, 0x0753,
    ];
    assert_eq!(Sample::MIN.clients().map(|message| message.id()), client_ids);
    assert_eq!(Sample::MIN.servers().map(|message| message.id()), server_ids);
    for id in 0x0700..=0x07ff {
        let client = client_message_info(id);
        let server = server_message_info(id);
        assert_eq!(client.is_some(), client_ids.contains(&id));
        assert_eq!(server.is_some(), server_ids.contains(&id));
        if let Some(client) = client {
            assert_eq!(client.states, [InWorld]);
            assert!(client.reliable);
            assert_eq!(client.class, MessageClass::Items);
            assert_eq!(client.since, 0);
        } else {
            assert_eq!(
                ClientMessage::decode(id, &[], 0).unwrap_err().reason,
                WireError::UnknownMessage
            );
        }
        if let Some(server) = server {
            assert_eq!(server.states, [InWorld, Entering, ZoneLoading]);
            assert!(server.reliable);
            assert_eq!(server.class, MessageClass::Other);
            assert_eq!(server.since, 0);
        } else {
            assert_eq!(
                ServerMessage::decode(id, &[], 0).unwrap_err().reason,
                WireError::UnknownMessage
            );
        }
        for state in [
            Hello,
            Login,
            ServerSelect,
            Ticket,
            CharacterSelect,
            Entering,
            InWorld,
            ZoneLoading,
        ] {
            for left_world in [false, true] {
                let expected = match (client, state, left_world) {
                    (Some(_), InWorld, _) => StateCheck::Accept,
                    (Some(_), Entering | ZoneLoading, _) | (Some(_), CharacterSelect, true) => {
                        StateCheck::DropAndCount
                    }
                    _ => StateCheck::ProtocolError,
                };
                assert_eq!(
                    check_client_state(id, state, left_world),
                    expected,
                    "{id:#06x} in {state:?}"
                );
            }
        }
    }
    // Both enum accessors use the same directional metadata as the pre-decode table.
    assert!(Sample::MIN.clients().iter().all(|msg| msg.states() == [InWorld]));
    assert!(
        Sample::MIN
            .servers()
            .iter()
            .all(|msg| msg.states() == [InWorld, Entering, ZoneLoading])
    );
}

#[test]
fn t_msg_11_item_decoder_rejects_every_oversize_list_and_text() {
    // Offsets assume preceding lists and optional fields are empty unless set below.
    for (id, server, offset, max, prefix) in [
        (0x0701, true, 16, 16, &[][..]),           // Inventory.areas
        (0x0701, true, 18, 1024, &[]),             // Inventory.slots
        (0x0701, true, 45, 8, &[(18, 1)]),         // ItemInst.props
        (0x0702, true, 1, 64, &[]),                // InventoryUpdate.changes
        (0x0702, true, 6, 16, &[(5, 1)]),          // InventoryUpdate.areas
        (0x0702, true, 7, 128, &[(6, 1)]),         // ItemDetail.text
        (0x0702, true, 9, 8, &[(6, 1)]),           // ItemDetail.args
        (0x0702, true, 11, 64, &[(6, 1), (9, 1)]), // ItemDetail.args[0]
        (0x0712, true, 12, 16, &[]),               // LootContents.entries
        (0x0715, true, 0, 32, &[]),                // LootNotice.taker
        (0x0715, true, 2, 32, &[]),                // LootNotice.receiver
        (0x0722, true, 11, 1024, &[]),             // ShopOpen.entries
        (0x0730, true, 16, 1024, &[]),             // StorageOpen.slots
        (0x0741, true, 4, 32, &[]),                // TradeAsked.name
        (0x0743, true, 6, 32, &[(1, 1)]),          // TradePartner.name
        (0x0745, true, 1, 16, &[]),                // TradeOffers.items
        (0x0751, false, 9, 16, &[]),               // ServiceRequest.inputs
        (0x0751, false, 12, 64, &[(11, 1)]),       // ServiceRequest.text
    ] {
        let mut body = vec![0; offset + 2];
        for &(offset, value) in prefix {
            body[offset] = value;
        }
        let actual = max + 1;
        body[offset..].copy_from_slice(&u16::try_from(actual).unwrap().to_le_bytes());
        let allocations = allocation_counter::measure(|| {
            let reason = if server {
                ServerMessage::decode(id, &body, 0).unwrap_err().reason
            } else {
                ClientMessage::decode(id, &body, 0).unwrap_err().reason
            };
            assert_eq!(
                reason,
                WireError::Bound { actual, max },
                "{id:#06x} at byte {offset}"
            );
        });
        assert_eq!(allocations.count_total, 0);
    }

    let props = vec![ItemProp { id: 0, value: 0 }; 9];
    let inst = ItemInst {
        props,
        ..Sample::MIN.instance()
    };
    let message = ServerMessage::Inventory(Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![ItemSlot {
            pos: Sample::MIN.pos(),
            inst,
        }],
    });
    assert_eq!(
        message.encode(0).unwrap_err().reason,
        WireError::Bound { actual: 9, max: 8 }
    );
}

#[test]
fn t_msg_11_money_stat_service_and_shop_numeric_bounds() {
    let mut body = vec![0; 12];
    body[3] = MoneyPlace::Storage as u8;
    assert_invalid_field(
        ClientMessage::decode(0x0708, &body, 0).unwrap_err().reason,
        "amount",
    );
    body[4..].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(ClientMessage::decode(0x0708, &body, 0).is_ok());
    body[2] = MoneyPlace::Storage as u8;
    assert_invalid_field(
        ClientMessage::decode(0x0708, &body, 0).unwrap_err().reason,
        "from/to",
    );
    let equal_ends = ClientMessage::MoneyMove(MoneyMove {
        seq: 0,
        from: MoneyPlace::Trade,
        to: MoneyPlace::Trade,
        amount: 1,
    });
    assert_invalid_field(equal_ends.encode(0).unwrap_err().reason, "from/to");
    assert_invalid_field(
        ClientMessage::decode(0x0760, &[0; 6], 0).unwrap_err().reason,
        "points",
    );

    let mut request = vec![0; 28];
    request[9] = 1; // One input.
    request[11] = 15;
    assert!(ClientMessage::decode(0x0751, &request, 0).is_ok());
    request[11] = 16;
    assert_invalid_field(
        ClientMessage::decode(0x0751, &request, 0).unwrap_err().reason,
        "role",
    );

    let mut shop = vec![0; 16];
    shop[14] = 1;
    shop[15] = 64;
    assert!(ServerMessage::decode(0x0722, &shop, 0).is_ok());
    shop[14] = 33;
    assert_invalid_field(
        ServerMessage::decode(0x0722, &shop, 0).unwrap_err().reason,
        "pages",
    );
    shop[14] = 32;
    shop[15] = 65;
    assert_invalid_field(
        ServerMessage::decode(0x0722, &shop, 0).unwrap_err().reason,
        "page_size",
    );

    let mut result = [0, 0, 0, 0, 0, ItemCode::Dead as u8, 0, 0, 0];
    assert!(ServerMessage::decode(0x0752, &result, 0).is_ok());
    result[6] = 1;
    assert_invalid_field(
        ServerMessage::decode(0x0752, &result, 0).unwrap_err().reason,
        "outcome",
    );
}

fn assert_invalid_field(reason: WireError, expected: &'static str) {
    assert!(
        matches!(reason, WireError::InvalidField { field, .. } if field == expected),
        "{reason:?}"
    );
}

#[test]
fn t_msg_11_15_item_use_checks_optional_aim_and_preserves_status() {
    let use_item = ItemUse {
        seq: u16::MAX,
        at: Sample::MAX.pos(),
        serial: u64::MAX,
        target: None,
        point: Some([-1_000_000.0, 0.0, 1_000_000.0]),
        status: Some(0x0403_0201),
    };
    let id = 0x0705;
    let bytes = ClientMessage::ItemUse(use_item.clone()).encode(0).unwrap();
    assert_eq!(&bytes[27..], &[1, 1, 2, 3, 4]);
    assert_eq!(&bytes[13..15], &[0, 1]);
    for coordinate in [
        -1_000_001.0_f32,
        1_000_001.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        for axis in 0..3 {
            let mut body = bytes.clone();
            let offset = 15 + 4 * axis;
            body[offset..offset + 4].copy_from_slice(&coordinate.to_le_bytes());
            let mut point = [0.0; 3];
            point[axis] = coordinate;
            let invalid = ClientMessage::ItemUse(ItemUse {
                point: Some(point),
                ..use_item.clone()
            });
            for reason in [
                ClientMessage::decode(id, &body, 0).unwrap_err().reason,
                invalid.encode(0).unwrap_err().reason,
            ] {
                if coordinate.is_finite() {
                    assert_invalid_field(reason, "point");
                } else {
                    assert_eq!(reason, WireError::NonFinite);
                }
            }
        }
    }
    let mut invalid_tag = bytes;
    invalid_tag[14] = 2;
    assert_eq!(
        ClientMessage::decode(id, &invalid_tag, 0).unwrap_err().reason,
        WireError::InvalidOption(2)
    );

    // A stale position is a valid wire value, even outside all profile area and slot ranges.
    assert_eq!(&invalid_tag[2..5], &[255, 255, 255]);
    assert!(
        ClientMessage::ItemUse(ItemUse {
            point: None,
            ..use_item
        })
        .encode(0)
        .is_ok()
    );
}

#[test]
fn isv_090_item_codes_use_catalogue_discriminants() {
    let codes = [
        ItemCode::Ok,
        ItemCode::Stale,
        ItemCode::Busy,
        ItemCode::NotAllowed,
        ItemCode::Requirements,
        ItemCode::TooHeavy,
        ItemCode::NoSpace,
        ItemCode::StackLimit,
        ItemCode::NotEnoughMoney,
        ItemCode::MoneyLimit,
        ItemCode::TooFar,
        ItemCode::Dead,
        ItemCode::Trading,
        ItemCode::Cooldown,
        ItemCode::WrongState,
        ItemCode::NoTarget,
        ItemCode::PriceChanged,
        ItemCode::Declined,
        ItemCode::Failed,
        ItemCode::Unavailable,
        ItemCode::Other,
    ];
    for (wire, code) in codes.into_iter().enumerate() {
        let result = ServerMessage::ItemResult(ItemResult {
            seq: 0x0201,
            code,
            detail: None,
        });
        let body = [1, 2, wire as u8, 0];
        assert_eq!(result.encode(0).unwrap(), body);
        assert_eq!(ServerMessage::decode(0x0707, &body, 0).unwrap(), result);
    }
    for (id, body, name, value) in [
        (0x0707, &[0, 0, 21, 0][..], "ItemCode", 21),
        (0x0702, &[26][..], "InventoryReason", 26),
        (0x0727, &[0, 0, 0, 0, 10, 0, 0][..], "NpcWindow", 10),
    ] {
        assert_eq!(
            ServerMessage::decode(id, body, 0).unwrap_err().reason,
            WireError::UnknownEnum { name, value }
        );
    }
}

#[test]
fn t_msg_04_13_dead_item_requests_continue_drop_or_get_their_reply() {
    use DeadItemRequest::*;
    use ServerMessage as S;
    let sample = Sample {
        seq: 0x1234,
        number: 42,
        small: 1,
        ..Sample::MIN
    };
    let bag = |area| matches!(area, 1 | 2);
    let reply = |message| Reply(Box::new(message));
    let dead = reply(S::ItemResult(ItemResult {
        seq: sample.seq,
        code: ItemCode::Dead,
        detail: None,
    }));
    let expected = [
        dead.clone(),
        dead.clone(),
        dead.clone(),
        dead.clone(),
        dead.clone(),
        Continue,
        reply(S::LootClosed(LootClosed {
            bundle: sample.number,
            reason: LootCloseReason::NotAllowed,
        })),
        dead.clone(),
        reply(S::NpcWindowClose(NpcWindowClose {
            npc: sample.number,
            window: NpcWindow::Menu,
            code: Some(ItemCode::Dead),
            detail: None,
        })),
        dead.clone(),
        dead.clone(),
        dead.clone(),
        Continue,
        reply(S::TradeState(TradeState {
            state: TradePhase::None,
            partner: None,
            decided_self: false,
            decided_partner: false,
            reason: Some(TradeReason::NotAllowed),
            detail: None,
        })),
        Drop,
        dead.clone(),
        Drop,
        Continue,
        reply(S::ServiceResult(ServiceResult {
            seq: sample.seq,
            service: sample.seq,
            action: ServiceAction::Perform,
            code: ItemCode::Dead,
            outcome: 0,
            result: None,
            detail: None,
        })),
        dead,
    ];
    for (request, expected) in sample.clients().into_iter().zip(expected) {
        assert_eq!(
            check_dead_item_request(&request, |area| area == 1, false),
            Some(expected.clone()),
            "{request:?}"
        );
        if let Reply(reply) = expected {
            assert_eq!(
                ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
                *reply
            );
        }
        if matches!(request, ClientMessage::ItemMove(_) | ClientMessage::ItemUse(_)) {
            assert_eq!(check_dead_item_request(&request, bag, true), Some(Continue));
        }
    }
    assert_eq!(
        check_dead_item_request(&ClientMessage::AttackStop(AttackStop {}), bag, true),
        None
    );
}

#[test]
fn feature_open_preview_encoding_and_bounds() {
    let message = ServerMessage::FeatureOpen(FeatureOpen {
        window: FeatureWindow::Preview,
        npc: Some(42),
        arg: 0,
    });
    let body = message.encode(0).unwrap();
    assert_eq!(message.id(), 0x1030);
    assert_eq!(body, [0, 1, 42, 0, 0, 0, 0]);
    assert_eq!(ServerMessage::decode(message.id(), &body, 0).unwrap(), message);
    for end in 0..body.len() {
        assert!(ServerMessage::decode(message.id(), &body[..end], 0).is_err());
    }
    let mut oversized = body;
    oversized.push(0);
    assert!(ServerMessage::decode(message.id(), &oversized, 0).is_err());
}

/// ISV-083, MSG-001 (Q-1615): `ServiceEffect` is 0x0753, server to client, in the world states,
/// reliable; its body is the NPC's `EntityId` then the effect id, each a little-endian `u32`.
/// The named fuzz seed decodes to it and re-encodes byte for byte; a short or long body fails.
#[test]
fn isv_083_service_effect_wire_shape_seed_and_bounds() {
    let message = ServerMessage::ServiceEffect(ServiceEffect { npc: 7, effect: 4242 });
    assert_eq!(message.id(), 0x0753);
    let body = message.encode(0).unwrap();
    assert_eq!(body, [7, 0, 0, 0, 0x92, 0x10, 0, 0]);
    assert_eq!(message.max_body_len(), 8);
    let info = server_message_info(0x0753).unwrap();
    assert_eq!(info.name, "ServiceEffect");
    assert!(info.reliable);
    assert!(info.states.contains(&SessionState::InWorld));
    assert!(client_message_info(0x0753).is_none());

    let seed = include_bytes!("../fuzz/corpus/message_decode/items_0753_service_effect");
    let [id_lo, id_hi, 0, 0, seed_body @ ..] = seed.as_slice() else {
        panic!("invalid seed header");
    };
    assert_eq!(u16::from_le_bytes([*id_lo, *id_hi]), 0x0753);
    assert_eq!(seed_body, body.as_slice());
    assert_eq!(ServerMessage::decode(0x0753, seed_body, 0).unwrap(), message);

    for end in 0..body.len() {
        assert!(ServerMessage::decode(0x0753, &body[..end], 0).is_err());
    }
    let mut oversized = body;
    oversized.push(0);
    assert!(matches!(
        ServerMessage::decode(0x0753, &oversized, 0).unwrap_err().reason,
        WireError::TrailingBytes { .. }
    ));
}
