//! Bluetooth radio block status from Linux rfkill, not pairing or BlueZ state.
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

use smithay::reexports::calloop::{generic::Generic, Interest, LoopHandle, Mode, PostAction};
use udev::{Enumerator, EventType, MonitorBuilder};

use crate::ViWm;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Bluetooth {
    Unblocked,
    Blocked,
}

#[derive(Default)]
struct Radios(BTreeMap<PathBuf, Bluetooth>);

impl Radios {
    // RFKILL_STATE is the kernel's combined legacy state: 0 is soft-blocked,
    // 1 is unblocked and 2 is hard-blocked. We only need the combined status.
    fn update(&mut self, path: &Path, kind: Option<&OsStr>, state: Option<&OsStr>) {
        let value = if kind == Some(OsStr::new("bluetooth")) {
            match state.and_then(OsStr::to_str).map(str::trim) {
                Some("1") => Some(Bluetooth::Unblocked),
                Some("0" | "2") => Some(Bluetooth::Blocked),
                _ => None,
            }
        } else {
            None
        };
        if let Some(value) = value {
            self.0.insert(path.to_owned(), value);
        } else {
            self.0.remove(path);
        }
    }

    fn status(&self) -> Option<Bluetooth> {
        if self.0.values().any(|value| *value == Bluetooth::Unblocked) {
            Some(Bluetooth::Unblocked)
        } else if self.0.is_empty() {
            None
        } else {
            Some(Bluetooth::Blocked)
        }
    }
}

pub(crate) fn watch(handle: &LoopHandle<'static, ViWm>, state: &mut ViWm) -> io::Result<()> {
    // Subscribe before the initial read so concurrent device changes are queued.
    // Subsequent updates use properties included in kernel rfkill uevents;
    // there are no subprocesses, sysfs reads in the event loop or idle timers.
    let monitor = MonitorBuilder::new()?.match_subsystem("rfkill")?.listen()?;
    let mut scan = Enumerator::new()?;
    scan.match_subsystem("rfkill")?;
    let mut radios = Radios::default();
    for device in scan.scan_devices()? {
        radios.update(
            device.syspath(),
            device.attribute_value("type"),
            device.attribute_value("state"),
        );
    }
    let initial = radios.status();
    handle
        .insert_source(
            Generic::new(monitor, Interest::READ, Mode::Level),
            move |_, socket, state| {
                // A bounded, level-triggered drain allows the compositor to process
                // other input even during a burst of hotplug notifications.
                for event in socket.iter().take(32) {
                    match event.event_type() {
                        EventType::Add | EventType::Change => radios.update(
                            event.syspath(),
                            event.property_value("RFKILL_TYPE"),
                            event.property_value("RFKILL_STATE"),
                        ),
                        EventType::Remove => {
                            radios.0.remove(event.syspath());
                        }
                        _ => {}
                    }
                }
                state.bluetooth = radios.status();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    state.bluetooth = initial;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Bluetooth, Radios};
    use std::{ffi::OsStr, path::Path};

    fn event(radios: &mut Radios, path: &str, kind: &str, state: &str) {
        radios.update(
            Path::new(path),
            Some(OsStr::new(kind)),
            Some(OsStr::new(state)),
        );
    }

    #[test]
    fn radio_state_tracks_soft_hard_block_multiple_radios_and_removal() {
        let mut radios = Radios::default();
        event(&mut radios, "/wlan", "wlan", "1");
        assert_eq!(radios.status(), None);
        event(&mut radios, "/bt0", "bluetooth", "0");
        assert_eq!(radios.status(), Some(Bluetooth::Blocked));
        event(&mut radios, "/bt0", "bluetooth", "1");
        assert_eq!(radios.status(), Some(Bluetooth::Unblocked));
        event(&mut radios, "/bt1", "bluetooth", "2");
        assert_eq!(radios.status(), Some(Bluetooth::Unblocked));
        event(&mut radios, "/bt0", "bluetooth", "2");
        assert_eq!(radios.status(), Some(Bluetooth::Blocked));
        radios.0.remove(Path::new("/bt0"));
        assert_eq!(radios.status(), Some(Bluetooth::Blocked));
        radios.0.remove(Path::new("/bt1"));
        assert_eq!(radios.status(), None);
    }

    #[test]
    fn malformed_or_non_bluetooth_update_does_not_leave_stale_state() {
        let mut radios = Radios::default();
        event(&mut radios, "/bt0", "bluetooth", "1");
        event(&mut radios, "/bt0", "bluetooth", "invalid");
        assert_eq!(radios.status(), None);
        event(&mut radios, "/bt0", "bluetooth", "1");
        event(&mut radios, "/bt0", "wlan", "1");
        assert_eq!(radios.status(), None);
    }
}
