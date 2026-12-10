//! Administrative character commands: `list`, `rename`, `move`, `restore`
//! (SRV-002, CHA-003, CHA-004, CHA-008, STR-031).
//!
//! On a running server, `rename` and `move` hold the character's account offline while they
//! write, and refuse a character whose account has a session (SRV-031).

use std::io::Write;

use cs_formats::strings::player::NameUse;
use cs_storage::{CharId, Character, StorageError, WorldId, ZoneId, names_match};
use tracing::info;

use super::{AdminContext, AdminError, CharacterContent, format_unix_utc};

const PAGE_LIMIT: u32 = 500;

/// Options for [`list`].
#[derive(Debug, Clone)]
pub struct ListCharactersOptions<'a> {
    pub world: Option<WorldId>,
    pub all_worlds: bool,
    pub account_name: Option<&'a str>,
    pub include_deleted: bool,
}

/// Lists characters filtered by world (default: first configured world), account and deletion state.
pub fn list(
    ctx: &AdminContext,
    options: &ListCharactersOptions<'_>,
    out: &mut impl Write,
) -> Result<Vec<Character>, AdminError> {
    let world_filter = if options.all_worlds {
        None
    } else {
        Some(ctx.resolve_world(options.world))
    };
    let account_id_filter = match options.account_name {
        Some(name) => {
            let acc = ctx
                .storage
                .get_account_by_name(name)?
                .ok_or(AdminError::Storage(StorageError::AccountNotFound))?;
            Some(acc.id)
        }
        None => None,
    };

    let mut all = collect_all_characters(ctx, world_filter, options.include_deleted)?;
    if let Some(account_id) = account_id_filter {
        all.retain(|ch| ch.account_id == Some(account_id));
    }

    writeln!(
        out,
        "id\tworld\taccount_id\tslot\tname\tlevel\tzone\tposition\tstatus"
    )?;
    for ch in &all {
        let account_col = ch.account_id.map_or_else(|| "-".to_owned(), |id| id.to_string());
        let slot_col = ch.slot.map_or_else(|| "-".to_owned(), |slot| slot.to_string());
        let status_col = ch.deleted_at.map_or_else(
            || "active".to_owned(),
            |ts| format!("deleted ({})", format_unix_utc(ts)),
        );
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.2},{:.2},{:.2}\t{}",
            ch.id,
            ch.world,
            account_col,
            slot_col,
            ch.name,
            ch.state.level,
            ch.state.zone,
            ch.state.position[0],
            ch.state.position[1],
            ch.state.position[2],
            status_col
        )?;
    }
    Ok(all)
}

/// Renames an active character, validating STR-031/STR-032 and holding the old name per CHA-008.
pub fn rename(
    ctx: &AdminContext,
    target: &str,
    new_name: &str,
    world: Option<WorldId>,
    by_id: bool,
    out: &mut impl Write,
) -> Result<Character, AdminError> {
    let Some(CharacterContent::Rename { rule, filter }) = &ctx.character_content else {
        return Err(AdminError::ContentRequired);
    };
    let normalized = rule
        .check(new_name)
        .map_err(|err| AdminError::InvalidCharacterName(err.to_string()))?;
    if filter.is_blocked(NameUse::Character, &normalized) {
        return Err(AdminError::InvalidCharacterName(
            "name contains a blocked word (STR-032)".to_owned(),
        ));
    }

    let character = resolve_character(ctx, target, world, by_id, false)?;
    let _offline = ctx.hold_offline(&character)?;
    let old_name = character.name.clone();
    let updated = ctx.storage.rename_character(character.id, &normalized)?;
    info!(
        event = "character_rename",
        char_id = updated.id.as_u64(),
        world = updated.world,
        old_name = %old_name,
        new_name = %updated.name,
        time = %ctx.now_rfc3339(),
        uid = ctx.path.uid(),
        pid = ctx.path.pid(),
        "renamed character via {}",
        ctx.path
    );
    writeln!(
        out,
        "renamed character id={} world={} from {} to {}",
        updated.id, updated.world, old_name, updated.name
    )?;
    Ok(updated)
}

/// Moves an active character to a new zone, position and optional heading (SRV-002).
#[allow(clippy::too_many_arguments)]
pub fn move_character(
    ctx: &AdminContext,
    target: &str,
    zone: ZoneId,
    position: [f32; 3],
    heading: Option<f32>,
    world: Option<WorldId>,
    by_id: bool,
    out: &mut impl Write,
) -> Result<CharId, AdminError> {
    if !position.iter().all(|v| v.is_finite()) {
        return Err(AdminError::InvalidArgument(
            "position coordinates must be finite numbers".to_owned(),
        ));
    }
    if let Some(h) = heading
        && !h.is_finite()
    {
        return Err(AdminError::InvalidArgument(
            "heading must be a finite number".to_owned(),
        ));
    }

    let Some(CharacterContent::Move { zone: hosted, bounds }) = &ctx.character_content else {
        return Err(AdminError::ContentRequired);
    };
    if zone != *hosted {
        return Err(AdminError::InvalidArgument(format!(
            "zone {zone} is not hosted in this context"
        )));
    }
    let [x, _, z] = position;
    if let Some(bounds) = bounds
        && [x, z]
            .into_iter()
            .map(f64::from)
            .zip(bounds.min.into_iter().zip(bounds.max))
            .any(|(p, (min, max))| !(min..=max).contains(&p))
    {
        return Err(AdminError::InvalidArgument(format!(
            "position is outside zone {zone}'s terrain (TER-033)"
        )));
    }

    let character = resolve_character(ctx, target, world, by_id, false)?;
    let _offline = ctx.hold_offline(&character)?;
    let effective_heading = heading.unwrap_or(character.state.heading);
    ctx.storage
        .move_character(character.id, zone, position, effective_heading)?;
    info!(
        event = "character_move",
        char_id = character.id.as_u64(),
        world = character.world,
        name = %character.name,
        zone,
        x = position[0],
        y = position[1],
        z = position[2],
        heading = effective_heading,
        time = %ctx.now_rfc3339(),
        uid = ctx.path.uid(),
        pid = ctx.path.pid(),
        "moved character via {}",
        ctx.path
    );
    writeln!(
        out,
        "moved character id={} name={} to zone={} pos=({:.2}, {:.2}, {:.2}) heading={:.2}",
        character.id, character.name, zone, position[0], position[1], position[2], effective_heading
    )?;
    Ok(character.id)
}

/// Restores a soft-deleted character within `characters.purge_days` (CHA-004).
pub fn restore(
    ctx: &AdminContext,
    target: &str,
    slot: Option<u8>,
    world: Option<WorldId>,
    by_id: bool,
    out: &mut impl Write,
) -> Result<Character, AdminError> {
    if !matches!(ctx.character_content, Some(CharacterContent::Restore)) {
        return Err(AdminError::ContentRequired);
    }
    let character = resolve_character(ctx, target, world, by_id, true)?;
    let restored = ctx.storage.restore_character(character.id, slot)?;
    info!(
        event = "character_restore",
        char_id = restored.id.as_u64(),
        world = restored.world,
        name = %restored.name,
        slot = ?restored.slot,
        time = %ctx.now_rfc3339(),
        uid = ctx.path.uid(),
        pid = ctx.path.pid(),
        "restored deleted character via {}",
        ctx.path
    );
    writeln!(
        out,
        "restored character id={} world={} name={} slot={}",
        restored.id,
        restored.world,
        restored.name,
        restored.slot.map_or_else(|| "-".to_owned(), |s| s.to_string())
    )?;
    Ok(restored)
}

fn resolve_character(
    ctx: &AdminContext,
    target: &str,
    world: Option<WorldId>,
    by_id: bool,
    deleted_only: bool,
) -> Result<Character, AdminError> {
    if by_id {
        let raw_id: u64 = target
            .parse()
            .map_err(|_| AdminError::InvalidArgument(format!("invalid character ID {target:?}")))?;
        let ch = ctx
            .storage
            .load_character(CharId(raw_id))?
            .ok_or(AdminError::Storage(StorageError::CharacterNotFound))?;
        if deleted_only && !ch.is_deleted() {
            return Err(AdminError::Storage(StorageError::CharacterNotDeleted));
        }
        if !deleted_only && ch.is_deleted() {
            return Err(AdminError::Storage(StorageError::CharacterNotFound));
        }
        return Ok(ch);
    }

    let world_id = ctx.resolve_world(world);
    let all = collect_all_characters(ctx, Some(world_id), deleted_only)?;
    let mut matches: Vec<Character> = all
        .into_iter()
        .filter(|ch| {
            let state_ok = if deleted_only {
                ch.is_deleted()
            } else {
                !ch.is_deleted()
            };
            state_ok && names_match(&ch.name, target)
        })
        .collect();

    match matches.len() {
        0 => Err(AdminError::Storage(StorageError::CharacterNotFound)),
        1 => Ok(matches.remove(0)),
        count => Err(AdminError::AmbiguousCharacter {
            name: target.to_owned(),
            world: world_id,
            count,
        }),
    }
}

fn collect_all_characters(
    ctx: &AdminContext,
    world: Option<WorldId>,
    include_deleted: bool,
) -> Result<Vec<Character>, AdminError> {
    let mut result = Vec::new();
    let mut after_id: Option<CharId> = None;
    loop {
        let batch = ctx
            .storage
            .list_all_characters(world, include_deleted, after_id, PAGE_LIMIT)?;
        let count = batch.len();
        after_id = batch.last().map(|ch| ch.id);
        result.extend(batch);
        if count < PAGE_LIMIT as usize {
            break;
        }
    }
    Ok(result)
}
