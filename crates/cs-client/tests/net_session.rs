//! The real session port driven headlessly against an in-process cs-server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use cs_client::front::{
    messages::{ClientMessage, ClientPlatform, SessionRole},
    session::{SessionEvent, SessionPort},
};

#[cfg(feature = "dev-plaintext")]
#[path = "net_session/exit.rs"]
mod exit;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/fixture.rs"]
mod fixture;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/harness.rs"]
mod harness;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/hud.rs"]
mod hud;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/live.rs"]
mod live;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/m10_exit.rs"]
mod m10_exit;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/m11.rs"]
mod m11;
#[cfg(all(feature = "dev", feature = "dev-plaintext"))]
#[path = "net_session/m12_exit.rs"]
mod m12_exit;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/m8.rs"]
mod m8;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/playtest_combat.rs"]
mod playtest_combat;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/presentation.rs"]
mod presentation;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/queues.rs"]
mod queues;
#[cfg(feature = "dev-plaintext")]
#[path = "net_session/release.rs"]
mod release;

fn hello(role: SessionRole, realm: &str, protocol: [u16; 2]) -> ClientMessage {
    ClientMessage::Hello {
        protocol,
        client_build: env!("CARGO_PKG_VERSION").into(),
        platform: if cfg!(target_os = "windows") {
            ClientPlatform::Windows
        } else if cfg!(target_os = "linux") {
            ClientPlatform::Linux
        } else if cfg!(target_os = "macos") {
            ClientPlatform::Macos
        } else {
            ClientPlatform::Other
        },
        realm: realm.into(),
        role,
    }
}

#[test]
fn offline_stub_still_drives_login_and_world() {
    use SessionRole::{Login, World};
    use cs_client::front::{messages::ServerMessage, stub::StubConfig};
    use cs_client::session::messages::ServerMessage as WorldMessage;
    use cs_client::session::stub::WorldScript;

    let fixture = br#"
[account]
name = "Tester"
password = "offline"

[[characters]]
slot = 0
id = 42
name = "Stub Hero"
nation = 1
race = 1
class = 1
level = 7
zone = 14
"#;
    let mut port = StubConfig::parse(fixture)
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(WorldScript::new(99));
    port.connect(Login, "offline", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(Login)));
    port.send(Login, hello(Login, "offline", [1, 0])).unwrap();
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::Message {
            role: Login,
            message: ServerMessage::HelloOk { .. }
        })
    ));
    port.send(
        Login,
        ClientMessage::Login {
            account: cs_client::front::messages::Credential("Tester".into()),
            password: cs_client::front::messages::Credential("offline".into()),
        },
    )
    .unwrap();
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::Message {
            role: Login,
            message: ServerMessage::LoginOk { .. }
        })
    ));
    port.close(Login);
    port.connect(World, "offline", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(World)));
    port.send(World, ClientMessage::SelectCharacter { id: 42 })
        .unwrap();
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(WorldMessage::EnterWorld {
            entity: 99,
            zone: 14,
            ..
        }))
    ));
    port.send(World, ClientMessage::ZoneReady { zone: 14 }).unwrap();
    assert_eq!(
        port.poll(),
        Some(SessionEvent::WorldMessage(WorldMessage::ZoneEntered { zone: 14 }))
    );
}

#[cfg(all(feature = "dev", feature = "dev-plaintext"))]
#[path = "net_session/reference.rs"]
mod reference;

#[cfg(all(feature = "dev", feature = "dev-plaintext"))]
#[path = "net_session/familiar_ui.rs"]
mod familiar_ui;
