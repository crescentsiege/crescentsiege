use std::collections::BTreeMap;

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::Backend,
    delegate_noop,
    protocol::{wl_pointer, wl_registry, wl_seat},
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
};
use winit::{
    event_loop::{ActiveEventLoop, OwnedDisplayHandle},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

pub(crate) struct RelativeCursor {
    queue: EventQueue<PointerState>,
    state: PointerState,
    _display: OwnedDisplayHandle,
}

impl RelativeCursor {
    pub(crate) fn new(event_loop: &ActiveEventLoop, window: &Window) -> Option<Self> {
        let display = event_loop.owned_display_handle();
        let RawDisplayHandle::Wayland(handle) = display.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(window) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the owned display handle keeps winit's display alive until after the guest
        // queue and its objects drop. Winit reads the socket, and we dispatch only our own queue.
        #[allow(unsafe_code)]
        let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        Some(Self {
            queue,
            state: PointerState {
                surface: window.surface.as_ptr() as usize,
                manager: None,
                seats: BTreeMap::new(),
                delta: [0.0; 2],
            },
            _display: display,
        })
    }

    pub(crate) fn available(&self) -> bool {
        self.state.seats.values().any(|seat| {
            seat.pointer
                .as_ref()
                .is_some_and(|pointer| pointer.relative.is_some())
        })
    }

    pub(crate) fn poll(&mut self) -> [f64; 2] {
        if let Err(error) = self.queue.dispatch_pending(&mut self.state) {
            tracing::debug!(%error, "Wayland relative pointer dispatch failed");
        }
        std::mem::take(&mut self.state.delta)
    }
}

struct PointerState {
    surface: usize,
    manager: Option<ZwpRelativePointerManagerV1>,
    seats: BTreeMap<u32, Seat>,
    delta: [f64; 2],
}

struct Seat {
    proxy: wl_seat::WlSeat,
    pointer: Option<Pointer>,
}

struct Pointer {
    proxy: wl_pointer::WlPointer,
    relative: Option<ZwpRelativePointerV1>,
    over_window: bool,
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.pointer = None;
        if self.proxy.version() >= 5 {
            self.proxy.release();
        }
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        if let Some(relative) = self.relative.take() {
            relative.destroy();
        }
        if self.proxy.version() >= 3 {
            self.proxy.release();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for PointerState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == wl_seat::WlSeat::interface().name => {
                let proxy = registry.bind(name, version.min(5), queue, name);
                state.seats.insert(name, Seat { proxy, pointer: None });
            }
            wl_registry::Event::Global { name, interface, .. }
                if interface == ZwpRelativePointerManagerV1::interface().name =>
            {
                let manager: ZwpRelativePointerManagerV1 = registry.bind(name, 1, queue, ());
                for (&seat_name, seat) in &mut state.seats {
                    if let Some(pointer) = &mut seat.pointer
                        && pointer.relative.is_none()
                    {
                        pointer.relative =
                            Some(manager.get_relative_pointer(&pointer.proxy, queue, seat_name));
                    }
                }
                state.manager = Some(manager);
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.remove(&name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, u32> for PointerState {
    fn event(
        state: &mut Self,
        proxy: &wl_seat::WlSeat,
        event: wl_seat::Event,
        name: &u32,
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: wayland_client::WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        let Some(seat) = state.seats.get_mut(name) else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Pointer) {
            if seat.pointer.is_none() {
                let proxy = proxy.get_pointer(queue, *name);
                let relative = state
                    .manager
                    .as_ref()
                    .map(|manager| manager.get_relative_pointer(&proxy, queue, *name));
                seat.pointer = Some(Pointer {
                    proxy,
                    relative,
                    over_window: false,
                });
            }
        } else {
            seat.pointer = None;
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, u32> for PointerState {
    fn event(
        state: &mut Self,
        proxy: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(pointer) = state.seats.get_mut(name).and_then(|seat| seat.pointer.as_mut()) else {
            return;
        };
        if pointer.proxy != *proxy {
            return;
        }
        match event {
            wl_pointer::Event::Enter { surface, .. } => {
                pointer.over_window = surface.id().as_ptr() as usize == state.surface;
            }
            wl_pointer::Event::Leave { .. } => pointer.over_window = false,
            _ => {}
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, u32> for PointerState {
    fn event(
        state: &mut Self,
        proxy: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event
            && state
                .seats
                .get(name)
                .and_then(|seat| seat.pointer.as_ref())
                .is_some_and(|pointer| pointer.over_window && pointer.relative.as_ref() == Some(proxy))
        {
            state.delta[0] += dx;
            state.delta[1] += dy;
        }
    }
}

delegate_noop!(PointerState: ignore ZwpRelativePointerManagerV1);
