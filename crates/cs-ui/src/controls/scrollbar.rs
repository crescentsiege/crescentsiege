//! Scroll bars (UIS-038).

#[derive(Debug)]
pub struct Scrollbar {
    /// Units per arrow press or hold-repeat.
    pub line: i32,
    remainder: f32,
}

impl Default for Scrollbar {
    fn default() -> Self {
        Self {
            line: 1,
            remainder: 0.0,
        }
    }
}

impl Scrollbar {
    pub(super) fn wheel(&mut self, notches: f32) -> i32 {
        wheel_delta(&mut self.remainder, notches)
    }
}

pub(super) fn wheel_delta(remainder: &mut f32, notches: f32) -> i32 {
    if !notches.is_finite() {
        return 0;
    }
    let total = *remainder - notches;
    *remainder = total.fract();
    total as i32
}
