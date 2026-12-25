use std::{
    cell::{OnceCell, RefCell},
    ffi::OsStr,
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
    status: ChargeStatus,
    external_power: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChargeStatus {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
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
            external_power: false,
            status: match status {
                "Charging" => ChargeStatus::Charging,
                "Discharging" => ChargeStatus::Discharging,
                "Full" => ChargeStatus::Full,
                "Not charging" => ChargeStatus::NotCharging,
                _ => ChargeStatus::Unknown,
            },
        })
    }

    pub(crate) fn percent(self) -> u8 {
        self.percent
    }

    pub(crate) fn is_charging(self) -> bool {
        self.status == ChargeStatus::Charging
    }

    // The lightning pictogram also indicates external power. Keep the
    // actual battery status separate (charge limits can stop charging).
    pub(crate) fn show_power_icon(self) -> bool {
        self.is_charging() || self.external_power
    }

    pub(crate) fn external_power(self) -> bool {
        self.external_power
    }

    pub(crate) fn with_external_power(mut self, external_power: bool) -> Self {
        self.external_power = external_power;
        self
    }

    pub(crate) fn status_label(self) -> &'static str {
        match self.status {
            ChargeStatus::Charging => "charging",
            ChargeStatus::Discharging => "discharging",
            ChargeStatus::Full => "full",
            ChargeStatus::NotCharging => "not charging",
            ChargeStatus::Unknown => "unknown",
        }
    }
}

// Prefer the live sysfs attributes. Some drivers expose values in the
// kernel uevent or udev properties even when an individual attribute is
// absent/unreadable. Keep the pre-regression udev fallback, but do not let
// cached events override an explicit live status (e.g. Discharging or Full).
#[derive(Default)]
struct Supply {
    battery: Option<Battery>,
    external_power: bool,
}

fn read_supply(
    path: &Path,
    attribute: impl Fn(&str) -> Option<String>,
    property: impl Fn(&str) -> Option<String>,
) -> Supply {
    // Reading a uevent may ask the driver for every power property. Only
    // do it if a needed field is unavailable, and at most once per scan.
    let uevent = OnceCell::<String>::new();
    let field = |attr: &str, key: &str| {
        let direct = attribute(attr).filter(|value| !value.is_empty());
        if direct
            .as_ref()
            .is_some_and(|value| key != "POWER_SUPPLY_STATUS" || value != "Unknown")
        {
            return direct.unwrap();
        }
        let live = uevent
            .get_or_init(|| fs::read_to_string(path.join("uevent")).unwrap_or_default())
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name == key && !value.trim().is_empty()).then(|| value.trim().to_owned())
            });
        // Unknown is not an affirmative status; the fresh kernel uevent
        // may have a more recent reading. Do not use a cached Charging
        // value if either live source explicitly reports another state.
        live.or(direct)
            .or_else(|| property(key))
            .unwrap_or_default()
    };
    let kind = field("type", "POWER_SUPPLY_TYPE");
    if kind == "Battery" {
        return Supply {
            battery: Battery::parse(
                &kind,
                &field("scope", "POWER_SUPPLY_SCOPE"),
                &field("present", "POWER_SUPPLY_PRESENT"),
                &field("capacity", "POWER_SUPPLY_CAPACITY"),
                &field("status", "POWER_SUPPLY_STATUS"),
            ),
            ..Supply::default()
        };
    }
    // AC is independent from BAT0/status. USB-C source supplies often
    // report the direction as Charging/Discharging; never treat an output
    // port or peripheral battery as charging the host.
    let external_power = (kind == "Mains" || kind.starts_with("USB") || kind == "Wireless")
        && field("scope", "POWER_SUPPLY_SCOPE") != "Device"
        && matches!(field("online", "POWER_SUPPLY_ONLINE").as_str(), "1" | "2")
        && field("status", "POWER_SUPPLY_STATUS") != "Discharging";
    Supply {
        external_power,
        ..Supply::default()
    }
}

#[derive(Default)]
struct PowerSnapshot {
    first: Option<(PathBuf, Battery)>,
    external_power: bool,
}

impl PowerSnapshot {
    fn observe(&mut self, path: &Path, supply: Supply) {
        self.external_power |= supply.external_power;
        if let Some(value) = supply.battery {
            if self
                .first
                .as_ref()
                .is_none_or(|(current, _)| path < current.as_path())
            {
                self.first = Some((path.to_owned(), value));
            }
        }
    }

    fn battery(self) -> Option<Battery> {
        // AC-only systems still have no battery widget.
        self.first
            .map(|(_, value)| value.with_external_power(self.external_power))
    }
}

fn text(value: Option<&OsStr>) -> Option<String> {
    value?
        .to_str()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn snapshot() -> io::Result<Option<Battery>> {
    let mut scan = Enumerator::new()?;
    scan.match_subsystem("power_supply")?;
    let mut result = PowerSnapshot::default();
    for device in scan.scan_devices()? {
        // Use the original udev attribute reader that handled real AC
        // transitions before #119; retain fresh uevent and property fallbacks.
        let path = device.syspath();
        let value = read_supply(
            path,
            |attr| text(device.attribute_value(attr)),
            |key| text(device.property_value(key)),
        );
        result.observe(path, value);
    }
    Ok(result.battery())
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
    // Both observations belong to the same refresh window. If an AC event
    // arrives near its end, complete() starts a full new window rather than
    // treating the pre-settle sample as the latest settled reading.
    let generation = generation.load(Relaxed);
    let mut report = |last| {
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
    use super::{
        read_event_window, read_supply, Battery, Observation, PowerSnapshot, Refresh, DRIVER_SETTLE,
    };

    fn battery_at(
        path: &std::path::Path,
        property: impl Fn(&str) -> Option<String>,
    ) -> Option<Battery> {
        read_supply(
            path,
            |attr| {
                std::fs::read_to_string(path.join(attr))
                    .ok()
                    .map(|value| value.trim().to_owned())
            },
            property,
        )
        .battery
    }

    #[test]
    fn valid_system_battery_is_not_confused_with_ac_or_peripherals() {
        let charging = Battery::parse("Battery", "System", "1", "100", "Charging").unwrap();
        assert_eq!(charging.percent(), 100);
        assert!(charging.is_charging());
        let discharging = Battery::parse("Battery", "", "1", "7", "Discharging").unwrap();
        assert_eq!(discharging.percent(), 7);
        assert!(!discharging.is_charging());
        assert_eq!(discharging.status_label(), "discharging");
        for (raw, label) in [
            ("Full", "full"),
            ("Not charging", "not charging"),
            ("Unknown", "unknown"),
            ("", "unknown"),
        ] {
            let battery = Battery::parse("Battery", "System", "1", "40", raw).unwrap();
            assert!(!battery.is_charging());
            assert_eq!(battery.status_label(), label);
        }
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
            || Ok(battery_at(&path, |_| None)),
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
    fn missing_status_attributes_fall_back_but_live_status_wins() {
        let path = std::env::temp_dir().join(format!("viwm-power-fallback-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        for (key, value) in [
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("capacity", "40\n"),
        ] {
            std::fs::write(path.join(key), value).unwrap();
        }
        let property = |key: &str| (key == "POWER_SUPPLY_STATUS").then(|| "Charging".to_owned());
        // Some devices have status in udev but not the individual file.
        assert!(battery_at(&path, property).unwrap().is_charging());
        std::fs::write(path.join("uevent"), "POWER_SUPPLY_STATUS=Charging\n").unwrap();
        assert!(battery_at(&path, |_| None).unwrap().is_charging());
        // Explicit live state must not be overridden by stale Charging.
        for value in ["Discharging", "Full", "Not charging"] {
            std::fs::write(path.join("status"), value).unwrap();
            assert!(!battery_at(&path, property).unwrap().is_charging());
        }
        std::fs::write(path.join("status"), "Unknown").unwrap();
        assert!(battery_at(&path, property).unwrap().is_charging());
        std::fs::write(path.join("uevent"), "POWER_SUPPLY_STATUS=Unknown\n").unwrap();
        assert!(!battery_at(&path, property).unwrap().is_charging());
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn mains_and_incoming_usb_power_are_independent_of_battery_charge_status() {
        use std::path::Path;
        fn device(path: &str, fields: &[(&str, &str)]) -> super::Supply {
            read_supply(
                Path::new(path),
                |key| {
                    fields
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, value)| (*value).to_owned())
                },
                |_| None,
            )
        }
        let fixture = |plugged: bool, battery_present: bool| {
            let mut result = PowerSnapshot::default();
            let online = if plugged { "1" } else { "0" };
            for (path, fields) in [
                ("/AC", vec![("type", "Mains"), ("online", online)]),
                (
                    "/BAT0",
                    vec![
                        ("type", "Battery"),
                        ("present", if battery_present { "1" } else { "0" }),
                        ("capacity", "80"),
                        (
                            "status",
                            if plugged {
                                "Not charging"
                            } else {
                                "Discharging"
                            },
                        ),
                    ],
                ),
                (
                    "/USB1",
                    vec![("type", "USB"), ("online", "0"), ("status", "Discharging")],
                ),
                (
                    "/USB2",
                    vec![
                        ("type", "USB"),
                        ("online", online),
                        ("status", if plugged { "Charging" } else { "Discharging" }),
                    ],
                ),
                (
                    "/mouse",
                    vec![
                        ("type", "Battery"),
                        ("scope", "Device"),
                        ("capacity", "100"),
                        ("status", "Charging"),
                    ],
                ),
            ] {
                result.observe(Path::new(path), device(path, &fields));
            }
            result.battery()
        };
        // The reported X-series fixture: BAT0=Not charging, AC=1,
        // UCSI incoming USB=Charging, outgoing USB=Discharging.
        let plugged = fixture(true, true).unwrap();
        assert_eq!(plugged.status_label(), "not charging");
        assert!(!plugged.is_charging());
        assert!(plugged.external_power());
        assert!(plugged.show_power_icon());
        let unplugged = fixture(false, true).unwrap();
        assert!(!unplugged.show_power_icon());
        assert_eq!(unplugged.status_label(), "discharging");
        assert!(fixture(true, false).is_none());
        // An outgoing USB port can be online but does not supply the host.
        let outgoing = device(
            "/USB",
            &[("type", "USB"), ("online", "1"), ("status", "Discharging")],
        );
        assert!(!outgoing.external_power);
        let incoming = device(
            "/USB",
            &[("type", "USB"), ("online", "1"), ("status", "Charging")],
        );
        assert!(incoming.external_power);
    }

    #[test]
    fn event_during_settle_reopens_a_complete_refresh_window() {
        let mut refresh = Refresh::default();
        let generation = refresh.begin().unwrap();
        let mut observed = Vec::new();
        read_event_window(
            &generation,
            || Ok(None),
            |_| {
                generation.fetch_add(1, super::Relaxed);
            },
            |sample| {
                observed.push(sample);
                true
            },
        );
        // The event occurred during the startup window, so neither sample
        // can claim to represent a settled reading after that event.
        assert_eq!(observed[0].generation, observed[1].generation);
        assert!(!refresh.current(observed[1].generation));
        assert!(refresh.complete(&observed[1]));
        assert!(refresh.begin().is_some());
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
