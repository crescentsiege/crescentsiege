use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::{MessageClass, SessionState};

const MAX_TYPE_DEPTH: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    #[error("invalid schema TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid schema: {0}")]
    Invalid(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Schema {
    pub version: Version,
    #[serde(default)]
    pub entity_state_bits: BTreeMap<String, u32>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
    #[serde(default)]
    pub enums: Vec<Enum>,
    #[serde(default)]
    pub structs: Vec<Struct>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Version {
    pub major: u16,
    pub minor: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Alias {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    #[allow(dead_code, reason = "documentation is consumed by the build script")]
    pub doc: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Enum {
    pub name: String,
    pub repr: Repr,
    pub extensible: bool,
    pub values: Vec<Variant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Repr {
    U8,
    U16,
}

impl Repr {
    pub fn maximum(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Variant {
    pub name: String,
    pub value: u16,
    pub since: u16,
    pub payload: Option<Type>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Struct {
    pub name: String,
    pub fields: Vec<Field>,
    #[allow(dead_code, reason = "documentation is consumed by the build script")]
    pub doc: Option<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    pub since: u16,
    #[serde(default)]
    pub trailing: bool,
    #[serde(default)]
    pub sensitive: bool,
    pub range: Option<NumericRange>,
    pub encode_range: Option<NumericRange>,
    pub check: Option<FieldCheck>,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged)]
pub(crate) enum NumericRange {
    Integer([i64; 2]),
    Float([f32; 2]),
    IntegerMinimum { min: i64 },
}

impl NumericRange {
    fn valid_for(self, scalar: Scalar) -> bool {
        match self {
            Self::Integer([min, max]) => min <= max && scalar.can_bound(min, max),
            Self::IntegerMinimum { min } => {
                matches!(scalar, Scalar::Integer { .. }) && scalar.can_bound(min, min)
            }
            Self::Float([min, max]) => {
                matches!(scalar, Scalar::Float | Scalar::Vec3)
                    && min.is_finite()
                    && max.is_finite()
                    && min <= max
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FieldCheck {
    NoticeKind,
    UniqueSlots,
    ExtensionNames,
    BoardMessage,
    NonemptyText,
    SymbolClans,
    MailDeleteIds,
    SymbolPixels,
    ClanSymbolPixels,
    SocialResultIds,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Message {
    pub id: u16,
    pub name: String,
    pub direction: MessageDirection,
    pub states: Vec<SessionState>,
    pub server_states: Option<Vec<SessionState>>,
    pub transition: Option<Transition>,
    pub check: Option<MessageCheck>,
    pub client_check: Option<ClientMessageCheck>,
    pub reliable: bool,
    pub class: MessageClass,
    pub since: u16,
    pub fields: Vec<Field>,
}

impl Message {
    pub fn fixed_minor_zero(&self) -> bool {
        matches!(self.name.as_str(), "Hello" | "HelloOk")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Transition {
    State(SessionState),
    ByRole {
        login: SessionState,
        world: SessionState,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MessageCheck {
    EntitySpawn,
    NoticeText,
    CreateCharacterSummary,
    MoneyMove,
    ServiceResult,
    SkillReset,
    NpcPromptAnswer,
    StatReset,
    QuestList,
    BoardList,
    SaleBoardList,
    ClanWarTarget,
    ClanDonationAmount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClientMessageCheck {
    ClosedReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MessageDirection {
    ClientToServer,
    ServerToClient,
    Both,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub(crate) enum Type {
    Scalar(Scalar),
    Text(u16),
    Bytes(u16),
    List(Box<Type>, u16),
    Optional(Box<Type>),
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scalar {
    Integer { signed: bool, bytes: usize },
    Bool,
    Float,
    Vec3,
}

impl Scalar {
    fn parse(value: &str) -> Option<Self> {
        let (first, bits) = value.split_at_checked(1)?;
        let signed = match first {
            "i" => true,
            "u" => false,
            _ => return None,
        };
        let bytes = match bits {
            "8" => 1,
            "16" => 2,
            "32" => 4,
            "64" => 8,
            _ => return None,
        };
        Some(Self::Integer { signed, bytes })
    }

    fn size(self) -> usize {
        match self {
            Self::Integer { bytes, .. } => bytes,
            Self::Bool => 1,
            Self::Float => 4,
            Self::Vec3 => 12,
        }
    }

    fn can_bound(self, min: i64, max: i64) -> bool {
        match self {
            Self::Integer { signed, bytes } => {
                let bits = bytes * 8;
                let (lower, upper) = if signed {
                    let limit = 1_i128 << (bits - 1);
                    (-limit, limit - 1)
                } else {
                    (0, (1_i128 << bits) - 1)
                };
                i128::from(min) >= lower && i128::from(max) <= upper
            }
            Self::Float | Self::Vec3 => true,
            Self::Bool => false,
        }
    }
}

impl TryFrom<String> for Type {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value, 0)
    }
}

impl Type {
    pub fn inner_option(&self) -> &Self {
        match self {
            Self::Optional(inner) => inner,
            _ => self,
        }
    }

    fn parse(input: &str, depth: usize) -> Result<Self, String> {
        if depth >= MAX_TYPE_DEPTH {
            return Err("wire type is nested too deeply".to_owned());
        }
        let input = input.trim();
        let invalid = || format!("invalid wire type {input:?}");
        let bound = |s: &str| s.trim().parse::<u16>().map_err(|_| invalid());
        if let Some((outer, args)) = input.split_once('<') {
            let args = args.strip_suffix('>').ok_or_else(invalid)?;
            return match outer.trim() {
                "string" => Ok(Self::Text(bound(args)?)),
                "bytes" => Ok(Self::Bytes(bound(args)?)),
                "option" => Ok(Self::Optional(Box::new(Self::parse(args, depth + 1)?))),
                "list" => {
                    let (element, max) = args.rsplit_once(',').ok_or_else(invalid)?;
                    Ok(Self::List(
                        Box::new(Self::parse(element, depth + 1)?),
                        bound(max)?,
                    ))
                }
                _ => Err(invalid()),
            };
        }
        match input {
            "bool" => Ok(Self::Scalar(Scalar::Bool)),
            "f32" => Ok(Self::Scalar(Scalar::Float)),
            "vec3" => Ok(Self::Scalar(Scalar::Vec3)),
            name if type_name(name) => Ok(Self::Named(name.to_owned())),
            _ => Scalar::parse(input).map(Self::Scalar).ok_or_else(invalid),
        }
    }
}

fn type_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_alphanumeric())
        && !matches!(
            name,
            "Self" | "ClientMessage" | "ServerMessage" | "Option" | "Vec" | "String" | "Result"
        )
}

fn field_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !matches!(name, "self" | "super" | "crate")
}

impl Schema {
    pub fn parse(source: &str) -> Result<Self, SchemaError> {
        Ok(toml::from_str(source)?)
    }

    /// Validate the catalogue before code generation and compute the maximum encoded body lengths.
    pub fn validate(&self) -> Result<BTreeMap<&str, usize>, SchemaError> {
        let mut sizes = Sizes::default();
        if self.entity_state_bits.keys().any(|name| !field_name(name)) {
            return invalid("invalid entity state bit name".to_owned());
        }
        for alias in &self.aliases {
            sizes.insert(&alias.name, Named::Alias(&alias.ty))?;
        }
        for definition in &self.enums {
            let repr_max = match definition.repr {
                Repr::U8 => u16::from(u8::MAX),
                Repr::U16 => u16::MAX,
            };
            let mut names = BTreeSet::new();
            let mut values = BTreeSet::new();
            if definition.values.is_empty() {
                return invalid(format!("enum {} has no variants", definition.name));
            }
            for variant in &definition.values {
                // Rust reserves Self, so the wire variant "self" uses Self_.
                if !(type_name(&variant.name) || variant.name == "Self_") || !names.insert(&variant.name) {
                    return invalid(format!(
                        "invalid or duplicate variant {}.{}",
                        definition.name, variant.name
                    ));
                }
                if variant.since != 0 && !definition.extensible {
                    return invalid(format!(
                        "closed enum variant {}.{} must be present from minor 0",
                        definition.name, variant.name
                    ));
                }
                if variant.value > repr_max
                    || !values.insert(variant.value)
                    || variant.since > self.version.minor
                {
                    return invalid(format!(
                        "invalid discriminant or version for {}.{}",
                        definition.name, variant.name
                    ));
                }
            }
            sizes.insert(&definition.name, Named::Enum(definition))?;
        }
        for definition in &self.structs {
            validate_fields(&definition.name, &definition.fields, self.version.minor, None)?;
            sizes.insert(&definition.name, Named::Struct(&definition.fields))?;
        }
        let names: Vec<_> = sizes.types.keys().copied().collect();
        for name in names {
            sizes.named(name, 0)?;
        }
        for definition in &self.enums {
            for variant in &definition.values {
                if variant
                    .payload
                    .as_ref()
                    .is_some_and(|ty| sizes.has_trailing_struct(ty))
                {
                    return invalid(format!(
                        "enum payload {}.{} cannot have trailing fields",
                        definition.name, variant.name
                    ));
                }
            }
        }
        for alias in &self.aliases {
            if sizes.has_trailing_struct(&alias.ty) {
                return invalid(format!(
                    "alias {} refers to a struct with trailing fields",
                    alias.name
                ));
            }
        }
        for definition in &self.structs {
            sizes.validate_framing(&definition.name, &definition.fields, false)?;
        }
        let mut bounds = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for message in &self.messages {
            if !matches!(message.id, 0x0001..=0x11FF | 0x7000..=0x7FFF) || !ids.insert(message.id) {
                return invalid(format!("reserved or duplicate message ID {:#06x}", message.id));
            }
            if !type_name(&message.name)
                || sizes.types.contains_key(message.name.as_str())
                || bounds.contains_key(message.name.as_str())
            {
                return invalid(format!("invalid or duplicate message name {}", message.name));
            }
            if message.since > self.version.minor
                || (message.fixed_minor_zero() && message.since != 0)
                || message.states.is_empty()
                || message.states.iter().collect::<BTreeSet<_>>().len() != message.states.len()
            {
                return invalid(format!("invalid version or states for {}", message.name));
            }
            if message.transition.is_some() && message.direction == MessageDirection::ClientToServer {
                return invalid(format!(
                    "client-only message {} has a server transition",
                    message.name
                ));
            }
            if let Some(states) = &message.server_states
                && (message.direction != MessageDirection::Both
                    || states.is_empty()
                    || states.iter().collect::<BTreeSet<_>>().len() != states.len())
            {
                return invalid(format!("invalid server states for {}", message.name));
            }
            if let Some(ClientMessageCheck::ClosedReason) = message.client_check {
                let has_close_reason = message.fields.iter().any(|field| {
                    let Type::Named(name) = &field.ty else {
                        return false;
                    };
                    field.name == "reason"
                        && matches!(sizes.types.get(name.as_str()), Some(Named::Enum(reasons))
                            if reasons.values.iter().any(|variant| variant.name == "Closed"
                                && variant.since == 0 && variant.payload.is_none()))
                });
                if message.direction != MessageDirection::Both || !has_close_reason {
                    return invalid(format!("invalid client close reason check for {}", message.name));
                }
            }
            validate_fields(
                &message.name,
                &message.fields,
                if message.fixed_minor_zero() {
                    0
                } else {
                    self.version.minor
                },
                Some(message.since),
            )?;
            sizes.validate_framing(&message.name, &message.fields, true)?;
            let max = sizes.fields(&message.fields, 0)?;
            if u32::try_from(max).is_err() {
                return invalid(format!("{} body exceeds a u32 frame length", message.name));
            }
            bounds.insert(message.name.as_str(), max);
        }
        Ok(bounds)
    }
}

fn validate_fields(
    owner: &str,
    fields: &[Field],
    current: u16,
    introduced: Option<u16>,
) -> Result<(), SchemaError> {
    let mut names = BTreeSet::new();
    let mut trailing_since = None;
    for field in fields {
        if !field_name(&field.name) || !names.insert(&field.name) || field.since > current {
            return invalid(format!("invalid field declaration {owner}.{}", field.name));
        }
        if introduced.is_none() && field.since != 0 {
            return invalid(format!(
                "struct field {owner}.{} must be present from minor 0",
                field.name
            ));
        }
        if field.trailing {
            if !matches!(field.ty, Type::Optional(_))
                || trailing_since.is_some_and(|earlier| field.since < earlier)
            {
                return invalid(format!("invalid trailing option {owner}.{}", field.name));
            }
            trailing_since = Some(field.since);
        } else if trailing_since.is_some() || introduced.is_some_and(|minor| field.since > minor) {
            return invalid(format!(
                "non-trailing field {owner}.{} must be present from the first minor",
                field.name
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Named<'a> {
    Alias(&'a Type),
    Enum(&'a Enum),
    Struct(&'a [Field]),
}

fn has_prior_field(fields: &[Field], index: usize, name: &str, ty: &str) -> bool {
    fields
        .iter()
        .take(index)
        .any(|field| field.name == name && Type::try_from(ty.to_owned()).is_ok_and(|ty| ty == field.ty))
}

#[derive(Default)]
struct Sizes<'a> {
    types: BTreeMap<&'a str, Named<'a>>,
    known: BTreeMap<&'a str, usize>,
    visiting: BTreeSet<&'a str>,
}

impl<'a> Sizes<'a> {
    fn scalar(&self, ty: &Type) -> Option<Scalar> {
        match ty {
            Type::Scalar(scalar) => Some(*scalar),
            Type::Named(name) => match self.types.get(name.as_str())? {
                Named::Alias(ty) => self.scalar(ty),
                _ => None,
            },
            _ => None,
        }
    }

    fn has_trailing_struct(&self, ty: &Type) -> bool {
        match ty {
            Type::List(inner, _) | Type::Optional(inner) => self.has_trailing_struct(inner),
            Type::Named(name) => match self.types.get(name.as_str()) {
                Some(Named::Struct(fields)) => fields.last().is_some_and(|field| field.trailing),
                _ => false,
            },
            _ => false,
        }
    }

    fn validate_framing(&self, owner: &str, fields: &[Field], message: bool) -> Result<(), SchemaError> {
        for (index, field) in fields.iter().enumerate() {
            if self.has_trailing_struct(&field.ty) {
                let suffix = fields.get(index + 1..).unwrap_or_default();
                if !message
                    || !matches!(field.ty, Type::Named(_))
                    || suffix.iter().any(|next| self.scalar(&next.ty).is_none())
                {
                    return invalid(format!(
                        "struct with trailing fields {}.{} needs a fixed-width message suffix",
                        owner, field.name
                    ));
                }
            }
            let ty = field.ty.inner_option();
            if field.range.is_some() && field.encode_range.is_some() {
                return invalid(format!("multiple numeric ranges for {owner}.{}", field.name));
            }
            if let Some(range) = field.range.or(field.encode_range)
                && !self.scalar(ty).is_some_and(|scalar| range.valid_for(scalar))
            {
                return invalid(format!("invalid numeric range for {owner}.{}", field.name));
            }
            let valid_check = match field.check {
                None => true,
                Some(FieldCheck::NoticeKind | FieldCheck::BoardMessage) => matches!(field.ty, Type::Text(_)),
                Some(FieldCheck::NonemptyText) => {
                    matches!(&field.ty, Type::Text(_))
                        || matches!(&field.ty, Type::Named(name)
                            if matches!(self.types.get(name.as_str()), Some(Named::Alias(Type::Text(_)))))
                }
                Some(FieldCheck::SymbolClans | FieldCheck::MailDeleteIds | FieldCheck::SocialResultIds) => {
                    matches!(&field.ty, Type::List(element, _) if self.scalar(element) == Some(Scalar::Integer {
                        signed: false,
                        bytes: if field.check == Some(FieldCheck::SymbolClans) { 4 } else { 8 },
                    })) && (field.check != Some(FieldCheck::SocialResultIds)
                        || has_prior_field(fields, index, "action", "SocialAction"))
                }
                Some(FieldCheck::SymbolPixels | FieldCheck::ClanSymbolPixels) => {
                    matches!(field.ty, Type::Bytes(_))
                        && has_prior_field(fields, index, "width", "u8")
                        && has_prior_field(fields, index, "height", "u8")
                        && (field.check != Some(FieldCheck::ClanSymbolPixels)
                            || has_prior_field(fields, index, "version", "u16"))
                }
                Some(FieldCheck::ExtensionNames) => matches!(&field.ty, Type::List(element, _)
                    if matches!(element.as_ref(), Type::Named(name) if name == "Extension")
                        && matches!(self.types.get("Extension"), Some(Named::Struct(fields))
                            if matches!(fields.first(), Some(name)
                                if name.name == "name" && matches!(name.ty, Type::Text(_))))),
                Some(FieldCheck::UniqueSlots) => matches!(ty, Type::List(element, _)
                    if matches!(element.as_ref(), Type::Named(name)
                        if matches!(self.types.get(name.as_str()), Some(Named::Struct(fields))
                            if fields.iter().any(|slot| slot.name == "slot"
                                && self.scalar(&slot.ty) == Some(Scalar::Integer { signed: false, bytes: 1 }))))),
            };
            if !valid_check {
                return invalid(format!("invalid field check for {owner}.{}", field.name));
            }
        }
        Ok(())
    }

    fn insert(&mut self, name: &'a str, ty: Named<'a>) -> Result<(), SchemaError> {
        if !type_name(name) || self.types.insert(name, ty).is_some() {
            return invalid(format!("invalid or duplicate type name {name}"));
        }
        Ok(())
    }

    fn named(&mut self, name: &str, depth: usize) -> Result<usize, SchemaError> {
        if let Some(&max) = self.known.get(name) {
            return Ok(max);
        }
        let (&name, &ty) = self
            .types
            .get_key_value(name)
            .ok_or_else(|| SchemaError::Invalid(format!("unknown type {name}")))?;
        if depth >= MAX_TYPE_DEPTH || !self.visiting.insert(name) {
            return invalid(format!("recursive or deeply nested type {name}"));
        }
        let max = match ty {
            Named::Alias(ty) => self.ty(ty, depth + 1)?,
            Named::Enum(definition) => {
                let mut max_payload = 0;
                for variant in &definition.values {
                    if let Some(ty) = &variant.payload {
                        max_payload = max_payload.max(self.ty(ty, depth + 1)?);
                    }
                }
                definition
                    .repr
                    .maximum()
                    .checked_add(max_payload)
                    .ok_or_else(size_overflow)?
            }
            Named::Struct(fields) => self.fields(fields, depth + 1)?,
        };
        self.visiting.remove(name);
        self.known.insert(name, max);
        Ok(max)
    }

    fn fields(&mut self, fields: &[Field], depth: usize) -> Result<usize, SchemaError> {
        let mut max = 0usize;
        for field in fields {
            max = max
                .checked_add(self.ty(&field.ty, depth)?)
                .ok_or_else(size_overflow)?;
        }
        Ok(max)
    }

    fn ty(&mut self, ty: &Type, depth: usize) -> Result<usize, SchemaError> {
        if depth >= MAX_TYPE_DEPTH {
            return invalid("wire type is nested too deeply".to_owned());
        }
        match ty {
            Type::Scalar(scalar) => Ok(scalar.size()),
            Type::Text(max) | Type::Bytes(max) => Ok(2 + usize::from(*max)),
            Type::List(element, count) => self
                .ty(element, depth + 1)?
                .checked_mul(usize::from(*count))
                .and_then(|n| n.checked_add(2))
                .ok_or_else(size_overflow),
            Type::Optional(inner) => self
                .ty(inner, depth + 1)?
                .checked_add(1)
                .ok_or_else(size_overflow),
            Type::Named(name) => self.named(name, depth),
        }
    }
}

fn size_overflow() -> SchemaError {
    SchemaError::Invalid("wire size overflow".to_owned())
}

fn invalid<T>(reason: String) -> Result<T, SchemaError> {
    Err(SchemaError::Invalid(reason))
}
