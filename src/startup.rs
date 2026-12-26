use std::{
    ffi::{OsStr, OsString},
    io,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::Arc,
};

use smithay::reexports::{
    calloop::{generic::Generic, Interest, LoopHandle, Mode, PostAction, RegistrationToken},
    rustix::process::{pidfd_open, Pid, PidfdFlags},
};

use crate::{launch_route::LaunchPlacement, ViWm};

pub(crate) struct SessionChild(pub Child);

impl SessionChild {
    fn reap(&mut self) -> io::Result<ExitStatus> {
        self.0.wait()
    }
}

impl Drop for SessionChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn default_script(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    crate::appearance::config_directory(xdg, home).map(|path| path.join("init"))
}

pub(crate) fn resolve(explicit: Option<&OsStr>, disabled: bool) -> Option<OsString> {
    if disabled {
        eprintln!("Session startup script disabled.");
        return None;
    }
    if let Some(path) = explicit {
        return Some(path.to_owned());
    }
    let Some(path) = default_script(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    ) else {
        eprintln!("No default session init path (XDG_CONFIG_HOME and HOME unavailable).");
        return None;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => Some(path.into_os_string()),
        Ok(_) => {
            eprintln!("Session init is not a regular file: {path:?}");
            None
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!("Session init not found at {path:?}; skipping.");
            None
        }
        Err(error) => {
            eprintln!("Could not inspect session init {path:?}: {error}");
            None
        }
    }
}

pub(crate) fn run(state: &ViWm, path: Option<&OsStr>) {
    let Some(path) = path else { return };
    if let Err(error) = spawn(state, path) {
        eprintln!("Could not start session script {path:?}: {error}");
    }
}

/// Launch the explicitly chosen IME on one inherited socket, rather than
/// exposing keyboard-grabbing/injection globals to the public display.
pub(crate) fn run_ime(state: &mut ViWm, program: Option<&OsStr>) -> io::Result<()> {
    let Some(program) = program else {
        return Ok(());
    };
    let (server, child) = UnixStream::pair()?;
    let fd = child.as_raw_fd();
    if fd < 3 {
        return Err(io::Error::other("Could not allocate a private IME socket"));
    }
    state.enable_ime();
    let client = crate::state::ClientState {
        input_method: true,
        ..Default::default()
    };
    state
        .display_handle
        .insert_client(server, Arc::new(client))?;
    let mut command = wayland_command(state, program);
    command.env("WAYLAND_SOCKET", fd.to_string());
    // Only the spawned child clears close-on-exec on this endpoint. The
    // compositor and all subsequently launched regular apps keep it closed.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let result = watch(&state.loop_handle, command, |_, result| match result {
        Ok(status) => eprintln!("Input method exited: {status}"),
        Err(error) => eprintln!("Could not reap input method: {error}"),
    });
    drop(child);
    result.map(|_| ())
}

/// Parse an executable and argv without invoking a shell. Quotes and backslash
/// protect argument boundaries; shell expansion, redirection and pipelines are
/// intentionally not interpreted. This is also used to validate the config.
pub(crate) fn parse_program_command(text: &str) -> io::Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
    for ch in text.chars() {
        if ch == '\0' {
            return Err(invalid("command contains a NUL character"));
        }
        if escaped {
            word.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            } else {
                word.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if ch.is_whitespace() {
            if started {
                words.push(std::mem::take(&mut word));
                started = false;
            }
        } else {
            word.push(ch);
            started = true;
        }
    }
    if escaped || quote.is_some() {
        return Err(invalid("unterminated command quote or escape"));
    }
    if started {
        words.push(word);
    }
    if words.first().is_none_or(|program| program.is_empty()) {
        return Err(invalid("command executable is empty"));
    }
    Ok(words)
}

fn launcher_output_arg(program: &str, args: &[String], output: &str) -> Option<String> {
    // These launchers use distinct names for their documented monitor option.
    // Never guess switches for arbitrary executables or override an explicit
    // user-supplied monitor. The launch route still chooses app placement.
    let option = match std::path::Path::new(program).file_name()?.to_str()? {
        "fuzzel" => "--output",
        "wofi" => "--monitor",
        _ => return None,
    };
    if args.iter().any(|arg| {
        arg == "--"
            || arg.starts_with("-o") && !arg.starts_with("--")
            || arg == option
            || arg
                .strip_prefix(option)
                .is_some_and(|suffix| suffix.starts_with('='))
    }) {
        return None;
    }
    Some(format!("{option}={output}"))
}

pub(crate) fn launch_fuzzel(state: &mut ViWm, placement: Option<LaunchPlacement>) {
    if state.desktop_hidden || state.fuzzel_watch.is_some() || state.launcher_focus.is_some() {
        return;
    }
    let Some(words) = crate::appearance::launcher_command() else {
        state.command_error = Some("Launcher not configured");
        return;
    };
    let (program, args) = words.split_first().expect("validated launcher command");
    let mut command = wayland_command(state, program);
    command.args(args);
    if state.space.outputs().count() > 1 {
        if let Some(output) = state.active_output() {
            if let Some(arg) = launcher_output_arg(program, args, &output.name()) {
                command.arg(arg);
            }
        }
    }
    match state.prepare_launch_route(placement.unwrap_or(LaunchPlacement::Auto)) {
        Ok((socket, token)) => {
            command.env("WAYLAND_DISPLAY", socket);
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
        Err(error) => {
            state.command_error = Some("Could not prepare app launch");
            crate::error::report("Could not prepare app launch", &error);
            return;
        }
    }
    let result = watch(&state.loop_handle, command, |state, result| {
        state.fuzzel_watch = None;
        state.finish_launch_route(result.as_ref().is_ok_and(|status| status.success()));
        if let Err(error) = result {
            eprintln!("Could not reap launcher: {error}");
        }
    });
    match result {
        Ok(token) => state.fuzzel_watch = Some(token),
        Err(error) => {
            state.finish_launch_route(false);
            state.command_error = Some(match error.kind() {
                io::ErrorKind::NotFound => "Launcher not found",
                _ => "Could not start launcher",
            });
            eprintln!("Could not start launcher {program:?}: {error}");
        }
    }
}

/// The selector shares the existing launcher lifecycle and pidfd watch.
pub(crate) fn launch_window_picker(state: &mut ViWm) {
    if state.desktop_hidden
        || state.fuzzel_watch.is_some()
        || state.launcher_focus.is_some()
        || state.seat.get_pointer().unwrap().is_grabbed()
        || (state.seat.get_keyboard().unwrap().is_grabbed() && !state.ime_has_grab())
    {
        return;
    }
    if crate::appearance::launcher_command().is_none() {
        state.command_error = Some("Launcher not configured");
        return;
    }
    let entries = state.window_picker_entries();
    if entries.is_empty() {
        state.command_error = Some("No windows");
        return;
    }
    let result = spawn_window_picker(state, entries);
    match result {
        Ok(token) => state.fuzzel_watch = Some(token),
        Err(error) => {
            state.command_error = Some("Could not start window picker");
            eprintln!("Could not start window picker: {error}");
        }
    }
}

fn spawn_window_picker(
    state: &ViWm,
    entries: Vec<crate::window_picker::Entry>,
) -> io::Result<RegistrationToken> {
    let mut command = picker_command(state)?;
    let (input, mut output) = crate::window_picker::streams(&entries)?;
    command.stdin(Stdio::from(input));
    command.stdout(Stdio::from(output.try_clone()?));
    watch(&state.loop_handle, command, move |state, result| {
        state.fuzzel_watch = None;
        // Layer destruction and pidfd readiness can be dispatched in either
        // order; finish the transient focus before selecting an existing app.
        state.close_launcher();
        if result.as_ref().is_ok_and(|status| status.success()) && !state.desktop_hidden {
            match crate::window_picker::selection(&mut output, &entries) {
                Ok(Some(surface)) => state.select_picked_window(surface),
                Ok(None) => {}
                Err(error) => {
                    state.command_error = Some("Could not read window selection");
                    crate::error::report("Could not read window selection", &error);
                }
            }
        } else if let Err(error) = result {
            eprintln!("Could not reap window picker: {error}");
        }
    })
}

fn picker_command(state: &ViWm) -> io::Result<Command> {
    let words = crate::window_picker::command(
        crate::appearance::window_picker_command().as_deref(),
        crate::appearance::launcher_command()
            .as_deref()
            .ok_or_else(|| io::Error::other("Launcher not configured"))?,
    )?;
    let (program, args) = words.split_first().expect("validated picker");
    let mut command = wayland_command(state, program);
    command.args(args);
    if state.space.outputs().count() > 1 {
        if let Some(output) = state.active_output() {
            if let Some(arg) = launcher_output_arg(program, args, &output.name()) {
                command.arg(arg);
            }
        }
    }
    Ok(command)
}

pub(crate) fn launch_command_completion(state: &mut ViWm) {
    if state.desktop_hidden
        || state.fuzzel_watch.is_some()
        || state.launcher_focus.is_some()
        || state.seat.get_pointer().unwrap().is_grabbed()
        || (state.seat.get_keyboard().unwrap().is_grabbed() && !state.ime_has_grab())
    {
        return;
    }
    let Some(snapshot) = state.command_completion() else {
        return;
    };
    let result = spawn_command_completion(state, snapshot);
    match result {
        Ok(token) => state.fuzzel_watch = Some(token),
        Err(error) => {
            state.command_error = Some("Could not start command completion");
            crate::error::report("Could not start command completion", &error);
        }
    }
}

fn spawn_command_completion(
    state: &ViWm,
    snapshot: crate::input::CommandCompletion,
) -> io::Result<RegistrationToken> {
    let mut command = picker_command(state)?;
    let (input, mut output) =
        crate::window_picker::streams_for_rows(snapshot.rows.iter().map(String::as_str))?;
    command.stdin(Stdio::from(input));
    command.stdout(Stdio::from(output.try_clone()?));
    watch(&state.loop_handle, command, move |state, result| {
        state.fuzzel_watch = None;
        state.close_launcher();
        if result.as_ref().is_ok_and(|status| status.success()) && !state.desktop_hidden {
            match crate::window_picker::completion(&mut output, &snapshot.rows) {
                Ok(Some(row)) => state.apply_command_completion(snapshot, &row),
                Ok(None) => {}
                Err(error) => crate::error::report("Could not read command completion", &error),
            }
        } else if let Err(error) = result {
            crate::error::report("Could not reap command completion", &error);
        }
    })
}

/// Independent, optional terminal shortcut; never reuse the -c startup client.
pub(crate) fn launch_terminal(state: &mut ViWm) {
    let Some(words) = crate::appearance::terminal_command() else {
        return;
    };
    let (program, args) = words.split_first().expect("validated terminal command");
    let mut command = wayland_command(state, program);
    command.args(args);
    if let Err(error) = watch(&state.loop_handle, command, |_, result| {
        if let Err(error) = result {
            eprintln!("Could not reap terminal: {error}");
        }
    }) {
        state.command_error = Some("Could not start terminal");
        eprintln!("Could not start terminal {program:?}: {error}");
    }
}

pub(crate) fn stop_fuzzel(state: &mut ViWm) {
    if let Some(token) = state.fuzzel_watch.take() {
        state.loop_handle.remove(token);
    }
    state.finish_launch_route(false);
}

fn spawn(state: &ViWm, path: &OsStr) -> io::Result<()> {
    let absolute = std::path::absolute(path)?;
    watch(
        &state.loop_handle,
        wayland_command(state, &absolute),
        |_, result| match result {
            Ok(status) => eprintln!("Session startup script exited: {status}"),
            Err(error) => eprintln!("Could not reap session startup script: {error}"),
        },
    )?;
    eprintln!(
        "Session startup script started: {absolute:?} (WAYLAND_DISPLAY={:?})",
        state.socket_name
    );
    Ok(())
}

fn wayland_command(state: &ViWm, program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .env("VIWM_SESSION_DISPLAY", &state.socket_name)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("XDG_CURRENT_DESKTOP", "viwm")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .stdin(Stdio::null());
    command
}

fn watch(
    loop_handle: &LoopHandle<'static, ViWm>,
    mut command: Command,
    on_exit: impl FnOnce(&mut ViWm, io::Result<ExitStatus>) + 'static,
) -> io::Result<RegistrationToken> {
    let mut child = SessionChild(command.spawn()?);
    let pid = Pid::from_raw(child.0.id() as i32).expect("child PID is positive");
    let fd = pidfd_open(pid, PidfdFlags::empty())?;
    let mut on_exit = Some(on_exit);
    loop_handle
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            move |_, _, state| {
                // Only called once Linux reports the child has exited.
                if let Some(on_exit) = on_exit.take() {
                    on_exit(state, child.reap());
                }
                Ok(PostAction::Remove)
            },
        )
        .map_err(|error| io::Error::from(error.error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_command_preserves_arguments_without_shell_expansion() {
        let parse = |text| parse_program_command(text).unwrap();
        assert_eq!(parse("fuzzel"), ["fuzzel"]);
        assert_eq!(parse("wofi --show drun"), ["wofi", "--show", "drun"]);
        assert_eq!(
            parse(
                r#""/path with spaces/launcher" --prompt "Open an app" 'one\two' escaped\ space "" $HOME '*.desktop'"#
            ),
            [
                "/path with spaces/launcher",
                "--prompt",
                "Open an app",
                "one\\two",
                "escaped space",
                "",
                "$HOME",
                "*.desktop"
            ]
        );
        for invalid in ["", "   ", "'' a", "'unclosed", "abc\\", "\0"] {
            assert!(parse_program_command(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn launcher_monitor_option_is_specific_to_known_apps_and_respects_explicit_options() {
        let option = |program, args: &[&str]| {
            launcher_output_arg(
                program,
                &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
                "DP-1",
            )
        };
        assert_eq!(option("fuzzel", &[]).as_deref(), Some("--output=DP-1"));
        assert_eq!(
            option("/usr/bin/wofi", &["--show", "drun"]).as_deref(),
            Some("--monitor=DP-1")
        );
        assert_eq!(option("custom-launcher", &[]), None);
        assert_eq!(option("fuzzel", &["--output=HDMI-1"]), None);
        assert_eq!(option("wofi", &["--monitor", "HDMI-1"]), None);
        assert_eq!(option("wofi", &["-oHDMI-1"]), None);
        assert_eq!(option("wofi", &["--", "literal"]), None);
    }

    #[test]
    fn default_init_follows_xdg_and_home_without_river_fallback() {
        let path = |xdg: Option<&str>, home: Option<&str>| {
            default_script(xdg.map(OsStr::new), home.map(OsStr::new))
        };
        assert_eq!(
            path(Some("/xdg"), Some("/home/user")),
            Some(PathBuf::from("/xdg/viwm/init"))
        );
        assert_eq!(
            path(None, Some("/home/user")),
            Some(PathBuf::from("/home/user/.config/viwm/init"))
        );
        assert_eq!(path(Some("relative"), None), None);
        assert_eq!(
            resolve(Some(OsStr::new("explicit")), false),
            Some(OsString::from("explicit"))
        );
        assert_eq!(resolve(Some(OsStr::new("explicit")), true), None);
    }
}
