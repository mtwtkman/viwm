use smithay::backend::{
    allocator::{
        gbm::{GbmAllocator, GbmBufferFlags},
        Fourcc,
    },
    drm::{DrmDevice, DrmDeviceFd, DrmEvent, GbmBufferedSurface},
    egl::{EGLContext, EGLDisplay},
    renderer::{gles::GlesRenderer, Bind, Color32F, Frame, Renderer},
    session::{libseat::LibSeatSession, Session},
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
                let (mut drm, drm_notifier) = DrmDevice::new(drm_fd.clone(), false)?;
                println!("  Atomic KMS: {}", drm.is_atomic());
                let gbm = GbmDevice::new(drm_fd)?;
                // GBM owns the native display handle for the EGL display lifetime.
                let display = unsafe { EGLDisplay::new(gbm.clone())? };
                let context = EGLContext::new(&display)?;
                let mut renderer = unsafe { GlesRenderer::new(context)? };
                println!("  GBM/EGL/GLES initialized");
                let (connector, crtc, mode) = output;
                let surface = drm.create_surface(crtc, mode, &[connector])?;
                let allocator =
                    GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
                let formats = renderer.egl_context().dmabuf_render_formats();
                let mut buffered: GbmBufferedSurface<_, ()> = GbmBufferedSurface::new(
                    surface,
                    allocator,
                    &[Fourcc::Xrgb8888, Fourcc::Argb8888],
                    formats.iter().copied(),
                )?;
                println!("  DRM surface and scanout buffer initialized");
                let (mut buffer, _) = buffered.next_buffer()?;
                let size = (i32::from(mode.size().0), i32::from(mode.size().1)).into();
                let sync = {
                    let mut target = renderer.bind(&mut buffer)?;
                    let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
                    frame.clear(
                        Color32F::new(0.1, 0.3, 0.6, 1.0),
                        &[Rectangle::from_size(size)],
                    )?;
                    frame.finish()?
                };

                let mut event_loop = EventLoop::<Option<Result<(), String>>>::try_new()?;
                event_loop
                    .handle()
                    .insert_source(drm_notifier, move |event, _, state| match event {
                        DrmEvent::VBlank(handle) if handle == crtc => *state = Some(Ok(())),
                        DrmEvent::Error(err) => *state = Some(Err(err.to_string())),
                        _ => {}
                    })
                    .map_err(|err| std::io::Error::other(err.to_string()))?;
                buffered.queue_buffer(Some(sync), None, ())?;
                let deadline = Instant::now() + Duration::from_secs(3);
                let mut submitted = None;
                while submitted.is_none() && Instant::now() < deadline {
                    event_loop.dispatch(Duration::from_millis(100), &mut submitted)?;
                }
                match submitted {
                    Some(Ok(())) => {
                        buffered.frame_submitted()?;
                        println!("  Test frame presented");
                    }
                    Some(Err(err)) => return Err(std::io::Error::other(err).into()),
                    None => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "No page-flip event received",
                        )
                        .into())
                    }
                }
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
