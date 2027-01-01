//! Design tokens for the Just Agent desktop UI.
//!
//! Tokens are split into colors (semantic, no hard-coded colors in views), radii,
//! spacing, type scale and motion durations. Dark is the default quiet graphite; light is
//! a warm porcelain white. Accents are deliberately monochrome (black / white / graphite
//! and near-neutral fills), never a saturated hue. Only danger/error keeps a muted warm
//! tone, and it is reserved for genuine destructive or error states.

use gpui::{Background, FontWeight, Pixels, Rgba, px, rgb, rgba};
use std::time::Duration;

/// The selected appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    Light,
    #[default]
    Dark,
}

impl ThemeMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

/// Semantic colors. Views should only use these roles, never raw hex values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeColors {
    /// Main content area background.
    pub background: Rgba,
    /// A static, slightly lifted solid tone used for large quiet backdrop shapes
    /// (for example the empty-state backdrop disc). It is a plain colour, never a
    /// gradient, and is not painted as the canvas itself.
    pub background_top: Rgba,
    /// The single left sidebar.
    pub sidebar: Rgba,
    /// Static secondary solid tone for quiet sidebar accents. Never a gradient.
    pub sidebar_top: Rgba,
    /// Raised panels, menus, modal surfaces.
    pub surface: Rgba,
    /// Topmost raised surfaces: modals, context menus, popovers and toasts.
    pub elevated: Rgba,
    /// Quiet inset surfaces and hover-on-card blocks.
    pub surface_muted: Rgba,
    /// Hairline border.
    pub border: Rgba,
    /// Stronger border for focused controls or separators.
    pub border_strong: Rgba,
    /// Primary text.
    pub text_primary: Rgba,
    /// Secondary text.
    pub text_secondary: Rgba,
    /// Disabled / hint text.
    pub text_muted: Rgba,
    /// Primary monochrome accent (near-white in dark mode, graphite in light mode).
    pub accent: Rgba,
    pub accent_hover: Rgba,
    /// Text on an accent fill.
    pub accent_foreground: Rgba,
    /// Near-neutral accent fill for selected rows, badges and soft highlights.
    pub accent_soft: Rgba,
    /// Destructive actions and errors. A muted warm neutral, never used for decoration.
    pub danger: Rgba,
    pub danger_soft: Rgba,
    /// Hover background for ghost rows.
    pub hover: Rgba,
    /// Selected row background.
    pub selected: Rgba,
    /// Text input / composer background.
    pub input_background: Rgba,
    /// Modal scrim.
    pub overlay: Rgba,
    /// Keyboard focus ring (monochrome, high contrast against the background).
    pub focus_ring: Rgba,
    /// Success status (done / applied). Used only for real semantic state.
    pub success: Rgba,
    /// Soft success background for badges/progress segments.
    pub success_soft: Rgba,
    /// Warning status (pending action / paused). Used only for real semantic state.
    pub warning: Rgba,
    /// Soft warning background.
    pub warning_soft: Rgba,
    /// Informational status (active / running). Used only for real semantic state.
    pub info: Rgba,
    /// Soft informational background.
    pub info_soft: Rgba,
}

impl ThemeColors {
    /// Static canvas background: a plain solid colour equal to [`Self::background`].
    ///
    /// The historical name is kept so existing call sites keep compiling, but the
    /// surface is one flat colour now: Just Agent uses no gradient backgrounds.
    pub fn canvas_wash(&self) -> Background {
        Background::from(self.background)
    }

    /// Static sidebar background: a plain solid colour equal to [`Self::sidebar`].
    /// Never a gradient; see [`Self::canvas_wash`].
    pub fn sidebar_wash(&self) -> Background {
        Background::from(self.sidebar)
    }

    pub fn light() -> Self {
        Self {
            // Warm porcelain instead of dead white: a tinted paper canvas, an oatmeal
            // sidebar and slightly brighter panels so layers separate by value, not by
            // saturation.
            background: rgb(0xF2F0EB),
            background_top: rgb(0xF4F2ED),
            sidebar: rgb(0xECE9E2),
            sidebar_top: rgb(0xEDEBE4),
            surface: rgb(0xFBFAF7),
            elevated: rgb(0xFDFCF9),
            surface_muted: rgb(0xEFEDE7),
            border: rgb(0xDCD8CF),
            border_strong: rgb(0xC4C0B6),
            text_primary: rgb(0x1F1D1A),
            text_secondary: rgb(0x55514B),
            text_muted: rgb(0x6B665E),
            // Graphite accent on warm porcelain: the whole accent family stays achromatic.
            accent: rgb(0x2B2B29),
            accent_hover: rgb(0x171715),
            accent_foreground: rgb(0xF5F5F2),
            accent_soft: rgb(0xE6E6E2),
            // Muted warm clay: only for real errors/destructive actions.
            danger: rgb(0x855F57),
            danger_soft: rgb(0xF2E9E5),
            hover: rgb(0xE8E5DE),
            selected: rgb(0xE0E0DC),
            input_background: rgb(0xFDFCF9),
            overlay: rgba(0x1F1D1A66),
            focus_ring: rgb(0x2B2B29),
            success: rgb(0x2F6B4F),
            success_soft: rgb(0xE3EFE6),
            warning: rgb(0x80520D),
            warning_soft: rgb(0xF5EBD7),
            info: rgb(0x2E5D88),
            info_soft: rgb(0xE2ECF5),
        }
    }

    pub fn dark() -> Self {
        Self {
            // Neutral graphite/charcoal stack. Values step upward in even increments so
            // panels, menus and inputs separate by layering and hairline borders rather
            // than by a near-black canvas.
            background: rgb(0x191919),
            background_top: rgb(0x1D1D1D),
            sidebar: rgb(0x151515),
            sidebar_top: rgb(0x181818),
            surface: rgb(0x212121),
            elevated: rgb(0x282828),
            surface_muted: rgb(0x1E1E1E),
            border: rgb(0x303030),
            border_strong: rgb(0x414141),
            // Warm-neutral off-whites keep small Chinese text crisp without a blue cast.
            text_primary: rgb(0xF1EFEB),
            text_secondary: rgb(0xC0BDB6),
            text_muted: rgb(0x97948D),
            // Near-white graphite accent on a low-luminance neutral canvas.
            accent: rgb(0xE9E8E5),
            accent_hover: rgb(0xF6F5F2),
            accent_foreground: rgb(0x171717),
            accent_soft: rgb(0x2D2C2A),
            // Muted warm clay: only for real errors/destructive actions.
            danger: rgb(0xD9AFA4),
            danger_soft: rgb(0x302521),
            hover: rgb(0x242424),
            selected: rgb(0x2C2C2B),
            input_background: rgb(0x1B1B1B),
            overlay: rgba(0x0B0B0BD9),
            focus_ring: rgb(0xE9E8E5),
            success: rgb(0x7FC8A0),
            success_soft: rgb(0x1E3026),
            warning: rgb(0xE2B766),
            warning_soft: rgb(0x332A1A),
            info: rgb(0x8DB8E8),
            info_soft: rgb(0x1E2B3A),
        }
    }
}

/// Corner radii. Kept small and quiet; the composer is the one large-radius element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    pub xs: Pixels,
    pub sm: Pixels,
    pub md: Pixels,
    pub lg: Pixels,
    pub xl: Pixels,
    pub xxl: Pixels,
    pub composer: Pixels,
    pub pill: Pixels,
}

impl Radii {
    pub fn default_tokens() -> Self {
        Self {
            xs: px(4.0),
            sm: px(6.0),
            md: px(8.0),
            lg: px(10.0),
            xl: px(12.0),
            xxl: px(16.0),
            composer: px(18.0),
            pill: px(999.0),
        }
    }
}

/// 4pt spacing scale (with a 2pt hairline step).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub xxs: Pixels,
    pub xs: Pixels,
    pub sm: Pixels,
    pub md: Pixels,
    pub lg: Pixels,
    pub xl: Pixels,
    pub xxl: Pixels,
    pub xxxl: Pixels,
}

impl Spacing {
    pub fn default_tokens() -> Self {
        Self {
            xxs: px(2.0),
            xs: px(4.0),
            sm: px(6.0),
            md: px(8.0),
            lg: px(12.0),
            xl: px(16.0),
            xxl: px(24.0),
            xxxl: px(32.0),
        }
    }
}

/// Font size scale (px).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeScale {
    pub micro: Pixels,
    pub xs: Pixels,
    pub sm: Pixels,
    pub base: Pixels,
    pub lg: Pixels,
    pub xl: Pixels,
    pub display: Pixels,
}

impl TypeScale {
    pub fn default_tokens() -> Self {
        Self {
            // No ordinary text token goes below 12 px: Chinese hint text at 11 px was
            // hard to read on the old near-black canvas. `micro` is the floor and is
            // only for compact metadata such as badges and key-hint chips; body copy,
            // labels and headings use the larger steps. Display sizes stay unchanged so
            // headlines keep their restraint.
            micro: px(12.0),
            xs: px(12.5),
            sm: px(13.5),
            base: px(14.5),
            lg: px(16.0),
            xl: px(20.0),
            display: px(26.0),
        }
    }
}

/// Semantic text roles. Hierarchy comes from size + weight + colour together, never
/// from shrinking copy below 12 px. Views should pick a role instead of ad-hoc
/// combinations of size/weight/colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRole {
    /// Page hero / empty-state headline.
    Display,
    /// Page or panel title.
    Title,
    /// Section heading inside content (also used for Markdown h1/h2).
    Heading,
    /// Emphasised body copy such as a selected row or bold paragraph.
    BodyStrong,
    /// Default body copy.
    Body,
    /// Secondary supporting copy.
    Secondary,
    /// Field, control or list-row label.
    Label,
    /// Captions, hints and metadata: the smallest allowed size (12.5 px).
    Caption,
}

/// Concrete size, weight and colour for one [`TextRole`] in a [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub size: Pixels,
    pub weight: FontWeight,
    pub color: Rgba,
}

/// Shared control metrics. Keeps row heights, icon boxes and top bar on one grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub icon: Pixels,
    pub icon_button: Pixels,
    pub control: Pixels,
    pub row: Pixels,
    pub field: Pixels,
    pub top_bar: Pixels,
    pub badge: Pixels,
}

impl Metrics {
    pub fn default_tokens() -> Self {
        Self {
            icon: px(16.0),
            icon_button: px(28.0),
            control: px(32.0),
            row: px(32.0),
            field: px(36.0),
            top_bar: px(48.0),
            // 22 px leaves room for the 12 px badge label without clipping descenders.
            badge: px(22.0),
        }
    }
}

/// Motion durations shared by subtle UI transitions.
///
/// Durations are intentionally short (120 / 180 / 260 ms) so switching pages, panels,
/// menus and selections feels soft without delaying input. The legacy fields and defaults
/// stay unchanged; views consume these tokens through `crate::motion` helpers, which also
/// provide the shared ease-out curve and honor `reduce_motion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Motion {
    pub fast_ms: u64,
    pub normal_ms: u64,
    pub slow_ms: u64,
}

impl Motion {
    pub const fn default_tokens() -> Self {
        Self { fast_ms: 120, normal_ms: 180, slow_ms: 260 }
    }

    pub const fn fast(&self) -> Duration {
        Duration::from_millis(self.fast_ms)
    }

    pub const fn normal(&self) -> Duration {
        Duration::from_millis(self.normal_ms)
    }

    pub const fn slow(&self) -> Duration {
        Duration::from_millis(self.slow_ms)
    }
}

/// The complete theme for one appearance mode.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub mode: ThemeMode,
    pub colors: ThemeColors,
    pub radii: Radii,
    pub spacing: Spacing,
    pub typography: TypeScale,
    pub metrics: Metrics,
    pub motion: Motion,
}

impl Theme {
    pub fn light() -> Self {
        Self::for_mode(ThemeMode::Light)
    }

    pub fn dark() -> Self {
        Self::for_mode(ThemeMode::Dark)
    }

    pub fn for_mode(mode: ThemeMode) -> Self {
        Self {
            mode,
            colors: match mode {
                ThemeMode::Light => ThemeColors::light(),
                ThemeMode::Dark => ThemeColors::dark(),
            },
            radii: Radii::default_tokens(),
            spacing: Spacing::default_tokens(),
            typography: TypeScale::default_tokens(),
            metrics: Metrics::default_tokens(),
            motion: Motion::default_tokens(),
        }
    }

    /// Resolve a semantic text role into concrete size, weight and colour tokens.
    ///
    /// Every role is at least 12 px. Headings, body copy, labels and captions are
    /// separated by size **and** weight **and** colour, so hierarchy never relies on
    /// tiny type. Markdown rendering and just-ui components share this mapping.
    pub fn text_style(&self, role: TextRole) -> TextStyle {
        let t = self.typography;
        let c = self.colors;
        match role {
            TextRole::Display => {
                TextStyle { size: t.display, weight: FontWeight::MEDIUM, color: c.text_primary }
            }
            TextRole::Title => TextStyle { size: t.xl, weight: FontWeight::SEMIBOLD, color: c.text_primary },
            TextRole::Heading => {
                TextStyle { size: t.lg, weight: FontWeight::SEMIBOLD, color: c.text_primary }
            }
            TextRole::BodyStrong => {
                TextStyle { size: t.base, weight: FontWeight::MEDIUM, color: c.text_primary }
            }
            TextRole::Body => TextStyle { size: t.base, weight: FontWeight::NORMAL, color: c.text_primary },
            TextRole::Secondary => {
                TextStyle { size: t.sm, weight: FontWeight::NORMAL, color: c.text_secondary }
            }
            TextRole::Label => TextStyle { size: t.sm, weight: FontWeight::MEDIUM, color: c.text_primary },
            TextRole::Caption => TextStyle { size: t.xs, weight: FontWeight::NORMAL, color: c.text_muted },
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::for_mode(ThemeMode::default())
    }
}

/// WCAG relative luminance for an opaque RGB color.
fn luminance(c: Rgba) -> f32 {
    fn channel(v: f32) -> f32 {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// Contrast ratio of two opaque colors.
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f32 {
    let (l1, l2) = (luminance(a), luminance(b));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_produce_distinct_themes() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_eq!(light.mode, ThemeMode::Light);
        assert_eq!(dark.mode, ThemeMode::Dark);
        assert_ne!(light.colors.background, dark.colors.background);
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(Theme::default(), dark);
        assert_eq!(ThemeMode::Light.toggle(), ThemeMode::Dark);
    }

    #[test]
    fn readable_text_contrast_in_both_modes() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            assert!(contrast_ratio(c.text_primary, c.background) >= 7.0);
            assert!(contrast_ratio(c.text_secondary, c.background) >= 4.5);
            assert!(
                contrast_ratio(c.text_muted, c.background) >= 4.5,
                "hint text in {:?} must stay readable",
                theme.mode
            );
            assert!(
                contrast_ratio(c.text_muted, c.sidebar) >= 4.5,
                "hint text on the sidebar in {:?} must stay readable",
                theme.mode
            );
            assert!(contrast_ratio(c.accent_foreground, c.accent) >= 3.0);
            assert!(contrast_ratio(c.accent, c.accent_soft) >= 4.5);
            assert!(contrast_ratio(c.text_primary, c.selected) >= 4.5);
            assert!(contrast_ratio(c.focus_ring, c.background) >= 3.0);
            assert!(contrast_ratio(c.danger, c.background) >= 4.5);
            for (name, foreground) in [("success", c.success), ("warning", c.warning), ("info", c.info)] {
                assert!(
                    contrast_ratio(foreground, c.background) >= 4.5,
                    "{name} semantic text in {:?} must stay readable",
                    theme.mode
                );
            }
            for (name, foreground, soft) in [
                ("success", c.success, c.success_soft),
                ("warning", c.warning, c.warning_soft),
                ("info", c.info, c.info_soft),
            ] {
                assert!(
                    contrast_ratio(foreground, soft) >= 3.0,
                    "{name} badge in {:?} must stay readable",
                    theme.mode
                );
            }
        }
    }

    #[test]
    fn dark_is_the_default_with_low_luminance_background() {
        let dark = Theme::default();
        let light = Theme::light();
        assert_eq!(dark.mode, ThemeMode::Dark);
        assert!(luminance(dark.colors.background) < 0.02);
        assert!(luminance(dark.colors.sidebar) < luminance(dark.colors.background));
        assert!(luminance(light.colors.background) > 0.80);
        assert!(luminance(dark.colors.background) < luminance(dark.colors.surface));
    }

    #[test]
    fn accent_focus_and_selection_tokens_are_neutral_in_both_modes() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            for (name, color) in [
                ("accent", c.accent),
                ("accent_hover", c.accent_hover),
                ("accent_foreground", c.accent_foreground),
                ("accent_soft", c.accent_soft),
                ("focus_ring", c.focus_ring),
                ("selected", c.selected),
            ] {
                let spread = color.r.max(color.g).max(color.b) - color.r.min(color.g).min(color.b);
                assert!(
                    spread <= 0.02,
                    "{name} in {:?} should be near-achromatic, spread={spread}",
                    theme.mode
                );
                assert!(
                    color.b <= color.r.max(color.g) + 0.01,
                    "{name} in {:?} must not be blue-dominant",
                    theme.mode
                );
            }
            // Accent, hover and focus ring are deliberately close neutral shades.
            let accent_lum = luminance(c.accent);
            let hover_lum = luminance(c.accent_hover);
            let focus_lum = luminance(c.focus_ring);
            assert!((accent_lum - hover_lum).abs() < 0.35);
            assert!((accent_lum - focus_lum).abs() < 0.20);
        }
    }

    #[test]
    fn danger_is_muted_warm_and_never_used_as_a_neutral_accent() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            for (name, color) in [("danger", c.danger), ("danger_soft", c.danger_soft)] {
                let max = color.r.max(color.g).max(color.b);
                let min = color.r.min(color.g).min(color.b);
                let saturation = if max <= f32::EPSILON { 0.0 } else { (max - min) / max };
                assert!(saturation <= 0.36, "{name} in {:?} should be low saturation", theme.mode);
                assert!(
                    color.r >= color.g && color.g >= color.b,
                    "{name} in {:?} should stay neutral-warm (r >= g >= b)",
                    theme.mode
                );
            }
            assert_ne!(c.danger, c.accent);
        }
    }

    #[test]
    fn all_theme_tokens_avoid_blue_dominance() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            for (name, color) in [
                ("background", c.background),
                ("background_top", c.background_top),
                ("sidebar", c.sidebar),
                ("sidebar_top", c.sidebar_top),
                ("surface", c.surface),
                ("elevated", c.elevated),
                ("surface_muted", c.surface_muted),
                ("border", c.border),
                ("border_strong", c.border_strong),
                ("text_primary", c.text_primary),
                ("text_secondary", c.text_secondary),
                ("text_muted", c.text_muted),
                ("hover", c.hover),
                ("input_background", c.input_background),
                ("overlay", c.overlay),
            ] {
                assert!(
                    color.b <= color.r.max(color.g) + 0.01,
                    "{name} in {:?} must not carry a blue tint",
                    theme.mode
                );
            }
        }
    }

    #[test]
    fn scale_tokens_are_ordered() {
        let t = Theme::light();
        assert!(t.typography.micro <= t.typography.xs);
        assert!(t.typography.micro < t.typography.sm);
        assert!(t.typography.xs < t.typography.sm);
        assert!(t.typography.sm < t.typography.base);
        assert!(t.typography.base < t.typography.lg);
        assert!(t.typography.lg < t.typography.xl);
        assert!(t.typography.xl < t.typography.display);
        assert!(t.spacing.xs < t.spacing.md);
        assert!(t.motion.fast() < t.motion.normal());
        assert!(t.motion.normal() < t.motion.slow());
        assert_eq!((t.motion.fast_ms, t.motion.normal_ms, t.motion.slow_ms), (120, 180, 260));
        assert!(t.motion.normal_ms <= 200, "interactive transitions should stay short");
        assert!(t.radii.md < t.radii.composer);
    }

    #[test]
    fn surfaces_step_up_from_the_canvas_in_both_modes() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            let bg = luminance(c.background);
            let sidebar = luminance(c.sidebar);
            let surface = luminance(c.surface);
            let elevated = luminance(c.elevated);
            let muted = luminance(c.surface_muted);
            let border = luminance(c.border);
            assert!(sidebar < bg, "{:?}: sidebar should sit a hair under the canvas", theme.mode);
            assert!(surface > bg, "{:?}: surface should lift above the canvas", theme.mode);
            assert!(elevated > surface, "{:?}: elevated should lift above surface", theme.mode);
            if theme.mode == ThemeMode::Dark {
                // On graphite, layers get lighter as they rise and hairlines are lighter.
                assert!(border > surface, "{:?}: hairline border should be visible on surface", theme.mode);
                assert!(
                    muted > bg && muted < surface,
                    "{:?}: muted inset should sit between canvas and surface",
                    theme.mode
                );
            } else {
                // On warm porcelain, a hairline is darker than the panel and insets are
                // slightly darker than the canvas — the same ordering by contrast, inverted.
                assert!(border < surface, "{:?}: hairline border should be visible on surface", theme.mode);
                assert!(
                    muted < bg && muted < surface,
                    "{:?}: muted inset should sit under the canvas and surface",
                    theme.mode
                );
            }
            // The old dark canvas was #0E0E0E (luminance ~0.0043). Keep graphite, not black.
            assert!(bg > 0.006, "{:?}: canvas is too close to dead black", theme.mode);
        }
    }

    #[test]
    fn washes_are_solid_colors_without_gradients() {
        for theme in [Theme::light(), Theme::dark()] {
            let c = theme.colors;
            // The "wash" helpers are kept for API compatibility but must resolve to a
            // single flat colour equal to the semantic canvas / sidebar token. A gradient
            // would compare unequal to the solid Background built from that colour, so
            // this assertion is the runtime guard against re-introducing one.
            assert_eq!(
                c.canvas_wash(),
                Background::from(c.background),
                "{:?}: canvas must stay solid",
                theme.mode
            );
            assert_eq!(
                c.sidebar_wash(),
                Background::from(c.sidebar),
                "{:?}: sidebar must stay solid",
                theme.mode
            );
            assert!(!c.canvas_wash().is_transparent());
            assert!(!c.sidebar_wash().is_transparent());
            // The static secondary tones remain quiet solid accents, not gradients.
            let canvas_delta = (luminance(c.background_top) - luminance(c.background)).abs();
            let sidebar_delta = (luminance(c.sidebar_top) - luminance(c.sidebar)).abs();
            assert!(canvas_delta < 0.02, "{:?}: static canvas tint should stay barely-there", theme.mode);
            assert!(sidebar_delta < 0.02, "{:?}: static sidebar tint should stay barely-there", theme.mode);
        }
    }

    #[test]
    fn ordinary_type_never_goes_below_twelve_pixels() {
        for theme in [Theme::light(), Theme::dark()] {
            let t = theme.typography;
            for (name, size) in [
                ("micro", t.micro),
                ("xs", t.xs),
                ("sm", t.sm),
                ("base", t.base),
                ("lg", t.lg),
                ("xl", t.xl),
                ("display", t.display),
            ] {
                assert!(size >= px(12.0), "{:?}: typography.{name} = {size:?} must be >= 12px", theme.mode);
            }
            assert_eq!(t.micro, px(12.0));
            assert!(t.micro < t.xs, "the smallest tokens must still be ordered");
        }
    }

    #[test]
    fn text_roles_build_a_readable_hierarchy_in_both_modes() {
        use TextRole::*;
        for theme in [Theme::light(), Theme::dark()] {
            let roles = [Display, Title, Heading, BodyStrong, Body, Secondary, Label, Caption];
            for role in roles {
                let style = theme.text_style(role);
                assert!(style.size >= px(12.0), "{role:?} must stay >= 12px");
            }
            // Size ordering from loudest to quietest (BodyStrong/Body share the base size).
            assert!(theme.text_style(Display).size > theme.text_style(Title).size);
            assert!(theme.text_style(Title).size > theme.text_style(Heading).size);
            assert!(theme.text_style(Heading).size > theme.text_style(Body).size);
            assert!(theme.text_style(Body).size >= theme.text_style(Secondary).size);
            assert!(theme.text_style(Secondary).size > theme.text_style(Caption).size);
            // Weight carries part of the hierarchy instead of shrinking type.
            assert!(theme.text_style(Title).weight > theme.text_style(Body).weight);
            assert!(theme.text_style(Heading).weight > theme.text_style(Body).weight);
            assert!(theme.text_style(Label).weight > theme.text_style(Body).weight);
            // Colour separates body / secondary / muted roles.
            assert_eq!(theme.text_style(Body).color, theme.colors.text_primary);
            assert_eq!(theme.text_style(Secondary).color, theme.colors.text_secondary);
            assert_eq!(theme.text_style(Caption).color, theme.colors.text_muted);
            assert_ne!(theme.text_style(Body).color, theme.text_style(Secondary).color);
            assert_ne!(theme.text_style(Secondary).color, theme.text_style(Caption).color);
        }
    }
}
