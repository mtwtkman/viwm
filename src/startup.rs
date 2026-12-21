use std::{
    ffi::OsStr,
    io,
    process::{Child, Command, ExitStatus, Stdio},
};

use smithay::reexports::{
    calloop::{generic::Generic, Interest, LoopHandle, Mode, PostAction, RegistrationToken},
    rustix::process::{pidfd_open, Pid, PidfdFlags},
};

use crate::ViWm;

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

pub(crate) fn run(state: &ViWm, path: Option<&OsStr>) {
    let Some(path) = path else { return };
    if let Err(error) = spawn(state, path) {
        eprintln!("Could not start session script {path:?}: {error}");
    }
}

pub(crate) fn launch_fuzzel(state: &mut ViWm) {
    if state.desktop_hidden || state.fuzzel_watch.is_some() || state.launcher_focus.is_some() {
        return;
    }
    let result = watch(
        &state.loop_handle,
        wayland_command(state, "fuzzel"),
        |state, result| {
            state.fuzzel_watch = None;
            if let Err(error) = result {
                eprintln!("Could not reap fuzzel: {error}");
            }
        },
    );
    match result {
        Ok(token) => state.fuzzel_watch = Some(token),
        Err(error) => {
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
}

fn spawn(state: &ViWm, path: &OsStr) -> io::Result<()> {
    watch(
        &state.loop_handle,
        wayland_command(state, std::path::absolute(path)?),
        |_, result| match result {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("Session startup script exited: {status}"),
            Err(error) => eprintln!("Could not reap session startup script: {error}"),
        },
    )
    .map(|_| ())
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
