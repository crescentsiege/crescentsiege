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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn entries(actions: &str) -> Result<Vec<Entry>> {
        #[derive(serde::Deserialize)]
        struct File {
            actions: Vec<Action>,
        }
        script(&toml::from_str::<File>(actions).unwrap().actions)
    }

    fn action(entry: &Entry) -> &ScreenAction {
        match &entry.action {
            Some(Named::Action(action)) => action,
            _ => panic!("not a screen action"),
        }
    }

    /// GST-196: capture scripts name screen actions, with the legacy aliases renamed; `create.set` edits one
    /// creation draft (a new race clears class, looks and points, a new class clears the points) and
    /// `world_list.connect` names a world by its list index.
    #[test]
    fn gst_196_capture_actions_rename_aliases_and_edit_one_creation_draft() {
        let script = entries(
            r#"
actions = [
    { action = "login.notice_ok" },
    { action = "world_list.group", args = { group = 2 } },
    { action = "nation.confirm", wait = 1.5 },
    { action = "world_list.connect", args = { world = 3 } },
    { action = "select.create" },
    { action = "create.set", args = { race = 2, class = 5, face = 1, hair = 4, points = { 7 = 3 }, name = "Hero" } },
    { action = "create.set", args = { race = 3, face = 2 } },
    { action = "create.set", args = { class = 6, points = [{ id = 8, points = 1 }] } },
    { action = "create.set", args = { points = { 9 = 2 } } },
    { action = "select.create" },
    { action = "create.set", args = { hair = 1 } },
]
"#,
        )
        .unwrap();
        assert_eq!(action(&script[0]), &ScreenAction::NoticeClose);
        assert_eq!(
            action(&script[1]),
            &ScreenAction::WorldListSelectGroup { group: 2 }
        );
        assert_eq!(
            action(&script[2]),
            &ScreenAction::NationConfirm {
                answer: cs_ui::BoxAnswer::Yes
            }
        );
        assert_eq!(script[2].wait, 1.5);
        assert!(matches!(script[3].action, Some(Named::Connect(3))));
        let set = |race, class, face, hair, points: &[(u16, u16)], name: &str| ScreenAction::CreateSet {
            race,
            class,
            face,
            hair,
            points: points
                .iter()
                .map(|&(id, points)| StatPoints { id, points })
                .collect(),
            name: name.into(),
        };
        assert_eq!(action(&script[5]), &set(2, 5, 1, 4, &[(7, 3)], "Hero"));
        assert_eq!(action(&script[6]), &set(3, 0, 2, 0, &[], "Hero"));
        assert_eq!(action(&script[7]), &set(3, 6, 2, 0, &[(8, 1)], "Hero"));
        assert_eq!(action(&script[8]), &set(3, 6, 2, 0, &[(9, 2)], "Hero"));
        assert_eq!(
            action(&script[10]),
            &set(0, 0, 0, 1, &[], ""),
            "select.create starts a new draft"
        );

        for (actions, error) in [
            (
                r#"actions = [{ action = "login.notice_ok" }, { action = "world_list.connect", args = { world = "a" } }]"#,
                "front.actions entry 2: invalid GST-196 action",
            ),
            (
                r#"actions = [{ action = "create.set", args = { points = { x = 1 } } }]"#,
                "front.actions entry 1: invalid digit",
            ),
            (
                r#"actions = [{ action = "no.such_action" }]"#,
                "front.actions entry 1: invalid GST-196 action",
            ),
        ] {
            let message = entries(actions).err().unwrap().to_string();
            assert!(message.starts_with(error), "{message}");
        }
    }

    /// REF-018: capture input becomes the platform events the client reads: `N x click` repeats a press and a
    /// release, `type` sends characters, `key` sends a press and a release (with `Return` and `Esc` as aliases);
    /// control characters, unknown keys and verbs, bad positions and too many events are refused.
    #[test]
    fn ref_018_capture_input_expands_to_platform_events_and_refuses_bad_entries() {
        use ButtonState::{Pressed, Released};
        let position = CursorPosition { x: 10.0, y: 20.0 };
        let button = |state| InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        };
        let key = |physical, logical: LogicalKey| {
            [Pressed, Released].map(|state| {
                InputEvent::Key(KeyEvent {
                    physical,
                    logical: logical.clone(),
                    location: KeyLocation::Standard,
                    state,
                    repeat: false,
                    synthetic: false,
                })
            })
        };
        let frames = input("2 x click 10, 20; move 5,6; type ab; key Return; key Esc; key q").unwrap();
        let mut expected = Vec::new();
        for _ in 0..2 {
            expected.push(vec![InputEvent::CursorMoved(position), button(Pressed)]);
            expected.push(vec![button(Released)]);
        }
        expected.push(vec![InputEvent::CursorMoved(CursorPosition { x: 5.0, y: 6.0 })]);
        expected.push(vec![InputEvent::Text(TextEvent::Chars("ab".into()))]);
        expected.push(
            key(
                PhysicalKey::Code(KeyCode::Enter),
                LogicalKey::Named(NamedKey::Enter),
            )
            .into(),
        );
        expected.push(
            key(
                PhysicalKey::Code(KeyCode::Escape),
                LogicalKey::Named(NamedKey::Escape),
            )
            .into(),
        );
        // A single character is a logical key only: it names no physical key.
        expected.push(key(PhysicalKey::Unidentified(None), LogicalKey::Character("q".into())).into());
        assert_eq!(frames, expected);

        for (script, error) in [
            ("type a\u{7}", "typed input contains control characters"),
            ("key NoSuchKey", "unknown capture input key"),
            ("jump 1,2", "expected click, move, type or key"),
            ("click", "expected click, move, type or key"),
            ("click 10", "input position needs x,y"),
            ("1001 x click 1,1", "too many input events in a capture entry"),
            ("0 x click 1,1", "too many input events in a capture entry"),
        ] {
            assert_eq!(input(script).err().unwrap().to_string(), error, "{script}");
        }
        let many = ["1000 x click 1,1"; 3].join("; ");
        assert!(input(&many).is_err(), "4096 events are the limit");
    }
}
