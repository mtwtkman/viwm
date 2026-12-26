//! Unicode fallback for window titles. ASCII keeps the original atlas.
//! Resolve installed faces at startup or explicit reload; rasterize only used glyphs and
//! keep a bounded, small bitmap cache. No font service or worker at runtime.
use freetype::{bitmap::PixelMode, face::LoadFlag, Face, Library};
use std::{cell::RefCell, collections::HashMap, path::PathBuf};
use unicode_width::UnicodeWidthChar;

const CACHE_LIMIT: usize = 128;

pub(crate) fn columns(c: char) -> usize {
    c.width().unwrap_or(0)
}

struct Glyph {
    width: usize,
    height: usize,
    // RGB premultiplied by alpha for color glyphs; alpha only otherwise.
    pixels: Vec<[u8; 4]>,
    colored: bool,
}

struct Fonts {
    faces: Vec<Face>,
    cache: HashMap<(char, usize, usize), Option<Glyph>>,
}

thread_local! {
    static FONTS: RefCell<Option<Fonts>> = const { RefCell::new(None) };
}

pub(crate) fn initialize(primary: Option<(PathBuf, u32)>, size: i32) {
    let Ok(library) = Library::init() else {
        FONTS.replace(None);
        return;
    };
    let mut paths = Vec::new();
    if let Some(primary) = primary {
        paths.push(primary);
    }
    for pattern in ["emoji", "sans-serif:lang=ja", "sans-serif"] {
        if let Ok(face) = crate::toolbar_font::resolve(pattern) {
            if !paths.contains(&face) {
                paths.push(face);
            }
        }
    }
    let faces = paths
        .into_iter()
        .filter_map(|(path, index)| {
            let face = library.new_face(path, index as isize).ok()?;
            if face.set_pixel_sizes(0, size as u32).is_err() {
                if !face.has_fixed_sizes() || face.select_size(0).is_err() {
                    return None;
                }
            }
            Some(face)
        })
        .collect();
    FONTS.with(|fonts| {
        *fonts.borrow_mut() = Some(Fonts {
            faces,
            cache: HashMap::new(),
        })
    });
}

fn rasterize(faces: &[Face], c: char, width: usize, height: usize) -> Option<Glyph> {
    for face in faces {
        if face.get_char_index(c as usize).is_none()
            || face
                .load_char(c as usize, LoadFlag::RENDER | LoadFlag::COLOR)
                .is_err()
        {
            continue;
        }
        let bitmap = face.glyph().bitmap();
        let (w, h) = (bitmap.width() as usize, bitmap.rows() as usize);
        if w == 0 || h == 0 || w > 512 || h > 512 || bitmap.pitch() <= 0 {
            continue;
        }
        let pitch = bitmap.pitch() as usize;
        let mode = bitmap.pixel_mode().ok()?;
        if !matches!(mode, PixelMode::Gray | PixelMode::Mono | PixelMode::Bgra) {
            continue;
        }
        let data = bitmap.buffer();
        // Fixed-strike emoji fonts may contain 100+ pixel images. Fit without
        // stretching and downsample using area coverage, preserving color.
        let scale = (width as f64 / w as f64)
            .min(height as f64 / h as f64)
            .min(1.0);
        let dw = ((w as f64 * scale).round() as usize).max(1);
        let dh = ((h as f64 * scale).round() as usize).max(1);
        let mut pixels = vec![[0; 4]; dw * dh];
        for y in 0..dh {
            for x in 0..dw {
                let mut sum = [0u32; 4];
                let mut count = 0;
                for sy in y * h / dh..((y + 1) * h).div_ceil(dh) {
                    for sx in x * w / dw..((x + 1) * w).div_ceil(dw) {
                        let offset = sy * pitch;
                        let p = match mode {
                            PixelMode::Bgra => {
                                let i = offset + sx * 4;
                                [data[i + 2], data[i + 1], data[i], data[i + 3]]
                            }
                            PixelMode::Gray => [0, 0, 0, data[offset + sx]],
                            PixelMode::Mono => [
                                0,
                                0,
                                0,
                                if data[offset + sx / 8] & (128 >> (sx % 8)) != 0 {
                                    255
                                } else {
                                    0
                                },
                            ],
                            _ => unreachable!(),
                        };
                        for i in 0..4 {
                            sum[i] += u32::from(p[i]);
                        }
                        count += 1;
                    }
                }
                pixels[y * dw + x] = sum.map(|v| (v / count) as u8);
            }
        }
        return Some(Glyph {
            width: dw,
            height: dh,
            pixels,
            colored: mode == PixelMode::Bgra,
        });
    }
    None
}

pub(crate) fn paint(
    pixels: &mut [u8],
    stride: usize,
    x: usize,
    cell: usize,
    bar_height: usize,
    size: usize,
    c: char,
    color: &[u8; 4],
) {
    let drawn = FONTS.with(|fonts| {
        let mut fonts = fonts.borrow_mut();
        let Some(fonts) = fonts.as_mut() else {
            return false;
        };
        let key = (c, cell, size);
        if fonts.cache.len() >= CACHE_LIMIT && !fonts.cache.contains_key(&key) {
            fonts.cache.clear();
        }
        let Some(glyph) = fonts
            .cache
            .entry(key)
            .or_insert_with(|| rasterize(&fonts.faces, c, cell, size))
            .as_ref()
        else {
            return false;
        };
        let left = x + (cell - glyph.width) / 2;
        let top = (bar_height - glyph.height) / 2;
        for y in 0..glyph.height {
            for dx in 0..glyph.width {
                let p = glyph.pixels[y * glyph.width + dx];
                let alpha = u32::from(p[3]);
                let offset = ((top + y) * stride + left + dx) * 4;
                let dst = &mut pixels[offset..offset + 4];
                for channel in 0..3 {
                    let src = if glyph.colored {
                        u32::from(p[channel]) * 255
                    } else {
                        u32::from(color[channel]) * alpha
                    };
                    dst[channel] =
                        ((u32::from(dst[channel]) * (255 - alpha) + src + 127) / 255) as u8;
                }
            }
        }
        true
    });
    if !drawn {
        // Missing installed glyph: show an explicit box rather than corrupting
        // UTF-8 or silently replacing every non-ASCII scalar with '?'.
        let side = size.min(cell).max(2);
        let top = (bar_height - side) / 2;
        let left = x + (cell - side) / 2;
        for y in 0..side {
            for dx in 0..side {
                if y == 0 || dx == 0 || y + 1 == side || dx + 1 == side {
                    let offset = ((top + y) * stride + left + dx) * 4;
                    pixels[offset..offset + 4].copy_from_slice(color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_emoji_rasterizes_when_installed() {
        let required = std::env::var_os("VIWM_REQUIRE_EMOJI_TEST").is_some();
        let Ok((path, index)) = crate::toolbar_font::resolve("emoji") else {
            assert!(!required, "an emoji font must be installed");
            return;
        };
        let lib = Library::init().unwrap();
        let face = lib.new_face(path, index as isize).unwrap();
        if face.get_char_index('😀' as usize).is_none() {
            assert!(!required, "emoji font lacks the test glyph");
            return;
        }
        if face.set_pixel_sizes(0, 16).is_err() {
            face.select_size(0).unwrap();
        }
        let glyph = rasterize(&[face], '😀', 24, 16).unwrap();
        assert!(glyph.pixels.iter().any(|p| p[3] != 0));
        if required {
            assert!(glyph.colored);
            assert!(glyph.pixels.iter().any(|p| p[0] != p[2]));
        }
    }
}
