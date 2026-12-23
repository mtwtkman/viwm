use smithay::backend::{
    allocator::{
        dmabuf::Dmabuf,
        gbm::{GbmAllocator, GbmBufferFlags},
        Fourcc,
    },
    drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier, GbmBufferedSurface},
    egl::{EGLContext, EGLDisplay},
    renderer::gles::GlesRenderer,
    session::{
        libseat::{LibSeatSession, LibSeatSessionNotifier},
        Session,
    },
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

struct OutputDevice<'a>(BorrowedFd<'a>);

impl AsFd for OutputDevice<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0
    }
}

impl Device for OutputDevice<'_> {}
impl ControlDevice for OutputDevice<'_> {}

fn select_output(
    device: &OutputDevice<'_>,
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

type RunResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameId(u64);

fn confirm_presented(expected: FrameId, submitted: Option<FrameId>) -> std::io::Result<()> {
    if submitted == Some(expected) {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "page flip did not confirm the queued frame",
        ))
    }
}

// One DRM device and GLES context can serve more than one CRTC. Keep
// scanout buffers separate from GPU ownership so another output need not
// create a second renderer or open a second libseat descriptor.
struct NativeDevice {
    renderer: GlesRenderer,
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
}

struct NativeOutput {
    buffered: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, FrameId>,
    crtc: crtc::Handle,
    mode: Mode,
}

struct SeatFd {
    session: LibSeatSession,
    fd: Option<std::os::fd::OwnedFd>,
}

impl Drop for SeatFd {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.take() {
            if let Err(err) = self.session.close(fd) {
                eprintln!("Could not close DRM device through libseat: {err}");
            }
        }
    }
}

impl NativeDevice {
    fn open(
        session: &LibSeatSession,
    ) -> RunResult<(SeatFd, Self, NativeOutput, DrmDeviceNotifier)> {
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
            let mut fd = SeatFd {
                session: session.clone(),
                fd: None,
            };
            fd.fd = Some(fd.session.open(
                path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )?);
            let device = fd.fd.as_ref().unwrap();
            let Some((connector, crtc, mode)) = select_output(&OutputDevice(device.as_fd()))?
            else {
                continue;
            };
            let drm_fd = DrmDeviceFd::new(DeviceFd::from(device.try_clone()?));
            let (drm, drm_notifier) = DrmDevice::new(drm_fd.clone(), false)?;
            println!("  Atomic KMS: {}", drm.is_atomic());
            let gbm = GbmDevice::new(drm_fd)?;
            // GBM owns the native display handle for the EGL display lifetime.
            let display = unsafe { EGLDisplay::new(gbm.clone())? };
            let context = EGLContext::new(&display)?;
            let renderer = unsafe { GlesRenderer::new(context)? };
            println!("  GBM/EGL/GLES initialized");
            let mut device = Self { renderer, drm, gbm };
            let output = device.create_output(connector, crtc, mode)?;
            return Ok((fd, device, output, drm_notifier));
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "No connected output with a compatible CRTC and mode",
        )
        .into())
    }

    fn create_output(
        &mut self,
        connector: connector::Handle,
        crtc: crtc::Handle,
        mode: Mode,
    ) -> RunResult<NativeOutput> {
        let surface = self.drm.create_surface(crtc, mode, &[connector])?;
        let allocator = GbmAllocator::new(
            self.gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        );
        let formats = self.renderer.egl_context().dmabuf_render_formats();
        let buffered = GbmBufferedSurface::new(
            surface,
            allocator,
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            formats.iter().copied(),
        )?;
        println!("  DRM surface and scanout buffer initialized");
        Ok(NativeOutput {
            buffered,
            crtc,
            mode,
        })
    }
}

impl NativeOutput {
    fn size(&self) -> (i32, i32) {
        (i32::from(self.mode.size().0), i32::from(self.mode.size().1))
    }

    fn next_buffer(&mut self) -> RunResult<(Dmabuf, usize)> {
        let (buffer, age) = self.buffered.next_buffer()?;
        Ok((buffer, usize::from(age)))
    }
}

fn flip_timeout() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "No page-flip event received")
}

mod session;
pub(crate) use session::run_native;
