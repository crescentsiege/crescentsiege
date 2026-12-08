//! Crescent Siege's sans-IO protocol. The schema generates typed messages, their wire codecs,
//! and metadata for session admission and rate limiting.

mod constraints;
mod frame;
mod items;
mod m10;
mod m11;
mod metadata;
#[cfg(feature = "schema")]
pub mod schema;
mod skills;
#[cfg(feature = "proptest-strategies")]
pub mod strategies;
mod version;
mod wire;

pub use frame::{
    DEFAULT_CLIENT_FRAME_LIMIT, DEFAULT_COMPRESSION_THRESHOLD, DEFAULT_PRE_LOGIN_FRAME_LIMIT,
    DEFAULT_SERVER_FRAME_LIMIT, FRAME_HEADER_LEN,
};
pub use frame::{Frame, FrameError, FrameLimits, FrameReader, FrameWriter};
pub use items::{DeadItemRequest, check_dead_item_request};
pub use m10::{DeadM10Request, check_dead_m10_request};
pub use m11::dead_social_refusal;
#[cfg(feature = "schema")]
pub use schema::MESSAGE_SCHEMA;
pub use skills::{DeadSkillRequest, check_dead_skill_request};
pub use version::{ExtensionList, OPERATOR_EXTENSION_IDS, VersionMismatch, shared_extensions};
pub use wire::{DecodeError, EncodeError, WireError};

metadata::metadata_enums! {
    #[cfg_attr(feature = "schema", derive(serde::Deserialize))]
    #[cfg_attr(feature = "schema", serde(rename_all = "snake_case"))]
}

/// Metadata available before a message body is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageInfo {
    pub id: u16,
    pub name: &'static str,
    pub states: &'static [SessionState],
    pub reliable: bool,
    pub class: MessageClass,
    pub since: u16,
    pub max_body_len: usize,
}

/// The pre-decode disposition of a client message under MSG-003 and SES-030.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateCheck {
    Accept,
    DropAndCount,
    ProtocolError,
}

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

/// The direction in which a frame travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

#[cfg(test)]
#[allow(dead_code)]
mod version_fixture {
    include!("../tests/fixtures/v1_1.rs");

    mod baseline {
        include!("../tests/fixtures/v1_0.rs");
    }

    #[test]
    fn t_net_02_rejects_invalid_scalars_without_allocations() {
        use crate::WireError;
        let message = ClientMessage::Scalars(Scalars {
            point: [1.5, 0.0, -2.5],
            enabled: true,
            delta: -500,
            kind: Closed::First,
        });
        let body = message.encode(0).unwrap();
        assert_eq!(body, [0, 0, 192, 63, 0, 0, 0, 0, 0, 0, 32, 192, 1, 12, 254, 2, 1]);
        assert_eq!(ClientMessage::decode(message.id(), &body, 0).unwrap(), message);
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut invalid = body.clone();
            invalid[..4].copy_from_slice(&value.to_le_bytes());
            let stats = allocation_counter::measure(|| {
                let error = ClientMessage::decode(message.id(), &invalid, 0).unwrap_err();
                assert_eq!(error.reason, WireError::NonFinite);
            });
            assert_eq!(stats.count_total, 0);
        }
        let mut invalid = body.clone();
        invalid[12] = 2;
        assert_eq!(
            ClientMessage::decode(message.id(), &invalid, 0)
                .unwrap_err()
                .reason,
            WireError::InvalidBool(2)
        );
        invalid = body;
        invalid[15] = 255;
        assert_eq!(
            ClientMessage::decode(message.id(), &invalid, 0)
                .unwrap_err()
                .reason,
            WireError::UnknownEnum {
                name: "Closed",
                value: 511
            }
        );
    }

    #[test]
    fn t_ver_01_negotiated_codec() {
        use crate::{PROTOCOL_VERSION as OLD, ProtocolVersion, WireError};

        let new = PROTOCOL_VERSION;
        for (client, server) in [(OLD, new), (new, OLD)] {
            let session = client.negotiate(server).unwrap();
            assert_eq!(session, OLD);
            let send = ClientMessage::Sample(Sample {
                mode: Mode::Initial,
                note: Some("new field".to_owned()),
                extra: Some(10),
            });
            let body = send.encode(session.minor).unwrap();
            let old_send = baseline::ClientMessage::Sample(baseline::Sample {
                mode: baseline::Mode::Initial,
            });
            assert_eq!(body, old_send.encode(OLD.minor).unwrap());
            assert_eq!(
                baseline::ClientMessage::decode(send.id(), &body, OLD.minor).unwrap(),
                old_send
            );
            let old_reply = baseline::ServerMessage::Reply(baseline::Reply {
                mode: baseline::Mode::Initial,
            });
            let new_reply = ServerMessage::Reply(Reply { mode: Mode::Initial });
            assert_eq!(
                new_reply.encode(session.minor).unwrap(),
                old_reply.encode(OLD.minor).unwrap()
            );
            assert_eq!(
                ServerMessage::decode(
                    old_reply.id(),
                    &old_reply.encode(OLD.minor).unwrap(),
                    session.minor
                )
                .unwrap(),
                new_reply
            );
            assert_eq!(
                ClientMessage::decode(send.id(), &body, session.minor).unwrap(),
                ClientMessage::Sample(Sample {
                    mode: Mode::Initial,
                    note: None,
                    extra: None
                })
            );
            let reply = ServerMessage::Reply(Reply { mode: Mode::Added });
            assert!(matches!(
                reply.encode(session.minor).unwrap_err().reason,
                WireError::TooNew { .. }
            ));
            let new_message = ClientMessage::AddedMessage(AddedMessage {});
            assert!(matches!(
                new_message.encode(session.minor).unwrap_err().reason,
                WireError::TooNew { .. }
            ));
            assert!(matches!(
                ClientMessage::decode(new_message.id(), &[], session.minor)
                    .unwrap_err()
                    .reason,
                WireError::TooNew { .. }
            ));
            assert!(matches!(
                ServerMessage::decode(reply.id(), &[1], session.minor)
                    .unwrap_err()
                    .reason,
                WireError::TooNew { .. }
            ));
            assert!(matches!(
                ClientMessage::decode(send.id(), &[0, 0], session.minor)
                    .unwrap_err()
                    .reason,
                WireError::TrailingBytes { .. }
            ));
            assert_eq!(
                ClientMessage::decode(send.id(), &send.encode(new.minor).unwrap(), new.minor).unwrap(),
                send
            );
            assert_eq!(
                ServerMessage::decode(reply.id(), &reply.encode(new.minor).unwrap(), new.minor).unwrap(),
                reply
            );
            let skipped = ClientMessage::Sample(Sample {
                mode: Mode::Initial,
                note: None,
                extra: Some(11),
            });
            assert_eq!(skipped.encode(new.minor).unwrap(), [0, 0, 1, 11]);
            assert_eq!(
                ClientMessage::decode(skipped.id(), &[0, 0, 1, 11], new.minor).unwrap(),
                skipped
            );
        }
        assert_eq!(baseline::PROTOCOL_VERSION, OLD);
        assert!(OLD.negotiate(ProtocolVersion { major: 2, minor: 0 }).is_err());
    }
}
