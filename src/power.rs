use std::{collections::BTreeMap, ffi::OsStr, io, path::PathBuf};

use smithay::reexports::calloop::{generic::Generic, Interest, LoopHandle, Mode, PostAction};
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

fn battery(get: impl Fn(&str, &str) -> Option<String>) -> Option<Battery> {
    let field = |prop, attr| get(prop, attr).unwrap_or_default();
    Battery::parse(
        &field("POWER_SUPPLY_TYPE", "type"),
        &field("POWER_SUPPLY_SCOPE", "scope"),
        &field("POWER_SUPPLY_PRESENT", "present"),
        &field("POWER_SUPPLY_CAPACITY", "capacity"),
        &field("POWER_SUPPLY_STATUS", "status"),
    )
}

fn text(value: Option<&OsStr>) -> Option<String> {
    value?.to_str().map(|value| value.trim().to_owned())
}

fn update(batteries: &mut BTreeMap<PathBuf, Battery>, path: PathBuf, value: Option<Battery>) {
    if let Some(value) = value {
        batteries.insert(path, value);
    } else {
        batteries.remove(&path);
    }
}

/// The initial sysfs read happens before dispatch. Subsequent updates use only
/// the properties already carried on the non-blocking udev socket.
pub(crate) fn watch(handle: &LoopHandle<'_, ViWm>, state: &mut ViWm) -> io::Result<()> {
    let monitor = MonitorBuilder::new()?
        .match_subsystem("power_supply")?
        .listen()?;
    let mut scan = Enumerator::new()?;
    scan.match_subsystem("power_supply")?;
    let mut batteries = BTreeMap::new();
    for device in scan.scan_devices()? {
        let value = battery(|prop, attr| {
            text(device.attribute_value(attr)).or_else(|| text(device.property_value(prop)))
        });
        update(&mut batteries, device.syspath().to_owned(), value);
    }
    let initial = batteries.values().next().copied();
    handle
        .insert_source(
            Generic::new(monitor, Interest::READ, Mode::Level),
            move |_, socket, state| {
                for event in socket.iter() {
                    let value = match event.event_type() {
                        EventType::Add | EventType::Change => {
                            battery(|prop, _| text(event.property_value(prop)))
                        }
                        EventType::Remove => None,
                        _ => continue,
                    };
                    update(&mut batteries, event.syspath().to_owned(), value);
                }
                state.battery = batteries.values().next().copied();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| io::Error::other(error.error))?;
    state.battery = initial;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{update, Battery};
    use std::{collections::BTreeMap, path::PathBuf};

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
    fn updates_and_removals_do_not_leave_a_stale_battery() {
        let mut state = BTreeMap::new();
        let path = PathBuf::from("/test/BAT1");
        let current = |percent, status| Battery::parse("Battery", "System", "1", percent, status);
        update(&mut state, path.clone(), current("40", "Charging"));
        update(&mut state, path.clone(), current("41", "Discharging"));
        let latest = state.values().next().unwrap();
        assert_eq!(latest.percent(), 41);
        assert!(!latest.is_charging());
        update(&mut state, path, None);
        assert!(state.is_empty());
    }
}
