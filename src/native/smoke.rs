use super::{
    confirm_presented, flip_timeout, FrameId, LibSeatSessionNotifier, NativeDevice, RunResult,
    SeatFd,
};
use crate::{
    cursor::CursorRenderer,
    handlers::session_lock::LockFrame,
    input::{NativeKeyAction, NativeMode},
    toolbar::{DesktopOverlay, Toolbar},
    ViWm,
};
use smithay::{
    backend::{
        drm::DrmEvent,
        input::{ButtonState, InputEvent, PointerButtonEvent},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            damage::OutputDamageTracker,
            element::{solid::SolidColorRenderElement, Id, Kind},
            Bind,
        },
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
    },
    input::pointer::ButtonEvent,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{Dispatcher, EventLoop, LoopHandle, RegistrationToken},
        input::Libinput,
        wayland_server::Display,
    },
    utils::{Clock, Monotonic, Rectangle, Transform, SERIAL_COUNTER},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    ffi::OsStr,
    io,
    path::Path,
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};

const SMOKE_DURATION: Duration = Duration::from_secs(60);
const PAGE_FLIP_TIMEOUT: Duration = Duration::from_secs(3);
const VT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct ScanoutEvents {
    flipped: bool,
    drm_error: Option<String>,
}

struct PendingFrame {
    id: FrameId,
    deadline: Instant,
    lock: Option<LockFrame>,
}

// Each active period owns its own DRM descriptor and its own event source.
// A late flip on the old descriptor cannot acknowledge a new swapchain frame.
struct Scanout {
    device: NativeDevice,
    _fd: SeatFd,
    handle: LoopHandle<'static, ViWm>,
    source: RegistrationToken,
    events: Rc<RefCell<ScanoutEvents>>,
    pending: Option<PendingFrame>,
}

impl Scanout {
    fn open(session: &LibSeatSession, handle: &LoopHandle<'static, ViWm>) -> RunResult<Self> {
        let (fd, device, notifier) = NativeDevice::open(session)?;
        let events = Rc::new(RefCell::new(ScanoutEvents::default()));
        let drm_events = events.clone();
        let crtc = device.crtc;
        let source = handle
            .insert_source(notifier, move |event, _, _| match event {
                DrmEvent::VBlank(handle) if handle == crtc => {
                    drm_events.borrow_mut().flipped = true
                }
                DrmEvent::Error(err) => drm_events.borrow_mut().drm_error = Some(err.to_string()),
                _ => {}
            })
            .map_err(|err| io::Error::other(err.to_string()))?;
        Ok(Self {
            device,
            _fd: fd,
            handle: handle.clone(),
            source,
            events,
            pending: None,
        })
    }

    fn configure_output(&self, output: &Output) {
        let mode = Mode {
            size: self.device.size().into(),
            refresh: (self.device.mode.vrefresh() * 1000) as i32,
        };
        if output.current_mode() != Some(mode) {
            output.set_preferred(mode);
            output.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                None,
                Some((0, 0).into()),
            );
        }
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
    command: &OsStr,
    mode: NativeMode,
    startup: Option<&OsStr>,
    retain_clipboard: bool,
    keymap: Option<String>,
    ime: Option<&OsStr>,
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
        mode,
        startup,
        retain_clipboard,
        keymap,
        ime,
    );
    input.suspend();
    result
}

fn run_session(
    command: &OsStr,
    mut session: LibSeatSession,
    dispatcher: Dispatcher<'static, LibSeatSessionNotifier, ViWm>,
    mut input: Libinput,
    paused: Rc<Cell<bool>>,
    current_vt: i32,
    mode: NativeMode,
    startup: Option<&OsStr>,
    retain_clipboard: bool,
    keymap: Option<String>,
    ime: Option<&OsStr>,
) -> RunResult {
    let mut event_loop = EventLoop::<ViWm>::try_new()?;
    let display = Display::new()?;
    let mut state = ViWm::new(&mut event_loop, display, &session.seat());
    state.apply_keymap(keymap)?;
    state.native_mode = Some(mode);
    state.set_idle_output_active(false);
    state.clipboard = retain_clipboard.then(Box::default);
    let output = Output::new(
        "native-smoke".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "viwm".into(),
            model: "DRM/KMS".into(),
        },
    );
    output.create_global::<ViWm>(&state.display_handle);
    let handle = event_loop.handle();
    handle.register_dispatcher(dispatcher)?;
    if mode == NativeMode::Session {
        if let Err(error) = crate::power::watch(&handle, &mut state) {
            eprintln!("Battery status unavailable: {error}");
        }
        if let Err(error) = crate::bluetooth::watch(&handle, &mut state) {
            eprintln!("Bluetooth radio status unavailable: {error}");
        }
        if let Err(error) = crate::network::watch(&handle, &mut state) {
            eprintln!("Network status unavailable: {error}");
        }
    }
    let mut scanout = Some(Scanout::open(&session, &handle)?);
    scanout.as_ref().unwrap().configure_output(&output);
    state.space.map_output(&output, (0, 0));
    if mode.enables_session_lock() {
        state.enable_session_lock();
    }
    let input_paused = paused.clone();
    let input_ready = Rc::new(Cell::new(false));
    let accepts_input = input_ready.clone();
    let pressed_buttons = Rc::new(RefCell::new(BTreeSet::new()));
    let input_buttons = pressed_buttons.clone();
    handle
        .insert_source(
            LibinputInputBackend::new(input.clone()),
            move |event, _, state| {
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
        .map_err(|err| io::Error::other(err.to_string()))?;

    match mode {
        NativeMode::Smoke => eprintln!(
            "Native smoke test: tty{current_vt}; F12 or exit; Ctrl+Alt+F1-F12 switches TTY; timeout {} s.",
            SMOKE_DURATION.as_secs()
        ),
        NativeMode::Session => eprintln!(
            "Experimental native session: tty{current_vt}; Super+Enter reopens the client; Super+Shift+e or :exit exits."
        ),
    }
    if mode.enables_session_lock() {
        eprintln!("Native session: swaylock support enabled; no automatic lock or suspend is configured by viwm.");
    }
    crate::startup::run_ime(&mut state, ime)?;
    let mut child = Some(spawn_client(command, &state)?);
    crate::startup::run(&state, startup);
    if mode == NativeMode::Session {
        if let Err(error) = crate::volume::watch(&handle, &mut state) {
            eprintln!("Audio status unavailable: {error}");
        }
    }
    let mut sampler = if mode == NativeMode::Session {
        match crate::resources::Sampler::new(&handle) {
            Ok(sampler) => Some(sampler),
            Err(error) => {
                eprintln!("Resource status unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    let mut damage = OutputDamageTracker::from_output(&output);
    let mut toolbar = Toolbar::default();
    let cursor_id = Id::new();
    let mut cursor = CursorRenderer::default();
    let timeout = (mode == NativeMode::Smoke).then(|| Instant::now() + SMOKE_DURATION);
    let mut next_frame = 1;
    let mut vt_handoff = None;
    let mut presented = false;
    let mut awaiting_resume_flip = false;

    loop {
        let active = session.is_active();
        let transition = scanout_change(scanout.is_some(), active, paused.get());
        if matches!(transition, ScanoutChange::Close | ScanoutChange::Replace) {
            // A pause can be followed by an activate in the same dispatch.
            let mut previous = scanout.take().unwrap();
            previous.device.drm.pause();
            drop(previous);
            input_ready.set(false);
            state.set_idle_output_active(false);
            vt_handoff = None;
            state.native_action = None;
            release_input(&mut state, &mut pressed_buttons.borrow_mut());
            eprintln!("Native smoke test paused: seat deactivated.");
        }

        let now = Instant::now();
        if state.native_action == Some(NativeKeyAction::Quit) {
            eprintln!("Native smoke test stopped: quit shortcut.");
            break;
        }
        if timeout.is_some_and(|timeout| now >= timeout) {
            eprintln!("Native smoke test stopped: timeout.");
            break;
        }
        if let Some(client) = child.as_mut() {
            if let Some(status) = client.0.try_wait()? {
                if mode == NativeMode::Smoke {
                    if !status.success() {
                        return Err(
                            io::Error::other(format!("Smoke client exited with {status}")).into(),
                        );
                    }
                    if !presented {
                        return Err(io::Error::other(
                            "Smoke client exited before the first page flip",
                        )
                        .into());
                    }
                    eprintln!("Native smoke test stopped: client exited.");
                    break;
                }
                child = None;
                eprintln!("Native client exited ({status}); Super+Enter reopens it.");
            }
        }

        if !active {
            if let Some(sampler) = sampler.as_mut() {
                sampler.tick(now, false, &mut state);
            }
            state.display_handle.flush_clients()?;
            event_loop.dispatch(
                timeout.map(|deadline| deadline.saturating_duration_since(Instant::now())),
                &mut state,
            )?;
            continue;
        }

        if matches!(transition, ScanoutChange::Open | ScanoutChange::Replace) {
            let current = Scanout::open(&session, &handle)?;
            current.configure_output(&output);
            if let Some(mode) = output.current_mode() {
                state.resize_lock_surface(mode.size.to_logical(1));
            }
            state.retile();
            state.arrange_launcher(&output);
            damage = OutputDamageTracker::from_output(&output);
            toolbar = Toolbar::default();
            scanout = Some(current);
            paused.set(false);
            awaiting_resume_flip = true;
            eprintln!("Native smoke test resumed: seat activated.");
        }
        let current = scanout.as_mut().unwrap();
        let mut events = current.events.borrow_mut();
        if let Some(err) = events.drm_error.take() {
            return Err(io::Error::other(err).into());
        }
        let flipped = std::mem::take(&mut events.flipped);
        drop(events);
        let device = &mut current.device;
        if flipped {
            if let Some(frame) = current.pending.take() {
                confirm_presented(frame.id, device.buffered.frame_submitted()?)?;
                if let Some(lock) = frame.lock {
                    if let Some(surface) = &lock.surface {
                        smithay::desktop::utils::send_frames_surface_tree(
                            surface,
                            &output,
                            state.start_time.elapsed(),
                            None,
                            |_, _| Some(output.clone()),
                        );
                    }
                    state.lock_frame_presented(lock);
                }
                if awaiting_resume_flip {
                    input
                        .resume()
                        .map_err(|_| io::Error::other("libinput could not resume the seat"))?;
                    eprintln!("Native smoke test: first page flip after resume.");
                    awaiting_resume_flip = false;
                } else if !presented {
                    eprintln!("Native smoke test: first page flip received.");
                }
                input_ready.set(true);
                state.set_idle_output_active(true);
                presented = true;
            }
        }
        if current
            .pending
            .as_ref()
            .is_some_and(|frame| now >= frame.deadline)
        {
            return Err(flip_timeout().into());
        }
        if vt_handoff.is_some_and(|deadline| now >= deadline) {
            eprintln!("Native smoke test: no seat deactivation after VT request.");
            vt_handoff = None;
        }
        if state.native_action == Some(NativeKeyAction::LaunchClient) {
            state.native_action = None;
            if child.is_none() {
                match spawn_client(command, &state) {
                    Ok(client) => child = Some(client),
                    Err(error) => eprintln!("Could not reopen native client: {error}"),
                }
            }
        }
        // Retire in-flight scanout before asking the provider to switch seats.
        if current.pending.is_none() {
            if let Some(NativeKeyAction::SwitchVt(vt)) = state.native_action.take() {
                if vt == current_vt || vt_handoff.is_some() {
                    eprintln!("Native smoke test: ignoring redundant VT request for tty{vt}.");
                } else {
                    match session.change_vt(vt) {
                        Ok(()) => {
                            eprintln!("Native smoke test: requested switch to tty{vt}.");
                            vt_handoff = Some(Instant::now() + VT_HANDOFF_TIMEOUT);
                        }
                        Err(err) => {
                            eprintln!("Native smoke test: could not switch to tty{vt}: {err}")
                        }
                    }
                }
            }
        }
        let size = output.current_mode().unwrap().size;
        let sample_visible = !state.desktop_hidden
            && state.show_toolbar()
            && vt_handoff.is_none()
            && crate::toolbar::resource_fits(size.w, size.h);
        let resource_deadline = sampler
            .as_mut()
            .and_then(|sampler| sampler.tick(now, sample_visible, &mut state));
        state.space.refresh();
        state.popups.cleanup();
        if current.pending.is_none() && vt_handoff.is_none() {
            let (mut buffer, age) = device.next_buffer()?;
            let mut lock_frame = None;
            let rendered = {
                let mut target = device.renderer.bind(&mut buffer)?;
                let size = output.current_mode().unwrap().size;
                if state.desktop_hidden {
                    let (frame, elements) =
                        state.lock_elements(&mut device.renderer, size.to_logical(1));
                    lock_frame = frame;
                    damage.render_output(
                        &mut device.renderer,
                        &mut target,
                        age,
                        &elements,
                        [0.0, 0.0, 0.0, 1.0],
                    )?
                } else {
                    let mut overlays = if mode == NativeMode::Smoke {
                        let pos = state.seat.get_pointer().unwrap().current_location();
                        vec![DesktopOverlay::Cursor(SolidColorRenderElement::new(
                            cursor_id.clone(),
                            Rectangle::new((pos.x as i32, pos.y as i32).into(), (8, 8).into()),
                            smithay::backend::renderer::utils::CommitCounter::default(),
                            [0.95, 0.75, 0.25, 1.0],
                            Kind::Cursor,
                        ))]
                    } else {
                        cursor.elements(&mut device.renderer, &state)?
                    };
                    let bar = toolbar.elements(&mut device.renderer, size.w, size.h, &state)?;
                    overlays.extend(bar.into_iter().flatten().map(DesktopOverlay::Memory));
                    smithay::desktop::space::render_output(
                        &output,
                        &mut device.renderer,
                        &mut target,
                        1.0,
                        age,
                        [&state.space],
                        &overlays,
                        &mut damage,
                        [0.1, 0.1, 0.1, 1.0],
                    )?
                }
            };
            if let Some(damaged) = rendered.damage {
                let id = FrameId(next_frame);
                next_frame = next_frame
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("frame counter exhausted"))?;
                device
                    .buffered
                    .queue_buffer(Some(rendered.sync), Some(damaged.clone()), id)?;
                current.pending = Some(PendingFrame {
                    id,
                    deadline: Instant::now() + PAGE_FLIP_TIMEOUT,
                    lock: lock_frame,
                });
            }
            // An undamaged frame may still carry a client frame request.
            if !state.desktop_hidden {
                state.launcher_frame(&output);
                if mode != NativeMode::Smoke {
                    state.cursor_frame(&output);
                }
                state.space.elements().for_each(|window| {
                    window.send_frame(&output, state.start_time.elapsed(), None, |_, _| {
                        Some(output.clone())
                    });
                });
            }
        }
        state.display_handle.flush_clients()?;
        // Avoid a minute wake while the toolbar is hidden, a VT handoff is
        // pending, or a queued frame already provides the next wakeup.
        let clock_deadline =
            if !state.desktop_hidden && current.pending.is_none() && vt_handoff.is_none() {
                toolbar.clock_deadline()
            } else {
                None
            };
        let deadline = [
            timeout,
            current.pending.as_ref().map(|frame| frame.deadline),
            vt_handoff,
            clock_deadline,
            resource_deadline,
        ]
        .into_iter()
        .flatten()
        .min();
        event_loop.dispatch(
            deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())),
            &mut state,
        )?;
    }
    Ok(())
}

fn spawn_client(command: &OsStr, state: &ViWm) -> io::Result<crate::startup::SessionChild> {
    Command::new(command)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .spawn()
        .map(crate::startup::SessionChild)
}

#[cfg(test)]
mod tests {
    use super::{
        confirm_presented, scanout_change, virtual_console_number, FrameId, ScanoutChange,
    };
    use std::path::Path;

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
