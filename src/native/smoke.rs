use super::{flip_timeout, LibSeatSessionNotifier, NativeDevice, RunResult};
use crate::{CalloopData, ViWm};
use smithay::{
    backend::{
        drm::{DrmDeviceNotifier, DrmEvent},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            damage::OutputDamageTracker,
            element::{solid::SolidColorRenderElement, Id, Kind},
            Bind,
        },
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{Dispatcher, EventLoop},
        input::Libinput,
        wayland_server::Display,
    },
    utils::{Rectangle, Transform},
};
use std::{
    cell::RefCell,
    ffi::OsStr,
    io,
    path::Path,
    process::{Child, Command},
    rc::Rc,
    time::{Duration, Instant},
};

const SMOKE_DURATION: Duration = Duration::from_secs(60);
const PAGE_FLIP_TIMEOUT: Duration = Duration::from_secs(3);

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
struct NativeEvents {
    flipped: bool,
    paused: bool,
    drm_error: Option<String>,
}

fn is_virtual_console(path: &Path) -> bool {
    path.parent() == Some(Path::new("/dev"))
        && path
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|name| name.strip_prefix("tty"))
            .is_some_and(|n| {
                !n.is_empty() && n.as_bytes()[0] != b'0' && n.bytes().all(|b| b.is_ascii_digit())
            })
}

pub fn run_smoke(command: &OsStr) -> RunResult {
    if !std::fs::read_link("/proc/self/fd/0").is_ok_and(|path| is_virtual_console(&path)) {
        return Err(io::Error::other(
            "Run --native-smoke from a local Linux TTY, not inside another compositor or over SSH",
        )
        .into());
    }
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
    let events = Rc::new(RefCell::new(NativeEvents::default()));
    let session_events = events.clone();
    let session_input = input.clone();
    let dispatcher = Dispatcher::new(notifier, move |event, _, _: &mut CalloopData| {
        if matches!(event, SessionEvent::PauseSession) {
            session_events.borrow_mut().paused = true;
            session_input.suspend();
        }
    });

    // The outer dispatcher keeps the libseat notifier alive during DRM teardown.
    let (_fd, mut device, drm_notifier) = NativeDevice::open(&session)?;
    let result = run_session(
        command,
        session,
        dispatcher.clone(),
        &mut device,
        drm_notifier,
        input.clone(),
        events,
    );
    input.suspend();
    result
}

fn run_session(
    command: &OsStr,
    session: LibSeatSession,
    dispatcher: Dispatcher<'static, LibSeatSessionNotifier, CalloopData>,
    device: &mut NativeDevice,
    drm_notifier: DrmDeviceNotifier,
    input: Libinput,
    events: Rc<RefCell<NativeEvents>>,
) -> RunResult {
    let mut event_loop = EventLoop::<CalloopData>::try_new()?;
    let display = Display::new()?;
    let display_handle = display.handle();
    let mut state = ViWm::new(&mut event_loop, display, &session.seat());
    state.native_smoke = true;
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
    let mode = Mode {
        size: device.size().into(),
        refresh: (device.mode.vrefresh() * 1000) as i32,
    };
    output.set_preferred(mode);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    state.space.map_output(&output, (0, 0));
    let mut data = CalloopData {
        state,
        display_handle,
    };
    let handle = event_loop.handle();
    handle.register_dispatcher(dispatcher)?;
    let input_events = events.clone();
    handle
        .insert_source(LibinputInputBackend::new(input), move |event, _, data| {
            if !input_events.borrow().paused {
                data.state.process_input_event(event);
            }
        })
        .map_err(|err| io::Error::other(err.to_string()))?;
    let drm_events = events.clone();
    let crtc = device.crtc;
    handle
        .insert_source(drm_notifier, move |event, _, _| match event {
            DrmEvent::VBlank(handle) if handle == crtc => drm_events.borrow_mut().flipped = true,
            DrmEvent::Error(err) => drm_events.borrow_mut().drm_error = Some(err.to_string()),
            _ => {}
        })
        .map_err(|err| io::Error::other(err.to_string()))?;

    eprintln!(
        "Native smoke test: F12, Ctrl+Alt+Esc or exit in foot; timeout {} s.",
        SMOKE_DURATION.as_secs()
    );
    let mut child = SmokeChild(
        Command::new(command)
            .env("WAYLAND_DISPLAY", &data.state.socket_name)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .spawn()?,
    );
    let mut damage = OutputDamageTracker::from_output(&output);
    let cursor_id = Id::new();
    let timeout = Instant::now() + SMOKE_DURATION;
    let mut pending = None;
    let mut presented = false;

    loop {
        let mut events = events.borrow_mut();
        if events.paused || !session.is_active() {
            eprintln!("Native smoke test stopped: seat deactivated.");
            break;
        }
        if let Some(err) = events.drm_error.take() {
            return Err(io::Error::other(err).into());
        }
        let flipped = std::mem::take(&mut events.flipped);
        drop(events);
        if flipped && pending.take().is_some() {
            device.buffered.frame_submitted()?;
            if !presented {
                eprintln!("Native smoke test: first page flip received.");
                presented = true;
            }
        }
        let now = Instant::now();
        if pending.is_some_and(|deadline| now >= deadline) {
            return Err(flip_timeout().into());
        }
        if data.state.quit_requested {
            eprintln!("Native smoke test stopped: quit shortcut.");
            break;
        }
        if now >= timeout {
            eprintln!("Native smoke test stopped: timeout.");
            break;
        }
        if let Some(status) = child.0.try_wait()? {
            if !status.success() {
                return Err(io::Error::other(format!("Smoke client exited with {status}")).into());
            }
            if !presented {
                return Err(
                    io::Error::other("Smoke client exited before the first page flip").into(),
                );
            }
            eprintln!("Native smoke test stopped: client exited.");
            break;
        }
        data.state.space.refresh();
        data.state.popups.cleanup();
        if pending.is_none() {
            let pos = data.state.seat.get_pointer().unwrap().current_location();
            let cursor = [SolidColorRenderElement::new(
                cursor_id.clone(),
                Rectangle::new((pos.x as i32, pos.y as i32).into(), (8, 8).into()),
                smithay::backend::renderer::utils::CommitCounter::default(),
                [0.95, 0.75, 0.25, 1.0],
                Kind::Cursor,
            )];
            let (mut buffer, age) = device.next_buffer()?;
            let rendered = {
                let mut target = device.renderer.bind(&mut buffer)?;
                smithay::desktop::space::render_output(
                    &output,
                    &mut device.renderer,
                    &mut target,
                    1.0,
                    age,
                    [&data.state.space],
                    &cursor,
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
        let deadline = pending.map_or(timeout, |deadline| deadline.min(timeout));
        event_loop.dispatch(
            deadline.saturating_duration_since(Instant::now()),
            &mut data,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_virtual_console;
    use std::path::Path;

    #[test]
    fn allows_linux_vt_but_not_pty_or_indirect_devices() {
        assert!(is_virtual_console(Path::new("/dev/tty2")));
        for path in [
            "/dev/tty0",
            "/dev/tty",
            "/dev/pts/2",
            "/dev/ttyS0",
            "/tmp/tty2",
            "pipe:[42]",
        ] {
            assert!(!is_virtual_console(Path::new(path)), "{path}");
        }
    }
}
