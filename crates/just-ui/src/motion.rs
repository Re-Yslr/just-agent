//! Shared, short, quiet transitions for Just Agent views.
//!
//! GPUI's [`AnimationExt`] runs one-shot animations with its own frame scheduler and
//! automatically snaps to the final state when [`gpui::App::reduce_motion`] is enabled.
//! Views with their own `reduce_motion` preference pass it here as well: when it is true
//! `RevealSpec` constructors return `None` and `reveal` renders the final element directly,
//! so no animation frames are scheduled at all. One-shot animations stop when finished;
//! no background thread or periodic ticker is created by this module.

use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled, px};

use crate::theme::{Motion, Theme};

/// Which shared motion duration a transition uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionSpeed {
    /// 120 ms: small highlights, chips and hover-adjacent feedback.
    Fast,
    /// 180 ms: section bodies, panels, menus and expandable cards.
    Normal,
    /// 260 ms: reserved for larger surfaces; interactive switches prefer Fast/Normal.
    Slow,
}

impl MotionSpeed {
    pub const fn duration_ms(self, motion: &Motion) -> u64 {
        match self {
            Self::Fast => motion.fast_ms,
            Self::Normal => motion.normal_ms,
            Self::Slow => motion.slow_ms,
        }
    }

    pub const fn duration(self, motion: &Motion) -> Duration {
        Duration::from_millis(self.duration_ms(motion))
    }
}

/// Cubic ease-out: quick to leave the start, soft landing at the end.
pub fn ease_out_cubic(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

/// A short one-shot enter transition: fade in, optionally with a small offset.
///
/// The pure `*_at(progress)` helpers are used by both the GPUI animator and unit tests, so
/// the tested curve is the exact one rendered in views. `progress` is normalized time in
/// `0..=1`; opacity starts at 0 and offsets start at their configured value, landing at
/// opacity 1 and offset 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RevealSpec {
    pub duration_ms: u64,
    pub offset_x: f32,
    pub offset_y: f32,
}

impl RevealSpec {
    /// Fade-only enter transition; safe for absolutely positioned overlays and layouts
    /// whose bounds must stay stable (settings pages, menus, popovers).
    pub fn fade(theme: &Theme, speed: MotionSpeed, reduce_motion: bool) -> Option<Self> {
        if reduce_motion {
            return None;
        }
        Some(Self { duration_ms: speed.duration_ms(&theme.motion), offset_x: 0.0, offset_y: 0.0 })
    }

    /// Fade plus a subtle vertical rise (typically 2–6 px) for normal-flow content.
    pub fn rise(theme: &Theme, speed: MotionSpeed, reduce_motion: bool, offset_y: f32) -> Option<Self> {
        if reduce_motion {
            return None;
        }
        Some(Self {
            duration_ms: speed.duration_ms(&theme.motion),
            offset_x: 0.0,
            offset_y: offset_y.clamp(0.0, 8.0),
        })
    }

    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms)
    }

    /// Eased progress for normalized time `progress` in `0..=1`.
    pub fn eased(&self, progress: f32) -> f32 {
        ease_out_cubic(progress)
    }

    /// Opacity at normalized time `progress`: 0 → 1.
    pub fn opacity_at(&self, progress: f32) -> f32 {
        self.eased(progress)
    }

    /// Vertical offset at normalized time `progress`: `offset_y` → 0.
    pub fn offset_y_at(&self, progress: f32) -> f32 {
        self.offset_y * (1.0 - self.eased(progress))
    }

    /// Horizontal offset at normalized time `progress`: `offset_x` → 0.
    pub fn offset_x_at(&self, progress: f32) -> f32 {
        self.offset_x * (1.0 - self.eased(progress))
    }

    /// One-shot GPUI animation with a linear clock; the animator applies the cubic ease-out
    /// through `opacity_at` / `offset_*_at`. Frame rate is capped at 60 fps and the
    /// animation stops after `duration_ms`.
    pub fn animation(&self) -> Animation {
        Animation::new(self.duration()).with_max_fps(60.0)
    }
}

/// Render `element` with a one-shot fade/rise transition, or directly in its final state
/// when `spec` is `None` (local reduce-motion or a static surface).
///
/// The caller supplies a key that changes whenever the transition should replay (for
/// example a tab id plus a transition epoch). GPUI also honors the app-level
/// `reduce_motion` preference automatically for the wrapped animation.
pub fn reveal<E>(id: impl Into<ElementId>, element: E, spec: Option<RevealSpec>) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    let Some(spec) = spec else {
        return element.into_any_element();
    };
    element
        .with_animation(id, spec.animation(), move |element, progress| {
            let mut element = element.opacity(spec.opacity_at(progress));
            if spec.offset_y != 0.0 {
                element = element.relative().top(px(spec.offset_y_at(progress)));
            }
            if spec.offset_x != 0.0 {
                element = element.relative().left(px(spec.offset_x_at(progress)));
            }
            element
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeMode;

    #[test]
    fn ease_out_is_bounded_and_front_loaded() {
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        let mid = ease_out_cubic(0.5);
        assert!(mid > 0.5, "ease-out should advance faster than linear at the midpoint");
        assert!(mid < 1.0);
        assert!(ease_out_cubic(0.25) < mid);
        assert!(mid < ease_out_cubic(0.75));
    }

    #[test]
    fn reveal_spec_has_initial_mid_and_final_states() {
        let theme = Theme::dark();
        let spec = RevealSpec::rise(&theme, MotionSpeed::Normal, false, 4.0).expect("motion enabled");
        assert_eq!(spec.duration_ms, 180);
        assert_eq!(spec.opacity_at(0.0), 0.0);
        assert_eq!(spec.offset_y_at(0.0), 4.0);
        assert_eq!(spec.offset_x_at(0.0), 0.0);
        let mid = spec.opacity_at(0.5);
        assert!(mid > 0.5 && mid < 1.0);
        assert!(spec.offset_y_at(0.5) > 0.0 && spec.offset_y_at(0.5) < 2.0);
        assert_eq!(spec.opacity_at(1.0), 1.0);
        assert_eq!(spec.offset_y_at(1.0), 0.0);
        assert_eq!(spec.offset_x_at(1.0), 0.0);
        assert_eq!(spec.duration(), Duration::from_millis(180));
    }

    #[test]
    fn reduce_motion_disables_reveal_specs() {
        let theme = Theme::dark();
        assert!(RevealSpec::fade(&theme, MotionSpeed::Fast, true).is_none());
        assert!(RevealSpec::rise(&theme, MotionSpeed::Normal, true, 4.0).is_none());
        assert!(RevealSpec::fade(&Theme::light(), MotionSpeed::Slow, true).is_none());
    }

    #[test]
    fn motion_speeds_follow_theme_durations_and_stay_short() {
        let theme = Theme::for_mode(ThemeMode::Dark);
        assert_eq!(MotionSpeed::Fast.duration_ms(&theme.motion), 120);
        assert_eq!(MotionSpeed::Normal.duration_ms(&theme.motion), 180);
        assert_eq!(MotionSpeed::Slow.duration_ms(&theme.motion), 260);
        assert!(MotionSpeed::Fast.duration(&theme.motion) < MotionSpeed::Normal.duration(&theme.motion));
        assert!(MotionSpeed::Normal.duration_ms(&theme.motion) <= 200);
        let spec = RevealSpec::fade(&theme, MotionSpeed::Fast, false).unwrap();
        assert_eq!(spec.duration_ms, 120);
        assert_eq!(spec.animation().duration, Duration::from_millis(120));
        assert_eq!(spec.animation().max_fps, Some(60.0));
        assert!(spec.animation().oneshot);
    }

    #[test]
    fn offsets_are_clamped_to_a_subtle_range() {
        let theme = Theme::light();
        let spec = RevealSpec::rise(&theme, MotionSpeed::Normal, false, 99.0).unwrap();
        assert_eq!(spec.offset_y, 8.0);
    }
}
