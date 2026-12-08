//! ENT-056 binding file and link checks. Clip resolution uses the loaded character's clip table.

use std::collections::BTreeSet;

use cs_formats::{character::clips::MAX_NAME_BYTES, table::Value};
use serde::Deserialize;

use super::{FILE, client};
use crate::{Problem, ProblemKind, Profile, ProfileSource, ValueType as V, load::read_toml};

pub const BINDINGS_FILE: &str = "profile/entities/bindings.toml";
pub const MAX_BINDINGS: usize = 4096;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    Player,
    Npc,
    Monster,
    Placeholder,
}

/// Context for clip lookup. Forms occur in animation bindings independently of entity kinds.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnimationKind {
    Player,
    Npc,
    Monster,
    Placeholder,
    Form,
}

impl From<BindingKind> for AnimationKind {
    fn from(kind: BindingKind) -> Self {
        match kind {
            BindingKind::Player => Self::Player,
            BindingKind::Npc => Self::Npc,
            BindingKind::Monster => Self::Monster,
            BindingKind::Placeholder => Self::Placeholder,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ClipReference {
    Index(u16),
    Name(String),
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClipChoice {
    #[default]
    First,
    Random,
    Cycle,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnimationBinding {
    pub kind: Vec<AnimationKind>,
    pub looks: Option<Vec<u32>>,
    pub action: String,
    #[serde(default = "unarmed")]
    pub weapon: String,
    pub clips: Vec<ClipReference>,
    #[serde(default)]
    pub choice: ClipChoice,
    pub weights: Option<Vec<u16>>,
    pub blend: Option<f32>,
    #[serde(default)]
    pub upper: bool,
}

fn unarmed() -> String {
    "none".to_owned()
}

pub(crate) fn read(source: &dyn ProfileSource, problems: &mut Vec<Problem>) -> Vec<AnimationBinding> {
    let Some(file) = read_toml(source, BINDINGS_FILE, problems) else {
        return Vec::new();
    };
    for key in file.keys().filter(|key| *key != "binding") {
        invalid(problems, BINDINGS_FILE, key, "unknown key");
    }
    let Some(rows) = file.get("binding") else {
        return Vec::new();
    };
    let Some(rows) = rows.as_array().filter(|rows| rows.len() <= MAX_BINDINGS) else {
        invalid(
            problems,
            BINDINGS_FILE,
            "binding",
            "expected an array of at most 4096 bindings",
        );
        return Vec::new();
    };
    rows.iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let path = format!("binding[{index}]");
            let binding: AnimationBinding = match row.clone().try_into() {
                Ok(binding) => binding,
                Err(error) => {
                    invalid(problems, BINDINGS_FILE, &path, error.to_string());
                    return None;
                }
            };
            for (field, valid, message) in [
                (
                    "kind",
                    !binding.kind.is_empty(),
                    "specify at least one character kind",
                ),
                (
                    "looks",
                    binding.looks.as_ref().is_none_or(|looks| looks.len() <= 64),
                    "at most 64 look IDs",
                ),
                (
                    "action",
                    valid_name(&binding.action),
                    "expected 1 to 32 bytes from [a-z0-9_]",
                ),
                (
                    "weapon",
                    valid_name(&binding.weapon),
                    "expected 1 to 32 bytes from [a-z0-9_]",
                ),
                (
                    "clips",
                    (1..=16).contains(&binding.clips.len())
                        && binding.clips.iter().all(|clip| match clip {
                            ClipReference::Index(_) => true,
                            ClipReference::Name(name) => {
                                !name.is_empty()
                                    && name.len() <= MAX_NAME_BYTES
                                    && !name.chars().any(char::is_control)
                            }
                        }),
                    "expected 1 to 16 clip indices or valid clip names",
                ),
                (
                    "weights",
                    binding.weights.as_ref().is_none_or(|weights| {
                        binding.choice == ClipChoice::Random
                            && weights.len() == binding.clips.len()
                            && weights.iter().any(|&weight| weight != 0)
                    }),
                    "random weights must match the clips and include a positive weight",
                ),
                (
                    "blend",
                    binding.blend.is_none_or(|blend| (0.0..=10.0).contains(&blend)),
                    "expected 0 to 10 seconds",
                ),
            ] {
                if !valid {
                    invalid(problems, BINDINGS_FILE, &format!("{path}.{field}"), message);
                }
            }
            Some(binding)
        })
        .collect()
}

fn valid_name(name: &str) -> bool {
    V::Symbol { max_len: 32 }.accept(name.into()).is_ok()
}

fn invalid(problems: &mut Vec<Problem>, file: &str, key: &str, message: impl Into<String>) {
    problems.push(Problem::key(file, key, ProblemKind::Invalid(message.into())));
}

const BUILTIN_ACTIONS: &[&str] = &[
    "idle",
    "walk",
    "run",
    "walk_back",
    "hit",
    "guard",
    "die",
    "sit_down",
    "sitting",
    "stand_up",
    "attack",
    "attack_moving",
    "cast_start",
    "cast_release",
    "shoot",
    "stance_idle",
    "emote",
    "talk",
    "skill",
    "preview",
];

pub(crate) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    let mut names: BTreeSet<_> = client::weapon_kinds(profile)
        .into_iter()
        .map(|weapon| weapon.name)
        .chain(std::iter::once("none".to_owned()))
        .collect();
    for (i, row) in client::death_styles(profile).iter().enumerate() {
        for weapon in &row.weapons {
            if !names.contains(weapon) {
                invalid(
                    problems,
                    FILE,
                    &format!("death_styles[{i}].weapons"),
                    format!("unknown weapon kind {weapon:?}"),
                );
            }
        }
    }
    names.extend(
        client::skill_weapon_kinds(profile)
            .into_iter()
            .map(|weapon| weapon.name),
    );
    let mapped = client::actions(profile);
    let is_custom =
        |action: &str| !BUILTIN_ACTIONS.contains(&action) && !mapped.iter().any(|row| row.action == action);
    let skills = (source.is_complete()
        && profile
            .animation_bindings()
            .iter()
            .any(|row| is_custom(&row.action)))
    .then(|| {
        profile
            .tables()
            .open_from(source, super::super::skill_server::SKILLS)
            .ok()
    })
    .flatten();
    let skill_actions: BTreeSet<_> = skills
        .iter()
        .flat_map(|table| {
            table.rows().flat_map(|row| {
                ["cast_action", "release_action"]
                    .into_iter()
                    .filter_map(move |column| match row.get(column) {
                        Some(Value::Str(action)) => Some(action),
                        _ => None,
                    })
            })
        })
        .collect();
    let looks = if source.is_complete()
        && profile
            .animation_bindings()
            .iter()
            .any(|row| row.looks.as_ref().is_some_and(|looks| !looks.is_empty()))
    {
        Some(profile.tables().open_from(source, super::super::looks::LOOKS))
    } else {
        None
    };
    for (i, row) in profile.animation_bindings().iter().enumerate() {
        if !names.contains(&row.weapon) {
            invalid(
                problems,
                BINDINGS_FILE,
                &format!("binding[{i}].weapon"),
                format!("unknown weapon kind {:?}", row.weapon),
            );
        }
        if source.is_complete() && is_custom(&row.action) && !skill_actions.contains(row.action.as_str()) {
            invalid(
                problems,
                BINDINGS_FILE,
                &format!("binding[{i}].action"),
                "custom actions must be named by entities.actions or a skill cast or release",
            );
        }
        if let (Some(ids), Some(table)) = (&row.looks, &looks) {
            for id in ids {
                let key = format!("binding[{i}].looks");
                match table {
                    Ok(table) if table.get(*id).is_some() => {}
                    Ok(_) => invalid(problems, BINDINGS_FILE, &key, format!("unknown look {id}")),
                    Err(error) => invalid(problems, BINDINGS_FILE, &key, error.to_string()),
                }
            }
        }
    }
    if source.is_complete()
        && source.includes_client_assets()
        && let Some(id) = client::form_sit_effect(profile)
    {
        let problem = match profile.tables().open_from(source, "effects") {
            Ok(table) if table.get(id).is_some() => None,
            Ok(_) => Some(format!("unknown effect {id}")),
            Err(error) => Some(format!("cannot resolve effect {id}: {error}")),
        };
        if let Some(problem) = problem {
            invalid(problems, FILE, "form_sit_effect", problem);
        }
    }
    let character = client::placeholder_character(profile);
    if character.is_none() && profile.str("entities.placeholder") == Some("character") {
        invalid(
            problems,
            FILE,
            "placeholder_character",
            "required when placeholder is character",
        );
    }
    if let Some(id) = character {
        super::super::profile_fields::check_asset(
            source,
            FILE,
            "placeholder_character",
            id,
            "character",
            problems,
        );
    }
}
