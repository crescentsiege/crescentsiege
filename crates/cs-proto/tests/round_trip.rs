//! T-MSG-01: every message in the catalogue round-trips random valid values (MSG-001).

use std::collections::BTreeSet;
use std::fmt::Debug;

use cs_proto::schema::MESSAGE_SCHEMA;
use cs_proto::{
    ClientMessage, DecodeError, EncodeError, PROTOCOL_VERSION, ServerMessage, client_message_info,
    server_message_info, strategies,
};
use proptest::strategy::BoxedStrategy;
use proptest::test_runner::{Config, TestCaseError, TestRunner};

/// Cases per message. 32 keeps the whole catalogue to a few seconds.
const CASES: u32 = 32;

/// A catalogue entry read directly from the schema TOML, independent of the generated code.
struct Entry {
    id: u16,
    name: String,
    to_server: bool,
    to_client: bool,
    reliable: bool,
}

/// `None` if the catalogue lacks a message's ID, name, direction or reliability.
fn catalogue() -> Option<Vec<Entry>> {
    let schema: toml::Table = toml::from_str(MESSAGE_SCHEMA).ok()?;
    schema
        .get("messages")?
        .as_array()?
        .iter()
        .map(|message| {
            let direction = message.get("direction")?.as_str()?;
            Some(Entry {
                id: u16::try_from(message.get("id")?.as_integer()?).ok()?,
                name: message.get("name")?.as_str()?.to_owned(),
                to_server: matches!(direction, "client_to_server" | "both"),
                to_client: matches!(direction, "server_to_client" | "both"),
                reliable: message.get("reliable")?.as_bool()?,
            })
        })
        .collect()
}

struct Direction<M> {
    ids: &'static [u16],
    strategy: fn(u16) -> Option<BoxedStrategy<M>>,
    id: fn(&M) -> u16,
    max_body_len: fn(&M) -> usize,
    encode: fn(&M, u16) -> Result<Vec<u8>, EncodeError>,
    decode: fn(u16, &[u8], u16) -> Result<M, DecodeError>,
}

/// Round-trip `CASES` random values of every message in one direction. Returns the IDs covered
/// and a description of every failure.
fn round_trip<M: Clone + Debug + PartialEq>(direction: &Direction<M>) -> (BTreeSet<u16>, Vec<String>) {
    let minor = PROTOCOL_VERSION.minor;
    let mut covered = BTreeSet::new();
    let mut failures = Vec::new();
    for &id in direction.ids {
        let Some(strategy) = (direction.strategy)(id) else {
            failures.push(format!("{id:#06x}: no strategy"));
            continue;
        };
        let mut runner = TestRunner::new(Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        });
        let result = runner.run(&strategy, |message| {
            proptest::prop_assert_eq!((direction.id)(&message), id);
            let body = (direction.encode)(&message, minor)
                .map_err(|error| TestCaseError::fail(format!("valid value refused: {error}")))?;
            proptest::prop_assert!(body.len() <= (direction.max_body_len)(&message));
            let decoded = (direction.decode)(id, &body, minor)
                .map_err(|error| TestCaseError::fail(format!("encoded body refused: {error}")))?;
            proptest::prop_assert_eq!(decoded, message);
            Ok(())
        });
        match result {
            Ok(()) => {
                covered.insert(id);
            }
            Err(error) => failures.push(format!("{id:#06x}: {error}")),
        }
    }
    (covered, failures)
}

#[test]
fn t_msg_01_every_message_round_trips_random_valid_values() {
    let catalogue = catalogue().unwrap();
    let to_server: BTreeSet<u16> = catalogue
        .iter()
        .filter(|entry| entry.to_server)
        .map(|entry| entry.id)
        .collect();
    let to_client: BTreeSet<u16> = catalogue
        .iter()
        .filter(|entry| entry.to_client)
        .map(|entry| entry.id)
        .collect();
    assert_eq!(catalogue.len(), to_server.union(&to_client).count());
    assert_eq!(
        ClientMessage::IDS.iter().copied().collect::<BTreeSet<_>>(),
        to_server
    );
    assert_eq!(
        ServerMessage::IDS.iter().copied().collect::<BTreeSet<_>>(),
        to_client
    );

    let (client_covered, client_failures) = round_trip(&Direction {
        ids: ClientMessage::IDS,
        strategy: strategies::client_message,
        id: ClientMessage::id,
        max_body_len: ClientMessage::max_body_len,
        encode: ClientMessage::encode,
        decode: ClientMessage::decode,
    });
    let (server_covered, server_failures) = round_trip(&Direction {
        ids: ServerMessage::IDS,
        strategy: strategies::server_message,
        id: ServerMessage::id,
        max_body_len: ServerMessage::max_body_len,
        encode: ServerMessage::encode,
        decode: ServerMessage::decode,
    });
    assert!(
        client_failures.is_empty() && server_failures.is_empty(),
        "client to server:\n{}\nserver to client:\n{}",
        client_failures.join("\n"),
        server_failures.join("\n")
    );
    // A message added to the catalogue without a strategy, or a strategy that skipped a message,
    // leaves these sets unequal.
    assert_eq!(client_covered, to_server);
    assert_eq!(server_covered, to_client);
    // IDs outside a direction have no strategy.
    for entry in &catalogue {
        assert_eq!(strategies::client_message(entry.id).is_some(), entry.to_server);
        assert_eq!(strategies::server_message(entry.id).is_some(), entry.to_client);
    }
}

#[test]
fn msg_001_unreliable_messages_are_exactly_the_specified_set() {
    // MSG-001 and MSG-066: only entity moves and party vitals and positions may be dropped (NET-032).
    // Room lines are reliable, only not ordered with ordinary chat (Q-1244).
    let expected: BTreeSet<&str> = ["EntityMove", "PartyVitals", "PartyPositions"].into();
    let catalogue = catalogue().unwrap();
    let schema: BTreeSet<&str> = catalogue
        .iter()
        .filter(|entry| !entry.reliable)
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(schema, expected);
    let mut generated = BTreeSet::new();
    for entry in &catalogue {
        let infos = [
            client_message_info(entry.id).filter(|_| entry.to_server),
            server_message_info(entry.id).filter(|_| entry.to_client),
        ];
        for info in infos.into_iter().flatten() {
            assert_eq!(info.name, entry.name);
            assert_eq!(info.reliable, entry.reliable, "{}", entry.name);
            if !info.reliable {
                generated.insert(info.name);
            }
        }
    }
    assert_eq!(generated, expected);
}
