// Pictogrammers Material Design Icons v7.4.47, Apache-2.0.
// Raster adaptations of the Nerd Font battery icons; see licenses/ICONS-NOTICE.
// Exported at 20x20 in Inkscape and thresholded at alpha >= 110.
// Each row is stored with the leftmost pixel in bit zero.

pub(crate) const BATTERY_ICON_SIZE: usize = 20;

// U+F008E
pub(crate) const BATTERY_OUTLINE: [u32; BATTERY_ICON_SIZE] = [
    0x00000, 0x00000, 0x01f80, 0x03fc0, 0x07fe0, 0x06060, 0x06060, 0x06060, 0x06060, 0x06060,
    0x06060, 0x06060, 0x06060, 0x06060, 0x06060, 0x06060, 0x06060, 0x07fe0, 0x00000, 0x00000,
];

// U+F0084
pub(crate) const BATTERY_CHARGING: [u32; BATTERY_ICON_SIZE] = [
    0x00000, 0x00000, 0x01f80, 0x03fc0, 0x07fe0, 0x07fe0, 0x07fe0, 0x07be0, 0x079e0, 0x079e0,
    0x070e0, 0x070e0, 0x079e0, 0x079e0, 0x07de0, 0x07de0, 0x07fe0, 0x07fe0, 0x00000, 0x00000,
];
