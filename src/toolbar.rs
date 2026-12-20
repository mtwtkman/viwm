use font8x8::{UnicodeFonts, BASIC_FONTS};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
                Kind,
            },
            gles::{GlesError, GlesRenderer},
            ImportMem,
        },
    },
    utils::{Rectangle, Transform},
};

use crate::input::InputMode;

const HEIGHT: i32 = 24;
const INSERT: [u8; 4] = [0x20, 0x2b, 0x43, 0xff];
const NORMAL: [u8; 4] = [0x31, 0x45, 0x33, 0xff];
const TEXT: [u8; 4] = [0xef, 0xf2, 0xf6, 0xff];

pub(crate) fn height(output_height: i32) -> i32 {
    if output_height > HEIGHT {
        HEIGHT
    } else {
        0
    }
}

smithay::backend::renderer::element::render_elements! {
    pub(crate) DesktopOverlay<R> where R: ImportMem;
    Toolbar=MemoryRenderBufferRenderElement<R>,
    Cursor=SolidColorRenderElement,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Status {
    width: i32,
    mode: InputMode,
    active_tab: usize,
    tabs: usize,
}

impl Status {
    fn label(self) -> String {
        let mode = match self.mode {
            InputMode::Insert => "INSERT",
            InputMode::Normal => "NORMAL",
        };
        format!("{mode}   TAB {}/{}", self.active_tab + 1, self.tabs)
    }

    fn paint(self, pixels: &mut [u8]) {
        let background = match self.mode {
            InputMode::Insert => INSERT,
            InputMode::Normal => NORMAL,
        };
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&background);
        }
        let width = self.width as usize;
        for (column, c) in self.label().chars().enumerate() {
            let x0 = 8 + column * 8;
            if x0 + 8 > width {
                break;
            }
            if let Some(glyph) = BASIC_FONTS.get(c) {
                for (y, bits) in glyph.into_iter().enumerate() {
                    for x in 0..8 {
                        if bits & (1 << x) != 0 {
                            let offset = ((y + 8) * width + x0 + x) * 4;
                            pixels[offset..offset + 4].copy_from_slice(&TEXT);
                        }
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Toolbar {
    status: Option<Status>,
    buffer: Option<MemoryRenderBuffer>,
}

impl Toolbar {
    pub(crate) fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        width: i32,
        output_height: i32,
        mode: InputMode,
        active_tab: usize,
        tabs: usize,
    ) -> Result<Option<MemoryRenderBufferRenderElement<GlesRenderer>>, GlesError> {
        if width <= 0 || height(output_height) == 0 {
            return Ok(None);
        }
        let status = Status {
            width,
            mode,
            active_tab,
            tabs,
        };
        let area = Rectangle::from_size((width, HEIGHT).into());
        let buffer = self.buffer.get_or_insert_with(|| {
            MemoryRenderBuffer::new(
                Fourcc::Abgr8888,
                area.size,
                1,
                Transform::Normal,
                Some(vec![area]),
            )
        });
        if Some(status) != self.status {
            let mut context = buffer.render();
            if self.status.is_some_and(|old| old.width != width) {
                context.resize(area.size);
                context.update_opaque_regions(Some(vec![area]));
            }
            context
                .draw::<_, std::convert::Infallible>(|pixels| {
                    status.paint(pixels);
                    Ok(vec![area])
                })
                .unwrap();
            self.status = Some(status);
        }
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (0.0, 0.0),
            buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        )
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::{height, Status, HEIGHT, INSERT, TEXT};
    use crate::input::InputMode;

    #[test]
    fn labels_use_one_based_tab_numbers_and_fit_a_clipped_output() {
        let status = Status {
            width: 17,
            mode: InputMode::Insert,
            active_tab: 2,
            tabs: 5,
        };
        assert_eq!(status.label(), "INSERT   TAB 3/5");
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels);
        assert_eq!(pixels[..4], INSERT);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel == TEXT));
        assert_eq!(height(24), 0);
        assert_eq!(height(25), 24);
    }
}
