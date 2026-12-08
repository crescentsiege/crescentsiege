//! Physical key states sampled once per frame (INP-020, PLAT-012).

use std::collections::BTreeSet;

use cs_platform::input::{ButtonState, KeyCode, PhysicalKey};
use cs_ui::{KeyRoute, UiFrame, input::KeyboardEvent};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeyState {
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
}

#[derive(Debug, Default)]
pub struct KeyStates {
    down: BTreeSet<PhysicalKey>,
    pressed: BTreeSet<PhysicalKey>,
    released: BTreeSet<PhysicalKey>,
    unhandled_presses: BTreeSet<PhysicalKey>,
    ui_took_key: bool,
    captured: BTreeSet<PhysicalKey>,
}

impl KeyStates {
    /// Samples the final down state and reports edges relative to the previous frame.
    /// The latch also observes transitions that the UI used within the frame.
    pub fn sample(&mut self, frame: &UiFrame) {
        let before = self.down.clone();
        self.unhandled_presses.clear();
        let mut used_press = false;
        let mut unused_release = false;
        for (index, event) in frame.input.keyboard.iter().enumerate() {
            let route = frame
                .key_routes
                .get(index)
                .copied()
                .unwrap_or(KeyRoute::Unhandled);
            let KeyboardEvent::Key(key) = event else { continue };
            if key.repeat {
                continue;
            }
            match key.state {
                ButtonState::Pressed if !key.synthetic && self.down.insert(key.physical) => {
                    used_press |= route == KeyRoute::Ui;
                    if route == KeyRoute::Unhandled {
                        self.unhandled_presses.insert(key.physical);
                    }
                }
                ButtonState::Released => {
                    unused_release |= self.down.remove(&key.physical) && route != KeyRoute::Ui;
                    self.unhandled_presses.remove(&key.physical);
                }
                ButtonState::Pressed => {}
            }
        }
        self.pressed = self.down.difference(&before).copied().collect();
        self.released = before.difference(&self.down).copied().collect();
        self.ui_took_key = (self.ui_took_key || used_press) && !unused_release;
    }

    /// Keeps a captured physical key out of every action gate until its release.
    pub(crate) fn intercept(&mut self, event: &KeyboardEvent, capture: bool) -> bool {
        let KeyboardEvent::Key(key) = event else {
            return capture;
        };
        if !capture && !self.captured.contains(&key.physical) {
            return false;
        }
        match key.state {
            ButtonState::Pressed if !key.synthetic => {
                self.captured.insert(key.physical);
                self.down.remove(&key.physical);
                self.ui_took_key = true;
            }
            ButtonState::Released => {
                self.down.remove(&key.physical);
                if !capture {
                    self.captured.remove(&key.physical);
                    self.ui_took_key &= !self.captured.is_empty();
                    return false;
                }
                self.captured.remove(&key.physical);
            }
            _ => {}
        }
        true
    }

    /// A fallback for a host focus notification without synthetic releases.
    pub(crate) fn release_all(&mut self) {
        self.released.append(&mut self.down);
        self.pressed.clear();
        self.captured.clear();
        self.ui_took_key = false;
    }

    pub fn state(&self, key: PhysicalKey) -> KeyState {
        KeyState {
            down: self.down.contains(&key),
            pressed: self.pressed.contains(&key),
            released: self.released.contains(&key),
        }
    }

    pub fn code(&self, code: KeyCode) -> KeyState {
        self.state(PhysicalKey::Code(code))
    }

    pub fn ui_took_key(&self) -> bool {
        self.ui_took_key
    }

    pub(crate) fn binding_pressed(&self, code: KeyCode) -> bool {
        let key = PhysicalKey::Code(code);
        self.pressed.contains(&key) && self.unhandled_presses.contains(&key)
    }
}
