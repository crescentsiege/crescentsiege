use crate::{Extension, ProtocolVersion, WireError};

/// Message IDs reserved for operator-defined extensions (MSG-002, VER-007).
pub const OPERATOR_EXTENSION_IDS: std::ops::RangeInclusive<u16> = 0x7000..=0x7fff;

/// The peers advertised different major versions. The server can send a version rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("protocol majors differ (local {local}, peer {peer})")]
pub struct VersionMismatch {
    pub local: u16,
    pub peer: u16,
}

impl Copy for ProtocolVersion {}
impl Eq for ProtocolVersion {}

impl ProtocolVersion {
    /// Negotiate a common major and the lower of the advertised minor versions.
    pub fn negotiate(self, peer: Self) -> Result<Self, VersionMismatch> {
        if self.major != peer.major {
            return Err(VersionMismatch {
                local: self.major,
                peer: peer.major,
            });
        }
        Ok(Self {
            major: self.major,
            minor: self.minor.min(peer.minor),
        })
    }
}

impl Eq for Extension {}

/// A list of operator extension descriptors.
pub type ExtensionList = Vec<Extension>;

/// Select shared operator extensions in server order (VER-007).
///
/// A match requires the same case-sensitive ASCII name and major. The selected
/// minor is the lower of the two advertised minors. Repeated names in either list
/// are errors, even if their versions differ or the other peer lacks that name.
pub fn shared_extensions(server: &[Extension], client: &[Extension]) -> Result<ExtensionList, WireError> {
    validate_extension_names(server)?;
    validate_extension_names(client)?;
    Ok(server
        .iter()
        .filter_map(|local| {
            let peer = client.iter().find(|peer| peer.name == local.name)?;
            let version = local.version.negotiate(peer.version).ok()?;
            Some(Extension {
                name: local.name.clone(),
                version,
            })
        })
        .collect())
}

pub(crate) fn validate_extension_names(extensions: &[Extension]) -> Result<(), WireError> {
    for (index, extension) in extensions.iter().enumerate() {
        validate_extension_name(&extension.name)?;
        if extensions
            .iter()
            .take(index)
            .any(|other| other.name == extension.name)
        {
            return Err(duplicate_extension_name());
        }
    }
    Ok(())
}

pub(crate) fn validate_extension_name(name: &str) -> Result<(), WireError> {
    if name.is_ascii() {
        Ok(())
    } else {
        Err(WireError::InvalidField {
            field: "extensions",
            reason: "extension names must be ASCII",
        })
    }
}

pub(crate) fn duplicate_extension_name() -> WireError {
    WireError::InvalidField {
        field: "extensions",
        reason: "duplicate extension name",
    }
}

#[cfg(test)]
mod tests {
    use super::VersionMismatch;
    use crate::{
        ClientMessage, Hello, HelloOk, HelloReject, HelloRejectReason, PROTOCOL_VERSION, Platform,
        ProtocolVersion, Role, ServerMessage,
    };

    /// VER-001: the version is `major.minor`, starts at 1.0, and travels in `Hello` and `HelloOk`.
    #[test]
    fn ver_001_version_is_major_minor_one_zero_carried_in_hello_and_hello_ok() {
        assert_eq!(PROTOCOL_VERSION, ProtocolVersion { major: 1, minor: 0 });

        let advertised = ProtocolVersion { major: 1, minor: 7 };
        let hello = ClientMessage::Hello(Hello {
            protocol: advertised,
            client_build: "0.1.0".to_owned(),
            platform: Platform::Linux,
            realm: "realm".to_owned(),
            role: Role::Login,
            extensions: Vec::new(),
        });
        let body = hello.encode(0).unwrap();
        // The two numbers lead the body, major first, each a little-endian u16.
        assert_eq!(body.get(..4), Some(&[1_u8, 0, 7, 0][..]));
        let ClientMessage::Hello(decoded) = ClientMessage::decode(hello.id(), &body, 0).unwrap() else {
            panic!("Hello did not decode as Hello");
        };
        assert_eq!(decoded.protocol, advertised);

        let ok = ServerMessage::HelloOk(HelloOk {
            protocol: PROTOCOL_VERSION,
            realm_name: "Realm".to_owned(),
            content_release: 4,
            release_hash: vec![7; 32],
            motd: None,
            extensions: Vec::new(),
            registration: false,
        });
        let body = ok.encode(0).unwrap();
        assert_eq!(body.get(..4), Some(&[1_u8, 0, 0, 0][..]));
        let ServerMessage::HelloOk(decoded) = ServerMessage::decode(ok.id(), &body, 0).unwrap() else {
            panic!("HelloOk did not decode as HelloOk");
        };
        assert_eq!(decoded.protocol, PROTOCOL_VERSION);
    }

    /// VER-002: the peers must share the major version; a session uses the lower minor, and a
    /// different major is the mismatch the server answers with `HelloReject { version }`.
    #[test]
    fn ver_002_shared_major_negotiates_and_another_major_is_a_version_mismatch() {
        let server = ProtocolVersion { major: 1, minor: 3 };
        for (client_minor, session_minor) in [(0, 0), (3, 3), (9, 3)] {
            let client = ProtocolVersion {
                major: 1,
                minor: client_minor,
            };
            let session = ProtocolVersion {
                major: 1,
                minor: session_minor,
            };
            assert_eq!(server.negotiate(client), Ok(session));
            assert_eq!(client.negotiate(server), Ok(session));
        }
        for peer_major in [0, 2, u16::MAX] {
            let client = ProtocolVersion {
                major: peer_major,
                minor: 3,
            };
            assert_eq!(
                server.negotiate(client),
                Err(VersionMismatch {
                    local: 1,
                    peer: peer_major
                })
            );
        }
        // The rejection has a `version` reason on the wire.
        let reject = ServerMessage::HelloReject(HelloReject {
            reason: HelloRejectReason::Version,
            min_client_build: None,
        });
        let body = reject.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(reject.id(), &body, 0).unwrap(), reject);
    }
}
