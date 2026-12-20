use std::time::Duration;

use smithay::{
    backend::{
        renderer::{
            damage::OutputDamageTracker, element::memory::MemoryRenderBufferRenderElement,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::EventLoop,
    utils::{Rectangle, Transform},
};

use crate::{toolbar::Toolbar, ViWm};

pub fn init_winit(
    event_loop: &mut EventLoop<ViWm>,
    state: &mut ViWm,
) -> Result<(), Box<dyn std::error::Error>> {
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

    state.space.map_output(&output, (0, 0));

    let mut damage_tracker = OutputDamageTracker::from_output(&output);
    let mut toolbar = Toolbar::default();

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
                    #[cfg(feature = "test-privacy-shield")]
                    state.resize_nested_lock(size.to_logical(1));
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Redraw => {
                    let size = backend.window_size();
                    let damage = Rectangle::from_size(size);

                    #[cfg(feature = "test-privacy-shield")]
                    let mut lock_surface = None;
                    {
                        let (renderer, mut framebuffer) = backend.bind().unwrap();
                        #[cfg(feature = "test-privacy-shield")]
                        if state.desktop_hidden {
                            let (surface, elements) =
                                state.lock_elements(renderer, size.to_logical(1));
                            damage_tracker
                                .render_output(
                                    renderer,
                                    &mut framebuffer,
                                    0,
                                    &elements,
                                    [0.0, 0.0, 0.0, 1.0],
                                )
                                .unwrap();
                            lock_surface = surface;
                        }
                        #[cfg(feature = "test-privacy-shield")]
                        let draw_desktop = !state.desktop_hidden;
                        #[cfg(not(feature = "test-privacy-shield"))]
                        let draw_desktop = true;
                        if draw_desktop {
                            let spaces = [&state.space];
                            let (visible, bar, background): (&[_], _, _) = if state.desktop_hidden {
                                (&[], None, [0.0, 0.0, 0.0, 1.0])
                            } else {
                                (
                                    &spaces,
                                    toolbar.element(renderer, size.w, size.h, state).unwrap(),
                                    [0.1, 0.1, 0.1, 1.0],
                                )
                            };
                            smithay::desktop::space::render_output::<
                                _,
                                MemoryRenderBufferRenderElement<GlesRenderer>,
                                _,
                                _,
                            >(
                                &output,
                                renderer,
                                &mut framebuffer,
                                1.0,
                                0,
                                visible.iter().copied(),
                                bar.as_slice(),
                                &mut damage_tracker,
                                background,
                            )
                            .unwrap();
                        }
                    }
                    backend.submit(Some(&[damage])).unwrap();
                    #[cfg(feature = "test-privacy-shield")]
                    if state.desktop_hidden {
                        if let Some(surface) = &lock_surface {
                            smithay::desktop::utils::send_frames_surface_tree(
                                surface,
                                &output,
                                state.start_time.elapsed(),
                                Some(Duration::ZERO),
                                |_, _| Some(output.clone()),
                            );
                        }
                        state.nested_lock_frame_submitted(lock_surface);
                    }

                    if !state.desktop_hidden {
                        state.space.elements().for_each(|window| {
                            window.send_frame(
                                &output,
                                state.start_time.elapsed(),
                                Some(Duration::ZERO),
                                |_, _| Some(output.clone()),
                            )
                        });
                    }

                    state.space.refresh();
                    state.popups.cleanup();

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
