//! Optional startup/reload-rasterized font. Keep only the ASCII coverage atlas;
//! the font bytes, outlines and rasterizer allocations are dropped after preparation.
use std::{
    cell::RefCell,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use ab_glyph::{point, Font, FontRef, ScaleFont};

const FIRST: u8 = b' ';
const LAST: u8 = b'~';
const COUNT: usize = (LAST - FIRST + 1) as usize;
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CELL: i32 = 64;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn resolve(selector: &str) -> io::Result<(PathBuf, u32)> {
    if let Some(path) = selector.strip_prefix("~/") {
        let home = std::env::var_os("HOME").ok_or_else(|| invalid("HOME is not set"))?;
        return Ok((PathBuf::from(home).join(path), 0));
    }
    if Path::new(selector).is_absolute() {
        return Ok((PathBuf::from(selector), 0));
    }
    if selector.contains('/') {
        return Err(invalid("font file paths must be absolute or start with ~/"));
    }
    // Fontconfig matching is optional and only performed for a named font.
    // A direct file path works without fc-match or a running font service.
    let output = Command::new("fc-match")
        .args(["--format=%{file}\t%{index}", "--", selector])
        .output()
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Could not resolve font using fc-match: {error} (use an absolute font file path instead)"),
            )
        })?;
    if !output.status.success() {
        return Err(invalid("fc-match did not resolve a font"));
    }
    let result = std::str::from_utf8(&output.stdout)
        .map_err(|_| invalid("fc-match returned a non-UTF-8 path"))?;
    let (path, index) = result
        .rsplit_once('\t')
        .ok_or_else(|| invalid("fc-match did not return a font file and face index"))?;
    if !Path::new(path).is_absolute() {
        return Err(invalid("fc-match did not return an absolute font file"));
    }
    let index = index
        .parse()
        .map_err(|_| invalid("Invalid font face index"))?;
    Ok((PathBuf::from(path), index))
}

fn read_font(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Expected a regular font file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err(invalid("Font file exceeds 32 MiB"));
    }
    Ok(bytes)
}

pub(crate) struct Atlas {
    pub(crate) cell_width: i32,
    ink_height: i32,
    // Top of the shared ink bounding box in toolbar coordinates.
    top: i32,
    masks: Box<[u8]>,
}

impl Atlas {
    fn rasterize(bytes: &[u8], index: u32, size: i32, height: i32) -> io::Result<Self> {
        let font = FontRef::try_from_slice_and_index(bytes, index)
            .map_err(|_| invalid("Could not parse TrueType/OpenType font"))?;
        let scaled = font.as_scaled(size as f32);
        let mut advance = 0.0f32;
        for byte in FIRST..=LAST {
            let id = font.glyph_id(byte as char);
            if id.0 == 0 {
                return Err(invalid("Font must contain printable ASCII"));
            }
            let width = scaled.h_advance(id);
            if !width.is_finite() || width <= 0.0 || width > MAX_CELL as f32 {
                return Err(invalid("Unsupported font advance"));
            }
            advance = advance.max(width);
        }
        let mut min_x = 0;
        let mut max_x = advance.ceil() as i32;
        let mut min_y = 0;
        let mut max_y = 0;
        let mut outlines = Vec::with_capacity(COUNT);
        // Use a common baseline and fixed column width. This keeps numeric
        // fields, hover regions and the clock stable even for a proportional font.
        for byte in FIRST..=LAST {
            let id = font.glyph_id(byte as char);
            let x = (advance - scaled.h_advance(id)) / 2.0;
            let glyph = id.with_scale_and_position(size as f32, point(x, 0.0));
            let outline = font.outline_glyph(glyph);
            if let Some(outline) = &outline {
                let b = outline.px_bounds();
                for coordinate in [b.min.x, b.min.y, b.max.x, b.max.y] {
                    if !coordinate.is_finite() || coordinate.abs() > MAX_CELL as f32 {
                        return Err(invalid("Unsupported font glyph bounds"));
                    }
                }
                min_x = min_x.min(b.min.x as i32);
                max_x = max_x.max(b.max.x as i32);
                min_y = min_y.min(b.min.y as i32);
                max_y = max_y.max(b.max.y as i32);
            } else if byte != b' ' {
                return Err(invalid(
                    "Font has a printable ASCII glyph without an outline",
                ));
            }
            outlines.push(outline);
        }
        let cell_width = max_x - min_x;
        let ink_height = max_y - min_y;
        if !(1..=MAX_CELL).contains(&cell_width) || !(1..=height).contains(&ink_height) {
            return Err(invalid(
                "Font glyphs do not fit; increase toolbar_height or reduce font_size",
            ));
        }
        let cell_bytes = (cell_width * ink_height) as usize;
        let mut masks = vec![0; COUNT * cell_bytes];
        for (index, outline) in outlines.into_iter().enumerate() {
            if let Some(outline) = outline {
                let bounds = outline.px_bounds();
                let left = bounds.min.x as i32 - min_x;
                let top = bounds.min.y as i32 - min_y;
                outline.draw(|x, y, coverage| {
                    let position = ((top + y as i32) * cell_width + left + x as i32) as usize;
                    masks[index * cell_bytes + position] =
                        (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                });
            }
        }
        Ok(Self {
            cell_width,
            ink_height,
            top: (height - ink_height) / 2,
            masks: masks.into_boxed_slice(),
        })
    }

    pub(crate) fn paint(
        &self,
        pixels: &mut [u8],
        width: usize,
        start: usize,
        text: &str,
        color: &[u8; 4],
    ) {
        let cell_width = self.cell_width as usize;
        let cell_bytes = cell_width * self.ink_height as usize;
        for (column, character) in text.chars().enumerate() {
            let x = start + column * cell_width;
            if x + cell_width > width {
                break;
            }
            let byte = if (' '..='~').contains(&character) {
                character as u8
            } else {
                b'?'
            };
            let index = (byte - FIRST) as usize * cell_bytes;
            for (y, row) in self.masks[index..index + cell_bytes]
                .chunks_exact(cell_width)
                .enumerate()
            {
                for (dx, &alpha) in row.iter().enumerate() {
                    if alpha != 0 {
                        let offset = ((self.top as usize + y) * width + x + dx) * 4;
                        let pixel = &mut pixels[offset..offset + 4];
                        // The toolbar and popup backgrounds are opaque.
                        for channel in 0..3 {
                            pixel[channel] = ((u32::from(pixel[channel]) * u32::from(255 - alpha)
                                + u32::from(color[channel]) * u32::from(alpha)
                                + 127)
                                / 255) as u8;
                        }
                    }
                }
            }
        }
    }
}

thread_local! {
    static ATLAS: RefCell<Option<Atlas>> = const { RefCell::new(None) };
}

pub(crate) fn prepare(selector: &str, size: i32, height: i32) -> io::Result<(Atlas, PathBuf, u32)> {
    let result = (|| {
        let (path, index) = resolve(selector)?;
        let bytes = read_font(&path)?;
        let atlas = Atlas::rasterize(&bytes, index, size, height)?;
        eprintln!("viwm toolbar font: {path:?} (face {index})");
        Ok((atlas, path, index))
    })();
    result.map_err(|error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("Could not load toolbar font {selector:?}: {error}"),
        )
    })
}

pub(crate) fn replace(atlas: Option<Atlas>) {
    ATLAS.replace(atlas);
}

pub(crate) fn with_current<T>(f: impl FnOnce(Option<&Atlas>) -> T) -> T {
    ATLAS.with(|atlas| f(atlas.borrow().as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_font_is_rejected() {
        assert!(Atlas::rasterize(b"not a font", 0, 12, 24).is_err());
    }

    #[test]
    fn alpha_atlas_paints_only_clipped_cell_and_preserves_background() {
        let mut masks = vec![0; COUNT * 2];
        masks[(b'A' - FIRST) as usize * 2] = 128;
        masks[(b'A' - FIRST) as usize * 2 + 1] = 255;
        let atlas = Atlas {
            cell_width: 2,
            ink_height: 1,
            top: 1,
            masks: masks.into_boxed_slice(),
        };
        let mut pixels = [0; 4 * 3 * 4];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[20, 20, 20, 255]);
        }
        atlas.paint(&mut pixels, 4, 1, "AA", &[220, 220, 220, 255]);
        assert_eq!(&pixels[20..24], &[120, 120, 120, 255]);
        assert_eq!(&pixels[24..28], &[220, 220, 220, 255]);
        assert_eq!(&pixels[28..32], &[20, 20, 20, 255]);
        assert_eq!(&pixels[..16], &[20, 20, 20, 255].repeat(4));
        assert_eq!(&pixels[32..], &[20, 20, 20, 255].repeat(4));
    }
}
