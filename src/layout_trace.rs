//! Opt-in XDG geometry diagnostics for native resize failures. Only record
//! changed geometry or configure/commit state; never log app titles or input.
use std::{cell::Cell, sync::OnceLock};

use smithay::{
    desktop::Window,
    reexports::wayland_server::Resource,
    utils::{Logical, Serial, Size},
    wayland::{
        compositor::with_states,
        shell::xdg::{SurfaceCachedState, XdgToplevelSurfaceData},
    },
};

use crate::layout::TileRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Snapshot {
    tile: TileRect,
    geometry: TileRect,
    bbox: TileRect,
    declared_geometry: Option<TileRect>,
    server_size: Option<Size<i32, Logical>>,
    committed_size: Option<Size<i32, Logical>>,
    committed_serial: Option<Serial>,
    pending_serial: Option<Serial>,
    min_size: Size<i32, Logical>,
    max_size: Size<i32, Logical>,
}

struct Trace {
    tile: Cell<TileRect>,
    previous: Cell<Option<Snapshot>>,
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("VIWM_LAYOUT_DIAGNOSTIC").is_some())
}

pub(crate) fn requested(window: &Window, tile: TileRect, serial: Option<Serial>) {
    if !enabled() {
        return;
    }
    window.user_data().insert_if_missing(|| Trace {
        tile: Cell::new(tile),
        previous: Cell::new(None),
    });
    let trace = window.user_data().get::<Trace>().unwrap();
    trace.tile.set(tile);
    record(window, trace, serial, "configure");
}

pub(crate) fn committed(window: &Window) {
    if !enabled() {
        return;
    }
    if let Some(trace) = window.user_data().get::<Trace>() {
        record(window, trace, None, "commit");
    }
}

fn record(window: &Window, trace: &Trace, sent: Option<Serial>, event: &str) {
    let Some(top) = window.toplevel() else {
        return;
    };
    let root = top.wl_surface();
    // Window::geometry also reads the surface state; do not recurse into
    // the same role/cache lock from inside with_states.
    let geometry = window.geometry();
    let bbox = window.bbox();
    let snapshot = with_states(root, |states| {
        let role = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let role = role.lock().unwrap();
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let cached = cached.current();
        Some(Snapshot {
            tile: trace.tile.get(),
            geometry,
            bbox,
            declared_geometry: cached.geometry,
            server_size: role.current_server_state().size,
            committed_size: role.current.size,
            committed_serial: role.current_serial,
            pending_serial: role.pending_configures().last().map(|c| c.serial),
            min_size: cached.min_size,
            max_size: cached.max_size,
        })
    });
    if let Some(snapshot) = snapshot {
        if trace.previous.replace(Some(snapshot)) != Some(snapshot) || sent.is_some() {
            eprintln!(
                "viwm-layout: {event} surface={:?} sent={sent:?} {snapshot:?}",
                root.id()
            );
        }
    }
}
