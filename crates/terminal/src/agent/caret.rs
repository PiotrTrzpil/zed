//! The warning block an agent's extension asks to draw over the terminal's caret, such
//! as for a prompt cache running out: its fill, pulse, shake and corner marks.

use std::time::Duration;

use gpui::SharedString;

use super::{AgentColor, AgentIconOverlayPosition, AgentIconSource, view::cap_text};

/// The most corner marks kept.
pub const MAX_CARET_MARKS: usize = 4;

/// The largest shake offset in pixels.
pub const MAX_CARET_DISTANCE_PX: f32 = 4.;

/// The largest shake rotation in degrees.
pub const MAX_CARET_ROTATE_DEG: f32 = 10.;

/// The shortest shake or pulse cycle.
pub const MIN_CARET_PERIOD_MS: u32 = 50;

/// The soonest a caret style is asked for again.
pub const MIN_CARET_RECHECK: Duration = Duration::from_millis(250);

/// Shake or tremble of the caret block, one back-and-forth every `period_ms`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentCaretMotion {
    /// Largest sideways offset in pixels; vertical is two thirds of it.
    pub distance_px: f32,
    /// Largest rotation in degrees.
    pub rotate_deg: f32,
    pub period_ms: u32,
}

/// A corner mark as the extension returned it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawAgentCaretMark {
    pub icon: AgentIconSource,
    pub color: Option<String>,
    pub position: AgentIconOverlayPosition,
    pub pulse_ms: Option<u32>,
}

/// A caret style as the extension returned it, before [`sanitize_caret_style`].
#[derive(Clone, Debug, PartialEq)]
pub struct RawAgentCaretStyle {
    pub color: String,
    pub gradient_to: Option<String>,
    pub pulse_ms: Option<u32>,
    pub motion: Option<AgentCaretMotion>,
    pub marks: Vec<RawAgentCaretMark>,
    pub tooltip: Option<String>,
    pub recheck_ms: Option<u32>,
}

/// An icon on a corner of the caret block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCaretMark {
    pub icon: AgentIconSource,
    /// `None` draws the default color, also for a color Zed does not know.
    pub color: Option<AgentColor>,
    pub position: AgentIconOverlayPosition,
    pub pulse_ms: Option<u32>,
}

/// A cached caret style, safe to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentCaretStyle {
    /// `None` draws the default warning color.
    pub color: Option<AgentColor>,
    /// Bottom color of a top-to-bottom gradient.
    pub gradient_to: Option<AgentColor>,
    pub pulse_ms: Option<u32>,
    pub motion: Option<AgentCaretMotion>,
    pub marks: Vec<AgentCaretMark>,
    pub tooltip: Option<SharedString>,
    /// When to ask for the style again although nothing else changed.
    pub recheck: Option<Duration>,
}

/// The delay before asking again for a style that wants a recheck after `recheck_ms`.
pub fn caret_recheck_delay(recheck_ms: u32) -> Duration {
    Duration::from_millis(u64::from(recheck_ms)).max(MIN_CARET_RECHECK)
}

fn cycle_ms(period_ms: Option<u32>) -> Option<u32> {
    period_ms
        .filter(|&period| period > 0)
        .map(|period| period.max(MIN_CARET_PERIOD_MS))
}

fn clamp_finite(value: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., max)
    } else {
        0.
    }
}

/// Makes an extension's caret style safe to cache and draw: unknown colors become the
/// default, at most [`MAX_CARET_MARKS`] marks, the shake within [`MAX_CARET_DISTANCE_PX`]
/// and [`MAX_CARET_ROTATE_DEG`], cycles at least [`MIN_CARET_PERIOD_MS`] long and the
/// tooltip capped like view texts.
pub fn sanitize_caret_style(style: RawAgentCaretStyle) -> AgentCaretStyle {
    let motion = style
        .motion
        .map(|motion| AgentCaretMotion {
            distance_px: clamp_finite(motion.distance_px, MAX_CARET_DISTANCE_PX),
            rotate_deg: clamp_finite(motion.rotate_deg, MAX_CARET_ROTATE_DEG),
            period_ms: motion.period_ms.max(MIN_CARET_PERIOD_MS),
        })
        .filter(|motion| motion.distance_px > 0. || motion.rotate_deg > 0.);
    AgentCaretStyle {
        color: AgentColor::parse(&style.color),
        gradient_to: style.gradient_to.as_deref().and_then(AgentColor::parse),
        pulse_ms: cycle_ms(style.pulse_ms),
        motion,
        marks: style
            .marks
            .into_iter()
            .take(MAX_CARET_MARKS)
            .map(|mark| AgentCaretMark {
                icon: mark.icon,
                color: mark.color.as_deref().and_then(AgentColor::parse),
                position: mark.position,
                pulse_ms: cycle_ms(mark.pulse_ms),
            })
            .collect(),
        tooltip: style
            .tooltip
            .filter(|tooltip| !tooltip.trim().is_empty())
            .map(cap_text),
        recheck: style.recheck_ms.map(caret_recheck_delay),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::MAX_VIEW_TEXT_CHARS;

    fn mark(color: Option<&str>) -> RawAgentCaretMark {
        RawAgentCaretMark {
            icon: AgentIconSource::Named("snowflake".into()),
            color: color.map(str::to_owned),
            position: AgentIconOverlayPosition::TopRight,
            pulse_ms: Some(10),
        }
    }

    fn style() -> RawAgentCaretStyle {
        RawAgentCaretStyle {
            color: "error".to_owned(),
            gradient_to: Some("orange".to_owned()),
            pulse_ms: None,
            motion: None,
            marks: Vec::new(),
            tooltip: None,
            recheck_ms: None,
        }
    }

    #[test]
    fn unknown_colors_are_the_default() {
        let caret = sanitize_caret_style(RawAgentCaretStyle {
            color: "chartreuse".to_owned(),
            gradient_to: Some("#zz0000".to_owned()),
            marks: vec![mark(Some("nope")), mark(Some("sky"))],
            ..style()
        });
        assert_eq!(caret.color, None);
        assert_eq!(caret.gradient_to, None);
        assert_eq!(caret.marks[0].color, None);
        assert_eq!(
            caret.marks[1].color,
            Some(AgentColor::Hue {
                light: 0x0284c7,
                dark: 0x38bdf8
            })
        );

        let caret = sanitize_caret_style(style());
        assert_eq!(caret.color, Some(AgentColor::Error));
        assert!(caret.gradient_to.is_some());
    }

    #[test]
    fn caps_marks_motion_cycles_and_tooltip() {
        let caret = sanitize_caret_style(RawAgentCaretStyle {
            pulse_ms: Some(5),
            motion: Some(AgentCaretMotion {
                distance_px: 30.,
                rotate_deg: -3.,
                period_ms: 1,
            }),
            marks: (0..7).map(|_| mark(None)).collect(),
            tooltip: Some("x".repeat(MAX_VIEW_TEXT_CHARS + 20)),
            ..style()
        });
        assert_eq!(caret.marks.len(), MAX_CARET_MARKS);
        assert_eq!(caret.marks[0].pulse_ms, Some(MIN_CARET_PERIOD_MS));
        assert_eq!(caret.pulse_ms, Some(MIN_CARET_PERIOD_MS));
        assert_eq!(
            caret.motion,
            Some(AgentCaretMotion {
                distance_px: MAX_CARET_DISTANCE_PX,
                rotate_deg: 0.,
                period_ms: MIN_CARET_PERIOD_MS,
            })
        );
        assert_eq!(
            caret.tooltip.map(|tooltip| tooltip.chars().count()),
            Some(MAX_VIEW_TEXT_CHARS + 1)
        );

        let still = sanitize_caret_style(RawAgentCaretStyle {
            motion: Some(AgentCaretMotion {
                distance_px: f32::NAN,
                rotate_deg: 50.,
                period_ms: 900,
            }),
            ..style()
        });
        assert_eq!(
            still.motion,
            Some(AgentCaretMotion {
                distance_px: 0.,
                rotate_deg: MAX_CARET_ROTATE_DEG,
                period_ms: 900,
            })
        );
    }

    #[test]
    fn rechecks_wait_at_least_the_minimum() {
        assert_eq!(caret_recheck_delay(0), MIN_CARET_RECHECK);
        assert_eq!(caret_recheck_delay(100), MIN_CARET_RECHECK);
        assert_eq!(caret_recheck_delay(250), Duration::from_millis(250));
        assert_eq!(caret_recheck_delay(30_000), Duration::from_secs(30));
        let caret = sanitize_caret_style(RawAgentCaretStyle {
            recheck_ms: Some(10),
            ..style()
        });
        assert_eq!(caret.recheck, Some(MIN_CARET_RECHECK));
    }
}
