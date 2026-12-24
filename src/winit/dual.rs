//! Two output fixture in one X11 window. Compiled only for nested CI.
use std::time::Duration;

use smithay::{
    backend::{
        renderer::{
            damage::OutputDamageTracker,
            element::{
                surface::WaylandSurfaceRenderElement,
                utils::{CropRenderElement, Relocate, RelocateRenderElement},
                AsRenderElements, Element,
            },
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    desktop::{space::SpaceRenderElements, Window},
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{calloop::EventLoop, wayland_server::backend::GlobalId},
    utils::{Logical, Point, Rectangle, Transform},
};

use crate::{
    cursor::CursorRenderer,
    handlers::session_lock::LockFrame,
    toolbar::{DesktopOverlay, Toolbar},
    ViWm,
};

type WindowElement = <Window as AsRenderElements<GlesRenderer>>::RenderElement;
type Placed<T> = RelocateRenderElement<CropRenderElement<T>>;
smithay::backend::renderer::element::render_elements! {
    FixtureElement<=GlesRenderer>;
    Overlay=Placed<DesktopOverlay<GlesRenderer>>,
    Space=Placed<SpaceRenderElements<GlesRenderer, WindowElement>>,
    Lock=Placed<WaylandSurfaceRenderElement<GlesRenderer>>,
}

fn place<T: Element>(element: T, bounds: Rectangle<i32, Logical>) -> Option<Placed<T>> {
    let crop = Rectangle::from_size(bounds.size.to_physical(1));
    CropRenderElement::from_element(element, 1.0, crop).map(|element| {
        RelocateRenderElement::from_element(element, bounds.loc.to_physical(1), Relocate::Relative)
    })
}

struct FixtureOutput {
    output: Output,
    global: GlobalId,
    toolbar: Toolbar,
}

fn new_output(state: &mut ViWm, name: &str) -> FixtureOutput {
    let output = Output::new(
        name.into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "viwm".into(),
            model: "nested dual output".into(),
        },
    );
    let global = output.create_global::<ViWm>(&state.display_handle);
    FixtureOutput {
        output,
        global,
        toolbar: Toolbar::default(),
    }
}

fn configure(state: &mut ViWm, output: &Output, width: i32, height: i32, x: i32) {
    let mode = Mode {
        size: (width, height).into(),
        refresh: 60_000,
    };
    let loc: Point<i32, Logical> = (x, 0).into();
    output.change_current_state(Some(mode), Some(Transform::Normal), None, Some(loc));
    output.set_preferred(mode);
    state.register_output(output, loc);
    state.resize_lock_surface(output, mode.size.to_logical(1));
    state.retile_output(output);
    state.arrange_launcher(output);
}

pub(super) fn init(
    event_loop: &mut EventLoop<ViWm>,
    state: &mut ViWm,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut backend, winit) = winit::init()?;
    let size = backend.window_size();
    let mut outputs = vec![
        new_output(state, "test-left"),
        new_output(state, "test-right"),
    ];
    configure(state, &outputs[0].output, size.w / 2, size.h, 0);
    configure(
        state,
        &outputs[1].output,
        size.w - size.w / 2,
        size.h,
        size.w / 2,
    );
    if std::env::var_os("VIWM_TEST_OUTPUT_CONTROL").is_some() {
        state.enable_output_control();
    }
    // Test-only fixture: shrinking the host window simulates removing the
    // right display; growing it simulates a new Wayland output global.
    let hotplug = std::env::var_os("VIWM_TEST_OUTPUT_HOTPLUG").is_some();
    let mut damage = OutputDamageTracker::new(size, 1.0, Transform::Flipped180);
    let mut cursor = CursorRenderer::default();
    backend.window().set_cursor_visible(false);
    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| {
            match event {
                WinitEvent::Resized { size, .. } if size.w > 1 && size.h > 0 => {
                    // A removed output has no pixels in the new host
                    // framebuffer. Invalidate old presentation proof before
                    // retiring its global, just as native scanout replacement.
                    state.invalidate_lock_scanout();
                    if hotplug && size.w < 900 && outputs.len() == 2 {
                        let removed = outputs.pop().unwrap();
                        state.retire_output(&removed.output, &outputs[0].output);
                        state.display_handle.remove_global::<ViWm>(removed.global);
                    } else if hotplug && size.w >= 900 && outputs.len() == 1 {
                        outputs.push(new_output(state, "test-right"));
                    }
                    let left_width = if outputs.len() == 1 {
                        size.w
                    } else {
                        size.w / 2
                    };
                    configure(state, &outputs[0].output, left_width, size.h, 0);
                    if let Some(right) = outputs.get(1) {
                        configure(
                            state,
                            &right.output,
                            size.w - left_width,
                            size.h,
                            left_width,
                        );
                    }
                    state.refresh_pointer(
                        smithay::utils::Clock::<smithay::utils::Monotonic>::new()
                            .now()
                            .as_millis(),
                    );
                    state.sync_cursor_output();
                    state.refresh_output_control();
                    damage = OutputDamageTracker::new(size, 1.0, Transform::Flipped180);
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Redraw => {
                    let size = backend.window_size();
                    state.space.refresh();
                    state.popups.cleanup();
                    let mut lock_frames: Vec<(Output, LockFrame)> = Vec::new();
                    {
                        let (renderer, mut framebuffer) = backend.bind().unwrap();
                        let mut elements = Vec::<FixtureElement>::new();
                        for fixture in &mut outputs {
                            let output = &fixture.output;
                            let toolbar = &mut fixture.toolbar;
                            let bounds = state.space.output_geometry(output).unwrap();
                            if state.desktop_hidden {
                                let (frame, lock_elements) =
                                    state.lock_elements(renderer, output, bounds.size);
                                if let Some(frame) = frame {
                                    lock_frames.push((output.clone(), frame));
                                }
                                elements.extend(
                                    lock_elements
                                        .into_iter()
                                        .filter_map(|element| place(element, bounds))
                                        .map(FixtureElement::Lock),
                                );
                            } else {
                                let mut overlay = cursor.elements(renderer, state, output).unwrap();
                                overlay.extend(
                                    toolbar
                                        .elements(
                                            renderer,
                                            bounds.size.w,
                                            bounds.size.h,
                                            state,
                                            output,
                                        )
                                        .unwrap()
                                        .into_iter()
                                        .flatten()
                                        .map(DesktopOverlay::Memory),
                                );
                                elements.extend(
                                    overlay
                                        .into_iter()
                                        .filter_map(|element| place(element, bounds))
                                        .map(FixtureElement::Overlay),
                                );
                                let windows = smithay::desktop::space::space_render_elements(
                                    renderer,
                                    [&state.space],
                                    output,
                                    1.0,
                                )
                                .unwrap();
                                elements.extend(
                                    windows
                                        .into_iter()
                                        .filter_map(|element| place(element, bounds))
                                        .map(FixtureElement::Space),
                                );
                            }
                        }
                        let clear = if state.desktop_hidden {
                            [0.0, 0.0, 0.0, 1.0]
                        } else {
                            [0.1, 0.1, 0.1, 1.0]
                        };
                        damage
                            .render_output(renderer, &mut framebuffer, 0, &elements, clear)
                            .unwrap();
                    }
                    backend.submit(Some(&[Rectangle::from_size(size)])).unwrap();
                    // One successful nested submission contains both outputs.
                    for (output, frame) in lock_frames {
                        if let Some(surface) = &frame.callback_surface {
                            smithay::desktop::utils::send_frames_surface_tree(
                                surface,
                                &output,
                                state.start_time.elapsed(),
                                Some(Duration::ZERO),
                                |_, _| Some(output.clone()),
                            );
                        }
                        state.lock_frame_presented(frame);
                    }
                    if !state.desktop_hidden {
                        for fixture in &outputs {
                            let output = &fixture.output;
                            state.launcher_frame(output);
                            state.cursor_frame(output);
                            state.space.elements_for_output(output).for_each(|window| {
                                window.send_frame(
                                    output,
                                    state.start_time.elapsed(),
                                    Some(Duration::ZERO),
                                    |_, _| Some(output.clone()),
                                );
                            });
                        }
                    }
                    backend.window().request_redraw();
                }
                WinitEvent::CloseRequested => state.loop_signal.stop(),
                _ => (),
            }
        })?;
    Ok(())
}
