use smithay::backend::{
    session::{libseat::LibSeatSession, Session},
    udev::UdevBackend,
};
use smithay::reexports::{
    drm::{
        control::{connector, crtc, Device as ControlDevice, Mode, ModeTypeFlags},
        Device,
    },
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

fn select_output(
    device: &ProbeDevice<'_>,
) -> std::io::Result<Option<(connector::Handle, crtc::Handle, Mode)>> {
    let resources = device.resource_handles()?;
    println!("  CRTCs: {:?}", resources.crtcs());
    for &handle in resources.connectors() {
        let connector = device.get_connector(handle, false)?;
        println!("  Connector {handle:?}: {:?}", connector.state());
        if connector.state() != connector::State::Connected {
            continue;
        }
        let Some(mode) = connector
            .modes()
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| connector.modes().first())
            .copied()
        else {
            continue;
        };

        for &encoder_handle in connector.encoders() {
            let encoder = device.get_encoder(encoder_handle)?;
            let compatible = resources.filter_crtcs(encoder.possible_crtcs());
            if let Some(crtc) = encoder
                .crtc()
                .filter(|crtc| compatible.contains(crtc))
                .or_else(|| compatible.first().copied())
            {
                return Ok(Some((handle, crtc, mode)));
            }
        }
    }
    Ok(None)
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
        let result = select_output(&ProbeDevice(fd.as_fd()));
        session.close(fd)?;
        if let Some((connector, crtc, mode)) = result? {
            println!("Selected output: {connector:?}, CRTC: {crtc:?}, mode: {mode:?}");
            return Ok(());
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "No connected output with a compatible CRTC and mode",
    )
    .into())
}
