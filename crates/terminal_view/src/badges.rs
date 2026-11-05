//! How the badges pinned on a terminal tab look. The extension that detects the agent
//! styles them through its icon style, each with an icon, a color and a label.

use std::str::FromStr as _;

use gpui::{App, Hsla, SharedString, rgb};
use terminal::agent::{AgentBadgeStyle, AgentColor, AgentIconSource};
use theme::ActiveTheme as _;
use ui::{Color, Icon, IconName, IconSize};

/// Badge colors: Tailwind 600 on light themes, 400 on dark ones. "accent" follows the
/// theme accent and "gray" the muted text color.
#[derive(Clone, Copy)]
pub(crate) struct BadgeColor(AgentColor);

impl BadgeColor {
    /// Parses a color name or hex; an unknown one is muted.
    pub(crate) fn parse(name: &str) -> Self {
        Self(AgentColor::parse(name).unwrap_or(AgentColor::Muted))
    }

    pub(crate) fn new(color: AgentColor) -> Self {
        Self(color)
    }

    pub(crate) fn to_color(self, cx: &App) -> Color {
        match self.0 {
            AgentColor::Accent => Color::Accent,
            AgentColor::Muted => Color::Muted,
            AgentColor::Success => Color::Success,
            AgentColor::Warning => Color::Warning,
            AgentColor::Info => Color::Info,
            AgentColor::Error => Color::Error,
            AgentColor::Hue { light, dark } => {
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
        match self.0 {
            AgentColor::Success => status.success,
            AgentColor::Warning => status.warning,
            AgentColor::Info => status.info,
            AgentColor::Error => status.error,
            _ => self.to_color(cx).color(cx),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_can_name_lucide_icons_in_pascal_case() {
        assert_eq!(
            resolve_named_icon("ListTodo"),
            Some(IconName::LucideListTodo)
        );
        assert_eq!(
            resolve_named_icon("lucide_wrench"),
            Some(IconName::LucideWrench)
        );
    }
}
