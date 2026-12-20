#![allow(irrefutable_let_patterns)]

mod handlers;

mod input;
mod layout;
mod native;
mod state;
mod toolbar;
mod winit;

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

    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    match first.as_deref().and_then(|arg| arg.to_str()) {
        Some("--native-probe") => return native::probe(),
        Some("--native-smoke") => {
            let command = smoke_command(args)?;
            return native::run_smoke(&command);
        }
        _ => {}
    }

    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;

    let display: Display<ViWm> = Display::new()?;
    let display_handle = display.handle();
    let state = ViWm::new(&mut event_loop, display, "winit");

    let mut data = CalloopData {
        state,
        display_handle,
    };

    crate::winit::init_winit(&mut event_loop, &mut data)?;

    let command = match (first.as_deref(), args.next()) {
        (Some(flag), Some(command)) if flag == "-c" || flag == "--command" => command,
        _ => "foot".into(),
    };
    std::process::Command::new(command).spawn().ok();

    event_loop.run(None, &mut data, move |_| {
        // ViWm is running
    })?;

    Ok(())
}

fn smoke_command(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> std::io::Result<std::ffi::OsString> {
    let error = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Usage: viwm --native-smoke [-c PROGRAM]",
        )
    };
    let Some(flag) = args.next() else {
        return Ok("foot".into());
    };
    if flag != "-c" && flag != "--command" {
        return Err(error());
    }
    let command = args
        .next()
        .filter(|arg| !arg.is_empty())
        .ok_or_else(error)?;
    if args.next().is_some() {
        return Err(error());
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::smoke_command;
    use std::ffi::OsString;

    #[test]
    fn native_smoke_accepts_only_one_executable() {
        let parse = |args: &[&str]| smoke_command(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), "foot");
        assert_eq!(
            parse(&["-c", "weston-terminal"]).unwrap(),
            "weston-terminal"
        );
        for bad in [&["-c"][..], &["-c", ""], &["--oops"], &["-c", "foot", "-L"]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
