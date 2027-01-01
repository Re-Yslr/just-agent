//! Generated from the transparent Just-a.png by crates/just-app/assets/generate_icons.py.
//! Do not edit by hand: the in-app mark keeps the artwork pixel-for-pixel.

/// Pixel grid edge of the source artwork.
pub const GRID: u32 = 9;

/// One lit cell of the 9x9 artwork: grid position plus original RGBA colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pixel {
    pub x: u32,
    pub y: u32,
    pub color: u32,
}

/// All lit cells, in row-major order.
pub const PIXELS: &[Pixel] = &[
    Pixel { x: 1, y: 1, color: 0x76428AFF },
    Pixel { x: 2, y: 1, color: 0x76428AFF },
    Pixel { x: 3, y: 1, color: 0x76428AFF },
    Pixel { x: 4, y: 1, color: 0x76428AFF },
    Pixel { x: 5, y: 1, color: 0x76428AFF },
    Pixel { x: 6, y: 1, color: 0x76428AFF },
    Pixel { x: 7, y: 1, color: 0x76428AFF },
    Pixel { x: 1, y: 2, color: 0x76428AFF },
    Pixel { x: 2, y: 2, color: 0x4B692F81 },
    Pixel { x: 3, y: 2, color: 0x4B692FC1 },
    Pixel { x: 4, y: 2, color: 0x76428AFF },
    Pixel { x: 5, y: 2, color: 0x4B692F81 },
    Pixel { x: 6, y: 2, color: 0x4B692FC1 },
    Pixel { x: 7, y: 2, color: 0x76428AFF },
    Pixel { x: 4, y: 3, color: 0x76428AFF },
    Pixel { x: 5, y: 3, color: 0x76428AFF },
    Pixel { x: 5, y: 4, color: 0x76428AFF },
    Pixel { x: 6, y: 4, color: 0x76428AFF },
    Pixel { x: 2, y: 5, color: 0x76428AFF },
    Pixel { x: 6, y: 5, color: 0x76428AFF },
    Pixel { x: 2, y: 6, color: 0x76428AFF },
    Pixel { x: 3, y: 6, color: 0x76428AFF },
    Pixel { x: 5, y: 6, color: 0x76428AFF },
    Pixel { x: 6, y: 6, color: 0x76428AFF },
    Pixel { x: 3, y: 7, color: 0x76428AFF },
    Pixel { x: 4, y: 7, color: 0x76428AFF },
    Pixel { x: 5, y: 7, color: 0x76428AFF },
];
