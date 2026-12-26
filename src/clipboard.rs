//! Opt-in RAM-only fallback for a disconnected clipboard owner.
use std::{
    collections::HashMap,
    fs::File,
    io::{self, ErrorKind, Read, Write},
    os::fd::OwnedFd,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use smithay::{
    input::Seat,
    reexports::{
        calloop::{
            generic::Generic,
            timer::{TimeoutAction, Timer},
            Interest, Mode, PostAction, RegistrationToken,
        },
        rustix::{
            fs::{fcntl_getfl, fcntl_setfl, fstat, FileType, OFlags},
            pipe::{pipe_with, PipeFlags},
        },
        wayland_server::Resource,
    },
    wayland::selection::{
        data_device::{
            clear_data_device_selection, request_data_device_client_selection,
            set_data_device_selection,
        },
        SelectionSource,
    },
};

use crate::{state::ClientState, ViWm};

const MAX_BYTES: usize = 128 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PASTES: usize = 4;

#[derive(Default)]
pub(crate) struct Clipboard {
    generation: u64,
    offer: Option<Offer>,
    capture: Option<(RegistrationToken, RegistrationToken)>,
    pastes: HashMap<u64, (RegistrationToken, RegistrationToken)>,
    next_paste: u64,
}

struct Offer {
    owner_gone: Arc<AtomicBool>,
    mime: String,
    data: Vec<u8>,
    started: bool,
    complete: bool,
    published: bool,
}

fn plain_text(mimes: &[String]) -> Option<&str> {
    if mimes.iter().any(|mime| {
        mime.eq_ignore_ascii_case("x-kde-passwordManagerHint")
            || mime.eq_ignore_ascii_case("x-kde-ignoreclipboard")
    }) {
        return None;
    }
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"]
        .into_iter()
        .find_map(|target| {
            mimes
                .iter()
                .find(|mime| mime.eq_ignore_ascii_case(target))
                .map(String::as_str)
        })
}

impl ViWm {
    pub(crate) fn track_clipboard(&mut self, source: Option<SelectionSource>, seat: &Seat<Self>) {
        self.retire_clipboard();
        if self.desktop_hidden {
            return;
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        let Some(source) = source else { return };
        let mimes = source.mime_types();
        let Some(mime) = plain_text(&mimes) else {
            return;
        };
        let Some(client) = seat
            .get_keyboard()
            .and_then(|kbd| kbd.current_focus())
            .and_then(|s| s.client())
        else {
            return;
        };
        let Some(owner) = client.get_data::<ClientState>() else {
            return;
        };
        clipboard.offer = Some(Offer {
            owner_gone: owner.disconnected.clone(),
            mime: mime.to_owned(),
            data: Vec::new(),
            started: false,
            complete: false,
            published: false,
        });
    }

    // Called after dispatch_clients: Smithay installs the selection after the
    // handler returns, and processes disconnects in the same event loop.
    pub(crate) fn advance_clipboard(&mut self) {
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        let Some(offer) = clipboard.offer.as_mut() else {
            return;
        };
        if self.desktop_hidden {
            return;
        }
        if offer.owner_gone.load(Ordering::Relaxed) {
            if offer.complete && !offer.published {
                offer.published = true;
                set_data_device_selection(
                    &self.display_handle,
                    &self.seat,
                    vec![offer.mime.clone()],
                    clipboard.generation,
                );
            }
        } else if !offer.started {
            offer.started = true;
            let mime = offer.mime.clone();
            if let Err(error) = self.start_capture(mime) {
                crate::error::report("Could not retain clipboard", &error);
            }
        }
    }

    fn start_capture(&mut self, mime: String) -> io::Result<()> {
        let Some(clipboard) = self.clipboard.as_ref() else {
            return Ok(());
        };
        let generation = clipboard.generation;
        let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
        let flags = fcntl_getfl(&reader)?;
        fcntl_setfl(&reader, flags | OFlags::NONBLOCK)?;
        let mut reader = File::from(reader);
        let poll_fd = reader.try_clone()?;
        let source = self.loop_handle.insert_source(
            Generic::new(poll_fd, Interest::READ, Mode::Level),
            move |_, _, state| {
                let Some(clipboard) = state.clipboard.as_mut() else {
                    return Ok(PostAction::Remove);
                };
                if clipboard.generation != generation {
                    return Ok(PostAction::Remove);
                }
                let Some(offer) = clipboard.offer.as_mut() else {
                    return Ok(PostAction::Remove);
                };
                let mut buf = [0u8; 8192];
                match reader.read(&mut buf) {
                    Ok(0) => {
                        offer.complete =
                            !offer.data.is_empty() && std::str::from_utf8(&offer.data).is_ok();
                    }
                    Ok(n) if n <= MAX_BYTES - offer.data.len() => {
                        offer.data.extend_from_slice(&buf[..n]);
                        return Ok(PostAction::Continue);
                    }
                    Err(e)
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                    {
                        return Ok(PostAction::Continue);
                    }
                    Err(error) => {
                        crate::error::report("Could not read retained clipboard offer", &error);
                    }
                    _ => {}
                }
                if !offer.complete {
                    offer.data = Vec::new();
                }
                if let Some((_, timer)) = clipboard.capture.take() {
                    state.loop_handle.remove(timer);
                }
                state.advance_clipboard();
                Ok(PostAction::Remove)
            },
        );
        let source = source.map_err(|error| io::Error::from(error.error))?;
        let timer =
            self.loop_handle
                .insert_source(Timer::from_duration(TIMEOUT), move |_, _, state| {
                    let Some(clipboard) = state.clipboard.as_mut() else {
                        return TimeoutAction::Drop;
                    };
                    if clipboard.generation != generation {
                        return TimeoutAction::Drop;
                    }
                    if let Some((source, _)) = clipboard.capture.take() {
                        state.loop_handle.remove(source);
                    }
                    clipboard.offer = None;
                    TimeoutAction::Drop
                });
        let timer = match timer {
            Ok(timer) => timer,
            Err(error) => {
                self.loop_handle.remove(source);
                return Err(io::Error::from(error.error));
            }
        };
        if request_data_device_client_selection(&self.seat, mime, writer).is_err() {
            // The owner may already have disconnected or replaced its offer.
            self.loop_handle.remove(source);
            self.loop_handle.remove(timer);
            return Ok(());
        }
        if let Some(clipboard) = self.clipboard.as_mut() {
            clipboard.capture = Some((source, timer));
        } else {
            self.loop_handle.remove(source);
            self.loop_handle.remove(timer);
        }
        Ok(())
    }

    pub(crate) fn retire_clipboard(&mut self) {
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        clipboard.generation = clipboard.generation.wrapping_add(1);
        clipboard.offer = None;
        if let Some((source, timer)) = clipboard.capture.take() {
            self.loop_handle.remove(source);
            self.loop_handle.remove(timer);
        }
        for (_, (source, timer)) in clipboard.pastes.drain() {
            self.loop_handle.remove(source);
            self.loop_handle.remove(timer);
        }
    }

    pub(crate) fn clear_retained_clipboard(&mut self) {
        let published = self
            .clipboard
            .as_ref()
            .and_then(|c| c.offer.as_ref())
            .is_some_and(|o| o.published);
        self.retire_clipboard();
        if published {
            clear_data_device_selection(&self.display_handle, &self.seat);
        }
    }

    pub(crate) fn paste_retained_clipboard(&mut self, mime: &str, fd: OwnedFd, generation: u64) {
        if self.desktop_hidden {
            return;
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        if clipboard.generation != generation
            || clipboard.pastes.len() >= MAX_PASTES
            || !clipboard
                .offer
                .as_ref()
                .is_some_and(|o| o.published && o.mime == mime)
        {
            return;
        }
        // Wayland clients normally pass an anonymous pipe. Only accept pipes
        // to avoid blocking the compositor on unrelated types of client FD.
        if !fstat(&fd).is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Fifo) {
            return;
        }
        let Ok(flags) = fcntl_getfl(&fd) else { return };
        if fcntl_setfl(&fd, flags | OFlags::NONBLOCK).is_err() {
            return;
        }
        let mut stream = File::from(fd);
        let Ok(poll_fd) = stream.try_clone() else {
            return;
        };
        clipboard.next_paste = clipboard.next_paste.wrapping_add(1);
        let id = clipboard.next_paste;
        let mut offset = 0;
        let source = self.loop_handle.insert_source(
            Generic::new(poll_fd, Interest::WRITE, Mode::Level),
            move |_, _, state| {
                let Some(clipboard) = state.clipboard.as_mut() else {
                    return Ok(PostAction::Remove);
                };
                let Some(offer) = clipboard
                    .offer
                    .as_ref()
                    .filter(|_| clipboard.generation == generation)
                else {
                    return Ok(PostAction::Remove);
                };
                let data = &offer.data;
                match stream.write(&data[offset..]) {
                    Ok(n) if n > 0 && offset + n < data.len() => {
                        offset += n;
                        return Ok(PostAction::Continue);
                    }
                    Err(e)
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                    {
                        return Ok(PostAction::Continue);
                    }
                    Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
                    Err(error) => {
                        crate::error::report("Could not write retained clipboard offer", &error);
                    }
                    _ => {}
                }
                if let Some((_, timer)) = clipboard.pastes.remove(&id) {
                    state.loop_handle.remove(timer);
                }
                Ok(PostAction::Remove)
            },
        );
        let Ok(source) = source else { return };
        let timer =
            self.loop_handle
                .insert_source(Timer::from_duration(TIMEOUT), move |_, _, state| {
                    if let Some((source, _)) = state
                        .clipboard
                        .as_mut()
                        .and_then(|clipboard| clipboard.pastes.remove(&id))
                    {
                        state.loop_handle.remove(source);
                    }
                    TimeoutAction::Drop
                });
        let Ok(timer) = timer else {
            self.loop_handle.remove(source);
            return;
        };
        clipboard.pastes.insert(id, (source, timer));
    }
}

#[cfg(test)]
mod tests {
    use super::plain_text;

    #[test]
    fn retains_only_unmarked_plain_text() {
        let mime = |m: &[&str]| m.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(plain_text(&mime(&["image/png"])), None);
        assert_eq!(
            plain_text(&mime(&["text/plain", "text/plain;charset=UTF-8"])),
            Some("text/plain;charset=UTF-8")
        );
        for hint in ["x-kde-passwordManagerHint", "x-kde-ignoreclipboard"] {
            assert_eq!(plain_text(&mime(&["text/plain", hint])), None);
        }
    }
}
