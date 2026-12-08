//! Catalogue bounds for TOML fixtures. The script supplies outcomes and ordering.

use super::{
    items::Detail,
    m10::{check, limit, text_len},
    m13::{ClientMessage::*, FormChoiceCloseReason, FortuneCloseReason},
    messages::{ClientMessage, ServerMessage},
    stub::WorldRequest,
};
use crate::front::messages::CharacterSummary;

pub(super) fn validate_request(request: &WorldRequest) -> Result<(), String> {
    match request {
        WorldRequest::M13(message) => match message {
            StallAdd {
                place, count, price, ..
            }
            | StallBuy {
                place, count, price, ..
            } => {
                check(*place <= 31, "stall place exceeds 31")?;
                check(*count > 0 && *price > 0, "stall count and price must be positive")
            }
            StallRemove { place, .. } => check(*place <= 31, "stall place exceeds 31"),
            StallStart { title, .. } => text_len("StallStart.title", title, 64),
            FormChoiceClose { reason, .. } => check(
                *reason == FormChoiceCloseReason::Closed,
                "client FormChoiceClose.reason must be closed",
            ),
            FortuneDraw { pick, .. } => check(*pick <= 31, "FortuneDraw.pick exceeds 31"),
            FortuneClose { reason, .. } => check(
                *reason == FortuneCloseReason::Closed,
                "client FortuneClose.reason must be closed",
            ),
            SealCharacter { name, code, .. } => {
                text_len("SealCharacter.name", name, 32)?;
                text_len("SealCharacter.code", code, 32)
            }
            UnsealCharacter { slot, .. } => check(*slot <= 15, "UnsealCharacter.slot exceeds 15"),
            SaleBoardQuery { open, page, .. } => {
                check(!open || *page == 0, "open board query must use page 0")
            }
            SaleBoardRegister { title, memo, .. } => sale_text(title, memo),
            _ => Ok(()),
        },
        WorldRequest::World(ClientMessage::ChatSend { to, text, .. }) => {
            if let Some(to) = to {
                text_len("ChatSend.to", to, 32)?;
            }
            text_len("ChatSend.text", text, 512)
        }
        _ => Ok(()),
    }
}

pub(super) fn validate_message(message: &ServerMessage) -> Result<(), String> {
    use ServerMessage::*;
    match message {
        FamiliarRecords { records, removed, .. } => {
            limit("FamiliarRecords.records", records.len(), 256)?;
            limit("FamiliarRecords.removed", removed.len(), 64)?;
            for record in records {
                text_len("FamiliarRecord.name", &record.name, 32)?;
                percent("FamiliarRecord.progress", Some(record.progress))?;
                percent("FamiliarRecord.satiety", Some(record.satiety))?;
            }
            Ok(())
        }
        CompanionInfo {
            name,
            stances,
            satiety,
            progress,
            resists,
            ..
        } => {
            text_len("CompanionInfo.name", name, 32)?;
            limit("CompanionInfo.stances", stances.len(), 16)?;
            limit("CompanionInfo.resists", resists.len(), 8)?;
            percent("CompanionInfo.satiety", *satiety)?;
            percent("CompanionInfo.progress", *progress)
        }
        CompanionVitals { satiety, .. } => percent("CompanionVitals.satiety", *satiety),
        FamiliarProgress {
            progress, resists, ..
        } => {
            limit("FamiliarProgress.resists", resists.len(), 8)?;
            percent("FamiliarProgress.progress", Some(*progress))
        }
        CompanionCommandResult { detail, .. } | MallClosed { detail, .. } => validate_detail(detail),
        FamiliarFeedResult {
            gain,
            satiety,
            detail,
            ..
        } => {
            percent("FamiliarFeedResult.gain", Some(*gain))?;
            percent("FamiliarFeedResult.satiety", Some(*satiety))?;
            validate_detail(detail)
        }
        CompanionSpeech { owner, .. } => text_len("CompanionSpeech.owner", owner, 32),
        StallPlaces { places, .. } => {
            limit("StallPlaces.places", places.len(), 32)?;
            for place in places {
                check(place.place <= 31, "stall place exceeds 31")?;
            }
            Ok(())
        }
        StallSign { title, board, .. } => {
            text_len("StallSign.title", title, 64)?;
            limit("StallSign.board", board.len(), 16)
        }
        StallContents { title, places, .. } => {
            text_len("StallContents.title", title, 64)?;
            limit("StallContents.places", places.len(), 32)?;
            for place in places {
                check(place.place <= 31, "stall place exceeds 31")?;
                check(place.price > 0, "stall price must be positive")?;
                limit("ItemInst.props", place.inst.props.len(), 8)?;
            }
            Ok(())
        }
        StallSold { buyer, .. } => text_len("StallSold.buyer", buyer, 32),
        MallOpen { offers, .. } => limit("MallOpen.offers", offers.len(), 1024),
        FormChoiceOpen { rows, .. } => limit("FormChoiceOpen.rows", rows.len(), 256),
        FortuneOpen { cards, .. } => check((1..=32).contains(cards), "FortuneOpen.cards must be in 1..=32"),
        ItemShowcase { delay, text, .. } => {
            check(
                (0.0..=60.0).contains(delay),
                "ItemShowcase.delay must be in 0..=60",
            )?;
            validate_detail(text)
        }
        SealCandidates { slots, .. } => {
            limit("SealCandidates.slots", slots.len(), 16)?;
            for slot in slots {
                check(slot.slot <= 15, "SealCandidates.slot exceeds 15")?;
                if let Some(character) = &slot.character {
                    summary(character)?;
                }
            }
            Ok(())
        }
        SealInfo {
            character,
            stats,
            pages,
            places,
            ..
        } => {
            summary(character)?;
            limit("SealInfo.stats", stats.len(), 16)?;
            limit("SealInfo.pages", pages.len(), 15)?;
            limit("SealInfo.places", places.len(), 128)
        }
        SealRecords { records, removed, .. } => {
            limit("SealRecords.records", records.len(), 256)?;
            limit("SealRecords.removed", removed.len(), 64)?;
            for record in records {
                text_len("SealRecord.name", &record.name, 32)?;
                percent("SealRecord.progress", Some(record.progress))?;
            }
            Ok(())
        }
        SaleBoardList {
            page, pages, posts, ..
        } => {
            check(page < pages, "SaleBoardList.page must be below pages")?;
            limit("SaleBoardList.posts", posts.len(), 32)?;
            for post in posts {
                text_len("SalePost.name", &post.name, 32)?;
                sale_text(&post.title, &post.memo)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn percent(field: &str, value: Option<u16>) -> Result<(), String> {
    limit(field, usize::from(value.unwrap_or(0)), 10_000)
}

fn validate_detail(detail: &Detail) -> Result<(), String> {
    if let Some(detail) = detail {
        limit("detail.args", detail.args.len(), 8)?;
        for arg in &detail.args {
            text_len("detail argument", arg, 64)?;
        }
    }
    Ok(())
}

fn summary(character: &CharacterSummary) -> Result<(), String> {
    text_len("CharSummary.name", &character.name, 32)?;
    limit("CharSummary.appearance", character.appearance.len(), 16)?;
    limit("CharSummary.equipment", character.equipment.len(), 32)
}

fn sale_text(title: &str, memo: &str) -> Result<(), String> {
    text_len("sale board title", title, 64)?;
    text_len("sale board memo", memo, 128)
}
