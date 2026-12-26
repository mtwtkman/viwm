use smithay::backend::{
    allocator::{
        dmabuf::Dmabuf,
        gbm::{GbmAllocator, GbmBufferFlags},
        Fourcc,
    },
    drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmNode, GbmBufferedSurface, NodeType},
    egl::{EGLContext, EGLDisplay},
    renderer::gles::GlesRenderer,
    session::{
        libseat::{LibSeatSession, LibSeatSessionNotifier},
        Session,
    },
    udev::UdevBackend,
};
use smithay::reexports::{
    drm::{
        control::{connector, crtc, Device as ControlDevice, Mode, ModeTypeFlags},
        Device,
    },
    gbm::Device as GbmDevice,
    rustix::fs::OFlags,
};
use smithay::utils::DeviceFd;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    os::fd::{AsFd, BorrowedFd},
    path::{Path, PathBuf},
    rc::Rc,
};

mod identity;
mod topology;
use crate::handlers::output_control::HeadInfo;
use smithay::output::Mode as WaylandMode;
use topology::{assign_crtcs, InlineList};

struct OutputDevice<'a>(BorrowedFd<'a>);

impl AsFd for OutputDevice<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0
    }
}

impl Device for OutputDevice<'_> {}
impl ControlDevice for OutputDevice<'_> {}

fn select_output(
    device: &OutputDevice<'_>,
) -> std::io::Result<Option<(connector::Handle, crtc::Handle, Mode)>> {
    let resources = device.resource_handles()?;
    println!("  CRTCs: {:?}", resources.crtcs());
    for &handle in resources.connectors() {
        let connector = device.get_connector(handle, false)?;
        println!("  Connector {handle:?}: {:?}", connector.state());
        if connector.state() != connector::State::Connected {
            continue;
        }
        let Some(mode) = connector
            .modes()
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| connector.modes().first())
            .copied()
        else {
            continue;
        };

        for &encoder_handle in connector.encoders() {
            let encoder = device.get_encoder(encoder_handle)?;
            let compatible = resources.filter_crtcs(encoder.possible_crtcs());
            if let Some(crtc) = encoder
                .crtc()
                .filter(|crtc| compatible.contains(crtc))
                .or_else(|| compatible.first().copied())
            {
                return Ok(Some((handle, crtc, mode)));
            }
        }
    }
    Ok(None)
}

struct OutputSpec {
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    name: Option<String>,
    details: Option<Box<ConnectorDetails>>,
}

struct ConnectorDetails {
    head: HeadInfo,
    modes: Vec<Mode>,
}

fn select_outputs(
    device: &OutputDevice<'_>,
    multi_monitor: bool,
) -> std::io::Result<InlineList<OutputSpec>> {
    let mut selected = InlineList::default();
    if !multi_monitor {
        if let Some((connector, crtc, mode)) = select_output(device)? {
            selected.push(OutputSpec {
                connector,
                crtc,
                mode,
                name: None,
                details: None,
            });
        }
        return Ok(selected);
    }

    let resources = device.resource_handles()?;
    let mut specs = Vec::new();
    let display_info = identity::DisplayInfo::open();
    if display_info.is_none() {
        eprintln!("libdisplay-info unavailable: output identities use connector names");
    }
    let mut candidates = Vec::new();
    for &handle in resources.connectors() {
        // Probe on startup and DRM change events, never periodically.
        let connector = device.get_connector(handle, true)?;
        if connector.state() != connector::State::Connected {
            continue;
        }
        let Some(mode) = connector
            .modes()
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| connector.modes().first())
            .copied()
        else {
            continue;
        };
        let mut preferred = Vec::new();
        let mut possible = Vec::new();
        for &encoder_handle in connector.encoders() {
            let encoder = device.get_encoder(encoder_handle)?;
            let compatible = resources.filter_crtcs(encoder.possible_crtcs());
            if let Some(current) = encoder.crtc().filter(|crtc| compatible.contains(crtc)) {
                if !preferred.contains(&current) {
                    preferred.push(current);
                }
            }
            for crtc in compatible {
                if !possible.contains(&crtc) {
                    possible.push(crtc);
                }
            }
        }
        for crtc in possible {
            if !preferred.contains(&crtc) {
                preferred.push(crtc);
            }
        }
        let name = format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        );
        let identity = display_info
            .as_ref()
            .and_then(|library| {
                let props = device.get_properties(handle).ok()?;
                for (&prop, &value) in props
                    .as_props_and_values()
                    .0
                    .iter()
                    .zip(props.as_props_and_values().1)
                {
                    let Ok(info) = device.get_property(prop) else {
                        continue;
                    };
                    if info.name().to_bytes() == b"EDID" && value != 0 {
                        return library.identity(&device.get_property_blob(value).ok()?);
                    }
                }
                None
            })
            .unwrap_or_else(|| ("Unknown".into(), "Unknown".into(), "Unknown".into()));
        let mut modes = vec![mode];
        for &candidate in connector.modes() {
            if !modes
                .iter()
                .any(|&m| WaylandMode::from(m) == WaylandMode::from(candidate))
            {
                modes.push(candidate);
            }
        }
        modes[1..].sort_by_key(|&mode| {
            let mode = WaylandMode::from(mode);
            (mode.size.w, mode.size.h, mode.refresh)
        });
        let head = HeadInfo {
            name: name.clone(),
            make: identity.0,
            model: identity.1,
            serial: identity.2,
            modes: modes.iter().copied().map(WaylandMode::from).collect(),
        };
        specs.push((handle, mode, name, head, modes));
        candidates.push(preferred);
    }
    for ((connector, mode, name, head, modes), crtc) in
        specs.into_iter().zip(assign_crtcs(&candidates))
    {
        if let Some(crtc) = crtc {
            selected.push(OutputSpec {
                connector,
                crtc,
                mode,
                name: Some(name),
                details: Some(Box::new(ConnectorDetails { head, modes })),
            });
        } else {
            eprintln!("Native output {name}: no independent compatible CRTC");
        }
    }
    Ok(selected)
}

// Compare the requested topology, not the current CRTC assignment. KMS may
// emit change events for our own modesets, and CRTC preferences can change
// after a successful assignment. Neither should cause another reset.
type OutputTopology = crate::handlers::output_control::HeadInventory;

fn output_topology(selected: &InlineList<OutputSpec>) -> OutputTopology {
    let mut topology: OutputTopology = selected
        .iter()
        .filter_map(|spec| spec.details.as_ref().map(|details| details.head.clone()))
        .collect();
    topology.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    topology
}

type RunResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Distinguish a device/connector absence from unrelated OS NotFound errors.
/// Only the former can safely wait indefinitely for a udev notification.
#[derive(Debug, PartialEq, Eq)]
enum NativeDeviceError {
    NoDrmDevices,
    NoConnectedOutput,
    NoScanoutBuffers,
    NoEnabledConnector,
    RequestedModeUnavailable,
    RequestedOutputsUnavailable,
    MissingCurrentMode,
}

impl std::fmt::Display for NativeDeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoDrmDevices => "No DRM devices found for the session seat",
            Self::NoConnectedOutput => "No connected output with a compatible CRTC and mode",
            Self::NoScanoutBuffers => "Connected outputs could not obtain scanout buffers",
            Self::NoEnabledConnector => "No enabled connector in configuration",
            Self::RequestedModeUnavailable => "Requested mode is no longer available",
            Self::RequestedOutputsUnavailable => "Requested outputs could not all obtain scanout",
            Self::MissingCurrentMode => "Native scanout has no current output mode",
        })
    }
}

impl std::error::Error for NativeDeviceError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameId(u64);

fn confirm_presented(expected: FrameId, submitted: Option<FrameId>) -> std::io::Result<()> {
    if submitted == Some(expected) {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "page flip did not confirm the queued frame",
        ))
    }
}

// One DRM device and GLES context can serve more than one CRTC. Keep
// scanout buffers separate from GPU ownership so another output need not
// create a second renderer or open a second libseat descriptor.
struct NativeDevice {
    renderer: Rc<RefCell<GlesRenderer>>,
    render_node: Option<DrmNode>,
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    path: Option<PathBuf>,
    device_id: Option<libc::dev_t>,
    topology: Option<OutputTopology>,
}

struct NativeOutput {
    buffered: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, FrameId>,
    crtc: crtc::Handle,
    mode: Mode,
    name: Option<String>,
}

struct SeatFd {
    session: LibSeatSession,
    fd: Option<std::os::fd::OwnedFd>,
}

impl Drop for SeatFd {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.take() {
            if let Err(err) = self.session.close(fd) {
                eprintln!("Could not close DRM device through libseat: {err}");
            }
        }
    }
}

impl NativeDevice {
    fn open(
        session: &LibSeatSession,
        multi_monitor: bool,
        preferred_gpu: Option<&Path>,
        disabled: Option<&BTreeSet<String>>,
        mode_policy: Option<&std::collections::BTreeMap<String, WaylandMode>>,
        strict_enabled: Option<&std::collections::BTreeMap<String, (i32, i32)>>,
    ) -> RunResult<(SeatFd, Self, InlineList<NativeOutput>, DrmDeviceNotifier)> {
        let seat = session.seat();
        let udev = UdevBackend::new(&seat)?;
        println!("Seat: {seat} (active: {})", session.is_active());
        let mut devices = udev.device_list().collect::<Vec<_>>();
        devices.sort_by(|a, b| a.1.cmp(b.1));
        if devices.is_empty() {
            return Err(NativeDeviceError::NoDrmDevices.into());
        }

        let mut saw_connected = false;
        for (id, path) in devices {
            if preferred_gpu.is_some_and(|preferred| preferred != path) {
                continue;
            }
            println!("DRM device {id}: {}", path.display());
            let mut fd = SeatFd {
                session: session.clone(),
                fd: None,
            };
            fd.fd = Some(fd.session.open(
                path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )?);
            let device = fd.fd.as_ref().unwrap();
            let selected = select_outputs(&OutputDevice(device.as_fd()), multi_monitor)?;
            if selected.iter().next().is_none() {
                continue;
            }
            saw_connected = true;
            let topology = multi_monitor.then(|| output_topology(&selected));
            // The topology includes all usable physical heads, whether or
            // not the external profile has enabled their scanout.
            let fallback = disabled.is_some_and(|disabled| {
                selected.iter().all(|spec| {
                    spec.name
                        .as_ref()
                        .is_some_and(|name| disabled.contains(name))
                })
            });
            if fallback && strict_enabled.is_some() {
                return Err(NativeDeviceError::NoEnabledConnector.into());
            }
            let drm_fd = DrmDeviceFd::new(DeviceFd::from(device.try_clone()?));
            let (mut drm, drm_notifier) = DrmDevice::new(drm_fd.clone(), multi_monitor)?;
            println!("  Atomic KMS: {}", drm.is_atomic());
            let graphics = (|| -> RunResult<_> {
                let gbm = GbmDevice::new(drm_fd)?;
                // GBM owns the native display handle for the EGL display lifetime.
                let display = unsafe { EGLDisplay::new(gbm.clone())? };
                let context = EGLContext::new(&display)?;
                let renderer = unsafe { GlesRenderer::new(context)? };
                Ok((gbm, renderer))
            })();
            let (gbm, renderer) = match graphics {
                Ok(graphics) => graphics,
                Err(error) => {
                    if multi_monitor {
                        drm.pause();
                    }
                    return Err(error);
                }
            };
            println!("  GBM/EGL/GLES initialized");
            let render_node = DrmNode::from_path(path)
                .ok()
                .and_then(|node| node.node_with_type(NodeType::Render)?.ok());
            let mut device = Self {
                renderer: Rc::new(RefCell::new(renderer)),
                render_node,
                drm,
                gbm,
                path: multi_monitor.then(|| path.to_path_buf()),
                device_id: multi_monitor.then_some(id),
                topology,
            };
            let mut outputs = InlineList::default();
            for (index, mut spec) in selected.into_items().enumerate() {
                let name = spec.name.clone();
                if disabled.is_some_and(|disabled| {
                    name.as_ref().is_some_and(|name| disabled.contains(name))
                }) && !(fallback && index == 0)
                {
                    continue;
                }
                if let Some(requested) = name
                    .as_ref()
                    .and_then(|n| mode_policy.and_then(|policy| policy.get(n)))
                {
                    if let Some(mode) = spec.details.as_ref().and_then(|details| {
                        details
                            .modes
                            .iter()
                            .find(|&&m| WaylandMode::from(m) == *requested)
                    }) {
                        spec.mode = *mode;
                    } else if strict_enabled.is_some() {
                        let _ = device.drm.reset_state();
                        device.drm.pause();
                        return Err(NativeDeviceError::RequestedModeUnavailable.into());
                    }
                }
                match device.create_output(spec) {
                    Ok(output) => outputs.push(output),
                    Err(error) if multi_monitor => {
                        eprintln!(
                            "Native output {} unavailable: {error}",
                            name.as_deref().unwrap_or("native")
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            if let Some(expected) = strict_enabled {
                if outputs.iter().count() != expected.len()
                    || outputs
                        .iter()
                        .any(|output| !expected.contains_key(output.name()))
                {
                    let _ = device.drm.reset_state();
                    device.drm.pause();
                    return Err(NativeDeviceError::RequestedOutputsUnavailable.into());
                }
            }
            if outputs.iter().next().is_some() {
                return Ok((fd, device, outputs, drm_notifier));
            }
            if multi_monitor {
                device.drm.pause();
            }
        }

        if saw_connected {
            return Err(NativeDeviceError::NoScanoutBuffers.into());
        }
        Err(NativeDeviceError::NoConnectedOutput.into())
    }

    fn topology_changed(&self, fd: &SeatFd) -> std::io::Result<bool> {
        let Some(previous) = &self.topology else {
            return Ok(false);
        };
        let device = OutputDevice(fd.fd.as_ref().unwrap().as_fd());
        let selected = select_outputs(&device, true)?;
        Ok(*previous != output_topology(&selected))
    }

    fn create_output(&mut self, spec: OutputSpec) -> RunResult<NativeOutput> {
        let OutputSpec {
            connector,
            crtc,
            mode,
            name,
            ..
        } = spec;
        let surface = self.drm.create_surface(crtc, mode, &[connector])?;
        let allocator = GbmAllocator::new(
            self.gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        );
        let renderer = self.renderer.borrow();
        let formats = renderer.egl_context().dmabuf_render_formats();
        let buffered = GbmBufferedSurface::new(
            surface,
            allocator,
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            formats.iter().copied(),
        )?;
        println!("  DRM surface and scanout buffer initialized");
        Ok(NativeOutput {
            buffered,
            crtc,
            mode,
            name,
        })
    }
}

impl NativeOutput {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("native")
    }

    fn size(&self) -> (i32, i32) {
        (i32::from(self.mode.size().0), i32::from(self.mode.size().1))
    }

    fn next_buffer(&mut self) -> RunResult<(Dmabuf, usize)> {
        let (buffer, age) = self.buffered.next_buffer()?;
        Ok((buffer, usize::from(age)))
    }
}

fn flip_timeout() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "No page-flip event received")
}

mod session;
pub(crate) use session::run_native;
