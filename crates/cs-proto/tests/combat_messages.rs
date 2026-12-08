use cs_proto::*;
use proptest::prelude::*;

const OUTCOMES: [AttackOutcome; 4] = [
    AttackOutcome::Hit,
    AttackOutcome::Miss,
    AttackOutcome::Critical,
    AttackOutcome::Block,
];
const KINDS: [Option<AttackKind>; 4] = [
    None,
    Some(AttackKind::Strike),
    Some(AttackKind::Ranged),
    Some(AttackKind::Special),
];

fn finite() -> impl Strategy<Value = f32> {
    any::<f32>().prop_filter("finite", |value| value.is_finite())
}

proptest! {
    #[test]
    fn t_msg_01_combat_round_trips_at_bounds_and_with_random_values(
        (id, target, damage, hp, mp, hp_max) in any::<(u32, u32, u32, u32, u32, u32)>(),
        (zone, change, percent) in (any::<u16>(), any::<i32>(), 0_u8..=100),
        position in prop::array::uniform3(finite()),
        heading in finite(),
    ) {
        for (
            [id, target, damage, hp, mp, hp_max],
            (zone, change, target_hp_pct),
            (position, heading),
        ) in [
            ([0; 6], (0, i32::MIN, 0), ([f32::MIN; 3], f32::MIN)),
            ([id, target, damage, hp, mp, hp_max], (zone, change, percent), (position, heading)),
            ([u32::MAX; 6], (u16::MAX, i32::MAX, 100), ([f32::MAX; 3], f32::MAX)),
        ] {
            for message in [
                ClientMessage::Target(Target { target: None }),
                ClientMessage::Target(Target { target: Some(target) }),
                ClientMessage::AttackStart(AttackStart { target }),
                ClientMessage::AttackStop(AttackStop {}),
                ClientMessage::RespawnRequest(RespawnRequest {}),
                ClientMessage::TargetHpRequest(TargetHpRequest { target }),
            ] {
                let body = message.encode(0)?;
                prop_assert!(body.len() <= message.max_body_len());
                prop_assert_eq!(ClientMessage::decode(message.id(), &body, 0)?, message);
            }

            let attack_results = OUTCOMES.into_iter().flat_map(|result| {
                KINDS.into_iter().map(move |kind| ServerMessage::AttackResult(AttackResult {
                    attacker: id, target, result, damage, target_hp_pct, kind,
                }))
            });
            for message in attack_results.chain([
                ServerMessage::Death(Death { id, killer: None }),
                ServerMessage::Death(Death { id, killer: Some(target) }),
                ServerMessage::Respawn(Respawn { zone, position, heading, hp, mp }),
                ServerMessage::TargetHp(TargetHp { id, hp, hp_max, change }),
            ]) {
                let body = message.encode(0)?;
                prop_assert!(body.len() <= message.max_body_len());
                prop_assert_eq!(ServerMessage::decode(message.id(), &body, 0)?, message);
            }
        }
    }
}

#[test]
fn t_msg_03_target_hp_request_and_reply_wire_layout_and_bounds() {
    for target in [0, 0x0403_0201, u32::MAX] {
        let request = ClientMessage::TargetHpRequest(TargetHpRequest { target });
        let mut body = request.encode(0).unwrap();
        assert_eq!(body, target.to_le_bytes());
        assert_eq!(ClientMessage::decode(0x0508, &body, 0).unwrap(), request);
        assert!(matches!(
            ClientMessage::decode(0x0508, &body[..3], 0).unwrap_err().reason,
            WireError::Truncated { .. },
        ));
        body.push(0);
        assert_eq!(
            ClientMessage::decode(0x0508, &body, 0).unwrap_err().reason,
            WireError::TrailingBytes { remaining: 1 },
        );
    }
    for (hp, hp_max) in [(0, 0), (0x0807_0605, 0x0c0b_0a09), (u32::MAX, u32::MAX)] {
        for change in [i32::MIN, -1, 0, 1, i32::MAX] {
            let reply = ServerMessage::TargetHp(TargetHp {
                id: 0x0403_0201,
                hp,
                hp_max,
                change,
            });
            let mut body = reply.encode(0).unwrap();
            let expected = [
                [1, 2, 3, 4],
                hp.to_le_bytes(),
                hp_max.to_le_bytes(),
                change.to_le_bytes(),
            ]
            .concat();
            assert_eq!(body, expected);
            assert_eq!(ServerMessage::decode(0x0509, &body, 0).unwrap(), reply);
            assert!(matches!(
                ServerMessage::decode(0x0509, &body[..15], 0).unwrap_err().reason,
                WireError::Truncated { .. },
            ));
            body.push(0);
            assert_eq!(
                ServerMessage::decode(0x0509, &body, 0).unwrap_err().reason,
                WireError::TrailingBytes { remaining: 1 },
            );
        }
    }
}

#[test]
fn t_msg_07_attack_result_kind_wire_values_and_unknown_kind() {
    let fields = AttackResult {
        attacker: 0x0403_0201,
        target: 0x0807_0605,
        result: AttackOutcome::Hit,
        damage: 0x0c0b_0a09,
        target_hp_pct: 100,
        kind: None,
    };
    for (outcome_code, result) in OUTCOMES.into_iter().enumerate() {
        for (kind, tail) in KINDS.into_iter().zip([&[0][..], &[1, 0], &[1, 1], &[1, 2]]) {
            let message = ServerMessage::AttackResult(AttackResult {
                result,
                kind,
                ..fields.clone()
            });
            let expected = [
                &[1, 2, 3, 4, 5, 6, 7, 8, outcome_code as u8, 9, 10, 11, 12, 100],
                tail,
            ]
            .concat();
            assert_eq!(message.encode(0).unwrap(), expected);
            assert_eq!(ServerMessage::decode(0x0504, &expected, 0).unwrap(), message);
        }
    }

    let mut body = ServerMessage::AttackResult(fields).encode(0).unwrap();
    body.pop();
    assert!(matches!(
        ServerMessage::decode(0x0504, &body, 0).unwrap_err().reason,
        WireError::Truncated { .. },
    ));
    body.extend_from_slice(&[1, 3]);
    assert_eq!(
        ServerMessage::decode(0x0504, &body, 0).unwrap_err().reason,
        WireError::UnknownEnum {
            name: "AttackKind",
            value: 3
        },
    );
    body[8] = 4;
    assert_eq!(
        ServerMessage::decode(0x0504, &body, 0).unwrap_err().reason,
        WireError::UnknownEnum {
            name: "AttackOutcome",
            value: 4
        },
    );
}

#[test]
fn msg_001_combat_rejects_invalid_percent_and_nonfinite_respawn_placement() {
    let result = AttackResult {
        attacker: 1,
        target: 2,
        result: AttackOutcome::Critical,
        damage: 5,
        target_hp_pct: 100,
        kind: None,
    };
    let mut body = ServerMessage::AttackResult(result.clone()).encode(0).unwrap();
    for target_hp_pct in [101, u8::MAX] {
        body[13] = target_hp_pct;
        for reason in [
            ServerMessage::decode(0x0504, &body, 0).unwrap_err().reason,
            ServerMessage::AttackResult(AttackResult {
                target_hp_pct,
                ..result.clone()
            })
            .encode(0)
            .unwrap_err()
            .reason,
        ] {
            assert!(matches!(
                reason,
                WireError::InvalidField {
                    field: "target_hp_pct",
                    ..
                }
            ));
        }
    }

    let respawn = Respawn {
        zone: 1,
        position: [1.0, 2.0, 3.0],
        heading: 0.0,
        hp: 4,
        mp: 5,
    };
    let valid = ServerMessage::Respawn(respawn.clone()).encode(0).unwrap();
    for nonfinite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for offset in [2, 6, 10, 14] {
            let mut body = valid.clone();
            body[offset..offset + 4].copy_from_slice(&nonfinite.to_le_bytes());
            assert_eq!(
                ServerMessage::decode(0x0507, &body, 0).unwrap_err().reason,
                WireError::NonFinite,
            );
        }
        for message in [
            Respawn {
                position: [nonfinite, 2.0, 3.0],
                ..respawn.clone()
            },
            Respawn {
                heading: nonfinite,
                ..respawn.clone()
            },
        ] {
            assert_eq!(
                ServerMessage::Respawn(message).encode(0).unwrap_err().reason,
                WireError::NonFinite,
            );
        }
    }
}
