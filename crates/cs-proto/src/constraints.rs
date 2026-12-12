use crate::{
    BoardList, ClanDonate, ClanWarDeclare, CreateCharacterReason, CreateCharacterResult, EntityKind,
    EntitySpawn, ItemCode, MoneyMove, Notice, NpcPromptAnswer, QuestList, SaleBoardList, ServiceResult,
    SkillReset, StatReset, WireError,
};

pub(crate) fn check_range<T: PartialOrd>(
    value: T,
    min: T,
    max: T,
    field: &'static str,
) -> Result<(), WireError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(WireError::InvalidField {
            field,
            reason: "outside the inclusive range",
        })
    }
}

pub(crate) fn check_entity_spawn(value: &EntitySpawn) -> Result<(), WireError> {
    let player = value.kind == EntityKind::Player;
    if value.player.is_some() != player {
        return Err(WireError::InvalidField {
            field: "player",
            reason: "must be present exactly for players",
        });
    }
    if value.social.is_some() != player {
        return Err(WireError::InvalidField {
            field: "social",
            reason: "must be present exactly for players",
        });
    }
    if value.standing.is_some() && !player {
        return Err(WireError::InvalidField {
            field: "standing",
            reason: "only players have standing",
        });
    }
    if value.companion.is_some() && value.kind != EntityKind::Npc {
        return Err(WireError::InvalidField {
            field: "companion",
            reason: "only NPC entities can be companions",
        });
    }
    if value.reach_radius.is_some() && !matches!(value.kind, EntityKind::Npc | EntityKind::Monster) {
        return Err(WireError::InvalidField {
            field: "reach_radius",
            reason: "only NPCs and monsters have a reach radius",
        });
    }
    if value.arrival.is_some() && !player {
        return Err(WireError::InvalidField {
            field: "arrival",
            reason: "only players have an arrival",
        });
    }
    if value.npc_type.is_some() && !matches!(value.kind, EntityKind::Npc | EntityKind::Monster) {
        return Err(WireError::InvalidField {
            field: "npc_type",
            reason: "only NPCs and monsters have an NPC type",
        });
    }
    Ok(())
}

pub(crate) fn check_create_character_summary(value: &CreateCharacterResult) -> Result<(), WireError> {
    if value.summary.is_some() != (value.result == CreateCharacterReason::Ok) {
        return Err(WireError::InvalidField {
            field: "summary",
            reason: "must be present exactly on success",
        });
    }
    Ok(())
}

pub(crate) fn check_notice_text(value: &Notice) -> Result<(), WireError> {
    // HUD-131 allows the literal to fill a placeholder in the localized text.
    if value.text.is_none() && value.literal.is_none() {
        return Err(WireError::InvalidField {
            field: "text/literal",
            reason: "at least one must be present",
        });
    }
    Ok(())
}

pub(crate) fn check_notice_kind(kind: &str) -> Result<(), WireError> {
    if kind.is_empty()
        || !kind
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(WireError::InvalidField {
            field: "kind",
            reason: "must contain lowercase ASCII letters, digits or underscores",
        });
    }
    Ok(())
}

pub(crate) fn check_money_move(value: &MoneyMove) -> Result<(), WireError> {
    check_range(value.amount, 1, u64::MAX, "amount")?;
    if value.from == value.to {
        return Err(WireError::InvalidField {
            field: "from/to",
            reason: "money move endpoints must differ",
        });
    }
    Ok(())
}

pub(crate) fn check_service_result(value: &ServiceResult) -> Result<(), WireError> {
    if (value.outcome != 0) != (value.code == ItemCode::Ok) {
        return Err(WireError::InvalidField {
            field: "outcome",
            reason: "must be a nonzero service outcome on success and zero on refusal",
        });
    }
    Ok(())
}

pub(crate) fn check_skill_reset(value: &SkillReset) -> Result<(), WireError> {
    if value.query {
        check_range(value.price, 0, 0, "price")?;
    }
    Ok(())
}

pub(crate) fn check_npc_prompt_answer(value: &NpcPromptAnswer) -> Result<(), WireError> {
    if value.number.is_some() == value.text.is_some() {
        return Err(WireError::InvalidField {
            field: "number/text",
            reason: "exactly one must be present",
        });
    }
    Ok(())
}

pub(crate) fn check_stat_reset(value: &StatReset) -> Result<(), WireError> {
    if value.query {
        check_range(value.price, 0, 0, "price")?;
    }
    Ok(())
}

pub(crate) fn check_quest_list(value: &QuestList) -> Result<(), WireError> {
    check_range(value.part, 0, value.parts.saturating_sub(1), "part")
}

pub(crate) fn check_board_list(value: &BoardList) -> Result<(), WireError> {
    check_range(value.page, 0, value.pages.saturating_sub(1), "page")
}

pub(crate) fn check_sale_board_list(value: &SaleBoardList) -> Result<(), WireError> {
    check_range(value.page, 0, value.pages.saturating_sub(1), "page")
}

pub(crate) fn check_client_close_reason(closed: bool) -> Result<(), WireError> {
    if !closed {
        return Err(WireError::InvalidField {
            field: "reason",
            reason: "the client may only send closed",
        });
    }
    Ok(())
}

pub(crate) fn check_board_message(message: &str) -> Result<(), WireError> {
    if message.is_empty() {
        return Err(WireError::InvalidField {
            field: "message",
            reason: "must not be empty",
        });
    }
    Ok(())
}

pub(crate) fn check_clan_war_target(value: &ClanWarDeclare) -> Result<(), WireError> {
    if value.target.is_some() == value.name.is_some() {
        return Err(WireError::InvalidField {
            field: "target/name",
            reason: "exactly one must be present",
        });
    }
    Ok(())
}

pub(crate) fn check_clan_donation_amount(value: &ClanDonate) -> Result<(), WireError> {
    check_range(value.amount, 1, u64::MAX, "amount")
}
