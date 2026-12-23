use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                Kind,
            },
            gles::{GlesError, GlesRenderer},
        },
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, Rectangle, Transform},
    wayland::compositor::{with_states, SurfaceAttributes},
};

use crate::{toolbar::DesktopOverlay, ViWm};

// A bounded, high-contrast default. The top-left pixel is the pointer tip.
const ARROW: [&[u8; 12]; 17] = [
    b"#...........",
    b"##..........",
    b"#+#.........",
    b"#++#........",
    b"#+++#.......",
    b"#++++#......",
    b"#+++++#.....",
    b"#++++++#....",
    b"#+++++++#...",
    b"#++++++++#..",
    b"#+++++#####.",
    b"#++#++#.....",
    b"###.#++#....",
    b"#...#++#....",
    b".....#++#...",
    b".....#++#...",
    b"......##....",
];

#[derive(Default)]
pub(crate) struct CursorRenderer {
    arrow: Option<MemoryRenderBuffer>,
}

impl CursorRenderer {
    pub(crate) fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &ViWm,
        output: &Output,
    ) -> Result<Vec<DesktopOverlay<GlesRenderer>>, GlesError> {
        let Some(bounds) = state.space.output_geometry(output) else {
            return Ok(Vec::new());
        };
        let pos = state.seat.get_pointer().unwrap().current_location() - bounds.loc.to_f64();
        if state.cursor_client_controlled() {
            return Ok(state.client_cursor_elements(renderer, pos));
        }
        let arrow = self.arrow.get_or_insert_with(arrow_buffer);
        let element = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            pos.to_physical(1.0),
            arrow,
            None,
            None,
            None,
            Kind::Cursor,
        )?;
        Ok(vec![DesktopOverlay::Memory(element)])
    }
}

fn arrow_buffer() -> MemoryRenderBuffer {
    let area = Rectangle::from_size((ARROW[0].len() as i32, ARROW.len() as i32).into());
    let mut buffer =
        MemoryRenderBuffer::new(Fourcc::Abgr8888, area.size, 1, Transform::Normal, None);
    buffer
        .render()
        .draw::<_, std::convert::Infallible>(|pixels| {
            for (symbol, pixel) in ARROW.into_iter().flatten().zip(pixels.chunks_exact_mut(4)) {
                pixel.copy_from_slice(match *symbol {
                    b'#' => &[0, 0, 0, 255],
                    b'+' => &[255, 255, 255, 255],
                    _ => &[0, 0, 0, 0],
                });
            }
            Ok(vec![area])
        })
        .unwrap();
    buffer
}

impl ViWm {
    pub(crate) fn update_cursor_image(&mut self, image: CursorImageStatus) {
        if self.cursor_image != image {
            if let Some(output) = self.cursor_output.take() {
                if let Some(surface) = self.cursor_surface() {
                    output.leave(surface);
                }
            }
            self.cursor_image = image;
            self.sync_cursor_output();
        }
    }

    pub(crate) fn sync_cursor_output(&mut self) {
        let Some(surface) = self.cursor_surface() else {
            self.cursor_output = None;
            return;
        };
        let position = self.seat.get_pointer().unwrap().current_location();
        let next = self.space.output_under(position).next();
        if self.cursor_output.as_ref() == next {
            return;
        }
        if let Some(output) = &self.cursor_output {
            output.leave(surface);
        }
        if let Some(output) = next {
            output.enter(surface);
        }
        self.cursor_output = next.cloned();
    }

    fn cursor_surface(&self) -> Option<&WlSurface> {
        match &self.cursor_image {
            CursorImageStatus::Surface(surface) if surface.is_alive() => Some(surface),
            _ => None,
        }
    }

    fn cursor_client_controlled(&self) -> bool {
        // An assigned surface with no attached buffer also means hidden.
        self.cursor_image == CursorImageStatus::Hidden || self.cursor_surface().is_some()
    }

    pub(crate) fn update_cursor_hotspot(&self, surface: &WlSurface) {
        if self.cursor_surface() != Some(surface) {
            return;
        }
        with_states(surface, |states| {
            if let Some(data) = states.data_map.get::<CursorImageSurfaceData>() {
                if let Some(offset) = states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take()
                {
                    let mut attrs = data.lock().unwrap();
                    attrs.hotspot.x = attrs.hotspot.x.saturating_sub(offset.x);
                    attrs.hotspot.y = attrs.hotspot.y.saturating_sub(offset.y);
                }
            }
        });
    }

    fn client_cursor_elements(
        &self,
        renderer: &mut GlesRenderer,
        pos: Point<f64, Logical>,
    ) -> Vec<DesktopOverlay<GlesRenderer>> {
        let Some(surface) = self.cursor_surface() else {
            return Vec::new();
        };
        let hotspot: Point<i32, _> = with_states(surface, |states| {
            states
                .data_map
                .get::<CursorImageSurfaceData>()
                .map_or_else(|| (0, 0).into(), |data| data.lock().unwrap().hotspot)
        });
        let pos = pos - hotspot.to_f64();
        // Bound invalid client hotspots before using them in renderer geometry arithmetic.
        if pos.x.abs() > 65536.0 || pos.y.abs() > 65536.0 {
            return Vec::new();
        }
        render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
            renderer,
            surface,
            pos.to_i32_round().to_physical(1),
            1.0,
            1.0,
            Kind::Cursor,
        )
        .into_iter()
        .map(DesktopOverlay::ClientCursor)
        .collect()
    }

    pub(crate) fn cursor_frame(&self, output: &Output) {
        let pos = self.seat.get_pointer().unwrap().current_location();
        if !self
            .space
            .output_under(pos)
            .any(|candidate| candidate == output)
        {
            return;
        }
        if let Some(surface) = self.cursor_surface() {
            smithay::desktop::utils::send_frames_surface_tree(
                surface,
                output,
                self.start_time.elapsed(),
                None,
                |_, _| Some(output.clone()),
            );
        }
    }
}
