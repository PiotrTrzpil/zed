/// Whether a coding agent in a terminal is empty, waiting on the user, or working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalAgentPresence {
    /// Started, with no conversation yet (or just cleared).
    Empty,
    /// Waiting on the user: the composer, or a dialog in its place.
    Idle,
    /// Working on a turn.
    Busy,
}

/// The status of a coding agent as read off the terminal screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAgentStatus {
    /// Whether the agent is empty, idle, or busy.
    pub presence: TerminalAgentPresence,
    /// Background shells and subagents still running.
    pub background: u32,
    /// Agent loops still running.
    pub loops: u32,
    /// Optional custom status line for the tab's hover peek.
    pub status_label: Option<String>,
}

/// Conversation metadata for a running terminal agent process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalAgentConversation {
    /// Unique identifier for the current conversation session.
    pub session_id: Option<String>,
    /// The conversation's title.
    pub title: Option<String>,
    /// Summary or description of the last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent.
    pub last_input: Option<String>,
    /// Badge names pinned for this conversation.
    pub badges: Vec<String>,
    /// Whether the agent marked its current task as done.
    pub done: Option<bool>,
    /// Optional file path or URL associated with the finished task.
    pub link: Option<String>,
    /// Extra facts about the conversation, shown in the tab's hover peek in this order.
    pub details: Vec<TerminalAgentDetailSection>,
}

/// A titled group of facts in a terminal tab's hover peek.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalAgentDetailSection {
    /// Heading of the group; empty for none.
    pub title: String,
    pub rows: Vec<TerminalAgentDetail>,
}

/// One fact in a terminal tab's hover peek.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalAgentDetail {
    pub label: String,
    pub value: String,
    /// A meter filled to this percentage (0 to 100).
    pub percent: Option<u8>,
}

/// Visual style for a badge pinned on a terminal tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBadgeStyle {
    /// Built-in icon name (e.g., "lucide_wrench") or SVG path relative to the extension root.
    pub icon: String,
    /// Color name or hex string.
    pub color: String,
    /// Human-readable label shown in the tab's hover peek.
    pub label: String,
}

/// Corner position for an overlay on a terminal tab's agent icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalIconOverlayPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The visual shape of an overlay on a terminal tab's agent icon.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalIconOverlayKind {
    /// A circular status dot with the given diameter in pixels.
    Dot(f32),
    /// A circular status dot with a checkmark inside, with the given diameter in pixels.
    CheckDot(f32),
    /// A rounded pill displaying a short text count or label.
    Pill(String),
    /// A rotating spinner ring with the given diameter in pixels.
    Spinner(f32),
    /// An icon (built-in name or SVG path relative to the extension root).
    Icon(String),
}

/// An overlay rendered on top of the terminal tab's agent icon.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalIconOverlay {
    /// Which corner of the icon to anchor this overlay to.
    pub position: TerminalIconOverlayPosition,
    /// What kind of overlay to draw.
    pub kind: TerminalIconOverlayKind,
    /// Color name or hex string.
    pub color: String,
    /// Optional pulse animation period in milliseconds.
    pub pulse_ms: Option<u32>,
    /// Optional faster pulse animation period in milliseconds when the terminal has unfocused idle attention.
    pub urgent_pulse_ms: Option<u32>,
    /// Whether to stop pulsing when the terminal tab is active.
    pub stop_pulse_when_active: bool,
}

/// Input state passed to an extension when styling a terminal tab's agent icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAgentIconContext {
    /// The identifier of the detected agent.
    pub agent_id: String,
    /// The current status of the agent.
    pub status: TerminalAgentStatus,
    /// Names of badges pinned on the terminal.
    pub badges: Vec<String>,
    /// Whether the agent marked its current task as done.
    pub done: bool,
}

/// Custom visual style for a terminal tab's agent icon, status overlays, and badges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalIconStyle {
    /// Optional override for the base agent icon (built-in icon name or SVG path relative to the extension root).
    pub icon: Option<String>,
    /// Status overlays to draw around the agent icon.
    pub overlays: Vec<TerminalIconOverlay>,
    /// Resolved badge styles to draw in the badge strip and hover peek.
    pub badges: Vec<TerminalBadgeStyle>,
    /// Optional override for whether the agent's task is marked done.
    pub done: Option<bool>,
    /// Optional override for the clickable file path or URL button on the tab.
    pub link: Option<String>,
}
