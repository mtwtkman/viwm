//! Errors at the compositor's initialization and Wayland transport boundaries.
//! Keep the original error as a source; these paths are not called per frame.
use std::{error::Error, ffi::OsString, fmt, io};

use smithay::{
    input::keyboard,
    reexports::{calloop, wayland_server::BindError},
};

#[derive(Debug)]
pub(crate) enum InitError {
    Keyboard(keyboard::Error),
    StartClient {
        program: OsString,
        source: io::Error,
    },
    ReadKeymap {
        path: OsString,
        source: io::Error,
    },
    Keymap(keyboard::Error),
    Socket(BindError),
    RegisterListener(calloop::Error),
    RegisterDisplay(calloop::Error),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keyboard(_) => f.write_str("Could not initialize keyboard"),
            Self::StartClient { program, .. } => {
                write!(f, "Could not start initial client {program:?}")
            }
            Self::ReadKeymap { path, .. } => write!(f, "Could not read XKB file {path:?}"),
            Self::Keymap(_) => f.write_str("Invalid XKB keymap"),
            Self::Socket(_) => f.write_str("Could not create Wayland listening socket"),
            Self::RegisterListener(_) => f.write_str("Could not register Wayland listening socket"),
            Self::RegisterDisplay(_) => f.write_str("Could not register Wayland display"),
        }
    }
}

impl Error for InitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(match self {
            Self::Keyboard(source) | Self::Keymap(source) => source,
            Self::ReadKeymap { source, .. } | Self::StartClient { source, .. } => source,
            Self::Socket(source) => source,
            Self::RegisterListener(source) | Self::RegisterDisplay(source) => source,
        })
    }
}

/// Failure to allocate/register an isolated application launch route.
#[derive(Debug)]
pub(crate) enum LaunchRouteError {
    Capacity,
    Socket(BindError),
    Register(calloop::Error),
}

impl fmt::Display for LaunchRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capacity => f.write_str("Too many active launch displays"),
            Self::Socket(_) => f.write_str("Could not create launch display"),
            Self::Register(_) => f.write_str("Could not register launch display"),
        }
    }
}

impl Error for LaunchRouteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Capacity => None,
            Self::Socket(source) => Some(source),
            Self::Register(source) => Some(source),
        }
    }
}

/// A display-wide dispatch failure cannot safely be treated as a client error.
#[derive(Debug)]
pub(crate) struct WaylandDispatchError(pub io::Error);

impl fmt::Display for WaylandDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Could not dispatch Wayland clients")
    }
}

impl Error for WaylandDispatchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

/// A failed display flush is unrelated to KMS and cannot be fixed by rebuilding it.
#[derive(Debug)]
pub(crate) struct WaylandFlushError(pub io::Error);

impl fmt::Display for WaylandFlushError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Could not flush Wayland clients")
    }
}

impl Error for WaylandFlushError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

pub(crate) fn report(prefix: &str, error: &dyn Error) {
    eprintln!("{prefix}: {error}");
    let mut source = error.source();
    while let Some(cause) = source {
        eprintln!("  caused by: {cause}");
        source = cause.source();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_failure_preserves_its_semantic_cause() {
        let error = InitError::Socket(BindError::PermissionDenied);
        assert!(matches!(
            error.source().unwrap().downcast_ref::<BindError>(),
            Some(BindError::PermissionDenied)
        ));
        assert_eq!(
            error.to_string(),
            "Could not create Wayland listening socket"
        );
    }

    #[test]
    fn launch_error_preserves_its_source() {
        let error = LaunchRouteError::Socket(BindError::AlreadyInUse);
        assert!(matches!(
            error.source().unwrap().downcast_ref::<BindError>(),
            Some(BindError::AlreadyInUse)
        ));
        let error = InitError::StartClient {
            program: "missing".into(),
            source: io::Error::from_raw_os_error(libc::ENOENT),
        };
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(libc::ENOENT)
        );
    }

    #[test]
    fn dispatch_failure_preserves_errno() {
        let error = WaylandDispatchError(io::Error::from_raw_os_error(libc::EIO));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(libc::EIO)
        );
    }
}
