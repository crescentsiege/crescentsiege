//! Administrative clan and mail operations (CSS-161).

use cs_proto::SocialCode;
use cs_storage::social::{LetterKind, Request, Response};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{GmLevel, WorldId};
use serde::{Deserialize, Serialize};

use super::{AdminContext, AdminError};
use crate::{
    config::ServerConfig,
    content,
    world::Stats,
    zone::rules::{self, Rules},
};

#[derive(Debug, clap::Subcommand, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ClanCommand {
    List,
    Show { clan: String },
    Rename { clan: String, name: String },
    Disband { clan: String },
    Restore { clan: String },
    SetChief { clan: String, character: String },
}

pub(crate) fn refused(code: SocialCode) -> AdminError {
    AdminError::InvalidArgument(format!("{code:?}"))
}

/// Runs a clan operation on an exclusively opened, stopped server database.
pub fn stopped_clan(
    ctx: &AdminContext,
    config: Option<&ServerConfig>,
    world: WorldId,
    command: &ClanCommand,
) -> Result<Vec<String>, AdminError> {
    let settings = if matches!(command, ClanCommand::List | ClanCommand::Show { .. }) {
        None
    } else {
        let content = content::load_content(&config.ok_or(AdminError::ContentRequired)?.content)?;
        Some(crate::clans::Settings::load(&content)?)
    };
    crate::clans::admin::stopped(
        ctx.storage.as_ref(),
        settings.as_ref(),
        world,
        ctx.clock.now_unix_secs(),
        command,
    )
}

/// Runs the same bounded expiry batches as the realm's background task.
pub fn stopped_mail_purge(
    ctx: &AdminContext,
    config: Option<&ServerConfig>,
    world: WorldId,
) -> Result<usize, AdminError> {
    let release = config
        .map(|config| content::load_content(&config.content))
        .transpose()?;
    let policy = release
        .as_ref()
        .map(|release| {
            let stats = Stats::load(release)?;
            let rules = Rules::new(release.zone_rules.as_ref().ok_or(AdminError::ContentRequired)?)
                .map_err(|error| AdminError::InvalidArgument(error.to_string()))?;
            let capacity = release
                .profile
                .int("mail.capacity")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(20);
            let days = release.profile.int("mail.returned_days").unwrap_or(7);
            Ok::<_, AdminError>((stats, rules, capacity, days))
        })
        .transpose()?;
    let now = ctx.clock.now_unix_secs();
    let submit = |request| {
        ctx.storage
            .world_request(&WorldRequest::Social(Box::new(request)))
    };
    let mut count = 0;
    loop {
        let WorldResponse::Social(Response::Mailbox(letters)) = submit(Request::Expiring(world, now))? else {
            return Err(refused(SocialCode::Other));
        };
        if letters.is_empty() {
            return Ok(count);
        }
        for letter in letters {
            let mut capacity = 20;
            let mut days = 7;
            if let Some((stats, rules, default_capacity, returned_days)) = &policy {
                capacity = *default_capacity;
                days = *returned_days;
                if !letter.read
                    && letter.kind == LetterKind::Player
                    && let Some(sender) = letter.sender
                    && let Some(character) = ctx.storage.load_character(sender)?
                    && !character.is_deleted()
                    && let Ok(view) = stats.live_view(&character, 0, None, 0, rules, &Default::default())
                {
                    let view = rules::player_view(
                        &character,
                        &view.spawn,
                        &view.rule_stats,
                        GmLevel::Player,
                        "standing",
                    )
                    .value();
                    capacity = crate::social::mail_capacity(rules, Some(&view), capacity);
                }
            }
            if !matches!(
                submit(Request::Expire {
                    letter,
                    now,
                    returned_until: now.saturating_add(days * 86_400),
                    capacity,
                })?,
                WorldResponse::Social(Response::Expired(_))
            ) {
                return Err(refused(SocialCode::Other));
            }
            count += 1;
        }
    }
}

#[cfg(unix)]
pub(crate) async fn running_clan(
    service: &crate::clans::api::ClanService,
    simulation: &crate::zone::Simulation,
    world: WorldId,
    command: ClanCommand,
) -> Result<Vec<String>, AdminError> {
    use crate::clans::admin::Edit;
    let find = |clan: &str| service.admin_clan_id(clan).ok_or(refused(SocialCode::NotFound));
    let edit = match command {
        ClanCommand::List => return Ok(service.admin_list()),
        ClanCommand::Show { clan } => return service.admin_info(find(&clan)?).map_err(refused),
        ClanCommand::Rename { clan, name } => {
            let id = find(&clan)?;
            let name = service.admin_rename(None, id, &name).await.map_err(refused)?;
            simulation.flush_clan_tags(world, service.member_zones(id)).await;
            return Ok(vec![format!("renamed clan to {name}")]);
        }
        ClanCommand::Restore { clan } => {
            let id = service.admin_restore(None, &clan).await.map_err(refused)?;
            return Ok(vec![format!("restored clan {id}")]);
        }
        ClanCommand::Disband { clan } => Edit::Disband(find(&clan)?),
        ClanCommand::SetChief { clan, character } => {
            let id = find(&clan)?;
            let chief = service
                .admin_member_id(id, &character)
                .ok_or(refused(SocialCode::NotMember))?;
            Edit::Chief(id, chief)
        }
    };
    service.admin_edit(None, edit).await.map_err(refused)?;
    Ok(vec!["clan updated".into()])
}
