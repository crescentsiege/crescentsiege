use winit::event_loop::EventLoop;

#[cfg(target_os = "linux")]
pub(super) fn log_backend<T: 'static>(event_loop: &EventLoop<T>) {
    use winit::platform::wayland::EventLoopExtWayland;

    if event_loop.is_wayland() {
        tracing::info!(
            backend = "Wayland",
            xwayland = "no",
            "launcher display backend selected"
        );
    } else {
        tracing::info!(backend = "X11", "launcher display backend selected");
        match xwayland_detection() {
            Ok(Some(source)) => tracing::info!(xwayland = "yes", source, "launcher X11 display server"),
            Ok(None) => tracing::info!(xwayland = "no", "launcher X11 display server"),
            Err(error) => {
                tracing::warn!(xwayland = "unknown", %error, "could not identify launcher X11 display server")
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn xwayland_detection() -> Result<Option<&'static str>, Box<dyn std::error::Error>> {
    use x11rb::protocol::{xinput, xproto::ConnectionExt};

    let (connection, _) = x11rb::connect(None)?;
    if connection.query_extension(b"XWAYLAND")?.reply()?.present {
        return Ok(Some("XWAYLAND extension"));
    }
    // Older Xwayland servers expose this name on their virtual input devices.
    if connection.query_extension(b"XInputExtension")?.reply()?.present {
        let devices = xinput::xi_query_device(&connection, xinput::Device::ALL)?.reply()?;
        if devices
            .infos
            .iter()
            .any(|device| device.name.starts_with(b"xwayland-"))
        {
            return Ok(Some("XInput device"));
        }
    }
    Ok(None)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn log_backend<T: 'static>(_: &EventLoop<T>) {
    let backend = if cfg!(windows) {
        "Win32"
    } else if cfg!(target_os = "macos") {
        "AppKit"
    } else {
        std::env::consts::OS
    };
    tracing::info!(backend, "launcher display backend selected");
}
