use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_storage::{
    AccountId, CharId, SECS_PER_DAY,
    seals::{Request, Response},
    world::{WorldRequest, WorldResponse},
};

use crate::{world::WorldContext, zone::ZoneSession};

use super::{Failure, Outcome, higher_target};

async fn storage(ctx: &WorldContext<'_>, request: WorldRequest) -> Result<WorldResponse, Failure> {
    ctx.storage
        .world_request(request)
        .map_err(|_| "storage is busy")?
        .await
        .map_err(|error| error.to_string().into())
}

pub(super) async fn reset(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    level: u8,
    name: Option<&str>,
) -> Result<Outcome, Failure> {
    let world = ctx.world.config.id;
    let target = match name {
        None => Some(caller.clone()),
        Some(name) => ctx.data.simulation.session_by_name(world, name),
    };
    let (id, name) = if let Some(target) = &target {
        let target_level = target.gm_level().as_u8();
        if target_level > level {
            return Err(higher_target(level, target_level));
        }
        (target.char_id, target.name())
    } else {
        let character = ctx
            .storage
            .get_character_by_name(world, name.unwrap_or_default())
            .map_err(|_| "storage is busy")?
            .await
            .map_err(|_| "could not look up character")?
            .ok_or("no such player")?;
        let account = character.account_id.ok_or("no such player")?;
        let level_of = ctx
            .storage
            .get_account_by_id(account)
            .map_err(|_| "storage is busy")?
            .await
            .map_err(|_| "could not look up account")?
            .ok_or("no such player")?
            .gm_level
            .as_u8();
        if level_of > level {
            return Err(higher_target(level, level_of));
        }
        (character.id, character.name)
    };
    let day = ctx.data.simulation.fortune_time().div_euclid(SECS_PER_DAY);
    storage(ctx, WorldRequest::ResetFortune(id, day)).await?;
    if let Some(target) = target {
        target.set_fortune_count(day, 0);
    }
    Ok(Outcome::Reply(format!("reset today's fortune draws for {name}")))
}

async fn live_locations(
    ctx: &WorldContext<'_>,
    serials: BTreeSet<u64>,
) -> Result<BTreeMap<u64, String>, Failure> {
    let serials = Arc::new(serials);
    let mut locations = BTreeMap::new();
    if !serials.is_empty() {
        for zone in ctx.world.zones.values() {
            let found = zone
                .seal_locations(serials.clone())
                .await
                .map_err(|error| error.to_string())?;
            locations.extend(found);
        }
    }
    Ok(locations)
}

pub(super) async fn list(ctx: &WorldContext<'_>) -> Result<Outcome, Failure> {
    let mut after = CharId(0);
    let mut report = vec!["sealed characters".to_owned()];
    loop {
        let WorldResponse::Seal(Response::List(rows)) = storage(
            ctx,
            WorldRequest::Seal(Request::List(Some(ctx.world.config.id), after, 256)),
        )
        .await?
        else {
            return Err("could not list character seals".into());
        };
        let more = rows.len() == 256;
        let locations = live_locations(ctx, rows.iter().map(|row| row.serial).collect()).await?;
        for row in rows {
            after = row.character;
            let location = locations
                .get(&row.serial)
                .map(String::as_str)
                .or(row.location.as_deref())
                .unwrap_or("missing");
            report.push(format!(
                "{} {} serial {} {location}",
                row.character, row.name, row.serial
            ));
        }
        if !more {
            break;
        }
    }
    Ok(Outcome::Report(report))
}

pub(super) async fn restore(
    ctx: &WorldContext<'_>,
    character: CharId,
    account: &str,
    slot: u8,
) -> Result<Outcome, Failure> {
    if slot >= ctx.data.characters.slots {
        return Err("invalid character slot".into());
    }
    let account = if let Ok(id) = account.parse::<u64>() {
        ctx.storage.get_account_by_id(AccountId(id))
    } else {
        ctx.storage.get_account_by_name(account)
    }
    .map_err(|_| "storage is busy")?
    .await
    .map_err(|_| "could not look up account")?
    .ok_or("no such account")?;
    let after = CharId(character.0.saturating_sub(1));
    let WorldResponse::Seal(Response::List(rows)) = storage(
        ctx,
        WorldRequest::Seal(Request::List(Some(ctx.world.config.id), after, 1)),
    )
    .await?
    else {
        return Err("could not find sealed character".into());
    };
    let row = rows
        .first()
        .filter(|row| row.character == character)
        .ok_or("no such sealed character")?;
    if !live_locations(ctx, BTreeSet::from([row.serial]))
        .await?
        .is_empty()
    {
        return Err("sealed item still exists".into());
    }
    let WorldResponse::Seal(Response::Restored(serial)) = storage(
        ctx,
        WorldRequest::Seal(Request::Restore {
            character,
            account: account.id,
            world: ctx.world.config.id,
            slot,
            one_nation: ctx.data.characters.one_nation,
        }),
    )
    .await?
    else {
        return Err("could not restore sealed character".into());
    };
    ctx.data.simulation.seal_records.remove(serial);
    Ok(Outcome::Reply(format!(
        "restored sealed character {character} to account {} slot {slot}",
        account.id
    )))
}
