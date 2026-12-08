//! Selects a clan's cloak before the ordinary per-body character dressing step.

use cs_formats::table::Value;
use cs_profile::ProfileValue;
use cs_world::{
    entities::{Entity, Kind},
    items::outfit::{BackOverride, CloakMaterial},
};

use crate::{front::roles::FrontContent, session::messages::state_bits};

use super::{feature, picture, row, uint_field};

pub(crate) fn outfit(
    content: &FrontContent,
    entity: &Entity,
    own: &Entity,
    zone: u16,
) -> Option<BackOverride> {
    if entity.kind != Kind::Player || entity.outfit.form.is_some() {
        return None;
    }
    let profile = &content.profile;
    if entity.nation != own.nation
        && (entity.state | own.state) & state_bits::GM == 0
        && profile
            .list("clans.cloak_hidden_zones")
            .is_some_and(|zones| zones.contains(&ProfileValue::Int(i64::from(zone))))
    {
        return None;
    }
    let tag = entity.social.as_ref().and_then(|social| social.clan.as_ref());
    let title_cloak = profile
        .get("clans.title_cloak")
        .filter(|setting| {
            entity
                .standing
                .is_some_and(|standing| uint_field(Some(setting), "title") == Some(u32::from(standing.title)))
        })
        .and_then(|setting| uint_field(Some(setting), "cloak"));
    let (cloak, colour) = if let Some(cloak) = title_cloak {
        (cloak, 0)
    } else {
        let tag = tag?;
        (u32::from(tag.cloak), tag.cloak_colour)
    };
    let design = row(&content.tables, "clan_cloaks", cloak)?;
    let Value::UInt(model) = design.get("plug_model")? else {
        return None;
    };
    let emblem = tag.and_then(|tag| {
        let tier = row(&content.tables, "clan_tiers", tag.tier);
        let valid_grade = match tier.and_then(|tier| tier.get("cloak_emblem_max_grade")) {
            Some(Value::UInt(max)) => u64::from(tag.grade) <= max,
            _ => true,
        };
        (tag.symbol > 0 && valid_grade && feature(tier, "features", "symbol"))
            .then(|| crate::m11::symbols::texture_id(tag.id))
    });
    Some(BackOverride {
        model: u32::try_from(model).ok()?,
        replace_worn: profile.bool("clans.cloak_replaces").unwrap_or(true),
        material: CloakMaterial {
            base: picture(Some(design), "texture").map(str::to_owned),
            blend: picture(Some(design), "blend_texture").map(str::to_owned),
            emblem,
            colour,
        },
    })
}

/// Formats the grade for a cloak design. The cloak shop consumes this in its own wave.
pub(crate) fn grade_line(
    text: crate::hud::Text<'_>,
    tables: &std::collections::BTreeMap<String, cs_formats::table::Table>,
    cloak: u16,
) -> Option<String> {
    let design = row(tables, "clan_cloaks", cloak)?;
    let Value::UInt(tier) = design.get("tier")? else {
        return None;
    };
    let tier = row(tables, "clan_tiers", u32::try_from(tier).ok()?)?;
    let grade = match tier.get("display_grade") {
        Some(Value::UInt(grade)) => grade,
        _ => match design.get("grade") {
            Some(Value::UInt(grade)) => grade,
            _ => 0,
        },
    };
    text.optional_format(
        super::label(Some(tier), "grade_text")?,
        &[("grade", cs_formats::strings::format::Value::UInt(grade))],
    )
}
