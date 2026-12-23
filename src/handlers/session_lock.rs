//! ext-session-lock with explicit native presentation and exact lock ownership.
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
pub(crate) struct SessionLock {
    manager: Option<SessionLockManagerState>,
    active: Option<ActiveLock>,
}

pub(crate) struct LockFrame {
    owner: ExtSessionLockV1,
    output: Output,
    generation: u64,
    // The lock client can need a frame callback before it can commit a
    // buffer matching a new configure. A callback does not prove visibility.
    pub(crate) callback_surface: Option<WlSurface>,
    surface: Option<WlSurface>,
}

struct ActiveLock {
    resource: ExtSessionLockV1,
    confirmation: Option<SessionLocker>,
    outputs: LockOutputs,
    previous_focus: Option<WlSurface>,
}

// Allocated only for an active lock. Each output independently proves
// presentation of protected content, never merely a queued frame.
#[derive(Default)]
struct LockOutputs {
    entries: Vec<LockedOutput>,
    next_generation: u64,
}

struct LockedOutput {
    output: Output,
    generation: u64,
    protected: bool,
    surface: Option<LockSurface>,
    visible_surface: Option<WlSurface>,
}

impl LockedOutput {
    fn presented(&mut self, generation: u64, surface: Option<WlSurface>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.protected = true;
        self.visible_surface = surface.filter(|surface| {
            surface.is_alive()
                && self
                    .surface
                    .as_ref()
                    .is_some_and(|current| current.alive() && current.wl_surface() == surface)
        });
        true
    }

    fn visible_surface(&self) -> Option<&WlSurface> {
        self.visible_surface.as_ref().filter(|surface| {
            surface.is_alive()
                && self
                    .surface
                    .as_ref()
                    .is_some_and(|current| current.alive() && current.wl_surface() == *surface)
        })
    }
}

impl LockOutputs {
    fn fresh_generation(&mut self) -> u64 {
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .expect("lock output generation exhausted");
        self.next_generation
    }

    fn sync(&mut self, outputs: &[Output]) {
        self.entries.retain(|entry| outputs.contains(&entry.output));
        for output in outputs {
            if self.get(output).is_none() {
                let generation = self.fresh_generation();
                self.entries.push(LockedOutput {
                    output: output.clone(),
                    generation,
                    protected: false,
                    surface: None,
                    visible_surface: None,
                });
            }
        }
    }

    fn get(&self, output: &Output) -> Option<&LockedOutput> {
        self.entries.iter().find(|entry| &entry.output == output)
    }

    fn get_mut(&mut self, output: &Output) -> Option<&mut LockedOutput> {
        self.entries
            .iter_mut()
            .find(|entry| &entry.output == output)
    }

    fn invalidate(&mut self, output: &Output) -> Option<&mut LockedOutput> {
        let generation = self.fresh_generation();
        let entry = self.get_mut(output)?;
        entry.generation = generation;
        entry.protected = false;
        entry.visible_surface = None;
        Some(entry)
    }

    fn all_protected(&self) -> bool {
        !self.entries.is_empty() && self.entries.iter().all(|entry| entry.protected)
    }
}

impl ActiveLock {
    fn confirm_if_protected(&mut self) {
        if self.resource.is_alive() && self.outputs.all_protected() {
            if let Some(confirmation) = self.confirmation.take() {
                confirmation.lock();
            }
        }
    }

    fn focus(&self, active: Option<&Output>) -> Option<WlSurface> {
        if self.confirmation.is_some() || !self.resource.is_alive() {
            return None;
        }
        active
            .and_then(|output| self.outputs.get(output))
            .and_then(LockedOutput::visible_surface)
            .or_else(|| {
                self.outputs
                    .entries
                    .iter()
                    .find_map(LockedOutput::visible_surface)
            })
            .cloned()
    }
}

impl SessionLock {
    pub(crate) fn return_focus(&self) -> Option<&WlSurface> {
        self.active.as_ref()?.previous_focus.as_ref()
    }

    pub(crate) fn replace_return_focus(&mut self, focus: Option<WlSurface>) {
        if let Some(lock) = &mut self.active {
            lock.previous_focus = focus;
        }
    }
}

impl ViWm {
    pub(crate) fn enable_session_lock(&mut self) {
        self.session_lock.manager = Some(SessionLockManagerState::new::<Self, _>(
            &self.display_handle,
            |_| true,
        ));
    }

    // Keep the exact required output set synchronized if a backend adds or
    // removes a mapped output. A backend must retire or blank scanout
    // before removing an output from Space; then it may stop counting it.
    // No allocation or work while unlocked.
    pub(crate) fn sync_lock_outputs(&mut self) {
        if self.session_lock.active.is_none() {
            return;
        }
        let outputs: Vec<_> = self.space.outputs().cloned().collect();
        let lock = self.session_lock.active.as_mut().unwrap();
        lock.outputs.sync(&outputs);
        lock.confirm_if_protected();
        let active = self.active_output().cloned();
        self.refresh_lock_focus(active.as_ref());
    }

    // All old scanout descriptors are retired on VT loss/recovery. No old
    // protected frame may acknowledge a new scanout, even at unchanged size.
    pub(crate) fn invalidate_lock_scanout(&mut self) {
        if let Some(lock) = &mut self.session_lock.active {
            let outputs: Vec<_> = lock
                .outputs
                .entries
                .iter()
                .map(|entry| entry.output.clone())
                .collect();
            for output in outputs {
                lock.outputs.invalidate(&output);
            }
        }
    }

    pub(crate) fn resize_lock_surface(&mut self, output: &Output, size: Size<i32, Logical>) {
        if let Some(lock) = &mut self.session_lock.active {
            if let Some(entry) = lock.outputs.invalidate(output) {
                if let Some(surface) = entry.surface.as_ref().filter(|s| s.alive()) {
                    surface.with_pending_state(|state| {
                        state.size = Some((size.w as u32, size.h as u32).into())
                    });
                    surface.send_configure();
                }
            }
        }
    }

    pub(crate) fn lock_elements(
        &self,
        renderer: &mut GlesRenderer,
        output: &Output,
        size: Size<i32, Logical>,
    ) -> (
        Option<LockFrame>,
        Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
    ) {
        let Some(lock) = self.session_lock.active.as_ref() else {
            return (None, vec![]);
        };
        let Some(entry) = lock.outputs.get(output) else {
            // A not-yet-registered output is black and cannot acknowledge
            // protection belonging to another output.
            return (None, vec![]);
        };
        let mut frame = LockFrame {
            owner: lock.resource.clone(),
            output: output.clone(),
            generation: entry.generation,
            callback_surface: None,
            surface: None,
        };
        // Start with an opaque frame even if the client already committed a
        // surface. On client loss keep drawing black and never restore apps.
        let Some(surface) = entry
            .surface
            .as_ref()
            .filter(|surface| lock.resource.is_alive() && surface.alive())
        else {
            return (Some(frame), vec![]);
        };
        let root = surface.wl_surface();
        frame.callback_surface = Some(root.clone());
        // Swaylock and other frame-paced clients may wait for their previous
        // frame callback before redrawing to match a resize. Keep the old
        // buffer hidden, but allow that callback even on protected black.
        if lock.confirmation.is_some()
            || surface.current_state().size != Some((size.w as u32, size.h as u32).into())
        {
            return (Some(frame), vec![]);
        }
        let elements =
            render_elements_from_surface_tree(renderer, root, (0, 0), 1.0, 1.0, Kind::Unspecified);
        frame.surface = (!elements.is_empty()).then(|| root.clone());
        (Some(frame), elements)
    }

    pub(crate) fn lock_frame_presented(&mut self, frame: LockFrame) {
        let Some(lock) = self
            .session_lock
            .active
            .as_mut()
            .filter(|lock| lock.resource == frame.owner)
        else {
            return;
        };
        let Some(entry) = lock.outputs.get_mut(&frame.output) else {
            return;
        };
        if !entry.presented(frame.generation, frame.surface) {
            return;
        }
        lock.confirm_if_protected();
        let active = self.active_output().cloned();
        self.refresh_lock_focus(active.as_ref());
    }

    fn refresh_lock_focus(&mut self, active: Option<&Output>) {
        let focus = self
            .session_lock
            .active
            .as_ref()
            .and_then(|lock| lock.focus(active));
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus() != focus {
            keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        }
        self.isolate_ime_from_lock();
    }

    pub(crate) fn lock_key(
        &mut self,
        code: Keycode,
        key_state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        let Some(lock) = self
            .session_lock
            .active
            .as_ref()
            .filter(|lock| lock.confirmation.is_none() && lock.resource.is_alive())
        else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let Some(focus) = keyboard.current_focus() else {
            return;
        };
        if lock
            .outputs
            .entries
            .iter()
            .any(|entry| entry.visible_surface() == Some(&focus))
        {
            self.isolate_ime_from_lock();
            keyboard.input::<(), _>(self, code, key_state, serial, time, |_, _, _| {
                FilterResult::Forward
            });
        }
    }
}

impl SessionLockHandler for ViWm {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        self.session_lock
            .manager
            .as_mut()
            .expect("lock global registered")
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if self.desktop_hidden {
            return;
        }
        let mut outputs = LockOutputs::default();
        outputs.sync(&self.space.outputs().cloned().collect::<Vec<_>>());
        if outputs.entries.is_empty() {
            return;
        }
        let previous_focus = self.desktop_return_focus();
        self.hide_desktop(
            SERIAL_COUNTER.next_serial(),
            Clock::<Monotonic>::new().now().as_millis(),
        );
        self.session_lock.active = Some(ActiveLock {
            resource: confirmation.ext_session_lock().clone(),
            confirmation: Some(confirmation),
            outputs,
            previous_focus,
        });
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else {
            return;
        };
        let Some(bounds) = self.space.output_geometry(&output) else {
            return;
        };
        if let Some(entry) = self
            .session_lock
            .active
            .as_mut()
            .and_then(|lock| lock.outputs.get_mut(&output))
        {
            surface.with_pending_state(|state| {
                state.size = Some((bounds.size.w as u32, bounds.size.h as u32).into())
            });
            entry.surface = Some(surface);
        }
    }

    fn unlock(&mut self) {
        let Some(lock) = self.session_lock.active.take() else {
            return;
        };
        // Release held keys to the old focus before re-entering an app. Do
        // not carry the locker's pressed keys or modifiers into that app.
        let time = Clock::<Monotonic>::new().now().as_millis();
        self.release_pressed_keys(time);
        self.desktop_hidden = false;
        self.refresh_idle_inhibition();

        let visible = lock.previous_focus.and_then(|surface| {
            self.window_on_tab(&surface)
                .filter(|(tab, window)| {
                    surface.is_alive()
                        && *tab == self.workspaces.active.active_tab
                        && self.space.element_location(window).is_some()
                })
                .map(|(_, window)| (surface, window.clone()))
        });
        let focus = visible.map(|(surface, window)| {
            self.space.raise_element(&window, true);
            if let Some(top) = window
                .toplevel()
                .filter(|top| top.is_initial_configure_sent())
            {
                top.send_pending_configure();
            }
            surface
        });
        self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
        self.refresh_pointer(time);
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
            .session_lock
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
                let permitted = Output::from_resource(output).is_some_and(|output| {
                    state.space.outputs().any(|mapped| mapped == &output)
                        && active
                            .and_then(|lock| lock.outputs.get(&output))
                            .is_some_and(|entry| {
                                entry
                                    .surface
                                    .as_ref()
                                    .is_none_or(|surface| !surface.alive())
                            })
                });
                if !permitted {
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

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{PhysicalProperties, Subpixel};

    fn output(name: &str) -> Output {
        Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "viwm".into(),
                model: "fixture".into(),
            },
        )
    }

    fn black_frame(outputs: &mut LockOutputs, output: &Output) {
        let entry = outputs.get_mut(output).unwrap();
        assert!(entry.presented(entry.generation, None));
    }

    #[test]
    fn every_mapped_output_must_present_before_coverage_is_complete() {
        let a = output("left");
        let b = output("right");
        let mut outputs = LockOutputs::default();
        outputs.sync(&[a.clone(), b.clone()]);
        assert!(!outputs.all_protected());
        black_frame(&mut outputs, &a);
        assert!(!outputs.all_protected());
        black_frame(&mut outputs, &a);
        assert!(!outputs.all_protected());
        black_frame(&mut outputs, &b);
        assert!(outputs.all_protected());
    }

    #[test]
    fn resize_and_reconnect_cannot_reuse_an_earlier_protected_frame() {
        let a = output("primary");
        let b = output("external");
        let mut outputs = LockOutputs::default();
        outputs.sync(&[a.clone(), b.clone()]);
        black_frame(&mut outputs, &a);
        black_frame(&mut outputs, &b);
        let old = outputs.get(&b).unwrap().generation;
        outputs.invalidate(&b);
        assert!(!outputs.get_mut(&b).unwrap().presented(old, None));
        assert!(!outputs.all_protected());
        black_frame(&mut outputs, &b);
        assert!(outputs.all_protected());
        let old = outputs.get(&b).unwrap().generation;

        outputs.sync(std::slice::from_ref(&a));
        assert!(outputs.all_protected());
        assert!(outputs.get(&b).is_none());
        outputs.sync(&[a, b.clone()]);
        assert!(!outputs.get_mut(&b).unwrap().presented(old, None));
        assert!(!outputs.all_protected());
        black_frame(&mut outputs, &b);
        assert!(outputs.all_protected());
        outputs.sync(&[]);
        assert!(!outputs.all_protected());
    }
}
