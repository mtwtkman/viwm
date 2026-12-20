//! Test-only nested lock protocol. X11 submission is not proof of native scanout.
use smithay::{
    backend::{
        input::KeyState,
        renderer::{
            element::{
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                Kind,
            },
            gles::GlesRenderer,
        },
    },
    input::keyboard::{FilterResult, Keycode},
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::{
            ext_session_lock_manager_v1::ExtSessionLockManagerV1,
            ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
            ext_session_lock_v1::{Error, ExtSessionLockV1, Request},
        },
        wayland_server::{
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
            Client, DataInit, Dispatch, DisplayHandle, Resource,
        },
    },
    utils::{Clock, Logical, Monotonic, Serial, Size, SERIAL_COUNTER},
    wayland::session_lock::{
        ExtLockSurfaceUserData, LockSurface, SessionLockHandler, SessionLockManagerGlobalData,
        SessionLockManagerState, SessionLockState, SessionLocker,
    },
};

use crate::ViWm;

#[derive(Default)]
pub(crate) struct NestedLock {
    manager: Option<SessionLockManagerState>,
    active: Option<ActiveLock>,
}

struct ActiveLock {
    resource: ExtSessionLockV1,
    confirmation: Option<SessionLocker>,
    surface: Option<LockSurface>,
    previous_focus: Option<WlSurface>,
}

impl ViWm {
    pub(crate) fn enable_nested_lock(&mut self) {
        self.nested_lock.manager = Some(SessionLockManagerState::new::<Self, _>(
            &self.display_handle,
            |_| true,
        ));
    }

    pub(crate) fn resize_nested_lock(&self, size: Size<i32, Logical>) {
        if let Some(lock) = &self.nested_lock.active {
            if let Some(surface) = lock.surface.as_ref().filter(|s| s.alive()) {
                surface.with_pending_state(|state| {
                    state.size = Some((size.w as u32, size.h as u32).into())
                });
                surface.send_configure();
            }
        }
    }

    pub(crate) fn lock_elements(
        &self,
        renderer: &mut GlesRenderer,
        size: Size<i32, Logical>,
    ) -> (
        Option<WlSurface>,
        Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
    ) {
        let Some(lock) = self
            .nested_lock
            .active
            .as_ref()
            .filter(|lock| lock.confirmation.is_none() && lock.resource.is_alive())
        else {
            return (None, vec![]);
        };
        let Some(surface) = lock.surface.as_ref().filter(|s| {
            s.alive() && s.current_state().size == Some((size.w as u32, size.h as u32).into())
        }) else {
            return (None, vec![]);
        };
        let root = surface.wl_surface();
        let elements =
            render_elements_from_surface_tree(renderer, root, (0, 0), 1.0, 1.0, Kind::Unspecified);
        ((!elements.is_empty()).then(|| root.clone()), elements)
    }

    pub(crate) fn nested_lock_frame_submitted(&mut self, surface: Option<WlSurface>) {
        if let Some(lock) = &mut self.nested_lock.active {
            if lock.resource.is_alive() {
                if let Some(confirmation) = lock.confirmation.take() {
                    // Only the nested test backend acknowledges here. DRM must
                    // instead wait for acknowledgment of the protected buffer.
                    confirmation.lock();
                }
            }
            let keyboard = self.seat.get_keyboard().unwrap();
            if keyboard.current_focus() != surface {
                keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
            }
        }
    }

    pub(crate) fn lock_key(
        &mut self,
        code: Keycode,
        key_state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        let Some(lock) = self
            .nested_lock
            .active
            .as_ref()
            .filter(|lock| lock.confirmation.is_none() && lock.resource.is_alive())
        else {
            return;
        };
        let Some(surface) = lock.surface.as_ref().filter(|s| s.alive()) else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().as_ref() == Some(surface.wl_surface()) {
            keyboard.input::<(), _>(self, code, key_state, serial, time, |_, _, _| {
                FilterResult::Forward
            });
        }
    }
}

impl SessionLockHandler for ViWm {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        self.nested_lock
            .manager
            .as_mut()
            .expect("lock global registered")
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if self.desktop_hidden || self.space.outputs().next().is_none() {
            return;
        }
        let previous_focus = self.seat.get_keyboard().unwrap().current_focus();
        self.hide_desktop(
            SERIAL_COUNTER.next_serial(),
            Clock::<Monotonic>::new().now().as_millis(),
        );
        self.nested_lock.active = Some(ActiveLock {
            resource: confirmation.ext_session_lock().clone(),
            confirmation: Some(confirmation),
            surface: None,
            previous_focus,
        });
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if let (Some(lock), Some(mode)) = (
            &mut self.nested_lock.active,
            Output::from_resource(&output).and_then(|o| o.current_mode()),
        ) {
            surface.with_pending_state(|state| {
                state.size = Some((mode.size.w as u32, mode.size.h as u32).into())
            });
            lock.surface = Some(surface);
        }
    }

    fn unlock(&mut self) {
        let Some(lock) = self.nested_lock.active.take() else {
            return;
        };
        // Release held keys to the old focus before re-entering an app. Do
        // not carry the locker's pressed keys or modifiers into that app.
        self.release_pressed_keys(Clock::<Monotonic>::new().now().as_millis());
        self.desktop_hidden = false;
        self.set_window_focus(
            lock.previous_focus
                .filter(|s| s.is_alive() && self.window_on_tab(s).is_some()),
            SERIAL_COUNTER.next_serial(),
        );
    }
}

smithay::reexports::wayland_server::delegate_global_dispatch!(ViWm: [ExtSessionLockManagerV1: SessionLockManagerGlobalData] => SessionLockManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ExtSessionLockManagerV1: ()] => SessionLockManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ExtSessionLockSurfaceV1: ExtLockSurfaceUserData] => SessionLockManagerState);

// Gate resource-bearing requests on the exact active lock before reaching
// the callbacks. The callback signatures themselves do not carry the owner.
impl Dispatch<ExtSessionLockV1, SessionLockState> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ExtSessionLockV1,
        request: Request,
        data: &SessionLockState,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let active = state
            .nested_lock
            .active
            .as_ref()
            .filter(|lock| lock.resource == *resource);
        match &request {
            Request::UnlockAndDestroy
                if !active.is_some_and(|lock| lock.confirmation.is_none()) =>
            {
                resource.post_error(Error::InvalidUnlock, "Not the active confirmed lock");
                return;
            }
            Request::GetLockSurface { output, .. } => {
                if active.is_none_or(|lock| lock.surface.is_some())
                    || !Output::from_resource(output)
                        .is_some_and(|out| state.space.outputs().any(|o| *o == out))
                {
                    resource.post_error(
                        Error::DuplicateOutput,
                        "Only the active lock can assign its output once",
                    );
                    return;
                }
            }
            _ => {}
        }
        <SessionLockManagerState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}
