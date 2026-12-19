use smithay::backend::{
    session::{libseat::LibSeatSession, Session},
    udev::UdevBackend,
};
use smithay::reexports::{
    drm::{control::Device as ControlDevice, Device},
    rustix::fs::OFlags,
};
use std::os::fd::{AsFd, BorrowedFd};

struct ProbeDevice<'a>(BorrowedFd<'a>);

impl AsFd for ProbeDevice<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0
    }
}

impl Device for ProbeDevice<'_> {}
impl ControlDevice for ProbeDevice<'_> {}

fn inspect_kms(device: &ProbeDevice<'_>) -> std::io::Result<()> {
    let resources = device.resource_handles()?;
    println!("  CRTCs: {:?}", resources.crtcs());
    for &handle in resources.connectors() {
        let connector = device.get_connector(handle, false)?;
        println!("  Connector {handle:?}: {:?}", connector.state());
        for mode in connector.modes() {
            println!("    Mode: {mode:?}");
        }
    }
    Ok(())
}

pub fn probe() -> Result<(), Box<dyn std::error::Error>> {
    let (mut session, _notifier) = LibSeatSession::new()?;
    let seat = session.seat();
    let udev = UdevBackend::new(&seat)?;
    println!("Seat: {seat} (active: {})", session.is_active());

    let mut devices = udev.device_list().collect::<Vec<_>>();
    devices.sort_by(|a, b| a.1.cmp(b.1));
    if devices.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "No DRM devices found for the session seat",
        )
        .into());
    }

    for (id, path) in devices {
        println!("DRM device {id}: {}", path.display());
        let fd = session.open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )?;
        let result = inspect_kms(&ProbeDevice(fd.as_fd()));
        session.close(fd)?;
        result?;
    }

    Ok(())
}
