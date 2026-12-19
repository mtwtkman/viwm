use smithay::backend::{
    allocator::{
        gbm::{GbmAllocator, GbmBufferFlags},
        Fourcc,
    },
    drm::{DrmDevice, DrmDeviceFd, GbmBufferedSurface},
    egl::{EGLContext, EGLDisplay},
    renderer::gles::GlesRenderer,
    session::{libseat::LibSeatSession, Session},
    udev::UdevBackend,
};
use smithay::reexports::{
    drm::{
        control::{connector, crtc, Device as ControlDevice, Mode, ModeTypeFlags},
        Device,
    },
    gbm::Device as GbmDevice,
    rustix::fs::OFlags,
};
use smithay::utils::DeviceFd;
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
        let initialized = match result {
            Ok(Some(output)) => (|| -> Result<_, Box<dyn std::error::Error>> {
                // Keep the original descriptor for libseat's explicit close.
                let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd.try_clone()?));
                let (mut drm, _drm_notifier) = DrmDevice::new(drm_fd.clone(), false)?;
                println!("  Atomic KMS: {}", drm.is_atomic());
                let gbm = GbmDevice::new(drm_fd)?;
                // GBM owns the native display handle for the EGL display lifetime.
                let display = unsafe { EGLDisplay::new(gbm.clone())? };
                let context = EGLContext::new(&display)?;
                let renderer = unsafe { GlesRenderer::new(context)? };
                println!("  GBM/EGL/GLES initialized");
                let (connector, crtc, mode) = output;
                let surface = drm.create_surface(crtc, mode, &[connector])?;
                let allocator =
                    GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
                let formats = renderer.egl_context().dmabuf_render_formats();
                let _buffered: GbmBufferedSurface<_, ()> = GbmBufferedSurface::new(
                    surface,
                    allocator,
                    &[Fourcc::Xrgb8888, Fourcc::Argb8888],
                    formats.iter().copied(),
                )?;
                println!("  DRM surface and scanout buffer initialized");
                Ok(Some(output))
            })(),
            Ok(None) => Ok(None),
            Err(err) => Err(err.into()),
        };
        session.close(fd)?;
        if let Some((connector, crtc, mode)) = initialized? {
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
