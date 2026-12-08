//! Push and toggle buttons (UIS-030).

use cs_formats::layout::ButtonMode;

use crate::{NodeId, UiEvent, input::UiInput, tree::ButtonVisual};

use super::sound;

#[derive(Debug, Default)]
pub struct Button {
    checked: bool,
    pub(super) hovered: bool,
    pub(super) held: Option<f64>,
    blink_time: f64,
}

impl Button {
    #[must_use]
    pub fn checked(&self) -> bool {
        self.checked
    }

    pub fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    pub(super) fn tick(&mut self, dt: f64, period: f64) {
        self.blink_time = (self.blink_time + dt).rem_euclid(period * 2.0);
    }

    pub(super) fn role(&self, visual: ButtonVisual, period: f64, loop_phase: f64) -> u32 {
        match visual {
            ButtonVisual::Disabled => 3,
            ButtonVisual::Blinking => {
                let cycle = 2.0 * period;
                u32::from((self.blink_time + cycle * loop_phase).rem_euclid(cycle) < period) + 1
            }
            ButtonVisual::Pressed => 1,
            _ if self.held.is_some() || self.checked => 1,
            ButtonVisual::Hover => 2,
            _ if self.hovered => 2,
            _ => 0,
        }
    }

    pub(super) fn mouse(&mut self, mouse: ButtonInput<'_>, events: &mut Vec<UiEvent>) -> bool {
        let ButtonInput {
            id,
            mode,
            over,
            input,
            dt,
            repeat_delay,
            sounds,
        } = mouse;
        if over && !self.hovered {
            sound(&sounds.hover, events);
        }
        self.hovered = over;
        if let Some(held) = &mut self.held {
            if input.left.release {
                self.held = None;
                if mode == ButtonMode::Toggle {
                    self.checked = !self.checked;
                    events.push(UiEvent::Toggled {
                        node: id,
                        checked: self.checked,
                    });
                }
                events.push(UiEvent::Click { node: id });
                return true;
            }
            if input.left.held {
                *held += dt;
                if *held >= repeat_delay {
                    events.push(UiEvent::Repeat { node: id });
                }
                return true;
            }
            self.held = None;
        }
        if over && input.left.press {
            self.held = Some(0.0);
            sound(&sounds.click, events);
            events.push(UiEvent::Down { node: id });
            return true;
        }
        false
    }
}

pub(super) struct ButtonInput<'a> {
    pub id: NodeId,
    pub mode: ButtonMode,
    pub over: bool,
    pub input: &'a UiInput,
    pub dt: f64,
    pub repeat_delay: f64,
    pub sounds: &'a cs_formats::layout::NodeSounds,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_ref_01_blink_starts_at_evenly_spaced_phases() {
        let mut button = Button::default();
        button.tick(0.05, 0.125);
        for (run, role) in [2, 2, 1, 1].into_iter().enumerate() {
            assert_eq!(button.role(ButtonVisual::Blinking, 0.125, run as f64 / 4.0), role);
        }
    }
}
