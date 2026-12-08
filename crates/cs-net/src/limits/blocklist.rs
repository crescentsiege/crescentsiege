use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The most malformed lines reported individually per load; the rest are only counted.
const MAX_REPORTED_ISSUES: usize = 32;

/// A set of blocked addresses and CIDR ranges (LIM-004), IPv4 and IPv6.
/// IPv4-mapped IPv6 entries and addresses are treated as IPv4.
#[derive(Debug, Clone, Default)]
pub struct Blocklist {
    // One set of masked network addresses per prefix length, longest first.
    v4: Vec<(u32, HashSet<u32>)>,
    v6: Vec<(u32, HashSet<u128>)>,
    len: usize,
}

/// A malformed line, which is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlocklistIssue {
    /// One-based line number.
    pub line: usize,
    pub reason: &'static str,
}

/// The result of parsing a block list file.
#[derive(Debug, Clone, Default)]
pub struct ParsedBlocklist {
    pub list: Blocklist,
    /// Number of malformed lines skipped.
    pub skipped: usize,
    /// The first malformed lines, at most 32.
    pub issues: Vec<BlocklistIssue>,
}

impl Blocklist {
    /// Parse one entry per line: an address (`192.0.2.7`, `2001:db8::1`) or a CIDR
    /// range (`198.51.100.0/24`, `2001:db8::/32`). `#` starts a comment; blank lines
    /// are ignored. Host bits below the prefix are ignored. Malformed lines are
    /// skipped and reported; the rest still apply.
    pub fn parse(text: &[u8]) -> ParsedBlocklist {
        let mut parsed = ParsedBlocklist::default();
        for (index, line) in text.split(|&byte| byte == b'\n').enumerate() {
            let line = match line.iter().position(|&byte| byte == b'#') {
                Some(comment) => line.get(..comment).unwrap_or_default(),
                None => line,
            };
            let line = line.trim_ascii();
            if line.is_empty() {
                continue;
            }
            match parse_entry(line) {
                Ok((network, prefix)) => parsed.list.insert(network, prefix),
                Err(reason) => {
                    parsed.skipped += 1;
                    if parsed.issues.len() < MAX_REPORTED_ISSUES {
                        parsed.issues.push(BlocklistIssue {
                            line: index.saturating_add(1),
                            reason,
                        });
                    }
                }
            }
        }
        parsed
    }

    /// Whether the address is in any entry.
    pub fn contains(&self, ip: IpAddr) -> bool {
        match ip.to_canonical() {
            IpAddr::V4(ip) => {
                let ip = u32::from(ip);
                self.v4
                    .iter()
                    .any(|(prefix, set)| set.contains(&(ip & mask_v4(*prefix))))
            }
            IpAddr::V6(ip) => {
                let ip = u128::from(ip);
                self.v6
                    .iter()
                    .any(|(prefix, set)| set.contains(&(ip & mask_v6(*prefix))))
            }
        }
    }

    /// The number of distinct entries.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn insert(&mut self, network: IpAddr, prefix: u32) {
        let added = match network {
            IpAddr::V4(ip) => insert_masked(&mut self.v4, prefix, u32::from(ip) & mask_v4(prefix)),
            IpAddr::V6(ip) => insert_masked(&mut self.v6, prefix, u128::from(ip) & mask_v6(prefix)),
        };
        if added {
            self.len += 1;
        }
    }
}

fn insert_masked<T: std::hash::Hash + Eq>(
    sets: &mut Vec<(u32, HashSet<T>)>,
    prefix: u32,
    network: T,
) -> bool {
    let position = match sets.binary_search_by(|(existing, _)| prefix.cmp(existing)) {
        Ok(position) => position,
        Err(position) => {
            sets.insert(position, (prefix, HashSet::new()));
            position
        }
    };
    sets.get_mut(position).is_some_and(|(_, set)| set.insert(network))
}

fn mask_v4(prefix: u32) -> u32 {
    u32::MAX.checked_shl(32u32.saturating_sub(prefix)).unwrap_or(0)
}

fn mask_v6(prefix: u32) -> u128 {
    u128::MAX.checked_shl(128u32.saturating_sub(prefix)).unwrap_or(0)
}

fn parse_entry(line: &[u8]) -> Result<(IpAddr, u32), &'static str> {
    let text = std::str::from_utf8(line).map_err(|_| "not UTF-8")?;
    let (address, prefix) = match text.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (text, None),
    };
    let address: IpAddr = address.parse().map_err(|_| "invalid IP address")?;
    let max = if address.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
        None => max,
        // `u8::from_str` accepts a leading `+`; require plain digits.
        Some(digits)
            if !digits.is_empty() && digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            digits.parse::<u32>().map_err(|_| "invalid prefix length")?
        }
        Some(_) => return Err("invalid prefix length"),
    };
    if prefix > max {
        return Err("prefix length out of range");
    }
    Ok(canonical_entry(address, prefix))
}

/// Express an IPv4-mapped IPv6 entry as IPv4 when its prefix lies inside the mapped range.
fn canonical_entry(address: IpAddr, prefix: u32) -> (IpAddr, u32) {
    if let IpAddr::V6(v6) = address
        && prefix >= 96
        && let Some(v4) = mapped_v4(v6)
    {
        return (IpAddr::V4(v4), prefix - 96);
    }
    (address, prefix)
}

fn mapped_v4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    v6.to_ipv4_mapped()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn parses_addresses_ranges_and_skips_malformed_lines() {
        let text = b"# operators\n192.0.2.7\n  198.51.100.0/24  # office\n\n2001:db8::/32\n\
            ::ffff:203.0.113.0/120\nnot-an-ip\n10.0.0.0/33\n10.0.0.0/+8\n10.0.0.0/\n\xff\xfe\n0.0.0.0/0x\n\
            2001:db8:1::5\n10.1.2.3/8\n10.200.0.0/8\n";
        let parsed = Blocklist::parse(text);
        assert_eq!(parsed.skipped, 6);
        assert_eq!(
            parsed.issues.iter().map(|issue| issue.line).collect::<Vec<_>>(),
            [7, 8, 9, 10, 11, 12]
        );
        let list = parsed.list;
        // 10.1.2.3/8 and 10.200.0.0/8 collapse into one entry.
        assert_eq!(list.len(), 6);
        assert!(list.contains(ip("192.0.2.7")));
        assert!(!list.contains(ip("192.0.2.8")));
        assert!(list.contains(ip("198.51.100.255")));
        assert!(!list.contains(ip("198.51.101.0")));
        assert!(list.contains(ip("2001:db8:ffff::1")));
        assert!(!list.contains(ip("2001:db9::1")));
        assert!(list.contains(ip("203.0.113.9")));
        assert!(list.contains(ip("::ffff:192.0.2.7")));
        assert!(list.contains(ip("10.99.0.1")));
        assert!(list.contains(ip("2001:db8:1::5")));
    }

    #[test]
    fn zero_prefix_matches_everything_of_its_family() {
        let list = Blocklist::parse(b"0.0.0.0/0").list;
        assert!(list.contains(ip("255.255.255.255")));
        assert!(!list.contains(ip("::1")));
        let list = Blocklist::parse(b"::/0").list;
        assert!(list.contains(ip("::1")));
        assert!(!list.contains(ip("127.0.0.1")));
    }

    #[test]
    fn reports_at_most_32_issues_but_counts_all() {
        let text = "x\n".repeat(100);
        let parsed = Blocklist::parse(text.as_bytes());
        assert_eq!(parsed.skipped, 100);
        assert_eq!(parsed.issues.len(), MAX_REPORTED_ISSUES);
        assert!(parsed.list.is_empty());
    }
}
