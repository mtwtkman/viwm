//! Read-only default audio output status. PulseAudio and PipeWire's Pulse
//! compatibility server expose the same subscription interface.
use std::{cell::Cell, ffi::OsStr, io, path::Path, rc::Rc, thread, time::Duration};

use inotify::{EventMask, Inotify, WatchMask};
use libpulse_binding::{
    callbacks::ListResult,
    context::{subscribe::InterestMaskSet, Context, FlagSet, State},
    mainloop::standard::{IterateResult, Mainloop},
    operation::{Operation, State as OperationState},
    volume::Volume as PulseVolume,
};
use smithay::reexports::calloop::{
    channel::{channel, Event},
    LoopHandle,
};

use crate::ViWm;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Volume {
    percent: u32,
    muted: bool,
}

impl Volume {
    pub(crate) fn from_pulse(raw: u32, muted: bool) -> Self {
        let normal = u64::from(PulseVolume::NORMAL.0);
        Self {
            percent: ((u64::from(raw) * 100 + normal / 2) / normal) as u32,
            muted,
        }
    }

    pub(crate) fn label(self) -> String {
        if self.percent > 999 {
            "999+%".into()
        } else {
            format!("{}%", self.percent)
        }
    }

    pub(crate) fn is_silent(self) -> bool {
        self.muted || self.percent == 0
    }
}

fn iterate(mainloop: &mut Mainloop, context: &Context) -> bool {
    context.get_state().is_good()
        && matches!(mainloop.iterate(true), IterateResult::Success(_))
        && context.get_state().is_good()
}

fn finish<F: ?Sized>(mainloop: &mut Mainloop, context: &Context, operation: Operation<F>) -> bool {
    while operation.get_state() == OperationState::Running {
        if !iterate(mainloop, context) {
            return false;
        }
    }
    context.get_state() == State::Ready && operation.get_state() == OperationState::Done
}

/// All Pulse operations are performed on this worker, never on the compositor
/// event loop. Subscribe before reading the first snapshot so that changes
/// arriving during a query trigger a fresh snapshot.
fn connected(socket: &str, publish: &mut impl FnMut(Option<Volume>) -> bool) -> bool {
    let Some(mut mainloop) = Mainloop::new() else {
        return true;
    };
    let Some(mut context) = Context::new(&mainloop, "viwm-volume") else {
        return true;
    };
    if context
        .connect(Some(socket), FlagSet::NOAUTOSPAWN, None)
        .is_err()
    {
        return true;
    }
    while context.get_state() != State::Ready {
        if !iterate(&mut mainloop, &context) {
            return true;
        }
    }

    let dirty = Rc::new(Cell::new(true));
    let notified = dirty.clone();
    context.set_subscribe_callback(Some(Box::new(move |_, _, _| notified.set(true))));
    let subscribed = Rc::new(Cell::new(false));
    let ack = subscribed.clone();
    let operation = context.subscribe(InterestMaskSet::SINK | InterestMaskSet::SERVER, move |ok| {
        ack.set(ok);
    });
    if !finish(&mut mainloop, &context, operation) || !subscribed.get() {
        return true;
    }

    loop {
        if !dirty.replace(false) {
            if !iterate(&mut mainloop, &context) {
                return true;
            }
            continue;
        }
        let snapshot = Rc::new(Cell::new(None));
        let result = snapshot.clone();
        // The server resolves @DEFAULT_SINK@ atomically, including after
        // output changes. This is also the sink name supported by pactl.
        let operation = context
            .introspect()
            .get_sink_info_by_name("@DEFAULT_SINK@", move |info| match info {
                ListResult::Item(info) => {
                    result.set(Some(Volume::from_pulse(info.volume.avg().0, info.mute)))
                }
                ListResult::Error => result.set(None),
                ListResult::End => {}
            });
        if !finish(&mut mainloop, &context, operation) {
            return true;
        }
        if !publish(snapshot.get()) {
            return false;
        }
    }
}

/// Watch only the normal local per-user socket. If the audio server is started
/// by the session startup script, or restarted later, wait on directory
/// notifications rather than periodically attempting to connect. No daemon is
/// started by viwm. The worker lives for the native process's lifetime.
fn monitor(runtime: &Path, mut publish: impl FnMut(Option<Volume>) -> bool) -> io::Result<()> {
    let dir = runtime.join("pulse");
    let path = dir.join("native");
    let socket = format!(
        "unix:{}",
        path.to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 audio socket path"))?
    );
    let mut watcher = Inotify::init()?;
    let children =
        WatchMask::CREATE | WatchMask::MOVED_TO | WatchMask::DELETE | WatchMask::MOVED_FROM;
    let parent = watcher.watches().add(runtime, children)?;
    let mut watched_dir = None;
    let mut last = None;
    let mut changed = |value| {
        if last == value {
            true
        } else {
            last = value;
            publish(value)
        }
    };
    let mut buffer = [0u8; 4096];

    loop {
        let next = match watcher.watches().add(
            &dir,
            children | WatchMask::DELETE_SELF | WatchMask::MOVE_SELF,
        ) {
            Ok(watch) => Some(watch),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if next != watched_dir {
            if let Some(old) = watched_dir.take() {
                let _ = watcher.watches().remove(old);
            }
            watched_dir = next;
        }

        if path.exists() {
            if !connected(&socket, &mut changed) || !changed(None) {
                return Ok(());
            }
            // A newly bound socket may not yet be listening. Allow one short
            // settle/reconnect attempt, not an idle retry timer.
            thread::sleep(Duration::from_millis(150));
            if !connected(&socket, &mut changed) || !changed(None) {
                return Ok(());
            }
        }

        loop {
            let relevant = watcher.read_events_blocking(&mut buffer)?.any(|event| {
                event.mask.contains(EventMask::Q_OVERFLOW)
                    || (event.wd == parent && event.name == Some(OsStr::new("pulse")))
                    || (watched_dir.as_ref() == Some(&event.wd)
                        && (event.name == Some(OsStr::new("native"))
                            || event.mask.intersects(
                                EventMask::DELETE_SELF | EventMask::MOVE_SELF | EventMask::IGNORED,
                            )))
            });
            if relevant {
                break;
            }
        }
    }
}

pub(crate) fn watch(handle: &LoopHandle<'static, ViWm>) -> io::Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is unset"))?;
    let (tx, rx) = channel();
    let receiver = handle
        .insert_source(rx, |event, _, state| match event {
            Event::Msg(value) => state.volume = value,
            Event::Closed => state.volume = None,
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    if let Err(error) = thread::Builder::new()
        .name("viwm-volume".into())
        .spawn(move || {
            if let Err(error) = monitor(Path::new(&runtime), |value| tx.send(value).is_ok()) {
                eprintln!("Audio status unavailable: {error}");
            }
        })
    {
        handle.remove(receiver);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_percent_rounds_without_overflow_and_distinguishes_mute() {
        let normal = PulseVolume::NORMAL.0;
        assert_eq!(Volume::from_pulse(normal / 2, false).label(), "50%");
        assert_eq!(Volume::from_pulse(normal * 3 / 2, false).label(), "150%");
        assert!(Volume::from_pulse(normal, true).is_silent());
        assert!(Volume::from_pulse(0, false).is_silent());
        assert!(!Volume::from_pulse(normal, false).is_silent());
        assert_eq!(Volume::from_pulse(u32::MAX, false).label(), "999+%");
    }

    #[test]
    #[ignore = "requires isolated PulseAudio server and pactl"]
    fn monitor_tracks_default_sink_and_server_restart() {
        use std::{
            fs,
            os::unix::fs::PermissionsExt,
            process::{Child, Command, Stdio},
            sync::{
                atomic::{AtomicBool, Ordering},
                mpsc::{channel, Receiver},
                Arc,
            },
            time::Instant,
        };

        struct Server(Child);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn start(runtime: &Path) -> Server {
            fs::create_dir_all(runtime.join("pulse")).unwrap();
            let socket = runtime.join("pulse/native");
            let _ = fs::remove_file(&socket);
            Server(
                Command::new("pulseaudio")
                    .args([
                        "-n",
                        "--daemonize=no",
                        "--exit-idle-time=-1",
                        "--use-pid-file=no",
                        "--log-target=stderr",
                    ])
                    .arg(format!(
                        "--load=module-native-protocol-unix socket={} auth-anonymous=1",
                        socket.display()
                    ))
                    .args([
                        "--load=module-null-sink sink_name=viwm_first",
                        "--load=module-null-sink sink_name=viwm_second",
                    ])
                    .env("XDG_RUNTIME_DIR", runtime)
                    .env("PULSE_RUNTIME_PATH", runtime.join("pulse"))
                    .env("PULSE_STATE_PATH", runtime.join("state"))
                    .env("XDG_CONFIG_HOME", runtime.join("config"))
                    .env("HOME", runtime)
                    .stdin(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }
        fn pactl(runtime: &Path, args: &[&str]) {
            let status = Command::new("pactl")
                .arg(format!(
                    "--server=unix:{}",
                    runtime.join("pulse/native").display()
                ))
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "pactl {args:?}");
        }
        fn wait_for(rx: &Receiver<Option<Volume>>, expected: Option<Volume>) {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let got = rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap();
                if got == expected {
                    break;
                }
            }
        }

        let runtime = std::env::temp_dir().join(format!("viwm-volume-{}", std::process::id()));
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let (tx, rx) = channel();
        let root = runtime.clone();
        // Start before the pulse directory exists, like an async startup script.
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            monitor(&root, |value| {
                tx.send(value).is_ok() && !(value.is_none() && worker_stop.load(Ordering::Relaxed))
            })
            .unwrap();
        });
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(200)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        let server = start(&runtime);
        wait_for(
            &rx,
            Some(Volume {
                percent: 100,
                muted: false,
            }),
        );
        pactl(&runtime, &["set-default-sink", "viwm_first"]);
        pactl(&runtime, &["set-sink-volume", "viwm_first", "35%"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 35,
                muted: false,
            }),
        );
        pactl(&runtime, &["set-sink-mute", "viwm_first", "1"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 35,
                muted: true,
            }),
        );
        pactl(&runtime, &["set-sink-volume", "viwm_second", "70%"]);
        pactl(&runtime, &["set-default-sink", "viwm_second"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 70,
                muted: false,
            }),
        );
        drop(server);
        wait_for(&rx, None);
        let server = start(&runtime);
        wait_for(
            &rx,
            Some(Volume {
                percent: 100,
                muted: false,
            }),
        );
        stop.store(true, Ordering::Relaxed);
        drop(server);
        wait_for(&rx, None);
        worker.join().unwrap();
        fs::remove_dir_all(runtime).unwrap();
    }
}
