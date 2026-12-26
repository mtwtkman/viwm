//! Exclusive launchers and non-focusing top/overlay layer-shell surfaces.
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::{layer_map_for_output, LayerSurface, WindowSurfaceType},
    input::pointer::MotionEvent,
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{Clock, Logical, Monotonic, Point, SERIAL_COUNTER},
    wayland::shell::wlr_layer::{
        ExclusiveZone, KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface,
        WlrLayerShellHandler, WlrLayerShellState,
    },
};

use crate::{
    input::InputMode,
    launch_route::{launch_intent, launch_origin},
    ViWm,
};

pub(crate) struct LauncherFocus {
    pub(crate) previous: Option<WlSurface>,
    insert_target: Option<WlSurface>,
}

impl WlrLayerShellHandler for ViWm {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        requested_output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        let origin = launch_origin(surface.wl_surface())
            .filter(|output| self.workspace_for_output(output).is_some());
        // Passive overlays may target any enabled output. An exclusive
        // non-routed launcher must still use the focused output (checked on
        // its first commit, when keyboard interactivity is actually known).
        let output = match requested_output.as_ref() {
            Some(requested) => Output::from_resource(requested)
                .filter(|output| self.workspace_for_output(output).is_some()),
            None => origin.or_else(|| self.active_output().cloned()),
        };
        if self.desktop_hidden || !matches!(layer, Layer::Top | Layer::Overlay) {
            surface.send_close();
            return;
        }
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        if layer_map_for_output(&output)
            .map_layer(&LayerSurface::new(surface.clone(), namespace))
            .is_err()
        {
            surface.send_close();
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        if let Some((output, layer)) = self.layer_for_root(surface.wl_surface()) {
            self.remove_layer(&output, &layer);
        }
    }
}

smithay::delegate_layer_shell!(ViWm);

impl ViWm {
    fn layer_for_root(&self, root: &WlSurface) -> Option<(Output, LayerSurface)> {
        self.space.outputs().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|layer| layer.wl_surface() == root)?
                .clone();
            Some((output.clone(), layer))
        })
    }

    fn launcher_layer(&self) -> Option<(Output, LayerSurface)> {
        self.layer_for_root(self.launcher_surface.as_ref()?)
    }

    pub(crate) fn commit_launcher(&mut self, surface: &WlSurface) {
        let Some((output, layer)) = self.layer_for_root(surface) else {
            return;
        };
        let shell = layer.layer_surface();
        let state = layer.cached_state();
        let was_launcher = self.launcher_surface.as_ref() == Some(surface);
        let exclusive = state.keyboard_interactivity == KeyboardInteractivity::Exclusive;
        let valid = matches!(state.layer, Layer::Top | Layer::Overlay)
            && !matches!(state.exclusive_zone, ExclusiveZone::Exclusive(_))
            && (exclusive || state.keyboard_interactivity == KeyboardInteractivity::None)
            && (!was_launcher || exclusive);
        let routed = launch_intent(surface);
        if !valid
            || (exclusive
                && (self.desktop_hidden
                    || self
                        .launcher_surface
                        .as_ref()
                        .is_some_and(|root| root != surface)
                    || (routed.is_none() && self.active_output() != Some(&output))))
        {
            shell.send_close();
            self.remove_layer(&output, &layer);
            return;
        }
        if exclusive && !was_launcher {
            self.launcher_surface = Some(surface.clone());
            if let Some(intent) = routed {
                // Only a validated exclusive launcher can authorize the
                // serial-less launch route; passive notifications cannot.
                intent.register_launcher(surface);
            }
        }
        layer_map_for_output(&output).arrange();
        shell.send_pending_configure();

        // Passive surfaces never acquire keyboard focus or alter WM mode.
        // They are rendered and receive pointer events as ordinary overlays.
        if !exclusive {
            return;
        }
        let mapped =
            with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false);
        if mapped && self.launcher_focus.is_none() && !self.desktop_hidden {
            let time = Clock::<Monotonic>::new().now().as_millis();
            self.dismiss_popup_grab(time);
            let previous = self
                .seat
                .get_keyboard()
                .unwrap()
                .current_focus()
                .map(|s| self.popup_window_root(&s));
            // An on-demand command picker temporarily owns keyboard focus,
            // not the command being edited.
            let command = (self.fuzzel_watch.is_some() && self.modal_sequence.command().is_some())
                .then(|| std::mem::take(&mut self.modal_sequence));
            self.set_window_focus(Some(surface.clone()), SERIAL_COUNTER.next_serial());
            if let Some(command) = command {
                self.modal_sequence = command;
            }
            self.launcher_focus = Some(LauncherFocus {
                previous,
                insert_target: None,
            });
            self.refresh_launcher_pointer(time);
        } else if !mapped && self.launcher_focus.is_some() {
            self.restore_launcher_focus();
        }
    }

    pub(crate) fn close_launcher(&mut self) {
        if let Some((output, layer)) = self.launcher_layer() {
            layer.layer_surface().send_close();
            self.remove_layer(&output, &layer);
        }
    }

    pub(crate) fn close_output_layers(&mut self, output: &Output) {
        let layers: Vec<_> = layer_map_for_output(output).layers().cloned().collect();
        for layer in layers {
            layer.layer_surface().send_close();
            self.remove_layer(output, &layer);
        }
    }

    fn remove_layer(&mut self, output: &Output, layer: &LayerSurface) {
        layer_map_for_output(output).unmap_layer(layer);
        if self.launcher_surface.as_ref() == Some(layer.wl_surface()) {
            self.launcher_surface = None;
            self.restore_launcher_focus();
        }
    }

    pub(crate) fn insert_on_launch_focus(&mut self, target: WlSurface) {
        if let Some(launcher) = self.launcher_focus.as_mut() {
            // The app may map before the launcher releases its exclusive focus.
            launcher.insert_target = Some(target);
        } else if !self.desktop_hidden
            && self.seat.get_keyboard().unwrap().current_focus().as_ref() == Some(&target)
        {
            self.modal_sequence = Default::default();
            self.focus_prefix_started = None;
            self.input_mode = InputMode::Insert;
        }
    }

    fn restore_launcher_focus(&mut self) {
        if let Some(LauncherFocus {
            previous,
            insert_target,
        }) = self.launcher_focus.take()
        {
            if self.desktop_hidden {
                return;
            }
            let focus = previous.filter(|s| {
                self.window_on_tab(s)
                    .is_some_and(|(tab, _)| tab == self.workspaces.active.active_tab)
            });
            let command = (insert_target.is_none() && self.modal_sequence.command().is_some())
                .then(|| std::mem::take(&mut self.modal_sequence));
            self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
            if let Some(command) = command {
                self.modal_sequence = command;
            }
            let time = Clock::<Monotonic>::new().now().as_millis();
            self.refresh_launcher_pointer(time);
            if let Some(target) = insert_target {
                self.insert_on_launch_focus(target);
                self.follow_window_focus(time);
            }
        }
    }

    fn refresh_launcher_pointer(&mut self, time: u32) {
        let pointer = self.seat.get_pointer().unwrap();
        let pos = pointer.current_location();
        let serial = SERIAL_COUNTER.next_serial();
        pointer.unset_grab(self, serial, time);
        let under = self.surface_under(pos);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location: pos,
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    pub(crate) fn launcher_surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (output, layer) = self.launcher_layer()?;
        let map = layer_map_for_output(&output);
        let loc = map.layer_geometry(&layer)?.loc + self.space.output_geometry(&output)?.loc;
        layer
            .surface_under(
                pos - loc.to_f64(),
                WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE,
            )
            .map(|(surface, relative)| (surface, (relative + loc).to_f64()))
    }

    pub(crate) fn passive_surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let output = self.space.output_under(pos).next()?;
        let output_loc = self.space.output_geometry(output)?.loc;
        let map = layer_map_for_output(output);
        for class in [Layer::Overlay, Layer::Top] {
            for layer in map.layers_on(class).rev().filter(|layer| {
                layer.cached_state().keyboard_interactivity == KeyboardInteractivity::None
            }) {
                let Some(geo) = map.layer_geometry(layer) else {
                    continue;
                };
                let loc = geo.loc + output_loc;
                if let Some((surface, relative)) = layer.surface_under(
                    pos - loc.to_f64(),
                    WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE,
                ) {
                    return Some((surface, (relative + loc).to_f64()));
                }
            }
        }
        None
    }

    pub(crate) fn arrange_launcher(&self, output: &Output) {
        layer_map_for_output(output).arrange();
    }

    pub(crate) fn launcher_frame(&self, output: &Output) {
        let map = layer_map_for_output(output);
        for layer in map.layers() {
            layer.send_frame(output, self.start_time.elapsed(), None, |_, _| {
                Some(output.clone())
            });
        }
    }
}
