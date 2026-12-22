//! Optional trusted input-method connection. Ordinary Wayland clients receive
//! text-input-v3, never the input-method or virtual-keyboard privileges.
use smithay::{
    desktop::{utils::bbox_from_surface_tree, PopupKind, PopupManager},
    reexports::{
        wayland_protocols_misc::zwp_virtual_keyboard_v1::server::{
            zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
            zwp_virtual_keyboard_v1::{Request, ZwpVirtualKeyboardV1},
        },
        wayland_server::{
            protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
        },
    },
    utils::{Logical, Rectangle},
    wayland::{
        input_method::{
            InputMethodHandler, InputMethodManagerState, InputMethodSeat, PopupSurface,
        },
        text_input::{TextInputManagerState, TextInputSeat},
        virtual_keyboard::{
            VirtualKeyboardManagerGlobalData, VirtualKeyboardManagerState, VirtualKeyboardUserData,
        },
    },
};

use crate::{state::ClientState, ViWm};

fn trusted(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_some_and(|data| data.input_method)
}

impl ViWm {
    pub(crate) fn enable_ime(&mut self) {
        TextInputManagerState::new::<Self>(&self.display_handle);
        InputMethodManagerState::new::<Self, _>(&self.display_handle, trusted);
        VirtualKeyboardManagerState::new::<Self, _>(&self.display_handle, trusted);
        self.ime_enabled = true;
    }

    pub(crate) fn ime_has_grab(&self) -> bool {
        self.ime_enabled && self.popup_grab.is_none() && self.seat.input_method().keyboard_grabbed()
    }

    /// A late IME grab request must never see a lock key or its release.
    /// Clear the text-input target too, even if a locker binds text-input.
    pub(crate) fn isolate_ime_from_lock(&mut self) {
        if !self.ime_enabled || !self.desktop_hidden {
            return;
        }
        let keyboard = self.seat.get_keyboard().expect("keyboard");
        if keyboard.is_grabbed() {
            keyboard.unset_grab(self);
        }
        let text_input = self.seat.text_input();
        if text_input.focus().is_some() {
            text_input.leave();
            text_input.set_focus(None);
        }
    }

    // The popup location is relative to the app's root surface. Put the
    // candidate list below the text cursor, or above it near the bottom edge.
    pub(crate) fn place_ime_popup(&self, popup: &PopupSurface) {
        let Some(parent) = popup.get_parent() else {
            return;
        };
        let Some((tab, window)) = self.window_on_tab(&parent.surface) else {
            return;
        };
        if tab != self.active_tab {
            return;
        }
        let Some(location) = self.space.element_location(window) else {
            return;
        };
        let Some(output) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let origin = location - window.geometry().loc;
        let bounds = Rectangle::new(output.loc - origin, output.size);
        let cursor = popup.text_input_rectangle();
        let bbox = bbox_from_surface_tree(popup.wl_surface(), (0, 0));
        let right = bounds.loc.x + bounds.size.w;
        let bottom = bounds.loc.y + bounds.size.h;
        let x = cursor
            .loc
            .x
            .clamp(bounds.loc.x, (right - bbox.size.w).max(bounds.loc.x));
        let below = cursor.loc.y + cursor.size.h;
        let y = if below + bbox.size.h <= bottom {
            below
        } else {
            cursor.loc.y - bbox.size.h
        }
        .clamp(bounds.loc.y, (bottom - bbox.size.h).max(bounds.loc.y));
        popup.set_location((x - bbox.loc.x, y - bbox.loc.y).into());
    }
}

impl InputMethodHandler for ViWm {
    fn new_popup(&mut self, popup: PopupSurface) {
        self.place_ime_popup(&popup);
        if let Err(error) = self.popups.track_popup(PopupKind::from(popup)) {
            eprintln!("Could not track IME popup: {error}");
        }
    }

    fn dismiss_popup(&mut self, popup: PopupSurface) {
        if let Some(parent) = popup.get_parent().map(|parent| parent.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(popup));
        }
    }

    fn popup_repositioned(&mut self, popup: PopupSurface) {
        self.place_ime_popup(&popup);
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.window_on_tab(parent)
            .map(|(_, window)| window.geometry())
            .unwrap_or_default()
    }
}

smithay::delegate_text_input_manager!(ViWm);
smithay::delegate_input_method_manager!(ViWm);
smithay::reexports::wayland_server::delegate_global_dispatch!(ViWm: [ZwpVirtualKeyboardManagerV1: VirtualKeyboardManagerGlobalData] => VirtualKeyboardManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ZwpVirtualKeyboardManagerV1: ()] => VirtualKeyboardManagerState);

// Smithay 0.7's virtual-keyboard handler sends input directly to the focused
// Wayland client, bypassing viwm's physical input filter. Gate these requests
// before delegating, especially when a locker holds the seat.
impl Dispatch<ZwpVirtualKeyboardV1, VirtualKeyboardUserData<Self>> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpVirtualKeyboardV1,
        request: Request,
        data: &VirtualKeyboardUserData<Self>,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if (state.desktop_hidden || !state.idle_output_active)
            && matches!(request, Request::Key { .. } | Request::Modifiers { .. })
        {
            return;
        }
        <VirtualKeyboardManagerState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}
