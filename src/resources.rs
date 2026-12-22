//! Low-frequency, visible-toolbar-only sampling of local Linux resource metrics.
use std::{
    cell::RefCell,
    fs, io,
    path::Path,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use smithay::reexports::calloop::{
    channel::{channel, Event, Sender},
    LoopHandle,
};

use crate::ViWm;

const INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Resources {
    pub(crate) memory_percent: Option<u8>,
    pub(crate) load_hundredths: Option<u32>,
    pub(crate) temperature_c: Option<i16>,
    pub(crate) memory_mib: Option<(u64, u64)>,
    pub(crate) load_5_15: Option<(u32, u32)>,
}

fn memory_reading(text: &str) -> Option<(u8, (u64, u64))> {
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name != key {
                return None;
            }
            value.split_whitespace().next()?.parse::<u64>().ok()
        })
    };
    let total = field("MemTotal")?;
    let available = field("MemAvailable")?;
    if total == 0 || available > total {
        return None;
    }
    let used = total - available;
    let percent = ((used as u128 * 100 + total as u128 / 2) / total as u128) as u8;
    Some((percent, (used / 1024, total / 1024)))
}

fn load_hundredths(text: &str) -> Option<u32> {
    let value: f64 = text.split_whitespace().next()?.parse().ok()?;
    (value.is_finite() && value >= 0.0).then(|| (value * 100.0).round().min(100_000.0) as u32)
}

fn load_readings(text: &str) -> (Option<u32>, Option<(u32, u32)>) {
    let mut loads = text.split_whitespace();
    let one = loads.next().and_then(load_hundredths);
    let others = loads
        .next()
        .and_then(load_hundredths)
        .zip(loads.next().and_then(load_hundredths));
    (one, others)
}

fn temperature(text: &str) -> Option<i16> {
    let value: i32 = text.trim().parse().ok()?;
    (-50_000..=200_000)
        .contains(&value)
        .then(|| (value as f64 / 1000.0).round() as i16)
}

fn cpu_temperature(hwmon: &Path, thermal: &Path) -> Option<i16> {
    let mut hottest = None;
    for entry in fs::read_dir(hwmon).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(name) = fs::read_to_string(path.join("name")) else {
            continue;
        };
        if !matches!(name.trim(), "coretemp" | "k10temp") {
            continue;
        }
        let mut amd_die = None;
        let mut chip_max = None;
        for entry in fs::read_dir(&path).into_iter().flatten().flatten() {
            let filename = entry.file_name();
            let Some(filename) = filename.to_str() else {
                continue;
            };
            let Some(sensor) = filename
                .strip_suffix("_input")
                .filter(|s| s.starts_with("temp"))
            else {
                continue;
            };
            let Some(value) = fs::read_to_string(entry.path())
                .ok()
                .and_then(|s| temperature(&s))
            else {
                continue;
            };
            if name.trim() == "k10temp" {
                let label =
                    fs::read_to_string(path.join(format!("{sensor}_label"))).unwrap_or_default();
                match label.trim() {
                    "Tdie" => {
                        amd_die = Some(value);
                        continue;
                    }
                    "Tctl" => {}
                    _ => continue,
                }
            }
            chip_max = Some(chip_max.map_or(value, |old: i16| old.max(value)));
        }
        if let Some(value) = amd_die.or(chip_max) {
            hottest = Some(hottest.map_or(value, |old: i16| old.max(value)));
        }
    }
    if hottest.is_some() {
        return hottest;
    }
    for entry in fs::read_dir(thermal).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(kind) = fs::read_to_string(path.join("type")) else {
            continue;
        };
        if matches!(kind.trim(), "x86_pkg_temp" | "cpu-thermal" | "cpu_thermal") {
            if let Some(value) = fs::read_to_string(path.join("temp"))
                .ok()
                .and_then(|s| temperature(&s))
            {
                hottest = Some(hottest.map_or(value, |old: i16| old.max(value)));
            }
        }
    }
    hottest
}

fn read() -> Resources {
    let memory = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| memory_reading(&s));
    let load = fs::read_to_string("/proc/loadavg").ok();
    let (load_hundredths, load_5_15) = load_readings(load.as_deref().unwrap_or_default());
    Resources {
        memory_percent: memory.map(|(percent, _)| percent),
        memory_mib: memory.map(|(_, mib)| mib),
        load_hundredths,
        load_5_15,
        temperature_c: cpu_temperature(
            Path::new("/sys/class/hwmon"),
            Path::new("/sys/class/thermal"),
        ),
    }
}

#[derive(Default)]
struct Schedule {
    visible: bool,
    running: bool,
    next: Option<Instant>,
}

impl Schedule {
    fn update(&mut self, now: Instant, visible: bool) -> bool {
        self.visible = visible;
        if !visible {
            self.next = None;
            return false;
        }
        let next = *self.next.get_or_insert(now);
        if !self.running && now >= next {
            self.running = true;
            self.next = Some(now + INTERVAL);
            true
        } else {
            false
        }
    }

    fn deadline(&self) -> Option<Instant> {
        if self.visible && !self.running {
            self.next
        } else {
            None
        }
    }
}

pub(crate) struct Sampler {
    schedule: Rc<RefCell<Schedule>>,
    tx: Sender<Resources>,
}

impl Sampler {
    pub(crate) fn new(handle: &LoopHandle<'static, ViWm>) -> io::Result<Self> {
        let schedule = Rc::new(RefCell::new(Schedule::default()));
        let completion = schedule.clone();
        let (tx, rx) = channel();
        handle
            .insert_source(rx, move |event, _, state| {
                if let Event::Msg(value) = event {
                    let mut schedule = completion.borrow_mut();
                    schedule.running = false;
                    if schedule.visible {
                        state.resources = value;
                    }
                }
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self { schedule, tx })
    }

    /// Called from the native event loop. No wait or filesystem I/O happens
    /// on that loop. A single short-lived thread collects all three metrics;
    /// when hidden there is no recurring timer, thread or subprocess.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        visible: bool,
        state: &mut ViWm,
    ) -> Option<Instant> {
        let mut schedule = self.schedule.borrow_mut();
        if !visible {
            state.resources = Resources::default();
        }
        if schedule.update(now, visible) {
            let tx = self.tx.clone();
            if let Err(error) =
                thread::Builder::new()
                    .name("viwm-resources".into())
                    .spawn(move || {
                        let _ = tx.send(read());
                    })
            {
                schedule.running = false;
                eprintln!("Could not sample resource status: {error}");
            }
        }
        schedule.deadline()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsers_use_available_ram_one_minute_load_and_millidegrees() {
        assert_eq!(
            memory_reading("MemTotal: 8192 kB\nMemFree: 100 kB\nMemAvailable: 6144 kB\n"),
            Some((25, (2, 8)))
        );
        assert_eq!(
            memory_reading("MemTotal: 100 kB\nMemAvailable: 101 kB"),
            None
        );
        assert_eq!(memory_reading("MemTotal: 0 kB\nMemAvailable: 0 kB"), None);
        assert_eq!(memory_reading("MemTotal: 8000 kB"), None);
        assert_eq!(load_hundredths("1.23 2.34 3.45 1/20 42"), Some(123));
        assert_eq!(load_hundredths("0.00"), Some(0));
        assert_eq!(
            load_readings("1.23 2.34 3.45 1/20 42"),
            (Some(123), Some((234, 345)))
        );
        assert_eq!(load_readings("1.23 invalid"), (Some(123), None));
        assert_eq!(load_hundredths("NaN"), None);
        assert_eq!(load_hundredths("-1"), None);
        assert_eq!(temperature("42500\n"), Some(43));
        assert_eq!(temperature("230000"), None);
    }

    #[test]
    fn cpu_sensor_selection_ignores_gpu_and_prefers_amd_die() {
        let root = std::env::temp_dir().join(format!("viwm-temp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let hwmon = root.join("hwmon");
        let thermal = root.join("thermal");
        let fixture = |id: &str, name: &str, temp: &str, label: &str| {
            let path = hwmon.join(id);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("name"), name).unwrap();
            fs::write(path.join("temp1_input"), temp).unwrap();
            fs::write(path.join("temp1_label"), label).unwrap();
            path
        };
        fixture("hwmon0", "amdgpu", "90000", "edge");
        assert_eq!(cpu_temperature(&hwmon, &thermal), None);
        let amd = fixture("hwmon1", "k10temp", "70000", "Tctl");
        fs::write(amd.join("temp2_input"), "43000").unwrap();
        fs::write(amd.join("temp2_label"), "Tdie").unwrap();
        assert_eq!(cpu_temperature(&hwmon, &thermal), Some(43));
        let intel = fixture("hwmon2", "coretemp", "62000", "Package id 0");
        assert_eq!(cpu_temperature(&hwmon, &thermal), Some(62));
        fs::remove_dir_all(intel).unwrap();
        fs::remove_dir_all(amd).unwrap();
        let zone = thermal.join("thermal_zone0");
        fs::create_dir_all(&zone).unwrap();
        fs::write(zone.join("type"), "x86_pkg_temp").unwrap();
        fs::write(zone.join("temp"), "57000").unwrap();
        assert_eq!(cpu_temperature(&hwmon, &thermal), Some(57));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sampling_is_immediate_then_bounded_and_paused_when_hidden() {
        let now = Instant::now();
        let mut schedule = Schedule::default();
        assert!(!schedule.update(now, false));
        assert_eq!(schedule.deadline(), None);
        assert!(schedule.update(now, true));
        assert_eq!(schedule.deadline(), None);
        assert!(!schedule.update(now + INTERVAL * 2, true)); // busy: no second worker
        schedule.running = false;
        assert_eq!(schedule.deadline(), Some(now + INTERVAL));
        assert!(schedule.update(now + INTERVAL * 2, true));
        schedule.running = false;
        assert!(!schedule.update(now + INTERVAL * 2, false));
        assert_eq!(schedule.deadline(), None);
        assert!(schedule.update(now + INTERVAL * 2, true));
    }
}
