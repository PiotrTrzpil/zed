//! Coding agents (Claude Code, Grok, Codex) running in a terminal: which one is in the
//! foreground, whether it is working or waiting on the user, and the title of its
//! conversation.
//!
//! The status comes from the screen, the way a person reads it: each agent draws a
//! composer with a spinner above it while it works.

mod claude;
mod codex;
mod grok;
pub(crate) mod sessions;

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// How often a running agent's title is read again. Agents title a conversation during
/// its first turn and may rename it later, without a change of status to notice.
pub(crate) const TITLE_REFRESH: Duration = Duration::from_secs(1);

/// How long a step down from busy must hold before it shows. Agents redraw between
/// steps of a turn, and a frame without the spinner should not flash the tab idle.
pub(crate) const IDLE_HOLD: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Grok,
    Codex,
}

impl AgentKind {
    /// The agent a process name or `argv[0]` names. Shells and other tools are `None`.
    ///
    /// The native Claude Code install runs a binary named after its version
    /// (`2.1.283`), so callers pass `argv[0]` too. macOS truncates process names to
    /// 15 characters (`grok-1.0.5-maco`), which a prefix match still catches.
    pub fn from_command(command: &str) -> Option<Self> {
        let base = command
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(command)
            .trim()
            .trim_start_matches('-')
            .to_lowercase();
        let base = base
            .strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".bin"))
            .unwrap_or(&base);
        if base.starts_with("grok") {
            Some(Self::Grok)
        } else if base.starts_with("claude") {
            Some(Self::Claude)
        } else if base.starts_with("codex") {
            Some(Self::Codex)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Grok => "Grok",
            Self::Codex => "Codex",
        }
    }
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
    };
    detected.unwrap_or_else(|| AgentStatus::new(kind, AgentPresence::Empty))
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

/// A new path for a terminal's badge file, under the system temp folder.
pub(crate) fn new_badges_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join("zed-term-badges").join(format!(
        "{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// What `zed-term-badge` writes. The badges belong to the agent process `owner` and,
/// under Claude, to the conversation `session`: they stop showing when that agent exits
/// or `/clear` starts another conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BadgeFile {
    #[serde(default)]
    pub(crate) badges: Vec<String>,
    #[serde(default)]
    pub(crate) owner: u32,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentInfo {
    pub status: AgentStatus,
    /// The conversation's title, once the agent has given it one.
    pub title: Option<String>,
    /// Grok's summary of its last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent, from its transcript (Claude).
    pub last_input: Option<String>,
    pub badges: AgentBadges,
}

/// Per-terminal agent state: the status on show, the scan that updates it, and the
/// title read from the agent's files.
#[derive(Default)]
pub(crate) struct AgentTracker {
    pub(crate) hold: StatusHold,
    pub(crate) pid: Option<u32>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) last_input: Option<String>,
    /// The agent's conversation, so badges pinned before a `/clear` stop showing.
    pub(crate) session_id: Option<String>,
    pub(crate) scan_task: Option<gpui::Task<()>>,
    pub(crate) title_reader: std::sync::Arc<parking_lot::Mutex<sessions::TitleReader>>,
    pub(crate) title_task: Option<gpui::Task<()>>,
    pub(crate) title_read_at: Option<Instant>,
    /// Where this terminal's agent writes its badges; `None` for remote terminals.
    pub(crate) badges_path: Option<PathBuf>,
    pub(crate) badges: BadgeFile,
    pub(crate) badges_task: Option<gpui::Task<()>>,
}

impl AgentTracker {
    pub(crate) fn info(&self) -> Option<AgentInfo> {
        Some(AgentInfo {
            status: self.hold.shown()?,
            title: self.title.clone(),
            description: self.description.clone(),
            last_input: self.last_input.clone(),
            badges: self.shown_badges(),
        })
    }

    fn shown_badges(&self) -> AgentBadges {
        let file = &self.badges;
        let owned = self.pid == Some(file.owner)
            && (file.session.is_empty() || self.session_id.as_ref() == Some(&file.session));
        if !owned {
            return AgentBadges::default();
        }
        AgentBadges {
            names: file.badges.clone(),
            done: file.done,
            link: Some(file.link.clone()).filter(|link| file.done && !link.is_empty()),
        }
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
}
