use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    sync::Arc,
};

use smithay::{
    desktop::{PopupGrab, PopupManager, Space, Window},
    input::{keyboard::Keycode, pointer::CursorImageStatus, Seat, SeatState},
    output::Output,
    reexports::{
        calloop::{
            generic::Generic, EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction,
            RegistrationToken,
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Clock, Logical, Monotonic, Point, Rectangle, Serial, SERIAL_COUNTER},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        output::OutputManagerState,
        selection::{
            data_device::DataDeviceState, primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState,
        },
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{decoration::XdgDecorationState, XdgShellState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        xdg_activation::XdgActivationState,
    },
};

use crate::{
    error::{InitError, WaylandDispatchError},
    input::{InputMode, ModalSequence, NativeKeyAction},
    layout::Direction,
    output::{OutputWorkspace, OutputWorkspaces, TabPage},
};

pub struct ViWm {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    pub space: Space<Window>,
    pub(crate) workspaces: OutputWorkspaces,
    pub(crate) pending_toplevels: HashMap<WlSurface, PendingToplevel>,
    // Only allocated while an explicit scoped close is awaiting clients.
    pub(crate) close_batch: Option<Vec<u64>>,
    pub(crate) command_error: Option<&'static str>,
    pub(crate) desktop_hidden: bool,
    pub(crate) ime_enabled: bool,
    pub(crate) ime_serial: crate::handlers::ime_serial::ImeSerial,
    pub(crate) clipboard: Option<Box<crate::clipboard::Clipboard>>,
    #[cfg(feature = "test-privacy-shield")]
    pub(crate) test_privacy_shield: bool,
    pub(crate) session_lock: crate::handlers::session_lock::SessionLock,
    pub(crate) output_control: Option<Box<crate::handlers::output_control::OutputControl>>,
    pub loop_signal: LoopSignal,
    pub(crate) loop_handle: LoopHandle<'static, Self>,
    pub(crate) fuzzel_watch: Option<RegistrationToken>,
    pub(crate) launch_routes: crate::launch_route::LaunchRoutes,
    pub(crate) native: bool,
    pub(crate) battery: Option<crate::power::Battery>,
    pub(crate) bluetooth: Option<crate::bluetooth::Bluetooth>,
    pub(crate) network: Option<crate::network::Network>,
    pub(crate) resources: crate::resources::Resources,
    pub(crate) volume: Option<crate::volume::Volume>,
    pub(crate) audio_control: Option<crate::volume::ControlSender>,
    pub(crate) native_action: Option<NativeKeyAction>,
    pub(crate) input_mode: InputMode,
    pub(crate) cursor_image: CursorImageStatus,
    pub(crate) cursor_output: Option<Output>,
    pub(crate) modal_sequence: ModalSequence,
    pub(crate) focus_prefix_started: Option<u32>,
    // One successful directional move, for reversing an ambiguous boundary.
    pub(crate) last_directional_focus: Option<(Direction, WlSurface, WlSurface)>,
    pub(crate) picker: Option<Box<crate::scene::pick::Picker>>,
    pub(crate) intercepted_keys: HashSet<Keycode>,

    // Smithay State
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub(crate) layer_shell_state: WlrLayerShellState,
    pub(crate) launcher_surface: Option<WlSurface>,
    pub(crate) launcher_focus: Option<crate::handlers::launcher::LauncherFocus>,
    pub(crate) activation_state: XdgActivationState,
    pub(crate) activation_input: Option<crate::handlers::activation::ActivationInput>,
    pub shm_state: ShmState,
    pub(crate) client_dmabuf: Option<Box<crate::handlers::dmabuf::ClientDmabuf>>,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<ViWm>,
    pub(crate) idle_notifier: IdleNotifierState<Self>,
    pub(crate) idle_inhibitors: HashMap<WlSurface, usize>,
    pub(crate) idle_output_active: bool,
    pub data_device_state: DataDeviceState,
    pub(crate) primary_selection_state: PrimarySelectionState,
    pub(crate) data_control_state: DataControlState,
    pub popups: PopupManager,
    pub(crate) popup_grab: Option<PopupGrab<Self>>,
    pub(crate) popup_input: VecDeque<(Serial, WlSurface)>,

    pub seat: Seat<Self>,
}

pub(crate) struct PendingToplevel {
    pub(crate) window: Window,
    pub(crate) routed_intent: Option<Arc<crate::launch_route::LaunchIntent>>,
    pub(crate) previous_tab: Option<u64>,
    pub(crate) origin_tab: Option<u64>,
    pub(crate) previous_floating: Option<crate::floating::FloatGeometry>,
    pub(crate) output: Option<Output>,
    pub(crate) fullscreen: bool,
}

impl PendingToplevel {
    pub(crate) fn placement(&self, consume: bool) -> Option<crate::launch_route::LaunchPlacement> {
        if let Some(intent) = &self.routed_intent {
            return intent.placement(consume);
        }
        crate::launch_route::launch_placement(self.window.toplevel()?.wl_surface(), consume)
    }

    pub(crate) fn target_tab(&self) -> Option<u64> {
        self.previous_tab.or(self.origin_tab)
    }
}

impl ViWm {
    /// Set the seat's XKB map before any startup or Wayland client runs. The
    /// same keyboard drives modal shortcuts and the keymap sent to clients.
    pub(crate) fn apply_keymap(&mut self, keymap: Option<String>) -> Result<(), InitError> {
        if let Some(keymap) = keymap {
            let keyboard = self.seat.get_keyboard().expect("keyboard is initialized");
            keyboard
                .set_keymap_from_string(self, keymap)
                .map_err(InitError::Keymap)?;
        }
        Ok(())
    }

    pub(crate) fn new(
        event_loop: &mut EventLoop<'static, ViWm>,
        display: Display<Self>,
        seat_name: &str,
    ) -> Result<Self, InitError> {
        let start_time = std::time::Instant::now();

        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let activation_state = XdgActivationState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        XdgDecorationState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let mut seat_state = SeatState::new();
        let idle_notifier = IdleNotifierState::new(&dh, event_loop.handle());
        IdleInhibitManagerState::new::<Self>(&dh);
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let data_control_state =
            DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |client| {
                client
                    .get_data::<ClientState>()
                    .is_some_and(|state| !state.input_method)
            });
        let popups = PopupManager::default();

        // A seat is a group of keyboards, pointer and touch devices.
        // A seat typically has a pointer and maintains a keyboard focus and a pointer focus.
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, seat_name);

        // Notify clients that we have a keyboard, for the sake of the example we assume that keyboard is always present.
        // You may want to track keyboard hot-plug in real compositor.
        let repeat_delay = 200;
        // The real IME integration test sends short taps, not held keys.
        // A loaded virtual CI runner can delay delivery of the key release
        // beyond 200ms and trigger Fcitx's own virtual-keyboard repeat.
        // Keep production repeat settings unchanged; only widen the tap
        // timing margin in the explicitly enabled nested test fixture.
        #[cfg(feature = "test-privacy-shield")]
        let repeat_delay = if std::env::var_os("VIWM_TEST_IME_TAPS").is_some() {
            2_000
        } else {
            repeat_delay
        };
        seat.add_keyboard(Default::default(), repeat_delay, 25)
            .map_err(InitError::Keyboard)?;

        // Notify clients that we have a pointer (mouse)
        // Here we assume that there is always pointer plugged in
        seat.add_pointer();

        // A space represents a two-dimensional plane. Windows and Outputs can be mapped onto it.
        //
        // Windows get a position and stacking order through mapping.
        // Outputs become views of a part of the Space and can be rendered via Space::render_output.
        let space = Space::default();

        let socket_name = Self::init_wayland_listener(display, event_loop)?;

        // Get the loop signal, used to stop the event loop
        let loop_signal = event_loop.get_signal();

        Ok(Self {
            start_time,
            display_handle: dh,

            space,
            workspaces: OutputWorkspaces::default(),
            pending_toplevels: HashMap::new(),
            close_batch: None,
            command_error: None,
            desktop_hidden: false,
            ime_enabled: false,
            ime_serial: Default::default(),
            clipboard: None,
            #[cfg(feature = "test-privacy-shield")]
            test_privacy_shield: false,
            session_lock: Default::default(),
            output_control: None,
            loop_signal,
            loop_handle: event_loop.handle(),
            fuzzel_watch: None,
            launch_routes: Default::default(),
            native: false,
            battery: None,
            bluetooth: None,
            network: None,
            resources: Default::default(),
            volume: None,
            audio_control: None,
            native_action: None,
            input_mode: InputMode::default(),
            cursor_image: CursorImageStatus::default_named(),
            cursor_output: None,
            modal_sequence: ModalSequence::default(),
            focus_prefix_started: None,
            last_directional_focus: None,
            picker: None,
            intercepted_keys: HashSet::new(),
            socket_name,

            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            launcher_surface: None,
            launcher_focus: None,
            activation_state,
            activation_input: None,
            shm_state,
            client_dmabuf: None,
            output_manager_state,
            seat_state,
            idle_notifier,
            idle_inhibitors: HashMap::new(),
            idle_output_active: true,
            data_device_state,
            primary_selection_state,
            data_control_state,
            popups,
            popup_grab: None,
            popup_input: VecDeque::new(),
            seat,
        })
    }

    // The first output owns the initial workspace; additional outputs are
    // registered only when a backend explicitly enables them.
    pub(crate) fn register_output(&mut self, output: &Output, location: Point<i32, Logical>) {
        self.workspaces.register(output);
        self.space.map_output(output, location);
        self.sync_lock_outputs();
    }

    // Only the native backend calls this after retiring/disabling the old
    // scanout. Keep tabs intact instead of discarding applications.
    pub(crate) fn retire_output(&mut self, output: &Output, fallback: &Output) {
        if output == fallback
            || self.workspaces.get(output).is_none()
            || self.workspaces.get(fallback).is_none()
        {
            return;
        }
        let time = Clock::<Monotonic>::new().now().as_millis();
        self.close_launcher();
        self.close_output_layers(output);
        self.dismiss_popup_grab(time);
        let was_active = self.active_output() == Some(output);
        let old_focus = self.desktop_return_focus();
        let windows: Vec<_> = self
            .space
            .elements()
            .filter(|window| {
                window
                    .toplevel()
                    .and_then(|top| self.workspaces.locate_window(top.wl_surface()))
                    .is_some_and(|(owner, _, _)| {
                        owner == output || (was_active && owner == fallback)
                    })
            })
            .cloned()
            .collect();
        for window in windows {
            self.space.unmap_elem(&window);
        }
        if !self.workspaces.retire(output, fallback) {
            return;
        }
        for pending in self.pending_toplevels.values_mut() {
            if pending.output.as_ref() == Some(output) {
                pending.output = Some(fallback.clone());
            }
        }
        self.prune_hidden_workspaces();
        self.space.unmap_output(output);
        self.sync_lock_outputs();
        self.retile_output(fallback);
        if was_active {
            let focus = old_focus
                .filter(|surface| {
                    self.window_on_tab(surface).is_some_and(|(index, window)| {
                        index == self.workspaces.active.active_tab
                            && self.space.element_location(window).is_some()
                    })
                })
                .or_else(|| {
                    self.tab().focus.clone().filter(|surface| {
                        self.window_on_tab(surface).is_some_and(|(_, window)| {
                            self.space.element_location(window).is_some()
                        })
                    })
                })
                .or_else(|| {
                    self.tab().expanded_surface().cloned().filter(|surface| {
                        self.window_on_tab(surface).is_some_and(|(_, window)| {
                            self.space.element_location(window).is_some()
                        })
                    })
                })
                .or_else(|| {
                    self.tab()
                        .last_window()
                        .filter(|window| self.space.element_location(window).is_some())
                        .and_then(Window::toplevel)
                        .map(|top| top.wl_surface().clone())
                });
            if self.desktop_hidden {
                self.session_lock.replace_return_focus(focus);
            } else {
                self.set_window_focus(focus.clone(), SERIAL_COUNTER.next_serial());
                self.refresh_focused_title(focus.as_ref());
            }
        }
        self.refresh_pointer(time);
        self.sync_cursor_output();
    }

    pub(crate) fn active_output(&self) -> Option<&Output> {
        self.workspaces.active.output()
    }

    pub(crate) fn active_output_geometry(&self) -> Option<Rectangle<i32, Logical>> {
        self.active_output()
            .and_then(|output| self.space.output_geometry(output))
    }

    pub(crate) fn workspace_for_output(&self, output: &Output) -> Option<&OutputWorkspace> {
        self.workspaces.get(output)
    }

    pub(crate) fn pointer_geometry(&self) -> impl Iterator<Item = Rectangle<i32, Logical>> + '_ {
        self.space
            .outputs()
            .filter_map(|output| self.space.output_geometry(output))
    }

    pub(crate) fn activate_workspace(&mut self, output: &Output) -> bool {
        if self.active_output() == Some(output) {
            return true;
        }
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.workspaces.get(output).is_none()
        {
            return false;
        }
        let previous = self.desktop_return_focus().filter(|surface| {
            self.window_on_tab(surface)
                .is_some_and(|(index, _)| index == self.workspaces.active.active_tab)
        });
        // A moved root can already belong to the destination. Keep the
        // source's explicitly chosen replacement instead of erasing it.
        if previous.is_some() {
            self.tab_mut().focus = previous;
        }
        self.last_directional_focus = None;
        self.focus_prefix_started = None;
        self.modal_sequence = Default::default();
        self.command_error = None;
        self.workspaces.activate(output)
    }

    pub(crate) fn tab(&self) -> &TabPage {
        self.workspaces.active.tab()
    }

    pub(crate) fn tab_mut(&mut self) -> &mut TabPage {
        self.workspaces.active.tab_mut()
    }

    pub(crate) fn window_on_tab(&self, root: &WlSurface) -> Option<(usize, &Window)> {
        self.workspaces.active.window_on_tab(root)
    }

    fn init_wayland_listener(
        display: Display<ViWm>,
        event_loop: &mut EventLoop<ViWm>,
    ) -> Result<OsString, InitError> {
        let listening_socket = ListeningSocketSource::new_auto().map_err(InitError::Socket)?;
        let socket_name = listening_socket.socket_name().to_os_string();
        let loop_handle = event_loop.handle();

        let listener = loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                // A failed client registration must not take down other clients.
                if let Err(error) = state
                    .display_handle
                    .insert_client(client_stream, Arc::new(ClientState::default()))
                {
                    crate::error::report("Could not register Wayland client", &error);
                }
            })
            .map_err(|error| InitError::RegisterListener(error.error))?;

        // A display-wide transport failure is fatal to this event loop. Return
        // the error, allowing normal teardown (including DRM/seat cleanup).
        let registration = loop_handle.insert_source(
            Generic::new_with_error::<WaylandDispatchError>(display, Interest::READ, Mode::Level),
            |_, display, state| {
                // Safety: we don't drop the display.
                unsafe {
                    display
                        .get_mut()
                        .dispatch_clients(state)
                        .map_err(WaylandDispatchError)?;
                }
                state.prune_launch_routes();
                state.advance_clipboard();
                state.refresh_idle_inhibition();
                Ok(PostAction::Continue)
            },
        );
        if let Err(error) = registration {
            loop_handle.remove(listener);
            return Err(InitError::RegisterDisplay(error.error));
        }

        Ok(socket_name)
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.desktop_hidden {
            return None;
        }
        if self.launcher_focus.is_some() {
            return self.launcher_surface_under(pos);
        }
        if let Some(surface) = self.passive_surface_under(pos) {
            return Some(surface);
        }
        if self.on_toolbar(pos) {
            return None;
        }
        self.window_surface_under(pos)
            .map(|(_, surface, location)| (surface, location))
    }

    pub(crate) fn show_toolbar_on(&self, output: &Output) -> bool {
        self.workspace_for_output(output).is_some_and(|workspace| {
            !workspace.tab().client_fullscreen()
                || (self.active_output() == Some(output)
                    && (self.modal_sequence.command().is_some() || self.command_error.is_some()))
        })
    }

    pub(crate) fn on_toolbar(&self, pos: Point<f64, Logical>) -> bool {
        self.space.output_under(pos).any(|output| {
            self.show_toolbar_on(output)
                && self
                    .space
                    .output_geometry(output)
                    .is_some_and(|mut bounds| {
                        bounds.size.h = crate::toolbar::height(bounds.size.h);
                        bounds.to_f64().contains(pos)
                    })
        })
    }
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub(crate) disconnected: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) launch_intent: Option<Arc<crate::launch_route::LaunchIntent>>,
    pub(crate) input_method: bool,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {
        if let Some(intent) = &self.launch_intent {
            intent.connected();
        }
    }
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        self.disconnected
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(intent) = &self.launch_intent {
            intent.disconnected();
        }
    }
}
