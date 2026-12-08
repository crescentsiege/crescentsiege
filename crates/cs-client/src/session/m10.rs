//! M10 requests awaiting a live wire mapping. The stub uses these alongside
//! the existing world requests, including `ObjectUse` and `StatReset`.

use serde::Deserialize;

use super::{
    messages::{Args, CharId, Detail, EntityId, Name, ServerMessage, StrId, ZoneId},
    npc::{
        BoardKind, BoardQueryKind, DialogCloseReason, DialogQuest, PartyLootMode, QuestAction, QuestRecord,
    },
    scenes::{StripOp, Text, WarId},
    stub::WorldRequest,
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    // NPCs, quests and parties (0x0A00).
    NpcAnswer {
        token: u32,
        choice: u8,
        pick: Option<u8>,
    },
    NpcPromptAnswer {
        token: u32,
        number: Option<i64>,
        text: Option<String>,
    },
    NpcDialogClose {
        token: u32,
        reason: DialogCloseReason,
    },
    NpcQuestChoose {
        npc: EntityId,
        quest: u32,
    },
    WarpChoose {
        token: u32,
        id: u32,
    },
    QuestRequest {
        seq: u16,
        action: QuestAction,
        quest: u32,
        npc: Option<EntityId>,
        pick: Option<u8>,
    },
    PartyInvite {
        name: Name,
    },
    PartyAnswer {
        #[serde(deserialize_with = "super::items::read_u64")]
        from: CharId,
        accept: bool,
        blocked: bool,
    },
    PartyLeave {},
    PartyKick {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
    },
    PartyDisband {},
    PartyPromote {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
    },
    PartyLoot {
        mode: PartyLootMode,
    },
    BoardQuery {
        page: u16,
        kind: BoardQueryKind,
        zone: Option<ZoneId>,
        level_band: u8,
    },
    BoardRegister {
        kind: BoardKind,
        wanted: u32,
        message: String,
    },
    BoardRemove {},
    BoardJoinAsk {
        leader: Name,
    },
    BoardJoinAnswer {
        #[serde(deserialize_with = "super::items::read_u64")]
        seeker: CharId,
        accept: bool,
    },
    // Helper and guide (0x0E00).
    TownReturn {
        seq: u16,
    },
    Recommend {
        target: EntityId,
    },
    WarInfoRequest {
        war: WarId,
    },
    // Event joining (0x0D23).
    EventJoin {
        war: WarId,
        join: bool,
    },
}

pub(super) fn validate_request(request: &WorldRequest) -> Result<(), String> {
    use ClientMessage::*;
    match request {
        WorldRequest::World(super::messages::ClientMessage::StatReset {
            query: true, price, ..
        }) => check(*price == 0, "a stat reset quote must have price 0"),
        WorldRequest::World(_) | WorldRequest::M11(_) | WorldRequest::M12(_) | WorldRequest::M13(_) => Ok(()),
        WorldRequest::M10(message) => match message {
            NpcAnswer { choice, .. } => check(*choice < 12, "NpcAnswer.choice must be below 12"),
            NpcPromptAnswer { number, text, .. } => {
                check(
                    number.is_some() ^ text.is_some(),
                    "NpcPromptAnswer needs one value",
                )?;
                optional_text("NpcPromptAnswer.text", text.as_deref(), 64)
            }
            PartyInvite { name } => text_len("PartyInvite.name", name, 32),
            BoardRegister { message, .. } => {
                check(!message.is_empty(), "BoardRegister.message must not be empty")?;
                text_len("BoardRegister.message", message, 64)
            }
            BoardJoinAsk { leader } => text_len("BoardJoinAsk.leader", leader, 32),
            _ => Ok(()),
        },
    }
}

pub(super) fn validate_message(message: &ServerMessage) -> Result<(), String> {
    use ServerMessage::*;
    match message {
        NpcDialog {
            window,
            title,
            fallback_title,
            text,
            args,
            choices,
            quest,
            ..
        } => {
            optional_text("NpcDialog.window", window.as_deref(), 32)?;
            validate_optional_id(title.as_ref())?;
            validate_optional_id(fallback_title.as_ref())?;
            validate_id(text)?;
            validate_args(args)?;
            limit("NpcDialog.choices", choices.len(), 12)?;
            for choice in choices {
                validate_id(&choice.label)?;
                validate_args(&choice.args)?;
            }
            if let Some(DialogQuest { step, variant, .. }) = quest {
                validate_step(*step, *variant)?;
            }
        }
        NpcPrompt {
            text, args, max_len, ..
        } => {
            validate_id(text)?;
            validate_args(args)?;
            check((1..=64).contains(max_len), "NpcPrompt.max_len must be in 1..=64")?;
        }
        NpcQuestList {
            title,
            text,
            args,
            quests,
            ..
        } => {
            validate_optional_id(title.as_ref())?;
            validate_id(text)?;
            validate_args(args)?;
            limit("NpcQuestList.quests", quests.len(), 32)?;
        }
        StatResetResult { detail, .. } | QuestResult { detail, .. } | PartyResult { detail, .. } => {
            validate_detail(detail)?;
        }
        WarpList { entries, .. } => {
            limit("WarpList.entries", entries.len(), 64)?;
            for entry in entries {
                validate_id(&entry.name)?;
                validate_optional_id(entry.notice.as_ref())?;
            }
        }
        WarpResult {
            name, args, detail, ..
        } => {
            validate_optional_id(name.as_ref())?;
            validate_args(args)?;
            validate_detail(detail)?;
        }
        QuestList { part, parts, records } => {
            check(*part < *parts && *parts <= 16, "invalid QuestList part or parts")?;
            limit("QuestList.records", records.len(), 1024)?;
            for record in records {
                validate_record(record)?;
            }
        }
        QuestUpdate { record, .. } => validate_record(record)?,
        QuestCounter { index, .. } => check(*index < 4, "QuestCounter.index must be below 4")?,
        QuestReward { rewards, .. } => limit("QuestReward.rewards", rewards.len(), 4)?,
        PartyInvited { name, .. } | BoardJoinAsked { name, .. } => text_len("name", name, 32)?,
        PartyRefused { name, detail, .. } => {
            text_len("PartyRefused.name", name, 32)?;
            validate_detail(detail)?;
        }
        PartyMember { member } => text_len("Member.name", &member.name, 32)?,
        PartyVitals { vitals } => limit("PartyVitals.vitals", vitals.len(), 64)?,
        PartyStatus { kind, .. } => check(*kind != 0, "PartyStatus.kind must be nonzero")?,
        PartyPositions { positions } => {
            limit("PartyPositions.positions", positions.len(), 64)?;
            for position in positions {
                check(
                    position.x.is_finite() && position.z.is_finite(),
                    "PartyPositions coordinates must be finite",
                )?;
            }
        }
        BoardList { page, pages, entries } => {
            check(*page < *pages, "invalid BoardList page or pages")?;
            limit("BoardList.entries", entries.len(), 32)?;
            for entry in entries {
                text_len("BoardEntry.name", &entry.name, 32)?;
                text_len("BoardEntry.message", &entry.message, 64)?;
            }
        }
        BoardJoinDeclined { leader, .. } => text_len("BoardJoinDeclined.leader", leader, 32)?,
        MoneyBonus { times, .. } => check(
            (2..=10_000).contains(times),
            "MoneyBonus.times must be in 2..=10000",
        )?,
        TimeOfDay { intensity, .. } => check(*intensity <= 100, "TimeOfDay.intensity must be in 0..=100")?,
        StripItems { op, items, keys } => {
            check(
                *op == StripOp::Set || items.is_empty(),
                "StripItems.items requires op set",
            )?;
            check(
                *op == StripOp::Remove || keys.is_empty(),
                "StripItems.keys requires op remove",
            )?;
            limit("StripItems.items", items.len(), 20)?;
            limit("StripItems.keys", keys.len(), 32)?;
            for key in keys {
                text_len("StripItems key", key, 32)?;
            }
            for item in items {
                text_len("StripItem.key", &item.key, 32)?;
                check(item.style <= 7, "StripItem.style must be in 0..=7")?;
                validate_text(&item.label)?;
                validate_text(&item.text)?;
            }
        }
        ServerClock { offset_minutes, .. } => {
            check(
                (-720..=840).contains(offset_minutes),
                "ServerClock.offset_minutes must be in -720..=840",
            )?;
        }
        NoticeLines { lines } => {
            limit("NoticeLines.lines", lines.len(), 40)?;
            for line in lines {
                text_len("NoticeLines line", line, 256)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_record(record: &QuestRecord) -> Result<(), String> {
    validate_step(record.step, record.variant)?;
    limit("QuestRecord.counters", record.counters.len(), 4)
}

fn validate_step(step: u8, variant: u8) -> Result<(), String> {
    check((1..=32).contains(&step), "quest step must be in 1..=32")?;
    check(variant <= 15, "quest variant must be in 0..=15")
}

fn validate_text(text: &Text) -> Result<(), String> {
    match text {
        Text::Str { id, args } => {
            validate_id(id)?;
            validate_args(args)
        }
        Text::Literal { text } => text_len("Text.literal", text, 2048),
    }
}

pub(super) fn validate_detail(detail: &Detail) -> Result<(), String> {
    if let Some(detail) = detail {
        validate_id(&detail.text)?;
        validate_args(&detail.args)?;
    }
    Ok(())
}

fn validate_id(id: &StrId) -> Result<(), String> {
    text_len("StrId", id.as_str(), 128)
}

fn validate_optional_id(id: Option<&StrId>) -> Result<(), String> {
    optional_text("StrId", id.map(StrId::as_str), 128)
}

fn validate_args(args: &Args) -> Result<(), String> {
    limit("Args", args.len(), 8)?;
    for arg in args {
        text_len("Args element", arg, 64)?;
    }
    Ok(())
}

fn optional_text(field: &str, value: Option<&str>, max: usize) -> Result<(), String> {
    value.map_or(Ok(()), |text| text_len(field, text, max))
}

pub(super) fn text_len(field: &str, value: &str, max: usize) -> Result<(), String> {
    limit(field, value.len(), max)
}

pub(super) fn limit(field: &str, len: usize, max: usize) -> Result<(), String> {
    if len <= max {
        Ok(())
    } else {
        Err(format!("{field} length {len} exceeds {max}"))
    }
}

pub(super) fn check(condition: bool, message: &str) -> Result<(), String> {
    if condition { Ok(()) } else { Err(message.into()) }
}
