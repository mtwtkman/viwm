//! Default output status and hardware key controls, using the same PulseAudio
//! subscription interface on PulseAudio and PipeWire-Pulse.
use std::{
    cell::Cell,
    ffi::OsStr,
    io,
    os::{fd::AsRawFd, unix::net::UnixDatagram},
    path::Path,
    rc::Rc,
    thread,
    time::Duration,
};

use inotify::{EventMask, Inotify, WatchMask};
use libpulse_binding::{
    callbacks::ListResult,
    context::{subscribe::InterestMaskSet, Context, FlagSet, State},
    mainloop::{
        api::Mainloop as MainloopApi,
        events::io::FlagSet as IoFlags,
        standard::{IterateResult, Mainloop},
    },
    operation::{Operation, State as OperationState},
    volume::{ChannelVolumes, Volume as PulseVolume},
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
    bluetooth: bool,
}

impl Volume {
    pub(crate) fn from_pulse(raw: u32, muted: bool, bluetooth: bool) -> Self {
        let normal = u64::from(PulseVolume::NORMAL.0);
        Self {
            percent: ((u64::from(raw) * 100 + normal / 2) / normal) as u32,
            muted,
            bluetooth,
        }
    }

    pub(crate) fn label(self) -> String {
        if self.percent > 999 {
            "999+%".into()
        } else {
            format!("{}%", self.percent)
        }
    }

    pub(crate) fn label_len(self) -> i32 {
        if self.percent > 999 {
            5
        } else {
            self.percent.checked_ilog10().unwrap_or(0) as i32 + 2
        }
    }

    pub(crate) fn is_muted(self) -> bool {
        self.muted
    }

    pub(crate) fn is_bluetooth(self) -> bool {
        self.bluetooth
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Control {
    Raise = 1,
    Lower = 2,
    ToggleMute = 3,
}

impl Control {
    fn decode(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Raise),
            2 => Some(Self::Lower),
            3 => Some(Self::ToggleMute),
            _ => None,
        }
    }
}

/// Bounded, nonblocking transport. No synchronous audio IPC on the input path.
pub(crate) struct ControlSender(UnixDatagram);

impl ControlSender {
    pub(crate) fn send(&self, control: Control) -> io::Result<()> {
        self.0.send(&[control as u8]).map(|_| ())
    }
}

fn controls() -> io::Result<(ControlSender, UnixDatagram)> {
    let (tx, rx) = UnixDatagram::pair()?;
    tx.set_nonblocking(true)?;
    rx.set_nonblocking(true)?;
    Ok((ControlSender(tx), rx))
}

#[derive(Clone, Copy)]
struct Sink {
    index: u32,
    channels: ChannelVolumes,
    muted: bool,
    bluetooth: bool,
}

impl Sink {
    fn status(self) -> Volume {
        Volume::from_pulse(self.channels.avg().0, self.muted, self.bluetooth)
    }
}

// PulseAudio and PipeWire-Pulse expose the route through default sink
// properties; a canonical BlueZ sink name is a fallback for older servers.
// Radio state and non-default sinks do not determine the audio route.
fn bluetooth_sink(bus: Option<&str>, api: Option<&str>, name: Option<&str>) -> bool {
    matches!(bus, Some("bluetooth"))
        || matches!(api, Some("bluez5" | "bluez"))
        || name.is_some_and(|name| {
            name.starts_with("bluez_output.") || name.starts_with("bluez_sink.")
        })
}

// Change the loudest channel by 5 percentage points, preserving the channel
// proportions. Do not amplify beyond normal volume or lower an already
// amplified output when the user presses Raise.
fn adjusted(mut channels: ChannelVolumes, control: Control) -> Option<ChannelVolumes> {
    let step = PulseVolume((PulseVolume::NORMAL.0 + 10) / 20);
    match control {
        Control::Raise if channels.max().0 < PulseVolume::NORMAL.0 => {
            channels.inc_clamp(step, PulseVolume::NORMAL)?;
        }
        Control::Lower if channels.max().0 > 0 => {
            channels.decrease(step)?;
        }
        _ => return None,
    }
    Some(channels)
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
fn connected(
    socket: &str,
    commands: &UnixDatagram,
    publish: &mut impl FnMut(Option<Volume>) -> bool,
) -> bool {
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

    // Discard requests left over from a previous audio server connection.
    let mut byte = [0u8; 1];
    while commands.recv(&mut byte).is_ok() {}
    let ready = Rc::new(Cell::new(false));
    let awakened = ready.clone();
    let Some(mut command_event) = mainloop.new_io_event(
        commands.as_raw_fd(),
        IoFlags::INPUT,
        Box::new(move |mut event, _, _| {
            awakened.set(true);
            // Keep this fd disabled during the in-flight audio query. Re-arm
            // when all pending key presses have been consumed.
            event.enable(IoFlags::empty());
        }),
    ) else {
        return true;
    };

    loop {
        let control = if ready.get() {
            match commands.recv(&mut byte) {
                Ok(1) => Control::decode(byte[0]),
                Ok(_) => None,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    ready.set(false);
                    command_event.enable(IoFlags::INPUT);
                    None
                }
                Err(_) => return true,
            }
        } else {
            None
        };
        if !dirty.replace(false) && control.is_none() {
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
                ListResult::Item(info) => result.set(Some(Sink {
                    index: info.index,
                    channels: info.volume,
                    muted: info.mute,
                    bluetooth: bluetooth_sink(
                        info.proplist.get_str("device.bus").as_deref(),
                        info.proplist.get_str("device.api").as_deref(),
                        info.name.as_deref(),
                    ),
                })),
                ListResult::Error => result.set(None),
                ListResult::End => {}
            });
        if !finish(&mut mainloop, &context, operation) {
            return true;
        }
        let sink = snapshot.get();
        if !publish(sink.map(Sink::status)) {
            return false;
        }
        if let (Some(sink), Some(control)) = (sink, control) {
            // Read the fresh default sink for every press. Apply by index to
            // that sink, and wait for completion before the next press, so
            // rapidly repeated presses do not overwrite one another.
            let mut introspector = context.introspect();
            let operation = match control {
                Control::ToggleMute => {
                    introspector.set_sink_mute_by_index(sink.index, !sink.muted, None)
                }
                _ => {
                    let Some(channels) = adjusted(sink.channels, control) else {
                        continue;
                    };
                    introspector.set_sink_volume_by_index(sink.index, &channels, None)
                }
            };
            if !finish(&mut mainloop, &context, operation) {
                return true;
            }
            dirty.set(true);
        }
    }
}

/// Watch only the normal local per-user socket. If the audio server is started
/// by the session startup script, or restarted later, wait on directory
/// notifications rather than periodically attempting to connect. No daemon is
/// started by viwm. The worker lives for the native process's lifetime.
fn monitor(
    runtime: &Path,
    commands: &UnixDatagram,
    mut publish: impl FnMut(Option<Volume>) -> bool,
) -> io::Result<()> {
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
            if !connected(&socket, commands, &mut changed) || !changed(None) {
                return Ok(());
            }
            // A newly bound socket may not yet be listening. Allow one short
            // settle/reconnect attempt, not an idle retry timer.
            thread::sleep(Duration::from_millis(150));
            if !connected(&socket, commands, &mut changed) || !changed(None) {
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

pub(crate) fn watch(handle: &LoopHandle<'static, ViWm>, state: &mut ViWm) -> io::Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is unset"))?;
    let (control, commands) = controls()?;
    let (tx, rx) = channel();
    let receiver = handle
        .insert_source(rx, |event, _, state| match event {
            Event::Msg(value) => state.volume = value,
            Event::Closed => {
                state.volume = None;
                state.audio_control = None;
            }
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    if let Err(error) = thread::Builder::new()
        .name("viwm-volume".into())
        .spawn(move || {
            if let Err(error) = monitor(Path::new(&runtime), &commands, |value| {
                tx.send(value).is_ok()
            }) {
                eprintln!("Audio status unavailable: {error}");
            }
        })
    {
        handle.remove(receiver);
        return Err(error);
    }
    state.audio_control = Some(control);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_percent_rounds_without_overflow_and_distinguishes_mute() {
        let normal = PulseVolume::NORMAL.0;
        assert_eq!(Volume::from_pulse(normal / 2, false, false).label(), "50%");
        assert_eq!(
            Volume::from_pulse(normal * 3 / 2, false, false).label(),
            "150%"
        );
        assert!(Volume::from_pulse(normal, true, false).is_muted());
        assert!(!Volume::from_pulse(0, false, false).is_muted());
        assert!(!Volume::from_pulse(normal, false, false).is_muted());
        assert_eq!(Volume::from_pulse(u32::MAX, false, false).label(), "999+%");
    }

    #[test]
    fn bluetooth_route_uses_default_sink_properties_and_canonical_names_only() {
        for (bus, api, name) in [
            (Some("bluetooth"), None, Some("arbitrary")),
            (None, Some("bluez5"), Some("arbitrary")),
            (None, Some("bluez"), None),
            (None, None, Some("bluez_output.01_23_45_67_89_AB.1")),
            (None, None, Some("bluez_sink.01_23_45_67_89_AB.a2dp_sink")),
        ] {
            assert!(bluetooth_sink(bus, api, name));
        }
        for (bus, api, name) in [
            (None, None, None),
            (Some("usb"), Some("alsa"), Some("alsa_output.usb-device")),
            (Some("pci"), Some("alsa"), Some("alsa_output.pci-device")),
            (None, None, Some("bluetooth-speaker")),
            (None, Some("unknown"), Some("bluezish")),
        ] {
            assert!(!bluetooth_sink(bus, api, name));
        }
        for muted in [false, true] {
            let speaker = Volume::from_pulse(PulseVolume::NORMAL.0, muted, false);
            let headphone = Volume::from_pulse(PulseVolume::NORMAL.0, muted, true);
            assert_ne!(speaker, headphone);
            assert!(!speaker.is_bluetooth());
            assert!(headphone.is_bluetooth());
            assert_eq!(speaker.label(), headphone.label());
            assert_eq!(speaker.is_muted(), headphone.is_muted());
        }
    }

    #[test]
    fn control_clamps_without_destroying_channel_balance_or_raising_amplified_output() {
        let mut channels = ChannelVolumes::default();
        channels.set(2, PulseVolume(PulseVolume::NORMAL.0 / 2));
        channels.get_mut()[1] = PulseVolume(PulseVolume::NORMAL.0 / 4);
        let raised = adjusted(channels, Control::Raise).unwrap();
        assert_eq!(
            raised.max().0,
            PulseVolume::NORMAL.0 / 2 + (PulseVolume::NORMAL.0 + 10) / 20
        );
        assert!((raised.get()[0].0 as i64 - 2 * raised.get()[1].0 as i64).abs() <= 1);
        channels.set(2, PulseVolume(PulseVolume::NORMAL.0 * 2));
        assert!(adjusted(channels, Control::Raise).is_none());
        assert!(adjusted(channels, Control::Lower).unwrap().max().0 < channels.max().0);
        channels.set(2, PulseVolume(PulseVolume::NORMAL.0 - 1));
        assert_eq!(
            adjusted(channels, Control::Raise).unwrap().max(),
            PulseVolume::NORMAL
        );
        channels.set(2, PulseVolume(1));
        assert_eq!(
            adjusted(channels, Control::Lower).unwrap().max(),
            PulseVolume::MUTED
        );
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
        let (control, commands) = controls().unwrap();
        let root = runtime.clone();
        // Start before the pulse directory exists, like an async startup script.
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            monitor(&root, &commands, |value| {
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
                bluetooth: false,
            }),
        );
        pactl(&runtime, &["set-default-sink", "viwm_first"]);
        pactl(&runtime, &["set-sink-volume", "viwm_first", "35%"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 35,
                muted: false,
                bluetooth: false,
            }),
        );
        pactl(&runtime, &["set-sink-mute", "viwm_first", "1"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 35,
                muted: true,
                bluetooth: false,
            }),
        );
        // The same transport used by media-key presses, including repeated
        // commands, must affect the actual server and not only the label.
        control.send(Control::ToggleMute).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 35,
                muted: false,
                bluetooth: false,
            }),
        );
        control.send(Control::Raise).unwrap();
        control.send(Control::Raise).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 45,
                muted: false,
                bluetooth: false,
            }),
        );
        control.send(Control::Lower).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: false,
            }),
        );
        pactl(&runtime, &["set-sink-volume", "viwm_second", "70%"]);
        pactl(&runtime, &["set-default-sink", "viwm_second"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 70,
                muted: false,
                bluetooth: false,
            }),
        );
        control.send(Control::Lower).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 65,
                muted: false,
                bluetooth: false,
            }),
        );
        // Commands target the new default, not the first sink.
        pactl(&runtime, &["set-default-sink", "viwm_first"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: false,
            }),
        );
        // A Bluetooth default output can be represented by a null sink with
        // the same device.bus property as a real BlueZ-backed audio sink.
        let module = Command::new("pactl")
            .arg(format!(
                "--server=unix:{}",
                runtime.join("pulse/native").display()
            ))
            .args([
                "load-module",
                "module-null-sink",
                "sink_name=viwm_bt",
                "sink_properties=device.bus=bluetooth",
            ])
            .output()
            .unwrap();
        assert!(module.status.success(), "{:?}", module.stderr);
        let module = String::from_utf8(module.stdout).unwrap();
        pactl(&runtime, &["set-sink-volume", "viwm_bt", "40%"]);
        // Non-default Bluetooth sink changes must not publish a route change.
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(200)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        pactl(&runtime, &["set-default-sink", "viwm_bt"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: true,
            }),
        );

        // A new client starting while Bluetooth is already default gets the
        // correct route in its first snapshot.
        let (_, initial_commands) = controls().unwrap();
        let socket = format!("unix:{}", runtime.join("pulse/native").display());
        let mut first = None;
        assert!(!connected(&socket, &initial_commands, &mut |value| {
            first = value;
            false
        }));
        assert_eq!(
            first,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: true
            })
        );

        control.send(Control::ToggleMute).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: true,
                bluetooth: true,
            }),
        );
        pactl(&runtime, &["set-sink-mute", "viwm_first", "1"]);
        pactl(&runtime, &["set-default-sink", "viwm_first"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: true,
                bluetooth: false,
            }),
        );
        pactl(&runtime, &["set-default-sink", "viwm_bt"]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: true,
                bluetooth: true,
            }),
        );
        control.send(Control::ToggleMute).unwrap();
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: true,
            }),
        );
        // Both possible fallback sinks are set to the same value, so a
        // route-only disconnect must still publish the new speaker icon.
        pactl(&runtime, &["set-sink-mute", "viwm_first", "0"]);
        pactl(&runtime, &["set-sink-volume", "viwm_second", "40%"]);
        pactl(&runtime, &["set-sink-mute", "viwm_second", "0"]);
        pactl(&runtime, &["unload-module", module.trim()]);
        wait_for(
            &rx,
            Some(Volume {
                percent: 40,
                muted: false,
                bluetooth: false,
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
                bluetooth: false,
            }),
        );
        stop.store(true, Ordering::Relaxed);
        drop(server);
        wait_for(&rx, None);
        worker.join().unwrap();
        fs::remove_dir_all(runtime).unwrap();
    }
}
