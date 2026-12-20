use smithay::{
    delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, PopupKind, PopupManager, Space, Window,
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::{wl_seat, wl_surface::WlSurface},
    },
    utils::{Serial, SERIAL_COUNTER},
    wayland::shell::xdg::{
        PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    },
};

use crate::{
    layout::{neighbor, Direction, TileRect},
    ViWm,
};

impl XdgShellHandler for ViWm {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let keyboard = self.seat.get_keyboard().unwrap();
        let focused = keyboard.current_focus().and_then(|surface| {
            self.space
                .elements()
                .find(|window| {
                    window
                        .toplevel()
                        .is_some_and(|top| top.wl_surface() == &surface)
                })
                .cloned()
        });
        let window = Window::new_wayland_window(surface);
        let bounds = self
            .tile_bounds()
            .unwrap_or_else(|| TileRect::new((0, 0).into(), (1, 1).into()));
        let axis = if self.layout.last().is_some() {
            self.next_split.take()
        } else {
            None
        };
        self.layout
            .insert(window.clone(), focused.as_ref(), bounds, axis);
        self.space.map_element(window.clone(), bounds.loc, true);
        keyboard.set_focus(
            self,
            window.toplevel().map(|top| top.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        self.retile();
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(window) = self
            .space
            .elements()
            .find(|window| {
                window
                    .toplevel()
                    .is_some_and(|top| top.wl_surface() == surface.wl_surface())
            })
            .cloned()
        else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let was_focused = keyboard.current_focus().as_ref() == Some(surface.wl_surface());
        self.layout.remove(&window);
        self.space.unmap_elem(&window);
        if was_focused {
            let next = self.layout.last().cloned();
            let focus = next
                .as_ref()
                .and_then(|window| window.toplevel().map(|top| top.wl_surface().clone()));
            if let Some(window) = next {
                self.space.raise_element(&window, true);
            }
            keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        }
        self.retile();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        // TODO popup grabs
    }
}

// Xdg Shell
delegate_xdg_shell!(ViWm);

/// Should be called on `WlSurface::commit`
pub fn handle_commit(popups: &mut PopupManager, space: &Space<Window>, surface: &WlSurface) {
    // Handle toplevel commits.
    if let Some(top) = space
        .elements()
        .filter_map(Window::toplevel)
        .find(|top| top.wl_surface() == surface)
    {
        if !top.is_initial_configure_sent() {
            top.send_configure();
        }
    }

    // Handle popup commits.
    popups.commit(surface);
    if let Some(popup) = popups.find_popup(surface) {
        match popup {
            PopupKind::Xdg(ref xdg) => {
                if !xdg.is_initial_configure_sent() {
                    // NOTE: This should never fail as the initial configure is always
                    // allowed.
                    xdg.send_configure().expect("initial configure failed");
                }
            }
            PopupKind::InputMethod(ref _input_method) => {}
        }
    }
}

impl ViWm {
    fn tile_bounds(&self) -> Option<TileRect> {
        let output = self.space.outputs().next()?;
        self.space
            .output_geometry(output)
            .filter(|bounds| bounds.size.w > 0 && bounds.size.h > 0)
    }

    fn focused_tile<'a>(&self, placed: &'a [(Window, TileRect)]) -> Option<&'a Window> {
        let surface = self.seat.get_keyboard()?.current_focus()?;
        placed.iter().map(|(window, _)| window).find(|window| {
            window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == &surface)
        })
    }

    pub(crate) fn resize_focused_tile(&mut self, direction: Direction) {
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let placed = self.layout.placements(bounds);
        let Some(focused) = self.focused_tile(&placed) else {
            return;
        };
        if self.layout.resize(focused, direction) {
            self.retile();
        }
    }

    pub(crate) fn select_neighbor(&mut self, direction: Direction, swap: bool) {
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let placed = self.layout.placements(bounds);
        let focused = self.focused_tile(&placed);
        let Some(target) = neighbor(&placed, focused, direction) else {
            return;
        };
        if swap {
            if let Some(focused) = focused {
                self.layout.swap_leaves(focused, target);
                // Keyboard focus stays on the same surface as it is moved.
                self.retile();
            }
            return;
        }
        self.space.raise_element(target, true);
        keyboard.set_focus(
            self,
            target.toplevel().map(|top| top.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
    }

    pub(crate) fn retile(&mut self) {
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        for (window, tile) in self.layout.placements(bounds) {
            if self.space.element_location(&window) != Some(tile.loc) {
                self.space.map_element(window.clone(), tile.loc, false);
            }
            if let Some(top) = window.toplevel() {
                top.with_pending_state(|state| {
                    state.size = Some(tile.size);
                    state.states.set(xdg_toplevel::State::TiledLeft);
                    state.states.set(xdg_toplevel::State::TiledRight);
                    state.states.set(xdg_toplevel::State::TiledTop);
                    state.states.set(xdg_toplevel::State::TiledBottom);
                });
                if top.is_initial_configure_sent() {
                    top.send_pending_configure();
                }
            }
        }
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self
            .space
            .elements()
            .find(|w| w.toplevel().unwrap().wl_surface() == &root)
        else {
            return;
        };

        let output = self.space.outputs().next().unwrap();
        let output_geo = self.space.output_geometry(output).unwrap();
        let window_geo = self.space.element_geometry(window).unwrap();

        // The target geometry for the positioner should be relative to its parent's geometry, so
        // we will compute that here.
        let mut target = output_geo;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= window_geo.loc;

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
