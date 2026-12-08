//! Native work areas. Wayland does not publish a usable desktop rectangle to ordinary clients.

use super::{MonitorInfo, PixelRect};
use winit::monitor::MonitorHandle;

pub(super) fn enrich(
    event_loop: &winit::event_loop::ActiveEventLoop,
    handles: &[MonitorHandle],
    monitors: &mut [MonitorInfo],
) {
    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        use winit::platform::wayland::ActiveEventLoopExtWayland;
        if !event_loop.is_wayland()
            && let Some((area, root_depth, bits_per_pixel)) = x11()
        {
            for monitor in monitors {
                monitor.work_area = area.and_then(|area| intersection(area, monitor.usable_area()));
                // RandR modes use the X screen's visual depth. A 24-bit visual usually uses
                // 32 bits per pixel in the active pixmap format.
                for mode in &mut monitor.video_modes {
                    if mode.bit_depth == root_depth {
                        mode.bit_depth = bits_per_pixel;
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    for monitor in monitors {
        monitor.work_area = windows(monitor.position);
    }
    #[cfg(target_os = "macos")]
    macos(handles, monitors);
    let _ = (event_loop, handles);
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn x11() -> Option<(Option<PixelRect>, u16, u16)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let (conn, screen) = x11rb::connect(None).ok()?;
    let setup = conn.setup();
    let screen = setup.roots.get(screen)?;
    let depth = screen.root_depth;
    let bits = setup
        .pixmap_formats
        .iter()
        .find(|format| format.depth == depth)?
        .bits_per_pixel;
    let area = (|| {
        let atom = |name| {
            conn.intern_atom(true, name)
                .ok()?
                .reply()
                .ok()
                .map(|reply| reply.atom)
        };
        let desktop = conn
            .get_property(
                false,
                screen.root,
                atom(b"_NET_CURRENT_DESKTOP")?,
                AtomEnum::CARDINAL,
                0,
                1,
            )
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()?;
        let first = desktop.checked_mul(4)?;
        let property = conn
            .get_property(
                false,
                screen.root,
                atom(b"_NET_WORKAREA")?,
                AtomEnum::CARDINAL,
                first,
                4,
            )
            .ok()?
            .reply()
            .ok()?;
        let [x, y, width, height] = property.value32()?.collect::<Vec<_>>().try_into().ok()?;
        (width > 0 && height > 0).then_some(PixelRect {
            x: x as i32,
            y: y as i32,
            width,
            height,
        })
    })();
    Some((area, depth.into(), bits.into()))
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn intersection(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let bottom = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    let width = u32::try_from(right - i64::from(x)).ok()?;
    let height = u32::try_from(bottom - i64::from(y)).ok()?;
    (width > 0 && height > 0).then_some(PixelRect { x, y, width, height })
}

#[cfg(windows)]
fn windows((x, y): (i32, i32)) -> Option<PixelRect> {
    use winsafe::{HMONITOR, POINT, co::MONITOR};
    let info = HMONITOR::MonitorFromPoint(POINT { x, y }, MONITOR::DEFAULTTONULL)
        .GetMonitorInfo()
        .ok()?;
    let area = info.rcWork;
    Some(PixelRect {
        x: area.left,
        y: area.top,
        width: u32::try_from(area.right - area.left).ok()?,
        height: u32::try_from(area.bottom - area.top).ok()?,
    })
}

#[cfg(target_os = "macos")]
fn macos(handles: &[MonitorHandle], monitors: &mut [MonitorInfo]) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{NSNumber, ns_string};
    use winit::platform::macos::MonitorHandleExtMacOS;
    let Some(marker) = MainThreadMarker::new() else {
        return;
    };
    let screens = NSScreen::screens(marker);
    for screen in screens.iter() {
        let Some(number) = screen
            .deviceDescription()
            .objectForKey(ns_string!("NSScreenNumber"))
            .and_then(|value| value.downcast::<NSNumber>().ok())
        else {
            continue;
        };
        let Some(monitor) = handles
            .iter()
            .zip(monitors.iter_mut())
            .find_map(|(handle, monitor)| {
                (handle.native_id() == number.unsignedIntValue()).then_some(monitor)
            })
        else {
            continue;
        };
        let frame = screen.frame();
        let visible = screen.visibleFrame();
        let scale = monitor.scale_factor;
        monitor.work_area = Some(PixelRect {
            x: monitor
                .position
                .0
                .saturating_add(((visible.origin.x - frame.origin.x) * scale).round() as i32),
            y: monitor.position.1.saturating_add(
                ((frame.origin.y + frame.size.height - visible.origin.y - visible.size.height) * scale)
                    .round() as i32,
            ),
            width: (visible.size.width * scale).round() as u32,
            height: (visible.size.height * scale).round() as u32,
        });
    }
}
