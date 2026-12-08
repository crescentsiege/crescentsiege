use cs_formats::table::{ColumnDef, FloatType, InputValue, KeyRef, KeyType, RowRef, ScalarType, Value};
use cs_profile::engine::items::{CombineMode, ITEM_VARIANTS, ItemProfile, UpgradeGlow};

/// Read-only item value. Lists and arrays contain scalar values.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemValue<'a> {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    F32(f32),
    F64(f64),
    Str(&'a str),
    Text(&'a str),
    Asset(&'a str),
    Enum { index: u16, name: &'a str },
    Flags(ItemFlags<'a>),
    List(Vec<Value<'a>>),
}

/// A set of item flags, in the underlying column's declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemFlags<'a> {
    bits: u64,
    names: &'a [String],
}

impl<'a> ItemFlags<'a> {
    pub fn bits(self) -> u64 {
        self.bits
    }

    pub fn names(self) -> impl Iterator<Item = &'a str> {
        self.names
            .iter()
            .enumerate()
            .filter_map(move |(index, name)| (self.bits & flag_bit(index) != 0).then_some(name.as_str()))
    }

    pub fn contains(self, name: &str) -> bool {
        self.names().any(|flag| flag == name)
    }
}

fn flag_bit(index: usize) -> u64 {
    u32::try_from(index)
        .ok()
        .and_then(|index| 1_u64.checked_shl(index))
        .unwrap_or_default()
}

impl<'a> ItemValue<'a> {
    fn from_cell(value: Value<'a>, column: &'a ColumnDef) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(value),
            Value::Int(value) => Self::Int(value),
            Value::UInt(value) => Self::UInt(value),
            Value::F32(value) => Self::F32(value),
            Value::F64(value) => Self::F64(value),
            Value::Str(value) => Self::Str(value),
            Value::Text(value) => Self::Text(value),
            Value::Asset(value) => Self::Asset(value),
            Value::Enum { index, name } => Self::Enum { index, name },
            Value::Flags(value) => Self::Flags(ItemFlags {
                bits: value.bits(),
                names: flag_names(column),
            }),
            Value::List(values) => Self::List(values),
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Self::UInt(value) => u32::try_from(*value).ok(),
            _ => None,
        }
    }

    pub fn as_asset(&self) -> Option<&'a str> {
        match self {
            Self::Asset(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_enum(&self) -> Option<&'a str> {
        match self {
            Self::Enum { name, .. } => Some(name),
            _ => None,
        }
    }
}

fn flag_names(column: &ColumnDef) -> &[String] {
    match column.ty.item() {
        ScalarType::Flags { values: names } => names,
        _ => &[],
    }
}

/// A combined view of a known item (ITM-027). The borrowed tables stay immutable.
#[derive(Clone, Copy)]
pub struct ItemView<'a> {
    profile: &'a ItemProfile,
    id: u32,
    base: RowRef<'a>,
    variant: Option<(u32, RowRef<'a>)>,
    missing_variant: bool,
}

impl std::fmt::Debug for ItemView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ItemView")
            .field("id", &self.id)
            .field("base", &self.base())
            .field("variant", &self.variant())
            .finish_non_exhaustive()
    }
}

impl<'a> ItemView<'a> {
    pub(super) fn new(
        profile: &'a ItemProfile,
        id: u32,
        base: RowRef<'a>,
        variant: Option<(u32, RowRef<'a>)>,
        missing_variant: bool,
    ) -> Self {
        Self {
            profile,
            id,
            base,
            variant,
            missing_variant,
        }
    }

    pub fn id(self) -> u32 {
        self.id
    }

    pub fn base(self) -> u32 {
        match self.base.key() {
            KeyRef::U32(key) => key,
            _ => self.id,
        }
    }

    pub fn variant(self) -> Option<u32> {
        self.variant.map(|(number, _)| number)
    }

    pub fn model(self) -> Option<u32> {
        self.get("model")?.as_u32()
    }

    /// Returns every column of either table and the view's id, base and variant metadata.
    pub fn columns(self) -> impl Iterator<Item = (&'a str, ItemValue<'a>)> {
        let base = self.base.table().schema();
        let variants = self.profile.profile().tables().schema(ITEM_VARIANTS);
        ["base", "variant"]
            .into_iter()
            .chain(base.columns().iter().map(|col| col.name.as_str()))
            .chain(
                variants
                    .into_iter()
                    .flat_map(|schema| schema.columns().iter())
                    .map(|col| col.name.as_str())
                    .filter(|name| base.column(name).is_none()),
            )
            .filter_map(move |name| Some((name, self.get(name)?)))
    }

    /// A combined column by name. Known nullable columns return `Some(ItemValue::Null)`.
    pub fn get(self, name: &str) -> Option<ItemValue<'a>> {
        use CombineMode::{Add, AddIfBase, Override, Percent};
        match name {
            "id" => return Some(ItemValue::UInt(self.id.into())),
            "base" => return Some(ItemValue::UInt(self.base().into())),
            "variant" => {
                return Some(
                    self.variant()
                        .map_or(ItemValue::Null, |v| ItemValue::UInt(v.into())),
                );
            }
            "icon" if self.missing_variant => return Some(ItemValue::Null),
            "glow_effect" | "trail_colour" => return self.visual(name),
            _ => {}
        }
        let variant = self.variant.map(|(_, row)| row);
        let variant_column = self
            .profile
            .profile()
            .tables()
            .schema(ITEM_VARIANTS)
            .and_then(|s| s.column(name));
        let Some(base_column) = self.base.table().schema().column(name) else {
            let column = variant_column?;
            return Some(variant.and_then(|row| row.get(name)).map_or_else(
                || default_value(column),
                |value| ItemValue::from_cell(value, column),
            ));
        };
        let base = ItemValue::from_cell(self.base.get(name)?, base_column);
        let Some(variant) = variant else {
            if self.profile.combine_mode(name) == Some(CombineMode::Variant) {
                return variant_column.map(default_value);
            }
            return Some(base);
        };
        let value = match name {
            "name"
                if matches!(
                    variant.get("name_mode"),
                    Some(Value::Enum { name: "replace", .. })
                ) =>
            {
                match variant.get("name") {
                    Some(Value::Text(name)) => ItemValue::Text(name),
                    _ => base,
                }
            }
            "grade" | "attack" | "defence" | "durability_max" => combine(
                Add,
                base,
                variant_value(variant, name)?,
                base_column,
                variant_column?,
            ),
            "level_min" | "level_max" => combine(
                AddIfBase,
                base,
                variant_value(variant, name)?,
                base_column,
                variant_column?,
            ),
            "attack_interval" => combine(
                Percent,
                base,
                variant_value(variant, "interval_percent")?,
                base_column,
                variant.table().schema().column("interval_percent")?,
            ),
            "price" => match (base, variant.get("price_factor")) {
                (ItemValue::UInt(price), Some(Value::F32(factor))) => {
                    ItemValue::UInt(scale_price(price, factor))
                }
                (base, _) => base,
            },
            "icon" | "model" | "hit_effect" | "effect_plug" => combine(
                Override,
                base,
                variant_value(variant, name)?,
                base_column,
                variant_column?,
            ),
            "effect_plug_gated" if matches!(variant.get("effect_plug"), Some(Value::Asset(_))) => {
                variant_value(variant, name)?
            }
            "flags" => match (base, variant_value(variant, name)?) {
                (ItemValue::Flags(mut base), ItemValue::Flags(variant)) => {
                    base.bits |= variant.bits;
                    ItemValue::Flags(base)
                }
                (base, _) => base,
            },
            _ => match self.profile.combine_mode(name) {
                Some(mode) => combine(
                    mode,
                    base,
                    variant_value(variant, name)?,
                    base_column,
                    variant_column?,
                ),
                None => base,
            },
        };
        Some(value)
    }

    fn visual(self, name: &str) -> Option<ItemValue<'a>> {
        let combined = |column| {
            self.variant
                .and_then(|(_, row)| row.get(column))
                .filter(|v| *v != Value::Null)
                .or_else(|| self.base.get(column))
        };
        let column = self.base.table().schema().column(name)?;
        let value = combined(name)?;
        if value != Value::Null || combined("glow_effect")? != Value::Null {
            return Some(ItemValue::from_cell(value, column));
        }
        let glow = self.upgrade_glow();
        Some(match (name, glow) {
            ("glow_effect", Some(glow)) => ItemValue::UInt(glow.glow_effect.into()),
            (
                "trail_colour",
                Some(UpgradeGlow {
                    trail_colour: Some(colour),
                    ..
                }),
            ) => ItemValue::List(colour.iter().map(|&byte| Value::UInt(byte.into())).collect()),
            _ => ItemValue::Null,
        })
    }

    fn upgrade_glow(self) -> Option<&'a UpgradeGlow> {
        if !matches!(
            self.base.get("category"),
            Some(Value::Enum { name: "weapon", .. })
        ) {
            return None;
        }
        let upgrade = self.get("upgrade")?.as_u32()?;
        self.profile
            .upgrade_glows()
            .iter()
            .rev()
            .find(|entry| u32::from(entry.min_upgrade) <= upgrade)
    }
}

fn variant_value<'a>(row: RowRef<'a>, name: &str) -> Option<ItemValue<'a>> {
    Some(ItemValue::from_cell(
        row.get(name)?,
        row.table().schema().column(name)?,
    ))
}

fn combine<'a>(
    mode: CombineMode,
    base: ItemValue<'a>,
    variant: ItemValue<'a>,
    base_column: &ColumnDef,
    variant_column: &ColumnDef,
) -> ItemValue<'a> {
    match mode {
        CombineMode::Base => base,
        CombineMode::Variant => variant,
        CombineMode::Override => {
            if variant == ItemValue::Null
                || (!variant_column.nullable && variant == default_value(variant_column))
            {
                base
            } else {
                variant
            }
        }
        _ => numeric(mode, base, variant, base_column),
    }
}

fn numeric<'a>(
    mode: CombineMode,
    base: ItemValue<'a>,
    variant: ItemValue<'a>,
    column: &ColumnDef,
) -> ItemValue<'a> {
    use CombineMode::{Add, AddIfBase, AddIfNegative, Percent};
    match (&base, &variant, column.ty.item()) {
        (ItemValue::Int(a), ItemValue::Int(b), ScalarType::Int { ty, min, max }) => {
            let a = i128::from(*a);
            let b = i128::from(*b);
            let combined = match mode {
                Percent => a * b / 100,
                Add => a + b,
                AddIfBase if a != 0 => a + b,
                AddIfNegative if b < 0 => a + b,
                _ => return base,
            };
            let (lo, hi) = add_bounds(mode, ty.min_value(), ty.max_value(), *min, *max);
            ItemValue::Int(combined.clamp(lo, hi) as i64)
        }
        (ItemValue::UInt(a), ItemValue::UInt(b), ScalarType::Int { ty, min, max }) => {
            let a = u128::from(*a);
            let b = u128::from(*b);
            let combined = match mode {
                Percent => a * b / 100,
                Add => a + b,
                AddIfBase if a != 0 => a + b,
                _ => return base,
            };
            let (lo, hi) = add_bounds(mode, 0, ty.max_value(), *min, *max);
            ItemValue::UInt(combined.clamp(lo as u128, hi as u128) as u64)
        }
        (ItemValue::F32(a), ItemValue::F32(b), ScalarType::Float { min, max, .. }) => float_result(
            mode,
            f64::from(*a),
            f64::from(*b),
            f64::from(f32::MAX),
            *min,
            *max,
        )
        .map_or(base, |result| {
            let rounded = result as f32;
            // A schema bound can fall between f32 values. Round back into the allowed range.
            let value = if mode != Percent && min.is_some_and(|bound| f64::from(rounded) < bound) {
                rounded.next_up()
            } else if mode != Percent && max.is_some_and(|bound| f64::from(rounded) > bound) {
                rounded.next_down()
            } else {
                rounded
            };
            ItemValue::F32(value)
        }),
        (ItemValue::F64(a), ItemValue::F64(b), ScalarType::Float { min, max, .. }) => {
            float_result(mode, *a, *b, f64::MAX, *min, *max).map_or(base, ItemValue::F64)
        }
        (ItemValue::F32(a), ItemValue::UInt(b), ScalarType::Float { .. }) if mode == Percent => {
            // Engine interval percent is a bounded u16.
            ItemValue::F32((f64::from(*a) * (*b as f64) / 100.0) as f32)
        }
        _ => base,
    }
}

fn add_bounds<T: Copy>(mode: CombineMode, lo: T, hi: T, min: Option<T>, max: Option<T>) -> (T, T) {
    if mode == CombineMode::Percent {
        (lo, hi)
    } else {
        (min.unwrap_or(lo), max.unwrap_or(hi))
    }
}

fn float_result(
    mode: CombineMode,
    a: f64,
    b: f64,
    magnitude: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Option<f64> {
    use CombineMode::{Add, AddIfBase, AddIfNegative, Percent};
    let result = match mode {
        Percent => {
            let product = a * b;
            if product.is_finite() {
                product / 100.0
            } else if a.abs() > b.abs() {
                (a / 100.0) * b
            } else {
                a * (b / 100.0)
            }
        }
        Add => a + b,
        AddIfBase if a != 0.0 => a + b,
        AddIfNegative if b < 0.0 => a + b,
        _ => return None,
    };
    let (lo, hi) = add_bounds(mode, -magnitude, magnitude, min, max);
    Some(result.clamp(lo, hi))
}

fn scale_price(price: u64, factor: f32) -> u64 {
    // Preserve the exact product with the binary f32 factor, even for prices above 2^53.
    // Validated factors are nonnegative and <= 1000, so the binary exponent is negative.
    let bits = factor.to_bits();
    let exponent = (bits >> 23) & 0xff;
    let mantissa = (bits & 0x7f_ffff) | if exponent == 0 { 0 } else { 1 << 23 };
    let shift = 150_u32.saturating_sub(exponent.max(1));
    let floor = (u128::from(price) * u128::from(mantissa))
        .checked_shr(shift)
        .unwrap_or_default();
    u64::try_from(floor).unwrap_or(u64::MAX)
}

fn default_value(column: &ColumnDef) -> ItemValue<'_> {
    let Some(input) = &column.default else {
        return ItemValue::Null;
    };
    match (column.ty.item(), input) {
        (ScalarType::Flags { values: names }, InputValue::List(flags)) => {
            let bits = names.iter().enumerate().fold(0, |bits, (i, name)| {
                if flags
                    .iter()
                    .any(|input| matches!(input, InputValue::Str(flag) if flag == name))
                {
                    bits | flag_bit(i)
                } else {
                    bits
                }
            });
            ItemValue::Flags(ItemFlags { bits, names })
        }
        (ty, InputValue::List(values)) => {
            ItemValue::List(values.iter().map(|value| default_scalar(ty, value)).collect())
        }
        (ty, value) => ItemValue::from_cell(default_scalar(ty, value), column),
    }
}

fn default_scalar<'a>(ty: &'a ScalarType, input: &'a InputValue) -> Value<'a> {
    match (ty, input) {
        (ScalarType::Bool, InputValue::Bool(value)) => Value::Bool(*value),
        (ScalarType::Int { ty, .. }, InputValue::Int(value)) if ty.signed() => Value::Int(*value as i64),
        (
            ScalarType::Ref {
                key_type: KeyType::I32,
                ..
            },
            InputValue::Int(value),
        ) => Value::Int(*value as i64),
        (ScalarType::Int { .. } | ScalarType::Ref { .. }, InputValue::Int(value)) => {
            Value::UInt(*value as u64)
        }
        (ScalarType::Float { ty, .. }, InputValue::Float(value)) => default_float(*ty, *value),
        (ScalarType::Float { ty, .. }, InputValue::Int(value)) => default_float(*ty, *value as f64),
        (ScalarType::String { .. } | ScalarType::Ref { .. }, InputValue::Str(value)) => Value::Str(value),
        (ScalarType::Text, InputValue::Str(value)) => Value::Text(value),
        (ScalarType::Asset { .. }, InputValue::Str(value)) => Value::Asset(value),
        (ScalarType::Enum { values }, InputValue::Str(name)) => values
            .iter()
            .position(|value| value == name)
            .map_or(Value::Null, |index| Value::Enum {
                index: index as u16,
                name,
            }),
        _ => Value::Null,
    }
}

fn default_float(ty: FloatType, value: f64) -> Value<'static> {
    match ty {
        FloatType::F32 => Value::F32(value as f32),
        FloatType::F64 => Value::F64(value),
    }
}
