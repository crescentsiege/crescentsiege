//! Push and toggle buttons (UIS-030).

use cs_formats::layout::ButtonMode;

use crate::{NodeId, UiEvent, input::UiInput, tree::ButtonVisual};

use super::sound;

#[derive(Debug, Default)]
pub struct Button {
    checked: bool,
    pub(super) hovered: bool,
    /// Hover follows the cursor every frame instead of UIS-030's edge (a tree's row button, UIS-039).
    pub(super) level_hover: bool,
    /// UIS-030 (Q-2502): the left button is held since a press on this button, with the time it was held while the
    /// cursor was inside. It keeps the hold across a leave so that a return can press it again.
    pub(crate) held: Option<f64>,
    /// The hold shows pressed and a release inside clicks: from the press until the cursor leaves, and again once the
    /// held time reaches `ui.repeat_delay` with the cursor back inside. Meaningful only while `held`.
    pressed: bool,
    blink_time: f64,
}

impl Button {
    #[must_use]
    pub fn checked(&self) -> bool {
        self.checked
    }

    /// The state alone; a behaviour sets it through [`crate::tree::UiNode::set_checked`], whose look follows (#219).
    pub(super) fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    /// UIS-030, UIS-030A: the look the button's own state gives it: pressed while a press holds it down or while it is
    /// checked; hover with the cursor on it and no hold in progress (Q-2502: back inside while held it shows its
    /// hover-free normal image); otherwise normal.
    pub(super) fn look(&self) -> ButtonVisual {
        if self.pressed() || self.checked {
            ButtonVisual::Pressed
        } else if self.hovered && self.held.is_none() {
            ButtonVisual::Hover
        } else {
            ButtonVisual::Normal
        }
    }

    /// UIS-030 (Q-2502): held and pressed, not merely held with the cursor away or not yet back for long enough.
    #[must_use]
    pub fn pressed(&self) -> bool {
        self.held.is_some() && self.pressed
    }

    /// UIS-030 (Q-2088): a hide ends the hover and any press. The checked state stays; a blinking button keeps its
    /// blink phase.
    pub(super) fn reset_for_hide(&mut self, blinking: bool) {
        *self = Self {
            checked: self.checked,
            blink_time: if blinking { self.blink_time } else { 0.0 },
            ..Self::default()
        };
    }

    pub(super) fn tick(&mut self, dt: f64, period: f64) {
        self.blink_time = (self.blink_time + dt).rem_euclid(period * 2.0);
    }

    pub(super) fn role(&self, visual: ButtonVisual, period: f64) -> u32 {
        match visual {
            ButtonVisual::Disabled => 3,
            ButtonVisual::Blinking => {
                let cycle = 2.0 * period;
                u32::from(self.blink_time.rem_euclid(cycle) < period) + 1
            }
            ButtonVisual::Pressed => 1,
            _ if self.pressed() || self.checked => 1,
            ButtonVisual::Hover => 2,
            // UIS-030 (Q-2502): back inside while still held but not pressed again, it shows its hover-free image.
            _ if self.hovered && self.held.is_none() => 2,
            _ => 0,
        }
    }

    pub(super) fn mouse(&mut self, mouse: ButtonInput<'_>, events: &mut Vec<UiEvent>) -> bool {
        let ButtonInput {
            id,
            mode,
            over,
            leaves,
            input,
            dt,
            repeat_delay,
            sounds,
        } = mouse;
        if over && !self.hovered {
            sound(&sounds.hover, events);
        }
        if over {
            self.hovered = true;
        } else if leaves {
            self.hovered = false;
        }
        if let Some(held) = &mut self.held {
            if input.left.release {
                // UIS-030 (Q-2502): only a release inside a pressed button clicks; a release outside, also after a
                // missed leave, or back inside before the hold pressed it again, is nothing, and a toggle keeps its
                // state.
                let click = self.pressed && over;
                self.held = None;
                self.pressed = false;
                if !click {
                    return false;
                }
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
                // UIS-030 (Q-2502): a leave ends the press; the held time counts only while the cursor is inside,
                // and reaching the repeat delay there presses the button again.
                if !over {
                    self.pressed = false;
                    return false;
                }
                *held += dt;
                if *held >= repeat_delay {
                    self.pressed = true;
                    events.push(UiEvent::Repeat { node: id });
                }
                return true;
            }
            self.held = None;
            self.pressed = false;
        }
        if over && input.left.press {
            self.held = Some(0.0);
            self.pressed = true;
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
    /// The cursor is over the button.
    pub over: bool,
    /// This pass ends the hover: the cursor crossed out of the rectangle since the previous frame (UIS-030).
    pub leaves: bool,
    pub input: &'a UiInput,
    pub dt: f64,
    pub repeat_delay: f64,
    pub sounds: &'a cs_formats::layout::NodeSounds,
}
