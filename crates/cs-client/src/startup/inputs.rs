//! Small, bounded inputs from the launcher.

use std::{fmt, num::NonZeroU64, str};

use cs_pack_core::Channel;
use subtle::ConstantTimeEq;

const TOKEN_LEN: usize = 64;
pub const MAX_TOKEN_BYTES: u64 = TOKEN_LEN as u64;
pub const MAX_CURRENT_BYTES: u64 = 54; // channel, space, u64 in decimal, newline

/// The launcher's 32 random bytes in their on-disk lowercase hex encoding.
pub struct LaunchToken([u8; TOKEN_LEN]);

impl fmt::Debug for LaunchToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("LaunchToken([redacted])")
    }
}

impl LaunchToken {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let digits: [u8; TOKEN_LEN] = bytes.try_into().ok()?;
        digits
            .iter()
            .all(|byte| matches!(*byte, b'0'..=b'9' | b'a'..=b'f'))
            .then_some(Self(digits))
    }

    pub(super) fn matches(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

pub(super) fn parse_current(bytes: &[u8]) -> Option<(Channel, NonZeroU64)> {
    if bytes.len() as u64 > MAX_CURRENT_BYTES {
        return None;
    }
    let (channel, number) = str::from_utf8(bytes).ok()?.strip_suffix('\n')?.split_once(' ')?;
    if channel.len() > 32 || channel.starts_with('-') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((channel.parse().ok()?, number.parse().ok()?))
}
