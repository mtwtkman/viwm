//! A short-lived launch intent, attached to the selected app's Wayland connection.
//! Using a separate display socket leaves fuzzel's desktop entry and launch-prefix
//! configuration alone, without guessing which newly appearing window it launched.
use std::{
    collections::HashMap,
    io,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use smithay::{
    output::Output,
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            RegistrationToken,
        },
        wayland_server::{backend::ClientId, protocol::wl_surface::WlSurface, Resource},
    },
    wayland::socket::ListeningSocketSource,
};

use crate::{layout::Axis, state::ClientState, ViWm};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchPlacement {
    Auto,
    Split(Axis),
    Workspace,
    Tab,
}

const LAUNCH_GRACE: Duration = Duration::from_secs(30);
const MAX_ROUTES: usize = 32;

/// Optional lifecycle diagnostics; never print activation tokens, titles or input.
pub(crate) fn trace(args: std::fmt::Arguments<'_>) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("VIWM_LAUNCH_DIAGNOSTIC").is_some()) {
        eprintln!("viwm-launch: {args}");
    }
}

pub(crate) struct LaunchIntent {
    pub(crate) id: u64,
    pub(crate) created: Instant,
    mode: Mutex<Option<LaunchPlacement>>,
    pub(crate) output: Option<Output>,
    pub(crate) tab_id: Option<u64>,
    clients: AtomicUsize,
    launcher_client: Mutex<Option<ClientId>>,
}

impl LaunchIntent {
    pub(crate) fn placement(&self, consume: bool) -> Option<LaunchPlacement> {
        let mut mode = self.mode.lock().unwrap();
        if consume {
            mode.take()
        } else {
            *mode
        }
    }

    pub(crate) fn register_launcher(&self, surface: &WlSurface) {
        if let Some(client) = surface.client() {
            let mut owner = self.launcher_client.lock().unwrap();
            if owner.is_none() {
                *owner = Some(client.id());
            }
        }
    }

    pub(crate) fn connected(&self) {
        self.clients.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn disconnected(&self) {
        self.clients.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Route {
    source: RegistrationToken,
    intent: Arc<LaunchIntent>,
    expired: bool,
}

#[derive(Default)]
pub(crate) struct LaunchRoutes {
    sequence: u64,
    active: Option<u64>,
    authorized: Option<u64>,
    routes: HashMap<u64, Route>,
}

impl LaunchRoutes {
    pub(crate) fn active_intent(&self) -> Option<Arc<LaunchIntent>> {
        self.routes
            .get(&self.active?)
            .map(|route| route.intent.clone())
    }

    pub(crate) fn authorized_launcher(&self, client: &ClientId) -> Option<Arc<LaunchIntent>> {
        let route = self.routes.get(&self.authorized?)?;
        (!route.expired && route.intent.launcher_client.lock().unwrap().as_ref() == Some(client))
            .then(|| route.intent.clone())
    }

    pub(crate) fn revoke_activation_except(&mut self, keep: Option<&Arc<LaunchIntent>>) {
        if self
            .authorized
            .and_then(|id| self.routes.get(&id))
            .is_some_and(|route| keep.is_none_or(|intent| !Arc::ptr_eq(intent, &route.intent)))
        {
            self.authorized = None;
        }
    }

    pub(crate) fn revoke_activation(&mut self, intent: &Arc<LaunchIntent>) {
        if self
            .authorized
            .and_then(|id| self.routes.get(&id))
            .is_some_and(|route| Arc::ptr_eq(intent, &route.intent))
        {
            self.authorized = None;
        }
    }
}

impl ViWm {
    pub(crate) fn prepare_launch_route(
        &mut self,
        mode: LaunchPlacement,
    ) -> io::Result<(String, String)> {
        self.prune_launch_routes();
        if self.launch_routes.routes.len() >= MAX_ROUTES {
            return Err(io::Error::other("too many active launch displays"));
        }
        self.launch_routes.sequence = self.launch_routes.sequence.wrapping_add(1);
        let id = self.launch_routes.sequence;
        let name = format!("viwm-launch-{}-{id}", std::process::id());
        let socket = ListeningSocketSource::with_name(&name)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let intent = Arc::new(LaunchIntent {
            id,
            created: Instant::now(),
            mode: Mutex::new(Some(mode)),
            output: self.active_output().cloned(),
            tab_id: self.active_output().map(|_| self.tab().id),
            clients: AtomicUsize::new(0),
            launcher_client: Mutex::new(None),
        });
        let for_clients = intent.clone();
        let source = self
            .loop_handle
            .insert_source(socket, move |stream, _, state| {
                let client = ClientState {
                    launch_intent: Some(for_clients.clone()),
                    ..ClientState::default()
                };
                if let Err(error) = state.display_handle.insert_client(stream, Arc::new(client)) {
                    eprintln!("Could not accept placed app connection: {error}");
                }
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        self.launch_routes.routes.insert(
            id,
            Route {
                source,
                intent: intent.clone(),
                expired: false,
            },
        );
        trace(format_args!("route {id}: prepared {mode:?}"));
        self.launch_routes.active = Some(id);
        self.launch_routes.authorized = Some(id);
        // A single-instance application may accept a D-Bus/remote request
        // instead of connecting to this display. Pass an explicit activation
        // capability as a second, independent correlation path.
        let token = self.create_launch_activation_token(intent);
        Ok((name, token))
    }

    pub(crate) fn finish_launch_route(&mut self, launched: bool) {
        let Some(id) = self.launch_routes.active.take() else {
            return;
        };
        trace(format_args!(
            "route {id}: launcher exited, success={launched}"
        ));
        // fuzzel may exit before the chosen app connects. Keep the display
        // available during startup, then remove it once it has no clients.
        if launched
            && self
                .loop_handle
                .insert_source(Timer::from_duration(LAUNCH_GRACE), move |_, _, state| {
                    state.expire_launch_route(id);
                    TimeoutAction::Drop
                })
                .is_ok()
        {
            return;
        }
        self.expire_launch_route(id);
    }

    fn expire_launch_route(&mut self, id: u64) {
        if let Some(route) = self.launch_routes.routes.get_mut(&id) {
            trace(format_args!("route {id}: expired"));
            route.expired = true;
            route.intent.placement(true);
            let intent = route.intent.clone();
            self.revoke_launch_activation(&intent);
        }
        self.prune_launch_routes();
    }

    pub(crate) fn prune_launch_routes(&mut self) {
        self.launch_routes.routes.retain(|_, route| {
            if route.expired && route.intent.clients.load(Ordering::Relaxed) == 0 {
                self.loop_handle.remove(route.source);
                false
            } else {
                true
            }
        });
    }
}

pub(crate) fn launch_intent(surface: &WlSurface) -> Option<Arc<LaunchIntent>> {
    let client = surface.client()?;
    client.get_data::<ClientState>()?.launch_intent.clone()
}

pub(crate) fn launch_placement(surface: &WlSurface, consume: bool) -> Option<LaunchPlacement> {
    launch_intent(surface)?.placement(consume)
}

/// A route is bound to the originating output until its first toplevel has
/// consumed placement (or the route expires). Never use the current focus as
/// a proxy for where a slow-launched application was requested.
pub(crate) fn launch_origin(surface: &WlSurface) -> Option<Output> {
    let client = surface.client()?;
    let intent = client.get_data::<ClientState>()?.launch_intent.as_ref()?;
    let live = intent.mode.lock().unwrap().is_some();
    if live {
        intent.output.clone()
    } else {
        None
    }
}

/// Preserve the exact tab where the launcher was opened, even if the
/// user switches tabs/workspaces or the output is retired before mapping.
pub(crate) fn launch_origin_tab(surface: &WlSurface) -> Option<u64> {
    let client = surface.client()?;
    let intent = client.get_data::<ClientState>()?.launch_intent.as_ref()?;
    let live = intent.mode.lock().unwrap().is_some();
    live.then_some(intent.tab_id).flatten()
}
