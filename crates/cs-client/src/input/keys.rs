//! Physical key states sampled once per frame (INP-020, PLAT-012).

use std::collections::{BTreeMap, BTreeSet};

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
    /// A key's change that came after its edge of the frame, shown on the next frame, with its route.
    pending: BTreeMap<PhysicalKey, (bool, KeyRoute)>,
}

impl KeyStates {
    /// Samples the final down state and reports edges relative to the previous frame. Each key shows at most one
    /// edge a frame and a later change on the next frame, so a key tapped between two frames is pressed (and down)
    /// on the frame that samples it and released on the next (INP-020). The latch observes the edges shown, with
    /// the routes their events had.
    pub fn sample(&mut self, frame: &UiFrame) {
        let before = self.down.clone();
        self.unhandled_presses.clear();
        let mut edged = BTreeSet::new();
        let mut later = BTreeMap::new();
        let mut used_press = false;
        let mut unused_release = false;
        let carried = std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(key, (down, route))| (key, down, route));
        let events = frame
            .input
            .keyboard
            .iter()
            .enumerate()
            .filter_map(|(index, event)| {
                let KeyboardEvent::Key(key) = event else {
                    return None;
                };
                let down = key.state == ButtonState::Pressed;
                if key.repeat || (down && key.synthetic) {
                    return None;
                }
                let route = frame
                    .key_routes
                    .get(index)
                    .copied()
                    .unwrap_or(KeyRoute::Unhandled);
                Some((key.physical, down, route))
            });
        for (key, down, route) in carried.chain(events) {
            if edged.contains(&key) {
                later.insert(key, (down, route));
            } else if down != self.down.contains(&key) {
                edged.insert(key);
                if down {
                    self.down.insert(key);
                    used_press |= route == KeyRoute::Ui;
                    if route == KeyRoute::Unhandled {
                        self.unhandled_presses.insert(key);
                    }
                } else {
                    self.down.remove(&key);
                    unused_release |= route != KeyRoute::Ui;
                }
            }
        }
        self.pending = later
            .into_iter()
            .filter(|(key, (down, _))| *down != self.down.contains(key))
            .collect();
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
        self.pending.remove(&key.physical);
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
        self.pending.clear();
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

    /// Whether the key's last event left it down, a change still waiting for the next frame included.
    pub(crate) fn last_down(&self, key: PhysicalKey) -> bool {
        self.pending
            .get(&key)
            .map_or_else(|| self.down.contains(&key), |&(down, _)| down)
    }

    pub fn code(&self, code: KeyCode) -> KeyState {
        self.state(PhysicalKey::Code(code))
    }

    pub fn ui_took_key(&self) -> bool {
        self.ui_took_key
    }

    /// TST-050 (dev): whether the key went down this frame, whether or not the UI took the press.
    #[cfg(feature = "dev")]
    pub(crate) fn went_down(&self, code: KeyCode) -> bool {
        self.pressed.contains(&PhysicalKey::Code(code))
    }

    pub(crate) fn binding_pressed(&self, code: KeyCode) -> bool {
        let key = PhysicalKey::Code(code);
        self.pressed.contains(&key) && self.unhandled_presses.contains(&key)
    }
}
