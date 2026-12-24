use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
    thread,
    time::Duration,
};

use smithay::reexports::calloop::{
    channel::{self, Event as ChannelEvent, Sender},
    generic::Generic,
    Interest, LoopHandle, Mode, PostAction,
};
use udev::{Enumerator, EventType, MonitorBuilder};

use crate::ViWm;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Battery {
    percent: u8,
    charging: bool,
}

impl Battery {
    pub(crate) fn parse(
        kind: &str,
        scope: &str,
        present: &str,
        capacity: &str,
        status: &str,
    ) -> Option<Self> {
        if kind != "Battery" || scope == "Device" || present == "0" {
            return None;
        }
        let percent = capacity.parse::<u8>().ok().filter(|n| *n <= 100)?;
        Some(Self {
            percent,
            charging: status == "Charging",
        })
    }

    pub(crate) fn percent(self) -> u8 {
        self.percent
    }

    pub(crate) fn is_charging(self) -> bool {
        self.charging
    }
}

// Read the live kernel attributes rather than falling back to udev's
// persisted event properties, which may predate the compositor startup.
fn battery_at(path: &Path) -> Option<Battery> {
    let field = |attr: &str| {
        fs::read_to_string(path.join(attr))
            .map(|value| value.trim().to_owned())
            .unwrap_or_default()
    };
    Battery::parse(
        &field("type"),
        &field("scope"),
        &field("present"),
        &field("capacity"),
        &field("status"),
    )
}

fn snapshot() -> io::Result<Option<Battery>> {
    let mut scan = Enumerator::new()?;
    scan.match_subsystem("power_supply")?;
    let mut first: Option<(PathBuf, Battery)> = None;
    for device in scan.scan_devices()? {
        let value = battery_at(device.syspath());
        if let Some(value) = value {
            let path = device.syspath();
            if first
                .as_ref()
                .is_none_or(|(current, _)| path < current.as_path())
            {
                first = Some((path.to_owned(), value));
            }
        }
    }
    Ok(first.map(|(_, value)| value))
}

const DRIVER_SETTLE: Duration = Duration::from_secs(2);

struct Observation {
    generation: u64,
    value: io::Result<Option<Battery>>,
    last: bool,
}

#[derive(Default)]
struct Refresh {
    generation: Arc<AtomicU64>,
    running: bool,
}

impl Refresh {
    fn notify(&self) {
        self.generation.fetch_add(1, Relaxed);
    }

    fn current(&self, generation: u64) -> bool {
        self.generation.load(Relaxed) == generation
    }

    fn begin(&mut self) -> Option<Arc<AtomicU64>> {
        if self.running {
            return None;
        }
        self.running = true;
        Some(self.generation.clone())
    }

    fn complete(&mut self, observation: &Observation) -> bool {
        if observation.last {
            self.running = false;
            return !self.current(observation.generation);
        }
        false
    }

    fn start(&mut self, tx: &Sender<Observation>) {
        let Some(generation) = self.begin() else {
            return;
        };
        let tx = tx.clone();
        if let Err(error) = thread::Builder::new()
            .name("viwm-power".into())
            .spawn(move || {
                read_event_window(&generation, snapshot, thread::sleep, |sample| {
                    tx.send(sample).is_ok()
                });
            })
        {
            self.running = false;
            eprintln!("Could not refresh battery status: {error}");
        }
    }
}

fn read_event_window(
    generation: &AtomicU64,
    mut read: impl FnMut() -> io::Result<Option<Battery>>,
    wait: impl FnOnce(Duration),
    mut emit: impl FnMut(Observation) -> bool,
) {
    let mut report = |last| {
        let generation = generation.load(Relaxed);
        emit(Observation {
            generation,
            value: read(),
            last,
        })
    };
    if report(false) {
        wait(DRIVER_SETTLE);
        report(true);
    }
}

/// Use events as invalidations, not as the source of charge status. An AC
/// event can precede the driver updating battery attributes, or arrive without
/// a battery change event. A short-lived worker reads without blocking
/// calloop, with just one follow-up read and no worker or timer while idle.
pub(crate) fn watch(handle: &LoopHandle<'_, ViWm>) -> io::Result<()> {
    let monitor = MonitorBuilder::new()?
        .match_subsystem("power_supply")?
        .listen()?;
    let refresh = Rc::new(RefCell::new(Refresh::default()));
    let (tx, rx) = channel::channel::<Observation>();
    let completion = refresh.clone();
    let completion_tx = tx.clone();
    handle
        .insert_source(rx, move |event, _, state| {
            let ChannelEvent::Msg(observation) = event else {
                return;
            };
            let mut refresh = completion.borrow_mut();
            if refresh.current(observation.generation) {
                if let Ok(value) = observation.value.as_ref() {
                    state.battery = *value;
                }
            }
            if refresh.complete(&observation) {
                refresh.start(&completion_tx);
            }
        })
        .map_err(|error| io::Error::other(error.error))?;
    let event_refresh = refresh.clone();
    let event_tx = tx.clone();
    handle
        .insert_source(
            Generic::new(monitor, Interest::READ, Mode::Level),
            move |_, socket, _| {
                let mut changed = false;
                for event in socket.iter() {
                    changed |= matches!(
                        event.event_type(),
                        EventType::Add | EventType::Change | EventType::Remove
                    );
                }
                if changed {
                    let mut refresh = event_refresh.borrow_mut();
                    refresh.notify();
                    refresh.start(&event_tx);
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| io::Error::other(error.error))?;
    // Startup is also an invalidation: a driver may report a stale status
    // initially and never emit another event until the AC cable changes.
    // The same bounded immediate + settled worker handles startup and events.
    refresh.borrow_mut().start(&tx);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{battery_at, read_event_window, Battery, Observation, Refresh, DRIVER_SETTLE};

    #[test]
    fn valid_system_battery_is_not_confused_with_ac_or_peripherals() {
        let charging = Battery::parse("Battery", "System", "1", "100", "Charging").unwrap();
        assert_eq!(charging.percent(), 100);
        assert!(charging.is_charging());
        let discharging = Battery::parse("Battery", "", "1", "7", "Discharging").unwrap();
        assert_eq!(discharging.percent(), 7);
        assert!(!discharging.is_charging());
        for (kind, scope, present, percent) in [
            ("Mains", "", "", "42"),
            ("Battery", "Device", "1", "40"),
            ("Battery", "System", "0", "42"),
            ("Battery", "", "", "101"),
            ("Battery", "", "", ""),
        ] {
            assert!(Battery::parse(kind, scope, present, percent, "").is_none());
        }
    }

    #[test]
    fn ac_event_gets_one_settled_read_even_without_another_battery_event() {
        let refresh = Refresh::default();
        refresh.notify();
        let before = Battery::parse("Battery", "System", "1", "40", "Discharging");
        let after = Battery::parse("Battery", "System", "1", "40", "Charging");
        let mut readings = [before, after].into_iter();
        let mut observed = Vec::new();
        let mut delay_calls = 0;
        read_event_window(
            &refresh.generation,
            || Ok(readings.next().unwrap()),
            |delay| {
                assert_eq!(delay, DRIVER_SETTLE);
                delay_calls += 1;
            },
            |sample| {
                observed.push((sample.value.unwrap(), sample.last));
                true
            },
        );
        assert_eq!(delay_calls, 1);
        assert_eq!(observed, [(before, false), (after, true)]);
    }

    #[test]
    fn startup_reads_live_attributes_twice_without_waiting_for_a_udev_event() {
        let path = std::env::temp_dir().join(format!("viwm-power-startup-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        for (key, value) in [
            ("type", "Battery\n"),
            ("scope", "System\n"),
            ("present", "1\n"),
            ("capacity", "40\n"),
            ("status", "Discharging\n"),
        ] {
            std::fs::write(path.join(key), value).unwrap();
        }
        let mut refresh = Refresh::default();
        // Production watch() begins an initial generation, without notify().
        let generation = refresh.begin().unwrap();
        let mut observed = Vec::new();
        read_event_window(
            &generation,
            || Ok(battery_at(&path)),
            |_| std::fs::write(path.join("status"), "Charging\n").unwrap(),
            |sample| {
                observed.push(sample);
                true
            },
        );
        std::fs::remove_dir_all(path).unwrap();
        assert_eq!(observed.len(), 2);
        assert!(!observed[0].value.as_ref().unwrap().unwrap().is_charging());
        assert!(observed[1].value.as_ref().unwrap().unwrap().is_charging());
        assert!(!refresh.complete(&observed[1]));
        assert!(!refresh.running);
    }

    #[test]
    fn newer_events_supersede_old_reads_without_running_parallel_workers() {
        let mut refresh = Refresh::default();
        refresh.notify();
        assert!(refresh.begin().is_some());
        refresh.notify();
        assert!(refresh.begin().is_none());
        let obsolete = Observation {
            generation: 1,
            value: Ok(None),
            last: true,
        };
        assert!(!refresh.current(obsolete.generation));
        assert!(refresh.complete(&obsolete));
        assert!(refresh.begin().is_some());
        let current = Observation {
            generation: 2,
            value: Ok(None),
            last: true,
        };
        assert!(refresh.current(current.generation));
        assert!(!refresh.complete(&current));
        assert!(!refresh.running);
    }
}
