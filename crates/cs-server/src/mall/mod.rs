//! Mall profile settings, offer validation and account balance commands.

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cs_formats::table::{Table, Value};
use cs_proto::{ItemCode, ItemDetail, MallOffer};
use cs_script::Value as ScriptValue;
use cs_storage::mall::Balance;

use crate::content::{ContentDiagnostics, ContentProblem};
use crate::inventory::{InventoryProfile, column};

pub mod admin;

pub(crate) const TABLE: &str = cs_profile::engine::merchant_tables::MALL_OFFERS;

#[derive(Debug)]
pub(crate) struct Settings {
    enabled: AtomicBool,
    pub maximum: u64,
    pub storage: bool,
    pub play_points: u32,
    pub play_minutes: u32,
    pub daily_maximum: u64,
    pub log_days: u16,
}

impl Settings {
    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn load(profile: &cs_profile::Profile) -> Self {
        let read = |key| profile.int(key).and_then(|n| u64::try_from(n).ok());
        Self {
            enabled: AtomicBool::new(profile.bool("mall.enabled").unwrap_or_default()),
            maximum: read("mall.balance_max").unwrap_or(1_000_000_000_000),
            storage: profile.str("mall.deliver") == Some("storage"),
            play_points: read("mall.play_points").unwrap_or_default() as u32,
            play_minutes: read("mall.play_minutes").unwrap_or(60) as u32,
            daily_maximum: read("mall.play_daily_max").unwrap_or_default(),
            log_days: read("mall.log_days").unwrap_or_default() as u16,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Offer {
    pub wire: MallOffer,
    limit: u32,
    from: Option<u64>,
    until: Option<u64>,
    shown: bool,
}

impl Offer {
    pub(crate) fn visible(&self, now: u64) -> bool {
        self.shown && self.from.is_none_or(|from| from <= now) && self.until.is_none_or(|until| now < until)
    }

    pub(crate) fn limit(&self) -> u32 {
        self.limit
    }

    pub(crate) fn left(&self, purchases: u64) -> Option<u32> {
        (self.limit != 0).then(|| {
            self.limit
                .saturating_sub(u32::try_from(purchases).unwrap_or(u32::MAX))
        })
    }

    pub(crate) fn quote(&self, purchases: &BTreeMap<u32, u64>) -> MallOffer {
        MallOffer {
            left: self.left(purchases.get(&self.wire.offer).copied().unwrap_or(0)),
            ..self.wire.clone()
        }
    }

    fn valid(&self, inventory: &InventoryProfile) -> bool {
        let wire = &self.wire;
        inventory.catalog.resolve(wire.item).is_some_and(|item| {
            wire.count > 0 && u64::from(wire.count) <= u64::from(column(item, "stack_max").max(1)) * 64
        }) && inventory.has_state(wire.state)
            && wire.price != 0
            && wire.page < 32
    }

    fn read(number: impl Fn(&str) -> Option<u64>, boolean: impl Fn(&str) -> Option<bool>) -> Option<Self> {
        Some(Self {
            wire: MallOffer {
                offer: number("id")?.try_into().ok()?,
                item: number("item")?.try_into().ok()?,
                count: number("count")?.try_into().ok()?,
                price: number("price")?,
                page: number("page")?.try_into().ok()?,
                place: number("place")?.try_into().ok()?,
                state: number("state")?.try_into().ok()?,
                lifetime: number("lifetime")?.try_into().ok()?,
                left: None,
            },
            limit: number("limit")?.try_into().ok()?,
            from: number("from"),
            until: number("until"),
            shown: boolean("shown")?,
        })
    }
}

pub(crate) fn load_offers(
    tables: &BTreeMap<String, Arc<Table>>,
    inventory: &InventoryProfile,
    diagnostics: &mut ContentDiagnostics,
) -> BTreeMap<u32, Offer> {
    let Some(table) = tables.get(TABLE) else {
        return BTreeMap::new();
    };
    cs_server_data::mall::select_offers(
        table,
        |item| inventory.catalog.resolve(item).is_some(),
        |row| {
            let number = |key: &str| match row.get(key) {
                Some(Value::UInt(value)) => Some(value),
                _ => None,
            };
            let boolean = |key: &str| match row.get(key) {
                Some(Value::Bool(value)) => Some(value),
                _ => None,
            };
            Offer::read(number, boolean).filter(|offer| offer.valid(inventory))
        },
        |message| diagnostics.warnings.push(ContentProblem::asset(TABLE, message)),
    )
}

pub(crate) fn rule_offers(value: &ScriptValue, inventory: &InventoryProfile, now: u64) -> Option<Vec<Offer>> {
    let ScriptValue::List(rows) = value else {
        return None;
    };
    let mut by_id = BTreeMap::new();
    for row in rows {
        let number = |key: &str| {
            let value = row.field(key)?;
            value
                .as_int()
                .and_then(|n| u64::try_from(n).ok())
                .or_else(|| value.as_str()?.parse().ok())
        };
        let boolean = |key: &str| row.field(key)?.as_bool();
        let offer = Offer::read(number, boolean)?;
        if !offer.valid(inventory) || by_id.insert(offer.wire.offer, offer).is_some() {
            return None;
        }
    }
    let mut cells = BTreeMap::new();
    for offer in by_id.into_values() {
        cells.insert((offer.wire.page, offer.wire.place), offer);
    }
    Some(cells.into_values().filter(|offer| offer.visible(now)).collect())
}

pub(crate) fn detail(text: &str) -> ItemDetail {
    ItemDetail {
        text: text.to_owned(),
        args: Vec::new(),
    }
}

pub(crate) fn refusal(value: &ScriptValue) -> Option<(ItemCode, Option<ItemDetail>)> {
    let code = crate::zone::rules::item_rule_code(value.field("code").as_ref());
    if code == ItemCode::Ok {
        return None;
    }
    let detail = value.field("detail").and_then(|detail| {
        let text = detail.field("text")?.as_str()?.to_owned();
        let args = match detail.field("args") {
            Some(ScriptValue::List(values)) => values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        Some(ItemDetail { text, args })
    });
    Some((code, detail))
}

pub(crate) fn balance_message(balance: Balance) -> cs_proto::ServerMessage {
    cs_proto::ServerMessage::MallBalance(cs_proto::MallBalance {
        balance: balance.points,
    })
}
