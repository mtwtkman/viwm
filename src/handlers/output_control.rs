//! Minimal wlr-output-management-v1 server. The native backend initially
//! exposes existing connected heads and supports transactional placement.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use smithay::{
    output::{Mode, Output},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{
                self as config_head, ZwlrOutputConfigurationHeadV1,
            },
            zwlr_output_configuration_v1::{self as config, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self as head, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self as manager, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::{self as mode, ZwlrOutputModeV1},
        },
        wayland_server::{
            backend::{ClientId, ObjectId},
            protocol::wl_output,
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        },
    },
    utils::{Clock, Monotonic, SERIAL_COUNTER},
};

use crate::ViWm;

// v2 carries names/modes/make/model and placement. Higher versions add
// resource-release and adaptive-sync semantics which are not advertised yet.
const VERSION: u32 = 2;
const MAX_COORDINATE: i32 = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeadState {
    name: String,
    description: String,
    make: String,
    model: String,
    mode: Mode,
    position: (i32, i32),
}

impl HeadState {
    fn from_output(state: &ViWm, output: &Output) -> Option<Self> {
        let bounds = state.space.output_geometry(output)?;
        let physical = output.physical_properties();
        Some(Self {
            name: output.name(),
            description: output.description(),
            make: physical.make,
            model: physical.model,
            mode: output.current_mode()?,
            position: (bounds.loc.x, bounds.loc.y),
        })
    }
}

#[derive(Clone)]
struct HeadTag {
    manager: ObjectId,
    name: String,
}

struct Advertised {
    info: HeadState,
    head: ZwlrOutputHeadV1,
    mode: ZwlrOutputModeV1,
}

impl Advertised {
    fn new(
        dh: &DisplayHandle,
        client: &Client,
        manager: &ZwlrOutputManagerV1,
        info: HeadState,
    ) -> Option<Self> {
        let tag = HeadTag {
            manager: manager.id(),
            name: info.name.clone(),
        };
        let head = client
            .create_resource::<ZwlrOutputHeadV1, _, ViWm>(dh, manager.version(), tag.clone())
            .ok()?;
        manager.head(&head);
        head.name(info.name.clone());
        head.description(info.description.clone());
        if head.version() >= 2 {
            head.make(info.make.clone());
            head.model(info.model.clone());
        }
        let mode = client
            .create_resource::<ZwlrOutputModeV1, _, ViWm>(dh, manager.version(), tag)
            .ok()?;
        head.mode(&mode);
        mode.size(info.mode.size.w, info.mode.size.h);
        mode.refresh(info.mode.refresh);
        mode.preferred();
        head.enabled(1);
        head.current_mode(&mode);
        head.position(info.position.0, info.position.1);
        head.transform(wl_output::Transform::Normal);
        head.scale(1.0);
        Some(Self { info, head, mode })
    }

    fn finish(self, dh: &DisplayHandle) {
        self.mode.finished();
        self.head.finished();
        // v1/v2 clients have no release request for these server objects.
        let _ = dh.backend_handle().destroy_object::<ViWm>(&self.mode.id());
        let _ = dh.backend_handle().destroy_object::<ViWm>(&self.head.id());
    }
}

struct Connection {
    manager: ZwlrOutputManagerV1,
    heads: BTreeMap<String, Advertised>,
}

pub(crate) struct OutputControl {
    serial: u32,
    heads: Vec<HeadState>,
    clients: Vec<Connection>,
    // Session-local overrides survive a scanout/VT reconstruction. A
    // client can replace them with a new complete configuration.
    positions: BTreeMap<String, (i32, i32)>,
}

impl OutputControl {
    fn new() -> Self {
        Self {
            serial: SERIAL_COUNTER.next_serial().into(),
            heads: Vec::new(),
            clients: Vec::new(),
            positions: BTreeMap::new(),
        }
    }

    pub(crate) fn position(&self, name: &str) -> Option<(i32, i32)> {
        self.positions.get(name).copied()
    }

    fn sync(&mut self, dh: &DisplayHandle, heads: Vec<HeadState>) {
        if self.heads == heads {
            return;
        }
        self.heads = heads;
        self.serial = SERIAL_COUNTER.next_serial().into();
        self.clients.retain_mut(|connection| {
            if !connection.manager.is_alive() {
                return false;
            }
            let Ok(client) = dh.get_client(connection.manager.id()) else {
                return false;
            };
            let removed: Vec<_> = connection
                .heads
                .iter()
                .filter(|(name, advertised)| {
                    !self.heads.iter().any(|head| {
                        head.name == **name
                            && head.mode == advertised.info.mode
                            && head.description == advertised.info.description
                    })
                })
                .map(|(name, _)| name.clone())
                .collect();
            for name in removed {
                connection.heads.remove(&name).unwrap().finish(dh);
            }
            for info in &self.heads {
                if let Some(advertised) = connection.heads.get_mut(&info.name) {
                    if advertised.info.position != info.position {
                        advertised.head.position(info.position.0, info.position.1);
                        advertised.info.position = info.position;
                    }
                } else if let Some(advertised) =
                    Advertised::new(dh, &client, &connection.manager, info.clone())
                {
                    connection.heads.insert(info.name.clone(), advertised);
                }
            }
            connection.manager.done(self.serial);
            true
        });
    }

    fn bind(&mut self, dh: &DisplayHandle, client: &Client, manager: ZwlrOutputManagerV1) {
        let heads = self
            .heads
            .iter()
            .filter_map(|info| {
                Advertised::new(dh, client, &manager, info.clone())
                    .map(|advertised| (info.name.clone(), advertised))
            })
            .collect();
        manager.done(self.serial);
        self.clients.push(Connection { manager, heads });
    }

    fn advertised_head(&self, owner: &ObjectId, resource: &ZwlrOutputHeadV1) -> Option<String> {
        let connection = self
            .clients
            .iter()
            .find(|entry| entry.manager.id() == *owner)?;
        let tag = resource.data::<HeadTag>()?;
        if tag.manager != *owner {
            return None;
        }
        connection
            .heads
            .get(&tag.name)
            .filter(|entry| entry.head.id() == resource.id())
            .map(|_| tag.name.clone())
    }

    fn remove_client(&mut self, dh: &DisplayHandle, manager: &ZwlrOutputManagerV1) {
        if let Some(index) = self
            .clients
            .iter()
            .position(|entry| entry.manager == *manager)
        {
            let connection = self.clients.remove(index);
            for (_, head) in connection.heads {
                head.finish(dh);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ModeRequest {
    Advertised,
    Custom(i32, i32, i32),
}

#[derive(Default)]
struct RequestedHead {
    enabled: bool,
    mode: Option<ModeRequest>,
    position: Option<(i32, i32)>,
    transform: Option<wl_output::Transform>,
    scale: Option<f64>,
}

struct Transaction {
    owner: ObjectId,
    serial: u32,
    used: bool,
    invalid: bool,
    entries: BTreeMap<String, RequestedHead>,
    children: Vec<ZwlrOutputConfigurationHeadV1>,
}

type Configuration = Arc<Mutex<Transaction>>;

struct HeadConfiguration {
    transaction: Configuration,
    parent: ZwlrOutputConfigurationV1,
    name: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Rejection {
    Incomplete,
    Unsupported,
}

fn placements(
    heads: &[HeadState],
    requests: &BTreeMap<String, RequestedHead>,
) -> Result<BTreeMap<String, (i32, i32)>, Rejection> {
    if heads.is_empty() {
        return Err(Rejection::Unsupported);
    }
    if requests.len() != heads.len() || heads.iter().any(|head| !requests.contains_key(&head.name))
    {
        return Err(Rejection::Incomplete);
    }
    let mut result = BTreeMap::new();
    let mut occupied = Vec::<(i32, i32, i32, i32)>::new();
    for head in heads {
        let request = &requests[&head.name];
        // Position-only first stage: no modeset or disabling a connector.
        // Reject unsupported requests before committing any state.
        if !request.enabled
            || request
                .transform
                .is_some_and(|value| value != wl_output::Transform::Normal)
            || request.scale.is_some_and(|value| value != 1.0)
        {
            return Err(Rejection::Unsupported);
        }
        if let Some(ModeRequest::Custom(width, height, refresh)) = request.mode {
            if width != head.mode.size.w
                || height != head.mode.size.h
                || (refresh != 0 && refresh != head.mode.refresh)
            {
                return Err(Rejection::Unsupported);
            }
        }
        let (x, y) = request.position.unwrap_or(head.position);
        if !(-MAX_COORDINATE..=MAX_COORDINATE).contains(&x)
            || !(-MAX_COORDINATE..=MAX_COORDINATE).contains(&y)
        {
            return Err(Rejection::Unsupported);
        }
        let (w, h) = (head.mode.size.w, head.mode.size.h);
        if occupied
            .iter()
            .any(|&(ox, oy, ow, oh)| x < ox + ow && ox < x + w && y < oy + oh && oy < y + h)
        {
            return Err(Rejection::Unsupported);
        }
        occupied.push((x, y, w, h));
        result.insert(head.name.clone(), (x, y));
    }
    Ok(result)
}

impl ViWm {
    pub(crate) fn enable_output_control(&mut self) {
        self.output_control = Some(Box::new(OutputControl::new()));
        self.refresh_output_control();
        self.display_handle
            .create_global::<Self, ZwlrOutputManagerV1, _>(VERSION, ());
    }

    pub(crate) fn refresh_output_control(&mut self) {
        if self.output_control.is_none() {
            return;
        }
        let mut heads: Vec<_> = self
            .space
            .outputs()
            .filter_map(|output| HeadState::from_output(self, output))
            .collect();
        heads.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        self.output_control
            .as_mut()
            .unwrap()
            .sync(&self.display_handle, heads);
    }

    pub(crate) fn clear_output_control_heads(&mut self) {
        if let Some(control) = self.output_control.as_mut() {
            control.sync(&self.display_handle, Vec::new());
        }
    }

    fn apply_output_positions(&mut self, positions: BTreeMap<String, (i32, i32)>) {
        let outputs: Vec<_> = self.space.outputs().cloned().collect();
        for output in &outputs {
            let position = positions[&output.name()].into();
            output.change_current_state(None, None, None, Some(position));
            self.space.map_output(output, position);
        }
        // All positions change before any layout is recalculated.
        for output in &outputs {
            self.retile_output(output);
            self.arrange_launcher(output);
        }
        self.output_control
            .as_mut()
            .unwrap()
            .positions
            .extend(positions);
        self.refresh_pointer(Clock::<Monotonic>::new().now().as_millis());
        self.sync_cursor_output();
    }
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for ViWm {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        state
            .output_control
            .as_mut()
            .unwrap()
            .bind(dh, client, manager);
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for ViWm {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwlrOutputManagerV1,
        request: manager::Request,
        _: &(),
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            manager::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    Arc::new(Mutex::new(Transaction {
                        owner: resource.id(),
                        serial,
                        used: false,
                        invalid: false,
                        entries: BTreeMap::new(),
                        children: Vec::new(),
                    })),
                );
            }
            manager::Request::Stop => {
                state
                    .output_control
                    .as_mut()
                    .unwrap()
                    .remove_client(dh, resource);
                resource.finished();
            }
            _ => (),
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwlrOutputManagerV1, _: &()) {
        if let Some(control) = state.output_control.as_mut() {
            control.remove_client(&state.display_handle, resource);
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadTag> for ViWm {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputHeadV1,
        _: head::Request,
        _: &HeadTag,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, HeadTag> for ViWm {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputModeV1,
        _: mode::Request,
        _: &HeadTag,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, Configuration> for ViWm {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: config::Request,
        data: &Configuration,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mut transaction = data.lock().unwrap();
        if transaction.used {
            if !matches!(request, config::Request::Destroy) {
                if let config::Request::EnableHead { id, .. } = request {
                    data_init.init(
                        id,
                        HeadConfiguration {
                            transaction: data.clone(),
                            parent: resource.clone(),
                            name: None,
                        },
                    );
                }
                resource.post_error(config::Error::AlreadyUsed, "Configuration already used");
            }
            return;
        }
        let control = state.output_control.as_ref().unwrap();
        match request {
            config::Request::EnableHead { id, head } => {
                let name = control.advertised_head(&transaction.owner, &head);
                let child = data_init.init(
                    id,
                    HeadConfiguration {
                        transaction: data.clone(),
                        parent: resource.clone(),
                        name: name.clone(),
                    },
                );
                transaction.children.push(child);
                if let Some(name) = name {
                    if transaction.entries.contains_key(&name) {
                        resource.post_error(
                            config::Error::AlreadyConfiguredHead,
                            "Head already configured",
                        );
                    } else {
                        transaction.entries.insert(
                            name,
                            RequestedHead {
                                enabled: true,
                                ..Default::default()
                            },
                        );
                    }
                } else {
                    transaction.invalid = true;
                }
            }
            config::Request::DisableHead { head } => {
                if let Some(name) = control.advertised_head(&transaction.owner, &head) {
                    if transaction.entries.contains_key(&name) {
                        resource.post_error(
                            config::Error::AlreadyConfiguredHead,
                            "Head already configured",
                        );
                    } else {
                        transaction.entries.insert(name, RequestedHead::default());
                    }
                } else {
                    transaction.invalid = true;
                }
            }
            config::Request::Apply | config::Request::Test => {
                transaction.used = true;
                if transaction.serial != control.serial
                    || !control
                        .clients
                        .iter()
                        .any(|entry| entry.manager.id() == transaction.owner)
                {
                    resource.cancelled();
                    return;
                }
                if transaction.invalid {
                    resource.failed();
                    return;
                }
                match placements(&control.heads, &transaction.entries) {
                    Ok(positions) => {
                        drop(transaction);
                        if matches!(request, config::Request::Apply) {
                            if state.space.outputs().count() != positions.len()
                                || state
                                    .space
                                    .outputs()
                                    .any(|output| !positions.contains_key(&output.name()))
                            {
                                resource.cancelled();
                                return;
                            }
                            state.apply_output_positions(positions);
                            resource.succeeded();
                            state.refresh_output_control();
                        } else {
                            resource.succeeded();
                        }
                    }
                    Err(Rejection::Incomplete) => resource.post_error(
                        config::Error::UnconfiguredHead,
                        "Every head must be configured",
                    ),
                    Err(Rejection::Unsupported) => resource.failed(),
                }
            }
            config::Request::Destroy => (),
            _ => (),
        }
    }

    fn destroyed(
        state: &mut Self,
        _: ClientId,
        _: &ZwlrOutputConfigurationV1,
        data: &Configuration,
    ) {
        let children = {
            let mut transaction = data.lock().unwrap();
            transaction.used = true;
            std::mem::take(&mut transaction.children)
        };
        for child in children {
            let _ = state
                .display_handle
                .backend_handle()
                .destroy_object::<Self>(&child.id());
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, HeadConfiguration> for ViWm {
    fn request(
        _: &mut Self,
        _: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: config_head::Request,
        data: &HeadConfiguration,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut transaction = data.transaction.lock().unwrap();
        if transaction.used {
            data.parent
                .post_error(config::Error::AlreadyUsed, "Configuration already used");
            return;
        }
        let Some(name) = &data.name else { return };
        let owner = transaction.owner.clone();
        let Some(entry) = transaction.entries.get_mut(name) else {
            return;
        };
        let mut duplicate = false;
        match request {
            config_head::Request::SetMode { mode } => {
                if !mode
                    .data::<HeadTag>()
                    .is_some_and(|tag| tag.name == *name && tag.manager == owner)
                {
                    resource.post_error(
                        config_head::Error::InvalidMode,
                        "Mode belongs to another head",
                    );
                    return;
                }
                duplicate = entry.mode.replace(ModeRequest::Advertised).is_some();
            }
            config_head::Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                if width <= 0 || height <= 0 || refresh < 0 {
                    resource.post_error(
                        config_head::Error::InvalidCustomMode,
                        "Invalid dimensions or refresh",
                    );
                    return;
                }
                duplicate = entry
                    .mode
                    .replace(ModeRequest::Custom(width, height, refresh))
                    .is_some();
            }
            config_head::Request::SetPosition { x, y } => {
                duplicate = entry.position.replace((x, y)).is_some()
            }
            config_head::Request::SetTransform { transform } => {
                let WEnum::Value(transform) = transform else {
                    resource.post_error(config_head::Error::InvalidTransform, "Unknown transform");
                    return;
                };
                duplicate = entry.transform.replace(transform).is_some();
            }
            config_head::Request::SetScale { scale } => {
                if !scale.is_finite() || scale <= 0.0 {
                    resource.post_error(config_head::Error::InvalidScale, "Invalid scale");
                    return;
                }
                duplicate = entry.scale.replace(scale).is_some();
            }
            _ => (),
        }
        if duplicate {
            resource.post_error(config_head::Error::AlreadySet, "Property already set");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str, x: i32) -> HeadState {
        HeadState {
            name: name.into(),
            description: name.into(),
            make: "test".into(),
            model: "test".into(),
            mode: Mode {
                size: (100, 100).into(),
                refresh: 60_000,
            },
            position: (x, 0),
        }
    }

    #[test]
    fn placement_is_atomic_and_rejects_unsupported_changes() {
        let heads = vec![fixture("a", 0), fixture("b", 100)];
        let mut requests = BTreeMap::from([
            (
                "a".into(),
                RequestedHead {
                    enabled: true,
                    position: Some((100, 0)),
                    ..Default::default()
                },
            ),
            (
                "b".into(),
                RequestedHead {
                    enabled: true,
                    position: Some((0, 0)),
                    ..Default::default()
                },
            ),
        ]);
        assert_eq!(placements(&heads, &requests).unwrap()["a"], (100, 0));
        requests.get_mut("b").unwrap().position = Some((100, 0));
        assert_eq!(placements(&heads, &requests), Err(Rejection::Unsupported));
        requests.get_mut("b").unwrap().position = Some((0, 0));
        requests.get_mut("b").unwrap().enabled = false;
        assert_eq!(placements(&heads, &requests), Err(Rejection::Unsupported));
        requests.remove("b");
        assert_eq!(placements(&heads, &requests), Err(Rejection::Incomplete));
    }
}
