//! Physical link status, refreshed from Linux RTMGRP_LINK events only.
use std::{
    cell::RefCell,
    fs, io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    rc::Rc,
    thread,
};

use smithay::reexports::calloop::{
    channel::{channel, Event, Sender},
    generic::Generic,
    Interest, LoopHandle, Mode, PostAction,
};

use crate::ViWm;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Network {
    Wired,
    Wifi,
    Offline,
}

fn attribute(path: &Path, name: &str) -> Option<String> {
    fs::read_to_string(path.join(name)).ok()
}

fn snapshot_at(root: &Path) -> io::Result<Option<Network>> {
    let mut status = None;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let wireless = path.join("wireless").exists() || path.join("phy80211").exists();
        // Ignore loopback, veth, tunnels and bridges. A physical Ethernet
        // or USB network adapter has a parent device in sysfs.
        let physical = wireless
            || (path.join("device").exists()
                && attribute(&path, "type")
                    .as_deref()
                    .is_some_and(|v| v.trim() == "1"));
        if !physical {
            continue;
        }
        let up = attribute(&path, "operstate")
            .as_deref()
            .is_some_and(|v| matches!(v.trim(), "up" | "unknown"));
        let carrier = attribute(&path, "carrier")
            .as_deref()
            .is_some_and(|v| v.trim() == "1");
        if up && carrier {
            if !wireless {
                return Ok(Some(Network::Wired));
            }
            status = Some(Network::Wifi);
        } else if status.is_none() {
            status = Some(Network::Offline);
        }
    }
    Ok(status)
}

fn snapshot() -> io::Result<Option<Network>> {
    snapshot_at(Path::new("/sys/class/net"))
}

fn subscribe() -> io::Result<OwnedFd> {
    // A local, receive-only routing netlink socket. No packet probes or
    // network changes are sent, and no timer or external command is needed.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // sockaddr_nl is a plain C address; zero chooses a kernel-assigned port.
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address.nl_groups = libc::RTMGRP_LINK as u32;
    if unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&address as *const libc::sockaddr_nl).cast(),
            std::mem::size_of_val(&address) as libc::socklen_t,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// Drain a bounded batch. Lost multicast messages also require a fresh
/// snapshot. Level-triggered readiness handles larger batches on the next turn.
fn drain(fd: &impl AsRawFd) -> io::Result<bool> {
    let mut buffer = [0u8; 8192];
    let mut changed = false;
    for _ in 0..32 {
        let received = unsafe {
            libc::recv(
                fd.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if received > 0 {
            changed = true;
            continue;
        }
        if received == 0 {
            return Ok(changed);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::WouldBlock => return Ok(changed),
            io::ErrorKind::Interrupted => continue,
            _ if error.raw_os_error() == Some(libc::ENOBUFS) => {
                changed = true;
            }
            _ => return Err(error),
        }
    }
    Ok(changed)
}

#[derive(Default)]
struct Refresh {
    running: bool,
    dirty: bool,
    stopped: bool,
}

impl Refresh {
    fn request(&mut self) -> bool {
        if self.stopped {
            return false;
        }
        if self.running {
            self.dirty = true;
            false
        } else {
            self.running = true;
            true
        }
    }

    fn complete(&mut self) -> bool {
        self.running = false;
        std::mem::take(&mut self.dirty)
    }

    fn start(&mut self, tx: &Sender<io::Result<Option<Network>>>) {
        if !self.request() {
            return;
        }
        let tx = tx.clone();
        if let Err(error) = thread::Builder::new()
            .name("viwm-net".into())
            .spawn(move || {
                let _ = tx.send(snapshot());
            })
        {
            self.running = false;
            eprintln!("Could not refresh network status: {error}");
        }
    }
}

pub(crate) fn watch(handle: &LoopHandle<'static, ViWm>, state: &mut ViWm) -> io::Result<()> {
    let socket = subscribe()?;
    // Subscribe first so link changes during this initial, pre-loop read
    // remain queued. Subsequent sysfs reads happen off the compositor loop.
    let initial = snapshot()?;
    let refresh = Rc::new(RefCell::new(Refresh::default()));
    let (tx, rx) = channel();
    let completion = refresh.clone();
    let retry = tx.clone();
    let receiver = handle
        .insert_source(rx, move |event, _, state| {
            if let Event::Msg(result) = event {
                let mut refresh = completion.borrow_mut();
                if refresh.stopped {
                    return;
                }
                if refresh.complete() {
                    refresh.start(&retry);
                } else {
                    match result {
                        Ok(value) => state.network = value,
                        Err(error) => {
                            state.network = None;
                            eprintln!("Network status unavailable: {error}");
                        }
                    }
                }
            }
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    if let Err(error) = handle.insert_source(
        Generic::new(socket, Interest::READ, Mode::Level),
        move |_, socket, state| {
            match drain(&**socket) {
                Ok(true) => refresh.borrow_mut().start(&tx),
                Ok(false) => {}
                Err(error) => {
                    refresh.borrow_mut().stopped = true;
                    state.network = None;
                    eprintln!("Network monitor stopped: {error}");
                    return Ok(PostAction::Remove);
                }
            }
            Ok(PostAction::Continue)
        },
    ) {
        handle.remove(receiver);
        return Err(io::Error::other(error.to_string()));
    }
    state.network = initial;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{snapshot_at, Network, Refresh};
    use std::{fs, path::Path};

    fn fixture(root: &Path, name: &str, marker: Option<&str>, operstate: &str, carrier: &str) {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        if let Some(marker) = marker {
            fs::create_dir_all(path.join(marker)).unwrap();
        }
        fs::write(path.join("type"), "1\n").unwrap();
        fs::write(path.join("operstate"), operstate).unwrap();
        fs::write(path.join("carrier"), carrier).unwrap();
    }

    #[test]
    fn physical_links_show_wifi_wired_or_disconnected_not_virtual_interfaces() {
        let root = std::env::temp_dir().join(format!("viwm-net-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fixture(&root, "veth9", None, "up", "1");
        assert_eq!(snapshot_at(&root).unwrap(), None);
        fixture(&root, "wlan0", Some("phy80211"), "down", "0");
        assert_eq!(snapshot_at(&root).unwrap(), Some(Network::Offline));
        fixture(&root, "wlan0", Some("phy80211"), "up", "1");
        assert_eq!(snapshot_at(&root).unwrap(), Some(Network::Wifi));
        fixture(&root, "eth0", Some("device"), "up", "1");
        assert_eq!(snapshot_at(&root).unwrap(), Some(Network::Wired));
        fixture(&root, "eth0", Some("device"), "down", "0");
        assert_eq!(snapshot_at(&root).unwrap(), Some(Network::Wifi));
        fs::remove_dir_all(root.join("wlan0")).unwrap();
        assert_eq!(snapshot_at(&root).unwrap(), Some(Network::Offline));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn event_socket_drains_ready_datagrams_and_never_waits_on_an_empty_socket() {
        use std::os::unix::net::UnixDatagram;
        let (reader, writer) = UnixDatagram::pair().unwrap();
        assert!(!super::drain(&reader).unwrap());
        writer.send(b"first local notification").unwrap();
        writer.send(b"second local notification").unwrap();
        assert!(super::drain(&reader).unwrap());
        assert!(!super::drain(&reader).unwrap());
    }

    #[test]
    fn event_bursts_request_at_most_one_followup_read() {
        let mut refresh = Refresh::default();
        assert!(refresh.request());
        for _ in 0..10 {
            assert!(!refresh.request());
        }
        assert!(refresh.complete());
        assert!(refresh.request());
        assert!(!refresh.complete());
        assert!(refresh.request());
    }
}
