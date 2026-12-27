//! Action matching and effective player bindings (INP-030 to INP-033, SET-036).

use std::collections::BTreeMap;

use cs_platform::input::KeyCode;
use cs_profile::{
    Profile,
    engine::controls::{self, ActionKind, Binding, Chord, Gate, Modifier},
};
use toml::Value;

use super::keys::KeyStates;

#[derive(Debug)]
struct Rule {
    action: String,
    modifiers: Vec<Modifier>,
    kind: ActionKind,
    gate: Gate,
    unless: Vec<Modifier>,
}

/// Compiles the shared profile catalogue and the effective settings map to physical keys.
#[derive(Debug)]
pub struct Bindings {
    profile: Vec<Binding>,
    hold_rankings: std::collections::BTreeSet<String>,
    by_key: BTreeMap<KeyCode, Vec<Rule>>,
    effective: Option<Value>,
}

/// The movement keys' own states (INP-020), sampled whatever their gate, for INP-076's edges
/// (Q-1591) and INP-040's held-key test (Q-1597).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MovementKeys {
    /// A key bound to `move_forward` is down.
    pub forward: bool,
    /// A key bound to `move_back` is down.
    pub back: bool,
    /// A key bound to `auto_run` is down (not only on its press frame).
    pub auto_run: bool,
    /// A gate (INP-024) or a blocking window (INP-021) keeps the movement actions from acting.
    pub gated: bool,
    /// The left button is held anywhere, a hold a window uses included (Q-1596).
    pub left: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ActionContext {
    pub world_handlers: bool,
    pub text_entry_focused: bool,
    pub chat_entry_focused: bool,
    pub gm: bool,
    pub free_camera: bool,
    pub developer: bool,
}

impl Bindings {
    pub fn new(profile: &Profile) -> Self {
        let mut bindings = Self {
            profile: profile
                .front_data()
                .bindings
                .clone()
                .unwrap_or_else(controls::default_bindings),
            hold_rankings: crate::m11::rankings::hold_actions(profile),
            by_key: BTreeMap::new(),
            effective: None,
        };
        bindings.compile(None);
        bindings
    }

    /// The settings store has already applied overrides, displaced defaults and reset rules.
    /// A missing map restores the profile. An empty list unbinds its action.
    pub(crate) fn apply(&mut self, effective: Option<&Value>) {
        if self.effective.as_ref() != effective {
            self.compile(effective.and_then(Value::as_table));
            self.effective = effective.cloned();
        }
    }

    fn compile(&mut self, effective: Option<&toml::Table>) {
        self.by_key.clear();
        for binding in &self.profile {
            if binding.action == "escape" {
                continue;
            }
            let replacement = effective
                .and_then(|table| table.get(&binding.action))
                .and_then(read_chords);
            add_chords(
                &mut self.by_key,
                binding,
                replacement.as_deref().unwrap_or(&binding.keys),
            );
        }
        if let Some(effective) = effective {
            for (name, value) in effective {
                if name == "escape" || self.profile.iter().any(|binding| binding.action == *name) {
                    continue;
                }
                if let Some(action) = controls::action(name)
                    && let Some(keys) = read_chords(value)
                {
                    let binding = Binding {
                        action: name.clone(),
                        keys,
                        kind: action.kind,
                        gate: action.gate,
                        unless: if name.starts_with("hotkey_page:") {
                            vec![Modifier::Alt]
                        } else {
                            Vec::new()
                        },
                    };
                    add_chords(&mut self.by_key, &binding, &binding.keys);
                }
            }
        }
        for rules in self.by_key.values_mut() {
            // Stable ordering preserves the profile's order for ties.
            for rule in rules.iter_mut() {
                if self.hold_rankings.contains(&rule.action) {
                    rule.kind = ActionKind::Held;
                }
            }
            rules.sort_by_key(|rule| std::cmp::Reverse(rule.modifiers.len()));
        }
    }

    pub fn actions(&self, keys: &KeyStates, context: ActionContext) -> Vec<String> {
        let mut actions = Vec::new();
        if context.world_handlers && keys.binding_pressed(KeyCode::Escape) {
            actions.push("escape".into());
        }
        for (&code, rules) in &self.by_key {
            let state = keys.code(code);
            if !state.down {
                continue;
            }
            if let Some(rule) = rules.iter().find(|rule| {
                (rule.kind == ActionKind::Held || keys.binding_pressed(code))
                    && eligible(rule, keys.ui_took_key(), context)
                    && rule
                        .modifiers
                        .iter()
                        .all(|&modifier| modifier_down(keys, modifier))
                    && !rule.unless.iter().any(|&modifier| modifier_down(keys, modifier))
            }) && !actions.contains(&rule.action)
            {
                actions.push(rule.action.clone());
            }
        }
        actions
    }

    /// TST-050 (dev, a played sequence's notes): for each `hotkey:N` binding of a key that went down this frame and
    /// gave no action in `actions` under `context`, the action and why, by [`Self::actions`]'s own gates.
    #[cfg(feature = "dev")]
    pub(crate) fn hotkey_misses(
        &self,
        keys: &KeyStates,
        context: ActionContext,
        actions: &[String],
    ) -> Vec<String> {
        let mut misses = Vec::new();
        for (&code, rules) in &self.by_key {
            if !keys.went_down(code) {
                continue;
            }
            for rule in rules
                .iter()
                .filter(|rule| rule.action.starts_with("hotkey:") && !actions.contains(&rule.action))
            {
                let why = if !context.world_handlers {
                    "world input is closed (a blocking window, a trade or the zone camera flight)"
                } else if context.text_entry_focused && rule.gate != Gate::Always {
                    "a text entry has the focus"
                } else if !keys.binding_pressed(code) && rule.gate == Gate::Guarded {
                    "a window took the key press"
                } else if !rule
                    .modifiers
                    .iter()
                    .all(|&modifier| modifier_down(keys, modifier))
                    || rule.unless.iter().any(|&modifier| modifier_down(keys, modifier))
                {
                    "the modifiers down do not match its chord"
                } else {
                    "another binding of the key came first"
                };
                misses.push(format!("{}: the key gave no action: {why}", rule.action));
            }
        }
        misses
    }

    /// Whether one press of `action` with no key (HUD-118's `input`, Q-2057) passes that action's own gate: the
    /// profile binding's, else the INP-030 default. No key means the UI cannot have taken it. An unknown action never
    /// passes.
    pub fn press_allowed(&self, action: &str, context: ActionContext) -> bool {
        let Some((kind, gate)) = self
            .profile
            .iter()
            .find(|binding| binding.action == action)
            .map(|binding| (binding.kind, binding.gate))
            .or_else(|| controls::action(action).map(|action| (action.kind, action.gate)))
        else {
            return false;
        };
        let rule = Rule {
            action: action.to_owned(),
            modifiers: Vec::new(),
            kind,
            gate,
            unless: Vec::new(),
        };
        eligible(&rule, false, context)
    }

    /// The movement keys' down states and gate. A key counts while its chord's modifiers are down;
    /// the gate is the actions' own (INP-024), so a gate closing is not a release (Q-1591). The
    /// left button is the caller's to fill.
    pub fn movement_keys(&self, keys: &KeyStates, context: ActionContext) -> MovementKeys {
        let mut movement = MovementKeys::default();
        for (&code, rules) in &self.by_key {
            let down = keys.code(code).down;
            for rule in rules {
                let held = match rule.action.as_str() {
                    "move_forward" => &mut movement.forward,
                    "move_back" => &mut movement.back,
                    "auto_run" => &mut movement.auto_run,
                    _ => continue,
                };
                *held |= down
                    && rule
                        .modifiers
                        .iter()
                        .all(|&modifier| modifier_down(keys, modifier))
                    && !rule.unless.iter().any(|&modifier| modifier_down(keys, modifier));
                movement.gated |= !eligible(rule, keys.ui_took_key(), context);
            }
        }
        movement
    }
}

fn read_chords(value: &Value) -> Option<Vec<Chord>> {
    let keys = value.as_array()?;
    if keys.len() > 4 {
        return None;
    }
    keys.iter().map(|key| Chord::parse(key.as_str()?).ok()).collect()
}

fn add_chords(by_key: &mut BTreeMap<KeyCode, Vec<Rule>>, binding: &Binding, chords: &[Chord]) {
    for chord in chords {
        let code = match chord.key.as_str() {
            "MetaLeft" => Some(KeyCode::SuperLeft),
            "MetaRight" => Some(KeyCode::SuperRight),
            key => KeyCode::from_name(key),
        };
        if let Some(code) = code.filter(|&code| code != KeyCode::Escape) {
            by_key.entry(code).or_default().push(Rule {
                action: binding.action.clone(),
                modifiers: chord.modifiers.clone(),
                kind: binding.kind,
                gate: binding.gate,
                unless: binding.unless.clone(),
            });
        }
    }
}

fn eligible(rule: &Rule, ui_took_key: bool, context: ActionContext) -> bool {
    if rule.action != "screenshot" && !context.world_handlers {
        return false;
    }
    let allowed = match rule.action.as_str() {
        "gm_turbo" | "gm_cursor" => context.gm,
        "stats_page" => context.developer,
        "hud.chat_focus" => !context.chat_entry_focused,
        name if name.starts_with("free_") => context.free_camera,
        _ => true,
    };
    allowed
        && match rule.gate {
            Gate::Guarded => !context.text_entry_focused && !ui_took_key,
            Gate::EditFree => !context.text_entry_focused,
            Gate::Always => true,
        }
}

fn modifier_down(keys: &KeyStates, modifier: Modifier) -> bool {
    use KeyCode as Key;
    let down = |key| keys.code(key).down;
    match modifier {
        Modifier::Shift => down(Key::ShiftLeft) || down(Key::ShiftRight),
        Modifier::ShiftLeft => down(Key::ShiftLeft),
        Modifier::ShiftRight => down(Key::ShiftRight),
        Modifier::Ctrl => down(Key::ControlLeft) || down(Key::ControlRight),
        Modifier::ControlLeft => down(Key::ControlLeft),
        Modifier::ControlRight => down(Key::ControlRight),
        Modifier::Alt => down(Key::AltLeft) || down(Key::AltRight),
        Modifier::AltLeft => down(Key::AltLeft),
        Modifier::AltRight => down(Key::AltRight),
        Modifier::Meta => down(Key::SuperLeft) || down(Key::SuperRight),
        Modifier::MetaLeft => down(Key::SuperLeft),
        Modifier::MetaRight => down(Key::SuperRight),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use cs_platform::input::{ButtonState, KeyEvent, LogicalKey, PhysicalKey};
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_ui::{KeyRoute, UiFrame, input::KeyboardEvent};

    fn frame(events: &[(KeyCode, bool, KeyRoute)]) -> UiFrame {
        let mut frame = UiFrame::default();
        for &(code, down, route) in events {
            frame.input.keyboard.push(KeyboardEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: LogicalKey::Character("fixture".into()),
                location: Default::default(),
                state: if down {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                },
                repeat: false,
                synthetic: false,
            }));
            frame.key_routes.push(route);
        }
        frame
    }

    /// INP-076 (Q-1591, Q-1597): the movement keys are their own states behind any gate, and a key
    /// stays down after its press frame.
    #[test]
    fn q_1591_movement_keys_stay_down_behind_a_closed_gate() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let bindings = Bindings::new(&profile);
        let mut keys = KeyStates::default();
        let open = ActionContext {
            world_handlers: true,
            ..ActionContext::default()
        };
        let none = MovementKeys::default();
        keys.sample(&frame(&[(KeyCode::KeyW, true, KeyRoute::Unhandled)]));
        assert_eq!(
            bindings.movement_keys(&keys, open),
            MovementKeys {
                forward: true,
                ..none
            }
        );
        // The chat line takes the keyboard: the actions stop, W is still down behind the gate.
        let typing = ActionContext {
            text_entry_focused: true,
            chat_entry_focused: true,
            ..open
        };
        keys.sample(&frame(&[]));
        assert!(bindings.actions(&keys, typing).is_empty());
        assert_eq!(
            bindings.movement_keys(&keys, typing),
            MovementKeys {
                forward: true,
                gated: true,
                ..none
            }
        );
        // Letting W go behind the gate releases the key itself.
        keys.sample(&frame(&[(KeyCode::KeyW, false, KeyRoute::Ui)]));
        assert_eq!(
            bindings.movement_keys(&keys, typing),
            MovementKeys { gated: true, ..none }
        );
        // A key the UI took (Escape closing a window) closes the gate as well.
        keys.sample(&frame(&[
            (KeyCode::KeyS, true, KeyRoute::Unhandled),
            (KeyCode::Escape, true, KeyRoute::Ui),
        ]));
        assert_eq!(
            bindings.movement_keys(&keys, open),
            MovementKeys {
                back: true,
                gated: true,
                ..none
            }
        );
        keys.sample(&frame(&[(KeyCode::KeyS, false, KeyRoute::Unhandled)]));
        // E held after its press frame is still down, though its action was only that frame's.
        keys.sample(&frame(&[(KeyCode::KeyE, true, KeyRoute::Unhandled)]));
        assert!(
            bindings
                .actions(&keys, open)
                .iter()
                .any(|action| action == "auto_run")
        );
        keys.sample(&frame(&[]));
        assert!(
            !bindings
                .actions(&keys, open)
                .iter()
                .any(|action| action == "auto_run")
        );
        assert_eq!(
            bindings.movement_keys(&keys, open),
            MovementKeys {
                auto_run: true,
                ..none
            }
        );
    }

    /// INP-020, INP-032 (crescentsiege#158): a key pressed and released between two frames is pressed, and down, on
    /// the frame that samples it and released on the next: its press action acts once and a held action for that
    /// frame. A key let go and pressed again between two frames is released on one frame and pressed on the next.
    #[test]
    fn inp_020_a_key_tapped_between_two_frames_is_pressed_then_released() {
        use crate::input::keys::KeyState;
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let bindings = Bindings::new(&profile);
        let mut keys = KeyStates::default();
        let open = ActionContext {
            world_handlers: true,
            ..ActionContext::default()
        };
        let none = MovementKeys::default();
        let taps = [KeyCode::KeyR, KeyCode::Digit1, KeyCode::KeyW];
        let events: Vec<_> = taps
            .iter()
            .flat_map(|&code| {
                [
                    (code, true, KeyRoute::Unhandled),
                    (code, false, KeyRoute::Unhandled),
                ]
            })
            .collect();
        keys.sample(&frame(&events));
        for code in taps {
            assert_eq!(
                keys.code(code),
                KeyState {
                    down: true,
                    pressed: true,
                    released: false
                },
                "{code:?} on the frame that samples it"
            );
        }
        let actions = bindings.actions(&keys, open);
        for action in ["auto_attack", "hotkey:1", "move_forward"] {
            assert!(
                actions.iter().any(|name| name == action),
                "{action} in {actions:?}"
            );
        }
        assert_eq!(
            bindings.movement_keys(&keys, open),
            MovementKeys {
                forward: true,
                ..none
            }
        );
        keys.sample(&frame(&[]));
        for code in taps {
            assert_eq!(
                keys.code(code),
                KeyState {
                    down: false,
                    pressed: false,
                    released: true
                },
                "{code:?} on the next frame"
            );
        }
        assert!(bindings.actions(&keys, open).is_empty());
        assert_eq!(bindings.movement_keys(&keys, open), none);
        keys.sample(&frame(&[]));
        assert_eq!(keys.code(KeyCode::KeyR), KeyState::default());
        // Held, then let go and pressed again between two frames.
        keys.sample(&frame(&[(KeyCode::KeyR, true, KeyRoute::Unhandled)]));
        keys.sample(&frame(&[
            (KeyCode::KeyR, false, KeyRoute::Unhandled),
            (KeyCode::KeyR, true, KeyRoute::Unhandled),
        ]));
        assert_eq!(
            keys.code(KeyCode::KeyR),
            KeyState {
                down: false,
                pressed: false,
                released: true
            }
        );
        assert!(bindings.actions(&keys, open).is_empty());
        keys.sample(&frame(&[]));
        assert_eq!(
            keys.code(KeyCode::KeyR),
            KeyState {
                down: true,
                pressed: true,
                released: false
            }
        );
        assert_eq!(bindings.actions(&keys, open), ["auto_attack"]);
    }
}
