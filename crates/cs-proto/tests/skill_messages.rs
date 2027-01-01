use cs_proto::*;
use proptest::prelude::*;

#[derive(Clone, Copy)]
struct Sample {
    present: bool,
    number: u32,
    short: u16,
    price: u64,
    point: [f32; 3],
    fraction: f32,
    len: usize,
}

impl Sample {
    const MIN: Self = Self {
        present: false,
        number: 0,
        short: 0,
        price: 0,
        point: [-1_000_000.0; 3],
        fraction: 0.0,
        len: 0,
    };

    const MAX: Self = Self {
        present: true,
        number: u32::MAX,
        short: u16::MAX,
        price: u64::MAX,
        point: [1_000_000.0; 3],
        fraction: 1.0,
        len: 256,
    };

    fn clients(self) -> [ClientMessage; 8] {
        let target = self.present.then_some(self.number);
        [
            ClientMessage::SkillCast(SkillCast {
                seq: self.short,
                skill: self.number,
                target,
                point: self.present.then_some(self.point),
                power: self.present.then_some((self.short % 101) as u8),
                status: target,
                familiar: self.present.then_some(self.number % 2 == 1),
            }),
            ClientMessage::SkillCancel(SkillCancel {}),
            ClientMessage::ProjectileHit(ProjectileHit {
                cast: self.number,
                target,
                point: self.point,
                projectile: (self.short % 16) as u8,
            }),
            ClientMessage::StatusCancel(StatusCancel {
                instance: self.number,
            }),
            ClientMessage::SkillPointSpend(SkillPointSpend {
                page: (self.short % 15) as u8 + 1,
                points: (self.short % 100) as u8 + 1,
            }),
            ClientMessage::SkillReset(SkillReset {
                npc: self.number,
                query: !self.present,
                price: if self.present { self.price } else { 0 },
            }),
            ClientMessage::ClassChangeQuery(ClassChangeQuery { npc: self.number }),
            ClientMessage::ClassChange(ClassChange {
                npc: self.number,
                class: self.short,
            }),
        ]
    }

    fn servers(self) -> [ServerMessage; 13] {
        let entity = self.present.then_some(self.number);
        let point = self.present.then_some(self.point);
        let seq = self.present.then_some(self.short);
        let duration = self.fraction * 86_400.0;
        [
            ServerMessage::SkillCastStart(SkillCastStart {
                caster: self.number,
                cast: self.number,
                skill: self.number,
                target: entity,
                point,
                cast_time: self.fraction * 59.95 + 0.05,
                seq,
            }),
            ServerMessage::SkillFire(SkillFire {
                caster: self.number,
                cast: self.number,
                skill: self.number,
                target: entity,
                point,
                item: entity,
                landing: self.fraction * 60.0,
                seq,
                cooldown: self.present.then_some(duration),
            }),
            ServerMessage::SkillEffect(SkillEffect {
                cast: self.number,
                skill: self.number,
                caster: entity,
                point,
                blocked: self.present,
                projectile: self.present.then_some((self.short % 16) as u8),
                entries: vec![
                    SkillHit {
                        target: self.number,
                        result: SkillHitResult::Resisted,
                        hp: -(i32::from(self.short)),
                        mp: i32::from(self.short),
                        hp_pct: (self.short % 101) as u8,
                    };
                    self.len.min(256)
                ],
            }),
            ServerMessage::SkillFailed(SkillFailed {
                seq,
                cast: entity,
                skill: self.number,
                code: SkillCode::Dead,
                detail: self.present.then(|| ItemDetail {
                    text: "x".repeat(self.len.min(128)),
                    args: vec!["é".repeat(self.len.min(32)); self.len.min(8)],
                }),
                caster: entity,
            }),
            ServerMessage::SkillInterrupted(SkillInterrupted {
                caster: self.number,
                cast: self.number,
                reason: SkillInterruptedReason::Failed,
            }),
            ServerMessage::Cooldowns(Cooldowns {
                full: self.present,
                entries: vec![
                    CooldownEntry {
                        key: CooldownKey::Group,
                        id: self.number,
                        remaining: duration,
                        total: duration
                    };
                    self.len.min(256)
                ],
            }),
            ServerMessage::StatusUpdate(StatusUpdate {
                full: self.present,
                set: (0..self.len.min(64) as u32)
                    .map(|instance| StatusEntry {
                        instance,
                        status: self.short,
                        skill: entity,
                        item: entity,
                        beneficial: self.present,
                        remaining: self.present.then_some(self.fraction * 604_800.0),
                        total: self.present.then_some(self.fraction * 700_000.0),
                        cancellable: self.present,
                        form: entity,
                        extended: self.present,
                    })
                    .collect(),
                removed: (64..64 + self.len.min(64) as u32).collect(),
            }),
            ServerMessage::EntityStatuses(EntityStatuses {
                id: self.number,
                statuses: vec![
                    EntityStatus {
                        status: self.short,
                        skill: entity
                    };
                    self.len.min(64)
                ],
            }),
            ServerMessage::SkillPoints(SkillPoints {
                reason: SkillPointsReason::Enter,
                free: self.short,
                pages: (1..=self.len.min(15) as u8)
                    .map(|page| SkillPagePoints {
                        page,
                        points: self.short,
                    })
                    .collect(),
            }),
            ServerMessage::SkillResetResult(SkillResetResult {
                query: !self.present,
                code: if self.present {
                    SkillResetCode::PriceChanged
                } else {
                    SkillResetCode::Ok
                },
                price: self.price,
                free: self.short,
            }),
            ServerMessage::ClassChangeOffer(ClassChangeOffer {
                npc: self.number,
                code: if self.len == 0 {
                    ClassChangeOfferCode::None
                } else {
                    ClassChangeOfferCode::Offer
                },
                classes: (1..=self.len.min(8) as u16).collect(),
            }),
            ServerMessage::ClassChangeResult(ClassChangeResult {
                code: ClassChangeResultCode::Refused,
                class: self.short,
            }),
            ServerMessage::ClassChanged(ClassChanged {
                id: self.number,
                class: self.short,
            }),
        ]
    }
}

proptest! {
    #[test]
    fn t_msg_01_skill_messages_round_trip_random_payloads(
        (present, number, short, price) in any::<(bool, u32, u16, u64)>(),
        point in prop::array::uniform3(-1_000_000.0_f32..=1_000_000.0),
        fraction in 0.0_f32..=1.0,
        len in 0_usize..=256,
    ) {
        let sample = Sample { present, number, short, price, point, fraction, len };
        for message in sample.clients() {
            let bytes = message.encode(0)?;
            prop_assert_eq!(ClientMessage::decode(message.id(), &bytes, 0)?, message);
        }
        for message in sample.servers() {
            let bytes = message.encode(0)?;
            prop_assert_eq!(ServerMessage::decode(message.id(), &bytes, 0)?, message);
        }
    }
}

#[test]
fn t_msg_15_skills_round_trip_options_empty_and_full_lists() {
    for sample in [
        Sample::MIN,
        Sample::MAX,
        Sample {
            present: false,
            ..Sample::MAX
        },
        Sample {
            present: true,
            ..Sample::MIN
        },
    ] {
        for message in sample.clients() {
            let id = message.id();
            let bytes = message.encode(0).unwrap();
            assert_eq!(ClientMessage::decode(id, &bytes, 0).unwrap(), message);
            for length in 0..bytes.len() {
                // A missing trailing familiar option is valid (T-MSG-66).
                if id == 0x0801 && sample.present && length == bytes.len() - 2 {
                    let mut absent = message.clone();
                    let ClientMessage::SkillCast(ref mut cast) = absent else {
                        unreachable!();
                    };
                    cast.familiar = None;
                    assert_eq!(ClientMessage::decode(id, &bytes[..length], 0).unwrap(), absent);
                } else {
                    assert!(
                        ClientMessage::decode(id, &bytes[..length], 0).is_err(),
                        "{id:#06x} length {length}"
                    );
                }
            }
        }
        for message in sample.servers() {
            let id = message.id();
            let bytes = message.encode(0).unwrap();
            assert_eq!(ServerMessage::decode(id, &bytes, 0).unwrap(), message);
            assert!(ServerMessage::decode(id, &bytes[..bytes.len() - 1], 0).is_err());
        }
    }
}

#[test]
fn t_msg_15_skill_failed_trailing_caster_wire_format_and_bounds() {
    let id = 0x0813;
    let player = SkillFailed {
        seq: Some(3),
        cast: Some(8),
        skill: 9,
        code: SkillCode::TooFar,
        detail: None,
        caster: None,
    };
    let familiar = ServerMessage::SkillFailed(SkillFailed {
        caster: Some(0x1234_5678),
        ..player.clone()
    });
    let player = ServerMessage::SkillFailed(player);

    // Protocol 1.0 body before Q-1007, ending immediately after detail.
    let old_body = [1, 3, 0, 1, 8, 0, 0, 0, 9, 0, 0, 0, 16, 0];
    assert_eq!(ServerMessage::decode(id, &old_body, 0).unwrap(), player);
    assert_eq!(player.encode(0).unwrap(), old_body);

    let mut body = old_body.to_vec();
    body.extend([1, 0x78, 0x56, 0x34, 0x12]);
    assert_eq!(familiar.encode(0).unwrap(), body);
    assert_eq!(ServerMessage::decode(id, &body, 0).unwrap(), familiar);
    for remaining in 0..4 {
        let truncated = &body[..old_body.len() + 1 + remaining];
        assert_eq!(
            ServerMessage::decode(id, truncated, 0).unwrap_err().reason,
            WireError::Truncated { needed: 4, remaining }
        );
    }

    let mut malformed = old_body.to_vec();
    malformed.push(2);
    assert_eq!(
        ServerMessage::decode(id, &malformed, 0).unwrap_err().reason,
        WireError::InvalidOption(2)
    );
    body.push(0);
    assert_eq!(
        ServerMessage::decode(id, &body, 0).unwrap_err().reason,
        WireError::TrailingBytes { remaining: 1 }
    );
}

#[test]
fn t_msg_02_04_18_skill_directions_states_and_classes() {
    use SessionState::*;

    assert_eq!(
        Sample::MIN.clients().map(|m| m.id()),
        [0x0801, 0x0802, 0x0803, 0x0804, 0x0805, 0x0806, 0x0807, 0x0808]
    );
    assert_eq!(
        Sample::MIN.servers().map(|m| m.id()),
        [
            0x0810, 0x0811, 0x0812, 0x0813, 0x0814, 0x0815, 0x0816, 0x0817, 0x0818, 0x0819, 0x081a, 0x081b,
            0x081c
        ]
    );
    for id in 0x0800..=0x08ff {
        let client_class = match id {
            0x0801..=0x0804 => Some(MessageClass::Combat),
            0x0805..=0x0808 => Some(MessageClass::Other),
            _ => None,
        };
        let client = client_message_info(id);
        assert_eq!(client.map(|info| info.class), client_class);
        if let Some(info) = client {
            assert_eq!(info.states, [InWorld]);
            assert!(info.reliable);
            assert_eq!(info.since, 0);
        }
        let server = server_message_info(id);
        assert_eq!(server.is_some(), (0x0810..=0x081c).contains(&id));
        if let Some(info) = server {
            assert_eq!(info.states, [InWorld, Entering, ZoneLoading]);
            assert_eq!(info.class, MessageClass::Other);
            assert!(info.reliable);
            assert_eq!(info.since, 0);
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
}

fn assert_invalid_field(reason: WireError, name: &'static str) {
    assert!(
        matches!(reason, WireError::InvalidField { field, .. } if field == name),
        "{reason:?}"
    );
}

#[test]
fn t_msg_15_skill_numeric_and_conditional_bounds() {
    for (page, points) in [(0, 1), (16, 1), (1, 0), (1, 101)] {
        let message = ClientMessage::SkillPointSpend(SkillPointSpend { page, points });
        let name = if (1..=15).contains(&page) {
            "points"
        } else {
            "page"
        };
        assert_invalid_field(message.encode(0).unwrap_err().reason, name);
        assert_invalid_field(
            ClientMessage::decode(0x0805, &[page, points], 0)
                .unwrap_err()
                .reason,
            name,
        );
    }
    for (page, points) in [(1, 1), (15, 100)] {
        assert!(ClientMessage::decode(0x0805, &[page, points], 0).is_ok());
    }
    let mut body = ClientMessage::SkillCast(SkillCast {
        seq: 0,
        skill: 0,
        target: None,
        point: None,
        power: Some(100),
        status: None,
        familiar: None,
    })
    .encode(0)
    .unwrap();
    assert!(ClientMessage::decode(0x0801, &body, 0).is_ok());
    body[9] = 101;
    assert_invalid_field(
        ClientMessage::decode(0x0801, &body, 0).unwrap_err().reason,
        "power",
    );
    let reset = ClientMessage::SkillReset(SkillReset {
        npc: 0,
        query: true,
        price: 1,
    });
    assert_invalid_field(reset.encode(0).unwrap_err().reason, "price");
    assert_invalid_field(
        ClientMessage::decode(0x0806, &[0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0], 0)
            .unwrap_err()
            .reason,
        "price",
    );

    let mut effect = Sample::MAX.servers()[2].encode(0).unwrap();
    effect[44] = 100;
    assert!(ServerMessage::decode(0x0812, &effect, 0).is_ok());
    effect[44] = 101;
    assert_invalid_field(
        ServerMessage::decode(0x0812, &effect, 0).unwrap_err().reason,
        "hp_pct",
    );
    let mut points = Sample::MAX.servers()[8].encode(0).unwrap();
    for page in [0, 16] {
        points[5] = page;
        assert_invalid_field(
            ServerMessage::decode(0x0818, &points, 0).unwrap_err().reason,
            "page",
        );
    }
}

#[test]
fn t_msg_15_skill_vectors_and_times_reject_invalid_floats() {
    let reject_float = |id: u16, bytes: &[u8], offset: usize, value: f32, field: &'static str| {
        let mut bytes = bytes.to_vec();
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        let reason = if id < 0x0810 {
            ClientMessage::decode(id, &bytes, 0).unwrap_err().reason
        } else {
            ServerMessage::decode(id, &bytes, 0).unwrap_err().reason
        };
        if value.is_finite() {
            assert_invalid_field(reason, field);
        } else {
            assert_eq!(reason, WireError::NonFinite);
        }
    };
    let clients = Sample::MAX.clients();
    let servers = Sample::MAX.servers();
    let cast = clients[0].encode(0).unwrap();
    let projectile = clients[2].encode(0).unwrap();
    let start = servers[0].encode(0).unwrap();
    let fire = servers[1].encode(0).unwrap();
    let effect = servers[2].encode(0).unwrap();
    let cooldowns = servers[5].encode(0).unwrap();
    let status = servers[6].encode(0).unwrap();
    for (id, bytes, offset) in [
        (0x0801, &cast, 12),
        (0x0803, &projectile, 9),
        (0x0810, &start, 18),
        (0x0811, &fire, 18),
        (0x0812, &effect, 14),
    ] {
        for coordinate in 0..3 {
            for value in [
                -1_000_001.0_f32,
                1_000_001.0,
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ] {
                reject_float(id, bytes, offset + 4 * coordinate, value, "point");
            }
        }
    }
    for (id, bytes, offset, low, high, field) in [
        (0x0810, &start, 30, 0.049, 60.01, "cast_time"),
        (0x0811, &fire, 35, -0.01, 60.01, "landing"),
        (0x0811, &fire, 43, -0.01, 86_401.0, "cooldown"),
        (0x0815, &cooldowns, 8, -0.01, 86_401.0, "remaining"),
        (0x0815, &cooldowns, 12, -0.01, 86_401.0, "total"),
        (0x0816, &status, 21, -0.01, 604_801.0, "remaining"),
        (0x0816, &status, 26, -0.01, f32::INFINITY, "total"),
    ] {
        for value in [low, high, f32::NAN, f32::NEG_INFINITY] {
            reject_float(id, bytes, offset, value, field);
        }
    }

    let bad_aim = ClientMessage::ProjectileHit(ProjectileHit {
        cast: 0,
        target: None,
        point: [0.0, f32::NAN, 0.0],
        projectile: 0,
    });
    assert_eq!(bad_aim.encode(0).unwrap_err().reason, WireError::NonFinite);
    let bad_time = ServerMessage::SkillCastStart(SkillCastStart {
        caster: 0,
        cast: 0,
        skill: 0,
        target: None,
        point: None,
        cast_time: 0.049,
        seq: None,
    });
    assert_invalid_field(bad_time.encode(0).unwrap_err().reason, "cast_time");
}

#[test]
fn t_msg_15_skill_decoders_reject_oversize_lists_and_detail() {
    let empty = Sample::MIN.servers();
    for (message, offset, limit) in [
        (&empty[2], 12, 256_u16), // SkillEffect.entries
        (&empty[5], 1, 256),      // Cooldowns.entries
        (&empty[6], 1, 64),       // StatusUpdate.set
        (&empty[6], 3, 64),       // StatusUpdate.removed
        (&empty[7], 4, 64),       // EntityStatuses.statuses
        (&empty[8], 3, 15),       // SkillPoints.pages
        (&empty[10], 5, 8),       // ClassChangeOffer.classes
    ] {
        let mut bytes = message.encode(0).unwrap();
        bytes[offset..offset + 2].copy_from_slice(&(limit + 1).to_le_bytes());
        assert_eq!(
            ServerMessage::decode(message.id(), &bytes, 0).unwrap_err().reason,
            WireError::Bound {
                actual: usize::from(limit + 1),
                max: usize::from(limit)
            }
        );
    }
    let detail = ServerMessage::SkillFailed(SkillFailed {
        seq: None,
        cast: None,
        skill: 0,
        code: SkillCode::Other,
        detail: Some(ItemDetail {
            text: String::new(),
            args: vec![String::new()],
        }),
        caster: None,
    })
    .encode(0)
    .unwrap();
    for (offset, limit) in [(8, 128_u16), (10, 8), (12, 64)] {
        let mut bytes = detail.clone();
        bytes[offset..offset + 2].copy_from_slice(&(limit + 1).to_le_bytes());
        assert_eq!(
            ServerMessage::decode(0x0813, &bytes, 0).unwrap_err().reason,
            WireError::Bound {
                actual: usize::from(limit + 1),
                max: usize::from(limit)
            }
        );
    }
}

#[test]
fn t_msg_04_18_dead_skill_requests_continue_drop_or_get_their_reply() {
    use DeadSkillRequest::{Continue, Drop, Reply};
    let current_price = 16;
    let free = 3;
    let class = 9;
    let npc = 123;
    let reply = |message| Reply(Box::new(message));
    let sample = Sample {
        number: npc,
        ..Sample::MIN
    };
    let expected = [
        Continue,
        Continue,
        Drop,
        Continue,
        Continue,
        reply(ServerMessage::SkillResetResult(SkillResetResult {
            query: true,
            code: SkillResetCode::NotAllowed,
            price: current_price,
            free,
        })),
        reply(ServerMessage::ClassChangeOffer(ClassChangeOffer {
            npc,
            code: ClassChangeOfferCode::NotAllowed,
            classes: Vec::new(),
        })),
        reply(ServerMessage::ClassChangeResult(ClassChangeResult {
            code: ClassChangeResultCode::NotAllowed,
            class,
        })),
    ];
    for (message, expected) in sample.clients().into_iter().zip(expected) {
        let request = ClientMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap();
        assert_eq!(
            check_dead_skill_request(&request, current_price, free, class),
            Some(expected.clone())
        );
        if let Reply(reply) = expected {
            assert_eq!(
                ServerMessage::decode(reply.id(), &reply.encode(0).unwrap(), 0).unwrap(),
                *reply
            );
        }
    }
    let reset = ClientMessage::SkillReset(SkillReset {
        npc,
        query: false,
        price: 1,
    });
    assert_eq!(
        check_dead_skill_request(&reset, current_price, free, class),
        Some(reply(ServerMessage::SkillResetResult(SkillResetResult {
            query: false,
            code: SkillResetCode::NotAllowed,
            price: current_price,
            free,
        }))),
    );
    assert_eq!(
        check_dead_skill_request(&ClientMessage::AttackStop(AttackStop {}), 0, 0, 0),
        None
    );
}

#[test]
fn sks_057_self_stats_carry_profile_ids_and_skill_state_bits() {
    let stats = ServerMessage::SelfStats(SelfStats {
        hp: 10,
        hp_max: 10,
        mp: 5,
        mp_max: 5,
        stats: vec![
            StatValue { id: 332, value: 100 }, // move_speed
            StatValue { id: 17, value: 85 },   // attack_speed
            StatValue { id: 621, value: 3 },   // free_skill_points
        ],
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
    });
    assert_eq!(
        ServerMessage::decode(stats.id(), &stats.encode(0).unwrap(), 0).unwrap(),
        stats
    );

    let state = ServerMessage::EntityState(EntityState {
        id: 42,
        hp_pct: 100,
        state: entity_state_bits::STUNNED | entity_state_bits::ROOTED | entity_state_bits::SILENCED,
    });
    assert_eq!(
        ServerMessage::decode(state.id(), &state.encode(0).unwrap(), 0).unwrap(),
        state
    );
}

#[test]
fn skill_fuzz_seeds_decode_and_cover_the_range() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/message_decode");
    let mut ids = Vec::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        if !file.file_name().to_string_lossy().starts_with("skills_") {
            continue;
        }
        let bytes = std::fs::read(file.path()).unwrap();
        let [id_lo, id_hi, 0, 0, body @ ..] = bytes.as_slice() else {
            panic!("invalid seed header: {:?}", file.file_name());
        };
        let id = u16::from_le_bytes([*id_lo, *id_hi]);
        let encoded = if client_message_info(id).is_some() {
            ClientMessage::decode(id, body, 0).unwrap().encode(0).unwrap()
        } else {
            ServerMessage::decode(id, body, 0).unwrap().encode(0).unwrap()
        };
        assert_eq!(encoded, body, "{}", file.path().display());
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids, (0x0801..=0x0808).chain(0x0810..=0x081c).collect::<Vec<_>>());
}

/// SKS-038 (Q-2650): `ProjectileHit` ends with the projectile's index, a `u8` after `point`; `SkillEffect` carries
/// `projectile`, an `option<u8>`, between `blocked` and `entries`: absent (one tag byte) for every landing that is not
/// a straight shot's, the index for one that is.
#[test]
fn sks_038_q_2650_projectile_hit_and_skill_effect_carry_the_projectile() {
    let report = ClientMessage::ProjectileHit(ProjectileHit {
        cast: 0x0403_0201,
        target: Some(7),
        point: [1.0, 2.0, 3.0],
        projectile: 2,
    });
    let body = report.encode(0).unwrap();
    let point: Vec<u8> = [1.0_f32, 2.0, 3.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    assert_eq!(body, [&[1, 2, 3, 4, 1, 7, 0, 0, 0][..], &point, &[2]].concat());
    assert_eq!(body.len(), report.max_body_len());
    assert_eq!(ClientMessage::decode(0x0803, &body, 0).unwrap(), report);
    // The index is the message's last byte: a body without it is short.
    assert!(ClientMessage::decode(0x0803, &body[..body.len() - 1], 0).is_err());
    for projectile in [0, u8::MAX] {
        let message = ClientMessage::ProjectileHit(ProjectileHit {
            cast: 1,
            target: None,
            point: [0.0; 3],
            projectile,
        });
        let body = message.encode(0).unwrap();
        assert_eq!(body.last(), Some(&projectile));
        assert_eq!(ClientMessage::decode(0x0803, &body, 0).unwrap(), message);
    }

    let hit = SkillHit {
        target: 7,
        result: SkillHitResult::Hit,
        hp: -5,
        mp: 0,
        hp_pct: 95,
    };
    let effect = |projectile| {
        ServerMessage::SkillEffect(SkillEffect {
            cast: 9,
            skill: 3,
            caster: None,
            point: None,
            blocked: true,
            projectile,
            entries: vec![hit.clone()],
        })
    };
    let head = [9, 0, 0, 0, 3, 0, 0, 0, 0, 0, 1];
    // One entry: target 7, result `hit` (0), hp -5, mp 0, hp_pct 95.
    let entries = [
        &[1, 0, 7, 0, 0, 0, 0][..],
        &(-5_i32).to_le_bytes(),
        &[0; 4],
        &[95],
    ]
    .concat();
    for (projectile, tag) in [(None, &[0][..]), (Some(0), &[1, 0]), (Some(2), &[1, 2])] {
        let message = effect(projectile);
        let body = message.encode(0).unwrap();
        assert_eq!(body, [&head[..], tag, &entries].concat(), "{projectile:?}");
        assert_eq!(ServerMessage::decode(0x0812, &body, 0).unwrap(), message);
    }
    // A tag other than 0 or 1 is refused.
    let mut body = effect(Some(1)).encode(0).unwrap();
    body[head.len()] = 2;
    assert_eq!(
        ServerMessage::decode(0x0812, &body, 0).unwrap_err().reason,
        WireError::InvalidOption(2)
    );
}
