//! Bounds for TOML fixtures of the specs/32 war catalogue.

use super::{
    m10::{check, limit, text_len},
    messages::ServerMessage,
    war::{ClanTag, ClientMessage, QuestionOp},
};

fn optional_text(field: &str, value: Option<&str>, max: usize) -> Result<(), String> {
    value.map_or(Ok(()), |value| text_len(field, value, max))
}

fn clan_tag(clan: &ClanTag) -> Result<(), String> {
    text_len("ClanTag.name", &clan.name, 48)
}

pub(super) fn validate_request(request: &ClientMessage) -> Result<(), String> {
    use ClientMessage::*;
    match request {
        DuelChallenge { target } => text_len("DuelChallenge.target", target, 32),
        ArenaCreate { name, password, .. } => {
            text_len("ArenaCreate.name", name, 32)?;
            optional_text("ArenaCreate.password", password.as_deref(), 16)
        }
        ArenaJoin { password, .. } => optional_text("ArenaJoin.password", password.as_deref(), 16),
        LobbyChat { from, text } => {
            check(from.is_none(), "client LobbyChat.from must be absent")?;
            text_len("LobbyChat.text", text, 256)
        }
        Report { name, charge } => {
            text_len("Report.name", name, 32)?;
            text_len("Report.charge", charge, 64)
        }
        Question { name, text, code, .. } => {
            check(code.is_none(), "client Question.code must be absent")?;
            optional_text("Question.name", name.as_deref(), 32)?;
            optional_text("Question.text", text.as_deref(), 128)
        }
        ElectionRequest { name, text, .. } => {
            optional_text("ElectionRequest.name", name.as_deref(), 32)?;
            optional_text("ElectionRequest.text", text.as_deref(), 1024)
        }
        RulerCommand { name, text, .. } => {
            optional_text("RulerCommand.name", name.as_deref(), 32)?;
            optional_text("RulerCommand.text", text.as_deref(), 256)
        }
        TreasuryRequest { text, .. } => optional_text("TreasuryRequest.text", text.as_deref(), 256),
        _ => Ok(()),
    }
}

pub(super) fn validate_message(message: &ServerMessage) -> Result<(), String> {
    use ServerMessage::*;
    match message {
        WarState { zones, seconds, .. } => {
            limit("WarState.zones", zones.len(), 16)?;
            check(
                seconds.is_none_or(|value| value <= 604_800),
                "WarState.seconds exceeds 604800",
            )
        }
        WarObjectives { owners, .. } => limit("WarObjectives.owners", owners.len(), 256),
        WarScore { scores, .. } => limit("WarScore.scores", scores.len(), 8),
        WarCounts { counts, .. } => limit("WarCounts.counts", counts.len(), 8),
        Timer { slot, seconds, .. } => {
            check(*slot <= 7, "Timer.slot exceeds 7")?;
            check(
                seconds.is_none_or(|value| value <= 604_800),
                "Timer.seconds exceeds 604800",
            )
        }
        ZoneRules { tax_percent, .. } => check(*tax_percent <= 100, "ZoneRules.tax_percent exceeds 100"),
        EventMarks { npcs, .. } => limit("EventMarks.npcs", npcs.len(), 4),
        Board { sections, .. } => {
            limit("Board.sections", sections.len(), 8)?;
            for section in sections {
                limit("Board section rows", section.rows.len(), 16)?;
                for row in &section.rows {
                    text_len("Board row name", &row.name, 32)?;
                    if let Some(clan) = &row.clan {
                        clan_tag(clan)?;
                    }
                }
            }
            Ok(())
        }
        DuelState { other, .. } => optional_text("DuelState.other", other.as_deref(), 32),
        ArenaList { pages, rooms, .. } => {
            check((1..=16).contains(pages), "ArenaList.pages must be in 1..=16")?;
            limit("ArenaList.rooms", rooms.len(), 5)?;
            for room in rooms {
                text_len("ArenaList room name", &room.name, 32)?;
                text_len("ArenaList room manager", &room.manager, 32)?;
            }
            Ok(())
        }
        Lobby { name, manager, .. } => {
            text_len("Lobby.name", name, 32)?;
            text_len("Lobby.manager", manager, 32)
        }
        LobbyMembers { groups } => {
            limit("LobbyMembers.groups", groups.len(), 2)?;
            for group in groups {
                check(group.group <= 1, "LobbyMembers group index exceeds 1")?;
                limit("LobbyMembers group members", group.members.len(), 16)?;
                for member in &group.members {
                    text_len("LobbyMembers member name", &member.name, 32)?;
                }
            }
            Ok(())
        }
        LobbyChat { from, text } => {
            optional_text("LobbyChat.from", from.as_deref(), 32)?;
            text_len("LobbyChat.text", text, 256)
        }
        LobbyBets { slots, .. } => limit("LobbyBets.slots", slots.len(), 4),
        Reported { reporter, charge, .. } => {
            text_len("Reported.reporter", reporter, 32)?;
            text_len("Reported.charge", charge, 64)
        }
        ReportList { rows, .. } => {
            limit("ReportList.rows", rows.len(), 8)?;
            for row in rows {
                text_len("ReportList row name", &row.name, 32)?;
                text_len("ReportList row reporter", &row.reporter, 32)?;
                text_len("ReportList row charge", &row.charge, 64)?;
            }
            Ok(())
        }
        Question {
            op, name, text, code, ..
        } => {
            check(
                *op == QuestionOp::Status || code.is_none(),
                "Question.code requires op status",
            )?;
            optional_text("Question.name", name.as_deref(), 32)?;
            optional_text("Question.text", text.as_deref(), 128)
        }
        RulerOpen { ruler, .. } => optional_text("RulerOpen.ruler", ruler.as_deref(), 32),
        ElectionReply { nominees, text, .. } => {
            limit("ElectionReply.nominees", nominees.len(), 10)?;
            for nominee in nominees {
                text_len("ElectionReply nominee name", &nominee.name, 32)?;
                if let Some(clan) = &nominee.clan {
                    clan_tag(clan)?;
                }
            }
            optional_text("ElectionReply.text", text.as_deref(), 1024)
        }
        ImpeachReply { names, .. } => {
            limit("ImpeachReply.names", names.len(), 64)?;
            for name in names {
                text_len("ImpeachReply supporter name", name, 32)?;
            }
            Ok(())
        }
        TreasuryReply { text, .. } => optional_text("TreasuryReply.text", text.as_deref(), 256),
        MapVoteReply { closes_in, zones, .. } => {
            check(
                closes_in.is_none_or(|value| value <= 2_678_400),
                "MapVoteReply.closes_in exceeds 2678400",
            )?;
            limit("MapVoteReply.zones", zones.len(), 8)
        }
        SiegeReply {
            clans,
            schedule,
            rates,
            ..
        } => {
            limit("SiegeReply.clans", clans.len(), 64)?;
            for row in clans {
                clan_tag(&row.clan)?;
            }
            limit("SiegeReply.schedule", schedule.len(), 8)?;
            for row in schedule {
                check(row.weekday <= 6, "SiegeReply schedule weekday exceeds 6")?;
                check(row.minute <= 1_439, "SiegeReply schedule minute exceeds 1439")?;
            }
            limit("SiegeReply.rates", rates.len(), 8)
        }
        CastleOwner {
            owner: Some(owner), ..
        } => clan_tag(owner),
        // WAR-106 (Q-2524): specs/32 bounds the list at 1,024 rows.
        CloakList { cloaks, .. } => limit("CloakList.cloaks", cloaks.len(), 1024),
        _ => Ok(()),
    }
}
