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
    /// Whether, while idle, a dialog waits on an answer in place of the composer: a
    /// permission prompt or a question.
    pub asking: bool,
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

/// Where an overlay sits on a terminal tab's agent icon: a corner, or the middle of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalIconOverlayPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Right,
    Bottom,
    Left,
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
    /// Whether the pulse snaps on and off each half period instead of fading.
    pub blink: bool,
}

/// A file the agent reads from its working directory, as the manifest's `project_files`
/// names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAgentFile {
    /// The path relative to the working directory, as listed in `project_files`.
    pub path: String,
    /// The file's text.
    pub content: String,
}

/// One process of an agent's tree, with only what its manifest entry asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalAgentProcess {
    /// The process id.
    pub pid: u32,
    /// The process's arguments, the program first.
    pub argv: Vec<String>,
    /// Only variables named in the agent's `process_env` that are set.
    pub env: Vec<(String, String)>,
    /// Open files under the agent's `read_dirs`, when `open_files` is on (at most 64).
    pub open_files: Vec<String>,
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
    /// The agent's process id, for reading its session files; `None` for remote terminals.
    pub pid: Option<u32>,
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
    /// A sound to play while this style is in effect.
    pub bell: Option<TerminalBell>,
}

/// A sound Zed plays for an agent's terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSound {
    /// The system's alert sound.
    SystemBell,
    /// One of Zed's own sounds by name, such as "agent_done".
    Zed(String),
    /// A WAV file, as a path relative to the extension root.
    File(String),
}

/// A sound that plays when a style carrying it takes effect, and repeats while it stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBell {
    pub sound: TerminalSound,
    /// Play again this often, in milliseconds; none plays once.
    pub interval_ms: Option<u32>,
    /// Whether to play while the terminal is focused in an active window.
    pub when_focused: bool,
}

/// Where in the terminal UI an extension-drawn view goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalViewSlot {
    /// The tab itself, in place of the agent icon, its overlays and the title.
    Tab,
    /// The strip above the terminal content.
    Header,
    /// The tab's hover peek, in place of the title, details and badges layout.
    Peek,
    /// A card shown on hovering a header node whose `tooltip_view` names it.
    HeaderPeek,
    /// A card opened by an `OpenPanel` effect at the clicked node; it stays open until a
    /// click outside it or Escape, and renders again on each refresh while open.
    Panel,
}

/// How a row or column lines up its children along its main axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalViewAlign {
    Start,
    Center,
    End,
    /// Space spread between the children.
    Between,
}

/// Layout of a row or column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalViewLayout {
    /// Gap between children in pixels.
    pub gap: u8,
    pub align: TerminalViewAlign,
    /// Whether children wrap onto more lines when they do not fit.
    pub wrap: bool,
}

/// Text size, relative to the UI font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalViewTextSize {
    XSmall,
    Small,
    Default,
}

/// A run of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalViewText {
    pub text: String,
    pub size: TerminalViewTextSize,
    pub bold: bool,
    /// Whether to cut the text with an ellipsis when it does not fit.
    pub truncate: bool,
}

/// What one node in a view draws.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalViewKind {
    /// A horizontal box of the node's children.
    Row(TerminalViewLayout),
    /// A vertical box of the node's children.
    Column(TerminalViewLayout),
    Text(TerminalViewText),
    /// An icon (built-in name or SVG path relative to the extension root).
    Icon(String),
    /// A rounded pill with a short label.
    Pill(String),
    /// A circular dot with the given diameter in pixels.
    Dot(f32),
    /// A meter filled to this percentage (0 to 100).
    Meter(u8),
    /// A rotating spinner ring with the given diameter in pixels.
    Spinner(f32),
    /// A thin separator line across the parent's cross axis.
    Divider,
    /// Draws the node's children on this corner of its parent instead of in its flow.
    Overlay(TerminalIconOverlayPosition),
    /// A ring around the node's children, filled to `percent` (0 to 100), `size` pixels across.
    Ring {
        percent: u8,
        size: f32,
    },
}

/// One node of a view: a flat list where each node names its parent by index, and a
/// parent comes before its children.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalViewNode {
    /// Index of the parent node in the list; `None` for a root.
    pub parent: Option<u32>,
    pub kind: TerminalViewKind,
    /// Color name or hex; `None` for the default.
    pub color: Option<String>,
    /// Text shown on hover.
    pub tooltip: Option<String>,
    /// A view shown as a card on hover, in place of `tooltip`, which shows while that slot
    /// has no view.
    pub tooltip_view: Option<TerminalViewSlot>,
    /// Action id handed back to `terminal_view_action` when the node is clicked.
    pub action: Option<String>,
    /// Optional pulse animation period in milliseconds.
    pub pulse_ms: Option<u32>,
}

/// One entry of a menu opened by a view action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalMenuItem {
    pub label: String,
    /// An icon (built-in name or SVG path relative to the extension root).
    pub icon: Option<String>,
    /// Action id handed back to `terminal_view_action` when the entry is picked.
    pub action: String,
    /// Whether to draw a separator above the entry.
    pub separator_before: bool,
}

/// What Zed does after a view action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalViewEffect {
    /// Types the text into the terminal, without Enter.
    TypeText(String),
    /// Types the text into the terminal and presses Enter.
    SendLine(String),
    /// Opens a file path or URL.
    OpenLink(String),
    /// Copies the text to the clipboard.
    Copy(String),
    /// Opens a menu at the clicked node.
    Menu(Vec<TerminalMenuItem>),
    /// Renders the terminal's views again.
    Refresh,
    /// Opens the `Panel` slot's view as a card at the clicked node (closes it when open).
    OpenPanel,
}

/// Input state passed to an extension when rendering a view or handling its action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalViewContext {
    /// The identifier of the detected agent.
    pub agent_id: String,
    /// The agent's process id, for reading its session files; `None` for remote terminals.
    pub pid: Option<u32>,
    /// The current status of the agent.
    pub status: TerminalAgentStatus,
    /// Names of badges pinned on the terminal.
    pub badges: Vec<String>,
    /// Whether the agent marked its current task as done.
    pub done: bool,
    /// Whether the terminal's tab is focused.
    pub active: bool,
    /// Width the slot has in pixels, rounded down to a size bucket.
    pub width_px: u32,
}

/// Shake or tremble of the caret warning block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerminalCaretMotion {
    /// Largest sideways offset in pixels (vertical is two thirds of it).
    pub distance_px: f32,
    /// Largest rotation in degrees.
    pub rotate_deg: f32,
    /// One back-and-forth in milliseconds.
    pub period_ms: u32,
}

/// An icon drawn on a corner of the caret warning block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCaretMark {
    /// Built-in icon name or SVG path relative to the extension root.
    pub icon: String,
    /// Color name or hex; `None` for the default.
    pub color: Option<String>,
    pub position: TerminalIconOverlayPosition,
    /// Optional pulse animation period in milliseconds.
    pub pulse_ms: Option<u32>,
}

/// A block drawn over the terminal's caret to warn about the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalCaretStyle {
    /// Fill of the block (color name or hex).
    pub color: String,
    /// Second color for a top-to-bottom gradient; `None` for a flat fill.
    pub gradient_to: Option<String>,
    /// Brightness pulse period in milliseconds; `None` for steady.
    pub pulse_ms: Option<u32>,
    /// Shake or tremble; `None` for still.
    pub motion: Option<TerminalCaretMotion>,
    /// Icons on the block's corners.
    pub marks: Vec<TerminalCaretMark>,
    /// Text shown when hovering the block.
    pub tooltip: Option<String>,
    /// Asks for the style again after this many milliseconds even when nothing else changed.
    pub recheck_ms: Option<u32>,
}
