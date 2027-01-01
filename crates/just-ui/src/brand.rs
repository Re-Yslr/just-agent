//! Just Agent brand mark: the user-supplied 9x9 pixel “J” (Just-a.png) drawn as solid
//! 9x9 rect cells, so it stays crisp at integer scales instead of being blurred by an
//! upscale. GPUI's `Svg` element tints a single-colour alpha mask, so the multi-colour
//! artwork is painted as plain rects instead. The mark keeps its own purple / olive
//! pixels; the UI accent stays monochrome graphite and the mark only appears on a small
//! paper tile as a brand cue.

use gpui::prelude::*;
use gpui::{Div, Pixels, Styled, div, px, rgb, rgba};

use crate::brand_pixels::{GRID, PIXELS};
use crate::theme::{Theme, ThemeMode};

/// Paper tone behind the mark in both themes.
pub const TILE_PAPER: u32 = 0xF2EFE9;

/// Corner radius of the brand tile as a fraction of its edge. Mirrored by the
/// Windows icon generator (`crates/just-app/assets/generate_icons.py`,
/// `CORNER_RADIUS_RATIO`) so the in-app tile and the exe icon share one rounded
/// silhouette (22%–24% of the edge).
pub const TILE_RADIUS_RATIO: f32 = 0.23;

/// The pixel mark at `size`. Use integer multiples of 9 (18 / 27 / 36) so every cell
/// lands on whole pixels and the artwork never blurs.
pub fn mark(size: Pixels) -> Div {
    let cell = size.as_f32() / GRID as f32;
    div().relative().flex_none().w(size).h(size).children(PIXELS.iter().map(move |pixel| {
        div()
            .absolute()
            .left(px(pixel.x as f32 * cell))
            .top(px(pixel.y as f32 * cell))
            .w(px(cell))
            .h(px(cell))
            .bg(rgba(pixel.color))
    }))
}

/// A small paper tile carrying the mark — like an app icon, the single place the
/// artwork's own purple/olive is allowed on screen.
pub fn tile(theme: &Theme, chip: Pixels, mark_size: Pixels) -> Div {
    let border = if theme.mode == ThemeMode::Dark { rgba(0xFFFFFF1F) } else { rgba(0x00000014) };
    div()
        .flex_none()
        .w(chip)
        .h(chip)
        .rounded(px(chip.as_f32() * TILE_RADIUS_RATIO))
        .bg(rgb(TILE_PAPER))
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .shadow_xs()
        .child(mark(mark_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_is_the_nine_by_nine_pixel_grid() {
        assert_eq!(GRID, 9);
        // 27 lit pixels: the purple body plus four olive detail cells.
        assert_eq!(PIXELS.len(), 27);
        assert!(PIXELS.iter().any(|pixel| pixel.color == 0x76428AFF), "keeps the source purple");
        assert!(PIXELS.iter().any(|pixel| pixel.color == 0x4B692F81), "keeps the soft olive");
        assert!(PIXELS.iter().any(|pixel| pixel.color == 0x4B692FC1), "keeps the stronger olive");
        assert!(PIXELS.iter().all(|pixel| pixel.x < GRID && pixel.y < GRID));
    }

    #[test]
    fn brand_tile_sizes_land_on_whole_cells() {
        for size in [18.0_f32, 27.0, 36.0] {
            assert_eq!((size / GRID as f32).fract(), 0.0, "size {size} must be a multiple of 9");
        }
        assert!((0.22..=0.24).contains(&TILE_RADIUS_RATIO), "tile radius must stay in the 22%–24% band");
        // The tile is theme-aware but always paper (never a coloured UI accent).
        let _dark = tile(&Theme::dark(), px(26.0), px(18.0));
        let _light = tile(&Theme::light(), px(48.0), px(36.0));
    }
}
