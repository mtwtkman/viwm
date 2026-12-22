//! Idle inhibitors count only while their top-level surface is visible.
use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    wayland::idle_inhibit::IdleInhibitHandler,
};

use crate::ViWm;

impl IdleInhibitHandler for ViWm {
    fn inhibit(&mut self, surface: WlSurface) {
        let count = self.idle_inhibitors.entry(surface).or_default();
        *count = count.saturating_add(1);
        self.refresh_idle_inhibition();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        if let Some(count) = self.idle_inhibitors.get_mut(&surface) {
            *count -= 1;
            if *count == 0 {
                self.idle_inhibitors.remove(&surface);
            }
        }
        self.refresh_idle_inhibition();
    }
}

impl ViWm {
    pub(crate) fn refresh_idle_inhibition(&mut self) {
        if !self.idle_inhibitors.is_empty() {
            // Smithay only reports explicit inhibitor destruction. A client
            // disconnect or destroyed surface must release all its requests.
            self.idle_inhibitors.retain(|surface, _| surface.is_alive());
        }
        // Space holds only the mapped toplevels of the active tab, and in
        // fullscreen only the fullscreen tile. No background or lock surface
        // can suppress desktop idle notifications.
        let inhibited = self.idle_output_active
            && !self.desktop_hidden
            && !self.idle_inhibitors.is_empty()
            && self.space.outputs().next().is_some()
            && self.space.elements().any(|window| {
                window
                    .toplevel()
                    .is_some_and(|top| self.idle_inhibitors.contains_key(top.wl_surface()))
            });
        self.idle_notifier.set_is_inhibited(inhibited);
    }

    pub(crate) fn set_idle_output_active(&mut self, active: bool) {
        if self.idle_output_active != active {
            self.idle_output_active = active;
            self.refresh_idle_inhibition();
        }
    }
}

smithay::delegate_idle_inhibit!(ViWm);
