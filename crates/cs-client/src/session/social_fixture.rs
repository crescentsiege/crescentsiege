//! Bounds for specs/32 clan and social TOML fixtures. Outcomes are scripted by the fixture.

use std::collections::BTreeSet;

use super::{
    m10::{check, limit, text_len, validate_detail},
    m11::ClientMessage,
    messages::ServerMessage,
    social::SocialAction,
};

pub(super) fn validate_request(message: &ClientMessage) -> Result<(), String> {
    use ClientMessage::*;
    match message {
        ClanCreate { name } => clan_name(name),
        ClanRemove { name: value } | ClanTransfer { name: value } | RoomKick { name: value } => name(value),
        ClanSetDuty { name: value, duty } => {
            name(value)?;
            check((1..=254).contains(duty), "ClanSetDuty.duty must be in 1..=254")
        }
        ClanNoticeSet { text } => text_len("ClanNoticeSet.text", text, 1024),
        ClanMemberNoteSet { text } => text_len("ClanMemberNoteSet.text", text, 128),
        AllianceNoticeSet { text } => text_len("AllianceNoticeSet.text", text, 1024),
        ClanDonate { amount } => check(*amount > 0, "ClanDonate.amount must be positive"),
        AllianceRemove { clan } => check(*clan > 0, "AllianceRemove.clan must be positive"),
        SymbolUpload {
            width,
            height,
            pixels,
        } => {
            check(
                (8..=64).contains(width) && (8..=64).contains(height),
                "SymbolUpload dimensions must be in 8..=64",
            )?;
            validate_pixels(*width, *height, pixels)
        }
        SymbolRequest { clans } => {
            limit("SymbolRequest.clans", clans.len(), 32)?;
            check(
                !clans.contains(&0) && distinct(clans),
                "SymbolRequest.clans must be positive and distinct",
            )
        }
        ClanWarDeclare {
            target,
            name: opponent,
            ..
        } => {
            check(
                target.is_some() ^ opponent.is_some(),
                "ClanWarDeclare needs one target or name",
            )?;
            opponent.as_deref().map_or(Ok(()), name)
        }
        FriendAdd { name: value }
        | FriendRemove { name: value }
        | BlockAdd { name: value }
        | BlockRemove { name: value } => nonempty("Name", value, 32),
        MailDelete { ids } => {
            limit("MailDelete.ids", ids.len(), 100)?;
            check(
                !ids.is_empty() && distinct(ids),
                "MailDelete.ids must be nonempty and distinct",
            )
        }
        MailSend {
            to,
            subject,
            text,
            item,
            ..
        } => {
            nonempty("MailSend.to", to, 32)?;
            nonempty("MailSend.subject", subject, 96)?;
            text_len("MailSend.text", text, 1024)?;
            check(
                item.as_ref().is_none_or(|item| item.count > 0),
                "MailSend.item.count must be positive",
            )
        }
        RoomCreate {
            name: value,
            limit: seats,
            password,
        } => {
            nonempty("RoomCreate.name", value, 64)?;
            check((2..=32).contains(seats), "RoomCreate.limit must be in 2..=32")?;
            text_len("RoomCreate.password", password, 16)
        }
        RoomEnter { password, .. } | RoomSetPassword { password } => text_len("room password", password, 16),
        RoomSay { text } => nonempty("RoomSay.text", text, 512),
        NameChange { name, .. } => nonempty("NameChange.name", name, 48),
        _ => Ok(()),
    }
}

pub(super) fn validate_message(message: &ServerMessage) -> Result<(), String> {
    use ServerMessage::*;
    match message {
        ClanInvited { clan, inviter, .. } => {
            clan_name(clan)?;
            name(inviter)?;
        }
        AllianceInvited { clan, chief, .. } | ClanWarChallenged { clan, chief, .. } => {
            clan_name(clan)?;
            name(chief)?;
        }
        ClanMembers { members, .. } => {
            limit("ClanMembers.members", members.len(), 256)?;
            for member in members {
                name(&member.name)?;
                text_len("ClanMembers.members.note", &member.note, 128)?;
            }
        }
        ClanInfo { clan: Some(clan), .. } => {
            clan_name(&clan.name)?;
            text_len("ClanInfo.clan.notice", &clan.notice, 1024)?;
        }
        ClanEvent {
            name: member, other, ..
        } => {
            if let Some(member) = member {
                name(member)?;
            }
            if let Some(other) = other {
                clan_name(other)?;
            }
        }
        ClanRelations { relations } => limit("ClanRelations.relations", relations.len(), 64)?,
        ClanTransferCandidates { names } => validate_names("ClanTransferCandidates.names", names, 8)?,
        ClanDonations { entries } => {
            limit("ClanDonations.entries", entries.len(), 256)?;
            for entry in entries {
                name(&entry.name)?;
            }
        }
        AllianceList { clans, notice, .. } => {
            limit("AllianceList.clans", clans.len(), 16)?;
            text_len("AllianceList.notice", notice, 1024)?;
            for clan in clans {
                clan_name(&clan.name)?;
                limit("AllianceList.clans.officers", clan.officers.len(), 8)?;
                for officer in &clan.officers {
                    name(&officer.name)?;
                }
            }
        }
        ClanSymbol {
            version,
            width,
            height,
            pixels,
            ..
        } => {
            if *version == 0 {
                check(pixels.is_empty(), "a cleared ClanSymbol must have no pixels")?;
            } else {
                validate_pixels(*width, *height, pixels)?;
            }
        }
        ClanWarState { opponent_name, .. } => clan_name(opponent_name)?,
        EntitySocial { social, .. } => {
            if let Some(clan) = &social.clan {
                check(clan.id > 0, "SocialClan.id must be positive")?;
                clan_name(&clan.name)?;
            }
            if let Some(room) = &social.room {
                text_len("SocialTag.room.title", &room.title, 64)?;
            }
        }
        SocialResult {
            action,
            name: value,
            ids,
            detail,
            ..
        } => {
            if let Some(value) = value {
                clan_name(value)?;
            }
            let max = match action {
                SocialAction::MailDelete => 100,
                SocialAction::MailTake => 1,
                _ => 0,
            };
            limit("SocialResult.ids", ids.len(), max)?;
            validate_detail(detail)?;
        }
        EntityName { name: value, .. } => name(value)?,
        FriendList { friends } => {
            limit("FriendList.friends", friends.len(), 200)?;
            for friend in friends {
                name(&friend.name)?;
            }
        }
        FriendStatus {
            name: value,
            old_name,
            ..
        } => {
            name(value)?;
            if let Some(old_name) = old_name {
                name(old_name)?;
            }
        }
        BlockList { names } => validate_names("BlockList.names", names, 200)?,
        MailList { letters, .. } => {
            limit("MailList.letters", letters.len(), 200)?;
            for letter in letters {
                name(&letter.from)?;
                text_len("LetterHead.subject", &letter.subject, 96)?;
            }
        }
        MailBody { text, item, .. } => {
            text_len("MailBody.text", text, 1024)?;
            if let Some(item) = item {
                limit("ItemInst.props", item.props.len(), 8)?;
            }
        }
        RoomState {
            name: title,
            owner,
            members,
            ..
        } => {
            text_len("RoomState.name", title, 64)?;
            name(owner)?;
            validate_names("RoomState.members", members, 32)?;
        }
        RoomEvent {
            name: Some(value), ..
        } => name(value)?,
        RoomLine { from, text } => {
            name(from)?;
            text_len("RoomLine.text", text, 512)?;
        }
        RankingPage { entries, .. } => {
            limit("RankingPage.entries", entries.len(), 400)?;
            for entry in entries {
                check(entry.place > 0, "RankEntry.place must be positive")?;
                clan_name(&entry.name)?;
                if let Some(clan) = &entry.clan {
                    clan_name(&clan.name)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn name(value: &str) -> Result<(), String> {
    text_len("Name", value, 32)
}

fn clan_name(value: &str) -> Result<(), String> {
    text_len("ClanName", value, 48)
}

fn validate_names(field: &str, values: &[String], max: usize) -> Result<(), String> {
    limit(field, values.len(), max)?;
    values.iter().try_for_each(|value| name(value))
}

fn nonempty(field: &str, value: &str, max: usize) -> Result<(), String> {
    check(!value.is_empty(), &format!("{field} must be nonempty"))?;
    text_len(field, value, max)
}

fn distinct<T: Ord>(values: &[T]) -> bool {
    let mut seen = BTreeSet::new();
    values.iter().all(|value| seen.insert(value))
}

fn validate_pixels(width: u8, height: u8, pixels: &[u8]) -> Result<(), String> {
    limit("symbol pixels", pixels.len(), 16_384)?;
    check(
        pixels.len() == usize::from(width) * usize::from(height) * 4,
        "symbol pixel count must be width × height × 4",
    )
}
