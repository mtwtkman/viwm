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

pub(crate) fn launch_fuzzel(state: &mut ViWm, placement: Option<LaunchPlacement>) {
    if state.desktop_hidden || state.fuzzel_watch.is_some() || state.launcher_focus.is_some() {
        return;
    }
    let mut command = wayland_command(state, "fuzzel");
    if state.space.outputs().count() > 1 {
        if let Some(output) = state.active_output() {
            command.arg(format!("--output={}", output.name()));
        }
    }
    match state.prepare_launch_route(placement.unwrap_or(LaunchPlacement::Auto)) {
        Ok(socket) => {
            command.env("WAYLAND_DISPLAY", socket);
        }
        Err(error) => {
            state.command_error = Some("Could not prepare app launch");
            eprintln!("Could not prepare app launch: {error}");
            return;
        }
    }
    let result = watch(&state.loop_handle, command, |state, result| {
        state.fuzzel_watch = None;
        state.finish_launch_route(result.as_ref().is_ok_and(|status| status.success()));
        if let Err(error) = result {
            eprintln!("Could not reap fuzzel: {error}");
        }
    });
    match result {
        Ok(token) => state.fuzzel_watch = Some(token),
        Err(error) => {
            state.finish_launch_route(false);
            state.command_error = Some(if error.kind() == io::ErrorKind::NotFound {
                "fuzzel not found"
            } else {
                "Could not start fuzzel"
            });
            eprintln!("Could not start fuzzel from PATH: {error}");
        }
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
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
