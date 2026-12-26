//! Reports of devices that report positions, read before the window library handles them (PLAT-022, Q-2296).
//!
//! `winit` 0.30 on Windows reads every raw mouse report as motion: it tests the report's flags for
//! `MOUSE_MOVE_RELATIVE`, which is 0, so the test always passes, and a position (0 to 65535) arrives as
//! `DeviceEvent::MouseMotion`. A message hook sees each message before `winit` dispatches it. For a report that holds
//! a position, it keeps the position and marks the motion `winit` will make of that report, which the runner then
//! drops. `winit` sends a report's device events while it dispatches that report's message, which happens before the
//! hook sees the next message, so a mark never outlives its message.

#[cfg(windows)]
mod windows;

use winit::event::DeviceEvent;

#[cfg(windows)]
pub(crate) use self::windows::install;
use crate::input::{DevicePosition, InputEvent, InputTranslator};

/// What the message hook read, waiting for the runner.
#[derive(Debug, Default)]
pub(crate) struct PositionReports {
    /// Positions in the order they were reported, with their device.
    reports: Vec<(u64, DevicePosition)>,
    /// The motion `winit` will send for the message being dispatched, made from a position.
    drop_motion: Option<(f64, f64)>,
}

impl PositionReports {
    /// The hook saw a new message: the previous message's mark no longer applies.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn next_message(&mut self) {
        self.drop_motion = None;
    }

    /// The hook read a report that holds a position. `winit_motion` is the pair `winit` will send as motion for it;
    /// it sends none for (0, 0).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn position(&mut self, device: u64, position: DevicePosition, winit_motion: (i32, i32)) {
        self.reports.push((device, position));
        if winit_motion != (0, 0) {
            self.drop_motion = Some((f64::from(winit_motion.0), f64::from(winit_motion.1)));
        }
    }

    /// Gives the positions read so far to the translator, in order. The runner calls this before it handles any
    /// event, so the positions keep their place among the events of later messages.
    pub(crate) fn drain(&mut self, translator: &mut InputTranslator, out: &mut Vec<InputEvent>) {
        for (device, position) in self.reports.drain(..) {
            translator.device_position(device, position, out);
        }
    }

    /// A device event from `winit`: the waiting positions first, then the event, unless it is the motion `winit`
    /// made of a position.
    pub(crate) fn device_event(
        &mut self,
        translator: &mut InputTranslator,
        event: &DeviceEvent,
        out: &mut Vec<InputEvent>,
    ) {
        self.drain(translator, out);
        if let DeviceEvent::MouseMotion { delta } = event
            && self.drop_motion == Some(*delta)
        {
            self.drop_motion = None;
            return;
        }
        translator.device_event(event, out);
    }
}

#[cfg(test)]
mod tests {
    use winit::event as we;

    use super::*;
    use crate::input::ScreenSize;

    const SCREEN: ScreenSize = ScreenSize {
        width: 1920,
        height: 1080,
    };

    /// One raw report as `winit` 0.30 handles it on Windows, after the hook read it: the hook's turn, then the
    /// motion `winit` makes of it (none for (0, 0)).
    fn report(
        reports: &mut PositionReports,
        translator: &mut InputTranslator,
        absolute: bool,
        xy: (i32, i32),
        out: &mut Vec<InputEvent>,
    ) {
        reports.next_message();
        if absolute {
            let position = DevicePosition::Normalised {
                x: xy.0,
                y: xy.1,
                primary: SCREEN,
                desktop: SCREEN,
                virtual_desktop: false,
            };
            reports.position(7, position, xy);
        }
        if xy != (0, 0) {
            let delta = (f64::from(xy.0), f64::from(xy.1));
            reports.device_event(translator, &we::DeviceEvent::MouseMotion { delta }, out);
        }
        reports.drain(translator, out);
    }

    /// Issue: on Windows a position from a remote desktop session or a tablet arrived as motion of tens of thousands
    /// of counts. The motion `winit` makes of a position is dropped, in and out of a drag, and a relative report
    /// after positions still reads as motion.
    #[test]
    fn plat_022_q2296_the_motion_winit_makes_of_a_position_is_dropped() {
        let mut reports = PositionReports::default();
        let mut translator = InputTranslator::default();
        let mut out = Vec::new();
        report(&mut reports, &mut translator, true, (30000, 30000), &mut out);
        assert_eq!(out, []);
        report(&mut reports, &mut translator, true, (0, 0), &mut out);
        report(&mut reports, &mut translator, false, (3, -2), &mut out);
        assert_eq!(out, [InputEvent::RawMotion { dx: 3.0, dy: -2.0 }]);

        out.clear();
        translator.mouse_button(we::MouseButton::Right, we::ElementState::Pressed, &mut out);
        out.clear();
        report(&mut reports, &mut translator, true, (30000, 30000), &mut out);
        report(&mut reports, &mut translator, true, (30000, 30000), &mut out);
        assert_eq!(out, []);
        assert_eq!(translator.take_held_cursor_motion(), Some([0.0; 2]));
        report(&mut reports, &mut translator, false, (3, -2), &mut out);
        assert_eq!(out, [InputEvent::RawMotion { dx: 3.0, dy: -2.0 }]);
    }
}
