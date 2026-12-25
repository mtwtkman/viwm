pub(crate) mod activation;
mod compositor;
mod data_control;
pub(crate) mod dmabuf;
mod idle_inhibit;
mod ime;
pub(crate) mod ime_serial;
pub(crate) mod launcher;
pub(crate) mod output_control;
pub(crate) mod session_lock;
mod xdg_shell;

use crate::ViWm;

//
// Wl Seat
//

use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
    ServerDndGrabHandler,
};
use smithay::wayland::selection::primary_selection::{
    set_primary_focus, PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::{delegate_data_device, delegate_output, delegate_seat};

impl SeatHandler for ViWm {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<ViWm> {
        &mut self.seat_state
    }

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.update_cursor_image(image);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        if self.ime_enabled {
            if let Some(surface) = focused {
                self.ime_serial.entered(surface);
            }
        }
        self.focus_prefix_started = None;
        self.last_directional_focus = None;
        self.refresh_focused_title(focused);
        let dh = &self.display_handle;
        let client = focused
            .filter(|_| !self.desktop_hidden)
            .and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }
}

delegate_seat!(ViWm);

//
// Wl Data Device
//

impl SelectionHandler for ViWm {
    type SelectionUserData = u64;

    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        seat: Seat<Self>,
    ) {
        if target == SelectionTarget::Clipboard {
            self.track_clipboard(source, &seat);
        }
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        generation: &u64,
    ) {
        if target == SelectionTarget::Clipboard {
            self.paste_retained_clipboard(&mime, fd, *generation);
        }
    }
}

impl DataDeviceHandler for ViWm {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for ViWm {}
impl ServerDndGrabHandler for ViWm {}

delegate_data_device!(ViWm);

impl PrimarySelectionHandler for ViWm {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

smithay::delegate_primary_selection!(ViWm);

//
// Wl Output & Xdg Output
//

impl OutputHandler for ViWm {}
delegate_output!(ViWm);

impl smithay::wayland::idle_notify::IdleNotifierHandler for ViWm {
    fn idle_notifier_state(
        &mut self,
    ) -> &mut smithay::wayland::idle_notify::IdleNotifierState<Self> {
        &mut self.idle_notifier
    }
}

smithay::delegate_idle_notify!(ViWm);
