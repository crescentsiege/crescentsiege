//! Bounded parsing of the PROXY protocol v2 TCP address preface.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::io::{AsyncRead, AsyncReadExt};

pub(crate) const SIGNATURE: &[u8; 12] = b"\r\n\r\n\0\r\nQUIT\n";
const PREFIX_LEN: usize = 16;
/// Largest accepted v2 header including the fixed prefix, addresses and optional TLVs.
pub const MAX_HEADER_LEN: usize = PREFIX_LEN + 512;

/// Why a PROXY v2 preface could not supply a TCP peer address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProxyError {
    #[error("truncated PROXY v2 header")]
    Truncated,
    #[error("missing PROXY v2 signature")]
    Signature,
    #[error("expected PROXY v2 command for a forwarded connection")]
    Command,
    #[error("expected a PROXY v2 IPv4 or IPv6 TCP address")]
    Family,
    #[error("PROXY v2 header exceeds {MAX_HEADER_LEN} bytes")]
    TooLarge,
    #[error("invalid PROXY v2 TLV length")]
    Tlv,
}

/// A PROXY v2 command accepted on a trusted listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyCommand {
    Local,
    Forwarded(SocketAddr),
}

/// Parse one PROXY v2 header, returning the forwarded source and consumed bytes.
/// Trailing bytes belong to the stream. Only IPv4 and IPv6 TCP PROXY commands
/// supply a source address. Optional TLVs are checked for framing and ignored.
pub fn parse_v2(bytes: &[u8]) -> Result<(SocketAddr, usize), ProxyError> {
    match parse_v2_command(bytes)? {
        (ProxyCommand::Forwarded(source), consumed) => Ok((source, consumed)),
        (ProxyCommand::Local, _) => Err(ProxyError::Command),
    }
}

/// Parse a bounded PROXY v2 header, including LOCAL health checks.
/// The LOCAL payload is consumed without interpreting its address or TLV data.
pub fn parse_v2_command(bytes: &[u8]) -> Result<(ProxyCommand, usize), ProxyError> {
    let prefix = bytes.first_chunk::<PREFIX_LEN>().ok_or(ProxyError::Truncated)?;
    let (family, total_len) = prefix_info(prefix)?;
    let addresses_and_tlvs = bytes.get(PREFIX_LEN..total_len).ok_or(ProxyError::Truncated)?;
    let Some(family) = family else {
        return Ok((ProxyCommand::Local, total_len));
    };
    let (source, tlvs) = match family {
        Family::Ipv4 => {
            let ([a, b, c, d, _, _, _, _, port_high, port_low, _, _], tail) = addresses_and_tlvs
                .split_first_chunk::<12>()
                .ok_or(ProxyError::Truncated)?;
            (
                SocketAddr::from((
                    Ipv4Addr::new(*a, *b, *c, *d),
                    u16::from_be_bytes([*port_high, *port_low]),
                )),
                tail,
            )
        }
        Family::Ipv6 => {
            let (source, rest) = addresses_and_tlvs
                .split_first_chunk::<16>()
                .ok_or(ProxyError::Truncated)?;
            let (_, rest) = rest.split_first_chunk::<16>().ok_or(ProxyError::Truncated)?;
            let ([port_high, port_low, _, _], tail) =
                rest.split_first_chunk::<4>().ok_or(ProxyError::Truncated)?;
            (
                SocketAddr::from((
                    Ipv6Addr::from(*source),
                    u16::from_be_bytes([*port_high, *port_low]),
                )),
                tail,
            )
        }
    };
    validate_tlvs(tlvs)?;
    Ok((ProxyCommand::Forwarded(crate::canonical_addr(source)), total_len))
}

enum Family {
    Ipv4,
    Ipv6,
}

fn prefix_info(prefix: &[u8; PREFIX_LEN]) -> Result<(Option<Family>, usize), ProxyError> {
    if !prefix.starts_with(SIGNATURE) {
        return Err(ProxyError::Signature);
    }
    let [.., command, protocol, high, low] = *prefix;
    let payload_len = usize::from(u16::from_be_bytes([high, low]));
    if payload_len > MAX_HEADER_LEN - PREFIX_LEN {
        return Err(ProxyError::TooLarge);
    }
    match command {
        0x20 => return Ok((None, PREFIX_LEN + payload_len)),
        0x21 => (),
        _ => return Err(ProxyError::Command),
    }
    let (family, min_len) = match protocol {
        0x11 => (Family::Ipv4, 12),
        0x21 => (Family::Ipv6, 36),
        _ => return Err(ProxyError::Family),
    };
    if payload_len < min_len {
        return Err(ProxyError::Truncated);
    }
    Ok((Some(family), PREFIX_LEN + payload_len))
}

fn validate_tlvs(mut tlvs: &[u8]) -> Result<(), ProxyError> {
    while !tlvs.is_empty() {
        let ([_, high, low], tail) = tlvs.split_first_chunk::<3>().ok_or(ProxyError::Tlv)?;
        tlvs = tail
            .get(usize::from(u16::from_be_bytes([*high, *low]))..)
            .ok_or(ProxyError::Tlv)?;
    }
    Ok(())
}

pub(crate) async fn read_v2<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<ProxyCommand, crate::ConnectError> {
    let mut prefix = [0; PREFIX_LEN];
    stream.read_exact(&mut prefix).await.map_err(proxy_io)?;
    let (_, total_len) = prefix_info(&prefix)?;
    let mut buffer = [0; MAX_HEADER_LEN];
    if let Some(header) = buffer.get_mut(..total_len)
        && let Some((first, rest)) = header.split_at_mut_checked(PREFIX_LEN)
    {
        first.copy_from_slice(&prefix);
        stream.read_exact(rest).await.map_err(proxy_io)?;
        return Ok(parse_v2_command(header)?.0);
    }
    Err(ProxyError::TooLarge.into())
}

fn proxy_io(error: std::io::Error) -> crate::ConnectError {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        ProxyError::Truncated.into()
    } else {
        error.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A v2 header: the signature, `command`, `protocol`, the payload length, then `payload`.
    fn header(command: u8, protocol: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend_from_slice(&[command, protocol]);
        bytes.extend_from_slice(&u16::try_from(payload.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    /// An IPv4 TCP payload from 203.0.113.9:4242 to 198.51.100.1:443, then `tlvs`.
    fn ipv4(tlvs: &[u8]) -> Vec<u8> {
        let mut payload = vec![203, 0, 113, 9, 198, 51, 100, 1, 0x10, 0x92, 0x01, 0xBB];
        payload.extend_from_slice(tlvs);
        payload
    }

    /// NET-005: a listed proxy's PROXY v2 header gives the client's IPv4 or IPv6 TCP source
    /// address (an IPv4-mapped IPv6 one as IPv4); the bytes after the header belong to the stream.
    #[test]
    fn net_005_proxy_v2_gives_the_forwarded_source_and_leaves_the_stream() {
        let mut bytes = header(0x21, 0x11, &ipv4(&[]));
        let consumed = bytes.len();
        bytes.extend_from_slice(b"frame");
        assert_eq!(
            parse_v2(&bytes),
            Ok(("203.0.113.9:4242".parse().unwrap(), consumed))
        );

        let mut v6 = "2001:db8::7".parse::<Ipv6Addr>().unwrap().octets().to_vec();
        v6.extend_from_slice(&[0; 16]);
        v6.extend_from_slice(&[0x1F, 0x90, 0x01, 0xBB]);
        let bytes = header(0x21, 0x21, &v6);
        assert_eq!(parse_v2(&bytes), Ok(("[2001:db8::7]:8080".parse().unwrap(), 52)));

        let mut mapped = "::ffff:192.0.2.5".parse::<Ipv6Addr>().unwrap().octets().to_vec();
        mapped.extend_from_slice(&[0; 16]);
        mapped.extend_from_slice(&[0x00, 0x50, 0x01, 0xBB]);
        assert_eq!(
            parse_v2(&header(0x21, 0x21, &mapped)).map(|(source, _)| source),
            Ok("192.0.2.5:80".parse().unwrap())
        );
    }

    /// NET-005: optional TLVs after the addresses are checked for framing and ignored; a TLV whose
    /// length runs past the header, or a partial TLV header, is refused.
    #[test]
    fn net_005_proxy_v2_tlvs_are_framed_and_ignored() {
        let tlvs = [0x04, 0x00, 0x02, 0xAA, 0xBB, 0x05, 0x00, 0x00];
        let bytes = header(0x21, 0x11, &ipv4(&tlvs));
        assert_eq!(
            parse_v2(&bytes),
            Ok(("203.0.113.9:4242".parse().unwrap(), bytes.len()))
        );
        for bad in [
            &[0x04, 0x00, 0x03, 0xAA, 0xBB][..],
            &[0x04, 0x00][..],
            &[0x04][..],
        ] {
            assert_eq!(
                parse_v2(&header(0x21, 0x11, &ipv4(bad))),
                Err(ProxyError::Tlv),
                "{bad:?}"
            );
        }
    }

    /// NET-005: a LOCAL command (a proxy's health check) is consumed whole without an address,
    /// and is not a forwarded connection.
    #[test]
    fn net_005_proxy_v2_local_commands_are_consumed_without_an_address() {
        let bytes = header(0x20, 0x00, &[1, 2, 3]);
        assert_eq!(parse_v2_command(&bytes), Ok((ProxyCommand::Local, 19)));
        assert_eq!(parse_v2(&bytes), Err(ProxyError::Command));
        assert_eq!(
            parse_v2_command(&header(0x21, 0x11, &ipv4(&[]))),
            Ok((ProxyCommand::Forwarded("203.0.113.9:4242".parse().unwrap()), 28))
        );
    }

    /// NET-005: the header is bounded (at most 512 payload bytes) and refused, in this order, for
    /// a missing signature, an oversized payload, an unknown command, a non-TCP family, a payload
    /// too short for its addresses and a header cut short.
    #[test]
    fn net_005_proxy_v2_headers_are_bounded_and_refused_when_malformed() {
        assert_eq!(MAX_HEADER_LEN, 528);
        let largest = header(
            0x21,
            0x11,
            &ipv4(&[0x04, 0x01, 0xF1])
                .into_iter()
                .chain([0; 497])
                .collect::<Vec<_>>(),
        );
        assert_eq!(largest.len(), MAX_HEADER_LEN);
        assert!(parse_v2(&largest).is_ok());
        let mut oversized = header(0x21, 0x11, &ipv4(&[]));
        oversized[14..16].copy_from_slice(&513_u16.to_be_bytes());
        oversized.resize(PREFIX_LEN + 513, 0);
        assert_eq!(parse_v2(&oversized), Err(ProxyError::TooLarge));

        let mut unsigned = header(0x21, 0x11, &ipv4(&[]));
        unsigned[0] = b'X';
        assert_eq!(parse_v2(&unsigned), Err(ProxyError::Signature));
        for command in [0x00, 0x22, 0x11] {
            assert_eq!(
                parse_v2(&header(command, 0x11, &ipv4(&[]))),
                Err(ProxyError::Command),
                "{command:#x}"
            );
        }
        // UDP over IPv4, UDP over IPv6 and UNIX stream carry no TCP source.
        for protocol in [0x12, 0x22, 0x31] {
            assert_eq!(
                parse_v2(&header(0x21, protocol, &[0; 216])),
                Err(ProxyError::Family),
                "{protocol:#x}"
            );
        }
        assert_eq!(
            parse_v2(&header(0x21, 0x11, &[0; 11])),
            Err(ProxyError::Truncated)
        );
        assert_eq!(
            parse_v2(&header(0x21, 0x21, &[0; 35])),
            Err(ProxyError::Truncated)
        );
        let whole = header(0x21, 0x11, &ipv4(&[]));
        for cut in 0..whole.len() {
            assert_eq!(parse_v2(&whole[..cut]), Err(ProxyError::Truncated), "{cut}");
        }
    }
}
