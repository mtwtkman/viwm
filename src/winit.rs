use std::{cell::RefCell, error::Error, fmt, rc::Rc, time::Duration};

use smithay::{
    backend::{
        renderer::damage::OutputDamageTracker,
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::EventLoop,
    utils::{Rectangle, Transform},
};

use crate::{
    cursor::CursorRenderer,
    toolbar::{DesktopOverlay, Toolbar},
    ViWm,
};

#[cfg(feature = "test-privacy-shield")]
mod dual;

#[derive(Clone, Default)]
pub(crate) struct NestedFailure(Rc<RefCell<Option<Box<dyn Error>>>>);

impl NestedFailure {
    // Store only the first failure, without polling or locking on healthy frames.
    pub(crate) fn record(&self, error: impl Error + 'static) {
        let mut failure = self.0.borrow_mut();
        if failure.is_none() {
            *failure = Some(Box::new(error));
        }
    }

    pub(crate) fn finish(&self) -> Result<(), Box<dyn Error>> {
        match self.0.borrow_mut().take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

#[derive(Debug)]
enum NestedStage {
    Bind,
    Cursor,
    Toolbar,
    Render,
    Submit,
}

#[derive(Debug)]
struct NestedFrameError {
    stage: NestedStage,
    source: Box<dyn Error>,
}

impl NestedFrameError {
    fn new(stage: NestedStage, source: impl Error + 'static) -> Self {
        Self {
            stage,
            source: Box::new(source),
        }
    }
}

impl fmt::Display for NestedFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.stage {
            NestedStage::Bind => "Could not bind nested framebuffer",
            NestedStage::Cursor => "Could not render nested cursor",
            NestedStage::Toolbar => "Could not render nested toolbar",
            NestedStage::Render => "Could not render nested frame",
            NestedStage::Submit => "Could not submit nested frame",
        })
    }
}

impl Error for NestedFrameError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

pub(crate) fn init_winit(
    event_loop: &mut EventLoop<ViWm>,
    state: &mut ViWm,
) -> Result<NestedFailure, Box<dyn std::error::Error>> {
    let failure = NestedFailure::default();
    #[cfg(feature = "test-privacy-shield")]
    if std::env::var_os("VIWM_TEST_DUAL_OUTPUT").is_some_and(|value| value == "1") {
        dual::init(event_loop, state)?;
        return Ok(failure);
    }
    let (mut backend, winit) = winit::init()?;

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };

    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Smithay".into(),
            model: "Winit".into(),
        },
    );
    let _global = output.create_global::<ViWm>(&state.display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    state.register_output(&output, (0, 0).into());

    let mut damage_tracker = OutputDamageTracker::from_output(&output);
    let mut toolbar = Toolbar::default();
    let mut cursor = CursorRenderer::default();
    backend.window().set_cursor_visible(false);

    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);

    let on_failure = failure.clone();
    let mut failed = false;
    #[cfg(feature = "test-privacy-shield")]
    let inject_failure =
        std::env::var_os("VIWM_TEST_NESTED_RENDER_FAILURE").is_some_and(|value| value == "1");
    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| {
            if failed {
                return;
            }
            match event {
                WinitEvent::Resized { size, .. } => {
                    output.change_current_state(
                        Some(Mode {
                            size,
                            refresh: 60_000,
                        }),
                        None,
                        None,
                        None,
                    );
                    state.retile();
                    state.arrange_launcher(&output);
                    state.resize_lock_surface(&output, size.to_logical(1));
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Redraw => {
                    let result = (|| -> Result<(), NestedFrameError> {
                        #[cfg(feature = "test-privacy-shield")]
                        if inject_failure {
                            return Err(NestedFrameError::new(
                                NestedStage::Bind,
                                std::io::Error::other("injected nested render failure"),
                            ));
                        }
                        let size = backend.window_size();
                        let damage = Rectangle::from_size(size);

                        state.space.refresh();
                        state.validate_pick();
                        state.popups.cleanup();
                        let mut lock_frame = None;
                        {
                            let (renderer, mut framebuffer) = backend.bind().map_err(|source| {
                                NestedFrameError::new(NestedStage::Bind, source)
                            })?;
                            if state.desktop_hidden {
                                let (frame, elements) =
                                    state.lock_elements(renderer, &output, size.to_logical(1));
                                damage_tracker
                                    .render_output(
                                        renderer,
                                        &mut framebuffer,
                                        0,
                                        &elements,
                                        [0.0, 0.0, 0.0, 1.0],
                                    )
                                    .map_err(|source| {
                                        NestedFrameError::new(NestedStage::Render, source)
                                    })?;
                                lock_frame = frame;
                            } else {
                                let mut overlays =
                                    cursor.elements(renderer, state, &output).map_err(
                                        |source| NestedFrameError::new(NestedStage::Cursor, source),
                                    )?;
                                state.append_layer_overlays(renderer, &output, &mut overlays);
                                let bar = toolbar
                                    .elements(renderer, size.w, size.h, state, &output)
                                    .map_err(|source| {
                                        NestedFrameError::new(NestedStage::Toolbar, source)
                                    })?;
                                overlays
                                    .extend(bar.into_iter().flatten().map(DesktopOverlay::Memory));
                                state.append_desktop(renderer, &output, &mut overlays);
                                damage_tracker
                                    .render_output(
                                        renderer,
                                        &mut framebuffer,
                                        0,
                                        &overlays,
                                        [0.1, 0.1, 0.1, 1.0],
                                    )
                                    .map_err(|source| {
                                        NestedFrameError::new(NestedStage::Render, source)
                                    })?;
                            }
                        }
                        backend
                            .submit(Some(&[damage]))
                            .map_err(|source| NestedFrameError::new(NestedStage::Submit, source))?;
                        if let Some(frame) = lock_frame {
                            if let Some(surface) = &frame.callback_surface {
                                smithay::desktop::utils::send_frames_surface_tree(
                                    surface,
                                    &output,
                                    state.start_time.elapsed(),
                                    Some(Duration::ZERO),
                                    |_, _| Some(output.clone()),
                                );
                            }
                            // This backend only exposes the protocol in the nested CI fixture.
                            state.lock_frame_presented(frame);
                        }

                        if !state.desktop_hidden {
                            state.launcher_frame(&output);
                            state.cursor_frame(&output);
                            state.space.elements_for_output(&output).for_each(|window| {
                                window.send_frame(
                                    &output,
                                    state.start_time.elapsed(),
                                    Some(Duration::ZERO),
                                    |_, _| Some(output.clone()),
                                )
                            });
                        }

                        // Ask for redraw to schedule new frame.
                        backend.window().request_redraw();
                        Ok(())
                    })();
                    if let Err(error) = result {
                        failed = true;
                        on_failure.record(error);
                        // Never acknowledge a protected frame that was not submitted.
                        state.loop_signal.stop();
                    }
                }
                WinitEvent::CloseRequested => {
                    state.loop_signal.stop();
                }
                _ => (),
            };
        })?;

    Ok(failure)
}
