use smithay::backend::{
    session::{libseat::LibSeatSession, Session},
    udev::UdevBackend,
};
use smithay::reexports::rustix::fs::OFlags;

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
        session.close(fd)?;
        println!("  Device access verified");
    }

    Ok(())
}
