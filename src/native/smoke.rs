use super::{flip_timeout, LibSeatSessionNotifier, NativeDevice, RunResult, SeatFd};
use crate::{
    input::{NativeKeyAction, NativeMode},
    toolbar::{DesktopOverlay, Toolbar},
    CalloopData, ViWm,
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
    process::{Child, Command},
    rc::Rc,
    time::{Duration, Instant},
};

const SMOKE_DURATION: Duration = Duration::from_secs(60);
const PAGE_FLIP_TIMEOUT: Duration = Duration::from_secs(3);
const VT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);

struct SmokeChild(Child);

impl Drop for SmokeChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Default)]
struct ScanoutEvents {
    flipped: bool,
    drm_error: Option<String>,
}

// Each active period owns its own DRM descriptor and its own event source.
// A late flip on the old descriptor cannot acknowledge a new swapchain frame.
struct Scanout {
    device: NativeDevice,
    _fd: SeatFd,
    handle: LoopHandle<'static, CalloopData>,
    source: RegistrationToken,
    events: Rc<RefCell<ScanoutEvents>>,
}

impl Scanout {
    fn open(
        session: &LibSeatSession,
        handle: &LoopHandle<'static, CalloopData>,
    ) -> RunResult<Self> {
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

pub(crate) fn run_native(command: &OsStr, mode: NativeMode) -> RunResult {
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
    let dispatcher = Dispatcher::new(notifier, move |event, _, _: &mut CalloopData| {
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
    );
    input.suspend();
    result
}

fn run_session(
    command: &OsStr,
    mut session: LibSeatSession,
    dispatcher: Dispatcher<'static, LibSeatSessionNotifier, CalloopData>,
    mut input: Libinput,
    paused: Rc<Cell<bool>>,
    current_vt: i32,
    mode: NativeMode,
) -> RunResult {
    let mut event_loop = EventLoop::<CalloopData>::try_new()?;
    let display = Display::new()?;
    let display_handle = display.handle();
    let mut state = ViWm::new(&mut event_loop, display, &session.seat());
    state.native_mode = Some(mode);
    let output = Output::new(
        "native-smoke".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "viwm".into(),
            model: "DRM/KMS".into(),
        },
    );
    output.create_global::<ViWm>(&display_handle);
    let handle = event_loop.handle();
    handle.register_dispatcher(dispatcher)?;
    let mut scanout = Some(Scanout::open(&session, &handle)?);
    scanout.as_ref().unwrap().configure_output(&output);
    state.space.map_output(&output, (0, 0));
    let mut data = CalloopData {
        state,
        display_handle,
    };
    let input_paused = paused.clone();
    let pressed_buttons = Rc::new(RefCell::new(BTreeSet::new()));
    let input_buttons = pressed_buttons.clone();
    handle
        .insert_source(
            LibinputInputBackend::new(input.clone()),
            move |event, _, data| {
                if !input_paused.get() {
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
                    data.state.process_input_event(event);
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
            "Experimental native session: tty{current_vt}; Super+Enter reopens the client; Super+Shift+Esc exits; no screen lock."
        ),
    }
    let mut child = Some(spawn_client(command, &data.state)?);
    let mut damage = OutputDamageTracker::from_output(&output);
    let mut toolbar = Toolbar::default();
    let cursor_id = Id::new();
    let timeout = (mode == NativeMode::Smoke).then(|| Instant::now() + SMOKE_DURATION);
    let mut pending = None;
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
            pending = None;
            vt_handoff = None;
            data.state.native_action = None;
            release_input(&mut data.state, &mut pressed_buttons.borrow_mut());
            eprintln!("Native smoke test paused: seat deactivated.");
        }

        let now = Instant::now();
        if data.state.native_action == Some(NativeKeyAction::Quit) {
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
            data.display_handle.flush_clients()?;
            event_loop.dispatch(
                timeout.map(|deadline| deadline.saturating_duration_since(Instant::now())),
                &mut data,
            )?;
            continue;
        }

        if matches!(transition, ScanoutChange::Open | ScanoutChange::Replace) {
            let current = Scanout::open(&session, &handle)?;
            current.configure_output(&output);
            data.state.retile();
            damage = OutputDamageTracker::from_output(&output);
            toolbar = Toolbar::default();
            input
                .resume()
                .map_err(|_| io::Error::other("libinput could not resume the seat"))?;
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
        if flipped && pending.take().is_some() {
            device.buffered.frame_submitted()?;
            if awaiting_resume_flip {
                eprintln!("Native smoke test: first page flip after resume.");
                awaiting_resume_flip = false;
            } else if !presented {
                eprintln!("Native smoke test: first page flip received.");
            }
            presented = true;
        }
        if pending.is_some_and(|deadline| now >= deadline) {
            return Err(flip_timeout().into());
        }
        if vt_handoff.is_some_and(|deadline| now >= deadline) {
            eprintln!("Native smoke test: no seat deactivation after VT request.");
            vt_handoff = None;
        }
        if data.state.native_action == Some(NativeKeyAction::LaunchClient) {
            data.state.native_action = None;
            if child.is_none() {
                match spawn_client(command, &data.state) {
                    Ok(client) => child = Some(client),
                    Err(error) => eprintln!("Could not reopen native client: {error}"),
                }
            }
        }
        // Retire in-flight scanout before asking the provider to switch seats.
        if pending.is_none() {
            if let Some(NativeKeyAction::SwitchVt(vt)) = data.state.native_action.take() {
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
        data.state.space.refresh();
        data.state.popups.cleanup();
        if pending.is_none() && vt_handoff.is_none() {
            let pos = data.state.seat.get_pointer().unwrap().current_location();
            let cursor = DesktopOverlay::Cursor(SolidColorRenderElement::new(
                cursor_id.clone(),
                Rectangle::new((pos.x as i32, pos.y as i32).into(), (8, 8).into()),
                smithay::backend::renderer::utils::CommitCounter::default(),
                [0.95, 0.75, 0.25, 1.0],
                Kind::Cursor,
            ));
            let (mut buffer, age) = device.next_buffer()?;
            let rendered = {
                let mut target = device.renderer.bind(&mut buffer)?;
                let size = output.current_mode().unwrap().size;
                let bar = toolbar.element(&mut device.renderer, size.w, size.h, &data.state)?;
                let mut overlays = vec![cursor];
                overlays.extend(bar.map(DesktopOverlay::Toolbar));
                smithay::desktop::space::render_output(
                    &output,
                    &mut device.renderer,
                    &mut target,
                    1.0,
                    age,
                    [&data.state.space],
                    &overlays,
                    &mut damage,
                    [0.1, 0.1, 0.1, 1.0],
                )?
            };
            if let Some(damaged) = rendered.damage {
                device
                    .buffered
                    .queue_buffer(Some(rendered.sync), Some(damaged.clone()), ())?;
                pending = Some(Instant::now() + PAGE_FLIP_TIMEOUT);
            }
            // An undamaged frame may still carry a client frame request.
            data.state.space.elements().for_each(|window| {
                window.send_frame(&output, data.state.start_time.elapsed(), None, |_, _| {
                    Some(output.clone())
                });
            });
        }
        data.display_handle.flush_clients()?;
        let deadline = [timeout, pending, vt_handoff].into_iter().flatten().min();
        event_loop.dispatch(
            deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())),
            &mut data,
        )?;
    }
    Ok(())
}

fn spawn_client(command: &OsStr, state: &ViWm) -> io::Result<SmokeChild> {
    Command::new(command)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .spawn()
        .map(SmokeChild)
}

#[cfg(test)]
mod tests {
    use super::{scanout_change, virtual_console_number, ScanoutChange};
    use std::path::Path;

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
