//! Startup-only session and appearance configuration. No watcher or reload path.
use std::{
    ffi::OsStr,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Appearance {
    pub(crate) font_size: i32,
    pub(crate) cell_width: i32,
    pub(crate) height: i32,
    pub(crate) insert_background: [u8; 4],
    pub(crate) normal_background: [u8; 4],
    pub(crate) command_background: [u8; 4],
    pub(crate) insert_foreground: [u8; 4],
    pub(crate) normal_foreground: [u8; 4],
    pub(crate) command_foreground: [u8; 4],
}

impl Appearance {
    pub(crate) const DEFAULT: Self = Self {
        font_size: 8,
        cell_width: 8,
        height: 24,
        insert_background: [0x20, 0x2b, 0x43, 0xff],
        normal_background: [0x31, 0x45, 0x33, 0xff],
        command_background: [0x4a, 0x37, 0x53, 0xff],
        insert_foreground: [0xef, 0xf2, 0xf6, 0xff],
        normal_foreground: [0xef, 0xf2, 0xf6, 0xff],
        command_foreground: [0xef, 0xf2, 0xf6, 0xff],
    };

    fn parse(text: &str) -> io::Result<(Self, Option<String>, bool)> {
        let mut value = Self::DEFAULT;
        let mut seen = 0u16;
        let mut font = None;
        let mut multi_monitor = false;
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
                "font" => {
                    if field.is_empty() || field.chars().any(char::is_control) {
                        return Err(invalid());
                    }
                    font = (field != "builtin").then(|| field.to_owned());
                    16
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
        value.cell_width = value.font_size;
        Ok((value, font, multi_monitor))
    }
}

// A leading # in a color is the value, not a comment. Numeric/color
// values allow a comment immediately after the value; font names and
// paths keep embedded hashes unless separated by whitespace.
fn before_comment<'a>(key: &str, field: &'a str) -> &'a str {
    let field = field.trim();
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

fn read(path: &Path, required: bool) -> io::Result<(Appearance, Option<String>, bool)> {
    const MAX_BYTES: u64 = 4096;
    let result = (|| {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if !required && error.kind() == io::ErrorKind::NotFound => {
                return Ok((Appearance::DEFAULT, None, false));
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
                "Appearance file is larger than 4096 bytes",
            ));
        }
        Appearance::parse(&text)
    })();
    result.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not load viwm appearance {path:?}: {error}"),
        )
    })
}

static APPEARANCE: OnceLock<Appearance> = OnceLock::new();

pub(crate) fn initialize(explicit: Option<&OsStr>) -> io::Result<bool> {
    let (mut value, font, multi_monitor) = if let Some(path) = explicit {
        read(Path::new(path), true)?
    } else if let Some(path) = default_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    ) {
        read(&path, false)?
    } else {
        (Appearance::DEFAULT, None, false)
    };
    if let Some(font) = font {
        value.cell_width = crate::toolbar_font::initialize(&font, value.font_size, value.height)?;
    }
    APPEARANCE
        .set(value)
        .map_err(|_| io::Error::other("Appearance already initialized"))?;
    Ok(multi_monitor)
}

pub(crate) fn current() -> Appearance {
    APPEARANCE.get().copied().unwrap_or(Appearance::DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_config_uses_defaults_and_parses_rgb_colors() {
        let (parsed, font, multi_monitor) = Appearance::parse(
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
            (Appearance::DEFAULT, None, false)
        );
    }

    #[test]
    fn full_line_and_inline_comments_preserve_color_hashes_and_font_paths() {
        let (style, font, _) = Appearance::parse(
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
        let (style, _, _) = Appearance::parse(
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
            let (_, font, _) = Appearance::parse(&format!("font={name}")).unwrap();
            assert_eq!(font.as_deref(), Some(name));
        }
        assert_eq!(Appearance::parse("font=builtin").unwrap().1, None);
    }

    #[test]
    fn multi_monitor_is_explicit_and_startup_only() {
        let (style, font, multi) = Appearance::parse("multi_monitor = true # opt in").unwrap();
        assert_eq!(style, Appearance::DEFAULT);
        assert_eq!(font, None);
        assert!(multi);
        assert!(!Appearance::parse("multi_monitor=false").unwrap().2);
        assert!(Appearance::parse("multi_monitor=yes").is_err());
        assert!(Appearance::parse("multi_monitor=true\nmulti_monitor=false").is_err());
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
}
