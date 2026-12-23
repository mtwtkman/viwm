#![allow(irrefutable_let_patterns)]

mod appearance;
mod bluetooth;
mod clipboard;
mod cursor;
mod handlers;

mod icons;
mod input;
mod launch_route;
mod layout;
mod native;
mod network;
mod power;
mod resources;
mod startup;
mod state;
mod toolbar;
mod toolbar_font;
mod volume;
mod winit;

use std::{ffi::OsString, io};

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
pub use state::ViWm;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--version") {
        args.next();
        if args.next().is_some() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "Usage: viwm --version").into(),
            );
        }
        let version = concat!("viwm ", env!("CARGO_PKG_VERSION"));
        match option_env!("VIWM_BUILD_REVISION") {
            Some(revision) => println!("{version} ({revision})"),
            None => println!("{version}"),
        }
        return Ok(());
    }

    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }

    let first = args.peek();
    match first.and_then(|arg| arg.to_str()) {
        Some("--native-probe") => return native::probe(),
        Some(flag @ ("--native-smoke" | "--native")) => {
            let (flag, mode) = if flag == "--native-smoke" {
                ("--native-smoke", input::NativeMode::Smoke)
            } else {
                ("--native", input::NativeMode::Session)
            };
            args.next();
            let options = session_options(flag, args)?;
            appearance::initialize(options.config.as_deref())?;
            let startup = startup::resolve(
                options.startup.as_deref(),
                options.no_startup || mode == input::NativeMode::Smoke,
            );
            return native::run_native(
                &options.command,
                mode,
                startup.as_deref(),
                options.retain_clipboard,
                options.load_keymap()?,
                options.ime.as_deref(),
            );
        }
        _ => {}
    }

    let options = session_options("", args)?;
    appearance::initialize(options.config.as_deref())?;
    let keymap = options.load_keymap()?;
    let startup = startup::resolve(options.startup.as_deref(), options.no_startup);
    let mut event_loop: EventLoop<ViWm> = EventLoop::try_new()?;
    let display = Display::new()?;
    let mut state = ViWm::new(&mut event_loop, display, "winit");
    state.apply_keymap(keymap)?;
    state.clipboard = options.retain_clipboard.then(Box::default);

    #[cfg(feature = "test-privacy-shield")]
    {
        state.test_privacy_shield =
            std::env::var_os("VIWM_TEST_PRIVACY_SHIELD").is_some_and(|value| value == "1");
    }

    #[cfg(feature = "test-privacy-shield")]
    if std::env::var_os("VIWM_TEST_AUDIO_KEYS").is_some_and(|value| value == "1") {
        volume::watch(&event_loop.handle(), &mut state)?;
    }
    crate::winit::init_winit(&mut event_loop, &mut state)?;
    #[cfg(feature = "test-privacy-shield")]
    if std::env::var_os("VIWM_TEST_SESSION_LOCK").is_some_and(|value| value == "1") {
        state.enable_session_lock();
    }

    startup::run_ime(&mut state, options.ime.as_deref())?;
    std::process::Command::new(options.command).spawn().ok();
    startup::run(&state, startup.as_deref());

    event_loop.run(None, &mut state, |state| {
        // Timer events can produce Wayland messages even without a redraw.
        let _ = state.display_handle.flush_clients();
    })?;

    Ok(())
}

#[derive(Debug)]
struct SessionOptions {
    command: OsString,
    startup: Option<OsString>,
    no_startup: bool,
    retain_clipboard: bool,
    xkb_file: Option<OsString>,
    config: Option<OsString>,
    ime: Option<OsString>,
}

impl SessionOptions {
    fn load_keymap(&self) -> io::Result<Option<String>> {
        self.xkb_file
            .as_ref()
            .map(|path| {
                std::fs::read_to_string(path).map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("Could not read XKB file {path:?}: {error}"),
                    )
                })
            })
            .transpose()
    }
}

fn session_options(
    mode: &str,
    mut args: impl Iterator<Item = OsString>,
) -> io::Result<SessionOptions> {
    let allow_startup = mode != "--native-smoke";
    let prefix = if mode.is_empty() { "" } else { " " };
    let suffix = if allow_startup {
        " [--startup PATH | --no-startup]"
    } else {
        ""
    };
    let clipboard_suffix = if allow_startup {
        " [--retain-clipboard]"
    } else {
        ""
    };
    let ime_suffix = if allow_startup {
        " [--ime PROGRAM]"
    } else {
        ""
    };
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Usage: viwm{prefix}{mode} [-c PROGRAM] [--xkb-file PATH] [--config PATH]{suffix}{clipboard_suffix}{ime_suffix}"),
        )
    };
    let (mut command, mut startup, mut xkb_file, mut ime) = (None, None, None, None);
    let mut config = None;
    let mut no_startup = false;
    let mut legacy_lock_flag = false;
    let mut retain_clipboard = false;
    while let Some(flag) = args.next() {
        if flag == "--experimental-lock" {
            if mode != "--native" || legacy_lock_flag {
                return Err(usage());
            }
            // Compatibility only: normal native sessions always support lock.
            legacy_lock_flag = true;
            continue;
        }
        if flag == "--no-startup" {
            if !allow_startup || no_startup || startup.is_some() {
                return Err(usage());
            }
            no_startup = true;
            continue;
        }
        if flag == "--retain-clipboard" {
            if !allow_startup || retain_clipboard {
                return Err(usage());
            }
            retain_clipboard = true;
            continue;
        }
        let option = match flag.to_str() {
            Some("-c" | "--command") if command.is_none() => &mut command,
            Some("--startup") if allow_startup && !no_startup && startup.is_none() => &mut startup,
            Some("--xkb-file") if xkb_file.is_none() => &mut xkb_file,
            Some("--config") if config.is_none() => &mut config,
            Some("--ime") if allow_startup && ime.is_none() => &mut ime,
            _ => return Err(usage()),
        };
        *option = Some(
            args.next()
                .filter(|value| !value.is_empty() && !value.as_encoded_bytes().starts_with(b"-"))
                .ok_or_else(usage)?,
        );
    }
    Ok(SessionOptions {
        command: command.unwrap_or_else(|| "foot".into()),
        startup,
        no_startup,
        retain_clipboard,
        xkb_file,
        config,
        ime,
    })
}

#[cfg(test)]
mod tests {
    use super::session_options;
    use std::ffi::OsString;

    #[test]
    fn input_method_is_an_explicit_desktop_only_program() {
        let parse = |mode, args: &[&str]| session_options(mode, args.iter().map(OsString::from));
        assert!(parse("--native", &[]).unwrap().ime.is_none());
        assert_eq!(
            parse("--native", &["--ime", "fcitx5"]).unwrap().ime,
            Some(OsString::from("fcitx5"))
        );
        assert!(parse("--native-smoke", &["--ime", "fcitx5"]).is_err());
        assert!(parse("", &["--ime"]).is_err());
        assert!(parse("", &["--ime", "fcitx5", "--ime", "other"]).is_err());
    }

    #[test]
    fn all_compositor_modes_accept_one_optional_config_file() {
        for mode in ["", "--native", "--native-smoke"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().config.is_none());
            assert_eq!(
                parse(&["--config", "./my file"]).unwrap().config,
                Some(OsString::from("./my file"))
            );
            assert!(parse(&["--config"]).is_err());
            assert!(parse(&["--config", "-c"]).is_err());
            assert!(parse(&["--config", "one", "--config", "two"]).is_err());
        }
    }

    #[test]
    fn all_compositor_modes_accept_one_optional_xkb_file() {
        for mode in ["", "--native", "--native-smoke"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().xkb_file.is_none());
            assert_eq!(
                parse(&["--xkb-file", "./custom layout.xkb"])
                    .unwrap()
                    .xkb_file,
                Some(OsString::from("./custom layout.xkb"))
            );
            for bad in [
                &["--xkb-file"][..],
                &["--xkb-file", "-c"],
                &["--xkb-file", "one", "--xkb-file", "two"],
            ] {
                assert!(parse(bad).is_err());
            }
        }
    }

    #[test]
    fn native_smoke_has_no_startup_hook() {
        let parse =
            |args: &[&str]| session_options("--native-smoke", args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap().command, "foot");
        assert_eq!(
            parse(&["-c", "weston-terminal"]).unwrap().command,
            "weston-terminal"
        );
        for bad in [
            &["-c"][..],
            &["-c", ""],
            &["--oops"],
            &["-c", "foot", "-L"],
            &["--startup", "./init"],
            &["--no-startup"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn desktop_modes_accept_one_optional_startup_path() {
        for mode in ["", "--native"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().startup.is_none());
            assert!(!parse(&[]).unwrap().no_startup);
            assert!(parse(&["--no-startup"]).unwrap().no_startup);
            let options = parse(&["--startup", "./init script", "-c", "weston-terminal"]).unwrap();
            assert_eq!(
                options.startup.as_deref(),
                Some(std::ffi::OsStr::new("./init script"))
            );
            assert_eq!(options.command, "weston-terminal");
            for bad in [
                &["--startup"][..],
                &["--startup", "-c", "foot"],
                &["--startup", "./init", "--startup", "./other"],
                &["--no-startup", "--no-startup"],
                &["--startup", "./init", "--no-startup"],
                &["--no-startup", "--startup", "./init"],
                &["-c", "foot", "--command", "foot"],
            ] {
                assert!(parse(bad).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn clipboard_retention_is_opt_in_for_normal_sessions() {
        let parse = |mode, args: &[&str]| session_options(mode, args.iter().map(OsString::from));
        for mode in ["", "--native"] {
            assert!(!parse(mode, &[]).unwrap().retain_clipboard);
            assert!(
                parse(mode, &["--retain-clipboard"])
                    .unwrap()
                    .retain_clipboard
            );
            assert!(parse(mode, &["--retain-clipboard", "--retain-clipboard"]).is_err());
        }
        assert!(parse("--native-smoke", &["--retain-clipboard"]).is_err());
    }

    #[test]
    fn legacy_native_lock_switch_remains_accepted() {
        let parse = |mode, args: &[&str]| session_options(mode, args.iter().map(OsString::from));
        let default = parse("--native", &["-c", "foot"]).unwrap();
        let legacy = parse("--native", &["--experimental-lock", "-c", "foot"]).unwrap();
        assert_eq!(default.command, legacy.command);
        assert_eq!(default.startup, legacy.startup);
        assert_eq!(default.retain_clipboard, legacy.retain_clipboard);
        assert!(parse("--native", &["--experimental-lock", "--experimental-lock"]).is_err());
        assert!(parse("", &["--experimental-lock"]).is_err());
        assert!(parse("--native-smoke", &["--experimental-lock"]).is_err());
    }
}
