//! Profile data for the journal's help tab (HLP-015).

use cs_formats::table::{ColumnDef, IntType, ScalarType};

use super::front::declare;
use crate::{DeclareError, EngineTables, Profile, ProfileValue};

pub const TOPICS: &str = "help_topics";
/// M10's interim journal file. NQP-090 moved its bindings to `profile/ui/quests_party.toml` (spec#124);
/// releases packed before that still carry this file, so it stays a known document and its contents are ignored.
pub const LEGACY_FILE: &str = "profile/nqp.toml";

#[derive(Debug, Clone)]
pub struct HelpMenu {
    pub template: String,
    pub origin: [i16; 2],
    pub step: [i16; 2],
}

#[derive(Debug, Clone)]
pub struct Tab {
    pub name: String,
    pub button: String,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Helper {
    pub help_menu: Option<HelpMenu>,
    pub tabs: Vec<Tab>,
}

impl Helper {
    pub(crate) fn from_profile(profile: &Profile) -> Self {
        let help_menu = profile.get("nqp.helper.help_menu").and_then(|value| {
            let ProfileValue::Record(row) = value else {
                return None;
            };
            let coordinates = |field| {
                let ProfileValue::List(values) = row.get(field)? else {
                    return None;
                };
                let [ProfileValue::Int(x), ProfileValue::Int(y)] = values.as_slice() else {
                    return None;
                };
                Some([i16::try_from(*x).ok()?, i16::try_from(*y).ok()?])
            };
            let ProfileValue::Str(template) = row.get("template")? else {
                return None;
            };
            Some(HelpMenu {
                template: template.clone(),
                origin: coordinates("origin")?,
                step: coordinates("step")?,
            })
        });
        let tabs = profile
            .list("nqp.helper.tabs")
            .unwrap_or_default()
            .iter()
            .filter_map(|value| {
                let ProfileValue::Record(row) = value else {
                    return None;
                };
                let ProfileValue::Str(name) = row.get("tab")? else {
                    return None;
                };
                let button = match row.get("button") {
                    Some(ProfileValue::Str(button)) => button.clone(),
                    _ => format!("btn_tab_{name}"),
                };
                let groups = match row.get("groups") {
                    Some(ProfileValue::List(groups)) => groups
                        .iter()
                        .filter_map(|group| {
                            let ProfileValue::Str(group) = group else {
                                return None;
                            };
                            Some(group.clone())
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Some(Tab {
                    name: name.clone(),
                    button,
                    groups,
                })
            })
            .collect();
        Self { help_menu, tabs }
    }
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    declare(
        tables,
        TOPICS,
        vec![
            ColumnDef::scalar(
                "id",
                ScalarType::Int {
                    ty: IntType::U32,
                    min: Some(0),
                    max: Some(i128::from(u16::MAX)),
                },
            )
            .key(),
            ColumnDef::scalar(
                "parent",
                ScalarType::Ref {
                    table: TOPICS.into(),
                    key_type: cs_formats::table::KeyType::U32,
                },
            )
            .nullable(),
            ColumnDef::scalar(
                "kind",
                ScalarType::Enum {
                    values: ["menu", "page", "faq"].map(str::to_owned).to_vec(),
                },
            ),
            ColumnDef::scalar("title", ScalarType::Text),
            ColumnDef::scalar("body", ScalarType::Text).nullable(),
            ColumnDef::scalar("order", ScalarType::int(IntType::U16)),
        ],
    )
}
