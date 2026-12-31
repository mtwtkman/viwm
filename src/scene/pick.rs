//! A transient snapshot of the mapped scene. Never renumber a live picker.
use super::*;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};

#[derive(PartialEq)]
struct Target {
    surface: WlSurface,
    output: Output,
    area: TileRect,
}

struct Hint {
    code: String,
    buffer: MemoryRenderBuffer,
    width: i32,
    height: i32,
}

pub(crate) struct Picker {
    targets: Vec<Target>,
    labels: Vec<Hint>,
    prefix: String,
}

fn label(mut index: usize, count: usize) -> String {
    // Fixed width makes every code unambiguous, including at powers of 26.
    let mut last = count - 1;
    let mut code = String::new();
    loop {
        code.insert(0, (b'a' + (index % 26) as u8) as char);
        if last < 26 {
            return code;
        }
        index /= 26;
        last /= 26;
    }
}

fn exposed_area(rect: TileRect, above: &[TileRect]) -> Option<TileRect> {
    rect.subtract_rects(above.iter().copied())
        .into_iter()
        .max_by_key(|r| i64::from(r.size.w) * i64::from(r.size.h))
}

impl ViWm {
    fn pick_targets(&self) -> Vec<Target> {
        let mut targets = Vec::new();
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || self.seat.get_pointer().unwrap().is_grabbed()
            || (self.seat.get_keyboard().unwrap().is_grabbed() && !self.ime_has_grab())
        {
            return targets;
        }
        // Retiling unmaps hidden pages, minimized and expansion siblings.
        // Subtract higher windows so a floating dialog doesn't mask a hint.
        let mut above = Vec::new();
        for window in self.space.elements().rev() {
            let Some(top) = window.toplevel().filter(|top| top.alive()) else {
                continue;
            };
            let surface = top.wl_surface();
            let Some(output) = self
                .workspaces
                .iter()
                .find(|owner| {
                    let page = owner.tab();
                    page.expanded_surface().is_none_or(|root| root == surface)
                        && page.find_window(&|candidate| candidate == window).is_some()
                })
                .and_then(|owner| owner.output())
            else {
                continue;
            };
            let Some(bounds) = self.space.output_geometry(output) else {
                continue;
            };
            let Some(rect) = assigned(window).and_then(|a| a.rect.intersection(bounds)) else {
                continue;
            };
            let visible = exposed_area(rect, &above);
            above.push(rect);
            if let Some(area) = visible {
                targets.push(Target {
                    surface: surface.clone(),
                    output: output.clone(),
                    area,
                });
            }
        }
        targets.sort_by_key(|t| (t.area.loc.x, t.area.loc.y));
        targets
    }

    pub(crate) fn start_pick(&mut self) {
        let targets = self.pick_targets();
        if targets.is_empty() {
            return;
        }
        let labels = (0..targets.len())
            .map(|i| {
                let code = label(i, targets.len());
                let (buffer, width, height) = crate::toolbar::pick_buffer(&code);
                Hint {
                    code,
                    buffer,
                    width,
                    height,
                }
            })
            .collect();
        self.picker = Some(Box::new(Picker {
            targets,
            labels,
            prefix: String::new(),
        }));
    }

    pub(crate) fn validate_pick(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|p| p.targets != self.pick_targets())
        {
            self.picker = None;
        }
    }

    pub(crate) fn pick_key(&mut self, key: char) {
        self.validate_pick();
        let Some(mut picker) = self.picker.take() else {
            return;
        };
        if key == '\x1b' {
            return;
        }
        if key.is_ascii_alphabetic() {
            picker.prefix.push(key.to_ascii_lowercase());
            if let Some(i) = picker
                .labels
                .iter()
                .position(|hint| hint.code.starts_with(&picker.prefix))
            {
                if picker.labels[i].code == picker.prefix {
                    self.select_picked_window(picker.targets[i].surface.clone());
                    return;
                }
            } else {
                picker.prefix.pop();
            }
        }
        self.picker = Some(picker);
    }

    pub(super) fn append_hints(
        &self,
        renderer: &mut GlesRenderer,
        output: &Output,
        bounds: TileRect,
        elements: &mut Vec<DesktopOverlay<GlesRenderer>>,
    ) {
        let Some(picker) = &self.picker else { return };
        let scale = Scale::from(output.current_scale().fractional_scale());
        for (target, hint) in picker.targets.iter().zip(&picker.labels) {
            if &target.output != output || !hint.code.starts_with(&picker.prefix) {
                continue;
            }
            let area = target.area;

            // Enlarge the toolbar glyphs where there is room, keeping
            // labels inside narrow exposed strips and output edges.
            let size = (
                area.size.w.min(2 * hint.width),
                area.size.h.min(2 * hint.height),
            );
            let loc = area.loc - bounds.loc
                + Point::from(((area.size.w - size.0) / 2, (area.size.h - size.1) / 2));
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                loc.to_f64().to_physical(scale),
                &hint.buffer,
                None,
                Some(Rectangle::from_size(
                    (hint.width as f64, hint.height as f64).into(),
                )),
                Some(size.into()),
                Kind::Unspecified,
            ) {
                elements.push(DesktopOverlay::Memory(element));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hints_use_the_exposed_part_of_a_tile() {
        let tile = TileRect::new((-400, 24).into(), (400, 300).into());
        let dialog = TileRect::new((-300, 24).into(), (300, 300).into());
        assert_eq!(
            exposed_area(tile, &[dialog]),
            Some(TileRect::new((-400, 24).into(), (100, 300).into()))
        );
        assert_eq!(exposed_area(dialog, &[tile]), None);
    }

    #[test]
    fn labels_are_unique_and_prefix_free() {
        for count in [1, 26, 27, 676, 677] {
            let codes: std::collections::HashSet<_> = (0..count).map(|i| label(i, count)).collect();
            assert_eq!(codes.len(), count);
            assert!(codes.iter().all(|c| c.len() == label(0, count).len()));
        }
        assert_eq!(label(25, 26), "z");
        assert_eq!(label(26, 27), "ba");
    }
}
