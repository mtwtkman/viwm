#![allow(irrefutable_let_patterns)]

mod handlers;

mod input;
mod layout;
mod native;
mod startup;
mod state;
mod toolbar;
mod winit;

use std::{ffi::OsString, io};

use smithay::reexports::{
    calloop::EventLoop,
    wayland_server::{Display, DisplayHandle},
};
pub use state::ViWm;

pub struct CalloopData {
    state: ViWm,
    display_handle: DisplayHandle,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }

    let mut args = std::env::args_os().skip(1).peekable();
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
            return native::run_native(&options.command, mode, options.startup.as_deref());
        }
        _ => {}
    }

    let options = session_options("", args)?;
    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;

    let display: Display<ViWm> = Display::new()?;
    let display_handle = display.handle();
    let state = ViWm::new(&mut event_loop, display, "winit");

    let mut data = CalloopData {
        state,
        display_handle,
    };

    crate::winit::init_winit(&mut event_loop, &mut data)?;

    std::process::Command::new(options.command).spawn().ok();
    startup::run(&event_loop, &data.state, options.startup.as_deref());

    event_loop.run(None, &mut data, move |_| {
        // ViWm is running
    })?;

    Ok(())
}

#[derive(Debug)]
struct SessionOptions {
    command: OsString,
    startup: Option<OsString>,
}

fn session_options(
    mode: &str,
    mut args: impl Iterator<Item = OsString>,
) -> io::Result<SessionOptions> {
    let allow_startup = mode != "--native-smoke";
    let prefix = if mode.is_empty() { "" } else { " " };
    let suffix = if allow_startup {
        " [--startup PATH]"
    } else {
        ""
    };
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Usage: viwm{prefix}{mode} [-c PROGRAM]{suffix}"),
        )
    };
    let (mut command, mut startup) = (None, None);
    while let Some(flag) = args.next() {
        let option = match flag.to_str() {
            Some("-c" | "--command") if command.is_none() => &mut command,
            Some("--startup") if allow_startup && startup.is_none() => &mut startup,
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
    })
}

#[cfg(test)]
mod tests {
    use super::session_options;
    use std::ffi::OsString;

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
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn desktop_modes_accept_one_optional_startup_path() {
        for mode in ["", "--native"] {
            let parse = |args: &[&str]| session_options(mode, args.iter().map(OsString::from));
            assert!(parse(&[]).unwrap().startup.is_none());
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
                &["-c", "foot", "--command", "foot"],
            ] {
                assert!(parse(bad).is_err(), "{bad:?}");
            }
        }
    }
}
