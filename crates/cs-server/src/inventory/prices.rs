//! Native ISV-140 price rules, also used when the script host falls back.

use cs_profile::Profile;
use cs_script::{DefaultRule, RuleSignature, Value};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Prices {
    sell_divisor: u64,
    repair_divisor: u64,
}

impl Default for Prices {
    fn default() -> Self {
        Self {
            sell_divisor: 4,
            repair_divisor: 2,
        }
    }
}

impl Prices {
    pub(crate) fn load(profile: &Profile) -> Self {
        let divisor = |key, default| {
            profile
                .int(key)
                .and_then(|v| u64::try_from(v).ok())
                .filter(|&v| v != 0)
                .unwrap_or(default)
        };
        let defaults = Self::default();
        Self {
            sell_divisor: divisor("shop.sell_divisor", defaults.sell_divisor),
            repair_divisor: divisor("repair.divisor", defaults.repair_divisor),
        }
    }

    pub(crate) fn buy(base: u64, tax: i16) -> Option<u64> {
        let factor = u128::try_from(i32::from(tax) + 100).ok()?;
        (u128::from(base) * factor / 100).try_into().ok()
    }

    pub(crate) fn sell(self, price: u64) -> u64 {
        (price / self.sell_divisor).max(u64::from(price > 0))
    }

    pub(crate) fn repair(self, price: u64, max: u32, durability: u32, percent: u16) -> Option<u64> {
        let numerator = u128::from(price) * u128::from(max.saturating_sub(durability)) * u128::from(percent);
        let denominator = u128::from(max) * 100 * u128::from(self.repair_divisor);
        (denominator != 0)
            .then(|| numerator.div_ceil(denominator).try_into().ok())
            .flatten()
    }

    pub(crate) fn install(self, signatures: &mut [RuleSignature]) {
        for signature in signatures {
            signature.default = match signature.name.as_str() {
                "buy_price" => DefaultRule::new(|args| {
                    let [_, item, entry, tax] = args else {
                        return Value::Nil;
                    };
                    let base = entry
                        .field("price")
                        .as_ref()
                        .and_then(read_price)
                        .or_else(|| item.field("price").as_ref().and_then(read_price));
                    let tax = tax.as_int().and_then(|n| i16::try_from(n).ok());
                    price_value(base.zip(tax).and_then(|(base, tax)| Self::buy(base, tax)))
                }),
                "sell_price" => DefaultRule::new(move |args| {
                    let price = args.get(1).and_then(|item| item.field("price"));
                    price_value(price.as_ref().and_then(read_price).map(|price| self.sell(price)))
                }),
                "repair_price" => DefaultRule::new(move |args| {
                    let [_, item, instance, percent] = args else {
                        return Value::Nil;
                    };
                    let price = item.field("price").as_ref().and_then(read_price);
                    let max = item
                        .field("durability_max")
                        .and_then(|v| v.as_int())
                        .and_then(|v| u32::try_from(v).ok());
                    let durability = instance
                        .field("durability")
                        .and_then(|v| v.as_int())
                        .and_then(|v| u32::try_from(v).ok());
                    let percent = percent.as_int().and_then(|v| u16::try_from(v).ok());
                    price_value(price.zip(max).zip(durability.zip(percent)).and_then(
                        |((price, max), (durability, percent))| self.repair(price, max, durability, percent),
                    ))
                }),
                _ => continue,
            };
        }
    }
}

pub(crate) fn read_price(value: &Value) -> Option<u64> {
    match value {
        Value::Int(value) => u64::try_from(*value).ok(),
        Value::Str(value) => value.parse().ok(),
        _ => None,
    }
}

fn price_value(price: Option<u64>) -> Value {
    price.map_or(Value::Nil, |price| {
        i64::try_from(price).map_or_else(|_| Value::Str(price.to_string()), Value::Int)
    })
}
