use std::marker::PhantomData;

use crate::version::{duplicate_extension_name, validate_extension_name, validate_extension_names};
use crate::{Extension, SocialAction};

/// Why a message body could not be decoded or encoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WireError {
    #[error("unknown message ID for this direction")]
    UnknownMessage,
    #[error("value requires minor {since}, session uses {minor}")]
    TooNew { since: u16, minor: u16 },
    #[error("need {needed} bytes, only {remaining} remain")]
    Truncated { needed: usize, remaining: usize },
    #[error("length or count {actual} exceeds {max}")]
    Bound { actual: usize, max: usize },
    #[error("{remaining} trailing bytes")]
    TrailingBytes { remaining: usize },
    #[error("invalid UTF-8")]
    InvalidUtf8,
    #[error("non-finite float")]
    NonFinite,
    #[error("invalid boolean tag {0}")]
    InvalidBool(u8),
    #[error("invalid option tag {0}")]
    InvalidOption(u8),
    #[error("unknown {name} value {value}")]
    UnknownEnum { name: &'static str, value: u16 },
    #[error("invalid {field}: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    #[error("repeated slot {0}")]
    DuplicateSlot(u8),
}

/// A decode failure carrying the message ID for the connection's protocol error log (NET-022).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("message {id:#06x}: {reason}")]
pub struct DecodeError {
    pub id: u16,
    pub reason: WireError,
}

/// The message cannot be represented by this schema and negotiated minor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("message {id:#06x}: {reason}")]
pub struct EncodeError {
    pub id: u16,
    pub reason: WireError,
}

// A validation pass uses the same code as the materialization pass. Variable-length values
// stay empty during validation, so even an error in the final element costs no allocation.
pub(crate) struct Reader<'a> {
    input: &'a [u8],
    materialize: bool,
    pub(crate) minor: u16,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let (value, rest) = self.input.split_at_checked(len).ok_or(WireError::Truncated {
            needed: len,
            remaining: self.input.len(),
        })?;
        self.input = rest;
        Ok(value)
    }

    fn count<const MAX: usize>(&mut self) -> Result<usize, WireError> {
        let count = usize::from(u16::read(self)?);
        check_bound(count, MAX)?;
        Ok(count)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.input.is_empty()
    }

    // A trailing option in an embedded record ends before its fixed-width message suffix.
    pub(crate) fn before_fixed_suffix<T>(
        &mut self,
        suffix_size: usize,
        read: impl FnOnce(&mut Self) -> Result<T, WireError>,
    ) -> Result<T, WireError> {
        let remaining = self.input.len();
        let len = remaining.checked_sub(suffix_size).ok_or(WireError::Truncated {
            needed: suffix_size,
            remaining,
        })?;
        let input = self.take(len)?;
        let mut record = Self {
            input,
            materialize: self.materialize,
            minor: self.minor,
        };
        let value = read(&mut record)?;
        if !record.is_empty() {
            return Err(WireError::TrailingBytes {
                remaining: record.input.len(),
            });
        }
        Ok(value)
    }
}

pub(crate) fn check_minor(since: u16, minor: u16) -> Result<(), WireError> {
    if since > minor {
        return Err(WireError::TooNew { since, minor });
    }
    Ok(())
}

fn check_bound(actual: usize, max: usize) -> Result<(), WireError> {
    if actual > max {
        return Err(WireError::Bound { actual, max });
    }
    Ok(())
}

fn write_count<const MAX: usize>(count: usize, out: &mut Vec<u8>) -> Result<(), WireError> {
    check_bound(count, MAX)?;
    let count = u16::try_from(count).map_err(|_| WireError::Bound {
        actual: count,
        max: usize::from(u16::MAX),
    })?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

pub(crate) fn decode<T: Wire>(input: &[u8], minor: u16, since: u16) -> Result<T::Value, WireError> {
    let mut scan = Reader {
        input,
        materialize: false,
        minor,
    };
    check_minor(since, scan.minor)?;
    T::read(&mut scan)?;
    if !scan.is_empty() {
        return Err(WireError::TrailingBytes {
            remaining: scan.input.len(),
        });
    }
    T::read(&mut Reader {
        input,
        materialize: true,
        minor,
    })
}

pub(crate) trait Wire {
    type Value;
    const MIN_SIZE: usize;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError>;
    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError>;
}

macro_rules! integers {
    ($($ty:ty),+) => {$(
        impl Wire for $ty {
            type Value = Self;
            const MIN_SIZE: usize = size_of::<Self>();

            fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
                let bytes = reader.take(Self::MIN_SIZE)?;
                let bytes = bytes.try_into().map_err(|_| WireError::Truncated {
                    needed: Self::MIN_SIZE,
                    remaining: bytes.len(),
                })?;
                Ok(Self::from_le_bytes(bytes))
            }

            fn write(value: &Self, out: &mut Vec<u8>, _: u16) -> Result<(), WireError> {
                out.extend_from_slice(&value.to_le_bytes());
                Ok(())
            }
        }
    )+};
}
integers!(u8, u16, u32, u64, i8, i16, i32, i64);

fn finite(value: f32) -> Result<f32, WireError> {
    if !value.is_finite() {
        return Err(WireError::NonFinite);
    }
    Ok(value)
}

impl Wire for f32 {
    type Value = Self;
    const MIN_SIZE: usize = 4;

    fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        finite(Self::from_bits(u32::read(reader)?))
    }

    fn write(value: &Self, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        u32::write(&finite(*value)?.to_bits(), out, minor)
    }
}

#[allow(dead_code, reason = "NET-020 wire type exercised by the test catalogue")]
pub(crate) struct Vec3;

impl Wire for Vec3 {
    type Value = [f32; 3];
    const MIN_SIZE: usize = 3 * f32::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        Ok([f32::read(reader)?, f32::read(reader)?, f32::read(reader)?])
    }

    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        for component in value {
            f32::write(component, out, minor)?;
        }
        Ok(())
    }
}

impl Wire for bool {
    type Value = Self;
    const MIN_SIZE: usize = 1;

    fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        match u8::read(reader)? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(WireError::InvalidBool(tag)),
        }
    }

    fn write(value: &Self, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        u8::write(&u8::from(*value), out, minor)
    }
}

pub(crate) struct Text<const MAX: usize>;

impl<const MAX: usize> Text<MAX> {
    fn read_borrowed<'a>(reader: &mut Reader<'a>) -> Result<&'a str, WireError> {
        let count = reader.count::<MAX>()?;
        std::str::from_utf8(reader.take(count)?).map_err(|_| WireError::InvalidUtf8)
    }

    fn read_checked(
        reader: &mut Reader<'_>,
        check: impl FnOnce(&str) -> Result<(), WireError>,
    ) -> Result<String, WireError> {
        let text = Self::read_borrowed(reader)?;
        check(text)?;
        Ok(if reader.materialize {
            text.to_owned()
        } else {
            String::new()
        })
    }
}

impl<const MAX: usize> Wire for Text<MAX> {
    type Value = String;
    const MIN_SIZE: usize = 2;

    fn read(reader: &mut Reader<'_>) -> Result<String, WireError> {
        Self::read_checked(reader, |_| Ok(()))
    }

    fn write(value: &String, out: &mut Vec<u8>, _: u16) -> Result<(), WireError> {
        write_count::<MAX>(value.len(), out)?;
        out.extend_from_slice(value.as_bytes());
        Ok(())
    }
}

pub(crate) struct NoticeKind<const MAX: usize>;

impl<const MAX: usize> Wire for NoticeKind<MAX> {
    type Value = String;
    const MIN_SIZE: usize = Text::<MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<String, WireError> {
        Text::<MAX>::read_checked(reader, crate::constraints::check_notice_kind)
    }

    fn write(value: &String, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        crate::constraints::check_notice_kind(value)?;
        Text::<MAX>::write(value, out, minor)
    }
}

pub(crate) struct BoardMessage<const MAX: usize>;

impl<const MAX: usize> Wire for BoardMessage<MAX> {
    type Value = String;
    const MIN_SIZE: usize = Text::<MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<String, WireError> {
        Text::<MAX>::read_checked(reader, crate::constraints::check_board_message)
    }

    fn write(value: &String, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        crate::constraints::check_board_message(value)?;
        Text::<MAX>::write(value, out, minor)
    }
}

pub(crate) struct Bytes<const MAX: usize>;

impl<const MAX: usize> Bytes<MAX> {
    fn read_checked(
        reader: &mut Reader<'_>,
        check: impl FnOnce(usize) -> Result<(), WireError>,
    ) -> Result<Vec<u8>, WireError> {
        let count = reader.count::<MAX>()?;
        check(count)?;
        let value = reader.take(count)?;
        Ok(if reader.materialize {
            value.to_vec()
        } else {
            Vec::new()
        })
    }
}

impl<const MAX: usize> Wire for Bytes<MAX> {
    type Value = Vec<u8>;
    const MIN_SIZE: usize = 2;

    fn read(reader: &mut Reader<'_>) -> Result<Vec<u8>, WireError> {
        Self::read_checked(reader, |_| Ok(()))
    }

    fn write(value: &Vec<u8>, out: &mut Vec<u8>, _: u16) -> Result<(), WireError> {
        write_count::<MAX>(value.len(), out)?;
        out.extend_from_slice(value);
        Ok(())
    }
}

pub(crate) struct Optional<T>(PhantomData<T>);

impl<T: Wire> Wire for Optional<T> {
    type Value = Option<T::Value>;
    const MIN_SIZE: usize = 1;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        match u8::read(reader)? {
            0 => Ok(None),
            1 => Ok(Some(T::read(reader)?)),
            tag => Err(WireError::InvalidOption(tag)),
        }
    }

    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        if let Some(value) = value {
            u8::write(&1, out, minor)?;
            T::write(value, out, minor)
        } else {
            u8::write(&0, out, minor)
        }
    }
}

pub(crate) struct List<T, const MAX: usize>(PhantomData<T>);

impl<T: Wire, const MAX: usize> List<T, MAX> {
    fn read_checked(
        reader: &mut Reader<'_>,
        mut check: impl FnMut(&T::Value) -> Result<(), WireError>,
    ) -> Result<Vec<T::Value>, WireError> {
        Self::read_with(reader, |reader| {
            let entry = T::read(reader)?;
            check(&entry)?;
            Ok(entry)
        })
    }

    fn read_with<'a>(
        reader: &mut Reader<'a>,
        read: impl FnMut(&mut Reader<'a>) -> Result<T::Value, WireError>,
    ) -> Result<Vec<T::Value>, WireError> {
        let count = reader.count::<MAX>()?;
        Self::read_entries(reader, count, read)
    }

    fn read_entries<'a>(
        reader: &mut Reader<'a>,
        count: usize,
        mut read: impl FnMut(&mut Reader<'a>) -> Result<T::Value, WireError>,
    ) -> Result<Vec<T::Value>, WireError> {
        let needed = count.saturating_mul(T::MIN_SIZE);
        if needed > reader.input.len() {
            return Err(WireError::Truncated {
                needed,
                remaining: reader.input.len(),
            });
        }
        let mut entries = Vec::with_capacity(if reader.materialize { count } else { 0 });
        for _ in 0..count {
            let entry = read(reader)?;
            if reader.materialize {
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

pub(crate) struct NonemptyText<const MAX: usize>;

impl<const MAX: usize> NonemptyText<MAX> {
    fn check(value: &str) -> Result<(), WireError> {
        if value.is_empty() {
            return Err(WireError::InvalidField {
                field: "text",
                reason: "must not be empty",
            });
        }
        Ok(())
    }
}

impl<const MAX: usize> Wire for NonemptyText<MAX> {
    type Value = String;
    const MIN_SIZE: usize = Text::<MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<String, WireError> {
        Text::<MAX>::read_checked(reader, Self::check)
    }

    fn write(value: &String, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        Self::check(value)?;
        Text::<MAX>::write(value, out, minor)
    }
}

/// The two request ID lists have distinct entries. Clan IDs must be positive,
/// while a letter deletion batch must have at least one entry.
pub(crate) struct DistinctIds<T, const MAX: usize, const CLANS: bool>(PhantomData<T>);

impl<T: Copy + Default + Eq + Wire<Value = T>, const MAX: usize, const CLANS: bool> Wire
    for DistinctIds<T, MAX, CLANS>
{
    type Value = Vec<T>;
    const MIN_SIZE: usize = List::<T, MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<Vec<T>, WireError> {
        let count = reader.count::<MAX>()?;
        Self::check_count(count)?;
        if reader.materialize {
            return List::<T, MAX>::read_entries(reader, count, T::read);
        }
        let mut seen = [None; MAX];
        List::<T, MAX>::read_entries(reader, count, |reader| {
            let id = T::read(reader)?;
            for entry in &mut seen {
                if *entry == Some(id) {
                    return Err(Self::invalid_id());
                }
                if entry.is_none() {
                    Self::check_id(id)?;
                    *entry = Some(id);
                    break;
                }
            }
            Ok(id)
        })
    }

    fn write(value: &Vec<T>, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        check_bound(value.len(), MAX)?;
        Self::check_count(value.len())?;
        let mut remaining = value.as_slice();
        while let Some((id, rest)) = remaining.split_first() {
            Self::check_id(*id)?;
            if rest.contains(id) {
                return Err(Self::invalid_id());
            }
            remaining = rest;
        }
        List::<T, MAX>::write(value, out, minor)
    }
}

impl<T: Default + Eq, const MAX: usize, const CLANS: bool> DistinctIds<T, MAX, CLANS> {
    fn check_count(count: usize) -> Result<(), WireError> {
        if !CLANS && count == 0 {
            return Err(WireError::InvalidField {
                field: "ids",
                reason: "must not be empty",
            });
        }
        Ok(())
    }

    fn check_id(id: T) -> Result<(), WireError> {
        if CLANS && id == T::default() {
            return Err(Self::invalid_id());
        }
        Ok(())
    }

    fn invalid_id() -> WireError {
        WireError::InvalidField {
            field: if CLANS { "clans" } else { "ids" },
            reason: if CLANS {
                "clan IDs must be positive and distinct"
            } else {
                "letter IDs must be distinct"
            },
        }
    }
}

pub(crate) struct SymbolBytes<const MAX: usize>;

impl<const MAX: usize> SymbolBytes<MAX> {
    fn check(count: usize, dimensions: Option<(u8, u8)>) -> Result<(), WireError> {
        let expected = if let Some((width, height)) = dimensions {
            crate::constraints::check_range(width, 8, 64, "width")?;
            crate::constraints::check_range(height, 8, 64, "height")?;
            usize::from(width) * usize::from(height) * 4
        } else {
            0
        };
        if count != expected {
            return Err(WireError::InvalidField {
                field: "pixels",
                reason: "length disagrees with the symbol dimensions or cleared version",
            });
        }
        Ok(())
    }

    pub(crate) fn read(reader: &mut Reader<'_>, dimensions: Option<(u8, u8)>) -> Result<Vec<u8>, WireError> {
        Bytes::<MAX>::read_checked(reader, |count| Self::check(count, dimensions))
    }

    pub(crate) fn write(
        value: &Vec<u8>,
        out: &mut Vec<u8>,
        minor: u16,
        dimensions: Option<(u8, u8)>,
    ) -> Result<(), WireError> {
        check_bound(value.len(), MAX)?;
        Self::check(value.len(), dimensions)?;
        Bytes::<MAX>::write(value, out, minor)
    }
}

pub(crate) struct SocialResultList<T, const MAX: usize>(PhantomData<T>);

impl<T: Wire, const MAX: usize> SocialResultList<T, MAX> {
    pub(crate) fn limit(action: SocialAction) -> usize {
        match action {
            SocialAction::MailDelete => MAX,
            SocialAction::MailTake => 1,
            _ => 0,
        }
    }

    pub(crate) fn read(reader: &mut Reader<'_>, action: SocialAction) -> Result<Vec<T::Value>, WireError> {
        let count = reader.count::<MAX>()?;
        check_bound(count, Self::limit(action))?;
        List::<T, MAX>::read_entries(reader, count, T::read)
    }

    pub(crate) fn write(
        value: &Vec<T::Value>,
        out: &mut Vec<u8>,
        minor: u16,
        action: SocialAction,
    ) -> Result<(), WireError> {
        check_bound(value.len(), Self::limit(action))?;
        List::<T, MAX>::write(value, out, minor)
    }
}

impl<T: Wire, const MAX: usize> Wire for List<T, MAX> {
    type Value = Vec<T::Value>;
    const MIN_SIZE: usize = 2;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        Self::read_checked(reader, |_| Ok(()))
    }

    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        write_count::<MAX>(value.len(), out)?;
        for entry in value {
            T::write(entry, out, minor)?;
        }
        Ok(())
    }
}

pub(crate) struct ExtensionNames<const MAX: usize>;

impl<const MAX: usize> Wire for ExtensionNames<MAX> {
    type Value = Vec<Extension>;
    const MIN_SIZE: usize = List::<Extension, MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        if reader.materialize {
            return List::<Extension, MAX>::read(reader);
        }
        let mut names = [None; MAX];
        List::<Extension, MAX>::read_with(reader, |reader| {
            let mut prefix = Reader {
                input: reader.input,
                materialize: false,
                minor: reader.minor,
            };
            let entry = Extension::read(reader)?;
            // The generated codec already checked the name's schema bound. Borrow the
            // first field for comparison while strings are empty in the validation pass.
            let name = Text::<{ u16::MAX as usize }>::read_borrowed(&mut prefix)?;
            validate_extension_name(name)?;
            let slot = names
                .iter_mut()
                .find(|slot| slot.is_none_or(|seen| seen == name))
                .ok_or(WireError::Bound {
                    actual: MAX.saturating_add(1),
                    max: MAX,
                })?;
            if slot.replace(name).is_some() {
                return Err(duplicate_extension_name());
            }
            Ok(entry)
        })
    }

    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        check_bound(value.len(), MAX)?;
        validate_extension_names(value)?;
        List::<Extension, MAX>::write(value, out, minor)
    }
}

pub(crate) trait Slot {
    fn slot(&self) -> u8;
}

pub(crate) struct UniqueSlots<T, const MAX: usize>(PhantomData<T>);

impl<T: Wire<Value: Slot>, const MAX: usize> Wire for UniqueSlots<T, MAX> {
    type Value = Vec<T::Value>;
    const MIN_SIZE: usize = List::<T, MAX>::MIN_SIZE;

    fn read(reader: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        List::<T, MAX>::read_checked(reader, check_slots())
    }

    fn write(value: &Self::Value, out: &mut Vec<u8>, minor: u16) -> Result<(), WireError> {
        check_bound(value.len(), MAX)?;
        value.iter().try_for_each(check_slots())?;
        List::<T, MAX>::write(value, out, minor)
    }
}

fn check_slots<T: Slot>() -> impl FnMut(&T) -> Result<(), WireError> {
    let mut low = 0_u128;
    let mut high = 0_u128;
    move |entry| {
        let slot = entry.slot();
        let (seen, mask) = if slot < 128 {
            (&mut low, 1 << slot)
        } else {
            (&mut high, 1 << (slot - 128))
        };
        if *seen & mask != 0 {
            return Err(WireError::DuplicateSlot(slot));
        }
        *seen |= mask;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        ClientMessage, CreateAccount, ServerMessage, WireError, client_message_info, server_message_info,
    };

    fn create_account_body(account: &[u8], password: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for field in [account, password] {
            body.extend_from_slice(&u16::try_from(field.len()).unwrap().to_le_bytes());
            body.extend_from_slice(field);
        }
        body
    }

    /// ARCH-070: every message has a maximum size from its field bounds, and the decoder
    /// refuses an over-long field or count from its length prefix, before it allocates.
    #[test]
    fn arch_070_every_message_is_bounded_and_bounds_are_checked_before_allocating() {
        for &id in ClientMessage::IDS {
            let info = client_message_info(id).unwrap();
            assert!(info.max_body_len <= usize::from(u16::MAX) * 16, "{}", info.name);
        }
        for &id in ServerMessage::IDS {
            assert!(server_message_info(id).is_some());
        }
        let id = ClientMessage::CreateAccount(CreateAccount {
            account: String::new(),
            password: String::new(),
        })
        .id();
        let info = client_message_info(id).unwrap();
        // string<32> and string<128>, each behind a two-byte length.
        assert_eq!(info.max_body_len, 2 + 32 + 2 + 128);

        let longest = create_account_body(&[b'a'; 32], &[b'p'; 128]);
        assert_eq!(longest.len(), info.max_body_len);
        assert!(ClientMessage::decode(id, &longest, 0).is_ok());

        // One byte over the field's bound, with the bytes present.
        let over = create_account_body(&[b'a'; 33], b"password");
        // A length that promises 65,535 bytes that never arrive: the bound answers, not the
        // missing bytes, and nothing was reserved for them.
        let promised = [0xff, 0xff];
        for (body, actual) in [(over.as_slice(), 33), (promised.as_slice(), 65_535)] {
            let stats = allocation_counter::measure(|| {
                let error = ClientMessage::decode(id, body, 0).unwrap_err();
                assert_eq!(error.id, id);
                assert_eq!(error.reason, WireError::Bound { actual, max: 32 });
            });
            assert_eq!(stats.count_total, 0);
        }
        // A body longer than the fields allow is refused too.
        let mut trailing = longest;
        trailing.push(0);
        assert_eq!(
            ClientMessage::decode(id, &trailing, 0).unwrap_err().reason,
            WireError::TrailingBytes { remaining: 1 }
        );
        // The encoder holds the sender to the same bounds.
        let error = ClientMessage::CreateAccount(CreateAccount {
            account: "a".repeat(33),
            password: String::new(),
        })
        .encode(0)
        .unwrap_err();
        assert_eq!(error.reason, WireError::Bound { actual: 33, max: 32 });
    }

    /// ARCH-110: protocol text is UTF-8. Multi-byte text round-trips with its bound counted in
    /// bytes, and bytes that are not UTF-8 are refused without allocating.
    #[test]
    fn arch_110_protocol_text_is_utf8_and_other_bytes_are_refused() {
        let message = ClientMessage::CreateAccount(CreateAccount {
            account: "Zoë→月".to_owned(),
            password: "pässword".to_owned(),
        });
        let body = message.encode(0).unwrap();
        assert_eq!(
            body.get(..2),
            Some(&[10_u8, 0][..]),
            "the length is in UTF-8 bytes"
        );
        assert_eq!(body.get(2..12), Some("Zoë→月".as_bytes()));
        assert_eq!(ClientMessage::decode(message.id(), &body, 0).unwrap(), message);

        // A legacy code page byte, a cut multi-byte sequence and a surrogate are not UTF-8.
        for invalid in [&[0xe9_u8][..], &[0xe6, 0x9c], &[0xed, 0xa0, 0x80]] {
            let body = create_account_body(invalid, b"password");
            let stats = allocation_counter::measure(|| {
                let error = ClientMessage::decode(message.id(), &body, 0).unwrap_err();
                assert_eq!(error.reason, WireError::InvalidUtf8);
            });
            assert_eq!(stats.count_total, 0);
        }
        // The byte bound counts encoded bytes, not characters: 11 three-byte characters exceed 32.
        let wide = ClientMessage::CreateAccount(CreateAccount {
            account: "月".repeat(11),
            password: String::new(),
        });
        assert_eq!(
            wide.encode(0).unwrap_err().reason,
            WireError::Bound { actual: 33, max: 32 }
        );
    }
}
