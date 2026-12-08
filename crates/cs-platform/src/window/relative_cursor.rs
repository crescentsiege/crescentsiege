//! Wayland's accelerated relative pointer stream. Winit exposes only the unaccelerated deltas.

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
))]
#[path = "relative_cursor/wayland.rs"]
mod backend;

#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
mod backend {
    pub(crate) struct RelativeCursor;

    impl RelativeCursor {
        pub(crate) fn new(_: &winit::event_loop::ActiveEventLoop, _: &winit::window::Window) -> Option<Self> {
            None
        }

        pub(crate) fn available(&self) -> bool {
            false
        }

        pub(crate) fn poll(&mut self) -> [f64; 2] {
            [0.0; 2]
        }
    }
}

pub(crate) use backend::RelativeCursor;
