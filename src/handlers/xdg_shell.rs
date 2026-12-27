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
    floating::FloatGeometry,
    launch_route::{launch_origin, launch_origin_tab, LaunchIntent, LaunchPlacement},
    layout::{
        entry_neighbor, focus_neighbor, inset_internal_edges, neighbor, neighbor_from, Axis,
        Direction, Layout, TileRect,
    },
    output::{ExpansionMode, OutputWorkspace, TabPage, WindowExpansion},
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
        self.apply_float_rule(root);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.apply_float_rule(surface.wl_surface());
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .insert_if_missing(|| ToplevelCreated(std::time::Instant::now()));
        });
        let origin_tab = launch_origin_tab(surface.wl_surface()).or_else(|| {
            let parent = surface.parent()?;
            let (output, index, _) = self.workspaces.locate_window(&parent)?;
            Some(self.workspaces.get(output)?.tabs[index].id)
        });
        let output = origin_tab
            .and_then(|id| self.workspaces.locate_tab(id))
            .map(|(output, _)| output.clone())
            .or_else(|| launch_origin(surface.wl_surface()))
            .filter(|output| self.workspace_for_output(output).is_some())
            .or_else(|| self.active_output().cloned());
        self.pending_toplevels.insert(
            surface.wl_surface().clone(),
            PendingToplevel {
                window: Window::new_wayland_window(surface),
                routed_intent: None,
                previous_tab: None,
                origin_tab,
                previous_floating: None,
                output,
                fullscreen: false,
            },
        );
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let time = Clock::<Monotonic>::new().now().as_millis();
        if let Some(pending) = self.pending_toplevels.remove(surface.wl_surface()) {
            if self
                .workspaces
                .locate_window(surface.wl_surface())
                .is_some()
            {
                // A voluntarily unmapped minimized client retains its slot
                // until actual destruction or an explicit restore.
                self.remove_mapped_toplevel(&surface, true);
            } else if let Some(id) = pending.previous_tab {
                self.remove_closed_empty_tab(id, time);
            }
            self.prune_hidden_workspaces();
        } else {
            self.remove_mapped_toplevel(&surface, true);
        }
        self.finish_close_batch(time);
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

struct ToplevelCreated(std::time::Instant);

fn remembered_window(page: &TabPage) -> Option<&Window> {
    page.focus
        .as_ref()
        .and_then(|surface| {
            page.find_window(&|window| {
                window
                    .toplevel()
                    .is_some_and(|top| top.wl_surface() == surface)
            })
        })
        .or_else(|| page.last_window())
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
            page.remove_window(&window);
            if page.expanded_surface() == Some(surface.wl_surface()) {
                page.expansion = None;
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
        let was_fullscreen = page.expanded_surface() == Some(surface.wl_surface());
        let replacement =
            if index == self.workspaces.active.active_tab && (was_focused || was_fullscreen) {
                page.layout.close_neighbor(&window).cloned()
            } else {
                None
            };
        page.remove_window(&window);
        if was_fullscreen {
            page.expansion = None;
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
                .or_else(|| self.tab().last_window().cloned());
            let focus = next
                .as_ref()
                .and_then(|window| window.toplevel().map(|top| top.wl_surface().clone()));
            if self.desktop_hidden {
                // Store only the future desktop target, never focus it while locked.
                self.session_lock.replace_return_focus(focus);
                return;
            }
            if let Some(window) = next {
                self.raise_window(&window);
                if let Some(top) = window
                    .toplevel()
                    .filter(|top| top.is_initial_configure_sent())
                {
                    top.send_pending_configure();
                }
            }
            self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
            self.follow_window_focus(Clock::<Monotonic>::new().now().as_millis());
        } else {
            self.refresh_pointer(Clock::<Monotonic>::new().now().as_millis());
        }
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
            let previous_floating = self
                .workspaces
                .get(output)
                .and_then(|workspace| workspace.tabs[index].floating_geometry(&window));
            let minimized = self
                .workspaces
                .get(output)
                .is_some_and(|owner| owner.tabs[index].is_minimized(&window));
            let output = output.clone();
            if !minimized {
                self.remove_mapped_toplevel(&top, false);
            }
            if top.is_initial_configure_sent() {
                top.reset_initial_configure_sent();
            }
            self.pending_toplevels.insert(
                root.clone(),
                PendingToplevel {
                    window,
                    routed_intent: None,
                    previous_tab,
                    origin_tab: None,
                    previous_floating,
                    output: Some(output),
                    fullscreen: false,
                },
            );
        } else {
            window.on_commit();
            crate::layout_trace::committed(window);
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
        (index == self.workspaces.active.active_tab && !self.tab().is_minimized(window))
            .then_some(window)
    }

    fn pending_output(&self, pending: &PendingToplevel) -> Option<Output> {
        pending
            .target_tab()
            .and_then(|id| {
                self.workspaces
                    .locate_tab(id)
                    .map(|(output, _)| output.clone())
            })
            .or_else(|| {
                pending
                    .output
                    .as_ref()
                    .filter(|output| {
                        self.workspace_for_output(output).is_some()
                            && self.space.output_geometry(output).is_some()
                    })
                    .or_else(|| self.active_output())
                    .cloned()
            })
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
            let placement = pending.placement(false);
            let fullscreen = pending.fullscreen
                && !self.desktop_hidden
                && matches!(placement, None | Some(LaunchPlacement::Auto));
            if fullscreen {
                if let Some(full) = self.space.output_geometry(&output) {
                    configure_window(top, full, true, false);
                }
            } else if let Some(geometry) = pending_float(pending, bounds, placement) {
                configure_window(top, geometry.resolve(bounds), false, true);
            } else {
                // Compute a size without splitting the visible layout or taking its pending direction.
                let page = pending
                    .target_tab()
                    .and_then(|id| workspace.tabs.iter().find(|page| page.id == id))
                    .unwrap_or_else(|| workspace.tab());
                let (mut preview, axis) = match placement {
                    Some(LaunchPlacement::Workspace | LaunchPlacement::Tab) => {
                        (Layout::Empty, None)
                    }
                    Some(LaunchPlacement::Split(axis)) => (page.layout.clone(), Some(axis)),
                    None | Some(LaunchPlacement::Auto) => (page.layout.clone(), page.next_split),
                };
                preview.insert(
                    pending.window.clone(),
                    if active && page.id == self.tab().id {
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
                    configure_window(top, inset_internal_edges(tile, bounds), false, false);
                }
            }
        }
        top.send_configure();
    }

    /// Associate a verified activation capability with a fresh toplevel
    /// created on an existing Wayland connection. An older window is only
    /// activated, never moved. A late activation can arrive after first
    /// mapping; reinsert that fresh window using its explicit launch intent.
    pub(crate) fn apply_routed_activation(
        &mut self,
        surface: &WlSurface,
        intent: std::sync::Arc<LaunchIntent>,
    ) -> bool {
        if intent.placement(false).is_none() {
            crate::launch_route::trace(format_args!("route {}: already placed", intent.id));
            return false; // The dedicated launch socket already placed it.
        }
        let fresh = with_states(surface, |states| {
            states
                .data_map
                .get::<ToplevelCreated>()
                .is_some_and(|created| created.0 >= intent.created)
        });
        if !fresh {
            crate::launch_route::trace(format_args!("route {}: target predates launch", intent.id));
            // Activation of an existing toplevel is not a newly opened window.
            intent.placement(true);
            return false;
        }
        if let Some(pending) = self.pending_toplevels.get_mut(surface) {
            if pending.previous_tab.is_some() {
                return false; // A remap is not a fresh launch.
            }
            crate::launch_route::trace(format_args!("route {}: pending placement", intent.id));
            pending.origin_tab = intent.tab_id;
            pending.output = intent.output.clone();
            pending.routed_intent = Some(intent);
            let pending = self.pending_toplevels.get(surface).unwrap();
            if pending
                .window
                .toplevel()
                .unwrap()
                .is_initial_configure_sent()
            {
                self.configure_pending_toplevel(pending);
            }
            return true;
        }
        let Some((owner, index, window)) = self.workspaces.locate_window(surface) else {
            return false;
        };
        // An automatic placement has already done what :app asks for when
        // it is in the originating tab. Avoid a needless reconfiguration.
        let page = &self.workspaces.get(owner).unwrap().tabs[index];
        if page.is_minimized(window) {
            intent.placement(true);
            return false;
        }
        if intent.placement(false) == Some(LaunchPlacement::Auto) && Some(page.id) == intent.tab_id
        {
            intent.placement(true);
            return false;
        }
        crate::launch_route::trace(format_args!("route {}: late placement", intent.id));
        let previous_floating = page.floating_geometry(window);
        let fullscreen = page.expanded_surface() == Some(surface) && page.client_fullscreen();
        let window = window.clone();
        let top = window.toplevel().unwrap().clone();
        self.remove_mapped_toplevel(&top, false);
        let pending = PendingToplevel {
            window,
            routed_intent: Some(intent.clone()),
            previous_tab: None,
            origin_tab: intent.tab_id,
            previous_floating,
            output: intent.output.clone(),
            fullscreen,
        };
        self.map_toplevel(pending);
        true
    }

    fn map_toplevel(&mut self, pending: PendingToplevel) {
        let root = pending.window.toplevel().unwrap().wl_surface();
        if self
            .workspaces
            .locate_window(root)
            .is_some_and(|(output, index, window)| {
                self.workspaces.get(output).unwrap().tabs[index].is_minimized(window)
            })
        {
            // Still minimized: accept the client's remapped buffer without
            // inserting or exposing a second visible instance.
            pending.window.on_commit();
            return;
        }
        let time = Clock::<Monotonic>::new().now().as_millis();
        let origin = pending.target_tab();
        if let Some(output) = self.pending_output(&pending) {
            let hidden_tab = origin.is_some_and(|id| {
                self.workspaces
                    .locate_tab(id)
                    .is_some_and(|(owner, index)| {
                        owner == &output && self.workspaces.get(owner).unwrap().active_tab != index
                    })
            });
            if self.active_output() != Some(&output) || hidden_tab {
                self.map_background_toplevel(pending, &output, time);
                return;
            }
        }
        self.dismiss_popup_grab(time);
        let bounds = self
            .tile_bounds()
            .unwrap_or_else(|| TileRect::new((0, 0).into(), (1, 1).into()));
        let top = pending.window.toplevel().unwrap().wl_surface().clone();
        let placement = pending.placement(true);
        let floating = pending_float(&pending, bounds, placement);
        if floating.is_some() || matches!(placement, Some(LaunchPlacement::Split(_))) {
            mark_float_rule_handled(pending.window.toplevel().unwrap().wl_surface());
        }
        let window = pending.window;
        window.on_commit();
        if matches!(
            placement,
            Some(LaunchPlacement::Workspace | LaunchPlacement::Tab)
        ) {
            let Some(output) = self.active_output().cloned() else {
                return;
            };
            let index = match placement {
                Some(LaunchPlacement::Workspace) => self.workspaces.create_page(&output, None),
                Some(LaunchPlacement::Tab) => self.workspaces.create_inner_page(&output, origin),
                _ => unreachable!(),
            };
            if let Some(index) = index {
                if self.desktop_hidden || self.seat.get_pointer().unwrap().is_grabbed() {
                    // Do not displace an active grab or reveal a desktop under lock.
                    let page = &mut self.workspaces.active.tabs[index];
                    page.insert_window(window, None, bounds, None, floating);
                    page.focus = Some(top);
                    return;
                }
                self.select_tab(index, time);
            }
        }
        let focused = self.placement_anchor().cloned();
        let activate = !self.desktop_hidden;
        let page = self.tab_mut();
        if activate {
            page.expansion = (pending.fullscreen
                && matches!(placement, None | Some(LaunchPlacement::Auto)))
            .then(|| WindowExpansion {
                surface: top.clone(),
                mode: ExpansionMode::ClientFullscreen {
                    restore_zoom: false,
                },
            });
        }
        let axis = match placement {
            Some(LaunchPlacement::Split(axis)) => Some(axis),
            Some(LaunchPlacement::Workspace | LaunchPlacement::Tab) => None,
            None | Some(LaunchPlacement::Auto)
                if floating.is_none() && page.layout.last().is_some() =>
            {
                page.next_split.take()
            }
            None | Some(LaunchPlacement::Auto) => None,
        };
        page.insert_window(window.clone(), focused.as_ref(), bounds, axis, floating);
        self.space.map_element(window.clone(), bounds.loc, activate);
        if activate {
            self.set_window_focus(Some(top.clone()), SERIAL_COUNTER.next_serial());
            if placement.is_some() {
                self.insert_on_launch_focus(top);
            }
        }
        self.retile();
        if activate && !self.tab().floating.is_empty() {
            self.raise_window(&window);
        }
        if activate {
            self.follow_window_focus(time);
        } else {
            self.refresh_pointer(time);
        }
    }

    fn map_background_toplevel(&mut self, pending: PendingToplevel, output: &Output, time: u32) {
        let Some(bounds) = self.tile_bounds_for_output(output) else {
            return;
        };
        let origin = pending.target_tab();
        let root = pending.window.toplevel().unwrap().wl_surface().clone();
        // A parent may respond to a scoped close from a hidden page by
        // opening a save-confirmation dialog. Reveal it only while the user
        // remains in the closing scope; never auto-close the new dialog.
        let reveal_close_dialog = self.active_output() == Some(output)
            && !self.desktop_hidden
            && self.launcher_focus.is_none()
            && !self.seat.get_pointer().unwrap().is_grabbed()
            && (!self.seat.get_keyboard().unwrap().is_grabbed() || self.ime_has_grab())
            && self.close_batch.as_ref().is_some_and(|pages| {
                pages.contains(&self.tab().id)
                    && origin.is_some_and(|id| pages.contains(&id))
                    && pending
                        .window
                        .toplevel()
                        .and_then(ToplevelSurface::parent)
                        .is_some()
            });
        let placement = pending.placement(true);
        let floating = pending_float(&pending, bounds, placement);
        if floating.is_some() || matches!(placement, Some(LaunchPlacement::Split(_))) {
            mark_float_rule_handled(pending.window.toplevel().unwrap().wl_surface());
        }
        let window = pending.window;
        window.on_commit();
        let can_select = !self.desktop_hidden && !self.seat.get_pointer().unwrap().is_grabbed();
        let origin_visible = origin.is_none_or(|id| {
            self.workspaces
                .get(output)
                .is_some_and(|owner| owner.tab().id == id)
                || self.workspaces.locate_tab(id).is_none()
        });
        let new_page = match placement {
            Some(LaunchPlacement::Workspace) => self.workspaces.create_page(output, None),
            Some(LaunchPlacement::Tab) => self.workspaces.create_inner_page(output, origin),
            _ => None,
        };
        let workspace = self.workspaces.get_mut(output).unwrap();
        let previous_tab =
            origin.and_then(|id| workspace.tabs.iter().position(|page| page.id == id));
        let target = new_page.or(previous_tab).unwrap_or(workspace.active_tab);
        let old_visible = workspace.active_tab;
        let select = new_page.is_some() && can_select && origin_visible;
        if select {
            workspace.select_page(target);
        }
        let visible = workspace.active_tab == target;
        let page = &mut workspace.tabs[target];
        let anchor = remembered_window(page).cloned();
        if (visible || reveal_close_dialog) && !self.desktop_hidden {
            page.expansion = None;
        }
        let axis = match placement {
            Some(LaunchPlacement::Split(axis)) => Some(axis),
            Some(LaunchPlacement::Workspace | LaunchPlacement::Tab) => None,
            _ if floating.is_none() && page.layout.last().is_some() => page.next_split.take(),
            _ => None,
        };
        page.insert_window(window.clone(), anchor.as_ref(), bounds, axis, floating);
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
        } else if reveal_close_dialog {
            self.select_tab(target, time);
        }
        self.prune_hidden_workspaces();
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
        if let Some(launcher) = &mut self.launcher_focus {
            launcher.previous = focus;
            return;
        }
        if let Some((output, index, window)) = focus
            .as_ref()
            .and_then(|surface| self.workspaces.locate_window(surface))
        {
            if self.workspaces.get(output).unwrap().tabs[index].is_minimized(window) {
                return;
            }
            let output = output.clone();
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
                let (index, window) = self.window_on_tab(&root)?;
                if index != self.workspaces.active.active_tab || self.tab().is_minimized(window) {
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
            if output != current && !self.activate_workspace(&output) {
                return;
            }
            if index == self.workspaces.active.active_tab {
                self.focus_selected_workspace(time);
            } else {
                self.select_tab(index, time);
            }
        } else if let Some(index) = self.workspaces.create_page(&current, Some(number)) {
            self.select_tab(index, time);
        }
    }

    /// Move a focused window to a numbered workspace and follow it, including
    /// an existing workspace on another output.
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

        let source_id = self.tab().id;
        let replacement = self.tab().layout.close_neighbor(&window).cloned();
        let page = self.tab_mut();
        let floating = page.remove_window_for_move(&window);
        if page.expanded_surface() == Some(&surface) {
            page.expansion = None;
        }
        let next = replacement.or_else(|| page.last_window().cloned());
        let focus = next
            .as_ref()
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        page.focus = focus;
        self.space.unmap_elem(&window);
        window.set_activated(false);
        if let Some(top) = window
            .toplevel()
            .filter(|top| top.is_initial_configure_sent())
        {
            top.send_pending_configure();
        }

        let owner = self.workspaces.get_mut(&destination).unwrap();
        let target = &mut owner.tabs[index];
        let anchor = remembered_window(target).cloned();
        target.expansion = None;
        target.insert_window(window, anchor.as_ref(), bounds, None, floating);
        target.focus = Some(surface.clone());

        // Retile the old monitor before activating the destination. The
        // moved root remains the keyboard focus throughout the transition.
        self.retile_output(&source);
        if !self.activate_workspace(&destination) {
            return;
        }
        if index == self.workspaces.active.active_tab {
            self.retile();
            self.focus_selected_workspace(time);
        } else {
            self.select_tab(index, time);
        }
        self.remove_empty_inner(source_id, time);
        self.last_directional_focus = None;
    }

    /// Vim-like gt/gT select an independent tiled page inside the current
    /// numbered workspace. A one-page workspace never changes on gt/gT.
    pub(crate) fn cycle_tab(&mut self, backwards: bool, time: u32) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let index = self.workspaces.active.adjacent_inner(backwards);
        self.select_tab(index, time);
    }

    pub(crate) fn cycle_workspace(&mut self, backwards: bool, time: u32) {
        if self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        let index = self.workspaces.active.adjacent_workspace(backwards);
        self.select_tab(index, time);
    }

    pub(crate) fn move_focused_to_tab(&mut self, backwards: bool, time: u32) {
        if self.desktop_hidden
            || self.workspaces.active.adjacent_workspace(backwards)
                == self.workspaces.active.active_tab
            || self.tab().expansion.is_some()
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
        let index = self.workspaces.active.adjacent_workspace(backwards);
        let source_id = self.tab().id;
        let floating = self.tab_mut().remove_window_for_move(&window);
        let destination = &mut self.workspaces.active.tabs[index];
        destination.expansion = None;
        let anchor = remembered_window(destination).cloned();
        let axis = if floating.is_none() && destination.layout.last().is_some() {
            destination.next_split.take()
        } else {
            None
        };
        destination.insert_window(window, anchor.as_ref(), bounds, axis, floating);
        destination.focus = Some(surface);
        self.select_tab(index, time);
        self.remove_empty_inner(source_id, time);
    }

    /// Move the focused toplevel into an existing tab of the same workspace,
    /// using the explicit split direction rather than a new application launch.
    pub(crate) fn move_focused_to_numbered_tab(&mut self, axis: Axis, number: usize, time: u32) {
        let Some(index) = self.workspaces.active.inner_tab_index(number) else {
            self.command_error = Some("Invalid tab number");
            return;
        };
        self.move_focused_to_inner(index, Some(axis), time);
    }

    /// Relative moves follow the moved window to the adjacent inner tab.
    pub(crate) fn move_to_adjacent_inner(&mut self, backwards: bool, time: u32) {
        let index = self.workspaces.active.adjacent_inner(backwards);
        self.move_focused_to_inner(index, None, time);
    }

    fn move_focused_to_inner(&mut self, index: usize, axis: Option<Axis>, time: u32) {
        if index == self.workspaces.active.active_tab
            || self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let Some(window) = self.focused_window().cloned() else {
            return;
        };
        let Some(top) = window.toplevel() else {
            return;
        };
        let surface = top.wl_surface().clone();
        let source_id = self.tab().id;
        let replacement = self.tab().layout.close_neighbor(&window).cloned();
        let page = self.tab_mut();
        let _ = page.remove_window_for_move(&window);
        if page.expanded_surface() == Some(&surface) {
            page.expansion = None;
        }
        page.focus = replacement
            .as_ref()
            .or_else(|| page.last_window())
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());

        let destination = &mut self.workspaces.active.tabs[index];
        let anchor = remembered_window(destination).cloned();
        destination.expansion = None;
        // Explicit split wins; otherwise use the same pending split and
        // automatic tile direction as :new.
        let axis = axis.or_else(|| {
            if destination.layout.last().is_some() {
                destination.next_split.take()
            } else {
                None
            }
        });
        destination.insert_window(window, anchor.as_ref(), bounds, axis, None);
        destination.focus = Some(surface);
        self.last_directional_focus = None;
        self.select_tab(index, time);
        self.remove_empty_inner(source_id, time);
    }

    /// Detach the existing toplevel into a new page of its current numbered
    /// workspace. No launcher, client process or new Wayland role is involved.
    pub(crate) fn move_focused_to_new_tab(&mut self, time: u32) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let Some(window) = self.focused_window().cloned() else {
            return;
        };
        let Some(top) = window.toplevel() else {
            return;
        };
        let surface = top.wl_surface().clone();
        let source_id = self.tab().id;
        // The empty source would immediately be deleted, so just keep its
        // original identity if this is the only window and no remap/launch
        // is already awaiting that tab.
        if self
            .tab()
            .find_any_window(&|other| other != &window)
            .is_none()
            && !self
                .pending_toplevels
                .values()
                .any(|pending| pending.target_tab() == Some(source_id))
        {
            return;
        }
        let Some(index) = self.workspaces.create_inner_page(&output, Some(source_id)) else {
            return;
        };
        let replacement = self.tab().layout.close_neighbor(&window).cloned();
        let page = self.tab_mut();
        let floating = page.remove_window_for_move(&window);
        let fullscreen = page.expansion.take();
        page.focus = replacement
            .as_ref()
            .or_else(|| page.last_window())
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        let destination = &mut self.workspaces.active.tabs[index];
        destination.insert_window(window, None, bounds, None, floating);
        destination.expansion = fullscreen.filter(|expansion| expansion.surface == surface);
        destination.focus = Some(surface);
        self.last_directional_focus = None;
        self.select_tab(index, time);
        self.remove_empty_inner(source_id, time);
    }

    fn remove_empty_inner(&mut self, id: u64, time: u32) {
        let multiple = self
            .workspaces
            .locate_tab(id)
            .is_some_and(|(output, index)| {
                self.workspaces
                    .get(output)
                    .unwrap()
                    .workspace_range(index)
                    .len()
                    > 1
            });
        if multiple {
            self.remove_closed_empty_tab(id, time);
        }
        self.finish_close_batch(time);
    }

    /// Close an empty tab if a sibling remains, or the non-first empty
    /// workspace. Null-buffer unmap retains the tab for a possible remap.
    fn remove_closed_empty_tab(&mut self, id: u64, time: u32) -> bool {
        if self
            .close_batch
            .as_ref()
            .is_some_and(|pages| pages.contains(&id))
        {
            // Keep the close scope stable until all requested clients have
            // actually closed. An app may still present a save dialog.
            return false;
        }
        let Some((output, index)) = self.workspaces.locate_tab(id) else {
            return false;
        };
        let output = output.clone();
        let workspace = self.workspaces.get(&output).unwrap();
        let range = workspace.workspace_range(index);
        if (index == workspace.active_tab
            && (workspace.tabs.len() == 1 || (index == 0 && range.len() == 1)))
            || workspace.tabs[index].has_windows()
            || self
                .pending_toplevels
                .values()
                .any(|pending| pending.target_tab() == Some(id))
        {
            return false;
        }
        let selected = workspace.active_tab == index;
        let active = self.active_output() == Some(&output);
        if selected {
            let neighbor = if range.len() > 1 {
                if index > range.start {
                    index - 1
                } else {
                    index + 1
                }
            } else {
                workspace.adjacent_workspace(true)
            };
            if active {
                self.select_tab(neighbor, time);
            } else {
                let workspace = self.workspaces.get_mut(&output).unwrap();
                workspace.select_page(neighbor);
                workspace.focused_title = remembered_window(workspace.tab())
                    .and_then(Window::toplevel)
                    .map(|top| surface_title(top.wl_surface()))
                    .unwrap_or_default();
            }
        }
        // Selecting the neighbor may already have reclaimed this empty group.
        if let Some((_, index)) = self.workspaces.locate_tab(id) {
            self.workspaces.get_mut(&output).unwrap().remove_page(index);
        }
        self.prune_hidden_workspaces();
        if selected && !active {
            self.retile_output(&output);
            self.refresh_pointer(time);
        }
        true
    }

    pub(crate) fn close_empty_tab(&mut self, time: u32) {
        if self.workspaces.active.tabs.len() == 1
            || self.tab().has_windows()
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return;
        }
        let old = self.workspaces.active.active_tab;
        let range = self.workspaces.active.workspace_range(old);
        let neighbor = if range.len() > 1 {
            if old > range.start {
                old - 1
            } else {
                old + 1
            }
        } else {
            self.workspaces.active.adjacent_workspace(true)
        };
        let id = self.tab().id;
        self.select_tab(neighbor, time);
        if let Some((_, index)) = self.workspaces.locate_tab(id) {
            self.workspaces.active.remove_page(index);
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
        self.workspaces.active.select_page(index);
        self.prune_hidden_workspaces();
        self.retile();
        self.focus_selected_workspace(time);
    }

    pub(crate) fn prune_hidden_workspaces(&mut self) {
        let pending = &self.pending_toplevels;
        let batch = &self.close_batch;
        self.workspaces.prune_hidden_empty(|id| {
            batch.as_ref().is_some_and(|pages| pages.contains(&id))
                || pending.values().any(|top| top.target_tab() == Some(id))
        });
    }

    fn focus_selected_workspace(&mut self, time: u32) {
        let focus = self
            .tab()
            .expanded_surface()
            .and_then(|surface| self.window_on_tab(surface).map(|(_, window)| window))
            .or_else(|| remembered_window(self.tab()))
            .cloned();
        let surface = focus
            .as_ref()
            .and_then(|window| window.toplevel().map(|top| top.wl_surface().clone()));
        if let Some(window) = focus {
            self.raise_window(&window);
        } else {
            for window in self.space.elements() {
                window.set_activated(false);
            }
        }
        if self.desktop_hidden {
            self.session_lock.replace_return_focus(surface);
        } else {
            self.set_window_focus(surface.clone(), SERIAL_COUNTER.next_serial());
            self.refresh_focused_title(surface.as_ref());
        }
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.follow_window_focus(time);
    }

    /// Move the compositor cursor once, using the same output-relative tile
    /// rectangle as retile_output. Do not feed this synthetic motion back
    /// into focus-follows-mouse; a floating window may cover a focused tile.
    /// This is only called for foreground focus/keyboard movement, never
    /// client commits, background layout changes, or real pointer motion.
    pub(crate) fn follow_window_focus(&mut self, time: u32) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let rect = self.focused_window().and_then(|window| {
            // A hidden or unmapped root must not displace the cursor.
            self.space.element_location(window)?;
            let bounds = self.tile_bounds()?;
            if self.tab().expanded_surface().is_some_and(|root| {
                window
                    .toplevel()
                    .is_some_and(|top| top.wl_surface() == root)
            }) {
                return if self.tab().client_fullscreen() {
                    self.active_output_geometry()
                } else {
                    Some(bounds)
                };
            }
            if let Some(geometry) = self.tab().floating_geometry(window) {
                return Some(geometry.resolve(bounds));
            }
            self.tab()
                .layout
                .placements(bounds)
                .into_iter()
                .find(|(candidate, _)| candidate == window)
                .map(|(_, rect)| inset_internal_edges(rect, bounds))
        });
        if let Some(rect) = rect {
            let position = rect.loc.to_f64()
                + smithay::utils::Point::from((
                    f64::from(rect.size.w) / 2.0,
                    f64::from(rect.size.h) / 2.0,
                ));
            self.position_pointer(position, time);
        } else {
            self.refresh_pointer(time);
        }
    }

    pub(crate) fn refresh_pointer(&mut self, time: u32) {
        let location = self.seat.get_pointer().unwrap().current_location();
        self.position_pointer(location, time);
    }

    fn position_pointer(
        &mut self,
        desired: smithay::utils::Point<f64, smithay::utils::Logical>,
        time: u32,
    ) {
        if self.desktop_hidden || self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        let location = crate::output::clamp_pointer(self.pointer_geometry(), desired)
            .unwrap_or_else(|| pointer.current_location());
        let under = self.surface_under(location);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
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

    /// Snapshot only on explicit invocation. Use the owning tab tree, not
    /// Space's currently visible elements, so hidden pages are selectable.
    pub(crate) fn window_picker_entries(&self) -> Vec<crate::window_picker::Entry> {
        use crate::window_picker::{Entry, MAX_ENTRIES};
        let focused = self.desktop_return_focus();
        let mut entries = Vec::new();
        for owner in self.workspaces.iter() {
            let Some(bounds) = owner
                .output()
                .and_then(|output| self.tile_bounds_for_output(output))
            else {
                continue;
            };
            for (index, page) in owner.tabs.iter().enumerate() {
                let tab = index - owner.workspace_range(index).start + 1;
                for window in page.all_windows(bounds) {
                    if entries.len() == MAX_ENTRIES {
                        return entries;
                    }
                    let Some(top) = window.toplevel().filter(|top| top.alive()) else {
                        continue;
                    };
                    let root = top.wl_surface();
                    let title = surface_title(root);
                    let title = if page.is_minimized(&window) {
                        format!("[min] {title}")
                    } else {
                        title
                    };
                    let app = with_states(root, |states| {
                        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
                        let state = data.lock().unwrap();
                        state.app_id.as_deref().map(crate::window_picker::app_label)
                    })
                    .unwrap_or_default();
                    let row = crate::window_picker::row(
                        entries.len() + 1,
                        page.number,
                        tab,
                        focused.as_ref() == Some(root),
                        &title,
                        &app,
                    );
                    entries.push(Entry {
                        row,
                        surface: root.clone(),
                    });
                }
            }
        }
        entries
    }

    /// A selection is an explicit user action, not an activation token from
    /// a client. Re-resolve its exact surface after the picker has exited.
    pub(crate) fn select_picked_window(&mut self, surface: WlSurface) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let Some((output, tab, window)) = self.workspaces.locate_window(&surface) else {
            return;
        };
        if !window.toplevel().is_some_and(|top| top.alive()) {
            return;
        }
        let window = window.clone();
        let output = output.clone();
        if !self.activate_workspace(&output) {
            return;
        }
        let time = Clock::<Monotonic>::new().now().as_millis();
        self.select_tab(tab, time);
        if self.tab().is_minimized(&window) {
            self.restore_minimized(time);
            self.insert_on_launch_focus(surface);
            return;
        }
        if self
            .tab()
            .expanded_surface()
            .is_some_and(|root| root != &surface)
        {
            self.tab_mut().expansion = None;
            self.retile();
        }
        self.raise_window(&window);
        self.set_window_focus(Some(surface.clone()), SERIAL_COUNTER.next_serial());
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.insert_on_launch_focus(surface);
        self.follow_window_focus(time);
    }

    /// :tabc and :qa request ordinary close from a fixed snapshot of
    /// clients. Wait for actual destruction, including deferred save dialogs.
    pub(crate) fn close_scope(&mut self, workspace: bool, time: u32) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let owner = &self.workspaces.active;
        let index = owner.active_tab;
        let range = if workspace {
            owner.workspace_range(index)
        } else {
            index..index + 1
        };
        let pages: Vec<_> = owner.tabs[range.clone()]
            .iter()
            .map(|page| page.id)
            .collect();
        let mut targets: Vec<_> = owner.tabs[range]
            .iter()
            .flat_map(|page| page.all_windows(bounds))
            .filter_map(|window| window.toplevel().cloned())
            .collect();
        targets.extend(
            self.pending_toplevels
                .values()
                .filter(|top| top.target_tab().is_some_and(|id| pages.contains(&id)))
                .filter_map(|top| top.window.toplevel().cloned())
                .filter(|top| self.workspaces.locate_window(top.wl_surface()).is_none()),
        );
        // A new explicit close replaces earlier tracking; it does not
        // cancel or force any previously sent XDG close requests.
        self.close_batch = Some(pages);
        for top in targets {
            if top.alive() {
                top.send_close();
            }
        }
        self.prune_hidden_workspaces();
        self.finish_close_batch(time);
    }

    fn finish_close_batch(&mut self, time: u32) {
        let Some(pages) = self.close_batch.as_ref() else {
            return;
        };
        if pages.iter().any(|&id| {
            self.workspaces
                .locate_tab(id)
                .is_some_and(|(output, index)| {
                    self.workspaces.get(output).unwrap().tabs[index].has_windows()
                })
                || self
                    .pending_toplevels
                    .values()
                    .any(|top| top.target_tab() == Some(id))
        }) {
            return;
        }
        let pages = self.close_batch.take().unwrap();
        let visible = self.workspaces.iter().find_map(|owner| {
            if pages.contains(&owner.tab().id) {
                Some((owner.output()?.clone(), owner.active_tab))
            } else {
                None
            }
        });
        let mut other_output = false;
        if let Some((output, index)) = visible {
            let active = self.active_output() == Some(&output);
            let owner = self.workspaces.get(&output).unwrap();
            if let Some(next) = close_batch_neighbor(owner, index, &pages) {
                if active {
                    self.select_tab(next, time);
                } else {
                    let owner = self.workspaces.get_mut(&output).unwrap();
                    owner.select_page(next);
                    owner.focused_title = remembered_window(owner.tab())
                        .and_then(Window::toplevel)
                        .map(|top| surface_title(top.wl_surface()))
                        .unwrap_or_default();
                    self.retile_output(&output);
                    self.refresh_pointer(time);
                }
            } else {
                // A connected output must retain one visible empty page.
                // Only move the seat if the user is still on this output.
                other_output = active && !self.desktop_hidden && self.launcher_focus.is_none();
            }
        }
        // Selecting a neighbor may prune the entire empty workspace.
        // Resolve each remaining opaque page ID afresh.
        for id in pages {
            if let Some((output, index)) = self.workspaces.locate_tab(id) {
                let output = output.clone();
                let owner = self.workspaces.get_mut(&output).unwrap();
                if owner.active_tab != index {
                    owner.remove_page(index);
                }
            }
        }
        self.prune_hidden_workspaces();
        if other_output
            && !self.seat.get_pointer().unwrap().is_grabbed()
            && (!self.seat.get_keyboard().unwrap().is_grabbed() || self.ime_has_grab())
        {
            let target = self.workspaces.iter().find_map(|owner| {
                let output = owner.output()?;
                if self.active_output() == Some(output) {
                    return None;
                }
                let index = if owner.tab().last_window().is_some() {
                    owner.active_tab
                } else {
                    owner
                        .tabs
                        .iter()
                        .position(|page| page.last_window().is_some())?
                };
                Some((output.clone(), index))
            });
            if let Some((output, index)) = target {
                if self.activate_workspace(&output) {
                    if index == self.workspaces.active.active_tab {
                        self.focus_selected_workspace(time);
                    } else {
                        self.select_tab(index, time);
                    }
                }
            }
        }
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
        if let Some((_, window)) = self.window_on_tab(&focus).filter(|(index, window)| {
            *index == self.workspaces.active.active_tab && !self.tab().is_minimized(window)
        }) {
            if let Some(top) = window.toplevel().filter(|top| top.alive()) {
                top.send_close();
                return true;
            }
        }
        false
    }

    /// Raise the focused window and keep floating windows above tiles.
    /// The common tiled-only path neither scans nor allocates.
    pub(crate) fn raise_window(&mut self, window: &Window) {
        self.space.raise_element(window, true);
        let page = self.workspaces.active.tab_mut();
        if page.floating.is_empty() || page.expansion.is_some() {
            return;
        }
        if let Some(index) = page.floating.iter().position(|item| &item.window == window) {
            let item = page.floating.remove(index);
            page.floating.push(item);
        }
        for item in &page.floating {
            self.space.raise_element(&item.window, false);
        }
    }

    fn focused_window(&self) -> Option<&Window> {
        let surface = self.seat.get_keyboard()?.current_focus()?;
        let (index, window) = self.window_on_tab(&surface)?;
        (index == self.workspaces.active.active_tab && !self.tab().is_minimized(window))
            .then_some(window)
    }

    fn apply_float_rule(&mut self, root: &WlSurface) {
        if crate::appearance::with_float_rules(|rules| rules.is_empty()) {
            return;
        }
        let Some((output, index, window)) = self.workspaces.locate_window(root) else {
            // Pending windows are evaluated when initially configured/mapped.
            return;
        };
        if self.workspaces.get(output).unwrap().tabs[index].is_minimized(window) {
            return;
        }
        let Some(bounds) = self.tile_bounds_for_output(output) else {
            return;
        };
        let Some(geometry) = matching_float_rule(root, bounds) else {
            return;
        };
        let output = output.clone();
        let window = window.clone();
        mark_float_rule_handled(root);
        let owner = self.workspaces.get_mut(&output).unwrap();
        let visible = owner.active_tab == index;
        let page = &mut owner.tabs[index];
        page.remove_window(&window);
        page.insert_window(window, None, bounds, None, Some(geometry));
        if visible {
            if self.active_output() == Some(&output) {
                self.last_directional_focus = None;
            }
            self.retile_output(&output);
            self.refresh_pointer(Clock::<Monotonic>::new().now().as_millis());
        }
    }

    fn can_change_float(&self) -> bool {
        !self.desktop_hidden
            && self.launcher_focus.is_none()
            && self.tab().expansion.is_none()
            && !self.seat.get_pointer().unwrap().is_grabbed()
            && (!self.seat.get_keyboard().unwrap().is_grabbed() || self.ime_has_grab())
    }

    pub(crate) fn toggle_minimize(&mut self, time: u32) {
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return;
        }
        if self.tab().minimized.is_some() {
            self.restore_minimized(time);
            return;
        }
        let Some(window) = self.focused_window().cloned() else {
            return;
        };
        if self.tab().floating_geometry(&window).is_some() {
            return;
        }
        let replacement = self.tab().layout.close_neighbor(&window).cloned();
        if !self.tab_mut().minimize_tiled(&window) {
            return;
        }
        if let Some(top) = window.toplevel() {
            mark_float_rule_handled(top.wl_surface());
        }
        self.space.unmap_elem(&window);
        window.set_activated(false);
        if let Some(top) = window
            .toplevel()
            .filter(|top| top.is_initial_configure_sent())
        {
            top.send_pending_configure();
        }
        let next = replacement.or_else(|| self.tab().last_window().cloned());
        let focus = next
            .as_ref()
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        self.tab_mut().focus = focus.clone();
        self.last_directional_focus = None;
        self.retile();
        if let Some(next) = next {
            self.raise_window(&next);
        }
        self.set_window_focus(focus, SERIAL_COUNTER.next_serial());
        self.follow_window_focus(time);
    }

    fn restore_minimized(&mut self, time: u32) {
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        if self.tab().minimized.as_ref().is_some_and(|item| {
            item.window
                .toplevel()
                .is_some_and(|top| self.pending_toplevels.contains_key(top.wl_surface()))
        }) {
            // The client has temporarily unmapped its own buffer. Release
            // the slot; its next first buffer follows normal launch routing.
            self.tab_mut().minimized = None;
            return;
        }
        let anchor = self.placement_anchor().cloned();
        let Some(window) = self.tab_mut().restore_minimized(anchor.as_ref(), bounds) else {
            return;
        };
        self.last_directional_focus = None;
        self.retile();
        self.raise_window(&window);
        self.set_window_focus(
            window.toplevel().map(|top| top.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.follow_window_focus(time);
    }

    pub(crate) fn toggle_floating(&mut self, time: u32) {
        if !self.can_change_float() {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        let Some(window) = self.focused_window().cloned() else {
            return;
        };
        if let Some(top) = window.toplevel() {
            mark_float_rule_handled(top.wl_surface());
        }
        let page = self.tab_mut();
        let floating = page.remove_window(&window);
        let geometry = if floating.is_none() {
            Some(FloatGeometry::centered(bounds))
        } else {
            None
        };
        page.insert_window(window.clone(), None, bounds, None, geometry);
        self.last_directional_focus = None;
        self.retile();
        self.raise_window(&window);
        self.follow_window_focus(time);
    }

    pub(crate) fn focus_layer(&mut self, time: u32) {
        if !self.can_change_float() {
            return;
        }
        let page = self.tab();
        let floating = self
            .focused_window()
            .is_some_and(|window| page.floating_geometry(window).is_some());
        let target = if floating {
            page.layout.last()
        } else {
            page.floating.last().map(|item| &item.window)
        };
        let Some(window) = target.cloned() else {
            return;
        };
        self.raise_window(&window);
        self.set_window_focus(
            window.toplevel().map(|top| top.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        self.follow_window_focus(time);
    }

    pub(crate) fn resize_focused_size(&mut self, axis: Axis, grow: bool, time: u32) {
        if self.tab().expansion.is_some() {
            return;
        }
        let Some(bounds) = self.tile_bounds() else {
            return;
        };
        if let Some(window) = self.focused_window().cloned() {
            if let Some(geometry) = self.tab_mut().floating_geometry_mut(&window) {
                if geometry.resize(bounds, axis, grow) {
                    self.last_directional_focus = None;
                    self.retile();
                    self.refresh_pointer(time);
                }
                return;
            }
        }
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
        if self.tab().expansion.is_some() {
            return;
        }
        self.tab_mut().layout.equalize();
        self.last_directional_focus = None;
        self.retile();
        self.refresh_pointer(time);
    }

    pub(crate) fn select_neighbor(&mut self, direction: Direction, swap: bool, time: u32) {
        if let Some(fullscreen) = self.tab().expanded_surface() {
            // Expansion blocks local splits/moves, not focus to another
            // output. On a single monitor this remains a no-op.
            if !swap {
                if let (Some(bounds), Some((_, window))) = (
                    if self.tab().client_fullscreen() {
                        self.active_output_geometry()
                    } else {
                        self.tile_bounds()
                    },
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
        if swap {
            if let Some(window) = self.focused_window().cloned() {
                if let Some(geometry) = self.tab_mut().floating_geometry_mut(&window) {
                    if geometry.move_by(bounds, direction) {
                        self.retile();
                        self.follow_window_focus(time);
                    } else {
                        let placed = [(window.clone(), geometry.resolve(bounds))];
                        self.move_or_focus_output(&placed, Some(&window), direction, true, time);
                    }
                    return;
                }
            }
        }
        let placed = if swap {
            self.tab().layout.placements(bounds)
        } else {
            self.tab().placements(bounds)
        };
        let focused = self.focused_tile(&placed);
        let origin = focused
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        // A local neighbor takes priority. Like Sway, moving a nested
        // tile at a partial output edge first promotes it to a local row
        // or column; only a tile already spanning the edge crosses outputs.
        // Focus (as opposed to moving a tile) still crosses immediately.
        let overlapping = if !swap && !self.tab().floating.is_empty() {
            crate::floating::center_neighbor(&placed, focused, direction)
        } else {
            None
        };
        if neighbor(&placed, focused, direction).is_none() && overlapping.is_none() {
            if swap {
                if let Some(focused) = focused {
                    let origin_rect = placed.iter().find(|(w, _)| w == focused).unwrap().1;
                    if self.tab_mut().layout.move_to_outer_edge(
                        focused,
                        bounds,
                        origin_rect,
                        direction,
                    ) {
                        self.last_directional_focus = None;
                        self.retile();
                        self.follow_window_focus(time);
                        return;
                    }
                }
            }
            if self.move_or_focus_output(&placed, focused, direction, swap, time) {
                return;
            }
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
            neighbor(&placed, focused, direction)
                .and_then(|_| focus_neighbor(&placed, focused, direction, preferred))
                .or(overlapping)
                .or_else(|| focus_neighbor(&placed, focused, direction, preferred))
        };
        if swap {
            if let (Some(focused), Some(target)) = (focused, target) {
                let origin_rect = placed.iter().find(|(w, _)| w == focused).unwrap().1;
                let target_rect = placed.iter().find(|(w, _)| w == target).unwrap().1;
                self.tab_mut().layout.move_toward(
                    focused,
                    target,
                    bounds,
                    origin_rect,
                    target_rect,
                    direction,
                );
                // Both keyboard focus and cursor follow the moved window.
                self.retile();
                self.follow_window_focus(time);
            }
            return;
        }
        let Some(target) = target else {
            return;
        };
        self.raise_window(target);
        let destination = target.toplevel().map(|top| top.wl_surface().clone());
        let changed = origin != destination;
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
        if changed {
            self.follow_window_focus(time);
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
        let dest_placed = if move_window {
            workspace.tab().layout.placements(dest_bounds)
        } else {
            workspace.tab().placements(dest_bounds)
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
        } else if let Some(fullscreen) = workspace.tab().expanded_surface() {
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
            let source_id = self.tab().id;
            let floating = self.tab_mut().remove_window_for_move(&window);
            self.tab_mut().focus = None;
            self.retile_output(&source);
            let workspace = self.workspaces.get_mut(&destination).unwrap();
            let page = workspace.tab_mut();
            page.expansion = None;
            if let Some(geometry) = floating {
                page.insert_window(
                    window.clone(),
                    None,
                    dest_bounds,
                    None,
                    Some(geometry.enter(dest_bounds, direction)),
                );
            } else {
                page.layout.insert_at_edge(
                    window.clone(),
                    target.as_ref(),
                    dest_bounds,
                    direction.opposite(),
                );
            }
            page.focus = from.clone();
            self.retile_output(&destination);
            if !self.activate_workspace(&destination) {
                return false;
            }
            self.raise_window(&window);
            self.set_window_focus(from.clone(), SERIAL_COUNTER.next_serial());
            self.refresh_focused_title(from.as_ref());
            self.remove_empty_inner(source_id, time);
        } else {
            if !self.activate_workspace(&destination) {
                return false;
            }
            let surface = target
                .as_ref()
                .and_then(Window::toplevel)
                .map(|top| top.wl_surface().clone());
            if let Some(window) = target {
                self.raise_window(&window);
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
        self.follow_window_focus(time);
        true
    }

    pub(crate) fn toggle_fullscreen(&mut self, time: u32) {
        let target = if self.tab().expansion.is_some() {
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
            Some(WindowExpansion {
                surface,
                mode: ExpansionMode::Zoom,
            })
        };
        self.set_expansion(target, time);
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
        let current = self.tab().expanded_surface() == Some(root) && self.tab().client_fullscreen();
        let is_active = self
            .window_on_tab(root)
            .is_some_and(|(index, _)| index == self.workspaces.active.active_tab);
        if is_active && current != enabled && (!enabled || focused.as_ref() == Some(root)) {
            let restore_zoom = self.tab().expansion.as_ref().is_some_and(|expansion| {
                expansion.surface == *root
                    && matches!(
                        expansion.mode,
                        ExpansionMode::Zoom
                            | ExpansionMode::ClientFullscreen { restore_zoom: true }
                    )
            });
            let target = if enabled {
                Some(WindowExpansion {
                    surface: root.clone(),
                    mode: ExpansionMode::ClientFullscreen { restore_zoom },
                })
            } else if restore_zoom {
                Some(WindowExpansion {
                    surface: root.clone(),
                    mode: ExpansionMode::Zoom,
                })
            } else {
                None
            };
            if self.set_expansion(target, Clock::<Monotonic>::new().now().as_millis()) {
                return;
            }
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn set_expansion(&mut self, target: Option<WindowExpansion>, time: u32) -> bool {
        if self.desktop_hidden
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
            || self.seat.get_pointer().unwrap().is_grabbed()
        {
            return false;
        }
        self.tab_mut().expansion = target;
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
        let expansion = workspace.tab().expansion.clone();
        let placements = workspace.tab().placements(bounds);
        let tiled_count = placements.len() - workspace.tab().floating.len();
        for (index, (window, tile)) in placements.into_iter().enumerate() {
            let floating = index >= tiled_count;
            let Some(top) = window.toplevel() else {
                continue;
            };
            let expanded = expansion
                .as_ref()
                .is_some_and(|expansion| &expansion.surface == top.wl_surface());
            let client_fullscreen = expanded
                && expansion.as_ref().is_some_and(|expansion| {
                    matches!(expansion.mode, ExpansionMode::ClientFullscreen { .. })
                });
            let tile = if client_fullscreen {
                full
            } else if expanded {
                bounds
            } else if floating {
                tile
            } else {
                inset_internal_edges(tile, bounds)
            };
            crate::scene::assign(&window, tile, !floating || expanded);
            if expansion.is_some() && !expanded {
                window.set_activated(false);
                self.space.unmap_elem(&window);
            } else if self.space.element_location(&window) != Some(tile.loc) {
                self.space.map_element(window.clone(), tile.loc, false);
            }
            if floating && (expansion.is_none() || expanded) {
                self.space.raise_element(&window, false);
            }
            configure_window(top, tile, client_fullscreen, floating && !expanded);
            if top.is_initial_configure_sent() {
                let serial = top.send_pending_configure();
                crate::layout_trace::requested(&window, tile, serial);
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

/// Prefer the preceding sibling, then the following sibling. Otherwise use
/// the previous populated workspace, with the existing wrap direction.
fn close_batch_neighbor(owner: &OutputWorkspace, index: usize, pages: &[u64]) -> Option<usize> {
    let range = owner.workspace_range(index);
    let available = |i: usize| !pages.contains(&owner.tabs[i].id);
    if let Some(sibling) = (range.start..index)
        .rev()
        .chain(index + 1..range.end)
        .find(|&i| available(i))
    {
        return Some(sibling);
    }
    (0..range.start)
        .rev()
        .chain((range.end..owner.tabs.len()).rev())
        .filter(|&i| owner.tabs[i].selected && available(i))
        .find_map(|i| {
            if owner.tabs[i].last_window().is_some() {
                Some(i)
            } else {
                owner
                    .workspace_range(i)
                    .find(|&page| available(page) && owner.tabs[page].last_window().is_some())
            }
        })
}

/// Set only on a matched/mapped rule or manual/explicit split override.
/// Never run geometry rules again for that surface after the user moves it.
struct FloatRuleHandled;

fn mark_float_rule_handled(root: &WlSurface) {
    // An explicit/manual placement remains authoritative even if rules are
    // added later by a reload.
    with_states(root, |states| {
        states.data_map.insert_if_missing(|| FloatRuleHandled);
    });
}

fn matching_float_rule(root: &WlSurface, bounds: TileRect) -> Option<FloatGeometry> {
    crate::appearance::with_float_rules(|rules| {
        if rules.is_empty() {
            return None;
        }
        with_states(root, |states| {
            if states.data_map.get::<FloatRuleHandled>().is_some() {
                return None;
            }
            let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
            let state = data.lock().unwrap();
            let app_id = state.app_id.as_deref()?;
            rules
                .iter()
                .find(|rule| rule.matches(app_id, state.title.as_deref()))
                .map(|rule| rule.geometry(bounds))
        })
    })
}

fn pending_float(
    pending: &PendingToplevel,
    bounds: TileRect,
    placement: Option<LaunchPlacement>,
) -> Option<FloatGeometry> {
    if matches!(placement, Some(LaunchPlacement::Split(_))) {
        return None;
    }
    if pending.previous_floating.is_some() {
        return pending.previous_floating;
    }
    let root = pending.window.toplevel()?.wl_surface();
    matching_float_rule(root, bounds)
}

fn surface_title(root: &WlSurface) -> String {
    with_states(root, |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let state = data.lock().unwrap();
        state.title.as_deref().map(crate::toolbar::display_title)
    })
    .unwrap_or_default()
}

fn configure_window(top: &ToplevelSurface, tile: TileRect, fullscreen: bool, floating: bool) {
    top.with_pending_state(|state| {
        state.size = Some(tile.size);
        if fullscreen {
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
            if fullscreen || floating {
                state.states.unset(edge);
            } else {
                state.states.set(edge);
            }
        }
    });
}
