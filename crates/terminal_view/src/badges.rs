//! How the badges pinned with `zed-term-badge` look. Each names a kind of work (`bug`,
//! `refactor`, `feature`, …) and gets a Lucide icon, a color and a label from
//! `badges.json`, which `zed-term-badge` reads too.

use std::{str::FromStr as _, sync::LazyLock};

use collections::HashMap;
use gpui::{App, Hsla, SharedString, rgb};
use serde::Deserialize;
use theme::ActiveTheme as _;
use ui::{Color, IconName};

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
enum BadgeColor {
    Accent,
    Muted,
    Hue { light: u32, dark: u32 },
}

impl BadgeColor {
    fn parse(name: &str) -> Self {
        let (light, dark) = match name {
            "accent" => return Self::Accent,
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
}

/// One badge as a tab and its hover peek draw it.
#[derive(Clone)]
pub(crate) struct BadgeLook {
    pub(crate) icon: IconName,
    color: BadgeColor,
    pub(crate) label: SharedString,
}

impl BadgeLook {
    pub(crate) fn color(&self, cx: &App) -> Color {
        match self.color {
            BadgeColor::Accent => Color::Accent,
            BadgeColor::Muted => Color::Muted,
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
}

/// `ListTodo` → `IconName::LucideListTodo`, imported by `script/import-lucide-icons`.
fn lucide_icon(name: &str) -> IconName {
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
    IconName::from_str(&snake).unwrap_or_else(|_| panic!("no Lucide icon {name} in Zed"))
}

/// How the badge `name` looks, or the `other` badge for a name not in the list.
pub(crate) fn badge_look(name: &str) -> BadgeLook {
    BADGES
        .get(name)
        .or_else(|| BADGES.get(FALLBACK_BADGE))
        .cloned()
        .expect("badges.json has the fallback badge")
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
