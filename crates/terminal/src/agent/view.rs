//! Views an agent's extension draws in slots of the terminal UI: a small tree of rows,
//! columns, text and status marks per slot, read when the agent changes and cached here,
//! so extension code never runs while Zed draws.

use gpui::SharedString;

use super::{AgentIconOverlayPosition, AgentIconSource, AgentKind, AgentStatus};

/// The most nodes kept for one slot.
pub const MAX_VIEW_NODES: usize = 64;

/// The most characters kept of one text, pill label or tooltip.
pub const MAX_VIEW_TEXT_CHARS: usize = 200;

/// Slot widths are passed to the extension rounded down to a multiple of this, and a
/// slot is drawn again only when its width crosses into another bucket.
pub const VIEW_WIDTH_BUCKET_PX: u32 = 40;

/// The width a slot's bucket is taken from before it has been laid out once.
const UNMEASURED_WIDTH_PX: f32 = 400.;

/// Where in the terminal UI an extension-drawn view goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentViewSlot {
    /// The tab itself, in place of the agent icon, its overlays and the title.
    Tab,
    /// The agent's part of the strip above the terminal content.
    Header,
    /// The tab's hover peek, in place of the title, details and badges layout.
    Peek,
    /// A card shown on hovering a header node whose `tooltip_view` names it.
    HeaderPeek,
    /// A card an `OpenPanel` effect opens at the clicked node; it stays open until a
    /// click outside it or Escape, and is drawn again on each refresh while open.
    Panel,
}

impl AgentViewSlot {
    pub const ALL: [Self; 5] = [
        Self::Tab,
        Self::Header,
        Self::Peek,
        Self::HeaderPeek,
        Self::Panel,
    ];
}

/// `width` rounded down to its size bucket, in pixels.
pub fn view_width_bucket(width: f32) -> u32 {
    let width = if width.is_finite() { width.max(0.) } else { 0. };
    (width as u32 / VIEW_WIDTH_BUCKET_PX) * VIEW_WIDTH_BUCKET_PX
}

/// The bucket of a slot that has not been laid out yet.
pub(crate) fn unmeasured_view_width() -> u32 {
    view_width_bucket(UNMEASURED_WIDTH_PX)
}

/// A color an extension names for a badge, overlay or view node: a theme color, a named
/// hue (Tailwind 600 on light themes, 400 on dark ones), or hex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentColor {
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

impl AgentColor {
    /// Parses a color name, `#rrggbb` or `#light:#dark`; `None` when it is none of them.
    pub fn parse(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if let Some((light_hex, dark_hex)) = trimmed.split_once(':')
            && let (Some(light), Some(dark)) = (parse_hex_u32(light_hex), parse_hex_u32(dark_hex))
        {
            return Some(Self::Hue { light, dark });
        }
        if let Some(hex) = parse_hex_u32(trimmed) {
            return Some(Self::Hue {
                light: hex,
                dark: hex,
            });
        }
        let (light, dark) = match trimmed.to_lowercase().as_str() {
            "accent" => return Some(Self::Accent),
            "muted" | "gray" | "grey" => return Some(Self::Muted),
            "success" | "green" => return Some(Self::Success),
            "warning" => return Some(Self::Warning),
            "info" | "blue" => return Some(Self::Info),
            "error" | "red" => return Some(Self::Error),
            "orange" => (0xea580c, 0xfb923c),
            "sky" => (0x0284c7, 0x38bdf8),
            "violet" => (0x7c3aed, 0xa78bfa),
            "emerald" => (0x059669, 0x34d399),
            "rose" => (0xe11d48, 0xfb7185),
            "amber" => (0xd97706, 0xfbbf24),
            "indigo" => (0x4f46e5, 0x818cf8),
            "yellow" => (0xca8a04, 0xfacc15),
            "teal" => (0x0d9488, 0x2dd4bf),
            _ => return None,
        };
        Some(Self::Hue { light, dark })
    }
}

/// How a row or column lines up its children along its main axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentViewAlign {
    Start,
    Center,
    End,
    Between,
}

/// Layout of a row or column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentViewLayout {
    /// Gap between children in pixels.
    pub gap: u8,
    pub align: AgentViewAlign,
    pub wrap: bool,
}

/// Text size, relative to the UI font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentViewTextSize {
    XSmall,
    Small,
    Default,
}

/// A run of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentViewText {
    pub text: SharedString,
    pub size: AgentViewTextSize,
    pub bold: bool,
    pub truncate: bool,
}

/// What one node in a view draws.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentViewKind {
    Row(AgentViewLayout),
    Column(AgentViewLayout),
    Text(AgentViewText),
    Icon(AgentIconSource),
    Pill(SharedString),
    /// Diameter in pixels.
    Dot(f32),
    /// Filled to this percentage, at most 100.
    Meter(u8),
    /// Diameter in pixels.
    Spinner(f32),
    Divider,
    /// The node's children, drawn on this corner of its parent instead of in its flow.
    Overlay(AgentIconOverlayPosition),
    /// A ring `size` pixels across, filled to `percent` (at most 100), with the node's
    /// children centered inside it.
    Ring {
        percent: u8,
        size: f32,
    },
}

impl AgentViewKind {
    /// Whether nodes may name this one as their parent.
    pub fn has_children(&self) -> bool {
        matches!(
            self,
            Self::Row(_) | Self::Column(_) | Self::Overlay(_) | Self::Ring { .. }
        )
    }
}

/// One node of a view as the extension returned it, before [`sanitize_view`].
#[derive(Clone, Debug, PartialEq)]
pub struct RawAgentViewNode {
    pub parent: Option<u32>,
    pub kind: AgentViewKind,
    pub color: Option<String>,
    pub tooltip: Option<String>,
    pub tooltip_view: Option<AgentViewSlot>,
    pub action: Option<String>,
    pub pulse_ms: Option<u32>,
}

/// One node of a cached view. Its parent comes before it in the list and can hold
/// children.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentViewNode {
    pub parent: Option<usize>,
    pub kind: AgentViewKind,
    /// `None` draws the default color, also for a color Zed does not know.
    pub color: Option<AgentColor>,
    pub tooltip: Option<SharedString>,
    /// A view shown as a card on hover, in place of `tooltip`, which shows while that slot
    /// has no view.
    pub tooltip_view: Option<AgentViewSlot>,
    /// Handed back to the extension when the node is clicked.
    pub action: Option<SharedString>,
    pub pulse_ms: Option<u32>,
}

/// One entry of a menu a view action opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMenuItem {
    pub label: SharedString,
    pub icon: Option<AgentIconSource>,
    pub action: SharedString,
    pub separator_before: bool,
}

/// What Zed does after a click on a view node or menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentViewEffect {
    /// Types the text into the terminal, without Enter.
    TypeText(String),
    /// Types the text into the terminal and presses Enter.
    SendLine(String),
    /// Opens a file path or URL.
    OpenLink(String),
    /// Copies the text to the clipboard.
    Copy(String),
    /// Opens a menu at the clicked node.
    Menu(Vec<AgentMenuItem>),
    /// Renders the terminal's views again.
    Refresh,
    /// Opens the `Panel` slot's view as a card at the clicked node (closes it when open).
    OpenPanel,
}

/// What an extension is told when it draws a slot or handles a click in one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentViewContext {
    pub kind: AgentKind,
    /// `None` for remote terminals.
    pub pid: Option<u32>,
    pub status: AgentStatus,
    pub status_label: Option<String>,
    pub badges: Vec<String>,
    pub done: bool,
    /// Whether the terminal has focus.
    pub active: bool,
    /// The slot's width rounded down to its [`view_width_bucket`].
    pub width_px: u32,
}

pub(super) fn cap_text(text: String) -> SharedString {
    match text.char_indices().nth(MAX_VIEW_TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]).into(),
        None => text.into(),
    }
}

fn cap_size(size: f32) -> f32 {
    if size.is_finite() {
        size.clamp(1., 64.)
    } else {
        8.
    }
}

/// Makes an extension's view safe to cache and draw: keeps at most [`MAX_VIEW_NODES`]
/// nodes, drops each node whose parent is missing, not earlier in the list, or one that
/// cannot hold children (with its subtree), caps texts at [`MAX_VIEW_TEXT_CHARS`] and
/// treats unknown colors as the default.
pub fn sanitize_view(nodes: Vec<RawAgentViewNode>) -> Vec<AgentViewNode> {
    // Where each input node went in the output, if it was kept.
    let mut kept: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    let mut view: Vec<AgentViewNode> = Vec::new();
    for (index, node) in nodes.into_iter().enumerate() {
        let parent = match node.parent {
            None => Ok(None),
            Some(parent) => match usize::try_from(parent) {
                Ok(parent) if parent < index => kept[parent]
                    .filter(|&parent| view[parent].kind.has_children())
                    .map(Some)
                    .ok_or(()),
                _ => Err(()),
            },
        };
        let (Ok(parent), true) = (parent, view.len() < MAX_VIEW_NODES) else {
            kept.push(None);
            continue;
        };
        let kind = match node.kind {
            AgentViewKind::Text(text) => AgentViewKind::Text(AgentViewText {
                text: cap_text(text.text.to_string()),
                ..text
            }),
            AgentViewKind::Pill(label) => AgentViewKind::Pill(cap_text(label.to_string())),
            AgentViewKind::Dot(size) => AgentViewKind::Dot(cap_size(size)),
            AgentViewKind::Spinner(size) => AgentViewKind::Spinner(cap_size(size)),
            AgentViewKind::Ring { percent, size } => AgentViewKind::Ring {
                percent: percent.min(100),
                size: cap_size(size),
            },
            AgentViewKind::Meter(percent) => AgentViewKind::Meter(percent.min(100)),
            kind => kind,
        };
        kept.push(Some(view.len()));
        view.push(AgentViewNode {
            parent,
            kind,
            color: node.color.as_deref().and_then(AgentColor::parse),
            tooltip: node
                .tooltip
                .filter(|tooltip| !tooltip.trim().is_empty())
                .map(cap_text),
            tooltip_view: node.tooltip_view,
            action: node
                .action
                .filter(|action| !action.trim().is_empty())
                .map(Into::into),
            pulse_ms: node.pulse_ms.filter(|&period| period > 0),
        });
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(parent: Option<u32>, kind: AgentViewKind) -> RawAgentViewNode {
        RawAgentViewNode {
            parent,
            kind,
            color: None,
            tooltip: None,
            tooltip_view: None,
            action: None,
            pulse_ms: None,
        }
    }

    fn row() -> AgentViewKind {
        AgentViewKind::Row(AgentViewLayout {
            gap: 4,
            align: AgentViewAlign::Start,
            wrap: false,
        })
    }

    fn pill(label: &str) -> AgentViewKind {
        AgentViewKind::Pill(label.to_owned().into())
    }

    fn parents(view: &[AgentViewNode]) -> Vec<Option<usize>> {
        view.iter().map(|node| node.parent).collect()
    }

    #[test]
    fn keeps_a_valid_tree() {
        let view = sanitize_view(vec![
            node(None, row()),
            node(Some(0), pill("a")),
            node(Some(0), row()),
            node(Some(2), pill("b")),
        ]);
        assert_eq!(parents(&view), [None, Some(0), Some(0), Some(2)]);
    }

    #[test]
    fn drops_bad_parents_with_their_subtrees() {
        let view = sanitize_view(vec![
            node(None, row()),
            // Out of range.
            node(Some(9), row()),
            // Child of the dropped node.
            node(Some(1), pill("gone")),
            // Not earlier in the list: names itself.
            node(Some(3), row()),
            // A leaf cannot hold children.
            node(Some(0), pill("leaf")),
            node(Some(4), pill("under leaf")),
            node(Some(0), pill("kept")),
        ]);
        assert_eq!(parents(&view), [None, Some(0), Some(0)]);
        assert_eq!(view[2].kind, pill("kept"));
    }

    #[test]
    fn caps_nodes_and_text() {
        let mut nodes = vec![node(None, row())];
        nodes.extend((0..100).map(|_| node(Some(0), pill("x"))));
        assert_eq!(sanitize_view(nodes).len(), MAX_VIEW_NODES);

        let long = "é".repeat(MAX_VIEW_TEXT_CHARS + 50);
        let view = sanitize_view(vec![RawAgentViewNode {
            tooltip: Some(long.clone()),
            ..node(None, pill(&long))
        }]);
        let AgentViewKind::Pill(label) = &view[0].kind else {
            panic!("expected a pill");
        };
        assert_eq!(label.chars().count(), MAX_VIEW_TEXT_CHARS + 1);
        assert!(label.ends_with('…'));
        assert_eq!(
            view[0]
                .tooltip
                .as_ref()
                .map(|tooltip| tooltip.chars().count()),
            Some(MAX_VIEW_TEXT_CHARS + 1)
        );
    }

    #[test]
    fn unknown_colors_are_the_default() {
        let colored = |color: &str| RawAgentViewNode {
            color: Some(color.to_owned()),
            ..node(None, pill("x"))
        };
        let view = sanitize_view(vec![
            colored("teal"),
            colored("#ff0000"),
            colored("chartreuse"),
            colored("#12"),
        ]);
        let colors: Vec<_> = view.iter().map(|node| node.color).collect();
        assert_eq!(
            colors,
            [
                Some(AgentColor::Hue {
                    light: 0x0d9488,
                    dark: 0x2dd4bf
                }),
                Some(AgentColor::Hue {
                    light: 0xff0000,
                    dark: 0xff0000
                }),
                None,
                None,
            ]
        );
    }

    #[test]
    fn widths_round_down_to_buckets() {
        assert_eq!(view_width_bucket(0.), 0);
        assert_eq!(view_width_bucket(39.9), 0);
        assert_eq!(view_width_bucket(40.), 40);
        assert_eq!(view_width_bucket(119.), 80);
        assert_eq!(view_width_bucket(120.), 120);
        assert_eq!(view_width_bucket(-5.), 0);
        assert_eq!(view_width_bucket(f32::NAN), 0);
        assert_eq!(unmeasured_view_width(), 400);
    }
}
