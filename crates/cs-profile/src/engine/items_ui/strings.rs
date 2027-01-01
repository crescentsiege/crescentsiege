//! IWN-100 fixed strings and the STR-010 arguments supplied by the windows.

use cs_formats::strings::{self, ArgKind, Catalog, Resolved};

use crate::{Problem, ProblemKind, Profile, ProfileSource, engine::hud::StringDescriptor};

macro_rules! strings {
    ($name:ident { $($variant:ident, $id:literal, [$($arg:literal: $($kind:ident)|+),*], $optional:literal;)* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant,)* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub const fn descriptor(self) -> StringDescriptor {
                match self {
                    $(Self::$variant => StringDescriptor {
                        id: $id,
                        placeholders: &[$($arg),*],
                        kinds: &[$(&[$(ArgKind::$kind),+]),*],
                        optional: $optional,
                    },)*
                }
            }
        }
    };
}

strings! { ItemString {
    Ok, "items.code.ok", [], true;
    Stale, "items.code.stale", [], true;
    Busy, "items.code.busy", [], true;
    NotAllowed, "items.code.not_allowed", [], true;
    Requirements, "items.code.requirements", [], true;
    TooHeavy, "items.code.too_heavy", [], true;
    NoSpace, "items.code.no_space", [], true;
    StackLimit, "items.code.stack_limit", [], true;
    NotEnoughMoney, "items.code.not_enough_money", [], true;
    MoneyLimit, "items.code.money_limit", [], true;
    TooFar, "items.code.too_far", [], true;
    Dead, "items.code.dead", [], true;
    Trading, "items.code.trading", [], true;
    Cooldown, "items.code.cooldown", [], true;
    WrongState, "items.code.wrong_state", [], true;
    NoTarget, "items.code.no_target", [], true;
    PriceChanged, "items.code.price_changed", [], true;
    Declined, "items.code.declined", [], true;
    Failed, "items.code.failed", [], true;
    Unavailable, "items.code.unavailable", [], true;
    Other, "items.code.other", [], true;
    CannotEquip, "items.cannot_equip", [], false;
    CannotDestroy, "items.cannot_destroy", [], true;
    CannotSell, "items.cannot_sell", [], true;
    DestroyConfirm, "items.destroy_confirm", [], false;
    BagConfirm, "items.bag_confirm", [], true;
    WornOut, "items.worn_out", ["item": Text], true;
    Expired, "items.expired", ["item": Text], true;
    Broken, "items.broken", ["item": Text], true;
    CannotDrop, "items.cannot_drop", [], true;
    DropConfirm, "items.drop_confirm", ["item": Text, "count": Int], true;
    LootNotice, "items.loot.notice", ["taker": Text, "receiver": Text, "item": Text, "count": Int], true;
    LootSelf, "items.loot.self", ["taker": Text, "receiver": Text, "item": Text, "count": Int], true;
    LootNoticeMoney, "items.loot.notice_money", ["taker": Text, "receiver": Text, "count": Int], true;
    // IWN-097
    MoneyGained, "items.money.gained", ["amount": Int], true;
    MoneyLost, "items.money.lost", ["amount": Int], true;
    CountAmount, "items.count.amount", [], true;
    CountQuantity, "items.count.quantity", [], false;
    ShopPage, "items.shop.page", ["page": Int, "pages": Int], true;
    ShopBought, "items.shop.bought", ["item": Text, "count": Int, "price": Int], true;
    ShopSold, "items.shop.sold", ["item": Text, "count": Int, "price": Int], true;
    ShopSellConfirm, "items.shop.sell_confirm", ["item": Text], true;
    ShopTooMany, "items.shop.too_many", [], true;
    // IWN-063A (Q-2413)
    ShopModeBuy, "items.shop.mode_buy", [], true;
    ShopModeSell, "items.shop.mode_sell", [], true;
    ShopNoSellMode, "items.shop.no_sell_mode", [], true;
    ShopTotalBuy, "items.shop.total_buy", [], true;
    ShopTotalSell, "items.shop.total_sell", [], true;
    ShopBasketBuy, "items.shop.basket_buy", [], true;
    ShopBasketSell, "items.shop.basket_sell", [], true;
    ShopCommitBuy, "items.shop.commit_buy", [], true;
    ShopCommitSell, "items.shop.commit_sell", [], true;
    LootTooHeavy, "items.code.loot_take.too_heavy", [], true;
    RepairTitle, "items.repair.title", [], true;
    RepairMax, "items.repair.max", ["durability_max": Int], true;
    RepairCurrent, "items.repair.current", ["durability": Int], true;
    RepairPrice, "items.repair.price", ["repair_price": Int], true;
    RepairCannot, "items.repair.cannot", [], true;
    RepairNoMoney, "items.repair.no_money", [], true;
    RepairRefused, "items.repair.refused", [], true;
    TradeAsking, "items.trade.asking", ["self": Text, "other": Text], true;
    TradeWaiting, "items.trade.waiting", ["self": Text, "other": Text], true;
    TradeAsked, "items.trade.asked", ["self": Text, "other": Text], true;
    TradeConfirm, "items.trade.confirm", [], true;
    TradeCannot, "items.trade.cannot", [], true;
    TradeRefusedAuto, "items.trade.refused_auto", [], true;
    TradeDeclined, "items.trade.declined", ["other": Text], true;
    TradeCancelled, "items.trade.cancelled", ["other": Text], true;
    TradeBusy, "items.trade.busy", ["other": Text], true;
    TradeBlocked, "items.trade.blocked", ["other": Text], true;
    TradeTooFar, "items.trade.too_far", ["other": Text], true;
    TradeNotAllowed, "items.trade.not_allowed", ["other": Text], true;
    TradeFailed, "items.trade.failed", ["other": Text], true;
    TradeDone, "items.trade.done", ["other": Text], true;
    TradeLeft, "items.trade.left", ["other": Text], true;
    ServiceNotAccepted, "items.service.not_accepted", [], true;
    ServiceTextNeeded, "items.service.text_needed", [], true;
    ServiceSecretWrong, "items.service.secret_wrong", [], true;
    // MCS-061
    MallLimit, "items.mall.limit", [], true;
    MallNoPoints, "items.mall.no_points", [], true;
    // MCS-062
    MallToStorage, "items.mall.to_storage", [], true;
    // FMS-101
    FamiliarNameInvalid, "familiars.name_invalid", [], true;
    FamiliarNameTaken, "familiars.name_taken", [], true;
    // FMS-100
    FamiliarLimit, "familiars.limit", [], true;
    FamiliarCannotHatch, "familiars.cannot_hatch", [], true;
    // FMS-081
    FamiliarLootTooFar, "familiars.loot_too_far", [], true;
    // FMS-020
    FamiliarNoneWorn, "familiars.none_worn", [], true;
    // FMS-052
    FamiliarNone, "familiars.none", [], true;
    NotFamiliarSkill, "familiars.not_familiar_skill", [], true;
    // FMS-110
    GuardLimit, "guards.limit", [], true;
    // IXS-003
    FormTooLow, "items.form.too_low", [], true;
    FormInForm, "items.form.in_form", [], true;
    // IXS-011
    FortuneUsed, "items.fortune.used", [], true;
    // IXS-044
    SealLeader, "items.seal.leader", [], true;
    SealOffice, "items.seal.office", [], true;
    SealLevel, "items.seal.level", [], true;
    // IXS-043
    SealNation, "items.seal.nation", [], true;
}}

impl ItemString {
    pub const fn id(self) -> &'static str {
        self.descriptor().id
    }

    /// FAM-132 English defaults for the server's companion notices and details.
    pub const fn default_english(self) -> Option<&'static str> {
        Some(match self {
            Self::FamiliarNameInvalid => "That familiar name is invalid.",
            Self::FamiliarNameTaken => "That familiar name is already in use.",
            Self::FamiliarLimit => "You cannot hold any more familiars.",
            Self::FamiliarCannotHatch => "This egg cannot be hatched.",
            Self::FamiliarLootTooFar => "Your familiar is too far away to collect the loot.",
            Self::FamiliarNoneWorn => "Equip a familiar first.",
            Self::FamiliarNone => "You have no summoned familiar.",
            Self::NotFamiliarSkill => "This skill cannot be used by a familiar.",
            Self::GuardLimit => "You cannot summon any more guards.",
            _ => return None,
        })
    }

    pub fn resolve<'a>(
        self,
        profile: &Profile,
        catalog: &'a Catalog,
        language: &str,
    ) -> Option<Resolved<'a>> {
        if self.descriptor().optional {
            let default = crate::engine::fonts::default_language(profile).to_ascii_lowercase();
            catalog
                .get(&language.to_ascii_lowercase(), self.id())
                .or_else(|| catalog.get(&default, self.id()))
        } else {
            Some(catalog.resolve(language, self.id()))
        }
    }
}

/// The English item strings a loaded profile must define: every IWN-100 string not marked optional, and
/// `items.bag_confirm` while `iwn.inventory.bag_confirm` is true (IWN-022, Q-2606).
pub(super) fn validate(source: &dyn ProfileSource, bag_confirm: bool, problems: &mut Vec<Problem>) {
    if !source.is_complete() {
        return;
    }
    const COMPILED: &str = "strings/en/items.csstr";
    const LOOSE: &str = "strings/en/items.toml";

    let (file, result) = match source.read(COMPILED, strings::MAX_FILE_BYTES) {
        Ok(bytes) => (
            COMPILED,
            strings::read(bytes, COMPILED)
                .map(|table| missing_ids(bag_confirm, |id| table.get(id).is_some()))
                .map_err(|err| err.to_string()),
        ),
        Err(crate::SourceError::NotFound(_)) => match source.read(LOOSE, strings::MAX_FILE_BYTES) {
            Ok(bytes) => (
                LOOSE,
                strings::parse_source("en", "items", &bytes)
                    .map(|table| missing_ids(bag_confirm, |id| table.get(id).is_some()))
                    .map_err(|err| err.to_string()),
            ),
            Err(crate::SourceError::NotFound(_)) => {
                for required in missing_ids(bag_confirm, |_| false) {
                    missing(problems, COMPILED, required);
                }
                return;
            }
            Err(error) => (LOOSE, Err(error.to_string())),
        },
        Err(error) => (COMPILED, Err(error.to_string())),
    };
    match result {
        Ok(ids) => {
            for id in ids {
                missing(problems, file, id);
            }
        }
        Err(error) => problems.push(Problem::file(file, ProblemKind::Invalid(error))),
    }
}

fn missing(problems: &mut Vec<Problem>, file: &str, id: &str) {
    let message = if id == ItemString::BagConfirm.id() {
        "required English item string is missing while iwn.inventory.bag_confirm is true"
    } else {
        "required English item string is missing"
    };
    problems.push(Problem::key(file, id, ProblemKind::Invalid(message.into())));
}

fn missing_ids(bag_confirm: bool, has: impl Fn(&str) -> bool) -> Vec<&'static str> {
    ItemString::ALL
        .iter()
        .filter(|id| !id.descriptor().optional || (bag_confirm && **id == ItemString::BagConfirm))
        .filter(|id| !has(id.id()))
        .map(|id| id.id())
        .collect()
}

strings! { MerchantString {
    TradeBlockOn, "items.trade.block.on", [], true;
    TradeBlockOff, "items.trade.block.off", [], true;
    StallCannot, "items.stall.cannot", [], false;
    StallFull, "items.stall.full", [], true;
    StallCountPrompt, "items.stall.count_prompt", [], true;
    StallPricePrompt, "items.stall.price_prompt", [], false;
    StallConfirmPrice, "items.stall.confirm_price", ["price": Int, "total": Int, "item": Text, "count": Int], false;
    StallConfirmBuy, "items.stall.confirm_buy", ["item": Text, "count": Int, "price": Int, "total": Int], false;
    StallQuitConfirm, "items.stall.quit_confirm", [], false;
    StallOpened, "items.stall.opened", ["hour": Int, "minute": Int], true;
    StallClosed, "items.stall.closed", ["hour": Int, "minute": Int], true;
    StallAdvertLocation, "items.stall.advert_location", ["x": Int, "z": Int], true;
    StallBought, "items.stall.bought", ["item": Text, "count": Int, "total": Int], true;
    StallSold, "items.stall.sold", ["hour": Int, "minute": Int, "buyer": Text, "item": Text, "count": Int, "price": Int, "received": Int], true;
    MallBalance, "items.mall.balance", ["balance": Int], false;
    MallConfirm, "items.mall.confirm", ["item": Text, "count": Int, "price": Int, "balance": Int], false;
    MallBought, "items.mall.bought", ["item": Text], true;
}}

strings! { ItemExtraString {
    FormGroup, "ixc.form.group", ["level": Int], false;
    FormInForm, "ixc.form.in_form", [], false;
    FormTooLow, "ixc.form.too_low", [], false;
    FormConfirm, "ixc.form.confirm_text", [], false;
    PreviewAll, "ixc.preview.all", [], true;
    PreviewPage, "ixc.preview.page", ["page": Int, "pages": Int], true;
    SealIntro, "ixc.seal.intro_text", [], true;
    SealMoney, "ixc.seal.money", ["money": Int], true;
    SealConfirmSeal, "ixc.seal.confirm_seal_text", [], false;
    SealConfirmUnseal, "ixc.seal.confirm_unseal_text", [], false;
    SealSlot, "ixc.seal.slot", ["name": Text, "level": Int, "class": Text], false;
    SealEmpty, "ixc.seal.empty", [], true;
    SealCodeMissing, "ixc.seal.text.code_missing", [], false;
    SealNoSlot, "ixc.seal.text.no_slot", [], false;
    SealSealed, "ixc.seal.text.sealed", [], false;
    SealReleased, "ixc.seal.text.released", [], false;
    SealFailed, "ixc.seal.text.seal_failed", [], false;
    SealReleaseFailed, "ixc.seal.text.release_failed", [], false;
    SealInfoFailed, "ixc.seal.text.info_failed", [], false;
    FortuneGreeting, "ixc.fortune.greeting_text", ["name": Text], true;
}}

/// IWN-008 (Q-1556): the built-in string ID `iwn.money_text` names by default.
pub const MONEY_TEXT: &str = "items.money_text";
/// IWN-008 (Q-1556): the built-in string ID `iwn.weight_text` names by default.
pub const WEIGHT_TEXT: &str = "items.weight_text";

/// IWN-008 (Q-1556): the money template `iwn.money_text` names: the named string in `language`, then the default
/// language, then the built-in English text, then the ID in brackets (STR-004).
pub fn money_template<'a>(profile: &Profile, catalog: &'a Catalog, language: &str) -> Resolved<'a> {
    template(profile, catalog, language, "iwn.money_text", MONEY_TEXT)
}

/// IWN-008 (Q-1556): the weight template `iwn.weight_text` names: the named string in `language`, then the default
/// language, then the built-in English text, then the ID in brackets (STR-004).
pub fn weight_template<'a>(profile: &Profile, catalog: &'a Catalog, language: &str) -> Resolved<'a> {
    template(profile, catalog, language, "iwn.weight_text", WEIGHT_TEXT)
}

/// The string a 2C string key names (STR-002): in `language`, then in the profile's default language (STR-004),
/// then the built-in English text, then the ID in brackets (STR-004, logged once).
fn template<'a>(
    profile: &Profile,
    catalog: &'a Catalog,
    language: &str,
    key: &str,
    builtin: &str,
) -> Resolved<'a> {
    let id = profile.str(key).unwrap_or(builtin);
    let default = crate::engine::fonts::default_language(profile).to_ascii_lowercase();
    catalog
        .get(&language.to_ascii_lowercase(), id)
        .or_else(|| catalog.get(&default, id))
        .or_else(|| {
            builtin_english(id).map(|text| Resolved {
                language: "en",
                text: text.into(),
            })
        })
        .unwrap_or_else(|| catalog.resolve(language, id))
}

/// Built-in English templates for item and companion windows, after mounted strings.
pub fn builtin_english(id: &str) -> Option<&'static str> {
    Some(match id {
        // IWN-008, Q-1556
        MONEY_TEXT => "{money:int:grouped}",
        WEIGHT_TEXT => "{weight} / {capacity}",
        // BLC-051
        "board.sale.page" => "{page} / {pages}",
        "board.sale.price" => "{price}",
        "board.sale.confirm_register.buy" | "board.sale.confirm_register.sell" => "Posting costs {fee}.",
        "board.sale.confirm_trade" => "Trading with {name} from here costs {fee}.",
        "board.sale.trade_sent" => "Trade request sent to {name}.",
        "board.sale.no_reply" => "No reply",
        // IXC-022, T-IXC-04
        "ixc.preview.page" => "{page}/{pages}",
        _ if id.starts_with("fam.") || id.starts_with("skills.tooltip.") => {
            crate::engine::familiar_profile::FAMILIAR_STRINGS
                .iter()
                .find(|binding| binding.descriptor.id == id)?
                .default_english
        }
        _ if id.starts_with("familiars.") || id.starts_with("guards.") => ItemString::ALL
            .iter()
            .find(|binding| binding.id() == id)?
            .default_english()?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::ItemString;

    // IWN-100 (engine#57): the condition notices take the notice's item, even when the item has just been removed.
    #[test]
    fn iwn_100_condition_notices_declare_the_item_placeholder() {
        for string in [ItemString::WornOut, ItemString::Broken, ItemString::Expired] {
            assert_eq!(string.descriptor().placeholders, ["item"], "{string:?}");
        }
    }
}
