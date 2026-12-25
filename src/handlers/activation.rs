//! Honor a short-lived activation intent from the most recent delivered user input.
use std::time::{Duration, Instant};

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Clock, Monotonic, Serial, SERIAL_COUNTER},
    wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

use crate::ViWm;

const VALID_FOR: Duration = Duration::from_secs(5);

pub(crate) struct ActivationInput {
    pub surface: WlSurface,
    press: Serial,
    release: Option<Serial>,
    at: Instant,
    issued: bool,
}

struct FromLauncher(bool);

impl ViWm {
    pub(crate) fn clear_activation(&mut self) {
        self.activation_input = None;
        self.activation_state.retain_tokens(|_, _| false);
    }

    pub(crate) fn record_activation_input(
        &mut self,
        serial: Serial,
        surface: &WlSurface,
        pressed: bool,
    ) {
        if self.desktop_hidden {
            return;
        }
        if pressed {
            self.activation_input = Some(ActivationInput {
                surface: surface.clone(),
                press: serial,
                release: None,
                at: Instant::now(),
                issued: false,
            });
        } else if let Some(input) = self.activation_input.as_mut() {
            if input.surface == *surface {
                input.release = Some(serial);
            }
        }
    }
}

impl XdgActivationHandler for ViWm {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        self.activation_state
            .retain_tokens(|_, token| token.timestamp.elapsed() < VALID_FOR);
        let Some((serial, seat)) = &data.serial else {
            return false;
        };
        let Some(input) = self.activation_input.as_mut() else {
            return false;
        };
        if self.desktop_hidden
            || input.issued
            || input.at.elapsed() >= VALID_FOR
            || !self.seat.owns(seat)
            || input.surface.client().map(|client| client.id()).as_ref() != data.client_id.as_ref()
            || data
                .surface
                .as_ref()
                .is_some_and(|surface| surface != &input.surface)
            || (*serial != input.press && Some(*serial) != input.release)
            || self.seat.get_keyboard().unwrap().current_focus().as_ref() != Some(&input.surface)
        {
            return false;
        }
        input.issued = true;
        data.user_data
            .insert_if_missing(|| FromLauncher(self.launcher_focus.is_some()));
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // Consume even when the destination cannot be activated. Never reuse a
        // grant after a new input, VT handoff or lock.
        if !self.activation_state.remove_token(&token)
            || data.timestamp.elapsed() >= VALID_FOR
            || self.desktop_hidden
            || self.seat.get_pointer().unwrap().is_grabbed()
            || self.seat.get_keyboard().unwrap().is_grabbed()
        {
            return;
        }
        let launcher = data
            .user_data
            .get::<FromLauncher>()
            .is_some_and(|origin| origin.0);
        if self.launcher_focus.is_some() && !launcher {
            return;
        }
        // Only already mapped toplevels can be selected; new windows follow
        // normal placement and first-buffer activation.
        let Some((output, tab, window)) = self.workspaces.locate_window(&surface) else {
            return;
        };
        if self.workspaces.get(output).unwrap().tabs[tab].is_minimized(window) {
            return;
        }
        let window = window.clone();
        let output = output.clone();
        if !self.activate_workspace(&output) {
            return;
        }
        let time = Clock::<Monotonic>::new().now().as_millis();
        self.select_tab(tab, time);
        if self
            .tab()
            .fullscreen
            .as_ref()
            .is_some_and(|full| full != &surface)
        {
            self.tab_mut().fullscreen = None;
            self.retile();
        }
        self.raise_window(&window);
        for window in self.space.elements() {
            if let Some(top) = window
                .toplevel()
                .filter(|top| top.is_initial_configure_sent())
            {
                top.send_pending_configure();
            }
        }
        self.set_window_focus(Some(surface.clone()), SERIAL_COUNTER.next_serial());
        if launcher {
            self.insert_on_launch_focus(surface);
        }
        self.follow_window_focus(time);
    }
}

smithay::delegate_xdg_activation!(ViWm);
