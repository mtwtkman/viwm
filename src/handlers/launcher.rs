//! Transient layer-shell launcher support.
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
        let output = if origin.is_some() {
            // A configured launcher may explicitly select another monitor.
            // Its layer is allowed there, but its selected application keeps
            // the original launch route's placement and output.
            match requested_output.as_ref() {
                Some(requested) => Output::from_resource(requested)
                    .filter(|output| self.workspace_for_output(output).is_some()),
                None => origin,
            }
        } else {
            self.active_output().cloned().filter(|output| {
                requested_output
                    .as_ref()
                    .is_none_or(|r| Output::from_resource(r).as_ref() == Some(output))
            })
        };
        if self.desktop_hidden || !matches!(layer, Layer::Top | Layer::Overlay) {
            surface.send_close();
            return;
        }
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        if self.launcher_layer().is_some() {
            surface.send_close();
            return;
        }
        let mut map = layer_map_for_output(&output);
        if map.layers().next().is_some()
            || map
                .map_layer(&LayerSurface::new(surface.clone(), namespace))
                .is_err()
        {
            surface.send_close();
        } else if let Some(intent) = launch_intent(surface.wl_surface()) {
            // Register only the client that actually owns the accepted
            // launcher layer, not every app connecting to its launch socket.
            intent.register_launcher(surface.wl_surface());
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        if let Some((output, layer)) = self.launcher_layer() {
            if layer.layer_surface() == &surface {
                self.remove_launcher(&output, &layer);
            }
        }
    }
}

smithay::delegate_layer_shell!(ViWm);

impl ViWm {
    fn launcher_layer(&self) -> Option<(Output, LayerSurface)> {
        self.space.outputs().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map.layers().next()?.clone();
            Some((output.clone(), layer))
        })
    }

    pub(crate) fn commit_launcher(&mut self, surface: &WlSurface) {
        let Some((output, layer)) = self.launcher_layer() else {
            return;
        };
        if layer.wl_surface() != surface {
            return;
        }
        let shell = layer.layer_surface();
        let state = layer.cached_state();
        if !matches!(state.layer, Layer::Top | Layer::Overlay)
            || matches!(state.exclusive_zone, ExclusiveZone::Exclusive(_))
            || state.keyboard_interactivity != KeyboardInteractivity::Exclusive
        {
            shell.send_close();
            self.remove_launcher(&output, &layer);
            return;
        }
        layer_map_for_output(&output).arrange();
        shell.send_pending_configure();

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
            self.set_window_focus(Some(surface.clone()), SERIAL_COUNTER.next_serial());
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
            self.remove_launcher(&output, &layer);
        }
    }

    fn remove_launcher(&mut self, output: &Output, layer: &LayerSurface) {
        layer_map_for_output(output).unmap_layer(layer);
        self.restore_launcher_focus();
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
            self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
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

    pub(crate) fn arrange_launcher(&self, output: &Output) {
        layer_map_for_output(output).arrange();
    }

    pub(crate) fn launcher_frame(&self, output: &Output) {
        if let Some((owner, layer)) = self.launcher_layer().filter(|(owner, _)| owner == output) {
            layer.send_frame(&owner, self.start_time.elapsed(), None, |_, _| {
                Some(output.clone())
            });
        }
    }
}
