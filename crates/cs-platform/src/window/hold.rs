//! The temporary cursor hold of a camera drag (PLAT-022, PLAT-023).
//!
//! The hold drives the OS cursor through [`CursorOs`]. The runner implements it with `winit`; tests replay a
//! backend's grab and warp behaviour without a window.
//!
//! Every hold measures the cursor's own movement as well as the raw device motion, so a frame without raw motion
//! still turns the camera ([`super::raw_drag_motion`]). That needs a hold in which the cursor can move or report
//! relative motion. Under `winit` on Windows any grab of a hidden cursor pins it to one pixel: a locked grab clips it
//! to where it is, and a confined grab clips a hidden cursor to the window centre. There the hold uses no grab, hides
//! the cursor and recentres it each frame instead.
//!
//! The same pinning would freeze a cursor the app hides to draw its own (a content image cursor) while the window is
//! confined. So [`CursorHolder`] also owns the OS cursor's visibility outside a hold, and [`CursorHolder::free_grab`]
//! drops the wanted grab while the cursor is hidden on such a backend (PLAT-022, Q-1725). Every path that applies
//! the grab outside a hold goes through it.

use winit::dpi::PhysicalPosition;

use super::cursor::{CursorGrab, DragMotion, grab_fallbacks};
use super::mode::PixelSize;
use crate::input::translate::CursorMotionSource;
use crate::input::{CursorPosition, InputEvent, InputTranslator};

/// The OS cursor calls a hold makes.
pub(crate) trait CursorOs {
    /// Applies one grab mode, or fails where the OS lacks it.
    fn try_grab(&mut self, grab: CursorGrab) -> Result<(), String>;
    /// Moves the cursor to a window position in physical pixels.
    fn set_position(&mut self, position: CursorPosition) -> Result<(), String>;
    /// Shows or hides the cursor over the window.
    fn set_visible(&mut self, visible: bool);
}

/// What the backend does with a hidden cursor under a grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiddenGrab {
    /// A locked cursor stays put and a confined one moves inside the window (Wayland, X11).
    Moves,
    /// Every grab pins a hidden cursor to one pixel, so it sends no positions (`winit` on Windows).
    Pinned,
}

impl HiddenGrab {
    /// This build's backend.
    pub(crate) const NATIVE: Self = if cfg!(windows) { Self::Pinned } else { Self::Moves };
}

/// The grab, motion source and recentring a hold uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HoldPlan {
    grab: CursorGrab,
    source: CursorMotionSource,
    /// Warp the cursor to the window centre each frame, leaving room to move in every direction.
    recenter: bool,
}

/// `relative` is `None` without a relative pointer backend, else whether it is available (Wayland). A backend
/// with one cannot warp a free cursor, so it never recentres.
fn plan_hold(motion: DragMotion, relative: Option<bool>, hidden_grab: HiddenGrab) -> HoldPlan {
    let can_recenter = relative.is_none();
    let (grab, source, recenter) = match (relative, hidden_grab, motion) {
        (Some(true), _, _) => (CursorGrab::Locked, CursorMotionSource::Relative, false),
        (_, HiddenGrab::Pinned, _) => (CursorGrab::None, CursorMotionSource::Position, can_recenter),
        (_, HiddenGrab::Moves, DragMotion::Cursor) => {
            (CursorGrab::Confined, CursorMotionSource::Position, can_recenter)
        }
        // Raw motion keeps the cursor at the press position: locked, or confined and warped back each frame.
        (_, HiddenGrab::Moves, DragMotion::Raw) => (CursorGrab::Locked, CursorMotionSource::Position, false),
    };
    HoldPlan {
        grab,
        source,
        recenter,
    }
}

#[derive(Debug, Clone, Copy)]
struct CursorHold {
    anchor: CursorPosition,
    grab: CursorGrab,
    motion: DragMotion,
    plan: HoldPlan,
}

/// One frame's hold request.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HoldRequest {
    /// The press position to hold at, or `None` to release.
    pub position: Option<CursorPosition>,
    pub motion: DragMotion,
    /// See [`plan_hold`].
    pub relative: Option<bool>,
    /// The window's inner size.
    pub size: PixelSize,
}

/// The grab and cursor visibility the app wants, and the hold in effect.
#[derive(Debug)]
pub(crate) struct CursorHolder {
    /// The grab outside a hold (the "confine to window" setting).
    wanted_grab: CursorGrab,
    /// Whether the OS cursor shows outside a hold; hidden while the app draws its own cursor.
    cursor_visible: bool,
    hidden_grab: HiddenGrab,
    hold: Option<CursorHold>,
}

impl CursorHolder {
    pub(crate) fn new(hidden_grab: HiddenGrab) -> Self {
        Self {
            wanted_grab: CursorGrab::None,
            cursor_visible: true,
            hidden_grab,
            hold: None,
        }
    }

    /// Whether the OS cursor shows outside a hold.
    pub(crate) fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    /// The grab to apply outside a hold while focused: the wanted grab, except none while the OS cursor is hidden
    /// on a backend that pins a hidden grabbed cursor, so confining never freezes it (PLAT-022, Q-1725).
    pub(crate) fn free_grab(&self) -> CursorGrab {
        if self.hidden_grab == HiddenGrab::Pinned && !self.cursor_visible {
            CursorGrab::None
        } else {
            self.wanted_grab
        }
    }

    /// Records the grab the app wants and applies it if `focused` and not holding. Returns the mode in effect:
    /// the hold's grab while holding, and none while unfocused or while [`Self::free_grab`] drops it.
    pub(crate) fn set_wanted_grab(
        &mut self,
        os: &mut impl CursorOs,
        grab: CursorGrab,
        focused: bool,
    ) -> CursorGrab {
        self.wanted_grab = grab;
        if let Some(held) = self.hold {
            held.grab
        } else if focused {
            Self::apply_grab(os, self.free_grab())
        } else {
            CursorGrab::None
        }
    }

    /// Shows or hides the OS cursor (PLAT-023). A hold keeps it hidden and applies this on release. Where hiding
    /// changes [`Self::free_grab`], the grab is let go before the cursor hides and taken after it shows, so a
    /// pinning backend never sees a hidden cursor grabbed, even between the two calls.
    pub(crate) fn set_cursor_visible(&mut self, os: &mut impl CursorOs, visible: bool, focused: bool) {
        let before = self.free_grab();
        self.cursor_visible = visible;
        if self.hold.is_some() {
            os.set_visible(false);
            return;
        }
        let after = self.free_grab();
        if !focused || before == after {
            os.set_visible(visible);
        } else if visible {
            os.set_visible(true);
            Self::apply_grab(os, after);
        } else {
            Self::apply_grab(os, after);
            os.set_visible(false);
        }
    }

    /// Forgets the hold without touching the cursor (focus loss). Returns whether there was one.
    pub(crate) fn drop_hold(&mut self) -> bool {
        self.hold.take().is_some()
    }

    /// Applies `grab` or its first fallback the OS accepts, and returns the mode in effect.
    pub(crate) fn apply_grab(os: &mut impl CursorOs, grab: CursorGrab) -> CursorGrab {
        for candidate in grab_fallbacks(grab) {
            match os.try_grab(*candidate) {
                Ok(()) => {
                    if *candidate != grab {
                        tracing::warn!(?grab, used = ?candidate, "cursor grab mode not supported; using a fallback");
                    }
                    return *candidate;
                }
                Err(error) => tracing::debug!(?candidate, %error, "cursor grab mode refused"),
            }
        }
        if grab != CursorGrab::None {
            tracing::warn!(?grab, "cursor grab not supported here; cursor stays free");
        }
        let _ = os.try_grab(CursorGrab::None);
        CursorGrab::None
    }

    /// Holds the hidden cursor at the request's position, keeps the hold going, or releases it. Call each frame.
    pub(crate) fn hold(
        &mut self,
        os: &mut impl CursorOs,
        translator: &mut InputTranslator,
        out: &mut Vec<InputEvent>,
        request: HoldRequest,
    ) {
        let plan = plan_hold(request.motion, request.relative, self.hidden_grab);
        if let Some(held) = self.hold {
            if request.position == Some(held.anchor) && request.motion == held.motion && plan == held.plan {
                if plan.recenter {
                    recenter(os, translator, request.size, out);
                } else if held.motion == DragMotion::Raw
                    && held.grab != CursorGrab::Locked
                    && translator.native_cursor_position() != held.anchor
                {
                    warp(os, translator, held.anchor, out);
                }
                return;
            }
            translator.release_cursor_motion();
            self.hold = None;
            if self.hidden_grab == HiddenGrab::Pinned {
                // The hold had no grab. Put the cursor back and show it before any grab, so that a grab never
                // pins it hidden and clips it away from the press position.
                warp(os, translator, held.anchor, out);
                os.set_visible(self.cursor_visible);
                Self::apply_grab(os, self.free_grab());
            } else {
                // Wayland accepts a restoration hint while the pointer is still locked.
                let restored = held.grab == CursorGrab::Locked && warp(os, translator, held.anchor, out);
                Self::apply_grab(os, self.free_grab());
                if !restored {
                    warp(os, translator, held.anchor, out);
                }
                os.set_visible(self.cursor_visible);
            }
        }
        let Some(position) = request.position else {
            return;
        };
        if self.hidden_grab == HiddenGrab::Pinned {
            // Let go of the free grab before hiding, or the backend pins the cursor for a moment.
            Self::apply_grab(os, plan.grab);
        }
        os.set_visible(false);
        let grab = if request.motion == DragMotion::Raw && !plan.recenter {
            let at_press = translator.cursor_position() == position || warp(os, translator, position, out);
            let grab = Self::apply_grab(os, plan.grab);
            if !at_press && grab == CursorGrab::Locked {
                warp(os, translator, position, out);
            }
            translator.hold_cursor_motion(position, plan.source, out);
            grab
        } else {
            let grab = Self::apply_grab(os, plan.grab);
            translator.hold_cursor_motion(position, plan.source, out);
            if plan.recenter {
                recenter(os, translator, request.size, out);
            }
            grab
        };
        self.hold = Some(CursorHold {
            anchor: position,
            grab,
            motion: request.motion,
            plan,
        });
    }
}

fn warp(
    os: &mut impl CursorOs,
    translator: &mut InputTranslator,
    position: CursorPosition,
    out: &mut Vec<InputEvent>,
) -> bool {
    match os.set_position(position) {
        Ok(()) => {
            translator.cursor_warped(PhysicalPosition::new(position.x, position.y), out);
            true
        }
        Err(error) => {
            tracing::debug!(%error, "cursor position refused");
            false
        }
    }
}

fn recenter(
    os: &mut impl CursorOs,
    translator: &mut InputTranslator,
    size: PixelSize,
    out: &mut Vec<InputEvent>,
) {
    // Leave room in every direction, even if the drag began at the window edge. The translator keeps the
    // app-facing cursor at the press position.
    let center = CursorPosition {
        x: f64::from(size.width / 2),
        y: f64::from(size.height / 2),
    };
    if translator.native_cursor_position() != center {
        warp(os, translator, center, out);
    }
}

#[cfg(test)]
mod tests {
    use winit::event as we;

    use super::super::cursor::raw_drag_motion;
    use super::super::position_reports::PositionReports;
    use super::*;
    use crate::input::{DevicePosition, NORMALISED_MAX, ScreenSize};

    const SIZE: PixelSize = PixelSize {
        width: 800,
        height: 600,
    };
    const ANCHOR: CursorPosition = CursorPosition { x: 120.0, y: 450.0 };
    const STEP: [f64; 2] = [6.0, -2.0];

    /// The OS cursor of a backend: whether it has a locked grab, and what a grab does to a hidden cursor.
    struct FakeOs {
        locks: bool,
        hidden_grab: HiddenGrab,
        grab: CursorGrab,
        visible: bool,
        cursor: CursorPosition,
        /// The motion event a programmatic move echoes, delivered with the next frame's input.
        echo: Option<CursorPosition>,
        /// Whether the cursor was ever hidden and grabbed where that pins it.
        was_pinned: bool,
    }

    impl FakeOs {
        /// X11: no locked grab, so a lock falls back to confining; warps echo a motion event.
        fn x11() -> Self {
            Self::new(false, HiddenGrab::Moves)
        }

        /// `winit` on Windows: both grabs exist and either pins a hidden cursor.
        fn windows() -> Self {
            Self::new(true, HiddenGrab::Pinned)
        }

        fn new(locks: bool, hidden_grab: HiddenGrab) -> Self {
            Self {
                locks,
                hidden_grab,
                grab: CursorGrab::None,
                visible: true,
                cursor: ANCHOR,
                echo: None,
                was_pinned: false,
            }
        }

        fn pinned(&self) -> bool {
            !self.visible && self.grab != CursorGrab::None && self.hidden_grab == HiddenGrab::Pinned
        }

        /// Applies a pin after a grab or visibility change: a confined hidden cursor is clipped to the window
        /// centre, a locked one to where it is.
        fn settle(&mut self) {
            if self.pinned() {
                self.was_pinned = true;
                if self.grab == CursorGrab::Confined {
                    self.cursor = CursorPosition {
                        x: f64::from(SIZE.width / 2),
                        y: f64::from(SIZE.height / 2),
                    };
                }
            }
        }

        /// The device moved the cursor by `delta`; returns its new position if it could move.
        fn device_moves(&mut self, delta: [f64; 2]) -> Option<CursorPosition> {
            if self.pinned() || self.grab == CursorGrab::Locked {
                return None;
            }
            let mut next = CursorPosition {
                x: self.cursor.x + delta[0],
                y: self.cursor.y + delta[1],
            };
            if self.grab == CursorGrab::Confined {
                next.x = next.x.clamp(0.0, f64::from(SIZE.width - 1));
                next.y = next.y.clamp(0.0, f64::from(SIZE.height - 1));
            }
            (next != self.cursor).then(|| {
                self.cursor = next;
                next
            })
        }
    }

    impl CursorOs for FakeOs {
        fn try_grab(&mut self, grab: CursorGrab) -> Result<(), String> {
            if grab == CursorGrab::Locked && !self.locks {
                return Err("not supported".into());
            }
            self.grab = grab;
            self.settle();
            Ok(())
        }

        fn set_position(&mut self, position: CursorPosition) -> Result<(), String> {
            // A pinned cursor stays inside its one-pixel clip.
            if !self.pinned() {
                self.cursor = position;
            }
            self.echo = Some(self.cursor);
            Ok(())
        }

        fn set_visible(&mut self, visible: bool) {
            self.visible = visible;
            self.settle();
        }
    }

    fn moved(translator: &mut InputTranslator, position: CursorPosition, out: &mut Vec<InputEvent>) {
        translator.cursor_moved(PhysicalPosition::new(position.x, position.y), out);
    }

    fn right(translator: &mut InputTranslator, state: we::ElementState, out: &mut Vec<InputEvent>) {
        translator.mouse_button(we::MouseButton::Right, state, out);
    }

    /// Replays a right drag of `frames` frames. Each frame the device moves the cursor by [`STEP`], sending raw
    /// motion while `raw(frame)` holds, and the app reads the frame's drag motion the way the client does before
    /// asking the platform to keep the hold. Returns each frame's drag motion.
    fn drag(os: &mut FakeOs, frames: usize, raw: impl Fn(usize) -> bool) -> Vec<[f64; 2]> {
        drag_with(os, &mut CursorHolder::new(os.hidden_grab), frames, raw)
    }

    /// [`drag`] with a holder that already has a wanted grab and cursor visibility.
    fn drag_with(
        os: &mut FakeOs,
        holder: &mut CursorHolder,
        frames: usize,
        raw: impl Fn(usize) -> bool,
    ) -> Vec<[f64; 2]> {
        let mut translator = InputTranslator::default();
        let mut events = Vec::new();
        moved(&mut translator, ANCHOR, &mut events);
        right(&mut translator, we::ElementState::Pressed, &mut events);
        let mut app_cursor = ANCHOR;
        let mut motions = Vec::new();
        for frame in 0..frames {
            if let Some(echo) = os.echo.take() {
                moved(&mut translator, echo, &mut events);
            }
            if raw(frame) {
                translator.raw_motion(STEP[0], STEP[1], &mut events);
            }
            if let Some(position) = os.device_moves(STEP) {
                moved(&mut translator, position, &mut events);
            }

            let mut raw_sum = None;
            let mut cursor_delta = [0.0; 2];
            for event in events.drain(..) {
                match event {
                    InputEvent::RawMotion { dx, dy } => {
                        let sum = raw_sum.get_or_insert([0.0; 2]);
                        sum[0] += dx;
                        sum[1] += dy;
                    }
                    InputEvent::CursorMoved(position) => {
                        cursor_delta[0] += position.x - app_cursor.x;
                        cursor_delta[1] += position.y - app_cursor.y;
                        app_cursor = position;
                    }
                    _ => {}
                }
            }
            let held = translator.take_held_cursor_motion();
            motions.push(raw_drag_motion(raw_sum, held.unwrap_or(cursor_delta)));

            // The client holds the cursor from the first frame that turns the camera.
            let request = HoldRequest {
                position: Some(ANCHOR),
                motion: DragMotion::Raw,
                relative: None,
                size: SIZE,
            };
            holder.hold(os, &mut translator, &mut events, request);
            assert!(!os.visible);
            assert_eq!(translator.cursor_position(), ANCHOR);
        }

        right(&mut translator, we::ElementState::Released, &mut events);
        let release = HoldRequest {
            position: None,
            motion: DragMotion::Raw,
            relative: None,
            size: SIZE,
        };
        holder.hold(os, &mut translator, &mut events, release);
        assert_eq!(os.visible, holder.cursor_visible());
        assert_eq!(os.cursor, ANCHOR);
        assert_eq!(translator.cursor_position(), ANCHOR);
        motions
    }

    /// Issue: a right drag turned the view a little and stopped while the drag went on, once the hold began.
    /// A mouse whose raw motion stops after the hold's first warp keeps turning on the cursor's movement, with the
    /// lock falling back to confining (X11) and on Windows, and a frame never counts the same step twice.
    #[test]
    fn plat_022_right_drag_hold_keeps_turning_when_raw_motion_stops_after_the_warp() {
        for mut os in [FakeOs::x11(), FakeOs::windows()] {
            let motions = drag(&mut os, 12, |frame| frame < 3);
            assert_eq!(motions, vec![STEP; 12], "locks: {}", os.locks);
        }
        // Raw motion that never stops is read alone, never with the cursor's movement.
        let mut os = FakeOs::x11();
        assert_eq!(drag(&mut os, 6, |_| true), vec![STEP; 6]);
    }

    /// Issue: a touchpad hid the cursor on the right press and nothing turned. A device that sends cursor movement
    /// and no raw motion turns the camera for the whole hold.
    #[test]
    fn plat_022_right_drag_hold_turns_a_touchpad_without_raw_motion() {
        for mut os in [FakeOs::x11(), FakeOs::windows()] {
            let motions = drag(&mut os, 12, |_| false);
            assert_eq!(motions, vec![STEP; 12], "locks: {}", os.locks);
        }
    }

    #[test]
    fn plat_022_hold_plans_keep_a_moving_cursor_on_every_backend() {
        use CursorMotionSource::{Position, Relative};
        let plan = |grab, source, recenter| HoldPlan {
            grab,
            source,
            recenter,
        };
        // Wayland with relative pointer motion: locked, reading the accelerated relative stream.
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            assert_eq!(
                plan_hold(motion, Some(true), HiddenGrab::Moves),
                plan(CursorGrab::Locked, Relative, false)
            );
        }
        // X11: raw drags hold at the press position; cursor drags confine and recentre.
        assert_eq!(
            plan_hold(DragMotion::Raw, None, HiddenGrab::Moves),
            plan(CursorGrab::Locked, Position, false)
        );
        assert_eq!(
            plan_hold(DragMotion::Cursor, None, HiddenGrab::Moves),
            plan(CursorGrab::Confined, Position, true)
        );
        // Windows: no grab, so the hidden cursor still moves, recentred each frame.
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            assert_eq!(
                plan_hold(motion, None, HiddenGrab::Pinned),
                plan(CursorGrab::None, Position, true)
            );
        }
        assert_eq!(HiddenGrab::NATIVE == HiddenGrab::Pinned, cfg!(windows));
    }

    /// Moves the device by one [`STEP`] and says whether the cursor followed.
    fn cursor_follows(os: &mut FakeOs) -> bool {
        let from = os.cursor;
        os.device_moves(STEP)
            == Some(CursorPosition {
                x: from.x + STEP[0],
                y: from.y + STEP[1],
            })
    }

    /// Q-1725: with the window confined, an image cursor from content hid the OS cursor and Windows froze it at the
    /// window centre. A hidden cursor is not grabbed there, whichever comes first, and focus does not grab it again.
    #[test]
    fn plat_023_q1725_confined_windows_cursor_hidden_for_a_content_cursor_is_not_grabbed_and_moves() {
        // Confined, then hidden.
        let mut os = FakeOs::windows();
        let mut holder = CursorHolder::new(os.hidden_grab);
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true),
            CursorGrab::Confined
        );
        assert_eq!(os.grab, CursorGrab::Confined);
        holder.set_cursor_visible(&mut os, false, true);
        assert!(!os.visible);
        assert_eq!(os.grab, CursorGrab::None);
        assert_eq!(os.cursor, ANCHOR);
        assert!(cursor_follows(&mut os));

        // Confinement asked again while hidden, and focus regained, apply no grab.
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true),
            CursorGrab::None
        );
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, false),
            CursorGrab::None
        );
        assert_eq!(
            CursorHolder::apply_grab(&mut os, holder.free_grab()),
            CursorGrab::None
        );
        assert_eq!(os.grab, CursorGrab::None);
        assert!(cursor_follows(&mut os));
        assert!(!os.was_pinned);

        // Hidden, then confined.
        let mut os = FakeOs::windows();
        let mut holder = CursorHolder::new(os.hidden_grab);
        holder.set_cursor_visible(&mut os, false, true);
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true),
            CursorGrab::None
        );
        assert_eq!(os.grab, CursorGrab::None);
        assert!(cursor_follows(&mut os));
        assert!(!os.was_pinned);
    }

    /// Q-1725: once the OS cursor shows again, the wanted confinement returns, without a moment of pinning that
    /// would clip the cursor to the window centre.
    #[test]
    fn plat_023_q1725_showing_the_os_cursor_again_restores_confinement() {
        let mut os = FakeOs::windows();
        let mut holder = CursorHolder::new(os.hidden_grab);
        holder.set_wanted_grab(&mut os, CursorGrab::Confined, true);
        holder.set_cursor_visible(&mut os, false, true);
        assert!(cursor_follows(&mut os));
        let shown_at = os.cursor;
        holder.set_cursor_visible(&mut os, true, true);
        assert!(os.visible);
        assert_eq!(os.grab, CursorGrab::Confined);
        assert_eq!(os.cursor, shown_at);
        assert!(!os.was_pinned);
        // Confined again: the device cannot take the cursor out of the window.
        assert!(cursor_follows(&mut os));
        os.cursor = CursorPosition { x: 799.0, y: 300.0 };
        assert_eq!(os.device_moves([10.0, 0.0]), None);

        // Shown while unfocused, the grab waits for focus, which applies it.
        let mut os = FakeOs::windows();
        let mut holder = CursorHolder::new(os.hidden_grab);
        holder.set_wanted_grab(&mut os, CursorGrab::Confined, true);
        holder.set_cursor_visible(&mut os, false, true);
        let _ = os.try_grab(CursorGrab::None);
        holder.set_cursor_visible(&mut os, true, false);
        assert_eq!(os.grab, CursorGrab::None);
        assert_eq!(
            CursorHolder::apply_grab(&mut os, holder.free_grab()),
            CursorGrab::Confined
        );
        assert!(os.visible);
        assert!(!os.was_pinned);
    }

    /// Q-1725: a backend whose confinement does not pin a hidden cursor keeps confining it.
    #[test]
    fn plat_023_q1725_x11_keeps_confining_a_hidden_cursor() {
        let mut os = FakeOs::x11();
        let mut holder = CursorHolder::new(os.hidden_grab);
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true),
            CursorGrab::Confined
        );
        holder.set_cursor_visible(&mut os, false, true);
        assert!(!os.visible);
        assert_eq!(os.grab, CursorGrab::Confined);
        assert_eq!(holder.free_grab(), CursorGrab::Confined);
        assert!(cursor_follows(&mut os));
        assert_eq!(
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true),
            CursorGrab::Confined
        );
        holder.set_cursor_visible(&mut os, true, true);
        assert!(os.visible);
        assert_eq!(os.grab, CursorGrab::Confined);
        assert!(cursor_follows(&mut os));
    }

    /// Q-1725: on Windows a right drag that starts and ends while confinement is wanted never pins the cursor, with
    /// a content cursor hiding the OS cursor or with the OS cursor shown. On release the cursor is back at the press
    /// position, confined only if the OS cursor shows.
    #[test]
    fn plat_023_q1725_windows_right_drag_with_a_hidden_content_cursor_never_pins() {
        for visible in [false, true] {
            let mut os = FakeOs::windows();
            let mut holder = CursorHolder::new(os.hidden_grab);
            holder.set_wanted_grab(&mut os, CursorGrab::Confined, true);
            holder.set_cursor_visible(&mut os, visible, true);
            let motions = drag_with(&mut os, &mut holder, 8, |frame| frame < 2);
            assert_eq!(motions, vec![STEP; 8], "visible: {visible}");
            assert!(!os.was_pinned, "visible: {visible}");
            assert_eq!(os.visible, visible);
            assert_eq!(os.cursor, ANCHOR);
            let confined = if visible {
                CursorGrab::Confined
            } else {
                CursorGrab::None
            };
            assert_eq!(os.grab, confined, "visible: {visible}");
            assert_eq!(holder.free_grab(), confined);
            assert!(cursor_follows(&mut os));
        }
    }

    /// The primary screen, and the whole desktop of two such screens side by side.
    const PRIMARY: ScreenSize = ScreenSize {
        width: 1600,
        height: 1200,
    };
    const DESKTOP: ScreenSize = ScreenSize {
        width: 3200,
        height: 1200,
    };
    const TABLET: u64 = 11;
    /// Where 30000 of 65535 lies on the primary screen: the press point of the drags below. The window sits at the
    /// screen's top-left corner, so screen and window pixels agree.
    const NEAR_30000: CursorPosition = CursorPosition {
        x: 30000.0 / NORMALISED_MAX * 1600.0,
        y: 30000.0 / NORMALISED_MAX * 1200.0,
    };

    /// One frame of a drag: where a device that reports positions says the pointer is (screen pixels, sent rounded
    /// to 0 to 65535), and the motion a relative mouse sends.
    #[derive(Debug, Clone, Copy, Default)]
    struct Frame {
        position: Option<CursorPosition>,
        relative: Option<[f64; 2]>,
    }

    fn at(x: f64, y: f64) -> Frame {
        Frame {
            position: Some(CursorPosition { x, y }),
            relative: None,
        }
    }

    /// `NEAR_30000` moved by `steps` [`STEP`]s.
    fn stepped(steps: f64) -> Frame {
        at(NEAR_30000.x + steps * STEP[0], NEAR_30000.y + steps * STEP[1])
    }

    fn normalised(position: CursorPosition, size: ScreenSize) -> (i32, i32) {
        #[allow(clippy::cast_possible_truncation)]
        let unit = |pixels: f64, side: u32| (pixels / f64::from(side) * NORMALISED_MAX).round() as i32;
        (unit(position.x, size.width), unit(position.y, size.height))
    }

    /// Replays a right drag on Windows with the window library and its message hook as the runner sees them, each
    /// frame read the way the client reads it (PLAT-022, INP-111). A device that reports positions puts the OS cursor
    /// where it says, wherever the hold moved it; a relative mouse moves the cursor by its motion. The drag presses
    /// at `NEAR_30000` in the first frame, and the client holds the cursor from the first frame that turns the view.
    /// Returns each frame's drag motion.
    fn windows_drag(motion: DragMotion, virtual_desktop: bool, frames: &[Frame]) -> Vec<[f64; 2]> {
        let mut os = FakeOs::windows();
        os.cursor = NEAR_30000;
        let mut holder = CursorHolder::new(os.hidden_grab);
        let mut reports = PositionReports::default();
        let mut translator = InputTranslator::default();
        let mut events = Vec::new();
        moved(&mut translator, NEAR_30000, &mut events);
        let size = if virtual_desktop { DESKTOP } else { PRIMARY };
        let mut app_cursor = NEAR_30000;
        let mut holding = false;
        let mut motions = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            let press = index == 0;
            if press {
                right(&mut translator, we::ElementState::Pressed, &mut events);
            }
            if let Some(echo) = os.echo.take() {
                moved(&mut translator, echo, &mut events);
            }
            if let Some(delta) = frame.relative {
                reports.next_message();
                let delta = (delta[0], delta[1]);
                reports.device_event(
                    &mut translator,
                    &we::DeviceEvent::MouseMotion { delta },
                    &mut events,
                );
                if let Some(position) = os.device_moves([delta.0, delta.1]) {
                    moved(&mut translator, position, &mut events);
                }
            }
            if let Some(position) = frame.position {
                // The hook reads the report; `winit` then sends its 0 to 65535 pair as motion.
                let (x, y) = normalised(position, size);
                reports.next_message();
                let report = DevicePosition::Normalised {
                    x,
                    y,
                    primary: PRIMARY,
                    desktop: DESKTOP,
                    virtual_desktop,
                };
                reports.position(TABLET, report, (x, y));
                let delta = (f64::from(x), f64::from(y));
                reports.device_event(
                    &mut translator,
                    &we::DeviceEvent::MouseMotion { delta },
                    &mut events,
                );
                os.cursor = report.to_pixels().map(|[x, y]| CursorPosition { x, y }).unwrap();
                moved(&mut translator, os.cursor, &mut events);
            }

            // The client's reading (`routing.rs`): raw motion, else the cursor's movement, replaced by the
            // platform's held motion except on a press frame that ends a hold.
            let mut raw_sum = None;
            let mut cursor_delta = [0.0; 2];
            for event in events.drain(..) {
                match event {
                    InputEvent::RawMotion { dx, dy } => {
                        let sum = raw_sum.get_or_insert([0.0; 2]);
                        sum[0] += dx;
                        sum[1] += dy;
                    }
                    InputEvent::CursorMoved(position) => {
                        cursor_delta[0] += position.x - app_cursor.x;
                        cursor_delta[1] += position.y - app_cursor.y;
                        app_cursor = position;
                    }
                    _ => {}
                }
            }
            let read = |delta| match motion {
                DragMotion::Raw => raw_drag_motion(raw_sum, delta),
                DragMotion::Cursor => delta,
            };
            let drag = match translator.take_held_cursor_motion() {
                Some(held) if !press || !holding => read(held),
                _ => read(cursor_delta),
            };
            motions.push(drag);
            holding |= drag != [0.0; 2];
            let request = HoldRequest {
                position: holding.then_some(NEAR_30000),
                motion,
                relative: None,
                size: SIZE,
            };
            holder.hold(&mut os, &mut translator, &mut events, request);
            assert_eq!(os.visible, !holding);
        }

        right(&mut translator, we::ElementState::Released, &mut events);
        let release = HoldRequest {
            position: None,
            motion,
            relative: None,
            size: SIZE,
        };
        holder.hold(&mut os, &mut translator, &mut events, release);
        assert!(os.visible);
        assert_eq!(translator.cursor_position(), NEAR_30000);
        motions
    }

    fn assert_near(motions: &[[f64; 2]], expected: &[[f64; 2]], context: &str) {
        assert_eq!(motions.len(), expected.len(), "{context}");
        for (frame, (got, want)) in motions.iter().zip(expected).enumerate() {
            let near = (got[0] - want[0]).abs() < 0.05 && (got[1] - want[1]).abs() < 0.05;
            assert!(near, "{context}, frame {frame}: {got:?}, expected {want:?}");
        }
    }

    /// Issue #64: a right drag over a remote desktop session or with a tablet spun the view, because each position
    /// (near 30000 of 65535) arrived as motion, and the hold's moves back to the window centre counted the distance
    /// to the device's next position again. Positions that move by a few pixels turn the view by those pixels, in
    /// both kinds, held or not (Q-2296).
    #[test]
    fn plat_022_q2296_windows_drag_by_positions_turns_by_the_pixels_they_move() {
        let mut frames = vec![stepped(0.0)];
        frames.extend((1..=8).map(|step| stepped(f64::from(step))));
        let mut expected = vec![[0.0; 2]];
        expected.extend([STEP; 8]);
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            let motions = windows_drag(motion, false, &frames);
            assert_near(&motions, &expected, &format!("{motion:?}"));
        }
    }

    /// Q-2296: the first position of a drag only sets the start, though the cursor jumps to it: in the press frame,
    /// or in a later one, and in both kinds. A drag starts again from its own first position.
    #[test]
    fn plat_022_q2296_windows_first_position_of_a_drag_turns_nothing() {
        let pen_down = at(NEAR_30000.x + 40.0, NEAR_30000.y - 30.0);
        let moved_on = at(
            pen_down.position.unwrap().x + 6.0,
            pen_down.position.unwrap().y - 2.0,
        );
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            let in_press_frame = windows_drag(motion, false, &[pen_down, moved_on]);
            assert_near(
                &in_press_frame,
                &[[0.0; 2], STEP],
                &format!("{motion:?}, press frame"),
            );
            let later = windows_drag(motion, false, &[Frame::default(), pen_down, moved_on]);
            assert_near(
                &later,
                &[[0.0; 2], [0.0; 2], STEP],
                &format!("{motion:?}, later frame"),
            );
        }
    }

    /// Q-2296: a relative mouse beside a device that reports positions reads as before: its raw motion passes on
    /// unchanged within the same drag, and a drag by the mouse alone reads raw motion, or the cursor's movement in a
    /// frame without it, as for any mouse.
    #[test]
    fn plat_022_q2296_windows_relative_mouse_beside_positions_reads_as_before() {
        let both = |steps: f64| Frame {
            relative: Some([1.0, 1.0]),
            ..stepped(steps)
        };
        let frames = [both(0.0), both(1.0), both(2.0)];
        let motions = windows_drag(DragMotion::Raw, false, &frames);
        assert_near(&motions, &[[1.0, 1.0], [7.0, -1.0], [7.0, -1.0]], "raw");

        let mouse = Frame {
            position: None,
            relative: Some(STEP),
        };
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            let motions = windows_drag(motion, false, &[mouse; 6]);
            assert_eq!(motions, vec![STEP; 6], "{motion:?}");
        }
    }

    /// Q-2296: a report that spans the whole desktop scales by the whole desktop's size, not the primary screen's.
    #[test]
    fn plat_022_q2296_windows_virtual_desktop_positions_scale_by_the_whole_desktop() {
        // Positions sent as 0 to 65535 across the whole desktop, twice as wide as the primary screen.
        let frames: Vec<Frame> = (0..4).map(|step| stepped(f64::from(step))).collect();
        for motion in [DragMotion::Raw, DragMotion::Cursor] {
            let motions = windows_drag(motion, true, &frames);
            assert_near(&motions, &[[0.0; 2], STEP, STEP, STEP], &format!("{motion:?}"));
        }
    }
}
