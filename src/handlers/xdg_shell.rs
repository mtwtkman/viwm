use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    delegate_xdg_decoration, delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, PopupKeyboardGrab, PopupKind,
        PopupManager, PopupPointerGrab, PopupUngrabStrategy, Window,
    },
    input::{
        pointer::{Focus, MotionEvent},
        Seat,
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode, shell::server::xdg_toplevel,
        },
        wayland_server::protocol::{wl_output::WlOutput, wl_seat, wl_surface::WlSurface},
    },
    utils::{Clock, Monotonic, Serial, SERIAL_COUNTER},
    wayland::{
        compositor::{get_parent, with_states},
        shell::xdg::{
            decoration::XdgDecorationHandler, PopupSurface, PositionerState, ToplevelSurface,
            XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
        },
    },
};

use crate::{
    launch_route::{launch_origin, launch_placement, LaunchPlacement},
    layout::{
        entry_neighbor, focus_neighbor, inset_internal_edges, neighbor, neighbor_from, Axis,
        Direction, Layout, TileRect,
    },
    output::TabPage,
    state::PendingToplevel,
    ViWm,
};

impl XdgShellHandler for ViWm {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        let root = surface.wl_surface();
        if self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .as_ref()
            == Some(root)
        {
            self.refresh_focused_title(Some(root));
        } else if let Some((output, index, _)) = self.workspaces.locate_window(root) {
            let output = output.clone();
            if let Some(workspace) = self.workspaces.get_mut(&output) {
                if workspace.active_tab == index && workspace.tab().focus.as_ref() == Some(root) {
                    workspace.focused_title = surface_title(root);
                }
            }
        }
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let output = launch_origin(surface.wl_surface())
            .or_else(|| {
                surface.parent().and_then(|parent| {
                    self.workspaces
                        .locate_window(&parent)
                        .map(|(output, _, _)| output.clone())
                })
            })
            .filter(|output| self.workspace_for_output(output).is_some())
            .or_else(|| self.active_output().cloned());
        self.pending_toplevels.insert(
            surface.wl_surface().clone(),
            PendingToplevel {
                window: Window::new_wayland_window(surface),
                previous_tab: None,
                output,
                fullscreen: false,
            },
        );
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(pending) = self.pending_toplevels.remove(surface.wl_surface()) {
            if let Some(id) = pending.previous_tab {
                self.remove_closed_empty_tab(id, Clock::<Monotonic>::new().now().as_millis());
            }
            return;
        }
        self.remove_mapped_toplevel(&surface, true);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.client_fullscreen(surface, true);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.client_fullscreen(surface, false);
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

    fn grab(&mut self, surface: PopupSurface, resource: wl_seat::WlSeat, serial: Serial) {
        let popup = PopupKind::Xdg(surface.clone());
        let seat = self.seat.clone();
        let Some(root) = find_popup_root_surface(&popup).ok() else {
            surface.send_popup_done();
            return;
        };
        let keyboard = seat.get_keyboard().unwrap();
        let pointer = seat.get_pointer().unwrap();
        let focused = keyboard
            .current_focus()
            .map(|focus| self.popup_window_root(&focus));
        let recent = self
            .popup_input
            .iter()
            .any(|(input, owner)| *input == serial && *owner == root);
        let previous = self.popup_grab.as_ref().map(|grab| grab.serial());
        if self.desktop_hidden
            || Seat::<Self>::from_resource(&resource).as_ref() != Some(&seat)
            || focused.as_ref() != Some(&root)
            || !recent
            || !self.space.elements().any(|window| {
                window
                    .toplevel()
                    .is_some_and(|top| top.wl_surface() == &root)
            })
            || (keyboard.is_grabbed()
                && !self.ime_has_grab()
                && !previous.is_some_and(|old| keyboard.has_grab(old)))
            || (pointer.is_grabbed()
                && !pointer.has_grab(serial)
                && !previous.is_some_and(|old| pointer.has_grab(old)))
        {
            surface.send_popup_done();
            return;
        }
        // Install Smithay's paired grabs only after checking both devices. This
        // follows the Smithay Anvil example (see LICENSE-SMITHAY).
        if let Ok(grab) = self.popups.grab_popup(root, popup, &seat, serial) {
            self.modal_sequence = Default::default();
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
            keyboard.set_focus(self, grab.current_grab(), serial);
            self.popup_grab = Some(grab);
        }
    }
}

impl XdgDecorationHandler for ViWm {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // viwm manages the decoration but draws no frame or title bar.
        toplevel.with_pending_state(|state| state.decoration_mode = Some(Mode::ServerSide));
        // Preserve the usual initial configure on the first surface commit.
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: Mode) {
        self.new_decoration(toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.new_decoration(toplevel);
    }
}

delegate_xdg_shell!(ViWm);
delegate_xdg_decoration!(ViWm);

/// Should be called on `WlSurface::commit`
pub fn handle_popup_commit(popups: &mut PopupManager, surface: &WlSurface) {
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

fn remembered_window(page: &TabPage) -> Option<&Window> {
    page.focus
        .as_ref()
        .and_then(|surface| {
            page.layout.find(&|window| {
                window
                    .toplevel()
                    .is_some_and(|top| top.wl_surface() == surface)
            })
        })
        .or_else(|| page.layout.last())
}

impl ViWm {
    fn remove_mapped_toplevel(&mut self, surface: &ToplevelSurface, destroyed: bool) {
        let Some((output, index, window)) = self.workspaces.locate_window(surface.wl_surface())
        else {
            return;
        };
        let window = window.clone();
        let output = output.clone();
        if self.active_output() != Some(&output) {
            // The other monitor remains visible, but its lifecycle must never
            // change the seat's keyboard focus or the active monitor's layout.
            let workspace = self.workspaces.get_mut(&output).unwrap();
            let page = &mut workspace.tabs[index];
            let tab_id = page.id;
            page.layout.remove(&window);
            if page.fullscreen.as_ref() == Some(surface.wl_surface()) {
                page.fullscreen = None;
            }
            if page.focus.as_ref() == Some(surface.wl_surface()) {
                page.focus = remembered_window(page)
                    .and_then(Window::toplevel)
                    .map(|top| top.wl_surface().clone());
                if index == workspace.active_tab {
                    workspace.focused_title =
                        page.focus.as_ref().map(surface_title).unwrap_or_default();
                }
            }
            let visible = workspace.active_tab == index;
            if visible {
                self.space.unmap_elem(&window);
            }
            let time = Clock::<Monotonic>::new().now().as_millis();
            if destroyed {
                self.remove_closed_empty_tab(tab_id, time);
            }
            if visible {
                self.retile_output(&output);
                self.refresh_pointer(time);
            }
            return;
        }
        let was_focused = self.desktop_return_focus().as_ref() == Some(surface.wl_surface());
        let parent = surface.parent();
        let page = &mut self.workspaces.active.tabs[index];
        let tab_id = page.id;
        let was_fullscreen = page.fullscreen.as_ref() == Some(surface.wl_surface());
        let replacement =
            if index == self.workspaces.active.active_tab && (was_focused || was_fullscreen) {
                page.layout.close_neighbor(&window).cloned()
            } else {
                None
            };
        page.layout.remove(&window);
        if was_fullscreen {
            page.fullscreen = None;
        }
        if page.focus.as_ref() == Some(surface.wl_surface()) {
            page.focus = None;
        }
        if index != self.workspaces.active.active_tab {
            if destroyed {
                self.remove_closed_empty_tab(tab_id, Clock::<Monotonic>::new().now().as_millis());
            }
            return;
        }
        if was_focused {
            self.dismiss_popup_grab(Clock::<Monotonic>::new().now().as_millis());
        }
        self.space.unmap_elem(&window);
        if destroyed
            && self.remove_closed_empty_tab(tab_id, Clock::<Monotonic>::new().now().as_millis())
        {
            return;
        }
        self.retile();
        if was_focused || was_fullscreen {
            // A transient belongs to its parent, even when the final tile in
            // the split tree belongs to an unrelated app.
            let next = parent
                .as_ref()
                .and_then(|parent| self.window_on_tab(parent))
                .filter(|(owner, window)| {
                    *owner == index && self.space.element_location(window).is_some()
                })
                .map(|(_, window)| window)
                .cloned()
                .or(replacement)
                .or_else(|| self.tab().layout.last().cloned());
            let focus = next
                .as_ref()
                .and_then(|window| window.toplevel().map(|top| top.wl_surface().clone()));
            if self.desktop_hidden {
                // Store only the future desktop target, never focus it while locked.
                self.session_lock.replace_return_focus(focus);
                return;
            }
            if let Some(window) = next {
                self.space.raise_element(&window, true);
                if let Some(top) = window
                    .toplevel()
                    .filter(|top| top.is_initial_configure_sent())
                {
                    top.send_pending_configure();
                }
            }
            self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
        }
        self.refresh_pointer(Clock::<Monotonic>::new().now().as_millis());
    }

    pub(crate) fn commit_toplevel(&mut self, root: &WlSurface, is_root_commit: bool) {
        if is_root_commit && self.commit_pending_toplevel(root) {
            return;
        }
        let Some((output, index, window)) = self.workspaces.locate_window(root) else {
            return;
        };
        let buffer_removed = is_root_commit
            && with_renderer_surface_state(root, |state| state.buffer().is_none()).unwrap_or(false);
        if buffer_removed {
            // A null buffer unmaps the window, not its XDG role. Keep it
            // pending so a subsequent initial configure/attach can map it again.
            let window = window.clone();
            let top = window.toplevel().unwrap().clone();
            let previous_tab = self
                .workspaces
                .get(output)
                .map(|workspace| workspace.tabs[index].id);
            let output = output.clone();
            self.remove_mapped_toplevel(&top, false);
            if top.is_initial_configure_sent() {
                top.reset_initial_configure_sent();
            }
            self.pending_toplevels.insert(
                root.clone(),
                PendingToplevel {
                    window,
                    previous_tab,
                    output: Some(output),
                    fullscreen: false,
                },
            );
        } else {
            window.on_commit();
        }
    }

    fn commit_pending_toplevel(&mut self, surface: &WlSurface) -> bool {
        let Some(pending) = self.pending_toplevels.get(surface) else {
            return false;
        };
        if with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false) {
            let pending = self.pending_toplevels.remove(surface).unwrap();
            self.map_toplevel(pending);
        } else if !pending
            .window
            .toplevel()
            .unwrap()
            .is_initial_configure_sent()
        {
            self.configure_pending_toplevel(pending);
        }
        true
    }

    fn placement_anchor(&self) -> Option<&Window> {
        let focus = self.desktop_return_focus()?;
        let (index, window) = self.window_on_tab(&focus)?;
        (index == self.workspaces.active.active_tab).then_some(window)
    }

    fn pending_output(&self, pending: &PendingToplevel) -> Option<Output> {
        pending
            .output
            .as_ref()
            .filter(|output| {
                self.workspace_for_output(output).is_some()
                    && self.space.output_geometry(output).is_some()
            })
            .or_else(|| self.active_output())
            .cloned()
    }

    fn configure_pending_toplevel(&self, pending: &PendingToplevel) {
        let top = pending.window.toplevel().unwrap();
        if let Some(output) = self.pending_output(pending) {
            let Some(bounds) = self.tile_bounds_for_output(&output) else {
                top.send_configure();
                return;
            };
            let workspace = self.workspace_for_output(&output).unwrap();
            let active = self.active_output() == Some(&output);
            let placement = launch_placement(top.wl_surface(), false);
            let fullscreen = pending.fullscreen
                && !self.desktop_hidden
                && matches!(placement, None | Some(LaunchPlacement::Auto));
            if fullscreen {
                if let Some(full) = self.space.output_geometry(&output) {
                    configure_tile(top, full, true);
                }
            } else {
                // Compute a size without splitting the visible layout or taking its pending direction.
                let page = if !active {
                    pending
                        .previous_tab
                        .and_then(|id| workspace.tabs.iter().find(|page| page.id == id))
                        .unwrap_or_else(|| workspace.tab())
                } else {
                    workspace.tab()
                };
                if page.tabbed && !matches!(placement, Some(LaunchPlacement::Workspace)) {
                    configure_tile(top, bounds, false);
                    top.send_configure();
                    return;
                }
                let (mut preview, axis) = match placement {
                    Some(LaunchPlacement::Workspace) => (Layout::Empty, None),
                    Some(LaunchPlacement::Split(axis)) => (page.layout.clone(), Some(axis)),
                    None | Some(LaunchPlacement::Auto) => (page.layout.clone(), page.next_split),
                };
                preview.insert(
                    pending.window.clone(),
                    if active {
                        self.placement_anchor()
                    } else {
                        remembered_window(page)
                    },
                    bounds,
                    axis,
                );
                if let Some((_, tile)) = preview
                    .placements(bounds)
                    .into_iter()
                    .find(|(window, _)| window == &pending.window)
                {
                    configure_tile(top, inset_internal_edges(tile, bounds), false);
                }
            }
        }
        top.send_configure();
    }

    fn map_toplevel(&mut self, pending: PendingToplevel) {
        let time = Clock::<Monotonic>::new().now().as_millis();
        if let Some(output) = self.pending_output(&pending) {
            if self.active_output() != Some(&output) {
                self.map_background_toplevel(pending, &output, time);
                return;
            }
        }
        self.dismiss_popup_grab(time);
        let window = pending.window;
        window.on_commit();
        let top = window.toplevel().unwrap().wl_surface().clone();
        let placement = launch_placement(&top, true);
        if matches!(placement, Some(LaunchPlacement::Workspace)) {
            if self.desktop_hidden || self.seat.get_pointer().unwrap().is_grabbed() {
                // Do not displace an active grab or reveal a desktop under lock.
                let index = self.workspaces.active.active_tab + 1;
                let number = self.workspaces.next_number();
                self.workspaces
                    .active
                    .tabs
                    .insert(index, TabPage::new(number));
                let page = &mut self.workspaces.active.tabs[index];
                page.layout = Layout::Leaf(window);
                page.focus = Some(top);
                return;
            }
            self.new_tab(time);
        }
        let focused = self.placement_anchor().cloned();
        let bounds = self
            .tile_bounds()
            .unwrap_or_else(|| TileRect::new((0, 0).into(), (1, 1).into()));
        let activate = !self.desktop_hidden;
        let page = self.tab_mut();
        if activate {
            page.fullscreen = (pending.fullscreen
                && matches!(placement, None | Some(LaunchPlacement::Auto)))
            .then(|| top.clone());
        }
        let axis = match placement {
            Some(LaunchPlacement::Split(axis)) => Some(axis),
            Some(LaunchPlacement::Workspace) => None,
            None | Some(LaunchPlacement::Auto) if page.layout.last().is_some() => {
                page.next_split.take()
            }
            None | Some(LaunchPlacement::Auto) => None,
        };
        page.layout
            .insert(window.clone(), focused.as_ref(), bounds, axis);
        self.space.map_element(window, bounds.loc, activate);
        if activate {
            self.set_window_focus(Some(top.clone()), SERIAL_COUNTER.next_serial());
            if placement.is_some() {
                self.insert_on_launch_focus(top);
            }
        }
        self.retile();
        self.refresh_pointer(time);
    }

    fn map_background_toplevel(&mut self, pending: PendingToplevel, output: &Output, time: u32) {
        let Some(bounds) = self.tile_bounds_for_output(output) else {
            return;
        };
        let window = pending.window;
        window.on_commit();
        let root = window.toplevel().unwrap().wl_surface().clone();
        let placement = launch_placement(&root, true);
        let can_select = !self.desktop_hidden && !self.seat.get_pointer().unwrap().is_grabbed();
        let new_page = if matches!(placement, Some(LaunchPlacement::Workspace)) {
            self.workspaces.create_page(output, None)
        } else {
            None
        };
        let workspace = self.workspaces.get_mut(output).unwrap();
        let previous_tab = pending
            .previous_tab
            .and_then(|id| workspace.tabs.iter().position(|page| page.id == id));
        let target = new_page.or(previous_tab).unwrap_or(workspace.active_tab);
        let old_visible = workspace.active_tab;
        let select = matches!(placement, Some(LaunchPlacement::Workspace)) && can_select;
        if select {
            workspace.active_tab = target;
        }
        let visible = workspace.active_tab == target;
        let page = &mut workspace.tabs[target];
        let anchor = remembered_window(page).cloned();
        if visible && !self.desktop_hidden {
            page.fullscreen = None;
        }
        let axis = match placement {
            Some(LaunchPlacement::Split(axis)) => Some(axis),
            Some(LaunchPlacement::Workspace) => None,
            _ if anchor.is_some() => page.next_split.take(),
            _ => None,
        };
        page.layout
            .insert(window.clone(), anchor.as_ref(), bounds, axis);
        page.focus = Some(root.clone());
        if visible {
            workspace.focused_title = surface_title(&root);
        }
        if select {
            let old: Vec<_> = self
                .space
                .elements()
                .filter(|window| {
                    window.toplevel().is_some_and(|top| {
                        self.workspaces
                            .get(output)
                            .unwrap()
                            .window_on_tab(top.wl_surface())
                            .is_some_and(|(index, _)| index == old_visible)
                    })
                })
                .cloned()
                .collect();
            for old in old {
                self.space.unmap_elem(&old);
            }
        }
        if visible {
            self.space.map_element(window, bounds.loc, false);
            self.retile_output(output);
            self.refresh_pointer(time);
        }
        // The user deliberately selected a different monitor while this
        // client was starting. Preserve their existing keyboard focus/mode.
    }

    pub(crate) fn popup_window_root(&self, surface: &WlSurface) -> WlSurface {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.popups
            .find_popup(&root)
            .and_then(|popup| find_popup_root_surface(&popup).ok())
            .unwrap_or(root)
    }

    pub(crate) fn record_popup_input(&mut self, serial: Serial, surface: &WlSurface) {
        if self.desktop_hidden {
            return;
        }
        // Retain the press as well as the release when they arrive in one
        // dispatch, but do not grant input recorded on another toplevel.
        let root = self.popup_window_root(surface);
        if self.popup_input.len() == 8 {
            self.popup_input.pop_front();
        }
        self.popup_input.push_back((serial, root));
    }

    pub(crate) fn dismiss_popup_grab(&mut self, time: u32) {
        let Some(mut grab) = self.popup_grab.take() else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let pointer = self.seat.get_pointer().unwrap();
        let keyboard_owned = keyboard.has_grab(grab.serial());
        let pointer_owned = pointer.has_grab(grab.serial());
        if !keyboard_owned && !pointer_owned {
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let root = grab.ungrab(PopupUngrabStrategy::All);
        if keyboard_owned {
            keyboard.unset_grab(self);
        }
        if pointer_owned {
            pointer.unset_grab(self, serial, time);
        }
        if keyboard_owned && !self.desktop_hidden {
            let root = root.filter(|surface| {
                self.window_on_tab(surface)
                    .is_some_and(|(index, _)| index == self.workspaces.active.active_tab)
            });
            self.set_window_focus(root, serial);
        }
    }

    pub(crate) fn desktop_return_focus(&self) -> Option<WlSurface> {
        if self.desktop_hidden {
            return self.session_lock.return_focus().cloned();
        }
        if let Some(launcher) = &self.launcher_focus {
            return launcher.previous.clone();
        }
        self.seat
            .get_keyboard()
            .unwrap()
            .current_focus()
            .map(|surface| self.popup_window_root(&surface))
    }

    pub(crate) fn set_window_focus(&mut self, focus: Option<WlSurface>, serial: Serial) {
        if self.desktop_hidden && focus.is_some() {
            return;
        }
        if self.workspaces.iter().any(|owner| owner.tab().tabbed) {
            if let Some(surface) = focus.as_ref() {
                self.show_tab_target(surface);
            }
        }
        if let Some(launcher) = &mut self.launcher_focus {
            launcher.previous = focus;
            return;
        }
        if let Some(output) = focus.as_ref().and_then(|surface| {
            self.workspaces
                .locate_window(surface)
                .map(|(output, _, _)| output.clone())
        }) {
            if !self.activate_workspace(&output) {
                return;
            }
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus() != focus {
            self.last_directional_focus = None;
            self.command_error = None;
            // A pending command must not follow a click or newly opened window.
            self.modal_sequence = Default::default();
            self.focus_prefix_started = None;
            self.popup_input.clear();
        }
        let clearing = focus.is_none();
        keyboard.set_focus(self, focus, serial);
        // Smithay 0.7 reports new focus via SeatHandler, but does not call
        // that handler for a successful transition to no keyboard focus.
        if clearing && keyboard.current_focus().is_none() {
            self.workspaces.active.focused_title.clear();
        }
    }

    pub(crate) fn refresh_focused_title(&mut self, focused: Option<&WlSurface>) {
        self.workspaces.active.focused_title = focused
            .map(|focus| self.popup_window_root(focus))
            .and_then(|root| {
                let (index, _) = self.window_on_tab(&root)?;
                if index != self.workspaces.active.active_tab {
                    return None;
                }
                Some(surface_title(&root))
            })
            .unwrap_or_default();
    }

    pub(crate) fn new_tab(&mut self, time: u32) {
        if self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        if let Some(index) = self.workspaces.create_page(&output, None) {
            self.select_tab(index, time);
        }
    }

    /// Select an existing numbered workspace on its owning output, or
    /// create an empty workspace on the currently focused output.
    pub(crate) fn select_workspace_number(&mut self, number: u32, time: u32) {
        if number == 0
            || self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return;
        }
        let Some(current) = self.active_output().cloned() else {
            return;
        };
        if let Some((output, index)) = self.workspaces.locate_number(number) {
            let output = output.clone();
            if output != current {
                if !self.activate_workspace(&output) {
                    return;
                }
                if index == self.workspaces.active.active_tab {
                    self.focus_selected_workspace(time);
                    return;
                }
            }
            self.select_tab(index, time);
        } else if let Some(index) = self.workspaces.create_page(&current, Some(number)) {
            self.select_tab(index, time);
        }
    }

    /// Move a focused window to a numbered workspace without following it.
    /// A hidden workspace stays hidden; a visible destination on another
    /// output is retiled without stealing the seat's focus.
    pub(crate) fn move_focused_to_workspace(&mut self, number: u32, time: u32) {
        if number == 0
            || self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.tab().number == number
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.is_grabbed() && !self.ime_has_grab() {
            return;
        }
        let Some(source) = self.active_output().cloned() else {
            return;
        };
        let Some(surface) = keyboard.current_focus() else {
            return;
        };
        let Some((origin, window)) = self.window_on_tab(&surface) else {
            return;
        };
        if origin != self.workspaces.active.active_tab {
            return;
        }
        let window = window.clone();
        let (destination, index) =
            if let Some((output, index)) = self.workspaces.locate_number(number) {
                (output.clone(), index)
            } else {
                let Some(index) = self.workspaces.create_page(&source, Some(number)) else {
                    return;
                };
                (source.clone(), index)
            };
        let Some(bounds) = self.tile_bounds_for_output(&destination) else {
            return;
        };

        let replacement = self.tab().layout.close_neighbor(&window).cloned();
        let page = self.tab_mut();
        page.layout.remove(&window);
        if page.fullscreen.as_ref() == Some(&surface) {
            page.fullscreen = None;
        }
        let next = replacement.or_else(|| page.layout.last().cloned());
        let focus = next
            .as_ref()
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        page.focus = focus.clone();
        self.space.unmap_elem(&window);
        window.set_activated(false);
        if let Some(top) = window
            .toplevel()
            .filter(|top| top.is_initial_configure_sent())
        {
            top.send_pending_configure();
        }

        let owner = self.workspaces.get_mut(&destination).unwrap();
        let visible = owner.active_tab == index;
        let target = &mut owner.tabs[index];
        let anchor = remembered_window(target).cloned();
        target.fullscreen = None;
        target.layout.insert(window, anchor.as_ref(), bounds, None);
        target.focus = Some(surface.clone());
        if visible {
            owner.focused_title = surface_title(&surface);
            self.retile_output(&destination);
        }
        self.retile_output(&source);
        if let Some(next) = next {
            self.space.raise_element(&next, true);
        }
        self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
        self.last_directional_focus = None;
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.refresh_pointer(time);
    }

    /// Reveal a selected window only in its visible workspace. No work is
    /// needed on the normal tiled path or when focus stays on the same tab.
    fn show_tab_target(&mut self, surface: &WlSurface) {
        let Some((output, index, window)) = self.workspaces.locate_window(surface) else {
            return;
        };
        let workspace = self.workspaces.get(output).unwrap();
        if index != workspace.active_tab
            || !workspace.tab().tabbed
            || workspace.tab().fullscreen.is_some()
            || workspace.tab().focus.as_ref() == Some(surface)
        {
            return;
        }
        let output = output.clone();
        let window = window.clone();
        self.workspaces.get_mut(&output).unwrap().tab_mut().focus = Some(surface.clone());
        self.retile_output(&output);
        self.space.raise_element(&window, true);
    }

    fn can_change_tab_view(&self) -> bool {
        !self.desktop_hidden
            && self.launcher_focus.is_none()
            && self.tab().fullscreen.is_none()
            && !self.seat.get_pointer().unwrap().is_grabbed()
            && (!self.seat.get_keyboard().unwrap().is_grabbed() || self.ime_has_grab())
    }

    pub(crate) fn toggle_tabbed(&mut self, time: u32) {
        if !self.can_change_tab_view() {
            return;
        }
        let focus = self.desktop_return_focus().filter(|surface| {
            self.window_on_tab(surface)
                .is_some_and(|(index, _)| index == self.workspaces.active.active_tab)
        });
        let page = self.tab_mut();
        if focus.is_some() {
            page.focus = focus;
        }
        page.tabbed = !page.tabbed;
        self.last_directional_focus = None;
        self.retile();
        self.focus_selected_workspace(time);
    }

    /// gt/gT cycle windows inside the current workspace's tabbed view;
    /// switching numbered workspaces is a separate action.
    pub(crate) fn cycle_tab(&mut self, backwards: bool, time: u32) {
        if !self.tab().tabbed || !self.can_change_tab_view() {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let placed = self.tab().layout.placements(bounds);
        let Some(current) = remembered_window(self.tab()) else {
            return;
        };
        let Some(index) = placed.iter().position(|(window, _)| window == current) else {
            return;
        };
        let count = placed.len();
        if count < 2 {
            return;
        }
        let step = if backwards { count - 1 } else { 1 };
        let target = placed[(index + step) % count].0.clone();
        let surface = target.toplevel().map(|top| top.wl_surface().clone());
        self.set_window_focus(surface, SERIAL_COUNTER.next_serial());
        self.space.raise_element(&target, true);
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.refresh_pointer(time);
    }

    pub(crate) fn cycle_workspace(&mut self, backwards: bool, time: u32) {
        if self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        self.select_tab(self.adjacent_tab(backwards), time);
    }

    fn adjacent_tab(&self, backwards: bool) -> usize {
        let count = self.workspaces.active.tabs.len();
        let step = if backwards { count - 1 } else { 1 };
        (self.workspaces.active.active_tab + step) % count
    }

    pub(crate) fn move_focused_to_tab(&mut self, backwards: bool, time: u32) {
        if self.desktop_hidden
            || self.workspaces.active.tabs.len() < 2
            || self.tab().fullscreen.is_some()
        {
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        if (keyboard.is_grabbed() && !self.ime_has_grab())
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let Some(surface) = keyboard.current_focus() else {
            return;
        };
        let Some((origin, window)) = self.window_on_tab(&surface) else {
            return;
        };
        if origin != self.workspaces.active.active_tab {
            return;
        }
        let window = window.clone();
        let index = self.adjacent_tab(backwards);
        self.tab_mut().layout.remove(&window);
        let destination = &mut self.workspaces.active.tabs[index];
        destination.fullscreen = None;
        let anchor = remembered_window(destination).cloned();
        let axis = anchor.as_ref().and_then(|_| destination.next_split.take());
        destination
            .layout
            .insert(window, anchor.as_ref(), bounds, axis);
        destination.focus = Some(surface);
        self.select_tab(index, time);
    }

    /// Only permanently closed windows remove a non-first empty tab. A
    /// null-buffer unmap can remap, so remember the former tab until destruction.
    fn remove_closed_empty_tab(&mut self, id: u64, time: u32) -> bool {
        let Some((output, index)) = self.workspaces.locate_tab(id) else {
            return false;
        };
        let output = output.clone();
        if index == 0
            || self.workspaces.get(&output).unwrap().tabs[index]
                .layout
                .last()
                .is_some()
            || self
                .pending_toplevels
                .values()
                .any(|pending| pending.previous_tab == Some(id))
        {
            return false;
        }
        let selected = self.workspaces.get(&output).unwrap().active_tab == index;
        let active = self.active_output() == Some(&output);
        if selected {
            if active {
                self.select_tab(index - 1, time);
            } else {
                self.workspaces.get_mut(&output).unwrap().active_tab = index - 1;
            }
        }
        let workspace = self.workspaces.get_mut(&output).unwrap();
        workspace.tabs.remove(index);
        if workspace.active_tab > index {
            workspace.active_tab -= 1;
        }
        if selected && !active {
            self.retile_output(&output);
            self.refresh_pointer(time);
        }
        true
    }

    pub(crate) fn close_empty_tab(&mut self, time: u32) {
        if self.workspaces.active.tabs.len() == 1
            || self.tab().layout.last().is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return;
        }
        let old = self.workspaces.active.active_tab;
        let neighbor = if old + 1 == self.workspaces.active.tabs.len() {
            old - 1
        } else {
            old + 1
        };
        self.select_tab(neighbor, time);
        self.workspaces.active.tabs.remove(old);
        if neighbor > old {
            self.workspaces.active.active_tab -= 1;
        }
    }

    pub(crate) fn select_tab(&mut self, index: usize, time: u32) {
        if index == self.workspaces.active.active_tab {
            return;
        }
        if let Some(surface) = self.desktop_return_focus().filter(|surface| {
            self.window_on_tab(surface)
                .is_some_and(|(owner, _)| owner == self.workspaces.active.active_tab)
        }) {
            self.tab_mut().focus = Some(surface);
        }
        // Unmap only windows owned by this output. Windows on a different
        // monitor stay mapped even if a popup overlaps the active monitor.
        let old: Vec<_> = self
            .space
            .elements()
            .filter(|window| {
                window
                    .toplevel()
                    .is_some_and(|top| self.window_on_tab(top.wl_surface()).is_some())
            })
            .cloned()
            .collect();
        for window in old {
            window.set_activated(false);
            if let Some(top) = window
                .toplevel()
                .filter(|top| top.is_initial_configure_sent())
            {
                top.send_pending_configure();
            }
            self.space.unmap_elem(&window);
        }
        self.workspaces.active.active_tab = index;
        self.retile();
        self.focus_selected_workspace(time);
    }

    fn focus_selected_workspace(&mut self, time: u32) {
        let focus = self
            .tab()
            .fullscreen
            .as_ref()
            .and_then(|surface| self.window_on_tab(surface).map(|(_, window)| window))
            .or_else(|| remembered_window(self.tab()))
            .cloned();
        let surface = focus
            .as_ref()
            .and_then(|window| window.toplevel().map(|top| top.wl_surface().clone()));
        if let Some(window) = focus {
            self.space.raise_element(&window, true);
        } else {
            for window in self.space.elements() {
                window.set_activated(false);
            }
        }
        if self.desktop_hidden {
            self.session_lock.replace_return_focus(surface);
        } else {
            self.set_window_focus(surface, SERIAL_COUNTER.next_serial());
        }
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.refresh_pointer(time);
    }

    pub(crate) fn refresh_pointer(&mut self, time: u32) {
        if self.desktop_hidden || self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.seat.get_pointer().unwrap();
        let location =
            crate::output::clamp_pointer(self.pointer_geometry(), pointer.current_location())
                .unwrap_or_else(|| pointer.current_location());
        let under = self.surface_under(location);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial,
                time,
            },
        );
        pointer.frame(self);
        self.sync_cursor_output();
    }

    fn tile_bounds(&self) -> Option<TileRect> {
        self.tile_bounds_for_output(self.active_output()?)
    }

    fn tile_bounds_for_output(&self, output: &Output) -> Option<TileRect> {
        let mut bounds = self.space.output_geometry(output)?;
        let top = crate::toolbar::height(bounds.size.h);
        bounds.loc.y += top;
        bounds.size.h -= top;
        (bounds.size.w > 0 && bounds.size.h > 0).then_some(bounds)
    }

    fn focused_tile<'a>(&self, placed: &'a [(Window, TileRect)]) -> Option<&'a Window> {
        let surface = self.seat.get_keyboard()?.current_focus()?;
        placed.iter().map(|(window, _)| window).find(|window| {
            window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == &surface)
        })
    }

    pub(crate) fn close_focused_window(&self) -> bool {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        if self.desktop_hidden || (keyboard.is_grabbed() && !self.ime_has_grab()) {
            return false;
        }
        let Some(focus) = keyboard.current_focus() else {
            return false;
        };
        if let Some((_, window)) = self
            .window_on_tab(&focus)
            .filter(|(index, _)| *index == self.workspaces.active.active_tab)
        {
            if let Some(top) = window.toplevel().filter(|top| top.alive()) {
                top.send_close();
                return true;
            }
        }
        false
    }

    pub(crate) fn resize_focused_size(&mut self, axis: Axis, grow: bool, time: u32) {
        if self.tab().fullscreen.is_some() || self.tab().tabbed {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let placed = self.tab().layout.placements(bounds);
        let Some(focused) = self.focused_tile(&placed) else {
            return;
        };
        if self.tab_mut().layout.resize_size(focused, axis, grow) {
            self.last_directional_focus = None;
            self.retile();
            self.refresh_pointer(time);
        }
    }

    pub(crate) fn equalize_tiles(&mut self, time: u32) {
        if self.tab().fullscreen.is_some() || self.tab().tabbed {
            return;
        }
        self.tab_mut().layout.equalize();
        self.last_directional_focus = None;
        self.retile();
        self.refresh_pointer(time);
    }

    pub(crate) fn select_neighbor(&mut self, direction: Direction, swap: bool, time: u32) {
        if let Some(fullscreen) = self.tab().fullscreen.as_ref() {
            // Fullscreen blocks local splits/moves, not focus to another
            // output. On a single monitor this remains a no-op.
            if !swap {
                if let (Some(bounds), Some((_, window))) = (
                    self.active_output_geometry(),
                    self.window_on_tab(fullscreen),
                ) {
                    let window = window.clone();
                    let placed = [(window.clone(), bounds)];
                    self.move_or_focus_output(&placed, Some(&window), direction, false, time);
                }
            }
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        if self.tab().tabbed {
            if let Some(window) = remembered_window(self.tab()).cloned() {
                let placed = [(window.clone(), bounds)];
                self.move_or_focus_output(&placed, Some(&window), direction, swap, time);
            } else if !swap {
                self.move_or_focus_output(&[], None, direction, false, time);
            }
            return;
        }
        let placed = self.tab().layout.placements(bounds);
        let focused = self.focused_tile(&placed);
        let origin = focused
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        // A real neighbor within this monitor takes priority. At its edge,
        // try another output before local edge promotion or focus wrapping.
        if neighbor(&placed, focused, direction).is_none()
            && self.move_or_focus_output(&placed, focused, direction, swap, time)
        {
            return;
        }
        let target = if swap {
            self.last_directional_focus = None;
            neighbor(&placed, focused, direction)
        } else {
            let preferred =
                self.last_directional_focus
                    .as_ref()
                    .and_then(|(previous, from, to)| {
                        if previous.opposite() == direction && origin.as_ref() == Some(to) {
                            placed
                                .iter()
                                .find(|(window, _)| {
                                    window
                                        .toplevel()
                                        .is_some_and(|top| top.wl_surface() == from)
                                })
                                .map(|(window, _)| window)
                        } else {
                            None
                        }
                    });
            focus_neighbor(&placed, focused, direction, preferred)
        };
        if swap {
            if let Some(focused) = focused {
                let origin_rect = placed.iter().find(|(w, _)| w == focused).unwrap().1;
                let changed = if let Some(target) = target {
                    let target_rect = placed.iter().find(|(w, _)| w == target).unwrap().1;
                    self.tab_mut().layout.move_toward(
                        focused,
                        target,
                        bounds,
                        origin_rect,
                        target_rect,
                        direction,
                    );
                    true
                } else {
                    self.tab_mut().layout.move_to_outer_edge(
                        focused,
                        bounds,
                        origin_rect,
                        direction,
                    )
                };
                // Keyboard focus follows the moved window, and the pointer
                // is retargeted to whichever tile is under it.
                if changed {
                    self.retile();
                    self.refresh_pointer(time);
                }
            }
            return;
        }
        let Some(target) = target else {
            return;
        };
        self.space.raise_element(target, true);
        let destination = target.toplevel().map(|top| top.wl_surface().clone());
        self.set_window_focus(destination.clone(), SERIAL_COUNTER.next_serial());
        if let (Some(from), Some(to)) = (origin, destination) {
            if self
                .seat
                .get_keyboard()
                .and_then(|key| key.current_focus())
                .as_ref()
                == Some(&to)
            {
                self.last_directional_focus = Some((direction, from, to));
            }
        }
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
    }

    fn move_or_focus_output(
        &mut self,
        placed: &[(Window, TileRect)],
        focused: Option<&Window>,
        direction: Direction,
        move_window: bool,
        time: u32,
    ) -> bool {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || (move_window && focused.is_none())
        {
            return false;
        }
        let Some(source) = self.active_output().cloned() else {
            return false;
        };
        let Some(bounds) = self.active_output_geometry() else {
            return false;
        };
        // The one-output path allocates nothing extra.
        if !self.space.outputs().any(|output| output != &source) {
            return false;
        }
        let origin = placed
            .iter()
            .find(|(window, _)| Some(window) == focused)
            .map(|(_, tile)| *tile)
            .unwrap_or(bounds);
        let candidates: Vec<_> = self
            .space
            .outputs()
            .filter(|output| *output != &source)
            .filter_map(|output| Some((output.clone(), self.space.output_geometry(output)?)))
            .collect();
        let Some(destination) = neighbor_from(&candidates, origin, direction, None).cloned() else {
            return false;
        };
        let Some(dest_bounds) = self.tile_bounds_for_output(&destination) else {
            return false;
        };
        let Some(workspace) = self.workspace_for_output(&destination) else {
            return false;
        };
        let dest_placed = if workspace.tab().tabbed && workspace.tab().fullscreen.is_none() {
            remembered_window(workspace.tab())
                .map(|window| vec![(window.clone(), dest_bounds)])
                .unwrap_or_default()
        } else {
            workspace.tab().layout.placements(dest_bounds)
        };
        let from = focused
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        let preferred = self
            .last_directional_focus
            .as_ref()
            .and_then(|(previous, begin, end)| {
                (previous.opposite() == direction && from.as_ref() == Some(end)).then_some(begin)
            })
            .and_then(|begin| {
                dest_placed.iter().find(|(window, _)| {
                    window
                        .toplevel()
                        .is_some_and(|top| top.wl_surface() == begin)
                })
            })
            .map(|(window, _)| window);
        let target = if move_window {
            entry_neighbor(&dest_placed, origin, direction)
        } else if let Some(fullscreen) = workspace.tab().fullscreen.as_ref() {
            dest_placed
                .iter()
                .find(|(window, _)| {
                    window
                        .toplevel()
                        .is_some_and(|top| top.wl_surface() == fullscreen)
                })
                .map(|(window, _)| window)
        } else {
            neighbor_from(&dest_placed, origin, direction, preferred)
                .or_else(|| remembered_window(workspace.tab()))
        }
        .cloned();

        if move_window {
            let window = focused.unwrap().clone();
            self.tab_mut().layout.remove(&window);
            self.tab_mut().focus = None;
            self.retile_output(&source);
            let workspace = self.workspaces.get_mut(&destination).unwrap();
            let page = workspace.tab_mut();
            page.fullscreen = None;
            page.layout.insert_at_edge(
                window.clone(),
                target.as_ref(),
                dest_bounds,
                direction.opposite(),
            );
            page.focus = from.clone();
            self.retile_output(&destination);
            if !self.activate_workspace(&destination) {
                return false;
            }
            self.space.raise_element(&window, true);
            self.set_window_focus(from.clone(), SERIAL_COUNTER.next_serial());
            self.refresh_focused_title(from.as_ref());
        } else {
            if !self.activate_workspace(&destination) {
                return false;
            }
            let surface = target
                .as_ref()
                .and_then(Window::toplevel)
                .map(|top| top.wl_surface().clone());
            if let Some(window) = target {
                self.space.raise_element(&window, true);
            } else {
                for window in self.space.elements() {
                    window.set_activated(false);
                }
            }
            self.set_window_focus(surface.clone(), SERIAL_COUNTER.next_serial());
            if let (Some(from), Some(to)) = (from, surface) {
                self.last_directional_focus = Some((direction, from, to));
            }
        }
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.refresh_pointer(time);
        true
    }

    pub(crate) fn toggle_fullscreen(&mut self, time: u32) {
        let target = if self.tab().fullscreen.is_some() {
            None
        } else {
            let Some(surface) = self.seat.get_keyboard().and_then(|key| key.current_focus()) else {
                return;
            };
            if !self
                .window_on_tab(&surface)
                .is_some_and(|(index, _)| index == self.workspaces.active.active_tab)
            {
                return;
            }
            Some(surface)
        };
        self.set_fullscreen(target, time);
    }

    fn client_fullscreen(&mut self, surface: ToplevelSurface, enabled: bool) {
        let root = surface.wl_surface();
        if let Some(pending) = self.pending_toplevels.get_mut(root) {
            pending.fullscreen = enabled;
            if surface.is_initial_configure_sent() {
                self.configure_pending_toplevel(&self.pending_toplevels[root]);
            }
            return;
        }
        let focused = self.seat.get_keyboard().and_then(|key| key.current_focus());
        let current = self.tab().fullscreen.as_ref() == Some(root);
        let is_active = self
            .window_on_tab(root)
            .is_some_and(|(index, _)| index == self.workspaces.active.active_tab);
        if is_active
            && current != enabled
            && (!enabled || focused.as_ref() == Some(root))
            && self.set_fullscreen(
                enabled.then(|| root.clone()),
                Clock::<Monotonic>::new().now().as_millis(),
            )
        {
            return;
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn set_fullscreen(&mut self, target: Option<WlSurface>, time: u32) -> bool {
        if self.desktop_hidden
            || self.seat.get_keyboard().unwrap().is_grabbed()
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return false;
        }
        self.tab_mut().fullscreen = target;
        self.retile();
        self.refresh_pointer(time);
        true
    }

    pub(crate) fn retile(&mut self) {
        if let Some(output) = self.active_output().cloned() {
            self.retile_output(&output);
        }
    }

    pub(crate) fn retile_output(&mut self, output: &Output) {
        let Some(full) = self.space.output_geometry(output) else {
            return;
        };
        let Some(bounds) = self.tile_bounds_for_output(output) else {
            return;
        };
        let Some(workspace) = self.workspace_for_output(output) else {
            return;
        };
        let fullscreen = workspace.tab().fullscreen.clone();
        let tab_target = if workspace.tab().tabbed && fullscreen.is_none() {
            remembered_window(workspace.tab())
                .and_then(Window::toplevel)
                .map(|top| top.wl_surface().clone())
        } else {
            None
        };
        let placements = workspace.tab().layout.placements(bounds);
        for (window, tile) in placements {
            let Some(top) = window.toplevel() else {
                continue;
            };
            let expanded = fullscreen.as_ref() == Some(top.wl_surface());
            let selected_tab = tab_target.as_ref() == Some(top.wl_surface());
            let tile = if expanded {
                full
            } else if selected_tab {
                bounds
            } else {
                inset_internal_edges(tile, bounds)
            };
            if (fullscreen.is_some() && !expanded) || (tab_target.is_some() && !selected_tab) {
                window.set_activated(false);
                self.space.unmap_elem(&window);
            } else if self.space.element_location(&window) != Some(tile.loc) {
                self.space.map_element(window.clone(), tile.loc, false);
            }
            configure_tile(top, tile, expanded);
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.refresh_idle_inhibition();
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some((output, _, window)) = self.workspaces.locate_window(&root) else {
            return;
        };
        let Some(output_geo) = self.space.output_geometry(output) else {
            return;
        };
        let Some(window_geo) = self.space.element_geometry(window) else {
            return;
        };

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

fn surface_title(root: &WlSurface) -> String {
    with_states(root, |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let state = data.lock().unwrap();
        state.title.as_deref().map(crate::toolbar::display_title)
    })
    .unwrap_or_default()
}

fn configure_tile(top: &ToplevelSurface, tile: TileRect, expanded: bool) {
    top.with_pending_state(|state| {
        state.size = Some(tile.size);
        if expanded {
            state.states.set(xdg_toplevel::State::Fullscreen);
        } else {
            state.states.unset(xdg_toplevel::State::Fullscreen);
        }
        for edge in [
            xdg_toplevel::State::TiledLeft,
            xdg_toplevel::State::TiledRight,
            xdg_toplevel::State::TiledTop,
            xdg_toplevel::State::TiledBottom,
        ] {
            if expanded {
                state.states.unset(edge);
            } else {
                state.states.set(edge);
            }
        }
    });
}
