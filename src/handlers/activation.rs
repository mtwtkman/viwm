//! Honor a short-lived activation intent from the most recent delivered user input.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Clock, Monotonic, Serial, SERIAL_COUNTER},
    wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

use crate::{launch_route::LaunchIntent, ViWm};

const VALID_FOR: Duration = Duration::from_secs(5);

pub(crate) struct ActivationInput {
    pub surface: WlSurface,
    press: Serial,
    release: Option<Serial>,
    at: Instant,
    issued: bool,
}

struct FromLauncher(bool);
struct RoutedActivation(Arc<LaunchIntent>);

fn is_route(data: &XdgActivationTokenData, intent: &Arc<LaunchIntent>) -> bool {
    data.user_data
        .get::<RoutedActivation>()
        .is_some_and(|route| Arc::ptr_eq(&route.0, intent))
}

impl ViWm {
    pub(crate) fn clear_activation(&mut self) {
        self.activation_input = None;
        self.launch_routes.revoke_activation_except(None);
        self.activation_state.retain_tokens(|_, _| false);
    }

    pub(crate) fn clear_activation_for_input(&mut self) {
        self.activation_input = None;
        let active = self
            .launcher_focus
            .is_some()
            .then(|| self.launch_routes.active_intent())
            .flatten();
        self.launch_routes.revoke_activation_except(active.as_ref());
        self.activation_state
            .retain_tokens(|_, data| active.as_ref().is_some_and(|intent| is_route(data, intent)));
    }

    pub(crate) fn create_launch_activation_token(&mut self, intent: Arc<LaunchIntent>) -> String {
        let (token, data) = self.activation_state.create_external_token(None);
        data.user_data
            .insert_if_missing(|| RoutedActivation(intent));
        token.as_str().to_owned()
    }

    pub(crate) fn revoke_launch_activation(&mut self, intent: &Arc<LaunchIntent>) {
        self.launch_routes.revoke_activation(intent);
        self.activation_state
            .retain_tokens(|_, data| !is_route(data, intent));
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
        self.activation_state.retain_tokens(|_, token| {
            token.user_data.get::<RoutedActivation>().is_some()
                || token.timestamp.elapsed() < VALID_FOR
        });
        // Starting this particular launcher was already an explicit WM
        // action. Some launchers request their token before (or without) a
        // recent keyboard serial. Authorize only the accepted layer's
        // connection on the still-live route, not arbitrary clients.
        if !self.desktop_hidden {
            if let Some(intent) = data
                .client_id
                .as_ref()
                .and_then(|client| self.launch_routes.authorized_launcher(client))
            {
                if data
                    .serial
                    .as_ref()
                    .is_some_and(|(_, seat)| !self.seat.owns(seat))
                {
                    return false;
                }
                crate::launch_route::trace(format_args!(
                    "route {}: launcher token accepted, serial={}",
                    intent.id,
                    data.serial.is_some()
                ));
                // Bound grants to the inherited token and the latest token
                // from this launcher; both are revoked on use or cancel.
                self.activation_state.retain_tokens(|_, token| {
                    token.client_id.is_none() || !is_route(token, &intent)
                });
                data.user_data
                    .insert_if_missing(|| RoutedActivation(intent));
                return true;
            }
        }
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
        let route = data
            .user_data
            .get::<RoutedActivation>()
            .map(|route| route.0.clone());
        if let Some(intent) = &route {
            crate::launch_route::trace(format_args!(
                "route {}: activation, pending={}, mapped={}, keyboard_grab={}, ime_grab={}, pointer_grab={}",
                intent.id,
                self.pending_toplevels.contains_key(&surface),
                self.workspaces.locate_window(&surface).is_some(),
                self.seat.get_keyboard().unwrap().is_grabbed(),
                self.ime_has_grab(),
                self.seat.get_pointer().unwrap().is_grabbed()
            ));
        }
        // GTK launchers can try to activate their own layer-shell surface
        // using the inherited token. A layer is never an app launch target.
        // Leave the grant available only for a real toplevel.
        if route.is_some()
            && !self.pending_toplevels.contains_key(&surface)
            && self.workspaces.locate_window(&surface).is_none()
        {
            return;
        }
        // Ordinary grants expire after five seconds; routed grants share the
        // launch route's bounded lifetime and are revoked on cancel, expiry,
        // lock, VT handoff or input outside the launcher.
        // A trusted IME grab forwards focus changes; it is not a popup or
        // drag grab. Do not discard a verified explicit launcher placement
        // just because the input method is still handling the previous field.
        if !self.activation_state.remove_token(&token)
            || (route.is_none() && data.timestamp.elapsed() >= VALID_FOR)
            || self.desktop_hidden
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed()
                && !(route.is_some() && self.ime_has_grab()))
        {
            return;
        }
        let launcher = route.is_some()
            || data
                .user_data
                .get::<FromLauncher>()
                .is_some_and(|origin| origin.0);
        if self.launcher_focus.is_some() && !launcher {
            return;
        }
        if let Some(intent) = route {
            self.revoke_launch_activation(&intent);
            if self.apply_routed_activation(&surface, intent) {
                return;
            }
        }
        // Ordinary activation only selects already mapped toplevels.
        // A routed fresh toplevel was handled above.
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
