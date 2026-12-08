//! Sliders (UIS-037).

use cs_formats::layout::Rect;

use crate::{
    input::{CursorPosition, UiInput},
    placement::contains,
};

#[derive(Debug)]
pub struct Slider {
    min: i32,
    max: i32,
    value: i32,
    pub page: i32,
    pub(super) drag: Option<f64>,
}

impl Default for Slider {
    fn default() -> Self {
        Self {
            min: 0,
            max: 100,
            value: 0,
            page: 2,
            drag: None,
        }
    }
}

impl Slider {
    pub fn set(&mut self, min: i32, max: i32, value: i32) {
        self.min = min;
        self.max = max.max(min);
        self.value = value.clamp(self.min, self.max);
    }

    #[must_use]
    pub fn value(&self) -> i32 {
        self.value
    }

    pub fn set_value(&mut self, value: i32) -> bool {
        let value = value.clamp(self.min, self.max);
        let changed = value != self.value;
        self.value = value;
        changed
    }

    pub(super) fn step(&mut self, amount: i32) -> bool {
        self.set_value(self.value.saturating_add(amount))
    }

    pub(super) fn thumb_rect(&self, geometry: Geometry) -> Rect {
        let [lo, hi] = geometry.thumb_span();
        let start = geometry.start() + (self.offset(geometry) * geometry.travel()).round();
        let end = start + (hi - lo);
        let [l, t, r, b] = geometry.thumb;
        if geometry.vertical {
            [l, start as i32, r, end as i32]
        } else {
            [start as i32, t, end as i32, b]
        }
    }

    fn offset(&self, geometry: Geometry) -> f64 {
        if self.min == self.max {
            return 0.0;
        }
        let origin = if geometry.classic { 0 } else { self.min };
        (f64::from(self.value) - f64::from(origin)) / (f64::from(self.max) - f64::from(self.min))
    }

    /// Returns whether the pointer was used and whether the value changed.
    pub(super) fn mouse(&mut self, geometry: Geometry, input: &UiInput) -> (bool, bool) {
        if let Some(grab) = self.drag {
            if !input.left.held {
                self.drag = None;
                if !input.left.release {
                    return (true, false);
                }
            }
            let changed = input.cursor.is_some_and(|point| {
                let travel = geometry.travel();
                if travel <= 0.0 {
                    return false;
                }
                let fraction = (geometry.axis(point) - geometry.start() - grab) / travel;
                let origin = if geometry.classic { 0 } else { self.min };
                let value = f64::from(origin) + fraction * (f64::from(self.max) - f64::from(self.min));
                self.set_value(value.round() as i32)
            });
            return (true, changed);
        }
        let Some(point) = input.cursor.filter(|_| input.left.press) else {
            return (false, false);
        };
        let thumb = self.thumb_rect(geometry);
        if contains(thumb, point) {
            let [x, y, _, _] = thumb;
            let start = if geometry.vertical { y } else { x };
            self.drag = Some(geometry.axis(point) - f64::from(start));
            (true, false)
        } else if contains(geometry.track, point) {
            let [x, y, _, _] = thumb;
            let start = if geometry.vertical { y } else { x };
            let page = self.page.max(0);
            let delta = if geometry.axis(point) < f64::from(start) {
                -page
            } else {
                page
            };
            (true, self.step(delta))
        } else {
            (false, false)
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    pub track: Rect,
    pub thumb: Rect,
    pub vertical: bool,
    pub classic: bool,
}

impl Geometry {
    fn axis(self, point: CursorPosition) -> f64 {
        if self.vertical { point.y } else { point.x }
    }

    fn span(self, [l, t, r, b]: Rect) -> [f64; 2] {
        if self.vertical {
            [f64::from(t), f64::from(b)]
        } else {
            [f64::from(l), f64::from(r)]
        }
    }

    fn start(self) -> f64 {
        let [start, _] = self.span(self.track);
        start
    }

    fn thumb_span(self) -> [f64; 2] {
        self.span(self.thumb)
    }

    fn travel(self) -> f64 {
        let [start, end] = self.span(self.track);
        let [lo, hi] = self.thumb_span();
        (end - start - (hi - lo)).max(0.0)
    }
}
