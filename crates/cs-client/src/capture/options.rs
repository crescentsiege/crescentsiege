//! Developer entry point for a hosted settings page recorded without a front script (Q-297).

use cs_engine::{
    assets::{PrerequisiteMissing, Result},
    capture::model::{Capture, Kind},
};
use cs_formats::table::{KeyRef, RowRef, Value};
use cs_profile::engine::fonts;
use serde::Serialize;

use crate::front::{FrontRuntime, messages::CharacterSummary, roles::FrontContent, stub::find_zone};

#[derive(Serialize)]
pub(super) struct Route {
    pub kind: &'static str,
    pub window: String,
    pub page: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub zone: u16,
}

pub(super) fn parts<'a>(capture: &Capture, file_id: &'a str) -> Option<(&'a str, &'a str)> {
    if capture.front.is_some() || capture.settings.is_empty() || capture.kind() != Kind::Screenshot {
        return None;
    }
    let (name, variant) = file_id.strip_prefix("options-")?.rsplit_once('-')?;
    if !matches!(variant, "a" | "b") {
        return None;
    }
    name.rsplit_once('-')
}

impl Route {
    pub fn resolve(capture: &Capture, content: &FrontContent, page: &str, nation_name: &str) -> Result<Self> {
        let data = &content.profile.front_data().creation;
        let lang = fonts::default_language(&content.profile);
        let notes = capture.notes.as_deref().unwrap_or_default();
        let nation = find_row(content, lang, "nations", nation_name, notes, None)
            .or_else(|| only(data.nation_ids()))
            .and_then(|id| u8::try_from(id).ok())
            .ok_or("options capture nation does not resolve through the profile")?;
        let race = find_row(content, lang, "races", "", notes, Some(nation))
            .and_then(|id| u16::try_from(id).ok())
            .ok_or("options capture notes do not identify a unique race")?;
        let class = find_row(content, lang, "classes", "", notes, Some(nation))
            .and_then(|id| u16::try_from(id).ok())
            .ok_or("options capture notes do not identify a unique class")?;
        let zone = capture.zone.as_deref().ok_or("options capture requires a zone")?;
        let zone = if let Some(row) = capture.zone_row {
            let row = u16::try_from(row)?;
            let matches = content
                .tables
                .get("zones")
                .and_then(|table| table.get(u32::from(row)))
                .and_then(|row| row.get("zone"))
                .is_some_and(|v| matches!(v, Value::Asset(id) if id == zone));
            matches.then_some(row)
        } else {
            find_zone(content, &zone.parse()?)
        }
        .ok_or_else(|| PrerequisiteMissing(format!("zone row for {zone}")))?;
        let window = crate::settings::window::hosted_page(&content.profile, page)
            .ok_or_else(|| PrerequisiteMissing(format!("unique hosted settings page {page}")))?;
        Ok(Self {
            kind: "developer_options_page",
            window,
            page: page.into(),
            nation,
            race,
            class,
            zone,
        })
    }

    pub fn open(&self, front: &mut FrontRuntime) -> bool {
        front.open_capture_options(
            &self.window,
            &self.page,
            CharacterSummary {
                id: 1,
                name: "Preview".into(),
                nation: self.nation,
                race: self.race,
                class: self.class,
                level: 1,
                zone: self.zone,
                appearance: vec![],
                equipment: vec![],
            },
        )
    }
}

fn only(mut list: Vec<u32>) -> Option<u32> {
    (list.len() == 1).then(|| list.pop()).flatten()
}

fn find_row(
    content: &FrontContent,
    language: &str,
    table: &str,
    name: &str,
    notes: &str,
    nation: Option<u8>,
) -> Option<u32> {
    let explicit = if name.is_empty() {
        let field = if table == "classes" {
            "class"
        } else {
            table.trim_end_matches('s')
        };
        notes
            .split_whitespace()
            .find_map(|token| {
                let (key, value) = token.split_once('=')?;
                key.eq_ignore_ascii_case(field)
                    .then(|| value.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok())
                    .flatten()
            })
            .or_else(|| explicit_in_prose(notes, field))
    } else {
        name.parse().ok()
    };
    let notes = words(if name.is_empty() { notes } else { name });
    let data = &content.profile.front_data().creation;
    let mut rows: Vec<_> = data
        .table(table)?
        .rows()
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            if let Some(nation) = nation
                && let Some(id) = row_nation(row)
                && id != u32::from(nation)
            {
                return None;
            }
            if explicit.is_some() {
                return (explicit == Some(id)).then_some((usize::MAX, id));
            }
            let Value::Text(label) = row.get("name")? else {
                return None;
            };
            let label = content.strings.get(language, label)?.text;
            let label = words(&label);
            (!label.is_empty() && format!(" {notes} ").contains(&format!(" {label} ")))
                .then_some((label.len(), id))
        })
        .collect();
    rows.sort_unstable_by(|a, b| b.cmp(a));
    let &(score, id) = rows.first()?;
    (rows.get(1).is_none_or(|&(other, _)| score > other)).then_some(id)
}

/// An ID the notes state in prose, as `(race 12)` or `class 202`: the field's word followed by a number.
fn explicit_in_prose(notes: &str, field: &str) -> Option<u32> {
    let words: Vec<&str> = notes
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    words.windows(2).find_map(|pair| {
        let [name, value] = pair else { return None };
        name.eq_ignore_ascii_case(field)
            .then(|| value.parse().ok())
            .flatten()
    })
}

fn row_nation(row: RowRef<'_>) -> Option<u32> {
    match row.get("nation")? {
        Value::UInt(id) => u32::try_from(id).ok(),
        _ => None,
    }
}

fn words(input: &str) -> String {
    input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn placeholder_asset(
    profile: &cs_profile::Profile,
    source: &dyn cs_profile::ProfileSource,
    route: &Route,
) -> Option<String> {
    if let Some(look) = profile
        .front_data()
        .creation
        .looks(u32::from(route.race), u32::from(route.class))
        && let Ok(looks) = cs_world::looks::LooksTable::open_from(profile.tables(), source)
        && let Some(row) = looks.get(look)
    {
        return Some(row.character.to_string());
    }
    let row = profile
        .front_data()
        .creation
        .table("races")?
        .get(u32::from(route.race))?;
    match row.get("select_character")? {
        Value::Asset(id) => Some(id.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema, settings::FILE},
    };
    use cs_ui::tree::ButtonVisual;

    use crate::front::{FrontOptions, stub::StubConfig};

    use super::*;

    #[test]
    fn notes_state_race_and_class_ids_in_prose() {
        let notes = "Character: a new Example Person (race 12) rogue (class 202), level 1.";
        assert_eq!(super::explicit_in_prose(notes, "race"), Some(12));
        assert_eq!(super::explicit_in_prose(notes, "class"), Some(202));
        assert_eq!(super::explicit_in_prose("a race of giants", "race"), None);
    }

    #[test]
    fn map_451_developer_options_marks_only_a_later_page_as_chosen() {
        let source = cs_testdata::front::settings::source(8, true, false)
            .unwrap()
            .with(
                FILE,
                r#"
[[window]]
name = 'field_panel'
tab = 'tab'
root = 'settings_tab'
pages = [
    { id = 'another', group = 'another', title = 'settings.first', selector = { template = 'settings_tab/another_button', origin = [0, 24], step = [21, 0], entry = 0, mark = 'chosen' } },
    { id = 'colour', group = 'colour', title = 'settings.second', selector = { template = 'settings_tab/another_button', origin = [0, 24], step = [21, 0], entry = 1, mark = 'chosen' } },
]
"#,
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        for (page, second_visual) in [
            ("another", ButtonVisual::Normal),
            ("colour", ButtonVisual::Pressed),
        ] {
            let mut options = FrontOptions::default();
            options.startup.developer = true;
            let mut front = FrontRuntime::new(
                options,
                profile.clone(),
                FrontContent::load(profile.clone(), &source),
                Box::new(StubConfig::default().into_port(4, "|").unwrap()),
            )
            .unwrap();
            let route = Route {
                kind: "developer_options_page",
                window: "field_panel".into(),
                page: page.into(),
                nation: 1,
                race: 2,
                class: 3,
                zone: 4,
            };
            assert!(route.open(&mut front));
            let windows = &front.ui.windows;
            let id = windows.named_window(&route.window).unwrap();
            let tree = &windows.window(id).unwrap().tree;
            for group in ["another", "colour"] {
                assert_eq!(
                    tree.is_visible(tree.find(["settings_tab", group]).unwrap()),
                    group == page
                );
            }
            let parent = tree.find(["settings_tab"]).unwrap();
            let template = tree.find(["settings_tab", "another_button"]).unwrap();
            assert!(!tree.is_visible(template));
            let copies: Vec<_> = tree
                .node(parent)
                .unwrap()
                .children()
                .iter()
                .skip_while(|&&id| id != template)
                .skip(1)
                .map(|&id| {
                    assert!(tree.is_visible(id));
                    tree.node(id).unwrap().button_visual
                })
                .collect();
            assert_eq!(copies, [ButtonVisual::Normal, second_visual]);
        }
    }
}
