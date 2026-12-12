//! Proptest strategies for every type and message in the schema (T-MSG-01, MSG-001).
//!
//! The build script generates one strategy function per enum, struct and message, named after
//! the type, plus [`client_message`] and [`server_message`], which pick a message by ID. Every
//! value they yield is one the generated encoder accepts. The helpers below cover the codec
//! checks that relate several fields; each mirrors a check in `constraints.rs` or `wire.rs`.
//! Test support only: compiled with the `proptest-strategies` feature.
#![allow(
    non_snake_case,
    reason = "each generated strategy is named after its wire type"
)]

use proptest::strategy::Strategy;

include!(concat!(env!("OUT_DIR"), "/strategies.rs"));

/// Finite `f32` values, as `f32` rejects NaN and infinities on the wire.
fn finite_f32() -> impl Strategy<Value = f32> {
    use proptest::num::f32::{NEGATIVE, NORMAL, POSITIVE, SUBNORMAL, ZERO};
    POSITIVE | NEGATIVE | NORMAL | SUBNORMAL | ZERO
}

/// Values in an inclusive float range, with extra weight on both ends.
fn range_f32(min: f32, max: f32) -> impl Strategy<Value = f32> {
    proptest::prop_oneof![
        1 => proptest::strategy::Just(min),
        1 => proptest::strategy::Just(max),
        8 => (min..=max).prop_map(move |value| value.clamp(min, max)),
    ]
}

/// UTF-8 text of `min..=max` bytes. Characters of every width are drawn and the text is cut back at a
/// character boundary, so long values reach the byte bound with multibyte characters.
fn text(min: usize, max: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(proptest::arbitrary::any::<char>(), min..=max).prop_map(move |chars| {
        let mut text: String = chars.into_iter().collect();
        while text.len() > max {
            text.pop();
        }
        while text.len() < min {
            text.push('a');
        }
        text
    })
}

/// `check_notice_kind`: one or more lowercase ASCII letters, digits or underscores.
fn notice_kind(max: usize) -> impl Strategy<Value = String> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    proptest::collection::vec(proptest::sample::select(ALPHABET), 1..=max)
        .prop_map(|bytes| bytes.into_iter().map(char::from).collect())
}

/// `DistinctIds`: a list of distinct IDs from `element`, in random order.
fn distinct_ids<T: Ord + Clone + std::fmt::Debug>(
    element: impl Strategy<Value = T>,
    min: usize,
    max: usize,
) -> impl Strategy<Value = Vec<T>> {
    proptest::collection::btree_set(element, min..=max)
        .prop_map(|ids| ids.into_iter().collect::<Vec<_>>())
        .prop_shuffle()
}

/// `UniqueSlots`: keep the first entry for each slot.
fn unique_slots<T: crate::wire::Slot>(entries: Vec<T>) -> Vec<T> {
    let mut seen = [false; 256];
    entries
        .into_iter()
        .filter(|entry| {
            seen.get_mut(usize::from(entry.slot()))
                .is_some_and(|seen| !std::mem::replace(seen, true))
        })
        .collect()
}

/// `ExtensionNames`: ASCII names, each at most once.
fn extension_names(entries: Vec<crate::Extension>) -> Vec<crate::Extension> {
    let mut kept: Vec<crate::Extension> = Vec::with_capacity(entries.len());
    for mut entry in entries {
        entry.name.retain(|c| c.is_ascii());
        if kept.iter().all(|other| other.name != entry.name) {
            kept.push(entry);
        }
    }
    kept
}

/// `SymbolBytes`: pixels are RGBA8 for an 8–64 by 8–64 symbol. A clan symbol's zero `version`
/// clears it and carries no pixels; a quarter of clan symbols are made cleared, since a random
/// version is almost never zero.
fn fit_symbol_pixels(width: &mut u8, height: &mut u8, pixels: &mut Vec<u8>, version: Option<&mut u16>) {
    let present = match version {
        None => true,
        Some(version) => {
            if height.is_multiple_of(4) {
                *version = 0;
            }
            *version != 0
        }
    };
    if present {
        *width = 8 + *width % 57;
        *height = 8 + *height % 57;
        pixels.resize(usize::from(*width) * usize::from(*height) * 4, 0);
    } else {
        pixels.clear();
    }
}

/// `check_entity_spawn`: player looks and social tag exactly for players, standing only for players,
/// a companion only for NPCs, a reach radius and an NPC type only for NPCs and monsters and an arrival
/// only for players.
fn fix_entity_spawn(mut value: crate::EntitySpawn) -> crate::EntitySpawn {
    use crate::EntityKind;
    if value.player.is_some() && value.social.is_some() {
        value.kind = EntityKind::Player;
    } else {
        value.player = None;
        value.social = None;
        value.standing = None;
        value.arrival = None;
        if value.kind == EntityKind::Player {
            value.kind = EntityKind::Npc;
        }
    }
    if value.kind != EntityKind::Npc {
        value.companion = None;
    }
    if !matches!(value.kind, EntityKind::Npc | EntityKind::Monster) {
        value.reach_radius = None;
        value.npc_type = None;
    }
    value
}

/// `check_notice_text`: a string ID, a literal or both.
fn fix_notice_text(mut value: crate::Notice) -> crate::Notice {
    if value.text.is_none() && value.literal.is_none() {
        value.literal = Some(value.kind.clone());
    }
    value
}

/// `check_create_character_summary`: a summary exactly on success.
fn fix_create_character_summary(mut value: crate::CreateCharacterResult) -> crate::CreateCharacterResult {
    use crate::CreateCharacterReason;
    if value.summary.is_some() {
        value.result = CreateCharacterReason::Ok;
    } else if value.result == CreateCharacterReason::Ok {
        value.result = CreateCharacterReason::NameTaken;
    }
    value
}

/// `check_money_move`: a positive amount between two different places.
fn fix_money_move(mut value: crate::MoneyMove) -> crate::MoneyMove {
    use crate::MoneyPlace;
    value.amount = value.amount.max(1);
    if value.from == value.to {
        value.to = match value.from {
            MoneyPlace::Carried => MoneyPlace::Storage,
            MoneyPlace::Storage => MoneyPlace::Trade,
            MoneyPlace::Trade => MoneyPlace::Carried,
        };
    }
    value
}

/// `check_service_result`: a nonzero outcome on success and zero on refusal. The sequence number's
/// parity picks success or refusal so both are common.
fn fix_service_result(mut value: crate::ServiceResult) -> crate::ServiceResult {
    use crate::ItemCode;
    if value.seq.is_multiple_of(2) {
        value.code = ItemCode::Ok;
        value.outcome = value.outcome.max(1);
    } else {
        if value.code == ItemCode::Ok {
            value.code = ItemCode::Stale;
        }
        value.outcome = 0;
    }
    value
}

/// `check_skill_reset`: a query carries no price.
fn fix_skill_reset(mut value: crate::SkillReset) -> crate::SkillReset {
    if value.query {
        value.price = 0;
    }
    value
}

/// `check_stat_reset`: a quote request carries no price.
fn fix_stat_reset(mut value: crate::StatReset) -> crate::StatReset {
    if value.query {
        value.price = 0;
    }
    value
}

/// `check_npc_prompt_answer`: exactly one of a number and a text.
fn fix_npc_prompt_answer(mut value: crate::NpcPromptAnswer) -> crate::NpcPromptAnswer {
    match (&value.number, &value.text) {
        (Some(_), Some(_)) if value.token.is_multiple_of(2) => value.text = None,
        (Some(_), Some(_)) => value.number = None,
        (None, None) if value.token.is_multiple_of(2) => value.number = Some(i64::from(value.token)),
        (None, None) => value.text = Some(value.token.to_string()),
        _ => {}
    }
    value
}

/// `check_quest_list`: the part index is below the part count.
fn fix_quest_list(mut value: crate::QuestList) -> crate::QuestList {
    value.part = value.part.checked_rem(value.parts).unwrap_or(0);
    value
}

/// `check_board_list`: the page index is below the page count.
fn fix_board_list(mut value: crate::BoardList) -> crate::BoardList {
    value.page = value.page.checked_rem(value.pages).unwrap_or(0);
    value
}

/// `check_sale_board_list`: the page index is below the page count.
fn fix_sale_board_list(mut value: crate::SaleBoardList) -> crate::SaleBoardList {
    value.page = value.page.checked_rem(value.pages).unwrap_or(0);
    value
}

/// `check_clan_war_target`: exactly one of a target entity and a clan name.
fn fix_clan_war_target(mut value: crate::ClanWarDeclare) -> crate::ClanWarDeclare {
    match value.target {
        Some(target) if value.name.is_some() => {
            if target.is_multiple_of(2) {
                value.name = None;
            } else {
                value.target = None;
            }
        }
        None if value.name.is_none() => value.target = Some(0),
        _ => {}
    }
    value
}

/// `check_clan_donation_amount`: a positive amount.
fn fix_clan_donation_amount(mut value: crate::ClanDonate) -> crate::ClanDonate {
    value.amount = value.amount.max(1);
    value
}
