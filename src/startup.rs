use std::{
    ffi::OsStr,
    io,
    process::{Child, Command, ExitStatus, Stdio},
};

use smithay::reexports::{
    calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction},
    rustix::process::{pidfd_open, Pid, PidfdFlags},
};

use crate::{CalloopData, ViWm};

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

pub(crate) fn run(event_loop: &EventLoop<CalloopData>, state: &ViWm, path: Option<&OsStr>) {
    let Some(path) = path else { return };
    if let Err(error) = spawn(event_loop, state, path) {
        eprintln!("Could not start session script {path:?}: {error}");
    }
}

fn spawn(event_loop: &EventLoop<CalloopData>, state: &ViWm, path: &OsStr) -> io::Result<()> {
    let mut child = SessionChild(
        Command::new(std::path::absolute(path)?)
            .env("WAYLAND_DISPLAY", &state.socket_name)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "viwm")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .spawn()?,
    );
    let pid = Pid::from_raw(child.0.id() as i32).expect("child PID is positive");
    let fd = pidfd_open(pid, PidfdFlags::empty())?;
    event_loop
        .handle()
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            move |_, _, _| {
                // Only called once Linux reports the script process has exited.
                match child.reap() {
                    Ok(status) if status.success() => {}
                    Ok(status) => eprintln!("Session startup script exited: {status}"),
                    Err(error) => eprintln!("Could not reap session startup script: {error}"),
                }
                Ok(PostAction::Remove)
            },
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}
