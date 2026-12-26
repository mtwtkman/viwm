#![allow(irrefutable_let_patterns)]

mod appearance;
mod bluetooth;
mod clipboard;
mod cursor;
mod error;
mod float_rules;
mod floating;
mod handlers;

mod icons;
mod input;
mod launch_route;
mod layout;
mod layout_trace;
mod native;
mod network;
mod output;
mod power;
mod resources;
mod scene;
mod startup;
mod state;
mod title_font;
mod toolbar;
mod toolbar_font;
mod volume;
mod window_picker;
mod winit;

use std::{ffi::OsString, io, process::ExitCode};

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
pub use state::ViWm;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            crate::error::report("Error", error.as_ref());
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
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
        Some("--native") => {
            args.next();
            let options = session_options("--native", args)?;
            let multi_monitor =
                appearance::initialize(options.config.as_deref(), options.launcher.as_deref())?;
            let startup = startup::resolve(options.startup.as_deref(), options.no_startup);
            return native::run_native(
                options.command.as_deref(),
                startup.as_deref(),
                options.retain_clipboard,
                options.load_keymap()?,
                options.ime.as_deref(),
                multi_monitor,
            );
        }
        _ => {}
    }

    let options = session_options("", args)?;
    appearance::initialize(options.config.as_deref(), options.launcher.as_deref())?;
    let keymap = options.load_keymap()?;
    let startup = startup::resolve(options.startup.as_deref(), options.no_startup);
    let mut event_loop: EventLoop<ViWm> = EventLoop::try_new()?;
    let display = Display::new()?;
    let mut state = ViWm::new(&mut event_loop, display, "winit")?;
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
    let nested_failure = crate::winit::init_winit(&mut event_loop, &mut state)?;
    #[cfg(feature = "test-privacy-shield")]
    if std::env::var_os("VIWM_TEST_SESSION_LOCK").is_some_and(|value| value == "1") {
        state.enable_session_lock();
    }

    startup::run_ime(&mut state, options.ime.as_deref())?;
    if let Some(command) = options.command.as_deref() {
        std::process::Command::new(command)
            .env("VIWM_SESSION_DISPLAY", &state.socket_name)
            .spawn()
            .map_err(|source| error::InitError::StartClient {
                program: command.to_os_string(),
                source,
            })?;
    }
    startup::run(&state, startup.as_deref());

    let dispatch = event_loop.run(None, &mut state, |state| {
        // Timer events can produce Wayland messages even without a redraw.
        if let Err(error) = state.display_handle.flush_clients() {
            nested_failure.record(error::WaylandFlushError(error));
            state.loop_signal.stop();
        }
    });
    nested_failure.finish()?;
    dispatch?;

    Ok(())
}

#[derive(Debug)]
struct SessionOptions {
    command: Option<OsString>,
    launcher: Option<Vec<String>>,
    startup: Option<OsString>,
    no_startup: bool,
    retain_clipboard: bool,
    xkb_file: Option<OsString>,
    config: Option<OsString>,
    ime: Option<OsString>,
}

impl SessionOptions {
    fn load_keymap(&self) -> Result<Option<String>, error::InitError> {
        self.xkb_file
            .as_ref()
            .map(|path| {
                std::fs::read_to_string(path).map_err(|source| error::InitError::ReadKeymap {
                    path: path.clone(),
                    source,
                })
            })
            .transpose()
    }
}

fn session_options(
    mode: &str,
    mut args: impl Iterator<Item = OsString>,
) -> io::Result<SessionOptions> {
    let prefix = if mode.is_empty() { "" } else { " " };
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Usage: viwm{prefix}{mode} [-c PROGRAM] [--launcher COMMAND] [--xkb-file PATH] [--config PATH] [--startup PATH | --no-startup] [--retain-clipboard] [--ime PROGRAM]"),
        )
    };
    let (mut command, mut startup, mut xkb_file, mut ime) = (None, None, None, None);
    let mut config = None;
    let mut launcher = None;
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
            if no_startup || startup.is_some() {
                return Err(usage());
            }
            no_startup = true;
            continue;
        }
        if flag == "--retain-clipboard" {
            if retain_clipboard {
                return Err(usage());
            }
            retain_clipboard = true;
            continue;
        }
        let option = match flag.to_str() {
            Some("-c" | "--command") if command.is_none() => &mut command,
            Some("--launcher") if launcher.is_none() => &mut launcher,
            Some("--startup") if !no_startup && startup.is_none() => &mut startup,
            Some("--xkb-file") if xkb_file.is_none() => &mut xkb_file,
            Some("--config") if config.is_none() => &mut config,
            Some("--ime") if ime.is_none() => &mut ime,
            _ => return Err(usage()),
        };
        *option = Some(
            args.next()
                .filter(|value| !value.is_empty() && !value.as_encoded_bytes().starts_with(b"-"))
                .ok_or_else(usage)?,
        );
    }
    let launcher = launcher
        .as_deref()
        .map(|value| startup::parse_program_command(value.to_str().ok_or_else(usage)?))
        .transpose()?;
    Ok(SessionOptions {
        command,
        launcher,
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
        assert!(parse("", &["--ime"]).is_err());
        assert!(parse("", &["--ime", "fcitx5", "--ime", "other"]).is_err());
    }

    #[test]
    fn all_compositor_modes_accept_one_optional_config_file() {
        for mode in ["", "--native"] {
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
        for mode in ["", "--native"] {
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
    fn desktop_modes_accept_one_startup_client_and_reject_invalid_arguments() {
        for mode in ["", "--native"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().command.is_none());
            assert_eq!(
                parse(&["-c", "weston-terminal"]).unwrap().command,
                Some(OsString::from("weston-terminal"))
            );
            assert_eq!(
                parse(&["--command", "foot"]).unwrap().command,
                Some(OsString::from("foot"))
            );
            for bad in [
                &["-c"][..],
                &["-c", ""],
                &["--oops"],
                &["-c", "foot", "-L"],
                &["--native-smoke"],
                &["--native-probe"],
            ] {
                assert!(parse(bad).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn launcher_is_optional_and_explicit_in_both_modes() {
        for mode in ["", "--native"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().launcher.is_none());
            assert_eq!(
                parse(&["--launcher", "wofi --show drun"]).unwrap().launcher,
                Some(vec![
                    String::from("wofi"),
                    String::from("--show"),
                    String::from("drun")
                ])
            );
            for bad in [
                &["--launcher"][..],
                &["--launcher", ""],
                &["--launcher", "'"],
                &["--launcher", "fuzzel", "--launcher", "wofi"],
            ] {
                assert!(parse(bad).is_err(), "{bad:?}");
            }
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
            assert_eq!(options.command, Some(OsString::from("weston-terminal")));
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
    }
}
