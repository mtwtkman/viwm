use std::time::Duration;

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

pub fn init_winit(
    event_loop: &mut EventLoop<ViWm>,
    state: &mut ViWm,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "test-privacy-shield")]
    if std::env::var_os("VIWM_TEST_DUAL_OUTPUT").is_some_and(|value| value == "1") {
        return dual::init(event_loop, state);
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

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| {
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
                    let size = backend.window_size();
                    let damage = Rectangle::from_size(size);

                    state.space.refresh();
                    state.popups.cleanup();
                    let mut lock_frame = None;
                    {
                        let (renderer, mut framebuffer) = backend.bind().unwrap();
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
                                .unwrap();
                            lock_frame = frame;
                        } else {
                            let mut overlays = cursor.elements(renderer, state, &output).unwrap();
                            state.append_layer_overlays(renderer, &output, &mut overlays);
                            let bar = toolbar
                                .elements(renderer, size.w, size.h, state, &output)
                                .unwrap();
                            overlays.extend(bar.into_iter().flatten().map(DesktopOverlay::Memory));
                            state.append_desktop(renderer, &output, &mut overlays);
                            damage_tracker
                                .render_output(
                                    renderer,
                                    &mut framebuffer,
                                    0,
                                    &overlays,
                                    [0.1, 0.1, 0.1, 1.0],
                                )
                                .unwrap();
                        }
                    }
                    backend.submit(Some(&[damage])).unwrap();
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
                }
                WinitEvent::CloseRequested => {
                    state.loop_signal.stop();
                }
                _ => (),
            };
        })?;

    Ok(())
}
