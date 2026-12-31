use super::{
    confirm_presented,
    topology::{output_positions, FlipEvents, InlineList},
    FrameId, LibSeatSessionNotifier, NativeDevice, NativeDeviceError, NativeOutput, RunResult,
    SeatFd,
};
use crate::{
    cursor::CursorRenderer,
    error::WaylandFlushError,
    handlers::{
        output_control::{ApplyResult, OutputPolicy, PendingApply},
        session_lock::LockFrame,
    },
    input::NativeKeyAction,
    toolbar::{DesktopOverlay, Toolbar},
    ViWm,
};
use smithay::{
    backend::{
        drm::{DrmError, DrmEvent},
        egl::EGLError,
        input::{ButtonState, InputEvent, PointerButtonEvent},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{damage::OutputDamageTracker, element::Element, gles::GlesRenderer, Bind},
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{UdevBackend, UdevEvent},
    },
    desktop::{PopupManager, Window},
    input::pointer::ButtonEvent,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{Dispatcher, EventLoop, LoopHandle, RegistrationToken},
        drm::control::crtc,
        input::Libinput,
        wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface, Display},
    },
    utils::{Clock, Logical, Monotonic, Point, Transform, SERIAL_COUNTER},
    wayland::compositor::{with_surface_tree_downward, SurfaceAttributes, TraversalAction},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};

const PAGE_FLIP_TIMEOUT: Duration = Duration::from_secs(3);
const VT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct ScanoutEvents {
    flipped: FlipEvents<crtc::Handle>,
    drm_error: Option<Box<DrmError>>,
}

struct PendingFrame {
    id: FrameId,
    deadline: Instant,
    lock: Option<LockFrame>,
    recheck_requested: bool,
}

impl PendingFrame {
    fn timed_out(&mut self, now: Instant) -> bool {
        // A slow callback can carry dispatch past the deadline after the
        // poll snapshot was taken. Leave the expired deadline in place for
        // one nonblocking dispatch, including seat and hotplug events.
        now >= self.deadline && std::mem::replace(&mut self.recheck_requested, true)
    }
}

// Single-output only. Check progress on real flips, without scheduling a
// timer or treating idle time, reopening DRM or one modeset as recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SingleRecovery {
    Ready,
    AwaitingFlip,
    Confirming(Instant),
}

impl SingleRecovery {
    const STABLE: Duration = Duration::from_secs(30);

    fn confirmed(&mut self, now: Instant, deadline: Instant) {
        if *self == Self::Ready {
            return;
        }
        if now >= deadline {
            *self = Self::AwaitingFlip;
            return;
        }
        match *self {
            Self::AwaitingFlip => *self = Self::Confirming(now),
            Self::Confirming(first) if deadline - PAGE_FLIP_TIMEOUT >= first + Self::STABLE => {
                *self = Self::Ready;
                eprintln!("Native session: stable page flips confirmed; recovery available again.");
            }
            _ => {}
        }
    }
}

// Wayland output identity survives a VT handoff, independent of the
// GPU's current CRTC assignment. The disabled path has one record inline.
struct RegisteredOutput {
    output: Output,
    global: GlobalId,
}

// Each active period owns its own DRM descriptor and its own event source.
// A late flip on the old descriptor cannot acknowledge a new swapchain frame.
struct Scanout {
    // Drop scanout buffers before renderer/DRM state and libseat FD.
    outputs: InlineList<OutputScanout>,
    device: NativeDevice,
    _fd: SeatFd,
    handle: LoopHandle<'static, ViWm>,
    source: RegistrationToken,
    events: Rc<RefCell<ScanoutEvents>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderDiagnostic {
    Normal,
    Scanout,
    Full,
    Sync,
}

impl RenderDiagnostic {
    fn from_env() -> Self {
        match std::env::var("VIWM_RENDER_DIAGNOSTIC").as_deref() {
            Ok("scanout") => Self::Scanout,
            Ok("full") => Self::Full,
            Ok("sync") => Self::Sync,
            _ => Self::Normal,
        }
    }
}

/// A separate age-one tracker detects scene changes for the diagnostic full
/// repaint path. Never mutate the real buffer-age tracker twice, and never
/// schedule a new repaint merely because an undamaged page flip completed.
struct DiagnosticProbe {
    damage: OutputDamageTracker,
    locked: Option<bool>,
}

impl DiagnosticProbe {
    fn changed<E: Element>(&mut self, elements: &[E], locked: bool) -> RunResult<bool> {
        let changed = self.damage.damage_output(1, elements)?.0.is_some();
        let transitioned = self.locked != Some(locked);
        self.locked = Some(locked);
        Ok(changed || transitioned)
    }
}

/// Frame callbacks are refresh opportunities, not acknowledgements of every
/// client commit. Without a pending flip, a callback-only client can otherwise
/// request another frame in the same millisecond and spin the compositor.
#[derive(Default)]
struct FramePacer {
    last: Option<Instant>,
    deadline: Option<Instant>,
}

impl FramePacer {
    /// A completed KMS page flip is already paced by the real display.
    /// Do not apply a second nominal refresh interval: a small scheduling
    /// jitter would otherwise suppress a refresh while another client
    /// continuously damages the output.
    fn presented(&mut self, now: Instant, requested: bool) -> bool {
        self.last = Some(now);
        self.deadline = None;
        requested
    }

    fn ready(&mut self, now: Instant, requested: bool, refresh_mhz: i32) -> bool {
        self.deadline = None;
        if !requested {
            return false;
        }
        // Wayland output refresh is in millihertz. A malformed/unknown rate
        // falls back to 60Hz rather than scheduling unbounded callbacks.
        let refresh = u32::try_from(refresh_mhz)
            .ok()
            .filter(|r| *r > 0)
            .unwrap_or(60_000);
        let interval = Duration::from_nanos(1_000_000_000_000 / u64::from(refresh));
        if let Some(deadline) = self.last.map(|last| last + interval).filter(|at| *at > now) {
            self.deadline = Some(deadline);
            return false;
        }
        self.last = Some(now);
        true
    }
}

fn surface_has_frame_request(surface: &WlSurface) -> bool {
    let pending = Cell::new(false);
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| {
            if pending.get() {
                TraversalAction::SkipChildren
            } else {
                TraversalAction::DoChildren(())
            }
        },
        |_, states, &()| {
            if !states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .is_empty()
            {
                pending.set(true);
            }
        },
        |_, _, &()| !pending.get(),
    );
    pending.get()
}

fn window_has_frame_request(window: &Window) -> bool {
    let Some(root) = window.toplevel().map(|top| top.wl_surface()) else {
        return false;
    };
    surface_has_frame_request(root)
        || PopupManager::popups_for_surface(root)
            .any(|(popup, _)| surface_has_frame_request(popup.wl_surface()))
}

/// Opt-in, aggregate timing only. No timer, per-frame log, client title,
/// or additional request traversal in the normal rendering path.
struct FrameStats {
    since: Instant,
    flips: u64,
    flip_wait: Duration,
    max_flip_wait: Duration,
    renders: u64,
    queued: u64,
    render_time: Duration,
    max_render_time: Duration,
    callbacks_on_flip: u64,
    callbacks_without_flip: u64,
}

impl FrameStats {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            flips: 0,
            flip_wait: Duration::ZERO,
            max_flip_wait: Duration::ZERO,
            renders: 0,
            queued: 0,
            render_time: Duration::ZERO,
            max_render_time: Duration::ZERO,
            callbacks_on_flip: 0,
            callbacks_without_flip: 0,
        }
    }

    fn flip(&mut self, wait: Duration) {
        self.flips += 1;
        self.flip_wait += wait;
        self.max_flip_wait = self.max_flip_wait.max(wait);
    }

    fn render(&mut self, elapsed: Duration, queued: bool) {
        self.renders += 1;
        self.queued += u64::from(queued);
        self.render_time += elapsed;
        self.max_render_time = self.max_render_time.max(elapsed);
    }

    fn report(&mut self, output: &str, now: Instant) {
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < Duration::from_secs(5) {
            return;
        }
        eprintln!(
            "viwm-frame: output={} interval_s={:.2} flips={} render_attempts={} queued={} callback_flip={} callback_timer={} render_avg_ms={:.2} render_max_ms={:.2} queue_to_flip_avg_ms={:.2} queue_to_flip_max_ms={:.2}",
            output,
            elapsed.as_secs_f64(),
            self.flips,
            self.renders,
            self.queued,
            self.callbacks_on_flip,
            self.callbacks_without_flip,
            self.render_time.as_secs_f64() * 1000.0 / self.renders.max(1) as f64,
            self.max_render_time.as_secs_f64() * 1000.0,
            self.flip_wait.as_secs_f64() * 1000.0 / self.flips.max(1) as f64,
            self.max_flip_wait.as_secs_f64() * 1000.0,
        );
        *self = Self::new(now);
    }
}

struct OutputScanout {
    native: NativeOutput,
    output: Output,
    damage: OutputDamageTracker,
    diagnostic: RenderDiagnostic,
    probe: Option<Box<DiagnosticProbe>>,
    toolbar: Toolbar,
    pending: Option<PendingFrame>,
    frame_pacer: FramePacer,
    frame_stats: Option<Box<FrameStats>>,
    presented: bool,
}

impl OutputScanout {
    fn new(native: NativeOutput, output: Output) -> Self {
        let damage = OutputDamageTracker::from_output(&output);
        let diagnostic = RenderDiagnostic::from_env();
        if diagnostic != RenderDiagnostic::Normal {
            eprintln!(
                "Native rendering diagnostic: {:?} on {}",
                diagnostic,
                output.name()
            );
        }
        let probe = (diagnostic == RenderDiagnostic::Full).then(|| {
            Box::new(DiagnosticProbe {
                damage: OutputDamageTracker::from_output(&output),
                locked: None,
            })
        });
        Self {
            native,
            output,
            damage,
            diagnostic,
            probe,
            toolbar: Toolbar::default(),
            pending: None,
            frame_pacer: FramePacer::default(),
            frame_stats: std::env::var_os("VIWM_FRAME_DIAGNOSTIC")
                .is_some_and(|value| value == "1")
                .then(|| Box::new(FrameStats::new(Instant::now()))),
            presented: false,
        }
    }

    fn complete(
        &mut self,
        events: &mut ScanoutEvents,
        state: &mut ViWm,
    ) -> RunResult<Option<Instant>> {
        if !events.flipped.take(self.native.crtc) {
            return Ok(None);
        }
        if let Some(frame) = self.pending.take() {
            confirm_presented(frame.id, self.native.buffered.frame_submitted()?)?;
            if frame.recheck_requested {
                eprintln!(
                    "Native session: late page flip confirmed on {} (frame {}).",
                    self.output.name(),
                    frame.id.0
                );
            }
            if let Some(stats) = self.frame_stats.as_mut() {
                let now = Instant::now();
                stats.flip(now.saturating_duration_since(frame.deadline - PAGE_FLIP_TIMEOUT));
            }
            if let Some(lock) = frame.lock {
                if let Some(surface) = &lock.callback_surface {
                    smithay::desktop::utils::send_frames_surface_tree(
                        surface,
                        &self.output,
                        state.start_time.elapsed(),
                        None,
                        |_, _| Some(self.output.clone()),
                    );
                }
                state.lock_frame_presented(lock);
            } else if !state.desktop_hidden {
                self.window_frames(state, true);
            }
            self.presented = true;
            return Ok(Some(frame.deadline));
        }
        Ok(None)
    }

    /// Like Sway's primary-output scene traversal, only notify a window on
    /// its owning output, even while an old oversized buffer crosses an edge.
    fn window_frames(&mut self, state: &ViWm, presented: bool) {
        let output = &self.output;
        let visible = || {
            state.space.elements_for_output(output).filter(|window| {
                window.toplevel().is_some_and(|top| {
                    state
                        .workspaces
                        .locate_window(top.wl_surface())
                        .is_some_and(|(owner, _, _)| owner == output)
                })
            })
        };
        let requested = visible().any(window_has_frame_request);
        let refresh = output.current_mode().map_or(60_000, |mode| mode.refresh);
        let now = Instant::now();
        let notify = if presented {
            self.frame_pacer.presented(now, requested)
        } else {
            self.frame_pacer.ready(now, requested, refresh)
        };
        if notify {
            let time = state.start_time.elapsed();
            for window in visible() {
                window.send_frame(output, time, None, |_, _| Some(output.clone()));
            }
        }
        if let Some(stats) = self.frame_stats.as_mut() {
            if notify {
                if presented {
                    stats.callbacks_on_flip += 1;
                } else {
                    stats.callbacks_without_flip += 1;
                }
            }
            stats.report(&output.name(), now);
        }
    }

    fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        cursor: &mut CursorRenderer,
        state: &ViWm,
        next_frame: &mut u64,
    ) -> RunResult {
        if self.pending.is_some() {
            return Ok(());
        }
        let measured_at = self.frame_stats.as_ref().map(|_| Instant::now());
        let (mut buffer, age) = self.native.next_buffer()?;
        let age = if self.probe.is_some() { 0 } else { age };
        let mut lock_frame = None;
        let rendered = {
            let mut target = renderer.bind(&mut buffer)?;
            let size = self
                .output
                .current_mode()
                .ok_or(NativeDeviceError::MissingCurrentMode)?
                .size;
            if state.desktop_hidden {
                let (frame, elements) =
                    state.lock_elements(renderer, &self.output, size.to_logical(1));
                lock_frame = frame;
                let changed = self
                    .probe
                    .as_mut()
                    .map(|probe| probe.changed(&elements, true))
                    .transpose()?
                    .unwrap_or(true);
                if changed {
                    Some(self.damage.render_output(
                        renderer,
                        &mut target,
                        age,
                        &elements,
                        [0.0, 0.0, 0.0, 1.0],
                    )?)
                } else {
                    None
                }
            } else {
                let mut overlays = cursor.elements(renderer, state, &self.output)?;
                state.append_layer_overlays(renderer, &self.output, &mut overlays);
                let bar = self
                    .toolbar
                    .elements(renderer, size.w, size.h, state, &self.output)?;
                overlays.extend(bar.into_iter().flatten().map(DesktopOverlay::Memory));
                state.append_desktop(renderer, &self.output, &mut overlays);
                let changed = self
                    .probe
                    .as_mut()
                    .map(|probe| probe.changed(&overlays, false))
                    .transpose()?
                    .unwrap_or(true);
                if changed {
                    Some(self.damage.render_output(
                        renderer,
                        &mut target,
                        age,
                        &overlays,
                        [0.1, 0.1, 0.1, 1.0],
                    )?)
                } else {
                    None
                }
            }
        };
        if let Some(rendered) = rendered.filter(|frame| frame.damage.is_some()) {
            if self.diagnostic == RenderDiagnostic::Sync {
                rendered
                    .sync
                    .wait()
                    .map_err(|_| io::Error::other("Diagnostic GPU sync wait failed"))?;
            }
            let damage = if self.diagnostic == RenderDiagnostic::Normal {
                rendered.damage.cloned()
            } else {
                // Suppress KMS damage hints, independently of the renderer.
                None
            };
            let id = FrameId(*next_frame);
            *next_frame = next_frame
                .checked_add(1)
                .ok_or_else(|| io::Error::other("frame counter exhausted"))?;
            self.native
                .buffered
                .queue_buffer(Some(rendered.sync), damage, id)?;
            self.pending = Some(PendingFrame {
                id,
                deadline: Instant::now() + PAGE_FLIP_TIMEOUT,
                lock: lock_frame,
                recheck_requested: false,
            });
        } else if let Some(surface) = lock_frame.and_then(|frame| frame.callback_surface) {
            // A frame-paced locker can request another callback while the
            // output remains black, including during a size transition.
            // Do not mark any additional lock presentation on this path.
            smithay::desktop::utils::send_frames_surface_tree(
                &surface,
                &self.output,
                state.start_time.elapsed(),
                None,
                |_, _| Some(self.output.clone()),
            );
        }
        if let (Some(stats), Some(start)) = (self.frame_stats.as_mut(), measured_at) {
            stats.render(start.elapsed(), self.pending.is_some());
        }
        // An undamaged frame may still carry a client frame request.
        if !state.desktop_hidden {
            state.launcher_frame(&self.output);
            state.cursor_frame(&self.output);
            // A submitted frame is serviced by complete() at page flip.
            // If there was no damage, schedule only a requested callback at
            // the next refresh; never manufacture an idle repaint.
            if self.pending.is_none() {
                self.window_frames(state, false);
            }
        } else {
            self.frame_pacer.deadline = None;
        }
        Ok(())
    }
}

impl Scanout {
    fn open(
        session: &LibSeatSession,
        handle: &LoopHandle<'static, ViWm>,
        multi_monitor: bool,
        preferred_gpu: Option<&Path>,
        strict: Option<&std::collections::BTreeMap<String, (i32, i32)>>,
        state: &mut ViWm,
        registered: &mut InlineList<RegisteredOutput>,
    ) -> RunResult<Self> {
        let (fd, mut device, natives, notifier) = NativeDevice::open(
            session,
            multi_monitor,
            preferred_gpu,
            state
                .output_control
                .as_ref()
                .map(|control| control.disabled()),
            state.output_control.as_ref().map(|control| control.modes()),
            strict,
        )?;
        let events = Rc::new(RefCell::new(ScanoutEvents::default()));
        let drm_events = events.clone();
        let mut tracked = InlineList::default();
        for native in natives.iter() {
            tracked.push(native.crtc);
        }
        let source = match handle.insert_source(notifier, move |event, _, _| match event {
            DrmEvent::VBlank(handle) if tracked.iter().any(|crtc| *crtc == handle) => {
                drm_events.borrow_mut().flipped.record(handle)
            }
            DrmEvent::Error(err) => drm_events.borrow_mut().drm_error = Some(Box::new(err)),
            _ => {}
        }) {
            Ok(source) => source,
            Err(error) => {
                if multi_monitor {
                    device.drm.pause();
                }
                return Err(error.error.into());
            }
        };

        // With opt-in multi-monitor the DRM open first disables all old
        // connectors; register only outputs that obtained a usable scanout.
        // Only opt-in multi-output allocates placement data. Configured
        // connectors use absolute logical coordinates; missing names are ignored.
        let positions = multi_monitor.then(|| {
            output_positions(
                natives.iter().map(|native| (native.name(), native.size())),
                |name| {
                    state
                        .output_control
                        .as_ref()
                        .and_then(|control| control.position(name))
                        .or_else(|| crate::appearance::output_position(name))
                },
            )
        });
        let mut outputs = InlineList::default();
        for (index, native) in natives.into_items().enumerate() {
            let name = native.name();
            let existing = registered
                .iter()
                .find(|entry| entry.output.name() == name)
                .map(|entry| entry.output.clone());
            let output = if let Some(existing) = existing {
                existing
            } else {
                let output = Output::new(
                    name.into(),
                    PhysicalProperties {
                        size: (0, 0).into(),
                        subpixel: Subpixel::Unknown,
                        make: "viwm".into(),
                        model: "DRM/KMS".into(),
                    },
                );
                let global = output.create_global::<ViWm>(&state.display_handle);
                registered.push(RegisteredOutput {
                    output: output.clone(),
                    global,
                });
                output
            };
            let mode = if multi_monitor {
                Mode::from(native.mode)
            } else {
                Mode {
                    size: native.size().into(),
                    refresh: (native.mode.vrefresh() * 1000) as i32,
                }
            };
            let position = positions
                .as_ref()
                .map(|positions| positions[index])
                .unwrap_or((0, 0));
            let location: Point<i32, Logical> = position.into();
            if multi_monitor {
                println!(
                    "Native output {name}: {}x{} at {},{}",
                    mode.size.w, mode.size.h, location.x, location.y
                );
            }
            if output.current_mode() != Some(mode)
                || state
                    .space
                    .output_geometry(&output)
                    .is_none_or(|bounds| bounds.loc != location)
            {
                if let Some(info) = device
                    .topology
                    .as_ref()
                    .and_then(|topology| topology.iter().find(|head| head.name == name))
                {
                    for &mode in &info.modes {
                        output.add_mode(mode);
                    }
                    output.set_preferred(info.modes[0]);
                } else {
                    output.set_preferred(mode);
                }
                output.change_current_state(
                    Some(mode),
                    Some(Transform::Normal),
                    None,
                    Some(location),
                );
            }
            state.register_output(&output, location);
            state.resize_lock_surface(&output, mode.size.to_logical(1));
            outputs.push(OutputScanout::new(native, output));
        }
        // Stable names preserve the Wayland objects and workspaces even
        // when CRTC matching changes across session reacquisition.
        let fallback = outputs.iter().next().unwrap().output.clone();
        loop {
            let removed = registered
                .iter()
                .position(|entry| !outputs.iter().any(|output| output.output == entry.output));
            let Some(index) = removed else {
                break;
            };
            let entry = registered.remove(index);
            state.retire_output(&entry.output, &fallback);
            state.display_handle.remove_global::<ViWm>(entry.global);
        }
        for output in outputs.iter() {
            state.retile_output(&output.output);
            state.arrange_launcher(&output.output);
        }
        state.refresh_pointer(Clock::<Monotonic>::new().now().as_millis());
        state.sync_cursor_output();
        if let Some(topology) = &device.topology {
            state.set_output_control_inventory(topology.clone());
        }

        state.configure_native_dmabuf(&device.renderer, device.render_node);
        Ok(Self {
            outputs,
            device,
            _fd: fd,
            handle: handle.clone(),
            source,
            events,
        })
    }

    fn complete(
        &mut self,
        state: &mut ViWm,
        now: Instant,
        recovery: &mut SingleRecovery,
    ) -> Result<(), NativeFrameError> {
        let mut events = self.events.borrow_mut();
        if let Some(err) = events.drm_error.take() {
            return Err(NativeFrameError::Complete(err));
        }
        // Consume real completions on every CRTC even if a peer timed out.
        let mut result = Ok(());
        for output in self.outputs.iter_mut() {
            if let Some(deadline) = output
                .complete(&mut events, state)
                .map_err(NativeFrameError::Complete)?
            {
                recovery.confirmed(now, deadline);
            }
            if let Some(frame) = output.pending.as_mut() {
                if frame.timed_out(now) && result.is_ok() {
                    result = Err(NativeFrameError::FlipTimeout {
                        output: output.output.name(),
                        crtc: output.native.crtc,
                        frame: frame.id,
                        waited: now.duration_since(frame.deadline - PAGE_FLIP_TIMEOUT),
                        first: !output.presented,
                    });
                }
            }
        }
        result
    }

    fn all_presented(&self) -> bool {
        self.outputs.iter().all(|output| output.presented)
    }

    fn has_pending(&self) -> bool {
        self.outputs.iter().any(|output| output.pending.is_some())
    }

    fn render(
        &mut self,
        cursor: &mut CursorRenderer,
        state: &ViWm,
        next_frame: &mut u64,
    ) -> RunResult {
        let mut renderer = self.device.renderer.borrow_mut();
        for output in self.outputs.iter_mut() {
            output.render(&mut renderer, cursor, state, next_frame)?;
        }
        Ok(())
    }

    fn deadline(&self, allow_clock: bool) -> Option<Instant> {
        self.outputs
            .iter()
            .filter_map(|output| {
                output
                    .pending
                    .as_ref()
                    .map(|frame| frame.deadline)
                    .or_else(|| {
                        allow_clock
                            .then(|| {
                                [output.toolbar.clock_deadline(), output.frame_pacer.deadline]
                                    .into_iter()
                                    .flatten()
                                    .min()
                            })
                            .flatten()
                    })
            })
            .min()
    }

    fn sample_visible(&self, state: &ViWm) -> bool {
        self.outputs.iter().any(|output| {
            let Some(mode) = output.output.current_mode() else {
                return false;
            };
            state.show_toolbar_on(&output.output)
                && crate::toolbar::resource_fits(mode.size.w, mode.size.h)
        })
    }
}

impl Drop for Scanout {
    fn drop(&mut self) {
        // The notifier retains DRM state; remove it before the device and seat FD drop.
        self.handle.remove(self.source);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ScanoutChange {
    Keep,
    Open,
    Close,
    Replace,
}

fn scanout_change(has_scanout: bool, active: bool, saw_pause: bool) -> ScanoutChange {
    match (has_scanout, active, saw_pause) {
        (true, false, _) => ScanoutChange::Close,
        (true, true, true) => ScanoutChange::Replace,
        (false, true, _) => ScanoutChange::Open,
        _ => ScanoutChange::Keep,
    }
}

// A device event only wakes the active session once per dispatch. Ordinary
// connector changes are probed; device removal/reappearance forces replacement
// even if the cached connector list happens to look the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HotplugNotice {
    #[default]
    None,
    Probe,
    Replace,
}

impl HotplugNotice {
    fn merge(self, other: Self) -> Self {
        if self == Self::Replace || other == Self::Replace {
            Self::Replace
        } else if self == Self::Probe || other == Self::Probe {
            Self::Probe
        } else {
            Self::None
        }
    }
}

struct HotplugTarget {
    path: PathBuf,
    device_id: Option<libc::dev_t>,
}

impl HotplugTarget {
    fn notice(&mut self, event: UdevEvent) -> HotplugNotice {
        match event {
            UdevEvent::Changed { device_id } if self.device_id == Some(device_id) => {
                HotplugNotice::Probe
            }
            UdevEvent::Removed { device_id } if self.device_id == Some(device_id) => {
                self.device_id = None;
                HotplugNotice::Replace
            }
            UdevEvent::Added { device_id, path } if path == self.path => {
                self.device_id = Some(device_id);
                HotplugNotice::Replace
            }
            _ => HotplugNotice::None,
        }
    }
}

fn disable_scanout(scanout: &mut Option<Scanout>) {
    if let Some(mut current) = scanout.take() {
        // Disable all connectors before dropping Wayland output identities.
        // Even on reset failure, pause prevents drm from restoring a prior
        // framebuffer on drop. The next open disables connectors again.
        if let Err(error) = current.device.drm.reset_state() {
            eprintln!("Could not disable old scanout: {error}");
        }
        current.device.drm.pause();
        drop(current);
    }
}

/// Errors from one active native iteration. Only display/device and input
/// resume failures can benefit from the existing scanout reacquisition path.
#[derive(Debug)]
enum NativeFrameError {
    FlipTimeout {
        output: String,
        crtc: crtc::Handle,
        frame: FrameId,
        waited: Duration,
        first: bool,
    },
    Complete(Box<dyn std::error::Error>),
    Render(Box<dyn std::error::Error>),
    ResumeInput,
    Flush(WaylandFlushError),
    MissingScanout,
}

impl NativeFrameError {
    fn can_reacquire(&self, multi_monitor: bool, single_retried: bool) -> bool {
        match self {
            Self::FlipTimeout { .. } => multi_monitor || !single_retried,
            Self::Render(error) => {
                multi_monitor || (!single_retried && egl_context_lost(error.as_ref()))
            }
            Self::Complete(_) | Self::ResumeInput => multi_monitor,
            Self::Flush(_) | Self::MissingScanout => false,
        }
    }
}

// A reset can fail eglMakeCurrent before a frame is queued. Follow the
// renderer's typed causes: Smithay's broader SwapBuffersError::ContextLost
// classification also includes unrelated, permanent configuration errors.
fn egl_context_lost(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if matches!(
            error.downcast_ref::<EGLError>(),
            Some(EGLError::ContextLost)
        ) {
            return true;
        }
        let Some(source) = error.source() else {
            return false;
        };
        error = source;
    }
}

impl std::fmt::Display for NativeFrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::FlipTimeout { output, crtc, frame, waited, first } => {
                return write!(
                    f,
                    "No page-flip event received: output={output} crtc={} frame={} wait_ms={} first={first}",
                    u32::from(*crtc), frame.0, waited.as_millis()
                )
            }
            Self::Complete(_) => "Native page-flip completion failed",
            Self::Render(_) => "Native frame rendering failed",
            Self::ResumeInput => "libinput could not resume the seat",
            Self::Flush(_) => "Native Wayland transport failed",
            Self::MissingScanout => "Active native iteration had no scanout",
        })
    }
}

impl std::error::Error for NativeFrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Complete(source) | Self::Render(source) => Some(source.as_ref()),
            Self::Flush(source) => Some(source),
            Self::FlipTimeout { .. } | Self::ResumeInput | Self::MissingScanout => None,
        }
    }
}

fn no_connected_output(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<NativeDeviceError>(),
        Some(NativeDeviceError::NoDrmDevices | NativeDeviceError::NoConnectedOutput)
    )
}

fn abort_output_apply(
    state: &mut ViWm,
    applying: &mut Option<Box<(PendingApply, OutputPolicy)>>,
    result: ApplyResult,
) {
    if let Some(apply) = applying.take() {
        let (pending, old) = *apply;
        let control = state.output_control.as_mut().unwrap();
        control.restore_policy(old);
        control.finish(pending, result);
    }
}

fn release_input(state: &mut ViWm, pressed_buttons: &mut BTreeSet<u32>) {
    let time = Clock::<Monotonic>::new().now().as_millis();
    state.release_pressed_keys(time);
    if let Some(pointer) = state.seat.get_pointer() {
        for button in std::mem::take(pressed_buttons) {
            pointer.button(
                state,
                &ButtonEvent {
                    button,
                    state: ButtonState::Released,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
        }
        pointer.frame(state);
    }
}

fn virtual_console_number(path: &Path) -> Option<i32> {
    if path.parent() != Some(Path::new("/dev")) {
        return None;
    }
    let number = path.file_name()?.to_str()?.strip_prefix("tty")?;
    if number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

pub(crate) fn run_native(
    command: Option<&OsStr>,
    startup: Option<&OsStr>,
    retain_clipboard: bool,
    keymap: Option<String>,
    ime: Option<&OsStr>,
    multi_monitor: bool,
) -> RunResult {
    let current_vt = std::fs::read_link("/proc/self/fd/0")
        .ok()
        .and_then(|path| virtual_console_number(&path))
        .ok_or_else(|| {
            io::Error::other(
                "Run native mode from a local Linux TTY, not inside another compositor or over SSH",
            )
        })?;
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| Path::new(p).is_dir()) {
        if !Path::new(&runtime).is_absolute() {
            return Err(io::Error::other("XDG_RUNTIME_DIR must be an absolute path").into());
        }
    } else {
        return Err(io::Error::other("A valid XDG_RUNTIME_DIR is required").into());
    }

    let (session, notifier) = LibSeatSession::new()?;
    if !session.is_active() {
        return Err(io::Error::other("The local seat is not active").into());
    }
    let mut input =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    input
        .udev_assign_seat(&session.seat())
        .map_err(|_| io::Error::other("libinput could not assign the seat"))?;
    let paused = Rc::new(Cell::new(false));
    let session_paused = paused.clone();
    let session_input = input.clone();
    let dispatcher = Dispatcher::new(notifier, move |event, _, _: &mut ViWm| {
        if matches!(event, SessionEvent::PauseSession) {
            session_paused.set(true);
            session_input.suspend();
        }
    });

    // The outer dispatcher keeps the libseat notifier alive during DRM teardown.
    let result = run_session(
        command,
        session,
        dispatcher.clone(),
        input.clone(),
        paused,
        current_vt,
        startup,
        retain_clipboard,
        keymap,
        ime,
        multi_monitor,
    );
    input.suspend();
    result
}

fn run_session(
    command: Option<&OsStr>,
    mut session: LibSeatSession,
    dispatcher: Dispatcher<'static, LibSeatSessionNotifier, ViWm>,
    mut input: Libinput,
    paused: Rc<Cell<bool>>,
    current_vt: i32,
    startup: Option<&OsStr>,
    retain_clipboard: bool,
    keymap: Option<String>,
    ime: Option<&OsStr>,
    multi_monitor: bool,
) -> RunResult {
    let mut event_loop = EventLoop::<ViWm>::try_new()?;
    let display = Display::new()?;
    let mut state = ViWm::new(&mut event_loop, display, &session.seat())?;
    state.apply_keymap(keymap)?;
    state.native = true;
    state.set_idle_output_active(false);
    state.clipboard = retain_clipboard.then(Box::default);
    let handle = event_loop.handle();
    handle.register_dispatcher(dispatcher)?;
    if let Err(error) = crate::power::watch(&handle) {
        eprintln!("Battery status unavailable: {error}");
    }
    if let Err(error) = crate::bluetooth::watch(&handle, &mut state) {
        eprintln!("Bluetooth radio status unavailable: {error}");
    }
    if let Err(error) = crate::network::watch(&handle, &mut state) {
        eprintln!("Network status unavailable: {error}");
    }
    // Subscribe before initial connector enumeration so a change during
    // startup cannot be lost. No monitor socket or event source is retained
    // when the user selects the default single-output path.
    let hotplug_backend = if multi_monitor {
        Some(UdevBackend::new(session.seat())?)
    } else {
        None
    };
    let mut registered = InlineList::default();
    let initial = Scanout::open(
        &session,
        &handle,
        multi_monitor,
        None,
        None,
        &mut state,
        &mut registered,
    )?;
    let preferred_gpu: Option<PathBuf> = initial.device.path.clone();
    let hotplug_pending = if let Some(backend) = hotplug_backend {
        let pending = Rc::new(Cell::new(HotplugNotice::None));
        let notices = pending.clone();
        let mut target = HotplugTarget {
            path: preferred_gpu.clone().expect("multi-output GPU path"),
            device_id: initial.device.device_id,
        };
        handle
            .insert_source(backend, move |event, _, _| {
                let notice = target.notice(event);
                notices.set(notices.get().merge(notice));
            })
            .map_err(|error| error.error)?;
        Some(pending)
    } else {
        None
    };
    state.enable_session_lock();
    if multi_monitor {
        state.enable_output_control();
        state.set_output_control_inventory(initial.device.topology.clone().unwrap_or_default());
    }
    let mut scanout = Some(initial);
    let input_paused = paused.clone();
    let input_ready = Rc::new(Cell::new(false));
    let accepts_input = input_ready.clone();
    let pressed_buttons = Rc::new(RefCell::new(BTreeSet::new()));
    let input_buttons = pressed_buttons.clone();
    let tap_to_click = crate::appearance::tap_to_click();
    handle
        .insert_source(
            LibinputInputBackend::new(input.clone()),
            move |mut event, _, state| {
                // Configure devices even before the first page flip and while
                // client input is gated. libinput emits DeviceAdded again for
                // devices reopened after a VT handoff or hotplug.
                if let InputEvent::DeviceAdded { device } = &mut event {
                    if device.config_tap_finger_count() > 0 {
                        match device.config_tap_set_enabled(tap_to_click) {
                            Ok(()) => eprintln!(
                                "Tap-to-click configured for {}: {}",
                                device.name(),
                                tap_to_click
                            ),
                            Err(error) => eprintln!(
                                "Could not configure tap-to-click for {}: {error:?}",
                                device.name()
                            ),
                        }
                    }
                }
                if accepts_input.get() && !input_paused.get() {
                    if let InputEvent::PointerButton { event, .. } = &event {
                        let mut buttons = input_buttons.borrow_mut();
                        match event.state() {
                            ButtonState::Pressed => {
                                buttons.insert(event.button_code());
                            }
                            ButtonState::Released => {
                                buttons.remove(&event.button_code());
                            }
                        }
                    }
                    state.process_input_event(event);
                }
            },
        )
        .map_err(|error| error.error)?;

    eprintln!("Native session: tty{current_vt}; Super+Shift+e or :exit exits.");
    eprintln!("Native session: swaylock support enabled; no automatic lock or suspend is configured by viwm.");
    crate::startup::run_ime(&mut state, ime)?;
    let mut child = command
        .map(|program| {
            spawn_client(program, &state).map_err(|source| crate::error::InitError::StartClient {
                program: program.to_os_string(),
                source,
            })
        })
        .transpose()?;
    crate::startup::run(&state, startup);
    if let Err(error) = crate::volume::watch(&handle, &mut state) {
        eprintln!("Audio status unavailable: {error}");
    }
    let mut sampler = match crate::resources::Sampler::new(&handle) {
        Ok(sampler) => Some(sampler),
        Err(error) => {
            eprintln!("Resource status unavailable: {error}");
            None
        }
    };
    let mut cursor = CursorRenderer::default();
    let mut next_frame = 1;
    let mut vt_handoff = None;
    let mut awaiting_resume_flip = false;
    let mut recovery = SingleRecovery::Ready;
    let mut retry_at: Option<Instant> = None;
    let mut waiting_for_connector = false;
    let mut applying: Option<Box<(PendingApply, OutputPolicy)>> = None;

    loop {
        let active = session.is_active();
        if paused.get() {
            recovery = SingleRecovery::Ready;
        }
        let transition = scanout_change(scanout.is_some(), active, paused.get());
        if matches!(transition, ScanoutChange::Close | ScanoutChange::Replace) {
            abort_output_apply(&mut state, &mut applying, ApplyResult::Cancelled);
            let mut previous = scanout
                .take()
                .expect("close/replace requires an existing scanout");
            previous.device.drm.pause();
            cursor = CursorRenderer::default();
            drop(previous);
            state.invalidate_lock_scanout();
            input_ready.set(false);
            state.set_idle_output_active(false);
            vt_handoff = None;
            retry_at = None;
            waiting_for_connector = false;
            state.native_action = None;
            release_input(&mut state, &mut pressed_buttons.borrow_mut());
            awaiting_resume_flip = true;
            eprintln!("Native session paused: seat deactivated.");
        }

        let now = Instant::now();
        if state.native_action == Some(NativeKeyAction::Quit) {
            eprintln!("Native session stopped: quit shortcut.");
            break;
        }
        if let Some(client) = child.as_mut() {
            if let Some(status) = client.0.try_wait()? {
                child = None;
                eprintln!("Native startup client exited ({status}).");
            }
        }

        if !active {
            if let Some(sampler) = sampler.as_mut() {
                sampler.tick(now, false, &mut state);
            }
            state
                .display_handle
                .flush_clients()
                .map_err(WaylandFlushError)?;
            event_loop.dispatch(None, &mut state)?;
            continue;
        }

        // Change events while inactive are retained until the seat
        // returns. Never reconfigure DRM while another VT owns it.
        let notice = hotplug_pending
            .as_ref()
            .map_or(HotplugNotice::None, |pending| {
                pending.replace(HotplugNotice::None)
            });
        if notice != HotplugNotice::None {
            retry_at = None;
            waiting_for_connector = false;
            let changed = scanout.as_ref().is_some_and(|current| {
                notice == HotplugNotice::Replace
                    || current
                        .device
                        .topology_changed(&current._fd)
                        .unwrap_or(true)
            });
            if changed {
                abort_output_apply(&mut state, &mut applying, ApplyResult::Cancelled);
                eprintln!("Native output topology changed; rebuilding scanout.");
                input_ready.set(false);
                state.set_idle_output_active(false);
                input.suspend();
                release_input(&mut state, &mut pressed_buttons.borrow_mut());
                state.invalidate_lock_scanout();
                cursor = CursorRenderer::default();
                disable_scanout(&mut scanout);
                state.native_action = None;
                vt_handoff = None;
                awaiting_resume_flip = true;
                if let Some(sampler) = sampler.as_mut() {
                    sampler.tick(now, false, &mut state);
                }
            }
        }

        // Startup clients may issue a profile before the first flip.
        // Defer until the initial scanout is ready, rather than cancelling
        // a valid request without a fresh serial to wake kanshi.
        let ready_for_request = scanout.is_none() || (input_ready.get() && vt_handoff.is_none());
        let pending = if ready_for_request {
            state
                .output_control
                .as_mut()
                .and_then(|control| control.take_pending())
        } else {
            None
        };
        if let Some(pending) = pending {
            if scanout.is_none() || !pending.alive() {
                state
                    .output_control
                    .as_mut()
                    .unwrap()
                    .finish(pending, ApplyResult::Cancelled);
            } else {
                let old = state
                    .output_control
                    .as_mut()
                    .unwrap()
                    .install_policy(&pending.plan);
                applying = Some(Box::new((pending, old)));
                input_ready.set(false);
                state.set_idle_output_active(false);
                input.suspend();
                release_input(&mut state, &mut pressed_buttons.borrow_mut());
                state.invalidate_lock_scanout();
                cursor = CursorRenderer::default();
                disable_scanout(&mut scanout);
                state.native_action = None;
                retry_at = None;
                waiting_for_connector = false;
                awaiting_resume_flip = true;
                if let Some(sampler) = sampler.as_mut() {
                    sampler.tick(now, false, &mut state);
                }
            }
        }

        if scanout.is_none() {
            // A VT return may also bring back a previously disconnected
            // display, even if no udev event was observed while inactive.
            if multi_monitor && paused.replace(false) {
                waiting_for_connector = false;
                retry_at = None;
            }
            if waiting_for_connector {
                state
                    .display_handle
                    .flush_clients()
                    .map_err(WaylandFlushError)?;
                event_loop.dispatch(None, &mut state)?;
                continue;
            }
            if retry_at.is_some_and(|deadline| now < deadline) {
                state
                    .display_handle
                    .flush_clients()
                    .map_err(WaylandFlushError)?;
                event_loop.dispatch(
                    retry_at.map(|deadline| deadline.saturating_duration_since(now)),
                    &mut state,
                )?;
                continue;
            }
            match Scanout::open(
                &session,
                &handle,
                multi_monitor,
                preferred_gpu.as_deref(),
                applying.as_ref().map(|apply| &apply.0.plan.positions),
                &mut state,
                &mut registered,
            ) {
                Ok(current) => {
                    scanout = Some(current);
                    paused.set(false);
                    retry_at = None;
                    waiting_for_connector = false;
                    awaiting_resume_flip = true;
                    eprintln!("Native session scanout acquired.");
                }
                Err(error) if applying.is_some() => {
                    crate::error::report(
                        "Output configuration failed; restoring previous policy",
                        error.as_ref(),
                    );
                    abort_output_apply(&mut state, &mut applying, ApplyResult::Failed);
                    retry_at = None;
                    waiting_for_connector = false;
                    continue;
                }
                Err(error) if multi_monitor && no_connected_output(error.as_ref()) => {
                    // Retain the last workspaces and lock until a connector
                    // returns. The udev source wakes this idle state; no
                    // periodic scan is needed while every display is absent.
                    crate::error::report(
                        "Native scanout unavailable; waiting for connector",
                        error.as_ref(),
                    );
                    waiting_for_connector = true;
                    state.clear_output_control_heads();
                    continue;
                }
                Err(error) if multi_monitor => {
                    // Keep the session and lock alive even if no usable
                    // connector is available. Do not restore desktop input.
                    crate::error::report("Native scanout unavailable; will retry", error.as_ref());
                    retry_at = Some(now + Duration::from_secs(2));
                    continue;
                }
                Err(error) => return Err(error),
            }
        }

        let result = (|| -> Result<Option<Instant>, NativeFrameError> {
            let current = scanout.as_mut().ok_or(NativeFrameError::MissingScanout)?;
            current.complete(&mut state, now, &mut recovery)?;
            if !input_ready.get() && current.all_presented() {
                if awaiting_resume_flip {
                    input.resume().map_err(|_| NativeFrameError::ResumeInput)?;
                    eprintln!("Native session: first page flip after resume.");
                    awaiting_resume_flip = false;
                } else {
                    eprintln!("Native session: first page flip received.");
                }
                input_ready.set(true);
                state.set_idle_output_active(true);
                if let Some(apply) = applying.take() {
                    let (pending, _) = *apply;
                    state
                        .output_control
                        .as_mut()
                        .unwrap()
                        .finish(pending, ApplyResult::Succeeded);
                    state.refresh_output_control();
                }
            }
            if vt_handoff.is_some_and(|deadline| now >= deadline) {
                eprintln!("Native session: no seat deactivation after VT request.");
                vt_handoff = None;
            }
            // Stop queueing new buffers once handoff is requested; retire
            // every CRTC's outstanding frame before releasing DRM ownership.
            if !current.has_pending() {
                if let Some(NativeKeyAction::SwitchVt(vt)) = state.native_action.take() {
                    if vt == current_vt || vt_handoff.is_some() {
                        eprintln!("Native session: ignoring redundant VT request for tty{vt}.");
                    } else {
                        match session.change_vt(vt) {
                            Ok(()) => {
                                eprintln!("Native session: requested switch to tty{vt}.");
                                vt_handoff = Some(Instant::now() + VT_HANDOFF_TIMEOUT);
                            }
                            Err(err) => {
                                eprintln!("Native session: could not switch to tty{vt}: {err}")
                            }
                        }
                    }
                }
            }
            let can_render = vt_handoff.is_none()
                && !matches!(state.native_action, Some(NativeKeyAction::SwitchVt(_)));
            let sample_visible =
                !state.desktop_hidden && can_render && current.sample_visible(&state);
            let resource_deadline = sampler
                .as_mut()
                .and_then(|sampler| sampler.tick(now, sample_visible, &mut state));
            state.space.refresh();
            state.validate_pick();
            state.popups.cleanup();
            if can_render {
                current
                    .render(&mut cursor, &state, &mut next_frame)
                    .map_err(NativeFrameError::Render)?;
            }
            state
                .display_handle
                .flush_clients()
                .map_err(|error| NativeFrameError::Flush(WaylandFlushError(error)))?;
            Ok([
                current.deadline(!state.desktop_hidden && can_render),
                vt_handoff,
                resource_deadline,
                (input_ready.get()
                    && vt_handoff.is_none()
                    && state
                        .output_control
                        .as_ref()
                        .is_some_and(|control| control.has_pending()))
                .then_some(now),
            ]
            .into_iter()
            .flatten()
            .min())
        })();

        let deadline = match result {
            Ok(deadline) => deadline,
            Err(error) if error.can_reacquire(multi_monitor, recovery != SingleRecovery::Ready) => {
                if !multi_monitor {
                    recovery = SingleRecovery::AwaitingFlip;
                }
                // An unplugged/failed CRTC or failed input resume may require reacquisition. Blank
                // and retire old scanouts before recreating them. If reset
                // fails, pause avoids restoring a previous DRM state on drop.
                crate::error::report("Native device recovery pending", &error);
                abort_output_apply(&mut state, &mut applying, ApplyResult::Failed);
                state.invalidate_lock_scanout();
                cursor = CursorRenderer::default();
                disable_scanout(&mut scanout);
                input_ready.set(false);
                state.set_idle_output_active(false);
                state.native_action = None;
                vt_handoff = None;
                input.suspend();
                release_input(&mut state, &mut pressed_buttons.borrow_mut());
                if let Some(sampler) = sampler.as_mut() {
                    sampler.tick(now, false, &mut state);
                }
                retry_at = Some(now + Duration::from_secs(2));
                awaiting_resume_flip = true;
                retry_at
            }
            Err(error) => {
                if recovery != SingleRecovery::Ready && error.can_reacquire(false, false) {
                    eprintln!("Native session: repeated failure before stable presentation; recovery exhausted.");
                }
                // If a protected desktop is active, do not restore a prior
                // framebuffer when a fatal transport/internal error exits.
                if state.desktop_hidden {
                    input_ready.set(false);
                    input.suspend();
                    disable_scanout(&mut scanout);
                }
                return Err(error.into());
            }
        };
        if let Err(error) = event_loop.dispatch(
            deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())),
            &mut state,
        ) {
            if state.desktop_hidden {
                input_ready.set(false);
                input.suspend();
                disable_scanout(&mut scanout);
            }
            return Err(error.into());
        }
    }
    Ok(())
}

fn spawn_client(command: &OsStr, state: &ViWm) -> io::Result<crate::startup::SessionChild> {
    Command::new(command)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .env("VIWM_SESSION_DISPLAY", &state.socket_name)
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .spawn()
        .map(crate::startup::SessionChild)
}

#[cfg(test)]
mod tests {
    use super::{
        confirm_presented, scanout_change, virtual_console_number, FrameId, HotplugNotice,
        HotplugTarget, ScanoutChange,
    };
    use smithay::backend::udev::UdevEvent;
    use std::path::{Path, PathBuf};

    #[test]
    fn flip_ready_after_poll_snapshot_gets_one_nonblocking_dispatch() {
        use super::{Duration, EventLoop, FlipEvents, Instant, PendingFrame};
        use smithay::reexports::calloop::ping::make_ping;

        let mut events = FlipEvents::<u32>::default();
        let mut event_loop = EventLoop::try_new().unwrap();
        let handle = event_loop.handle();
        let (ping, source) = make_ping().unwrap();
        handle
            .insert_source(source, |_, _, events: &mut FlipEvents<u32>| {
                events.record(7)
            })
            .unwrap();
        // An idle callback makes the fd readable after polling. Model time
        // spent in other callbacks by advancing now past the frame deadline.
        handle.insert_idle(move |_| ping.ping());
        let deadline = Instant::now();
        let mut frame = PendingFrame {
            id: FrameId(8),
            deadline,
            lock: None,
            recheck_requested: false,
        };
        event_loop.dispatch(Duration::ZERO, &mut events).unwrap();
        let now = deadline + Duration::from_millis(10);
        assert!(!events.take(7));
        assert!(!frame.timed_out(now));
        let wait = frame.deadline.saturating_duration_since(now);
        assert!(wait.is_zero());
        event_loop.dispatch(wait, &mut events).unwrap();
        assert!(events.take(7));
        assert!(!events.take(7));
    }

    #[test]
    fn missing_flip_expires_and_single_output_recovery_is_bounded() {
        use super::{Duration, Instant, NativeFrameError, PendingFrame};
        let deadline = Instant::now();
        let mut frame = PendingFrame {
            id: FrameId(9),
            deadline,
            lock: None,
            recheck_requested: false,
        };
        assert!(!frame.timed_out(deadline - Duration::from_millis(1)));
        assert!(!frame.timed_out(deadline));
        assert!(frame.timed_out(deadline));
        let timeout = NativeFrameError::FlipTimeout {
            output: "native".into(),
            crtc: std::num::NonZeroU32::new(7).unwrap().into(),
            frame: frame.id,
            waited: super::PAGE_FLIP_TIMEOUT,
            first: false,
        };
        assert!(timeout.can_reacquire(false, false));
        assert!(!timeout.can_reacquire(false, true));
        assert!(timeout.can_reacquire(true, false));
        let other =
            NativeFrameError::Complete(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
        assert!(!other.can_reacquire(false, false));
    }

    #[test]
    fn independent_failures_can_recover_only_after_sustained_presentation() {
        use super::{Duration, Instant, SingleRecovery, PAGE_FLIP_TIMEOUT};
        let mut recovery = SingleRecovery::AwaitingFlip;
        let first = Instant::now();
        recovery.confirmed(first, first + PAGE_FLIP_TIMEOUT);
        let later = first + SingleRecovery::STABLE;
        // Even a flip confirmed after the cutoff must have been queued
        // after it. A delayed dispatch alone cannot replenish the retry.
        recovery.confirmed(later, later + PAGE_FLIP_TIMEOUT - Duration::from_millis(1));
        assert_eq!(recovery, SingleRecovery::Confirming(first));
        recovery.confirmed(later, later + PAGE_FLIP_TIMEOUT);
        assert_eq!(recovery, SingleRecovery::Ready);
        recovery.confirmed(later, later);
        assert_eq!(recovery, SingleRecovery::Ready);
    }

    #[test]
    fn late_flip_during_recovery_restarts_confirmation() {
        use super::{Instant, SingleRecovery, PAGE_FLIP_TIMEOUT};
        let first = Instant::now();
        let mut recovery = SingleRecovery::Confirming(first);
        let later = first + SingleRecovery::STABLE + PAGE_FLIP_TIMEOUT;
        recovery.confirmed(later, later);
        assert_eq!(recovery, SingleRecovery::AwaitingFlip);
        recovery.confirmed(later, later + PAGE_FLIP_TIMEOUT);
        assert_eq!(recovery, SingleRecovery::Confirming(later));
    }

    #[test]
    fn only_egl_context_loss_shares_the_single_output_flip_retry() {
        use super::NativeFrameError;
        use smithay::backend::{
            egl::{EGLError, MakeCurrentError},
            renderer::{damage, gles::GlesError},
        };
        let activate = |error| GlesError::from(MakeCurrentError::from(error));
        // Binding a target can fail directly, while render_output wraps GLES.
        let bind = NativeFrameError::Render(activate(EGLError::ContextLost).into());
        let draw = NativeFrameError::Render(
            damage::Error::Rendering(activate(EGLError::ContextLost)).into(),
        );
        for error in [bind, draw] {
            assert!(error.can_reacquire(false, false));
            assert!(!error.can_reacquire(false, true));
            assert!(error.can_reacquire(true, true));
        }
        let bad = NativeFrameError::Render(activate(EGLError::BadAccess).into());
        assert!(!bad.can_reacquire(false, false));
        let text = NativeFrameError::Render(std::io::Error::other("EGL_CONTEXT_LOST").into());
        assert!(!text.can_reacquire(false, false));
    }

    #[test]
    fn only_known_device_absence_waits_for_hotplug() {
        use super::{no_connected_output, NativeDeviceError};
        assert!(no_connected_output(&NativeDeviceError::NoDrmDevices));
        assert!(no_connected_output(&NativeDeviceError::NoConnectedOutput));
        assert!(!no_connected_output(&NativeDeviceError::NoScanoutBuffers));
        assert!(!no_connected_output(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
    }

    #[test]
    fn only_device_errors_use_scanout_reacquisition() {
        use super::{NativeFrameError, WaylandFlushError};
        use std::{error::Error, io};
        let flush =
            NativeFrameError::Flush(WaylandFlushError(io::Error::from_raw_os_error(libc::EIO)));
        assert!(!flush.can_reacquire(true, false));
        assert!(!NativeFrameError::MissingScanout.can_reacquire(true, false));
        assert!(NativeFrameError::ResumeInput.can_reacquire(true, false));
        assert!(!NativeFrameError::ResumeInput.can_reacquire(false, false));
        let render = NativeFrameError::Render(Box::new(io::Error::from_raw_os_error(libc::EIO)));
        assert!(render.can_reacquire(true, false));
        assert!(!render.can_reacquire(false, false));
        assert_eq!(
            render
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(libc::EIO)
        );
    }

    #[test]
    fn frame_requests_are_paced_without_idle_deadlines() {
        use super::FramePacer;
        use std::time::{Duration, Instant};

        let mut pace = FramePacer::default();
        let start = Instant::now();
        assert!(!pace.ready(start, false, 60_000));
        assert!(pace.deadline.is_none());
        assert!(pace.ready(start, true, 60_000));
        assert!(!pace.ready(start + Duration::from_millis(1), true, 60_000));
        let next = pace.deadline.unwrap();
        assert_eq!(next - start, Duration::from_nanos(16_666_666));
        assert!(!pace.ready(start + Duration::from_millis(2), false, 60_000));
        assert!(pace.deadline.is_none());
        assert!(pace.ready(next, true, 60_000));
        assert!(!pace.ready(next + Duration::from_millis(2), true, 120_000));
        assert_eq!(
            pace.deadline.unwrap() - next,
            Duration::from_nanos(8_333_333)
        );
        assert!(pace.ready(next + Duration::from_millis(20), true, 0));
    }

    #[test]
    fn real_page_flips_bypass_the_callback_only_timer() {
        use super::FramePacer;
        use std::time::{Duration, Instant};

        for refresh in [60_000, 120_000] {
            let interval = 1_000_000_000_000 / refresh as u64;
            let start = Instant::now();
            let mut pace = FramePacer::default();
            let mut legacy = FramePacer::default();
            let mut legacy_callbacks = 0;
            // Scroll damage keeps a flip queued; event delivery has
            // alternating jitter around the actual hardware period.
            // A video surface independently asks for a frame each time.
            for frame in 0..240 {
                let jitter = if frame % 2 == 0 { 200_000 } else { 0 };
                let now = start + Duration::from_nanos(frame * interval + jitter);
                legacy_callbacks += usize::from(legacy.ready(now, true, refresh));
                assert!(pace.presented(now, true));
                assert!(pace.deadline.is_none());
                // No second callback in the same refresh on an undamaged
                // render immediately after the actual flip.
                assert!(!pace.ready(now + Duration::from_millis(1), true, refresh));
            }
            assert!(legacy_callbacks < 240, "old timer suppressed real flips");
        }
    }

    #[test]
    fn a_flip_without_requested_frames_anchors_but_does_not_wake_idle_clients() {
        use super::FramePacer;
        use std::time::{Duration, Instant};

        let mut pace = FramePacer::default();
        let start = Instant::now();
        assert!(!pace.presented(start, false));
        assert!(pace.deadline.is_none());
        assert!(!pace.ready(start + Duration::from_millis(1), false, 60_000));
        assert!(pace.deadline.is_none());
        assert!(!pace.ready(start + Duration::from_millis(2), true, 60_000));
        assert_eq!(
            pace.deadline.unwrap() - start,
            Duration::from_nanos(16_666_666)
        );
        assert!(pace.ready(pace.deadline.unwrap(), true, 60_000));
    }

    #[test]
    fn full_repaint_probe_detects_changes_without_idle_page_flips() {
        use super::DiagnosticProbe;
        use smithay::{
            backend::renderer::{
                damage::OutputDamageTracker,
                element::{
                    solid::{SolidColorBuffer, SolidColorRenderElement},
                    Kind,
                },
            },
            utils::Transform,
        };
        let mut probe = DiagnosticProbe {
            damage: OutputDamageTracker::new((100, 80), 1.0, Transform::Normal),
            locked: None,
        };
        let mut buffer = SolidColorBuffer::new((20, 20), [1.0, 0.0, 0.0, 1.0]);
        let element = |buffer: &SolidColorBuffer, x| {
            SolidColorRenderElement::from_buffer(buffer, (x, 0), 1.0, 1.0, Kind::Unspecified)
        };
        assert!(probe.changed(&[element(&buffer, 0)], false).unwrap());
        assert!(!probe.changed(&[element(&buffer, 0)], false).unwrap());
        buffer.set_color([0.0, 1.0, 0.0, 1.0]);
        assert!(probe.changed(&[element(&buffer, 0)], false).unwrap());
        assert!(!probe.changed(&[element(&buffer, 0)], false).unwrap());
        assert!(probe.changed(&[element(&buffer, 10)], false).unwrap());
        assert!(probe.changed(&[element(&buffer, 10)], true).unwrap());
        assert!(!probe.changed(&[element(&buffer, 10)], true).unwrap());
    }

    #[test]
    fn connector_events_only_track_the_selected_gpu_and_coalesce() {
        let mut target = HotplugTarget {
            path: PathBuf::from("/dev/dri/card0"),
            device_id: Some(10),
        };
        assert_eq!(
            target.notice(UdevEvent::Changed { device_id: 20 }),
            HotplugNotice::None
        );
        assert_eq!(
            target.notice(UdevEvent::Changed { device_id: 10 }),
            HotplugNotice::Probe
        );
        assert_eq!(
            target.notice(UdevEvent::Removed { device_id: 10 }),
            HotplugNotice::Replace
        );
        assert_eq!(
            target.notice(UdevEvent::Changed { device_id: 10 }),
            HotplugNotice::None
        );
        assert_eq!(
            target.notice(UdevEvent::Added {
                device_id: 20,
                path: PathBuf::from("/dev/dri/card1"),
            }),
            HotplugNotice::None
        );
        assert_eq!(
            target.notice(UdevEvent::Added {
                device_id: 30,
                path: PathBuf::from("/dev/dri/card0"),
            }),
            HotplugNotice::Replace
        );
        assert_eq!(
            target.notice(UdevEvent::Changed { device_id: 30 }),
            HotplugNotice::Probe
        );
        assert_eq!(
            HotplugNotice::Probe
                .merge(HotplugNotice::Replace)
                .merge(HotplugNotice::Probe),
            HotplugNotice::Replace
        );
        assert_eq!(
            HotplugNotice::None.merge(HotplugNotice::Probe),
            HotplugNotice::Probe
        );
    }

    #[test]
    fn only_the_queued_frame_counts_as_presented() {
        assert!(confirm_presented(FrameId(8), Some(FrameId(8))).is_ok());
        assert!(confirm_presented(FrameId(8), Some(FrameId(7))).is_err());
        assert!(confirm_presented(FrameId(8), None).is_err());
    }

    #[test]
    fn only_active_seats_acquire_scanout_and_a_quick_return_replaces_it() {
        assert_eq!(scanout_change(false, false, true), ScanoutChange::Keep);
        assert_eq!(scanout_change(true, false, true), ScanoutChange::Close);
        assert_eq!(scanout_change(true, false, false), ScanoutChange::Close);
        assert_eq!(scanout_change(false, true, true), ScanoutChange::Open);
        assert_eq!(scanout_change(true, true, true), ScanoutChange::Replace);
        assert_eq!(scanout_change(true, true, false), ScanoutChange::Keep);
    }

    #[test]
    fn allows_linux_vt_but_not_pty_or_indirect_devices() {
        assert_eq!(virtual_console_number(Path::new("/dev/tty2")), Some(2));
        assert_eq!(virtual_console_number(Path::new("/dev/tty12")), Some(12));
        for path in [
            "/dev/tty0",
            "/dev/tty",
            "/dev/pts/2",
            "/dev/ttyS0",
            "/tmp/tty2",
            "pipe:[42]",
        ] {
            assert_eq!(virtual_console_number(Path::new(path)), None, "{path}");
        }
    }
}
