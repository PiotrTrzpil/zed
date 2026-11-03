//! How the badges pinned with `zed-term-badge` look. Each names a kind of work (`bug`,
//! `refactor`, `feature`, …) and gets a Lucide icon, a color and a label from
//! `badges.json`, which `zed-term-badge` reads too.

use std::{str::FromStr as _, sync::LazyLock};

use collections::HashMap;
use gpui::{App, Hsla, SharedString, rgb};
use serde::Deserialize;
use terminal::agent::{AgentBadgeStyle, AgentIconSource};
use theme::ActiveTheme as _;
use ui::{Color, Icon, IconName, IconSize};

/// Shown for a name the list does not have.
const FALLBACK_BADGE: &str = "other";

#[derive(Deserialize)]
struct BadgeFile {
    badges: HashMap<String, BadgeSpec>,
}

#[derive(Deserialize)]
struct BadgeSpec {
    icon: String,
    color: String,
    label: String,
}

static BADGES: LazyLock<HashMap<String, BadgeLook>> = LazyLock::new(|| {
    let file: BadgeFile =
        serde_json::from_str(include_str!("badges.json")).expect("badges.json is valid");
    file.badges
        .into_iter()
        .map(|(name, spec)| {
            let look = BadgeLook {
                icon: lucide_icon(&spec.icon),
                external_svg: None,
                color: BadgeColor::parse(&spec.color),
                label: spec.label.into(),
            };
            (name, look)
        })
        .collect()
});

/// Badge colors: Tailwind 600 on light themes, 400 on dark ones. "accent" follows the
/// theme accent and "gray" the muted text color.
#[derive(Clone, Copy)]
pub(crate) enum BadgeColor {
    Accent,
    Muted,
    Success,
    Warning,
    Info,
    Error,
    Hue { light: u32, dark: u32 },
}

fn parse_hex_u32(hex: &str) -> Option<u32> {
    let hex = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok())?
}

impl BadgeColor {
    pub(crate) fn parse(name: &str) -> Self {
        let trimmed = name.trim();
        if let Some((light_hex, dark_hex)) = trimmed.split_once(':')
            && let (Some(light), Some(dark)) = (parse_hex_u32(light_hex), parse_hex_u32(dark_hex))
        {
            return Self::Hue { light, dark };
        }
        if let Some(hex) = parse_hex_u32(trimmed) {
            return Self::Hue {
                light: hex,
                dark: hex,
            };
        }
        let (light, dark) = match trimmed.to_lowercase().as_str() {
            "accent" => return Self::Accent,
            "success" | "green" => return Self::Success,
            "warning" => return Self::Warning,
            "info" | "blue" => return Self::Info,
            "error" | "red" => return Self::Error,
            "orange" => (0xea580c, 0xfb923c),
            "sky" => (0x0284c7, 0x38bdf8),
            "violet" => (0x7c3aed, 0xa78bfa),
            "emerald" => (0x059669, 0x34d399),
            "rose" => (0xe11d48, 0xfb7185),
            "amber" => (0xd97706, 0xfbbf24),
            "indigo" => (0x4f46e5, 0x818cf8),
            "yellow" => (0xca8a04, 0xfacc15),
            "teal" => (0x0d9488, 0x2dd4bf),
            _ => return Self::Muted,
        };
        Self::Hue { light, dark }
    }

    pub(crate) fn to_color(self, cx: &App) -> Color {
        match self {
            BadgeColor::Accent => Color::Accent,
            BadgeColor::Muted => Color::Muted,
            BadgeColor::Success => Color::Success,
            BadgeColor::Warning => Color::Warning,
            BadgeColor::Info => Color::Info,
            BadgeColor::Error => Color::Error,
            BadgeColor::Hue { light, dark } => {
                let hex = if cx.theme().appearance.is_light() {
                    light
                } else {
                    dark
                };
                Color::Custom(Hsla::from(rgb(hex)))
            }
        }
    }

    pub(crate) fn to_hsla(self, cx: &App) -> Hsla {
        let status = cx.theme().status();
        match self {
            BadgeColor::Success => status.success,
            BadgeColor::Warning => status.warning,
            BadgeColor::Info => status.info,
            BadgeColor::Error => status.error,
            other => other.to_color(cx).color(cx),
        }
    }
}

/// One badge as a tab and its hover peek draw it.
#[derive(Clone)]
pub(crate) struct BadgeLook {
    pub(crate) icon: IconName,
    pub(crate) external_svg: Option<SharedString>,
    color: BadgeColor,
    pub(crate) label: SharedString,
}

impl BadgeLook {
    pub(crate) fn from_extension_style(style: &AgentBadgeStyle) -> Self {
        let (icon, external_svg) = match &style.icon {
            AgentIconSource::Named(name) => (
                resolve_named_icon(name).unwrap_or(IconName::LucideTag),
                None,
            ),
            AgentIconSource::ExternalSvg(path) => (IconName::LucideTag, Some(path.clone())),
        };
        Self {
            icon,
            external_svg,
            color: BadgeColor::parse(&style.color),
            label: style.label.clone(),
        }
    }

    pub(crate) fn render_icon(&self, size: IconSize, color: Color) -> Icon {
        let icon = match &self.external_svg {
            Some(svg) => Icon::from_external_svg(svg.clone()),
            None => Icon::new(self.icon),
        };
        icon.size(size).color(color)
    }

    pub(crate) fn color(&self, cx: &App) -> Color {
        self.color.to_color(cx)
    }
}

pub(crate) fn resolve_named_icon(name: &str) -> Option<IconName> {
    let trimmed = name.trim();
    IconName::from_str(trimmed)
        .ok()
        .or_else(|| try_lucide_icon(trimmed))
}

pub(crate) fn render_icon_source(source: &AgentIconSource, fallback: IconName) -> Icon {
    match source {
        AgentIconSource::Named(name) => Icon::new(resolve_named_icon(name).unwrap_or(fallback)),
        AgentIconSource::ExternalSvg(svg) => Icon::from_external_svg(svg.clone()),
    }
}

fn try_lucide_icon(name: &str) -> Option<IconName> {
    let mut snake = String::from("lucide_");
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|next| next.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                snake.push('_');
            }
        }
        snake.extend(c.to_lowercase());
    }
    IconName::from_str(&snake).ok()
}

/// `ListTodo` → `IconName::LucideListTodo`, imported by `script/import-lucide-icons`.
fn lucide_icon(name: &str) -> IconName {
    try_lucide_icon(name).unwrap_or_else(|| panic!("no Lucide icon {name} in Zed"))
}

/// How the badge `name` looks, or the `other` badge for a name not in the list.
pub(crate) fn badge_look(name: &str) -> BadgeLook {
    BADGES
        .get(name)
        .or_else(|| BADGES.get(FALLBACK_BADGE))
        .cloned()
        .expect("badges.json has the fallback badge")
}

pub(crate) fn badge_look_for_agent(
    name: &str,
    overrides: &HashMap<String, AgentBadgeStyle>,
) -> BadgeLook {
    if let Some(style) = overrides.get(name) {
        return BadgeLook::from_extension_style(style);
    }
    badge_look(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_badge_has_its_icon() {
        // Builds the whole list, which panics on an icon that was not imported.
        assert!(BADGES.contains_key(FALLBACK_BADGE));
        assert_eq!(badge_look("refactor").icon, IconName::LucideWrench);
        assert_eq!(badge_look("no-such-badge").icon, IconName::LucideTag);
    }
}
