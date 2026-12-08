//! Translate capture input to the same platform and GST-196 events used by the client.

use std::collections::BTreeMap;

use cs_engine::{assets::Result, capture::front::Action};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent,
};

use crate::front::{FrontRuntime, ScreenAction, messages::StatPoints};

pub(super) struct Entry {
    pub wait: f64,
    pub input: Vec<Vec<InputEvent>>,
    pub action: Option<Named>,
}

#[derive(Clone)]
pub(super) enum Named {
    Action(ScreenAction),
    Connect(usize),
}

impl Named {
    pub fn dispatch(self, front: &mut FrontRuntime) -> bool {
        let action = match self {
            Self::Action(action) => action,
            Self::Connect(index) => {
                let Some(world) = front.worlds().get(index) else {
                    return false;
                };
                ScreenAction::WorldListConnect { world: world.id }
            }
        };
        front.dispatch(action)
    }
}

pub(super) fn script(actions: &[Action]) -> Result<Vec<Entry>> {
    let mut draft = Draft::default();
    actions
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let input = entry
                .input
                .as_deref()
                .map(input)
                .transpose()
                .map_err(|error| format!("front.actions entry {}: {error}", index + 1))?
                .unwrap_or_default();
            let action = entry
                .action
                .as_deref()
                .map(|name| named(name, &entry.args, &mut draft))
                .transpose()
                .map_err(|error| format!("front.actions entry {}: {error}", index + 1))?;
            Ok(Entry {
                wait: entry.wait,
                input,
                action,
            })
        })
        .collect()
}

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DraftEdit {
    race: Option<u16>,
    class: Option<u16>,
    face: Option<u16>,
    hair: Option<u16>,
    points: Option<Points>,
    name: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Points {
    ById(BTreeMap<String, u16>),
    List(Vec<StatPoints>),
}

#[derive(Default)]
struct Draft {
    race: u16,
    class: u16,
    face: u16,
    hair: u16,
    points: Vec<StatPoints>,
    name: String,
}

fn named(name: &str, args: &toml::Table, draft: &mut Draft) -> Result<Named> {
    let mut args = args.clone();
    let name = match name {
        "login.notice_ok" => "notice.close",
        "world_list.group" => "world_list.select_group",
        "window:exit_menu" => "exit_menu.open",
        "world_list.connect" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                world: usize,
            }
            let args: Args = toml::Value::Table(args).try_into().map_err(invalid_args)?;
            return Ok(Named::Connect(args.world));
        }
        "nation.confirm" if args.is_empty() => {
            args.insert("answer".into(), "yes".into());
            name
        }
        "select.create" => {
            *draft = Draft::default();
            name
        }
        "create.set" => {
            let edit: DraftEdit = toml::Value::Table(args).try_into().map_err(invalid_args)?;
            if let Some(race) = edit.race {
                draft.race = race;
                draft.class = 0;
                draft.face = 0;
                draft.hair = 0;
                draft.points.clear();
            }
            if let Some(class) = edit.class {
                draft.class = class;
                draft.points.clear();
            }
            draft.face = edit.face.unwrap_or(draft.face);
            draft.hair = edit.hair.unwrap_or(draft.hair);
            if let Some(points) = edit.points {
                draft.points = match points {
                    Points::List(points) => points,
                    Points::ById(rows) => rows
                        .into_iter()
                        .map(|(id, points)| {
                            Ok(StatPoints {
                                id: id.parse()?,
                                points,
                            })
                        })
                        .collect::<Result<_>>()?,
                };
            }
            if let Some(name) = edit.name {
                draft.name = name;
            }
            return Ok(Named::Action(ScreenAction::CreateSet {
                race: draft.race,
                class: draft.class,
                face: draft.face,
                hair: draft.hair,
                points: draft.points.clone(),
                name: draft.name.clone(),
            }));
        }
        _ => name,
    };
    let mut action = toml::Table::from_iter([("action".into(), name.into())]);
    if !args.is_empty() {
        action.insert("args".into(), args.into());
    }
    Ok(Named::Action(
        toml::Value::Table(action).try_into().map_err(invalid_args)?,
    ))
}

fn invalid_args(error: toml::de::Error) -> String {
    // TOML's formatted diagnostic may include credential values.
    format!(
        "invalid GST-196 action ({})",
        error.message().split(':').next().unwrap_or_default()
    )
}

pub(super) fn cursor([x, y]: [i32; 2]) -> CursorPosition {
    CursorPosition {
        x: f64::from(x),
        y: f64::from(y),
    }
}

fn point(value: &str) -> Result<CursorPosition> {
    let (x, y) = value.split_once(',').ok_or("input position needs x,y")?;
    Ok(cursor([x.trim().parse()?, y.trim().parse()?]))
}

fn input(script: &str) -> Result<Vec<Vec<InputEvent>>> {
    use ButtonState::{Pressed, Released};
    let mut frames = Vec::new();
    for command in script.split(';').map(str::trim) {
        let (repeats, command) = if let Some((count, repeated)) = command.split_once(" x ")
            && repeated.starts_with("click ")
            && count.bytes().all(|c| c.is_ascii_digit())
        {
            (count.parse::<usize>()?, repeated)
        } else {
            (1, command)
        };
        if !(1..=1000).contains(&repeats) || frames.len() + repeats * 2 > 4096 {
            return Err("too many input events in a capture entry".into());
        }
        let (verb, value) = command
            .split_once(' ')
            .ok_or("expected click, move, type or key")?;
        match verb {
            "click" => {
                let position = point(value)?;
                let button = |state| InputEvent::MouseButton {
                    button: MouseButton::Left,
                    state,
                    position,
                    synthetic: false,
                };
                for _ in 0..repeats {
                    frames.push(vec![InputEvent::CursorMoved(position), button(Pressed)]);
                    frames.push(vec![button(Released)]);
                }
            }
            "move" => frames.push(vec![InputEvent::CursorMoved(point(value)?)]),
            "type" => {
                if value.chars().any(char::is_control) {
                    return Err("typed input contains control characters".into());
                }
                frames.push(vec![InputEvent::Text(TextEvent::Chars(value.into()))]);
            }
            "key" => {
                let name = match value {
                    "Return" => "Enter",
                    "Esc" => "Escape",
                    name => name,
                };
                let logical = NamedKey::from_name(name)
                    .map(LogicalKey::Named)
                    .or_else(|| (name.chars().count() == 1).then(|| LogicalKey::Character(name.into())))
                    .ok_or("unknown capture input key")?;
                let physical = KeyCode::from_name(name)
                    .map(PhysicalKey::Code)
                    .unwrap_or(PhysicalKey::Unidentified(None));
                let event = |state| {
                    InputEvent::Key(KeyEvent {
                        physical,
                        logical: logical.clone(),
                        location: KeyLocation::Standard,
                        state,
                        repeat: false,
                        synthetic: false,
                    })
                };
                frames.push(vec![event(Pressed), event(Released)]);
            }
            _ => return Err("expected click, move, type or key".into()),
        }
    }
    Ok(frames)
}
