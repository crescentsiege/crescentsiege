//! Window placement and scaling (LAY-041, LAY-050, LAY-051).

use cs_formats::layout::{
    Rect,
    registry::{Anchor, AnchorEdge, Placement, Window},
};

use crate::{draw::UiFilter, input::CursorPosition};

/// The resolved UI scale (LAY-050).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiScale(f64);

impl Default for UiScale {
    fn default() -> Self {
        Self(1.0)
    }
}

impl UiScale {
    /// Resolves the setting. An absent explicit value means use the display scale.
    #[must_use]
    pub fn resolve(explicit: Option<f64>, display_scale: f64) -> Self {
        match explicit {
            Some(scale) if (1.0..=3.0).contains(&scale) && (scale * 4.0).fract() == 0.0 => Self(scale),
            None if display_scale.is_finite() && display_scale > 0.0 => Self(display_scale),
            _ => Self::default(),
        }
    }

    #[must_use]
    pub fn factor(self) -> f64 {
        self.0
    }

    #[must_use]
    pub fn pixels(self, authored: i32) -> i32 {
        (f64::from(authored) * self.0).round() as i32
    }

    #[must_use]
    pub fn rect(self, authored: Rect) -> Rect {
        authored.map(|coordinate| self.pixels(coordinate))
    }

    #[must_use]
    pub fn filter(self) -> UiFilter {
        if self == Self::default() {
            UiFilter::Point
        } else {
            UiFilter::Linear
        }
    }
}

/// Geometry is either uniformly rounded by the UI setting or truncated in design coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LayoutScale {
    Uniform(UiScale),
    Viewport {
        design: [u32; 2],
        viewport: [u32; 2],
        fonts: bool,
    },
}

impl LayoutScale {
    pub(crate) fn for_window(
        rule: &Placement,
        scale: UiScale,
        design_size: Option<[u32; 2]>,
        viewport: [u32; 2],
    ) -> Self {
        match (rule, design_size) {
            (Placement::Scaled(scaled), Some(design)) if !design.contains(&0) => Self::Viewport {
                design,
                viewport,
                fonts: scaled.fonts,
            },
            _ => Self::Uniform(scale),
        }
    }

    pub(crate) fn rect(self, rect: Rect) -> Rect {
        let Self::Viewport {
            design: [dw, dh],
            viewport: [w, h],
            ..
        } = self
        else {
            return self.ui_scale().rect(rect);
        };
        let edge = |value, viewport, design| {
            let pixels = i64::from(value) * i64::from(viewport) / i64::from(design);
            pixels.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        let [l, t, r, b] = rect;
        [edge(l, w, dw), edge(t, h, dh), edge(r, w, dw), edge(b, h, dh)]
    }

    pub(crate) fn ui_scale(self) -> UiScale {
        match self {
            Self::Uniform(scale) => scale,
            Self::Viewport { .. } => UiScale::default(),
        }
    }

    pub(crate) fn filter(self) -> UiFilter {
        match self {
            Self::Uniform(scale) => scale.filter(),
            Self::Viewport { design, viewport, .. } if design == viewport => UiFilter::Point,
            Self::Viewport { .. } => UiFilter::Linear,
        }
    }

    pub(crate) fn font_size(self, points: f32) -> f32 {
        let Self::Viewport {
            design: [dw, dh],
            viewport: [w, h],
            fonts: true,
        } = self
        else {
            return points;
        };
        let pixels_at =
            |viewport, design| f64::from(points) * 4.0 * f64::from(viewport) / (3.0 * f64::from(design));
        let pixels = pixels_at(w, dw).max(pixels_at(h, dh)).trunc().max(1.0);
        (pixels * 72.0 / 96.0) as f32
    }

    pub(crate) fn scales_fonts(self) -> bool {
        matches!(self, Self::Viewport { fonts: true, .. })
    }
}

/// Resolves the layout using physical viewport width, before scaling the layout.
#[must_use]
pub fn select_layout(window: &Window, width: u32, nation: u32) -> Option<&str> {
    let base = window
        .layout
        .as_ref()
        .and_then(|layout| layout.for_nation(nation));
    let Placement::ByWidth(variants) = &window.place else {
        return base;
    };
    variants
        .iter()
        .filter(|variant| variant.min_width <= width)
        .max_by_key(|variant| variant.min_width)
        .map(|variant| variant.layout.as_str())
        .or(base)
}

/// Places an already-scaled root. Offsets are given in authored pixels.
/// The reference rectangle supplies an anchor or the size of the centring control.
#[must_use]
pub fn place_root(
    rule: &Placement,
    root: Rect,
    viewport: [u32; 2],
    scale: UiScale,
    relative_to: Option<Rect>,
) -> Rect {
    let screen = viewport_rect(viewport);
    let [width, height] = size(root);
    let [screen_width, screen_height] = size(screen);
    let centre = [
        (screen_width - width).div_euclid(2),
        (screen_height - height).div_euclid(2),
    ];
    match rule {
        // Viewport scaling happens before positioning, including for the root. A design-height
        // bottom scales to the exact viewport height by integer division.
        Placement::File | Placement::Scaled(_) => root,
        Placement::Centre { offset } | Placement::CentreOnShow { offset } => {
            let [width, height] = size(relative_to.unwrap_or(root));
            let [x, y] = [(screen_width - width) / 2, (screen_height - height) / 2];
            let [dx, dy] = offset.map(|value| scale.pixels(value));
            with_origin(root, [x.saturating_add(dx), y.saturating_add(dy)])
        }
        Placement::FullViewport => screen,
        Placement::Anchor(anchor) => anchored(root, anchor, scale, screen, relative_to),
        Placement::ByWidth(_) => clamp_origin(with_origin(root, centre), screen),
    }
}

fn anchored(root: Rect, anchor: &Anchor, scale: UiScale, screen: Rect, relative_to: Option<Rect>) -> Rect {
    use AnchorEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};

    let [left, top, right, bottom] = relative_to.unwrap_or(screen);
    let [width, height] = size(root);
    let [ref_width, ref_height] = size([left, top, right, bottom]);
    let [dx, dy] = anchor.offset.map(|value| scale.pixels(value));
    let x = match anchor.edge {
        TopLeft | BottomLeft => left,
        Top | Bottom => left.saturating_add((ref_width - width).div_euclid(2)),
        TopRight | BottomRight => right.saturating_sub(width),
        Left if relative_to.is_some() => left.saturating_sub(width),
        Left => left,
        Right if relative_to.is_some() => right,
        Right => right.saturating_sub(width),
    };
    let y = match anchor.edge {
        TopLeft | Top | TopRight if relative_to.is_some() => top.saturating_sub(height),
        TopLeft | Top | TopRight => top,
        Left | Right => top.saturating_add((ref_height - height).div_euclid(2)),
        BottomLeft | Bottom | BottomRight if relative_to.is_some() => bottom,
        BottomLeft | Bottom | BottomRight => bottom.saturating_sub(height),
    };
    with_origin(root, [x.saturating_add(dx), y.saturating_add(dy)])
}

pub(crate) fn viewport_rect([width, height]: [u32; 2]) -> Rect {
    [
        0,
        0,
        width.min(i32::MAX as u32) as i32,
        height.min(i32::MAX as u32) as i32,
    ]
}

pub(crate) fn size([l, t, r, b]: Rect) -> [i32; 2] {
    [r.saturating_sub(l).max(0), b.saturating_sub(t).max(0)]
}

pub(crate) fn with_origin(rect: Rect, [x, y]: [i32; 2]) -> Rect {
    let [width, height] = size(rect);
    [x, y, x.saturating_add(width), y.saturating_add(height)]
}

pub(crate) fn translate([l, t, r, b]: Rect, [x, y]: [i32; 2]) -> Rect {
    [
        l.saturating_add(x),
        t.saturating_add(y),
        r.saturating_add(x),
        b.saturating_add(y),
    ]
}

pub(crate) fn clamp_origin(rect: Rect, viewport: Rect) -> Rect {
    let [x, y, _, _] = rect;
    let [width, height] = size(rect);
    let [screen_width, screen_height] = size(viewport);
    with_origin(
        rect,
        [
            x.clamp(0, (screen_width - width).max(0)),
            y.clamp(0, (screen_height - height).max(0)),
        ],
    )
}

/// Hit tests include all four edges (UIS-011).
#[must_use]
pub fn contains([l, t, r, b]: Rect, point: CursorPosition) -> bool {
    f64::from(l) <= point.x && point.x <= f64::from(r) && f64::from(t) <= point.y && point.y <= f64::from(b)
}

/// Click rectangles and drag areas exclude their right and bottom edges (UIS-011).
#[must_use]
pub fn contains_exclusive([l, t, r, b]: Rect, point: CursorPosition) -> bool {
    f64::from(l) <= point.x && point.x < f64::from(r) && f64::from(t) <= point.y && point.y < f64::from(b)
}
