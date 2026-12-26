//! Drag motion from devices that report positions instead of motion (PLAT-022, Q-2296).
//!
//! Remote desktop sessions, many tablets and some touchpads send where the pointer is, not how far it moved. Each
//! report says which it holds, and a position is never read as motion. While a button is held, such a device's
//! motion is the difference between its successive positions in screen pixels; the first position of a drag only
//! sets the start. Devices that report motion are not handled here: their motion passes on unchanged.

use std::collections::BTreeMap;

/// The largest coordinate of a normalised position: the far edge of the screen.
pub const NORMALISED_MAX: f64 = 65535.0;

/// A screen size in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenSize {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// One position a device reported.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DevicePosition {
    /// Already in screen pixels.
    Pixels {
        /// Pixels from the left.
        x: f64,
        /// Pixels from the top.
        y: f64,
    },
    /// In 0 to 65535 across a screen (Windows' absolute mouse reports).
    Normalised {
        /// 0 at the left edge, 65535 at the right.
        x: i32,
        /// 0 at the top edge, 65535 at the bottom.
        y: i32,
        /// The primary screen's size.
        primary: ScreenSize,
        /// The whole desktop's size, across every screen.
        desktop: ScreenSize,
        /// The report spans the whole desktop rather than the primary screen.
        virtual_desktop: bool,
    },
}

impl DevicePosition {
    /// The position in screen pixels: a normalised position ÷ 65535 × the size of the primary screen, or of the
    /// whole desktop when the report says so. `None` when it is not finite.
    pub fn to_pixels(self) -> Option<[f64; 2]> {
        let pixels = match self {
            Self::Pixels { x, y } => [x, y],
            Self::Normalised {
                x,
                y,
                primary,
                desktop,
                virtual_desktop,
            } => {
                let size = if virtual_desktop { desktop } else { primary };
                [
                    f64::from(x) / NORMALISED_MAX * f64::from(size.width),
                    f64::from(y) / NORMALISED_MAX * f64::from(size.height),
                ]
            }
        };
        pixels.iter().all(|v| v.is_finite()).then_some(pixels)
    }
}

/// The positions devices reported during the current drag, per device.
#[derive(Debug, Clone, Default)]
pub struct PositionMotion {
    dragging: bool,
    last: BTreeMap<u64, [f64; 2]>,
}

impl PositionMotion {
    /// A drag starts (a button went down): earlier positions no longer count.
    pub fn start_drag(&mut self) {
        self.dragging = true;
        self.last.clear();
    }

    /// The drag ended (no button is held, or the window lost focus).
    pub fn end_drag(&mut self) {
        self.dragging = false;
        self.last.clear();
    }

    /// Whether a drag is under way.
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Whether a device reported a position during this drag. The drag's motion then comes from positions, and the
    /// cursor's own movement is not read for it.
    pub fn reports_positions(&self) -> bool {
        self.dragging && !self.last.is_empty()
    }

    /// A position `device` reported. Returns the drag motion it brings, in screen pixels: the difference from the
    /// device's previous position in this drag. Returns `None` outside a drag, for the device's first position in
    /// the drag (which only sets the start) and for a position that is not finite.
    pub fn position(&mut self, device: u64, position: DevicePosition) -> Option<[f64; 2]> {
        if !self.dragging {
            return None;
        }
        let now = position.to_pixels()?;
        let last = self.last.insert(device, now)?;
        Some([now[0] - last[0], now[1] - last[1]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: ScreenSize = ScreenSize {
        width: 1920,
        height: 1080,
    };
    const DESKTOP: ScreenSize = ScreenSize {
        width: 3840,
        height: 1080,
    };

    fn normalised(x: i32, y: i32, virtual_desktop: bool) -> DevicePosition {
        DevicePosition::Normalised {
            x,
            y,
            primary: PRIMARY,
            desktop: DESKTOP,
            virtual_desktop,
        }
    }

    #[test]
    fn plat_022_q2296_normalised_positions_scale_to_the_primary_screen_or_the_whole_desktop() {
        assert_eq!(normalised(0, 0, false).to_pixels(), Some([0.0, 0.0]));
        assert_eq!(
            normalised(65535, 65535, false).to_pixels(),
            Some([1920.0, 1080.0])
        );
        assert_eq!(normalised(65535, 65535, true).to_pixels(), Some([3840.0, 1080.0]));
        assert_eq!(
            DevicePosition::Pixels { x: 3.5, y: -2.0 }.to_pixels(),
            Some([3.5, -2.0])
        );
        assert_eq!(DevicePosition::Pixels { x: f64::NAN, y: 0.0 }.to_pixels(), None);
    }

    #[test]
    fn plat_022_q2296_drag_motion_is_the_difference_between_a_devices_positions() {
        let mut motion = PositionMotion::default();
        let at = |x, y| DevicePosition::Pixels { x, y };
        // Outside a drag a position is neither motion nor a start.
        assert_eq!(motion.position(1, at(10.0, 10.0)), None);
        assert!(!motion.reports_positions());

        motion.start_drag();
        assert!(!motion.reports_positions());
        // The first position of the drag only sets the start, per device.
        assert_eq!(motion.position(1, at(100.0, 50.0)), None);
        assert!(motion.reports_positions());
        assert_eq!(motion.position(1, at(104.0, 47.0)), Some([4.0, -3.0]));
        assert_eq!(motion.position(2, at(900.0, 900.0)), None);
        assert_eq!(motion.position(1, at(104.0, 47.0)), Some([0.0, 0.0]));
        assert_eq!(motion.position(2, at(890.0, 905.0)), Some([-10.0, 5.0]));

        // A new drag starts again from its own first position.
        motion.start_drag();
        assert_eq!(motion.position(1, at(500.0, 500.0)), None);
        assert_eq!(motion.position(1, at(501.0, 500.0)), Some([1.0, 0.0]));
        motion.end_drag();
        assert!(!motion.reports_positions());
        assert_eq!(motion.position(1, at(510.0, 500.0)), None);
    }
}
