//! The Windows message hook that reads raw mouse reports before `winit` does (PLAT-022, Q-2296).
//!
//! `winit` calls the hook for each message it takes off the thread's queue, just before it dispatches it, `WM_INPUT`
//! included; the hook returns `false`, so `winit` goes on as before. The report's handle stays valid until the message
//! is handled, so the hook and `winit` both read it.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use windows_sys::Win32::UI::Input::{
    GetRawInputData, MOUSE_MOVE_ABSOLUTE, MOUSE_VIRTUAL_DESKTOP, RAWINPUT, RAWINPUTHEADER, RID_INPUT,
    RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, WM_INPUT,
};
use winit::event_loop::EventLoopBuilder;
use winit::platform::windows::EventLoopBuilderExtWindows;

use super::PositionReports;
use crate::input::{DevicePosition, ScreenSize};

/// Installs the hook on the event loop being built; it hands what it reads to `reports`.
pub(crate) fn install(builder: &mut EventLoopBuilder<()>, reports: Rc<RefCell<PositionReports>>) {
    builder.with_msg_hook(move |msg: *const c_void| {
        if msg.is_null() {
            return false;
        }
        // SAFETY: `winit` passes a pointer to the `MSG` it just took off the queue, alive for the call.
        let msg = unsafe { &*msg.cast::<MSG>() };
        // The runner never holds the reports while `winit` takes messages; if it ever did, skip this message.
        let Ok(mut reports) = reports.try_borrow_mut() else {
            return false;
        };
        reports.next_message();
        if msg.message == WM_INPUT
            && let Some((device, position, motion)) = read_position(msg.lParam)
        {
            reports.position(device, position, motion);
        }
        false
    });
}

/// The report behind a `WM_INPUT` message, if it is a mouse report that holds a position: the device, the position,
/// and the pair `winit` will send as motion for it (the report's `lLastX`, `lLastY`).
fn read_position(lparam: isize) -> Option<(u64, DevicePosition, (i32, i32))> {
    let mut data = RAWINPUT::default();
    let mut size = u32::try_from(size_of::<RAWINPUT>()).ok()?;
    let header = u32::try_from(size_of::<RAWINPUTHEADER>()).ok()?;
    // SAFETY: a `WM_INPUT` message's `lParam` is its report's handle, valid until the message is handled; `data` is
    // writable storage of `size` bytes.
    let read = unsafe {
        GetRawInputData(
            std::ptr::with_exposed_provenance_mut(lparam.cast_unsigned()),
            RID_INPUT,
            (&raw mut data).cast(),
            &raw mut size,
            header,
        )
    };
    if read == 0 || read == u32::MAX || data.header.dwType != RIM_TYPEMOUSE {
        return None;
    }
    // SAFETY: a mouse report fills the union's mouse member.
    let mouse = unsafe { data.data.mouse };
    if mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0 {
        return None;
    }
    let position = DevicePosition::Normalised {
        x: mouse.lLastX,
        y: mouse.lLastY,
        primary: screen(SM_CXSCREEN, SM_CYSCREEN),
        desktop: screen(SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN),
        virtual_desktop: mouse.usFlags & MOUSE_VIRTUAL_DESKTOP != 0,
    };
    let device = u64::try_from(data.header.hDevice.addr()).unwrap_or(u64::MAX);
    Some((device, position, (mouse.lLastX, mouse.lLastY)))
}

/// A size from two system metrics, in physical pixels (`winit` makes the process aware of the screen's scale).
fn screen(width: i32, height: i32) -> ScreenSize {
    // SAFETY: `GetSystemMetrics` takes any index and returns 0 for one it does not know.
    let metric = |index| u32::try_from(unsafe { GetSystemMetrics(index) }).unwrap_or(0);
    ScreenSize {
        width: metric(width),
        height: metric(height),
    }
}
