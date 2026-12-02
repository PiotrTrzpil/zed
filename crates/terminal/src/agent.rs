//! Coding agents running in a terminal: which one is in the foreground, whether it is
//! working or waiting on the user, and the title of its conversation.
//!
//! Zed knows no agent itself. Extensions declare agents under `[terminal_agents]` in their
//! manifest and read each one's status off the screen and its conversation from its files.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use collections::{HashMap, HashSet};
use futures::{channel::mpsc, future::BoxFuture};
use gpui::SharedString;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

mod caret;
mod view;

use crate::agent_process::{AgentProcess, ProcessWants};

pub use caret::*;
pub use view::*;

/// How often a running agent's title is read again. Agents title a conversation during
/// its first turn and may rename it later, without a change of status to notice.
pub(crate) const TITLE_REFRESH: Duration = Duration::from_secs(1);

/// How long a step down from busy must hold before it shows. Agents redraw between
/// steps of a turn, and a frame without the spinner should not flash the tab idle.
pub(crate) const IDLE_HOLD: Duration = Duration::from_millis(300);

/// How often a shown agent's conversation and icon are read again without output, for
/// facts that change with time alone (a prompt cache going cold).
/// The most of one project file passed to an extension; settings files are a few KiB.
const PROJECT_FILE_MAX_BYTES: u64 = 256 * 1024;

pub(crate) const QUIET_REFRESH: Duration = Duration::from_secs(10);
/// How long terminals wait after an extension registers or leaves before reading their
/// agent again, so one reload of several extensions costs one read.
pub(crate) const REGISTRY_SETTLE: Duration = Duration::from_millis(100);

/// How many times a handoff prompt is asked for before a miss is shown, and the wait
/// between asks; an extension reload settles within [`REGISTRY_SETTLE`].
pub(crate) const HANDOFF_ATTEMPTS: u32 = 3;
pub(crate) const HANDOFF_RETRY_DELAY: Duration = Duration::from_millis(250);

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

/// A coding agent, by the id an extension declared it under (`[terminal_agents.<id>]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AgentKind(&'static str);

impl AgentKind {
    pub fn from_id(id: &str) -> Self {
        Self(intern_str(&id.trim().to_lowercase()))
    }

    pub fn id(self) -> &'static str {
        self.0
    }

    /// The agent a process name or `argv[0]` names, by the command prefixes extensions
    /// declared. Shells and other tools are `None`.
    ///
    /// The native Claude Code install runs a binary named after its version
    /// (`2.1.283`), so callers pass `argv[0]` too.
    pub fn from_command(command: &str) -> Option<Self> {
        let base = normalize_command_base(command);
        if base.is_empty() {
            return None;
        }
        TerminalAgentRegistry::detect_from_manifests(&base)
    }

    /// The name the extension gave the agent, or its id.
    pub fn label(self) -> &'static str {
        TerminalAgentRegistry::agent_label(self).unwrap_or(self.0)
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
    /// Agent loops still running.
    pub loops: u32,
    /// Whether, while idle, a dialog waits on an answer: a permission prompt or a question.
    pub asking: bool,
}

impl AgentStatus {
    pub(crate) fn new(kind: AgentKind, presence: AgentPresence) -> Self {
        Self {
            kind,
            presence,
            background: 0,
            loops: 0,
            asking: false,
        }
    }
}

/// Which conversation an agent is in, its title and what it is doing, as an extension
/// read it from the agent's files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    pub session_id: Option<String>,
    pub title: Option<String>,
    /// A summary of the agent's last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent.
    pub last_input: Option<String>,
    /// Badge names pinned for this conversation by an extension.
    pub badges: Vec<String>,
    /// Whether the agent marked its current task as done.
    pub done: Option<bool>,
    /// Extra facts about the conversation for the tab's hover peek, in order.
    pub details: Vec<AgentDetailSection>,
}

/// A titled group of facts in a terminal tab's hover peek, as an extension wrote it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDetailSection {
    /// Heading of the group; empty for none.
    pub title: String,
    pub rows: Vec<AgentDetail>,
}

/// One fact in a terminal tab's hover peek, such as "Context" and "84k of 200k".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDetail {
    pub label: String,
    pub value: String,
    /// A meter filled to this percentage, at most 100.
    pub percent: Option<u8>,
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

/// Where an overlay sits on a terminal tab's agent icon: a corner, or the middle of an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentIconOverlayPosition {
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
    /// The pulse snaps on and off each half period instead of fading.
    pub blink: bool,
}

/// Custom visual style for a terminal tab's agent icon, status overlays, and badges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentIconStyle {
    pub icon: Option<AgentIconSource>,
    pub overlays: Vec<AgentIconOverlay>,
    pub badges: Vec<AgentBadgeStyle>,
    pub done: Option<bool>,
    pub bell: Option<AgentBell>,
}

/// A sound an extension asks for, as `terminal-sound` in its API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentSound {
    SystemBell,
    /// One of Zed's own sounds, by name.
    Zed(SharedString),
    /// A WAV file.
    File(PathBuf),
}

/// A sound that plays when a style carrying it takes effect, and repeats while it stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentBell {
    pub sound: AgentSound,
    /// How often to play again; none plays once.
    pub interval: Option<Duration>,
    pub when_focused: bool,
}

/// Metadata declared for a terminal coding agent in `extension.toml`.
#[derive(Clone, Debug)]
pub struct TerminalAgentDescriptor {
    pub kind: AgentKind,
    pub name: Option<&'static str>,
    pub commands: Vec<String>,
    pub icon: Option<AgentIconSource>,
    pub launches: Vec<AgentLaunch>,
    /// Files the agent reads from its working directory, passed to its conversation reads.
    pub project_files: Vec<String>,
    /// The environment variables and open files its extension reads from the agent's
    /// processes; nothing is read when empty.
    pub process_wants: ProcessWants,
}

/// A file the agent reads from its working directory, with its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFile {
    /// Relative to the working directory, as the manifest lists it.
    pub path: String,
    pub content: String,
}

/// Reads those of `names` (relative paths without `..`) that exist under `cwd` as text,
/// skipping any that are too large to be settings.
pub fn read_project_files(cwd: &Path, names: &[String]) -> Vec<AgentFile> {
    names
        .iter()
        .filter_map(|name| {
            let relative = Path::new(name);
            let inside = relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)));
            if !inside {
                return None;
            }
            let path = cwd.join(relative);
            let metadata = std::fs::metadata(&path).ok()?;
            if !metadata.is_file() || metadata.len() > PROJECT_FILE_MAX_BYTES {
                return None;
            }
            let content = std::fs::read_to_string(&path).ok()?;
            Some(AgentFile {
                path: name.clone(),
                content,
            })
        })
        .collect()
}

/// A command an extension offers for starting its agent in a new terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentLaunch {
    /// The menu entry, e.g. "Claude Code".
    pub name: String,
    /// What to type into the new terminal's shell, e.g. "claude".
    pub command: String,
    /// The menu entry's icon.
    pub icon: Option<AgentIconSource>,
}

impl TerminalAgentDescriptor {
    pub fn new(
        id: &str,
        name: Option<String>,
        commands: Vec<String>,
        icon: Option<AgentIconSource>,
        launches: Vec<AgentLaunch>,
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
            launches: launches
                .into_iter()
                .filter(|launch| {
                    !launch.name.trim().is_empty() && !launch.command.trim().is_empty()
                })
                .collect(),
            project_files: Vec::new(),
            process_wants: ProcessWants::default(),
        }
    }

    /// Sets what the agent's extension reads from its processes: the variables named in
    /// `process_env`, the open files under `read_dirs` when `open_files` is on, and the
    /// arguments alone when `argv` is on.
    pub fn with_process_wants(
        mut self,
        process_env: Vec<String>,
        read_dirs: Vec<PathBuf>,
        open_files: bool,
        argv: bool,
    ) -> Self {
        self.process_wants = ProcessWants {
            env: process_env
                .into_iter()
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect(),
            read_dirs,
            open_files,
            argv,
        };
        self
    }

    pub fn with_project_files(mut self, project_files: Vec<String>) -> Self {
        self.project_files = project_files
            .into_iter()
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty())
            .collect();
        self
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
        project_files: Vec<AgentFile>,
        processes: Vec<AgentProcess>,
    ) -> BoxFuture<'static, Option<Conversation>>;

    /// `Ok(None)` when the agent has no conversation to hand off.
    fn agent_handoff(
        &self,
        context: AgentViewContext,
    ) -> BoxFuture<'static, anyhow::Result<Option<String>>>;

    fn style_agent_icon(
        &self,
        kind: AgentKind,
        status: AgentStatus,
        status_label: Option<String>,
        badges: Vec<String>,
        done: bool,
        pid: Option<u32>,
    ) -> BoxFuture<'static, Option<AgentIconStyle>>;

    fn render_agent_view(
        &self,
        slot: AgentViewSlot,
        context: AgentViewContext,
    ) -> BoxFuture<'static, Option<Vec<RawAgentViewNode>>>;

    fn agent_view_action(
        &self,
        action: String,
        context: AgentViewContext,
    ) -> BoxFuture<'static, Option<AgentViewEffect>>;

    fn style_agent_caret(
        &self,
        context: AgentViewContext,
    ) -> BoxFuture<'static, Option<RawAgentCaretStyle>>;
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

/// Told after each extension registers or leaves, by [`TerminalAgentRegistry::watch`].
static REGISTRY_WATCHERS: LazyLock<parking_lot::Mutex<Vec<mpsc::UnboundedSender<()>>>> =
    LazyLock::new(Default::default);

fn notify_registry_watchers() {
    REGISTRY_WATCHERS
        .lock()
        .retain(|watcher| watcher.unbounded_send(()).is_ok());
}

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
        drop(state);
        notify_registry_watchers();
    }

    pub fn unregister_extension(extension_id: &str) {
        let mut state = TERMINAL_AGENT_REGISTRY.write();
        state
            .extensions
            .retain(|entry| entry.extension_id.as_ref() != extension_id);
        drop(state);
        notify_registry_watchers();
    }

    /// Yields after each extension registers or leaves. Terminals read their agent
    /// before the extensions load at startup, and while one reloads, so they read it
    /// again on a change instead of keeping what they found without it.
    pub fn watch() -> mpsc::UnboundedReceiver<()> {
        let (tx, rx) = mpsc::unbounded();
        REGISTRY_WATCHERS.lock().push(tx);
        rx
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

    /// The agent an extension declared under `id`. Ids from WASM calls go through this
    /// rather than `AgentKind::from_id`, which interns (and leaks) every new string.
    pub fn declared_agent(id: &str) -> Option<AgentKind> {
        let id = id.trim().to_lowercase();
        let state = TERMINAL_AGENT_REGISTRY.read();
        state
            .extensions
            .iter()
            .flat_map(|extension| &extension.descriptors)
            .map(|descriptor| descriptor.kind)
            .find(|kind| kind.id() == id)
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

    /// Every agent launch command from the loaded extensions, in the order they registered.
    /// The files every extension declaring `kind` wants from the agent's working directory.
    pub fn project_files(kind: AgentKind) -> Vec<String> {
        let state = TERMINAL_AGENT_REGISTRY.read();
        let mut files: Vec<String> = Vec::new();
        for descriptor in state
            .extensions
            .iter()
            .flat_map(|extension| &extension.descriptors)
            .filter(|descriptor| descriptor.kind == kind)
        {
            for file in &descriptor.project_files {
                if !files.contains(file) {
                    files.push(file.clone());
                }
            }
        }
        files
    }

    /// What the extensions declaring `kind` read from its processes, merged.
    pub fn process_wants(kind: AgentKind) -> ProcessWants {
        let state = TERMINAL_AGENT_REGISTRY.read();
        let mut wants = ProcessWants::default();
        for descriptor in state
            .extensions
            .iter()
            .flat_map(|extension| &extension.descriptors)
            .filter(|descriptor| descriptor.kind == kind)
        {
            wants.merge(&descriptor.process_wants);
        }
        wants
    }

    pub fn launches() -> Vec<AgentLaunch> {
        let state = TERMINAL_AGENT_REGISTRY.read();
        state
            .extensions
            .iter()
            .flat_map(|extension| &extension.descriptors)
            .flat_map(|descriptor| descriptor.launches.iter().cloned())
            .collect()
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

    pub async fn agent_conversation(
        kind: AgentKind,
        pid: u32,
        project_files: Vec<AgentFile>,
        processes: Vec<AgentProcess>,
    ) -> Option<Conversation> {
        for provider in Self::providers() {
            if let Some(conversation) = provider
                .agent_conversation(kind, pid, project_files.clone(), processes.clone())
                .await
            {
                return Some(conversation);
            }
        }
        None
    }

    /// A prompt that starts a new agent session carrying on from this one: `Ok(None)` when
    /// no provider has one, and the last error when a provider failed and none had one.
    pub async fn agent_handoff(context: AgentViewContext) -> anyhow::Result<Option<String>> {
        let mut failure = None;
        for provider in Self::providers() {
            match provider.agent_handoff(context.clone()).await {
                Ok(Some(handoff)) => return Ok(Some(handoff)),
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        failure.map_or(Ok(None), Err)
    }

    pub async fn style_agent_icon(
        kind: AgentKind,
        status: AgentStatus,
        status_label: Option<String>,
        badges: Vec<String>,
        done: bool,
        pid: Option<u32>,
    ) -> Option<AgentIconStyle> {
        for provider in Self::providers() {
            if let Some(style) = provider
                .style_agent_icon(
                    kind,
                    status,
                    status_label.clone(),
                    badges.clone(),
                    done,
                    pid,
                )
                .await
            {
                return Some(style);
            }
        }
        None
    }

    /// The first view an extension draws for this slot, as it returned it.
    pub async fn render_agent_view(
        slot: AgentViewSlot,
        context: AgentViewContext,
    ) -> Option<Vec<RawAgentViewNode>> {
        for provider in Self::providers() {
            if let Some(view) = provider.render_agent_view(slot, context.clone()).await {
                return Some(view);
            }
        }
        None
    }

    /// The first caret warning an extension asks for, as it returned it.
    pub async fn style_agent_caret(context: AgentViewContext) -> Option<RawAgentCaretStyle> {
        for provider in Self::providers() {
            if let Some(style) = provider.style_agent_caret(context.clone()).await {
                return Some(style);
            }
        }
        None
    }

    /// What to do after a click on a view node or menu entry with this action id.
    pub async fn agent_view_action(
        action: String,
        context: AgentViewContext,
    ) -> Option<AgentViewEffect> {
        for provider in Self::providers() {
            if let Some(effect) = provider
                .agent_view_action(action.clone(), context.clone())
                .await
            {
                return Some(effect);
            }
        }
        None
    }

    /// Comma-separated command prefixes of extension-registered terminal agents.
    pub fn command_prefixes() -> String {
        let mut prefixes: Vec<String> = Vec::new();
        let state = TERMINAL_AGENT_REGISTRY.read();
        for descriptor in state
            .extensions
            .iter()
            .flat_map(|extension| &extension.descriptors)
        {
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

/// Names the file an agent writes its tab's badges to, through a helper script the
/// agent's extension ships. Set in every local terminal's environment. The file holds
/// a JSON `BadgeFile`; this is a contract with code outside Zed, so keep it stable.
pub const BADGES_ENV_VAR: &str = "ZED_TERM_BADGES";

/// Comma-separated command prefixes of registered coding agents, passed to local
/// terminals so an extension's badge helper can find the agent process it runs under.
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

/// What a badge helper writes to the badge file. The badges belong to the agent process `owner` (or an
/// ancestor in `ancestors` when the agent was detected dynamically by an extension) and,
/// when the extension reports one, to the conversation `session`: they stop showing when that agent exits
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
}

/// Small labels an agent pins on its tab: what it works on, and whether it is done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentBadges {
    pub names: Vec<String>,
    pub done: bool,
}

/// The agent in a terminal's foreground, as its tab shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentInfo {
    pub status: AgentStatus,
    /// Optional custom status line from an extension.
    pub status_label: Option<SharedString>,
    /// The conversation's title, once the agent has given it one.
    pub title: Option<String>,
    /// A summary of the agent's last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent.
    pub last_input: Option<String>,
    /// Extra facts about the conversation for the hover peek.
    pub details: Vec<AgentDetailSection>,
    pub badges: AgentBadges,
    /// Optional icon registered for this agent in an extension manifest.
    pub manifest_icon: Option<AgentIconSource>,
    /// Optional custom icon/overlay/badge style computed by a WASM extension.
    pub icon_style: Option<AgentIconStyle>,
    /// Views an extension draws in place of the built-in UI, by slot.
    pub views: HashMap<AgentViewSlot, Arc<[AgentViewNode]>>,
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
    pub(crate) details: Vec<AgentDetailSection>,
    /// The agent's conversation, so badges pinned before a `/clear` stop showing.
    pub(crate) session_id: Option<String>,
    pub(crate) conversation_badges: Vec<String>,
    pub(crate) conversation_done: Option<bool>,
    pub(crate) scan_task: Option<gpui::Task<()>>,
    pub(crate) title_task: Option<gpui::Task<()>>,
    pub(crate) title_read_at: Option<Instant>,
    /// Where this terminal's agent writes its badges; `None` for remote terminals.
    pub(crate) badges_path: Option<PathBuf>,
    pub(crate) badges: BadgeFile,
    pub(crate) badges_task: Option<gpui::Task<()>>,
    pub(crate) icon_style: Option<AgentIconStyle>,
    pub(crate) style_task: Option<gpui::Task<()>>,
    /// Re-reads the conversation and icon every [`QUIET_REFRESH`] while an agent shows.
    pub(crate) quiet_refresh_task: Option<gpui::Task<()>>,
    /// Sanitized views by slot, drawn again with the icon style.
    pub(crate) views: HashMap<AgentViewSlot, Arc<[AgentViewNode]>>,
    pub(crate) views_task: Option<gpui::Task<()>>,
    /// Whether the `Panel` view is open, which is the only time it is drawn.
    pub(crate) panel_open: bool,
    /// Each laid-out slot's width bucket, from [`view_width_bucket`].
    pub(crate) view_widths: HashMap<AgentViewSlot, u32>,
    /// Whether the terminal has focus, for the views' context.
    pub(crate) focused: bool,
    /// The sanitized warning drawn over the caret, read with the views.
    pub(crate) caret_style: Option<AgentCaretStyle>,
    pub(crate) caret_task: Option<gpui::Task<()>>,
    /// Asks for the caret style again after its `recheck`.
    pub(crate) caret_recheck_task: Option<gpui::Task<()>>,
    /// Reads the agent again after the registered extensions change.
    pub(crate) registry_task: Option<gpui::Task<()>>,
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
            details: self.details.clone(),
            badges: self.shown_badges(),
            manifest_icon: TerminalAgentRegistry::manifest_icon(status.kind),
            icon_style: self.icon_style.clone(),
            views: self.views.clone(),
        })
    }

    /// What the agent's extension is told when it draws `slot` or handles a click in it.
    pub(crate) fn view_context(&self, slot: AgentViewSlot) -> Option<AgentViewContext> {
        Some(self.context_for(self.hold.shown()?, slot))
    }

    /// The context a handoff is asked with. The status on show can lag the terminal: it is
    /// cleared while another program holds the foreground, and the pid is unset until a
    /// scan commits one. Then the agent `foreground` found in the terminal stands in.
    pub(crate) fn handoff_context(
        &self,
        foreground: Option<(AgentKind, u32)>,
    ) -> Option<AgentViewContext> {
        let status = self
            .hold
            .shown()
            .or_else(|| foreground.map(|(kind, _)| AgentStatus::new(kind, AgentPresence::Empty)))?;
        let mut context = self.context_for(status, AgentViewSlot::Tab);
        if context.pid.is_none() {
            context.pid = foreground
                .filter(|(kind, _)| *kind == status.kind)
                .map(|(_, pid)| pid);
        }
        // No slot is drawn for a handoff.
        context.width_px = 0;
        Some(context)
    }

    fn context_for(&self, status: AgentStatus, slot: AgentViewSlot) -> AgentViewContext {
        let badges = self.shown_badges();
        AgentViewContext {
            kind: status.kind,
            pid: self.pid,
            status,
            status_label: self.status_label.as_ref().map(|label| label.to_string()),
            badges: badges.names,
            done: badges.done,
            active: self.focused,
            width_px: self
                .view_widths
                .get(&slot)
                .copied()
                .unwrap_or_else(unmeasured_view_width),
        }
    }

    /// Drops the views and the caret style, any read of them in flight and the caret's
    /// recheck.
    pub(crate) fn clear_views(&mut self) {
        self.views.clear();
        self.views_task = None;
        self.panel_open = false;
        self.clear_caret();
    }

    pub(crate) fn clear_caret(&mut self) {
        self.caret_style = None;
        self.caret_task = None;
        self.caret_recheck_task = None;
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
        AgentBadges { names, done }
    }

    pub(crate) fn shown_badges(&self) -> AgentBadges {
        let mut badges = self.base_badges();
        if let Some(done) = self.icon_style.as_ref().and_then(|style| style.done) {
            badges.done = done;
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
        Some(AgentStatus::new(AgentKind::from_id("claude"), presence))
    }

    struct NoHooks(Arc<str>);

    impl TerminalAgentExtensionProvider for NoHooks {
        fn extension_id(&self) -> &Arc<str> {
            &self.0
        }

        fn detect_agent(&self, _: String, _: Vec<String>) -> BoxFuture<'static, Option<AgentKind>> {
            Box::pin(async { None })
        }

        fn inspect_agent(
            &self,
            _: AgentKind,
            _: Vec<String>,
        ) -> BoxFuture<'static, Option<TerminalAgentInspection>> {
            Box::pin(async { None })
        }

        fn agent_conversation(
            &self,
            _: AgentKind,
            _: u32,
            _: Vec<AgentFile>,
            _: Vec<AgentProcess>,
        ) -> BoxFuture<'static, Option<Conversation>> {
            Box::pin(async { None })
        }

        fn agent_handoff(
            &self,
            _: AgentViewContext,
        ) -> BoxFuture<'static, anyhow::Result<Option<String>>> {
            Box::pin(async { Ok(None) })
        }

        fn style_agent_icon(
            &self,
            _: AgentKind,
            _: AgentStatus,
            _: Option<String>,
            _: Vec<String>,
            _: bool,
            _: Option<u32>,
        ) -> BoxFuture<'static, Option<AgentIconStyle>> {
            Box::pin(async { None })
        }

        fn render_agent_view(
            &self,
            _: AgentViewSlot,
            _: AgentViewContext,
        ) -> BoxFuture<'static, Option<Vec<RawAgentViewNode>>> {
            Box::pin(async { None })
        }

        fn agent_view_action(
            &self,
            _: String,
            _: AgentViewContext,
        ) -> BoxFuture<'static, Option<AgentViewEffect>> {
            Box::pin(async { None })
        }

        fn style_agent_caret(
            &self,
            _: AgentViewContext,
        ) -> BoxFuture<'static, Option<RawAgentCaretStyle>> {
            Box::pin(async { None })
        }
    }

    #[test]
    fn agent_kind_from_command_uses_extension_commands() {
        let extension_id: Arc<str> = "agent-kind-test".into();
        TerminalAgentRegistry::register_extension(
            extension_id.clone(),
            Arc::new(NoHooks(extension_id.clone())),
            vec![
                TerminalAgentDescriptor::new(
                    "Test-Claude",
                    Some(" Test Claude ".to_owned()),
                    vec!["test-claude".to_owned()],
                    None,
                    Vec::new(),
                ),
                TerminalAgentDescriptor::new(
                    "test-agy",
                    None,
                    vec!["test-agy".to_owned(), "test-antigravity".to_owned()],
                    None,
                    Vec::new(),
                ),
            ],
        );
        let claude = AgentKind::from_id("test-claude");
        assert_eq!(AgentKind::from_command("test-claude"), Some(claude));
        assert_eq!(
            AgentKind::from_command("/Users/me/.local/bin/test-claude"),
            Some(claude)
        );
        assert_eq!(
            AgentKind::from_command("test-claude-1.0.5"),
            Some(claude),
            "macOS truncates process names, so commands match as prefixes"
        );
        assert_eq!(
            AgentKind::from_command("test-antigravity.exe"),
            Some(AgentKind::from_id("test-agy"))
        );
        assert_eq!(claude.label(), "Test Claude");
        assert_eq!(AgentKind::from_id("test-agy").label(), "test-agy");
        assert_eq!(AgentKind::from_command("-zsh"), None);
        assert!(
            TerminalAgentRegistry::command_prefixes()
                .split(',')
                .any(|prefix| prefix == "test-antigravity")
        );

        TerminalAgentRegistry::unregister_extension(&extension_id);
        assert_eq!(AgentKind::from_command("test-claude"), None);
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
            HoldOutcome::Commit(AgentStatus::new(
                AgentKind::from_id("claude"),
                AgentPresence::Idle
            ))
        );
    }

    #[test]
    fn handoff_context_falls_back_to_the_foreground_agent() {
        let claude = AgentKind::from_id("claude");
        let mut tracker = AgentTracker::default();
        assert_eq!(tracker.handoff_context(None), None);
        let context = tracker
            .handoff_context(Some((claude, 4200)))
            .expect("the foreground agent while none shows");
        assert_eq!((context.kind, context.pid), (claude, Some(4200)));

        tracker
            .hold
            .note(status(AgentPresence::Busy), Instant::now());
        let context = tracker
            .handoff_context(Some((claude, 4300)))
            .expect("the agent on show");
        assert_eq!(
            (context.status.presence, context.pid, context.width_px),
            (AgentPresence::Busy, Some(4300), 0),
            "the pid is the foreground's until a scan commits one"
        );
        assert_eq!(
            tracker
                .handoff_context(Some((AgentKind::from_id("grok"), 4400)))
                .and_then(|context| context.pid),
            None,
            "another agent's process"
        );

        tracker.pid = Some(4200);
        assert_eq!(
            tracker
                .handoff_context(None)
                .and_then(|context| context.pid),
            Some(4200)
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
            },
            ..AgentTracker::default()
        };
        assert_eq!(
            tracker.shown_badges(),
            AgentBadges {
                names: vec!["refactor".to_owned()],
                done: true,
            }
        );

        tracker.badges = BadgeFile::default();
        tracker.conversation_badges = vec!["tests".to_owned()];
        tracker.conversation_done = Some(true);
        assert_eq!(
            tracker.shown_badges(),
            AgentBadges {
                names: vec!["tests".to_owned()],
                done: true,
            }
        );
    }
}
