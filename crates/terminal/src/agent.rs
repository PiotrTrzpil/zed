//! Coding agents (Claude Code, Grok, Codex, Antigravity) running in a terminal: which
//! one is in the foreground, whether it is working or waiting on the user, and the
//! title of its conversation.
//!
//! The status comes from the screen, the way a person reads it: each agent draws a
//! composer with a spinner above it while it works.

mod antigravity;
mod claude;
mod codex;
mod grok;
pub mod sessions;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use collections::{HashMap, HashSet};
use futures::future::BoxFuture;
use gpui::SharedString;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

/// How often a running agent's title is read again. Agents title a conversation during
/// its first turn and may rename it later, without a change of status to notice.
pub(crate) const TITLE_REFRESH: Duration = Duration::from_secs(1);

/// How long a step down from busy must hold before it shows. Agents redraw between
/// steps of a turn, and a frame without the spinner should not flash the tab idle.
pub(crate) const IDLE_HOLD: Duration = Duration::from_millis(300);

fn intern_str(value: &str) -> &'static str {
    static INTERNED: LazyLock<RwLock<HashSet<&'static str>>> =
        LazyLock::new(|| RwLock::new(HashSet::default()));
    if let Some(&existing) = INTERNED.read().get(value) {
        return existing;
    }
    let mut guard = INTERNED.write();
    if let Some(&existing) = guard.get(value) {
        return existing;
    }
    let leaked: &'static str = Box::leak(value.to_owned().into_boxed_str());
    guard.insert(leaked);
    leaked
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Grok,
    Codex,
    Antigravity,
    Custom(&'static str),
}

impl AgentKind {
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_lowercase().as_str() {
            "claude" => Self::Claude,
            "grok" => Self::Grok,
            "codex" => Self::Codex,
            "antigravity" | "agy" => Self::Antigravity,
            other => Self::Custom(intern_str(other)),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Grok => "grok",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Custom(id) => id,
        }
    }

    /// The agent a process name or `argv[0]` names. Shells and other tools are `None`.
    ///
    /// The native Claude Code install runs a binary named after its version
    /// (`2.1.283`), so callers pass `argv[0]` too. macOS truncates process names to
    /// 15 characters (`grok-1.0.5-maco`), which a prefix match still catches.
    pub fn from_command(command: &str) -> Option<Self> {
        let base = normalize_command_base(command);
        if base.is_empty() {
            return None;
        }
        if let Some(kind) = TerminalAgentRegistry::detect_from_manifests(&base) {
            return Some(kind);
        }
        if base.starts_with("grok") {
            Some(Self::Grok)
        } else if base.starts_with("claude") {
            Some(Self::Claude)
        } else if base.starts_with("codex") {
            Some(Self::Codex)
        } else if base == "agy" || base.starts_with("agy-") || base.starts_with("antigravity") {
            Some(Self::Antigravity)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        if let Some(label) = TerminalAgentRegistry::agent_label(self) {
            return label;
        }
        match self {
            Self::Claude => "Claude Code",
            Self::Grok => "Grok",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Custom(id) => id,
        }
    }

    pub fn short_label(self) -> &'static str {
        if let Some(label) = TerminalAgentRegistry::agent_label(self) {
            return label;
        }
        match self {
            Self::Claude => "Claude",
            Self::Grok => "Grok",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Custom(id) => id,
        }
    }
}

fn normalize_command_base(command: &str) -> String {
    let base = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .trim()
        .trim_start_matches('-')
        .to_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".bin"))
        .unwrap_or(&base)
        .to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentPresence {
    /// Started, with no conversation yet (or just cleared).
    Empty,
    /// Waiting on the user: the composer, or a dialog in its place.
    Idle,
    /// Working on a turn.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentStatus {
    pub kind: AgentKind,
    pub presence: AgentPresence,
    /// Background shells and subagents still running.
    pub background: u32,
    /// Grok loops still running.
    pub loops: u32,
}

impl AgentStatus {
    fn new(kind: AgentKind, presence: AgentPresence) -> Self {
        Self {
            kind,
            presence,
            background: 0,
            loops: 0,
        }
    }
}

/// The agent's status as drawn on `lines`, the rows of the screen from top to bottom.
/// An agent in the foreground whose chrome is not on screen (still starting, or
/// between redraws) reads as empty.
pub fn inspect(kind: AgentKind, lines: &[String]) -> AgentStatus {
    let detected = match kind {
        AgentKind::Claude => claude::detect(lines),
        AgentKind::Grok => grok::detect(lines),
        AgentKind::Codex => codex::detect(lines),
        AgentKind::Antigravity => antigravity::detect(lines),
        AgentKind::Custom(_) => None,
    };
    detected.unwrap_or_else(|| AgentStatus::new(kind, AgentPresence::Empty))
}

/// How an icon is sourced: either a built-in Zed icon name or an external SVG path on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentIconSource {
    Named(SharedString),
    ExternalSvg(SharedString),
}

impl AgentIconSource {
    pub fn from_extension_str(icon: &str, extension_dir: &Path) -> Self {
        let trimmed = icon.trim();
        if trimmed.ends_with(".svg") || trimmed.contains('/') || trimmed.contains('\\') {
            let path = Path::new(trimmed);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                extension_dir.join(path)
            };
            Self::ExternalSvg(resolved.to_string_lossy().into_owned().into())
        } else {
            Self::Named(trimmed.to_owned().into())
        }
    }
}

/// Visual style for a badge pinned on a terminal tab, provided by an extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentBadgeStyle {
    pub icon: AgentIconSource,
    pub color: SharedString,
    pub label: SharedString,
}

/// Corner position for an overlay on a terminal tab's agent icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentIconOverlayPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The visual shape of an overlay on a terminal tab's agent icon.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentIconOverlayKind {
    Dot(f32),
    CheckDot(f32),
    Pill(SharedString),
    Spinner(f32),
    Icon(AgentIconSource),
}

/// An overlay rendered on top of the terminal tab's agent icon.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentIconOverlay {
    pub position: AgentIconOverlayPosition,
    pub kind: AgentIconOverlayKind,
    pub color: SharedString,
    pub pulse_ms: Option<u32>,
    pub urgent_pulse_ms: Option<u32>,
    pub stop_pulse_when_active: bool,
}

/// Custom visual style for a terminal tab's agent icon, status overlays, and badges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentIconStyle {
    pub icon: Option<AgentIconSource>,
    pub overlays: Vec<AgentIconOverlay>,
    pub badges: Vec<AgentBadgeStyle>,
    pub done: Option<bool>,
    pub link: Option<String>,
}

/// Metadata declared for a terminal coding agent in `extension.toml`.
#[derive(Clone, Debug)]
pub struct TerminalAgentDescriptor {
    pub kind: AgentKind,
    pub name: Option<&'static str>,
    pub commands: Vec<String>,
    pub icon: Option<AgentIconSource>,
}

impl TerminalAgentDescriptor {
    pub fn new(
        id: &str,
        name: Option<String>,
        commands: Vec<String>,
        icon: Option<AgentIconSource>,
    ) -> Self {
        Self {
            kind: AgentKind::from_id(id),
            name: name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(intern_str),
            commands: commands
                .into_iter()
                .map(|command| normalize_command_base(&command))
                .filter(|command| !command.is_empty())
                .collect(),
            icon,
        }
    }
}

/// Result of inspecting a terminal screen via a WASM extension.
#[derive(Clone, Debug)]
pub struct TerminalAgentInspection {
    pub status: AgentStatus,
    pub status_label: Option<SharedString>,
}

/// Provider bridging a loaded WASM extension to the terminal agent subsystem.
pub trait TerminalAgentExtensionProvider: Send + Sync + 'static {
    fn extension_id(&self) -> &Arc<str>;

    fn detect_agent(
        &self,
        command: String,
        argv: Vec<String>,
    ) -> BoxFuture<'static, Option<AgentKind>>;

    fn inspect_agent(
        &self,
        kind: AgentKind,
        lines: Vec<String>,
    ) -> BoxFuture<'static, Option<TerminalAgentInspection>>;

    fn agent_conversation(
        &self,
        kind: AgentKind,
        pid: u32,
    ) -> BoxFuture<'static, Option<sessions::Conversation>>;

    fn style_agent_icon(
        &self,
        kind: AgentKind,
        status: AgentStatus,
        status_label: Option<String>,
        badges: Vec<String>,
        done: bool,
    ) -> BoxFuture<'static, Option<AgentIconStyle>>;

    fn badge_style(&self, badge_name: String) -> BoxFuture<'static, Option<AgentBadgeStyle>>;
}

struct RegisteredTerminalAgentExtension {
    extension_id: Arc<str>,
    provider: Arc<dyn TerminalAgentExtensionProvider>,
    descriptors: Vec<TerminalAgentDescriptor>,
}

#[derive(Default)]
struct TerminalAgentRegistryState {
    extensions: Vec<RegisteredTerminalAgentExtension>,
}

static TERMINAL_AGENT_REGISTRY: LazyLock<RwLock<TerminalAgentRegistryState>> =
    LazyLock::new(|| RwLock::new(TerminalAgentRegistryState::default()));

/// Global registry of WASM extensions that detect, inspect, or style terminal coding agents.
pub struct TerminalAgentRegistry;

impl TerminalAgentRegistry {
    pub fn register_extension(
        extension_id: Arc<str>,
        provider: Arc<dyn TerminalAgentExtensionProvider>,
        descriptors: Vec<TerminalAgentDescriptor>,
    ) {
        let mut state = TERMINAL_AGENT_REGISTRY.write();
        state
            .extensions
            .retain(|entry| entry.extension_id != extension_id);
        state.extensions.push(RegisteredTerminalAgentExtension {
            extension_id,
            provider,
            descriptors,
        });
    }

    pub fn unregister_extension(extension_id: &str) {
        let mut state = TERMINAL_AGENT_REGISTRY.write();
        state
            .extensions
            .retain(|entry| entry.extension_id.as_ref() != extension_id);
    }

    pub fn has_extensions() -> bool {
        !TERMINAL_AGENT_REGISTRY.read().extensions.is_empty()
    }

    pub fn detect_from_manifests(base_command: &str) -> Option<AgentKind> {
        let state = TERMINAL_AGENT_REGISTRY.read();
        for extension in state.extensions.iter().rev() {
            for descriptor in &extension.descriptors {
                let matched = descriptor.commands.iter().any(|prefix| {
                    base_command == prefix || base_command.starts_with(prefix.as_str())
                });
                if matched {
                    return Some(descriptor.kind);
                }
            }
        }
        None
    }

    pub fn agent_label(kind: AgentKind) -> Option<&'static str> {
        let state = TERMINAL_AGENT_REGISTRY.read();
        for extension in state.extensions.iter().rev() {
            for descriptor in &extension.descriptors {
                if descriptor.kind == kind
                    && let Some(name) = descriptor.name
                {
                    return Some(name);
                }
            }
        }
        None
    }

    pub fn manifest_icon(kind: AgentKind) -> Option<AgentIconSource> {
        let state = TERMINAL_AGENT_REGISTRY.read();
        for extension in state.extensions.iter().rev() {
            for descriptor in &extension.descriptors {
                if descriptor.kind == kind
                    && let Some(icon) = &descriptor.icon
                {
                    return Some(icon.clone());
                }
            }
        }
        None
    }

    fn providers() -> Vec<Arc<dyn TerminalAgentExtensionProvider>> {
        TERMINAL_AGENT_REGISTRY
            .read()
            .extensions
            .iter()
            .rev()
            .map(|entry| entry.provider.clone())
            .collect()
    }

    pub async fn detect_agent(command: String, argv: Vec<String>) -> Option<AgentKind> {
        for provider in Self::providers() {
            if let Some(kind) = provider.detect_agent(command.clone(), argv.clone()).await {
                return Some(kind);
            }
        }
        None
    }

    pub async fn inspect_agent(
        kind: AgentKind,
        lines: Vec<String>,
    ) -> Option<TerminalAgentInspection> {
        for provider in Self::providers() {
            if let Some(inspection) = provider.inspect_agent(kind, lines.clone()).await {
                return Some(inspection);
            }
        }
        None
    }

    pub async fn agent_conversation(kind: AgentKind, pid: u32) -> Option<sessions::Conversation> {
        for provider in Self::providers() {
            if let Some(conversation) = provider.agent_conversation(kind, pid).await {
                return Some(conversation);
            }
        }
        None
    }

    pub async fn style_agent_icon(
        kind: AgentKind,
        status: AgentStatus,
        status_label: Option<String>,
        badges: Vec<String>,
        done: bool,
    ) -> Option<AgentIconStyle> {
        for provider in Self::providers() {
            if let Some(style) = provider
                .style_agent_icon(
                    kind,
                    status,
                    status_label.clone(),
                    badges.clone(),
                    done,
                )
                .await
            {
                return Some(style);
            }
        }
        None
    }

    pub async fn badge_styles(badge_names: Vec<String>) -> HashMap<String, AgentBadgeStyle> {
        let providers = Self::providers();
        let mut resolved = HashMap::default();
        if providers.is_empty() {
            return resolved;
        }
        for name in badge_names {
            if resolved.contains_key(&name) {
                continue;
            }
            for provider in &providers {
                if let Some(style) = provider.badge_style(name.clone()).await {
                    resolved.insert(name, style);
                    break;
                }
            }
        }
        resolved
    }

    /// Comma-separated command prefixes of built-in and extension-registered terminal agents.
    pub fn command_prefixes() -> String {
        let mut prefixes = vec![
            "claude".to_owned(),
            "grok".to_owned(),
            "codex".to_owned(),
            "agy".to_owned(),
            "antigravity".to_owned(),
        ];
        for descriptor in REGISTRY.read().manifests.values().flatten() {
            for command in &descriptor.commands {
                if !prefixes.contains(command) {
                    prefixes.push(command.clone());
                }
            }
        }
        prefixes.join(",")
    }
}

/// Whether going from `from` to `to` is a step down that has to hold for
/// [`IDLE_HOLD`] before it shows.
fn is_downgrade(from: AgentStatus, to: AgentStatus) -> bool {
    match (from.presence, to.presence) {
        (_, AgentPresence::Busy) => false,
        (AgentPresence::Busy, _) => true,
        (AgentPresence::Idle, AgentPresence::Empty) => true,
        _ => false,
    }
}

/// Names the file an agent writes its tab's badges to (`zed-term-badge`). Set in
/// every local terminal's environment.
pub const BADGES_ENV_VAR: &str = "ZED_TERM_BADGES";

/// Comma-separated command prefixes of registered coding agents, passed to local
/// terminals so helper scripts like `zed-term-badge` recognize extension agents too.
pub const AGENTS_ENV_VAR: &str = "ZED_TERM_AGENTS";

/// A new path for a terminal's badge file, under the system temp folder.
pub(crate) fn new_badges_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join("zed-term-badges").join(format!(
        "{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// What `zed-term-badge` writes. The badges belong to the agent process `owner` (or an
/// ancestor in `ancestors` when the agent was detected dynamically by an extension) and,
/// under Claude, to the conversation `session`: they stop showing when that agent exits
/// or `/clear` starts another conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BadgeFile {
    #[serde(default)]
    pub(crate) badges: Vec<String>,
    #[serde(default)]
    pub(crate) owner: u32,
    #[serde(default)]
    pub(crate) ancestors: Vec<u32>,
    #[serde(default)]
    pub(crate) session: String,
    /// The agent finished its task and expects nothing more.
    #[serde(default)]
    pub(crate) done: bool,
    /// A file or URL with what the finished task changed.
    #[serde(default)]
    pub(crate) link: String,
}

/// Small labels an agent pins on its tab: what it works on, and whether it is done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentBadges {
    pub names: Vec<String>,
    pub done: bool,
    /// A file path or URL to open, set only with `done`.
    pub link: Option<String>,
}

/// The agent in a terminal's foreground, as its tab shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentInfo {
    pub status: AgentStatus,
    /// Optional custom status line from an extension.
    pub status_label: Option<SharedString>,
    /// The conversation's title, once the agent has given it one.
    pub title: Option<String>,
    /// Grok's summary of its last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent, from its transcript (Claude).
    pub last_input: Option<String>,
    pub badges: AgentBadges,
    /// Optional icon registered for this agent in an extension manifest.
    pub manifest_icon: Option<AgentIconSource>,
    /// Optional custom icon/overlay/badge style computed by a WASM extension.
    pub icon_style: Option<AgentIconStyle>,
    /// Per-badge style overrides from WASM extensions.
    pub badge_styles: HashMap<String, AgentBadgeStyle>,
}

/// Per-terminal agent state: the status on show, the scan that updates it, and the
/// title read from the agent's files.
#[derive(Default)]
pub(crate) struct AgentTracker {
    pub(crate) hold: StatusHold,
    pub(crate) pid: Option<u32>,
    pub(crate) detected_process: Option<(u32, String, Option<AgentKind>)>,
    pub(crate) status_label: Option<SharedString>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) last_input: Option<String>,
    /// The agent's conversation, so badges pinned before a `/clear` stop showing.
    pub(crate) session_id: Option<String>,
    pub(crate) conversation_badges: Vec<String>,
    pub(crate) conversation_done: Option<bool>,
    pub(crate) conversation_link: Option<String>,
    pub(crate) scan_task: Option<gpui::Task<()>>,
    pub(crate) title_reader: std::sync::Arc<parking_lot::Mutex<sessions::TitleReader>>,
    pub(crate) title_task: Option<gpui::Task<()>>,
    pub(crate) title_read_at: Option<Instant>,
    /// Where this terminal's agent writes its badges; `None` for remote terminals.
    pub(crate) badges_path: Option<PathBuf>,
    pub(crate) badges: BadgeFile,
    pub(crate) badges_task: Option<gpui::Task<()>>,
    pub(crate) icon_style: Option<AgentIconStyle>,
    pub(crate) badge_styles: HashMap<String, AgentBadgeStyle>,
    pub(crate) style_task: Option<gpui::Task<()>>,
}

impl AgentTracker {
    pub(crate) fn info(&self) -> Option<AgentInfo> {
        let status = self.hold.shown()?;
        Some(AgentInfo {
            status,
            status_label: self.status_label.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            last_input: self.last_input.clone(),
            badges: self.shown_badges(),
            manifest_icon: TerminalAgentRegistry::manifest_icon(status.kind),
            icon_style: self.icon_style.clone(),
            badge_styles: self.badge_styles.clone(),
        })
    }

    pub(crate) fn base_badges(&self) -> AgentBadges {
        let file = &self.badges;
        let pid_matches = self.pid.is_some_and(|pid| {
            file.owner == pid || (file.owner == 0 && file.ancestors.contains(&pid))
        });
        let session_matches =
            file.session.is_empty() || self.session_id.as_ref() == Some(&file.session);
        let file_owned = pid_matches && session_matches;

        let names = if file_owned && !file.badges.is_empty() {
            file.badges.clone()
        } else {
            self.conversation_badges.clone()
        };
        let done = if file_owned && file.done {
            true
        } else {
            self.conversation_done.unwrap_or(false)
        };
        let link = if file_owned && file.done && !file.link.is_empty() {
            Some(file.link.clone())
        } else if done {
            self.conversation_link
                .clone()
                .filter(|link| !link.is_empty())
        } else {
            None
        };
        AgentBadges { names, done, link }
    }

    pub(crate) fn shown_badges(&self) -> AgentBadges {
        let mut badges = self.base_badges();
        if let Some(style) = &self.icon_style {
            if let Some(done) = style.done {
                badges.done = done;
            }
            if let Some(link) = &style.link {
                badges.link = Some(link.clone()).filter(|link| !link.is_empty());
            }
            if !badges.done {
                badges.link = None;
            }
        }
        badges
    }
}

/// What a scan of the screen decided.
#[derive(Debug, PartialEq)]
pub(crate) enum HoldOutcome {
    /// Show this status now.
    Commit(AgentStatus),
    /// The agent left the foreground; show none.
    Cleared,
    /// A step down started; scan again after [`IDLE_HOLD`] to confirm it.
    Recheck,
    /// Nothing to change.
    Unchanged,
}

/// Holds a step down from busy until it lasts [`IDLE_HOLD`], so the tab does not
/// flicker idle between the steps of a turn.
#[derive(Default)]
pub(crate) struct StatusHold {
    shown: Option<AgentStatus>,
    pending: Option<(AgentStatus, Instant)>,
}

impl StatusHold {
    pub(crate) fn shown(&self) -> Option<AgentStatus> {
        self.shown
    }

    pub(crate) fn note(&mut self, status: Option<AgentStatus>, now: Instant) -> HoldOutcome {
        let Some(status) = status else {
            self.pending = None;
            return if self.shown.take().is_some() {
                HoldOutcome::Cleared
            } else {
                HoldOutcome::Unchanged
            };
        };
        match self.shown {
            Some(shown) if shown == status => {
                self.pending = None;
                HoldOutcome::Unchanged
            }
            Some(shown) if shown.kind == status.kind && is_downgrade(shown, status) => {
                match self.pending {
                    Some((pending, since))
                        if pending.presence == status.presence
                            && now.duration_since(since) >= IDLE_HOLD =>
                    {
                        self.commit(status)
                    }
                    Some((pending, _)) if pending.presence == status.presence => {
                        HoldOutcome::Recheck
                    }
                    _ => {
                        self.pending = Some((status, now));
                        HoldOutcome::Recheck
                    }
                }
            }
            _ => self.commit(status),
        }
    }

    fn commit(&mut self, status: AgentStatus) -> HoldOutcome {
        self.pending = None;
        self.shown = Some(status);
        HoldOutcome::Commit(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(presence: AgentPresence) -> Option<AgentStatus> {
        Some(AgentStatus::new(AgentKind::Claude, presence))
    }

    #[test]
    fn agent_kind_from_command() {
        assert_eq!(AgentKind::from_command("claude"), Some(AgentKind::Claude));
        assert_eq!(
            AgentKind::from_command("/Users/me/.local/bin/claude"),
            Some(AgentKind::Claude)
        );
        assert_eq!(
            AgentKind::from_command("grok-1.0.5-maco"),
            Some(AgentKind::Grok)
        );
        assert_eq!(AgentKind::from_command("codex.exe"), Some(AgentKind::Codex));
        assert_eq!(
            AgentKind::from_command("agy"),
            Some(AgentKind::Antigravity)
        );
        assert_eq!(
            AgentKind::from_command("antigravity"),
            Some(AgentKind::Antigravity)
        );
        assert_eq!(AgentKind::from_command("-zsh"), None);
        assert_eq!(AgentKind::from_command("2.1.283"), None);
    }

    #[test]
    fn step_down_from_busy_holds() {
        let start = Instant::now();
        let mut hold = StatusHold::default();
        assert!(matches!(
            hold.note(status(AgentPresence::Busy), start),
            HoldOutcome::Commit(_)
        ));
        assert_eq!(
            hold.note(status(AgentPresence::Idle), start),
            HoldOutcome::Recheck
        );
        assert_eq!(
            hold.shown().map(|s| s.presence),
            Some(AgentPresence::Busy),
            "a frame without the spinner does not show idle yet"
        );
        assert_eq!(
            hold.note(status(AgentPresence::Idle), start + IDLE_HOLD),
            HoldOutcome::Commit(AgentStatus::new(AgentKind::Claude, AgentPresence::Idle))
        );
    }

    #[test]
    fn busy_again_cancels_the_step_down() {
        let start = Instant::now();
        let mut hold = StatusHold::default();
        hold.note(status(AgentPresence::Busy), start);
        hold.note(status(AgentPresence::Idle), start);
        assert_eq!(
            hold.note(status(AgentPresence::Busy), start + IDLE_HOLD / 2),
            HoldOutcome::Unchanged
        );
        assert_eq!(
            hold.note(status(AgentPresence::Idle), start + IDLE_HOLD),
            HoldOutcome::Recheck,
            "the hold starts over"
        );
    }

    #[test]
    fn shown_badges_supports_ancestors_and_extension_fallbacks() {
        let mut tracker = AgentTracker {
            pid: Some(4200),
            badges: BadgeFile {
                badges: vec!["refactor".to_owned()],
                owner: 0,
                ancestors: vec![4210, 4200, 1000],
                session: String::new(),
                done: true,
                link: "/tmp/out.rs".to_owned(),
            },
            ..AgentTracker::default()
        };
        assert_eq!(
            tracker.shown_badges(),
            AgentBadges {
                names: vec!["refactor".to_owned()],
                done: true,
                link: Some("/tmp/out.rs".to_owned()),
            }
        );

        tracker.badges = BadgeFile::default();
        tracker.conversation_badges = vec!["tests".to_owned()];
        tracker.conversation_done = Some(true);
        tracker.conversation_link = Some("https://example.com".to_owned());
        assert_eq!(
            tracker.shown_badges(),
            AgentBadges {
                names: vec!["tests".to_owned()],
                done: true,
                link: Some("https://example.com".to_owned()),
            }
        );
    }
}
