use cs_proto::SocialCode;
use cs_storage::social::{Request, Response};
use cs_storage::world::{NameSource, NameSubject, WorldRequest, WorldResponse};
use cs_storage::{ItemInstance, WorldId};

use crate::clans::admin::{Edit, WarDecision};
use crate::clans::api::{SystemLetter, SystemLetterKind};
use crate::world::WorldContext;
use crate::zone::{Simulation, ZoneSession};

use super::{Failure, Outcome, line::Social};

pub(super) async fn execute(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    level: u8,
    find: impl Fn(&str) -> Result<ZoneSession, Failure>,
    command: Social<'_>,
) -> Result<Outcome, Failure> {
    let world = ctx.world.config.id;
    let sim = &ctx.data.simulation;
    let clans = sim.clans(world).ok_or("clan service is unavailable")?;
    let clan_id = |name: &str| clans.admin_clan_id(name).ok_or("no such clan");
    let actor = Some(caller.char_id);
    let edit = match command {
        Social::Info(name) => {
            let id = match clans.admin_clan_id(name) {
                Some(id) => id,
                None => {
                    clans
                        .membership(find(name)?.char_id)
                        .ok_or("character has no clan")?
                        .clan
                }
            };
            return clans.admin_info(id).map(Outcome::Report).map_err(refused);
        }
        Social::RenameClan(clan, new_name) => {
            let id = clan_id(clan)?;
            let name = clans.admin_rename(actor, id, new_name).await.map_err(refused)?;
            sim.flush_clan_tags(world, clans.member_zones(id)).await;
            return Ok(Outcome::Reply(format!("renamed clan to {name}")));
        }
        Social::Chief(clan, name) => Edit::Chief(clan_id(clan)?, find(name)?.char_id),
        Social::Duty(name, duty) => Edit::Duty(find(name)?.char_id, duty),
        Social::Add(clan, name, duty) => {
            let id = clan_id(clan)?;
            let target = find(name)?;
            let character = clans
                .social()
                .character(target.char_id)
                .await
                .ok_or("no such player")?;
            clans
                .admin_edit(actor, Edit::Add(id, &character, duty))
                .await
                .map_err(refused)?;
            return Ok(Outcome::Reply("clan member added".into()));
        }
        Social::Remove(name) => Edit::Remove(find(name)?.char_id),
        Social::Tier(clan, tier) => Edit::Tier(clan_id(clan)?, tier),
        Social::Notice(clan) => Edit::ClearNotice(clan_id(clan)?),
        Social::Disband(clan) => Edit::Disband(clan_id(clan)?),
        Social::Restore(clan) => {
            let id = clans.admin_restore(actor, clan).await.map_err(refused)?;
            return Ok(Outcome::Reply(format!("restored clan {id}")));
        }
        Social::Rename(character, name) => {
            let target = find(character)?;
            let zone = target
                .resident_key()
                .and_then(|zone| sim.zone_at(world, zone))
                .ok_or("no such player")?;
            let name = zone
                .gm_rename(caller.char_id, target.char_id, level, name.to_owned())
                .await
                .map_err(refused)?;
            return Ok(Outcome::Reply(format!("renamed character to {name}")));
        }
        Social::Send(character, subject, money, item, count) => {
            let receiver = find(character)?;
            let item = item
                .map(|number| attachment(sim, ctx.storage, world, number, count))
                .transpose()?;
            let id = clans
                .send_system_letter(SystemLetter {
                    receiver: receiver.char_id,
                    kind: SystemLetterKind::System,
                    sender_name: caller.name(),
                    subject: subject.to_owned(),
                    text: String::new(),
                    money,
                    item,
                })
                .await
                .map_err(|error| error.to_string())?;
            return Ok(Outcome::Reply(format!("sent system letter {id}")));
        }
        Social::List(character) => {
            let target = find(character)?;
            let Some(Response::Mailbox(letters)) =
                clans.social().read(Request::Mailbox(target.char_id)).await
            else {
                return Err("mailbox lookup failed".into());
            };
            let report = std::iter::once(format!("mail for {}", target.name()))
                .chain(letters.into_iter().map(|letter| {
                    format!(
                        "{} | {} | {:?} | {} | {} | {} | money {} | item {} | {}",
                        letter.id,
                        letter.subject,
                        letter.kind,
                        letter.sender_name,
                        letter.sent,
                        letter.expires,
                        letter.money,
                        letter.item.as_ref().map_or(0, |item| item.item),
                        if letter.read { "read" } else { "unread" }
                    )
                }))
                .collect();
            return Ok(Outcome::Report(report));
        }
        Social::Close(name) => {
            let target = find(name)?;
            let zone = target
                .resident_key()
                .and_then(|zone| sim.zone_at(world, zone))
                .ok_or("no such player")?;
            zone.gm_close_room(target.char_id, level)
                .await
                .map_err(|error| super::zone_failure(level, error))?;
            return Ok(Outcome::Reply("chat room closed".into()));
        }
        Social::Points(clan, change) => Edit::Points(clan_id(clan)?, change),
        Social::Symbol(clan) => {
            let id = clan_id(clan)?;
            clans
                .clear_symbol(id, caller.char_id)
                .await
                .map_err(|error| error.to_string())?;
            sim.flush_clan_tags(world, clans.member_zones(id)).await;
            return Ok(Outcome::Reply("clan symbol cleared".into()));
        }
        Social::Dissolve(clan) => Edit::Dissolve(clan_id(clan)?),
        Social::End(clan, result) => {
            let decision = match result {
                "win" => WarDecision::Win,
                "lose" => WarDecision::Lose,
                "draw" => WarDecision::Draw,
                _ => return Err("invalid conflict outcome".into()),
            };
            clans
                .admin_end_conflict(clan_id(clan)?, decision, caller.char_id)
                .await
                .map_err(|error| error.to_string())?;
            return Ok(Outcome::Reply("clan conflict ended".into()));
        }
        Social::Compute(id) => {
            clans
                .compute_ranking(id)
                .await
                .map_err(|error| error.to_string())?;
            return Ok(Outcome::Reply("ranking computed".into()));
        }
        Social::Show(id, nation) => {
            let lines = clans
                .ranking_report(id, nation.unwrap_or(0), caller.char_id)
                .ok_or("ranking not found")?;
            let mut report = vec![format!("ranking {id} first page")];
            report.extend(lines);
            return Ok(Outcome::Report(report));
        }
        Social::History { clan, name, limit } => {
            let subject = if clan {
                NameSubject::Clan(clan_id(name)?)
            } else {
                NameSubject::Character(find(name)?.char_id)
            };
            let reply = ctx
                .storage
                .world_request(WorldRequest::NameHistory(world, subject, limit))
                .map_err(|error| error.to_string())?;
            let WorldResponse::NameHistory(entries) = reply.await.map_err(|error| error.to_string())? else {
                return Err("name history lookup failed".into());
            };
            let mut report = vec![format!("name history for {name}")];
            report.extend(entries.into_iter().map(|entry| {
                let source = match entry.source {
                    NameSource::Item { actor, serial } => format!("item {serial} actor #{actor}"),
                    NameSource::Gm(actor) => format!("gm #{actor}"),
                    NameSource::Service(actor) => format!("service actor #{actor}"),
                    NameSource::Administrator => "administrator".into(),
                };
                format!(
                    "{} | {} → {} | {source}",
                    crate::admin::format_unix_utc(entry.time),
                    entry.old_name,
                    entry.new_name
                )
            }));
            return Ok(Outcome::Report(report));
        }
    };
    clans.admin_edit(actor, edit).await.map_err(refused)?;
    Ok(Outcome::Reply("clan updated".into()))
}

fn refused(code: SocialCode) -> Failure {
    if code == SocialCode::Offline {
        "no such player".into()
    } else {
        format!("{code:?}").into()
    }
}

fn attachment(
    simulation: &Simulation,
    storage: &cs_storage::StorageHandle,
    world: WorldId,
    number: u32,
    count: u32,
) -> Result<ItemInstance, Failure> {
    let view = simulation
        .inventory
        .catalog
        .resolve(number)
        .ok_or("no such item")?;
    if count > crate::inventory::column(view, "stack_max").max(1) {
        return Err("attachment count exceeds stack size".into());
    }
    let mut item = crate::inventory::initial_item(view, crate::login::now().try_into().unwrap_or_default());
    item.serial = simulation
        .allocate_item_serial(storage, world)
        .ok_or("item serial unavailable")?;
    item.count = count;
    Ok(item)
}
