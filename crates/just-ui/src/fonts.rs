//! Font stacks for Chinese-first UI on Windows 11.
//!
//! GPUI resolves the primary family first and walks the fallback list per glyph. The
//! stacks only name fonts that ship with Windows: Microsoft YaHei UI for Chinese UI text,
//! Segoe UI for Latin, Cascadia Mono / Consolas for code, and a CJK fallback for mono.

use gpui::{Font, FontFallbacks, font};

/// Primary Chinese UI family (ships with Windows 11).
pub const UI_FONT_PRIMARY: &str = "Microsoft YaHei UI";

/// Per-glyph fallbacks for the UI stack: Chinese variants, then the Latin system UI face.
pub const UI_FONT_FALLBACKS: &[&str] = &["Microsoft YaHei", "Segoe UI", "SimSun"];

/// Primary monospace family (ships with Windows 11).
pub const MONO_FONT_PRIMARY: &str = "Cascadia Mono";

/// Per-glyph fallbacks for the monospace stack, including a CJK face.
pub const MONO_FONT_FALLBACKS: &[&str] = &["Consolas", "Microsoft YaHei UI", "Courier New"];

fn build(primary: &'static str, fallbacks: &[&'static str]) -> Font {
    let mut f = font(primary);
    f.fallbacks = Some(FontFallbacks::from_fonts(fallbacks.iter().map(|s| (*s).to_string()).collect()));
    f
}

/// The Chinese-first UI font with Windows system fallbacks.
pub fn ui_font() -> Font {
    build(UI_FONT_PRIMARY, UI_FONT_FALLBACKS)
}

/// The monospace font with Windows system fallbacks.
pub fn mono_font() -> Font {
    build(MONO_FONT_PRIMARY, MONO_FONT_FALLBACKS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_stack_targets_windows_chinese_faces() {
        assert_eq!(UI_FONT_PRIMARY, "Microsoft YaHei UI");
        assert!(UI_FONT_FALLBACKS.contains(&"Segoe UI"));
        assert!(UI_FONT_FALLBACKS.contains(&"Microsoft YaHei"));
        let f = ui_font();
        assert_eq!(f.family.as_ref(), "Microsoft YaHei UI");
        let fb = f.fallbacks.expect("fallbacks set");
        assert!(fb.fallback_list().iter().any(|n| n == "Segoe UI"));
    }

    #[test]
    fn mono_stack_is_cascadia_first() {
        assert_eq!(MONO_FONT_PRIMARY, "Cascadia Mono");
        assert!(MONO_FONT_FALLBACKS.contains(&"Consolas"));
        assert_eq!(mono_font().family.as_ref(), "Cascadia Mono");
    }
}
