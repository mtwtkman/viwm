//! Session and appearance configuration, reloaded only on an explicit command.
use crate::{float_rules::FloatRule, input::bindings::Binding};

use std::{
    cell::{Cell, RefCell},
    error::Error,
    ffi::OsStr,
    fmt,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// Errors at the configuration boundary; an unsuccessful reload never
/// mutates live settings. Keep the path and original failure for callers.
#[derive(Debug)]
pub(crate) enum ConfigError {
    ResolvePath(io::Error),
    Read { path: PathBuf, source: io::Error },
    Parse { path: PathBuf, source: io::Error },
    Font { selector: String, source: io::Error },
    Uninitialized,
    NoPath,
    RestartRequired,
    InputRestartRequired,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ResolvePath(_) => f.write_str("Could not resolve configuration path"),
            Self::Read { path, .. } => write!(f, "Could not load viwm appearance {path:?}"),
            Self::Parse { path, .. } => write!(
                f,
                "Could not load viwm appearance {path:?}: invalid configuration"
            ),
            Self::Font { selector, .. } => write!(f, "Could not prepare toolbar font {selector:?}"),
            Self::Uninitialized => f.write_str("Configuration is not initialized"),
            Self::NoPath => f.write_str("No configuration path"),
            Self::RestartRequired => f.write_str("Output configuration requires a restart"),
            Self::InputRestartRequired => f.write_str("Input configuration requires a restart"),
        }
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::ResolvePath(source)
            | Self::Read { source, .. }
            | Self::Parse { source, .. }
            | Self::Font { source, .. } => Some(source),
            Self::Uninitialized
            | Self::NoPath
            | Self::RestartRequired
            | Self::InputRestartRequired => None,
        }
    }
}

type Color = [u8; 4];

// Light enough to remain legible on all three default mode backgrounds.
const HEALTHY: Color = [0xa3, 0xd5, 0xa3, 255];
const WARNING: Color = [0xeb, 0xcb, 0x8b, 255];
const CRITICAL: Color = [0xff, 0x9a, 0xa2, 255];
const BATTERY_GOOD: Color = [0x88, 0xc0, 0xd0, 255];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ThresholdColors {
    medium: i32,
    high: i32,
    colors: [Color; 3],
}

impl ThresholdColors {
    const fn new(medium: i32, high: i32) -> Self {
        Self {
            medium,
            high,
            colors: [HEALTHY, WARNING, CRITICAL],
        }
    }

    pub(crate) fn select(self, value: i32) -> Color {
        self.colors[if value >= self.high {
            2
        } else if value >= self.medium {
            1
        } else {
            0
        }]
    }

    fn valid(self, min: i32, max: i32) -> bool {
        self.medium >= min && self.high <= max && self.medium < self.high
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Appearance {
    pub(crate) revision: u64,
    pub(crate) font_size: i32,
    pub(crate) cell_width: i32,
    pub(crate) height: i32,
    pub(crate) insert_background: [u8; 4],
    pub(crate) normal_background: [u8; 4],
    pub(crate) command_background: [u8; 4],
    pub(crate) insert_foreground: [u8; 4],
    pub(crate) normal_foreground: [u8; 4],
    pub(crate) command_foreground: [u8; 4],
    pub(crate) workspace_background: [u8; 4],
    pub(crate) workspace_foreground: [u8; 4],
    pub(crate) active_workspace_background: [u8; 4],
    pub(crate) active_workspace_foreground: [u8; 4],
    pub(crate) memory_colors: ThresholdColors,
    pub(crate) cpu_colors: ThresholdColors,
    pub(crate) temperature_colors: ThresholdColors,
    pub(crate) battery_colors: [Color; 4],
    // Read once at startup; global load average is normalized by online CPUs.
    pub(crate) cpu_count: u32,
}

#[derive(Debug, Default, Eq, PartialEq)]
struct SessionOptions {
    launcher: Option<Vec<String>>,
    terminal: Option<Vec<String>>,
    window_picker: Option<String>,
    positions: Vec<(String, (i32, i32))>,
    bindings: Vec<Binding>,
    float_rules: Vec<FloatRule>,
    disable_tap_to_click: bool,
}

type ParsedConfig = (Appearance, Option<String>, bool, SessionOptions);

impl Appearance {
    pub(crate) const DEFAULT: Self = Self {
        revision: 0,
        font_size: 8,
        cell_width: 8,
        height: 24,
        insert_background: [0x20, 0x2b, 0x43, 0xff],
        normal_background: [0x31, 0x45, 0x33, 0xff],
        command_background: [0x4a, 0x37, 0x53, 0xff],
        insert_foreground: [0xef, 0xf2, 0xf6, 0xff],
        normal_foreground: [0xef, 0xf2, 0xf6, 0xff],
        command_foreground: [0xef, 0xf2, 0xf6, 0xff],
        workspace_background: [0x16, 0x1d, 0x2c, 0xff],
        workspace_foreground: [0xef, 0xf2, 0xf6, 0xff],
        active_workspace_background: [0x50, 0x7a, 0x52, 0xff],
        active_workspace_foreground: [0xef, 0xf2, 0xf6, 0xff],
        memory_colors: ThresholdColors::new(60, 85),
        cpu_colors: ThresholdColors::new(75, 150),
        temperature_colors: ThresholdColors::new(60, 80),
        battery_colors: [CRITICAL, WARNING, BATTERY_GOOD, HEALTHY],
        cpu_count: 1,
    };

    pub(crate) fn battery_color(self, percent: u8) -> Color {
        self.battery_colors
            [usize::from(percent > 20) + usize::from(percent > 50) + usize::from(percent > 80)]
    }

    fn parse(text: &str) -> io::Result<ParsedConfig> {
        let mut value = Self::DEFAULT;
        let mut seen = 0u64;
        let mut font = None;
        let mut multi_monitor = false;
        let mut session = SessionOptions::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let invalid = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid appearance setting on line {}", index + 1),
                )
            };
            let (key, field) = line.split_once('=').ok_or_else(invalid)?;
            let key = key.trim();
            let field = before_comment(key, field);
            if let Some(name) = key.strip_prefix("output.") {
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    || session
                        .positions
                        .iter()
                        .any(|(existing, _)| existing == name)
                {
                    return Err(invalid());
                }
                let mut values = field.split_whitespace();
                let mut coordinate = || -> io::Result<i32> {
                    let n: i32 = values
                        .next()
                        .ok_or_else(invalid)?
                        .parse()
                        .map_err(|_| invalid())?;
                    // A generous practical bound keeps global geometry arithmetic safe.
                    if !(-1_000_000..=1_000_000).contains(&n) {
                        return Err(invalid());
                    }
                    Ok(n)
                };
                let (x, y) = (coordinate()?, coordinate()?);
                if values.next().is_some() {
                    return Err(invalid());
                }
                session.positions.push((name.to_owned(), (x, y)));
                continue;
            }
            if key == "float" {
                let rule = FloatRule::parse(field).map_err(|message| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Invalid float rule on line {}: {message}", index + 1),
                    )
                })?;
                if session
                    .float_rules
                    .iter()
                    .any(|existing| existing.same_selector(&rule))
                {
                    return Err(invalid());
                }
                session.float_rules.push(rule);
                continue;
            }
            if let Some(binding) = Binding::parse(key, field) {
                session.bindings.push(binding.map_err(|message| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Invalid binding on line {}: {message}", index + 1),
                    )
                })?);
                continue;
            }
            let bit = match key {
                "font_size" => {
                    value.font_size = field.parse().map_err(|_| invalid())?;
                    1
                }
                "toolbar_height" => {
                    value.height = field.parse().map_err(|_| invalid())?;
                    2
                }
                "insert_background" => {
                    value.insert_background = color(field).ok_or_else(invalid)?;
                    4
                }
                "normal_background" => {
                    value.normal_background = color(field).ok_or_else(invalid)?;
                    8
                }
                "command_background" => {
                    value.command_background = color(field).ok_or_else(invalid)?;
                    32
                }
                "insert_foreground" => {
                    value.insert_foreground = color(field).ok_or_else(invalid)?;
                    64
                }
                "normal_foreground" => {
                    value.normal_foreground = color(field).ok_or_else(invalid)?;
                    128
                }
                "command_foreground" => {
                    value.command_foreground = color(field).ok_or_else(invalid)?;
                    256
                }
                "multi_monitor" => {
                    multi_monitor = match field {
                        "true" => true,
                        "false" => false,
                        _ => return Err(invalid()),
                    };
                    512
                }
                "tap_to_click" => {
                    session.disable_tap_to_click = match field {
                        "true" => false,
                        "false" => true,
                        _ => return Err(invalid()),
                    };
                    1 << 36
                }
                "terminal" => {
                    session.terminal =
                        Some(crate::startup::parse_program_command(field).map_err(|_| invalid())?);
                    1024
                }
                "launcher" => {
                    // Old configurations must not prevent login, but cannot
                    // implicitly enable an application launcher any more.
                    eprintln!("Ignoring obsolete launcher config; use --launcher COMMAND.");
                    1 << 35
                }
                "window_picker" => {
                    crate::startup::parse_program_command(field).map_err(|_| invalid())?;
                    session.window_picker = Some(field.to_owned());
                    32768
                }
                "workspace_background" | "monitor_background" => {
                    value.workspace_background = color(field).ok_or_else(invalid)?;
                    2048
                }
                "workspace_foreground" | "monitor_foreground" => {
                    value.workspace_foreground = color(field).ok_or_else(invalid)?;
                    4096
                }
                "active_workspace_background" | "active_monitor_background" => {
                    value.active_workspace_background = color(field).ok_or_else(invalid)?;
                    8192
                }
                "active_workspace_foreground" | "active_monitor_foreground" => {
                    value.active_workspace_foreground = color(field).ok_or_else(invalid)?;
                    16384
                }
                "font" => {
                    if field.is_empty() || field.chars().any(char::is_control) {
                        return Err(invalid());
                    }
                    font = (field != "builtin").then(|| field.to_owned());
                    16
                }
                "memory_medium_threshold" => {
                    value.memory_colors.medium = field.parse().map_err(|_| invalid())?;
                    1 << 16
                }
                "memory_high_threshold" => {
                    value.memory_colors.high = field.parse().map_err(|_| invalid())?;
                    1 << 17
                }
                "memory_low_foreground" => {
                    value.memory_colors.colors[0] = color(field).ok_or_else(invalid)?;
                    1 << 18
                }
                "memory_medium_foreground" => {
                    value.memory_colors.colors[1] = color(field).ok_or_else(invalid)?;
                    1 << 19
                }
                "memory_high_foreground" => {
                    value.memory_colors.colors[2] = color(field).ok_or_else(invalid)?;
                    1 << 20
                }
                "cpu_medium_threshold" => {
                    value.cpu_colors.medium = field.parse().map_err(|_| invalid())?;
                    1 << 21
                }
                "cpu_high_threshold" => {
                    value.cpu_colors.high = field.parse().map_err(|_| invalid())?;
                    1 << 22
                }
                "cpu_low_foreground" => {
                    value.cpu_colors.colors[0] = color(field).ok_or_else(invalid)?;
                    1 << 23
                }
                "cpu_medium_foreground" => {
                    value.cpu_colors.colors[1] = color(field).ok_or_else(invalid)?;
                    1 << 24
                }
                "cpu_high_foreground" => {
                    value.cpu_colors.colors[2] = color(field).ok_or_else(invalid)?;
                    1 << 25
                }
                "temperature_medium_threshold" => {
                    value.temperature_colors.medium = field.parse().map_err(|_| invalid())?;
                    1 << 26
                }
                "temperature_high_threshold" => {
                    value.temperature_colors.high = field.parse().map_err(|_| invalid())?;
                    1 << 27
                }
                "temperature_low_foreground" => {
                    value.temperature_colors.colors[0] = color(field).ok_or_else(invalid)?;
                    1 << 28
                }
                "temperature_medium_foreground" => {
                    value.temperature_colors.colors[1] = color(field).ok_or_else(invalid)?;
                    1 << 29
                }
                "temperature_high_foreground" => {
                    value.temperature_colors.colors[2] = color(field).ok_or_else(invalid)?;
                    1 << 30
                }
                "battery_20_foreground" => {
                    value.battery_colors[0] = color(field).ok_or_else(invalid)?;
                    1 << 31
                }
                "battery_50_foreground" => {
                    value.battery_colors[1] = color(field).ok_or_else(invalid)?;
                    1 << 32
                }
                "battery_80_foreground" => {
                    value.battery_colors[2] = color(field).ok_or_else(invalid)?;
                    1 << 33
                }
                "battery_100_foreground" => {
                    value.battery_colors[3] = color(field).ok_or_else(invalid)?;
                    1 << 34
                }
                _ => return Err(invalid()),
            };
            if seen & bit != 0 {
                return Err(invalid());
            }
            seen |= bit;
        }
        if !(12..=64).contains(&value.height)
            || !(8..=32).contains(&value.font_size)
            || value.font_size > value.height - 4
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Appearance requires toolbar_height 12..64 and font_size 8..32 (at least 4px smaller than the height)",
            ));
        }
        if !value.memory_colors.valid(1, 100)
            || !value.cpu_colors.valid(1, 100_000)
            || !value.temperature_colors.valid(-50, 200)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Resource thresholds require medium < high: memory 1..100%, CPU 1..100000% normalized load, temperature -50..200 C",
            ));
        }
        session.bindings = Binding::resolve(session.bindings)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))?;
        value.cell_width = value.font_size;
        Ok((value, font, multi_monitor, session))
    }
}

// A leading # in a color is the value, not a comment. Numeric/color
// values allow a comment immediately after the value; font names and
// paths keep embedded hashes unless separated by whitespace.
fn before_comment<'a>(key: &str, field: &'a str) -> &'a str {
    let field = field.trim();
    if matches!(key, "terminal" | "launcher" | "window_picker" | "float") {
        // Inline comments outside quoted/escaped argv only.
        let mut quote = None;
        let mut escaped = false;
        let mut whitespace = true;
        for (index, character) in field.char_indices() {
            if escaped {
                escaped = false;
                whitespace = false;
                continue;
            }
            if character == '\\' && quote != Some('\'') {
                escaped = true;
                whitespace = false;
                continue;
            }
            if let Some(active) = quote {
                if active == character {
                    quote = None;
                }
            } else if character == '\'' || character == '"' {
                quote = Some(character);
            } else if character == '#' && whitespace {
                return field[..index].trim_end();
            }
            whitespace = character.is_whitespace();
        }
        return field;
    }
    if key == "font" {
        let mut whitespace = true;
        for (index, character) in field.char_indices() {
            if character == '#' && whitespace {
                return field[..index].trim_end();
            }
            whitespace = character.is_whitespace();
        }
        return field;
    }
    let color = key.ends_with("_background") || key.ends_with("_foreground");
    let start = usize::from(color && field.starts_with('#'));
    if let Some(index) = field[start..].find('#') {
        field[..start + index].trim_end()
    } else {
        field
    }
}

fn color(value: &str) -> Option<[u8; 4]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255])
}

pub(crate) fn config_directory(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    xdg.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .map(|path| path.join("viwm"))
}

fn default_path(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    config_directory(xdg, home).map(|path| path.join("config"))
}

fn read(path: &Path, required: bool) -> Result<ParsedConfig, ConfigError> {
    const MAX_BYTES: u64 = 16384;
    let result = (|| -> io::Result<Option<String>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if !required && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a regular file",
            ));
        }
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Appearance file is larger than 16384 bytes",
            ));
        }
        Ok(Some(text))
    })();
    match result.map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })? {
        Some(text) => Appearance::parse(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        }),
        None => Ok((Appearance::DEFAULT, None, false, SessionOptions::default())),
    }
}

// Only the compositor event-loop thread accesses these values. Cell/RefCell
// keep the ordinary rendering and input paths allocation- and lock-free.
thread_local! {
    static APPEARANCE: Cell<Appearance> = const { Cell::new(Appearance::DEFAULT) };
    static SESSION: RefCell<SessionOptions> = RefCell::new(SessionOptions::default());
    static SOURCE: RefCell<Option<ConfigSource>> = const { RefCell::new(None) };
}

struct ConfigSource {
    path: Option<PathBuf>,
    font: Option<String>,
    multi_monitor: bool,
}

pub(crate) fn with_bindings<T>(f: impl FnOnce(&[Binding]) -> T) -> T {
    SESSION.with(|session| f(&session.borrow().bindings))
}

pub(crate) fn with_float_rules<T>(f: impl FnOnce(&[FloatRule]) -> T) -> T {
    SESSION.with(|session| f(&session.borrow().float_rules))
}

pub(crate) fn launcher_command() -> Option<Vec<String>> {
    SESSION.with(|session| session.borrow().launcher.clone())
}

pub(crate) fn terminal_command() -> Option<Vec<String>> {
    SESSION.with(|session| session.borrow().terminal.clone())
}

pub(crate) fn window_picker_command() -> Option<String> {
    SESSION.with(|session| session.borrow().window_picker.clone())
}

pub(crate) fn tap_to_click() -> bool {
    SESSION.with(|session| !session.borrow().disable_tap_to_click)
}

pub(crate) fn output_position(name: &str) -> Option<(i32, i32)> {
    SESSION.with(|session| {
        session
            .borrow()
            .positions
            .iter()
            .find(|(connector, _)| connector == name)
            .map(|(_, position)| *position)
    })
}

/// Prepare all fallible font work before replacing any live configuration.
fn prepare_font(
    value: &mut Appearance,
    font: Option<&str>,
) -> Result<Option<(crate::toolbar_font::Atlas, PathBuf, u32)>, ConfigError> {
    if let Some(font) = font {
        let (atlas, path, index) =
            crate::toolbar_font::prepare(font, value.font_size, value.height).map_err(
                |source| ConfigError::Font {
                    selector: font.to_owned(),
                    source,
                },
            )?;
        value.cell_width = atlas.cell_width;
        Ok(Some((atlas, path, index)))
    } else {
        Ok(None)
    }
}

fn install_font(prepared: Option<(crate::toolbar_font::Atlas, PathBuf, u32)>, size: i32) {
    let (atlas, primary) = match prepared {
        Some((atlas, path, index)) => (Some(atlas), Some((path, index))),
        None => (None, None),
    };
    crate::title_font::initialize(primary, size);
    crate::toolbar_font::replace(atlas);
}

pub(crate) fn initialize(
    explicit: Option<&OsStr>,
    launcher: Option<&[String]>,
) -> Result<bool, ConfigError> {
    let path = if let Some(path) = explicit {
        Some(std::path::absolute(Path::new(path)).map_err(ConfigError::ResolvePath)?)
    } else {
        default_path(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
    };
    let (mut value, font, multi_monitor, mut session) = if let Some(path) = &path {
        read(path, explicit.is_some())?
    } else {
        (Appearance::DEFAULT, None, false, SessionOptions::default())
    };
    let prepared = prepare_font(&mut value, font.as_deref())?;
    // Linux's load average is system-wide, not constrained by our affinity.
    value.cpu_count = u32::try_from(unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) })
        .unwrap_or(1)
        .max(1);
    if !multi_monitor {
        session.positions.clear();
    }
    session.launcher = launcher.map(<[String]>::to_vec);
    install_font(prepared, value.font_size);
    APPEARANCE.set(value);
    SESSION.replace(session);
    SOURCE.replace(Some(ConfigSource {
        path,
        font,
        multi_monitor,
    }));
    Ok(multi_monitor)
}

/// Returns whether the toolbar height changed. No watcher or extra thread.
/// A rejected read, parse, binding conflict, or font load leaves the live
/// configuration unchanged. Hardware topology and CLI arguments are fixed.
pub(crate) fn reload() -> Result<bool, ConfigError> {
    SOURCE.with(|source| {
        let mut source = source.borrow_mut();
        let source = source.as_mut().ok_or(ConfigError::Uninitialized)?;
        let path = source.path.as_ref().ok_or(ConfigError::NoPath)?;
        let (mut value, font, multi_monitor, mut session) = read(path, true)?;
        if !multi_monitor {
            session.positions.clear();
        }
        SESSION.with(|old| {
            let old = old.borrow();
            if multi_monitor != source.multi_monitor || session.positions != old.positions {
                return Err(ConfigError::RestartRequired);
            }
            if session.disable_tap_to_click != old.disable_tap_to_click {
                return Err(ConfigError::InputRestartRequired);
            }
            session.launcher = old.launcher.clone();
            Ok(())
        })?;
        let previous = current();
        let font_changed = source.font != font
            || previous.font_size != value.font_size
            || previous.height != value.height;
        // Only rebuild font caches when their inputs change.
        let prepared = if font_changed {
            prepare_font(&mut value, font.as_deref())?
        } else {
            value.cell_width = previous.cell_width;
            None
        };
        value.cpu_count = previous.cpu_count;
        value.revision = previous.revision.wrapping_add(1);
        if font_changed {
            install_font(prepared, value.font_size);
        }
        APPEARANCE.set(value);
        SESSION.replace(session);
        source.font = font;
        Ok(previous.height != value.height)
    })
}

pub(crate) fn current() -> Appearance {
    APPEARANCE.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_errors_preserve_paths_and_sources() {
        let path = std::env::temp_dir().join(format!("viwm-missing-config-{}", std::process::id()));
        let error = read(&path, true).unwrap_err();
        assert!(matches!(&error, ConfigError::Read { path: failed, .. } if failed == &path));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            io::ErrorKind::NotFound
        );
        let error = ConfigError::Parse {
            path: path.clone(),
            source: Appearance::parse("font_size=not-a-number").unwrap_err(),
        };
        assert!(matches!(&error, ConfigError::Parse { path: failed, .. } if failed == &path));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn documented_default_config_matches_built_in_defaults() {
        let template = include_str!("../example/default.config");
        assert!(template.len() <= 16384);
        assert_eq!(
            Appearance::parse(template).unwrap(),
            Appearance::parse("").unwrap()
        );
        // Verify that the optional configuration examples can also be enabled.
        let examples = template
            .lines()
            .filter_map(|line| line.strip_prefix("# "))
            .filter(|line| {
                line.starts_with("float = ")
                    || line.starts_with("output.")
                    || line.starts_with("window_picker = ")
                    || line.starts_with("terminal = ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let (_, _, _, session) = Appearance::parse(&examples).unwrap();
        assert_eq!(session.float_rules.len(), 3);
        assert_eq!(session.positions.len(), 2);
        assert_eq!(session.window_picker.as_deref(), Some("fuzzel --dmenu"));
        assert_eq!(session.terminal.unwrap(), ["foot"]);
    }

    #[test]
    fn resource_threshold_defaults_and_inclusive_boundaries() {
        let style = Appearance::DEFAULT;
        for (metric, medium, high) in [
            (style.memory_colors, 60, 85),
            (style.cpu_colors, 75, 150),
            (style.temperature_colors, 60, 80),
        ] {
            assert_eq!(metric.select(medium - 1), HEALTHY);
            assert_eq!(metric.select(medium), WARNING);
            assert_eq!(metric.select(high - 1), WARNING);
            assert_eq!(metric.select(high), CRITICAL);
        }
        for (percent, expected) in [
            (0, CRITICAL),
            (20, CRITICAL),
            (21, WARNING),
            (50, WARNING),
            (51, BATTERY_GOOD),
            (80, BATTERY_GOOD),
            (81, HEALTHY),
            (100, HEALTHY),
        ] {
            assert_eq!(style.battery_color(percent), expected);
        }
        // WCAG contrast ratio for text on the default mode backgrounds.
        let luminance = |rgb: Color| {
            let channel = |x: u8| {
                let v = f64::from(x) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
        };
        for background in [
            style.insert_background,
            style.normal_background,
            style.command_background,
        ] {
            for foreground in [HEALTHY, WARNING, CRITICAL, BATTERY_GOOD] {
                assert!((luminance(foreground) + 0.05) / (luminance(background) + 0.05) >= 4.5);
            }
        }
    }

    #[test]
    fn resource_colors_and_thresholds_are_independently_configurable() {
        let mut config = String::new();
        for (index, metric) in ["memory", "cpu", "temperature"].into_iter().enumerate() {
            use std::fmt::Write;
            writeln!(
                config,
                "{metric}_medium_threshold={} # inclusive",
                20 + index
            )
            .unwrap();
            writeln!(config, "{metric}_high_threshold={}", 40 + index).unwrap();
            for (level, channel) in [("low", 1), ("medium", 2), ("high", 3)] {
                writeln!(
                    config,
                    "{metric}_{level}_foreground=#{:02x}{channel:02x}11 # color",
                    index + 1
                )
                .unwrap();
            }
        }
        for (index, band) in [20, 50, 80, 100].into_iter().enumerate() {
            use std::fmt::Write;
            writeln!(config, "battery_{band}_foreground=#09{:02x}22", index + 1).unwrap();
        }
        let (style, _, _, _) = Appearance::parse(&config).unwrap();
        for (index, metric) in [
            style.memory_colors,
            style.cpu_colors,
            style.temperature_colors,
        ]
        .into_iter()
        .enumerate()
        {
            let i = index as i32;
            for (value, channel) in [(19 + i, 1), (20 + i, 2), (40 + i, 3)] {
                assert_eq!(metric.select(value), [index as u8 + 1, channel, 0x11, 255]);
            }
        }
        for (index, percent) in [20, 50, 80, 100].into_iter().enumerate() {
            assert_eq!(
                style.battery_color(percent),
                [9, index as u8 + 1, 0x22, 255]
            );
        }
        let partial = Appearance::parse("battery_20_foreground=#112233")
            .unwrap()
            .0;
        assert_eq!(partial.battery_color(20), [0x11, 0x22, 0x33, 255]);
        assert_eq!(partial.battery_color(21), WARNING);
        assert_eq!(partial.memory_colors, Appearance::DEFAULT.memory_colors);
        for invalid in [
            "memory_medium_threshold=0",
            "memory_high_threshold=101",
            "memory_medium_threshold=85",
            "cpu_high_threshold=75",
            "cpu_medium_threshold=NaN",
            "temperature_medium_threshold=-51",
            "temperature_high_threshold=201",
            "temperature_medium_threshold=80",
            "battery_20_foreground=#bad",
            "cpu_low_foreground=#gggggg",
            "memory_medium_threshold=50\nmemory_medium_threshold=40",
            "battery_80_foreground=#112233\nbattery_80_foreground=#334455",
        ] {
            assert!(Appearance::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn partial_config_uses_defaults_and_parses_rgb_colors() {
        let (parsed, font, multi_monitor, _) = Appearance::parse(
            "# comment\nfont_size = 12\ntoolbar_height=32\nnormal_background=#abcDEF\ncommand_background=#123456\n",
        )
        .unwrap();
        assert_eq!(parsed.font_size, 12);
        assert_eq!(parsed.cell_width, 12);
        assert!(font.is_none());
        assert!(!multi_monitor);
        assert_eq!(parsed.height, 32);
        assert_eq!(parsed.normal_background, [0xab, 0xcd, 0xef, 255]);
        assert_eq!(parsed.command_background, [0x12, 0x34, 0x56, 255]);
        assert_eq!(
            parsed.insert_background,
            Appearance::DEFAULT.insert_background
        );
        assert_eq!(
            Appearance::parse("").unwrap(),
            (Appearance::DEFAULT, None, false, SessionOptions::default())
        );
    }

    #[test]
    fn full_line_and_inline_comments_preserve_color_hashes_and_font_paths() {
        let (style, font, _, _) = Appearance::parse(
            "  # font_size = 99\nfont_size=12# pixels\ntoolbar_height = 32  # px\ninsert_background = #112233 # dark\ncommand_foreground=#abcdef# light\nfont = /home/me/Font#1.ttf # file\n",
        ).unwrap();
        assert_eq!(style.font_size, 12);
        assert_eq!(style.height, 32);
        assert_eq!(style.insert_background, [0x11, 0x22, 0x33, 255]);
        assert_eq!(style.command_foreground, [0xab, 0xcd, 0xef, 255]);
        assert_eq!(font.as_deref(), Some("/home/me/Font#1.ttf"));
        assert_eq!(
            Appearance::parse("font=builtin # use embedded glyphs")
                .unwrap()
                .1,
            None
        );
        assert_eq!(
            Appearance::parse("font=Hack Nerd Font Mono # family")
                .unwrap()
                .1
                .as_deref(),
            Some("Hack Nerd Font Mono")
        );
        assert!(Appearance::parse("insert_background=#12345 # not a color").is_err());
        assert!(Appearance::parse("font_size=# missing value").is_err());
        assert!(Appearance::parse("font_size=12 # comment\nfont_size=12").is_err());
    }

    #[test]
    fn invalid_config_is_rejected_before_startup() {
        for text in [
            "toolbar_height=0",
            "toolbar_height=65",
            "font_size=7",
            "font_size=33",
            "font_size=24",
            "font_size=8\nfont_size=9",
            "insert_background=#00000",
            "insert_background=#f00xyz",
            "insert_background=#日abc",
            "unknown=1",
            "font=",
            "command_foreground=#bad",
            "command_foreground=#112233\ncommand_foreground=#445566",
            "font=builtin\nfont=DejaVu Sans Mono",
            "normal_background",
        ] {
            assert!(Appearance::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn foregrounds_are_independent_and_use_defaults_when_absent() {
        let (style, _, _, _) = Appearance::parse(
            "insert_foreground=#112233\nnormal_foreground=#456789\ncommand_foreground=#abcdef",
        )
        .unwrap();
        assert_eq!(style.insert_foreground, [0x11, 0x22, 0x33, 255]);
        assert_eq!(style.normal_foreground, [0x45, 0x67, 0x89, 255]);
        assert_eq!(style.command_foreground, [0xab, 0xcd, 0xef, 255]);
        assert_eq!(
            style.normal_background,
            Appearance::DEFAULT.normal_background
        );
    }

    #[test]
    fn font_selector_supports_builtin_name_and_path() {
        for name in ["Hack Nerd Font Mono", "/home/me/Fonts/Hack Regular.ttf"] {
            let (_, font, _, _) = Appearance::parse(&format!("font={name}")).unwrap();
            assert_eq!(font.as_deref(), Some(name));
        }
        assert_eq!(Appearance::parse("font=builtin").unwrap().1, None);
    }

    #[test]
    fn tap_to_click_is_enabled_by_default_and_accepts_explicit_opt_out() {
        let (_, _, _, defaults) = Appearance::parse("").unwrap();
        let (_, _, _, enabled) = Appearance::parse("tap_to_click=true").unwrap();
        let (_, _, _, disabled) = Appearance::parse("tap_to_click=false # opt out").unwrap();
        assert!(!defaults.disable_tap_to_click);
        assert!(!enabled.disable_tap_to_click);
        assert!(disabled.disable_tap_to_click);
        assert!(Appearance::parse("tap_to_click=yes").is_err());
        assert!(Appearance::parse("tap_to_click=true\ntap_to_click=false").is_err());
    }

    #[test]
    fn multi_monitor_is_explicit_and_startup_only() {
        let (style, font, multi, _) = Appearance::parse("multi_monitor = true # opt in").unwrap();
        assert_eq!(style, Appearance::DEFAULT);
        assert_eq!(font, None);
        assert!(multi);
        assert!(!Appearance::parse("multi_monitor=false").unwrap().2);
        assert!(Appearance::parse("multi_monitor=yes").is_err());
        assert!(Appearance::parse("multi_monitor=true\nmulti_monitor=false").is_err());
    }

    #[test]
    fn output_positions_terminal_and_workspace_palette_parse_once() {
        let (style, _, multi, session) = Appearance::parse(
            "multi_monitor=true\noutput.HDMI-A-1=0 0 # external\noutput.eDP-1=-1366 200\nterminal=foot --app-id 'my terminal' # command\nworkspace_foreground=#112233\nactive_workspace_background=#445566"
        ).unwrap();
        assert!(multi);
        assert_eq!(
            session.positions,
            vec![("HDMI-A-1".into(), (0, 0)), ("eDP-1".into(), (-1366, 200))]
        );
        assert!(session.launcher.is_none());
        assert_eq!(
            session.terminal.unwrap(),
            ["foot", "--app-id", "my terminal"]
        );
        let (_, _, _, picker) =
            Appearance::parse("window_picker = wofi --dmenu --prompt 'Window # picker' # comment")
                .unwrap();
        assert_eq!(
            picker.window_picker.as_deref(),
            Some("wofi --dmenu --prompt 'Window # picker'")
        );
        assert!(Appearance::parse("window_picker=wofi\nwindow_picker=fuzzel").is_err());
        assert!(Appearance::parse("window_picker='").is_err());
        assert_eq!(style.workspace_foreground, [0x11, 0x22, 0x33, 255]);
        assert_eq!(style.active_workspace_background, [0x44, 0x55, 0x66, 255]);
        assert_eq!(
            Appearance::parse("terminal=custom 'foo # bar' # comment")
                .unwrap()
                .3
                .terminal
                .unwrap(),
            ["custom", "foo # bar"]
        );
        assert!(Appearance::parse("launcher=wofi")
            .unwrap()
            .3
            .launcher
            .is_none());
        for invalid in [
            "output.=0 0",
            "output.DP-1=0",
            "output.DP-1=0 0 0",
            "output.DP-1=9999999 0",
            "output.DP-1=0 0\noutput.DP-1=1 1",
            "terminal=",
            "terminal=foot\nterminal=wezterm",
            "launcher=wofi\nlauncher=fuzzel",
        ] {
            assert!(Appearance::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn old_monitor_palette_names_are_startup_aliases_not_separate_settings() {
        let old =
            Appearance::parse("monitor_background=#112233\nactive_monitor_foreground=#334455")
                .unwrap()
                .0;
        let new =
            Appearance::parse("workspace_background=#112233\nactive_workspace_foreground=#334455")
                .unwrap()
                .0;
        assert_eq!(old, new);
        assert!(
            Appearance::parse("monitor_background=#112233\nworkspace_background=#445566").is_err()
        );
    }

    #[test]
    fn xdg_config_location_and_absolute_home_fallback() {
        let path = |xdg: Option<&str>, home: Option<&str>| {
            default_path(xdg.map(OsStr::new), home.map(OsStr::new))
        };
        assert_eq!(
            path(Some("/custom"), Some("/home/me")),
            Some(PathBuf::from("/custom/viwm/config"))
        );
        assert_eq!(
            path(Some("relative"), Some("/home/me")),
            Some(PathBuf::from("/home/me/.config/viwm/config"))
        );
        assert_eq!(path(None, None), None);
    }
    #[test]
    fn floating_rules_allow_multiple_ordered_selectors_and_legacy_ids() {
        let (_, _, _, session) = Appearance::parse(
            "float = firefox title='^Picture-in-Picture$' size=10ppt,10ppt position=90ppt,90ppt # pip\nfloat = firefox title='Extension:.*Bitwarden.*'\nfloat = foot\nfloat = editor title='file #1' # trailing\n",
        ).unwrap();
        assert_eq!(session.float_rules.len(), 4);
        assert!(session.float_rules[0].matches("firefox", Some("Picture-in-Picture")));
        assert!(session.float_rules[1].matches("firefox", Some("Extension: Bitwarden")));
        assert!(session.float_rules[2].matches("foot", None));
        assert!(session.float_rules[3].matches("editor", Some("file #1")));
        for invalid in [
            "float = ",
            "float = org.*",
            "float = a b",
            "float = app\nfloat = app",
            "float = app title='same'\nfloat = app title='same' size=20ppt,20ppt",
        ] {
            assert!(Appearance::parse(invalid).is_err(), "{invalid}");
        }
        assert!(Appearance::parse("").unwrap().3.float_rules.is_empty());
    }

    #[test]
    fn keybinding_config_parses_at_startup_and_rejects_conflicts() {
        let (_, _, _, session) =
            Appearance::parse("focus_left = Super+Ctrl+h\nmove_window_left = Super+Alt+h\n")
                .unwrap();
        assert!(!session.bindings.is_empty());
        assert!(Appearance::parse("focus_left = Super+l").is_err());
        assert!(Appearance::parse("focus_left = Super+Ctrl+h\nfocus_left = Alt+h").is_err());
        assert!(Appearance::parse("focus_left = Ctrl+Alt+F1").is_err());
    }
}
