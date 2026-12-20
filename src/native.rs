use smithay::backend::{
    allocator::{
        dmabuf::Dmabuf,
        gbm::{GbmAllocator, GbmBufferFlags},
        Fourcc,
    },
    drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, GbmBufferedSurface},
    egl::{EGLContext, EGLDisplay},
    renderer::{gles::GlesRenderer, Bind, Color32F, Frame, Renderer},
    session::{
        libseat::{LibSeatSession, LibSeatSessionNotifier},
        Session,
    },
    udev::UdevBackend,
};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::{
    drm::{
        control::{connector, crtc, Device as ControlDevice, Mode, ModeTypeFlags},
        Device,
    },
    gbm::Device as GbmDevice,
    rustix::fs::OFlags,
};
use smithay::utils::{DeviceFd, Rectangle, Transform};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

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

struct NativeDevice {
    buffered: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, FrameId>,
    renderer: GlesRenderer,
    drm: DrmDevice,
    connector: connector::Handle,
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
    fn open(session: &LibSeatSession) -> RunResult<(SeatFd, Self, DrmDeviceNotifier)> {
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
            let Some((connector, crtc, mode)) = select_output(&ProbeDevice(device.as_fd()))? else {
                continue;
            };
            let drm_fd = DrmDeviceFd::new(DeviceFd::from(device.try_clone()?));
            let (mut drm, drm_notifier) = DrmDevice::new(drm_fd.clone(), false)?;
            println!("  Atomic KMS: {}", drm.is_atomic());
            let gbm = GbmDevice::new(drm_fd)?;
            // GBM owns the native display handle for the EGL display lifetime.
            let display = unsafe { EGLDisplay::new(gbm.clone())? };
            let context = EGLContext::new(&display)?;
            let renderer = unsafe { GlesRenderer::new(context)? };
            println!("  GBM/EGL/GLES initialized");
            let surface = drm.create_surface(crtc, mode, &[connector])?;
            let allocator =
                GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
            let formats = renderer.egl_context().dmabuf_render_formats();
            let buffered = GbmBufferedSurface::new(
                surface,
                allocator,
                &[Fourcc::Xrgb8888, Fourcc::Argb8888],
                formats.iter().copied(),
            )?;
            println!("  DRM surface and scanout buffer initialized");
            return Ok((
                fd,
                Self {
                    buffered,
                    renderer,
                    drm,
                    connector,
                    crtc,
                    mode,
                },
                drm_notifier,
            ));
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "No connected output with a compatible CRTC and mode",
        )
        .into())
    }

    fn size(&self) -> (i32, i32) {
        (i32::from(self.mode.size().0), i32::from(self.mode.size().1))
    }

    fn next_buffer(&mut self) -> RunResult<(Dmabuf, usize)> {
        let (buffer, age) = self.buffered.next_buffer()?;
        Ok((buffer, usize::from(age)))
    }
}

pub fn probe() -> RunResult {
    let (session, _notifier) = LibSeatSession::new()?;
    let (_fd, mut device, drm_notifier) = NativeDevice::open(&session)?;
    let (mut buffer, _) = device.next_buffer()?;
    let size = device.size().into();
    let sync = {
        let mut target = device.renderer.bind(&mut buffer)?;
        let mut frame = device
            .renderer
            .render(&mut target, size, Transform::Normal)?;
        frame.clear(
            Color32F::new(0.1, 0.3, 0.6, 1.0),
            &[Rectangle::from_size(size)],
        )?;
        frame.finish()?
    };

    let crtc = device.crtc;
    let mut event_loop = EventLoop::<Option<RunResult>>::try_new()?;
    event_loop
        .handle()
        .insert_source(drm_notifier, move |event, _, state| match event {
            DrmEvent::VBlank(handle) if handle == crtc => *state = Some(Ok(())),
            DrmEvent::Error(err) => *state = Some(Err(err.into())),
            _ => {}
        })
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let frame_id = FrameId(1);
    device.buffered.queue_buffer(Some(sync), None, frame_id)?;
    let mut submitted = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while submitted.is_none() && Instant::now() < deadline {
        event_loop.dispatch(
            deadline.saturating_duration_since(Instant::now()),
            &mut submitted,
        )?;
    }
    submitted.ok_or_else(flip_timeout)??;
    confirm_presented(frame_id, device.buffered.frame_submitted()?)?;
    println!("  Test frame presented");
    println!(
        "Selected output: {:?}, CRTC: {crtc:?}, mode: {:?}",
        device.connector, device.mode
    );
    Ok(())
}

fn flip_timeout() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "No page-flip event received")
}

mod smoke;
pub(crate) use smoke::run_native;
