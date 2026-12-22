//! Optional trusted input-method connection. Ordinary Wayland clients receive
//! text-input-v3, never the input-method or virtual-keyboard privileges.
use smithay::{
    desktop::{utils::bbox_from_surface_tree, PopupKind, PopupManager},
    reexports::{
        wayland_protocols::wp::text_input::zv3::server::{
            zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
            zwp_text_input_v3::{self, ZwpTextInputV3},
        },
        wayland_protocols_misc::zwp_input_method_v2::server::{
            zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2,
            zwp_input_method_manager_v2::{self, ZwpInputMethodManagerV2},
            zwp_input_method_v2::{self, ZwpInputMethodV2},
            zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2,
        },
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
            InputMethodHandler, InputMethodKeyboardUserData, InputMethodManagerGlobalData,
            InputMethodManagerState, InputMethodPopupSurfaceUserData, InputMethodSeat,
            InputMethodUserData, PopupSurface,
        },
        text_input::{TextInputManagerState, TextInputSeat, TextInputUserData},
        virtual_keyboard::{
            VirtualKeyboardManagerGlobalData, VirtualKeyboardManagerState, VirtualKeyboardUserData,
        },
    },
};

use crate::{state::ClientState, ViWm};
use smithay::reexports::wayland_server::{backend::ClientId, Resource};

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
        self.ime_serial.invalidate();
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
        let right = bounds.loc.x.saturating_add(bounds.size.w);
        let bottom = bounds.loc.y.saturating_add(bounds.size.h);
        let x = cursor.loc.x.clamp(
            bounds.loc.x,
            right.saturating_sub(bbox.size.w).max(bounds.loc.x),
        );
        let below = cursor.loc.y.saturating_add(cursor.size.h);
        let y = if below.saturating_add(bbox.size.h) <= bottom {
            below
        } else {
            cursor.loc.y.saturating_sub(bbox.size.h)
        }
        .clamp(
            bounds.loc.y,
            bottom.saturating_sub(bbox.size.h).max(bounds.loc.y),
        );
        popup.set_location((x.saturating_sub(bbox.loc.x), y.saturating_sub(bbox.loc.y)).into());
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

smithay::reexports::wayland_server::delegate_global_dispatch!(ViWm: [ZwpTextInputManagerV3: ()] => TextInputManagerState);
smithay::reexports::wayland_server::delegate_global_dispatch!(ViWm: [ZwpInputMethodManagerV2: InputMethodManagerGlobalData] => InputMethodManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ZwpInputMethodKeyboardGrabV2: InputMethodKeyboardUserData<Self>] => InputMethodManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ZwpInputPopupSurfaceV2: InputMethodPopupSurfaceUserData] => InputMethodManagerState);

impl Dispatch<ZwpInputMethodManagerV2, ()> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpInputMethodManagerV2,
        request: zwp_input_method_manager_v2::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(
            request,
            zwp_input_method_manager_v2::Request::GetInputMethod { .. }
        ) {
            if state.ime_serial.live {
                resource.post_error(0u32, "One input method per seat");
                return;
            }
            let focus = state
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.current_focus());
            state.ime_serial.started(focus);
        }
        <InputMethodManagerState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(
            request,
            zwp_text_input_manager_v3::Request::GetTextInput { .. }
        ) {
            *state.ime_serial.clients.entry(client.id()).or_default() += 1;
        }
        <TextInputManagerState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}

impl Dispatch<ZwpTextInputV3, TextInputUserData> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        data: &TextInputUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(&request,
            zwp_text_input_v3::Request::SetContentType { hint, purpose }
                if hint.into_result().is_err() || purpose.into_result().is_err())
            || matches!(&request,
                zwp_text_input_v3::Request::SetTextChangeCause { cause } if cause.into_result().is_err())
        {
            return;
        }
        state.sync_ime_focus();
        let id = resource.id();
        let matching = state
            .seat
            .text_input()
            .focus()
            .is_some_and(|surface| surface.id().same_client_as(&id));
        if state.ime_serial.live && matching {
            match &request {
                zwp_text_input_v3::Request::Enable => {
                    state.ime_serial.pending_enable.insert(id.clone(), true);
                }
                zwp_text_input_v3::Request::Disable => {
                    state.ime_serial.pending_enable.insert(id.clone(), false);
                }
                zwp_text_input_v3::Request::Commit => {
                    let active = state.active_text_input_id();
                    let enabled = state.ime_serial.pending_enable.remove(&id);
                    if active.as_ref().is_none_or(|active| active == &id) {
                        state
                            .ime_serial
                            .text_commit(enabled, active.as_ref() == Some(&id));
                    }
                }
                _ => {}
            }
        }
        <TextInputManagerState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }

    fn destroyed(
        state: &mut Self,
        client: ClientId,
        resource: &ZwpTextInputV3,
        data: &TextInputUserData,
    ) {
        state.sync_ime_focus();
        let id = resource.id();
        let focused = state
            .seat
            .text_input()
            .focus()
            .map(|surface| surface.id().same_client_as(&id))
            .unwrap_or(true);
        if state.active_text_input_id().as_ref() == Some(&id) {
            state.ime_serial.invalidate();
        }
        state.ime_serial.pending_enable.remove(&id);
        let last = if let Some(count) = state.ime_serial.clients.get_mut(&client) {
            *count = count.saturating_sub(1);
            *count == 0
        } else {
            true
        };
        if last {
            state.ime_serial.clients.remove(&client);
            if focused {
                state.ime_serial.advance();
                state.ime_serial.invalidate();
            }
        }
        <TextInputManagerState as Dispatch<_, _, Self>>::destroyed(state, client, resource, data);
    }
}

impl Dispatch<ZwpInputMethodV2, InputMethodUserData<Self>> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpInputMethodV2,
        request: zwp_input_method_v2::Request,
        data: &InputMethodUserData<Self>,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        state.sync_ime_focus();
        match request {
            zwp_input_method_v2::Request::CommitString { text } => {
                state.ime_serial.batch.commit = Some(text);
            }
            zwp_input_method_v2::Request::SetPreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                state.ime_serial.batch.preedit = Some((text, cursor_begin, cursor_end));
            }
            zwp_input_method_v2::Request::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                state.ime_serial.batch.delete = Some((before_length, after_length));
            }
            zwp_input_method_v2::Request::Commit { serial } => {
                let mut batch = std::mem::take(&mut state.ime_serial.batch);
                if !state.desktop_hidden
                    && state.idle_output_active
                    && state.ime_serial.accepts(serial)
                {
                    // Buffer until Commit validates the activation; the
                    // previous focus's pending string may never reach a new
                    // application. A cursor-only update can advance the IME
                    // serial, but it must not lose a valid current commit.
                    let handle = state.seat.text_input();
                    handle.with_active_text_input(|input, _| {
                        if let Some((before, after)) = batch.delete.take() {
                            input.delete_surrounding_text(before, after);
                        }
                        if let Some(text) = batch.commit.take() {
                            input.commit_string(Some(text));
                        }
                        if let Some((text, begin, end)) = batch.preedit.take() {
                            input.preedit_string(Some(text), begin, end);
                        }
                    });
                    handle.done(false);
                }
            }
            other => {
                <InputMethodManagerState as Dispatch<_, _, Self>>::request(
                    state, client, resource, other, data, display, data_init,
                );
                state.isolate_ime_from_lock();
            }
        }
    }

    fn destroyed(
        state: &mut Self,
        client: ClientId,
        resource: &ZwpInputMethodV2,
        data: &InputMethodUserData<Self>,
    ) {
        state.ime_serial.stopped();
        <InputMethodManagerState as Dispatch<_, _, Self>>::destroyed(state, client, resource, data);
    }
}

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
