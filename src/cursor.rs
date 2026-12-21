use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::Point,
    wayland::compositor::{with_states, SurfaceAttributes},
};

use crate::{toolbar::DesktopOverlay, ViWm};

impl ViWm {
    pub(crate) fn update_cursor_image(&mut self, image: CursorImageStatus) {
        if self.cursor_image != image {
            if let Some(output) = self.space.outputs().next() {
                if let Some(surface) = self.cursor_surface() {
                    output.leave(surface);
                }
                if let CursorImageStatus::Surface(surface) = &image {
                    output.enter(surface);
                }
            }
            self.cursor_image = image;
        }
    }

    fn cursor_surface(&self) -> Option<&WlSurface> {
        match &self.cursor_image {
            CursorImageStatus::Surface(surface) if surface.is_alive() => Some(surface),
            _ => None,
        }
    }

    pub(crate) fn cursor_client_controlled(&self) -> bool {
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

    pub(crate) fn cursor_elements(
        &self,
        renderer: &mut GlesRenderer,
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
        let pos = self.seat.get_pointer().unwrap().current_location() - hotspot.to_f64();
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
