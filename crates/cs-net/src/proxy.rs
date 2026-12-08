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
