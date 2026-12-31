//! Render and hit-test the assigned tile, not the client's most recent buffer
//! size. A slow or minimum-size-constrained Wayland client may commit pixels
//! beyond its tile. Popups retain their distinct, unconstrained surface tree.
pub(crate) mod pick;
use std::cell::Cell;

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::CropRenderElement,
            AsRenderElements, Element, Kind,
        },
        gles::GlesRenderer,
    },
    desktop::{layer_map_for_output, PopupManager, Window, WindowSurfaceType},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale},
    wayland::shell::wlr_layer::Layer,
};

use crate::{layout::TileRect, toolbar::DesktopOverlay, ViWm};

#[derive(Clone, Copy)]
struct Assigned {
    rect: TileRect,
    clip: bool,
}

pub(crate) fn assign(window: &Window, rect: TileRect, clip: bool) {
    window
        .user_data()
        .insert_if_missing(|| Cell::new(Assigned { rect, clip }));
    window
        .user_data()
        .get::<Cell<Assigned>>()
        .unwrap()
        .set(Assigned { rect, clip });
}

fn assigned(window: &Window) -> Option<Assigned> {
    window.user_data().get::<Cell<Assigned>>().map(Cell::get)
}

impl ViWm {
    /// Match Space's render origin: the mapped location is the XDG window
    /// geometry origin; surface buffers may include decorations or offsets.
    fn scene_location(
        &self,
        window: &Window,
        assignment: Option<Assigned>,
    ) -> Option<Point<i32, Logical>> {
        Some(
            assignment
                .map(|a| a.rect.loc)
                .or_else(|| self.space.element_location(window))?
                - window.geometry().loc,
        )
    }

    pub(crate) fn window_surface_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(&Window, WlSurface, Point<f64, Logical>)> {
        self.space.elements().rev().find_map(|window| {
            let assignment = assigned(window);
            let loc = self.scene_location(window, assignment)?;
            let mut bbox = window.bbox_with_popups();
            bbox.loc += loc;
            if !bbox.to_f64().contains(point) {
                return None;
            }
            // Keep XDG popups (including their subsurfaces) interactive
            // outside the tile, but not the clipped toplevel buffer.
            let types = if assignment.is_some_and(|a| a.clip && !a.rect.to_f64().contains(point)) {
                WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE
            } else {
                WindowSurfaceType::ALL
            };
            window
                .surface_under(point - loc.to_f64(), types)
                .map(|(surface, offset)| (window, surface, (offset + loc).to_f64()))
        })
    }

    /// Append desktop surfaces below the compositor's own overlays, in the
    /// same front-to-back order as Smithay's space renderer. No new worker,
    /// timer or scene-wide cache; only each window's assigned rectangle.
    /// Top/overlay surfaces are drawn above the built-in toolbar; a live
    /// exclusive launcher is always above passive notifications.
    pub(crate) fn append_layer_overlays(
        &self,
        renderer: &mut GlesRenderer,
        output: &Output,
        elements: &mut Vec<DesktopOverlay<GlesRenderer>>,
    ) {
        let scale = Scale::from(output.current_scale().fractional_scale());
        let layers = layer_map_for_output(output);
        for exclusive in [true, false] {
            for class in [Layer::Overlay, Layer::Top] {
                for layer in layers.layers_on(class).rev().filter(|layer| {
                    (self.launcher_surface.as_ref() == Some(layer.wl_surface())) == exclusive
                }) {
                    if let Some(geo) = layers.layer_geometry(layer) {
                        elements.extend(
                            layer
                                .render_elements::<WaylandSurfaceRenderElement<_>>(
                                    renderer,
                                    geo.loc.to_physical_precise_round(scale),
                                    scale,
                                    1.0,
                                )
                                .into_iter()
                                .map(DesktopOverlay::Surface),
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn append_desktop(
        &self,
        renderer: &mut GlesRenderer,
        output: &Output,
        elements: &mut Vec<DesktopOverlay<GlesRenderer>>,
    ) {
        let Some(output_geo) = self.space.output_geometry(output) else {
            return;
        };
        self.append_hints(renderer, output, output_geo, elements);
        let scale = Scale::from(output.current_scale().fractional_scale());
        let layers = layer_map_for_output(output);
        let is_lower = |layer: Layer| matches!(layer, Layer::Background | Layer::Bottom);

        for window in self.space.elements().rev() {
            let assignment = assigned(window);
            let Some(loc) = self.scene_location(window, assignment) else {
                continue;
            };
            let mut bbox = window.bbox_with_popups();
            bbox.loc += loc;
            if !output_geo.overlaps(bbox) {
                continue;
            }
            let position: Point<i32, Physical> =
                (loc - output_geo.loc).to_physical_precise_round(scale);
            // A child's committed buffer may still have the previous size
            // even after the XDG geometry and configure serial match. Enforce
            // the assigned tile on every toplevel render element rather than
            // trusting a window-level bounding box to decide whether to clip.
            let clip = assignment.filter(|a| a.clip);
            let Some(clip) = clip else {
                // Floating windows retain Smithay's normal unconstrained
                // render elements, including client-side shadows.
                elements.extend(
                    window
                        .render_elements::<WaylandSurfaceRenderElement<_>>(
                            renderer, position, scale, 1.0,
                        )
                        .into_iter()
                        .map(DesktopOverlay::Surface),
                );
                continue;
            };

            let Some(top) = window.toplevel() else {
                continue;
            };
            let root = top.wl_surface();
            // Same popup placement as Smithay Window::render_elements.
            for (popup, popup_offset) in PopupManager::popups_for_surface(root) {
                let offset = (window.geometry().loc + popup_offset - popup.geometry().loc)
                    .to_physical_precise_round(scale);
                elements.extend(
                    render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<_>>(
                        renderer,
                        popup.wl_surface(),
                        position + offset,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    )
                    .into_iter()
                    .map(DesktopOverlay::Surface),
                );
            }
            let mut crop = clip.rect;
            crop.loc -= output_geo.loc;
            let crop: Rectangle<i32, Physical> = crop.to_physical_precise_round(scale);
            for element in render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<_>>(
                renderer,
                root,
                position,
                scale,
                1.0,
                Kind::Unspecified,
            ) {
                if crop.contains_rect(element.geometry(scale)) {
                    elements.push(DesktopOverlay::Surface(element));
                } else if let Some(element) = CropRenderElement::from_element(element, scale, crop)
                {
                    elements.push(DesktopOverlay::CroppedSurface(element));
                }
            }
        }

        for layer in layers
            .layers()
            .rev()
            .filter(|layer| is_lower(layer.layer()))
        {
            if let Some(geo) = layers.layer_geometry(layer) {
                elements.extend(
                    layer
                        .render_elements::<WaylandSurfaceRenderElement<_>>(
                            renderer,
                            geo.loc.to_physical_precise_round(scale),
                            scale,
                            1.0,
                        )
                        .into_iter()
                        .map(DesktopOverlay::Surface),
                );
            }
        }
    }
}
