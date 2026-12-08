//! Physical key capture and chord validation (SET-061, SET-062).

use std::collections::{BTreeSet, HashMap};

use cs_platform::input::{ButtonState, KeyCode, KeyEvent, LogicalKey, PhysicalKey};
use cs_profile::engine::controls::{ActionKind, Chord, Modifier};
use toml::{Table, Value};

pub(super) const BINDINGS: &str = "input.bindings";
pub(super) const MODIFIERS: [KeyCode; 8] = [
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
    KeyCode::ControlLeft,
    KeyCode::ControlRight,
    KeyCode::AltLeft,
    KeyCode::AltRight,
    KeyCode::SuperLeft,
    KeyCode::SuperRight,
];

pub(super) struct Capture {
    held: BTreeSet<KeyCode>,
    lone: Option<KeyCode>,
    deadline: f64,
}

pub(super) enum Result {
    Continue,
    Cancel,
    Chord(Chord),
}

impl Capture {
    pub fn new(now: f64, held: impl IntoIterator<Item = KeyCode>) -> Self {
        Self {
            held: held.into_iter().collect(),
            lone: None,
            deadline: now + 10.0,
        }
    }

    pub fn expired(&self, now: f64) -> bool {
        now >= self.deadline
    }

    pub fn key(&mut self, event: &KeyEvent, now: f64, kind: ActionKind) -> Result {
        let PhysicalKey::Code(key) = event.physical else {
            return Result::Continue;
        };
        if event.synthetic && event.state == ButtonState::Released {
            self.held.remove(&key);
            self.lone = self.lone.filter(|&lone| lone != key);
        }
        if event.synthetic || event.repeat || !cs_profile::engine::controls::is_key_code(code(key)) {
            return Result::Continue;
        }
        self.deadline = now + 10.0;
        match event.state {
            ButtonState::Pressed if key == KeyCode::Escape => Result::Cancel,
            ButtonState::Pressed if MODIFIERS.contains(&key) => {
                if self.held.insert(key) {
                    self.lone = (self.held.len() == 1).then_some(key);
                }
                Result::Continue
            }
            ButtonState::Pressed => Result::Chord(Chord {
                key: code(key).into(),
                modifiers: self
                    .held
                    .iter()
                    .filter_map(|&key| Modifier::parse(code(key)))
                    .map(generic)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            }),
            ButtonState::Released => {
                self.held.remove(&key);
                if self.lone.take() == Some(key) && kind == ActionKind::Held {
                    Result::Chord(Chord {
                        key: code(key).into(),
                        modifiers: Vec::new(),
                    })
                } else {
                    Result::Continue
                }
            }
        }
    }
}

pub(super) fn code(key: KeyCode) -> &'static str {
    match key {
        KeyCode::SuperLeft => "MetaLeft",
        KeyCode::SuperRight => "MetaRight",
        _ => key.name(),
    }
}

pub(super) fn generic(modifier: Modifier) -> Modifier {
    use Modifier::*;
    match modifier {
        ShiftLeft | ShiftRight => Shift,
        ControlLeft | ControlRight => Ctrl,
        AltLeft | AltRight => Alt,
        MetaLeft | MetaRight => Meta,
        modifier => modifier,
    }
}

pub(crate) fn matches(a: &Chord, b: &Chord) -> bool {
    use Modifier::{Alt, Ctrl, Meta, Shift};
    a.key == b.key
        && [Shift, Ctrl, Alt, Meta].into_iter().all(|group| {
            let same_group = |modifier: &&Modifier| generic(**modifier) == group;
            let count = |list: &[Modifier]| list.iter().filter(same_group).count();
            let uncovered = |left: &[Modifier], right: &[Modifier]| {
                left.iter()
                    .filter(same_group)
                    .filter(|&&side| side != group && !right.contains(&side))
                    .count()
            };
            count(&a.modifiers) == count(&b.modifiers)
                && uncovered(&a.modifiers, &b.modifiers) <= usize::from(b.modifiers.contains(&group))
                && uncovered(&b.modifiers, &a.modifiers) <= usize::from(a.modifiers.contains(&group))
        })
}

pub(super) fn reserved(chord: &Chord, extra: &[Chord]) -> bool {
    let has = |modifier| {
        chord
            .modifiers
            .iter()
            .copied()
            .map(generic)
            .any(|m| m == modifier)
    };
    chord.key == "Escape"
        || matches!(chord.key.as_str(), "MetaLeft" | "MetaRight")
        || has(Modifier::Meta)
        || (matches!(chord.key.as_str(), "F4" | "Tab") && has(Modifier::Alt))
        || extra.iter().any(|other| matches(chord, other))
}

pub(super) fn keys(value: &Value) -> impl Iterator<Item = Chord> + '_ {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| Chord::parse(value.as_str()?).ok())
}

pub(super) enum Edit {
    Changed(Value),
    Conflict(String),
    Reserved,
    Unchanged,
}

pub(super) fn edit(
    bindings: Option<&Value>,
    action: &str,
    (slot, occupied): (usize, bool),
    chord: Option<&Chord>,
    extra: &[Chord],
) -> Edit {
    let mut bindings = bindings
        .and_then(Value::as_table)
        .cloned()
        .unwrap_or_else(Table::new);
    if let Some(chord) = chord {
        if reserved(chord, extra) {
            return Edit::Reserved;
        }
        let same = |list: &Value| keys(list).any(|key| matches(&key, chord));
        if let Some((other, _)) = bindings
            .iter()
            .find(|(other, list)| *other != action && same(list))
        {
            return Edit::Conflict(other.clone());
        }
        if bindings.get(action).is_some_and(same) {
            return Edit::Unchanged;
        }
    }
    let mut list = bindings
        .remove(action)
        .and_then(|value| value.try_into::<Vec<Value>>().ok())
        .unwrap_or_default();
    if let Some(chord) = chord {
        let value = Value::String(chord.to_string());
        if occupied && let Some(current) = list.get_mut(slot) {
            *current = value;
        } else if list.len() < 4 && slot <= list.len() {
            list.insert(slot, value);
        }
    } else if occupied && slot < list.len() {
        list.remove(slot);
    } else {
        return Edit::Unchanged;
    }
    bindings.insert(action.to_owned(), Value::Array(list));
    Edit::Changed(Value::Table(bindings))
}

pub(super) fn remember_label(labels: &mut HashMap<&'static str, String>, key: &KeyEvent) {
    if let PhysicalKey::Code(physical) = key.physical
        && let LogicalKey::Character(text) = &key.logical
        && !text.chars().any(char::is_control)
    {
        labels.insert(code(physical), text.to_uppercase());
    }
}
