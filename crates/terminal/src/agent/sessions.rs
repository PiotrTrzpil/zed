//! Conversation titles of running agents, read from the files the agents keep. Nothing
//! here talks to an agent.
//!
//! - Claude Code registers each running process in `~/.claude/sessions/<pid>.json`
//!   (session id and cwd). The transcript `projects/<encoded cwd>/<session id>.jsonl`
//!   carries the generated title as `ai-title` records; a `custom-title` from
//!   `/rename` wins.
//! - Grok lists running sessions in `~/.grok/active_sessions.json` (pid, session id,
//!   cwd). The session's `summary.json` has its `generated_title`.

use std::{
    fs::File,
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
};

use serde::Deserialize;

use super::AgentKind;

fn config_dir(env_var: &str, default: &str) -> PathBuf {
    match std::env::var_os(env_var) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => paths::home_dir().join(default),
    }
}

/// Which conversation an agent is in, its title and what it is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    pub session_id: Option<String>,
    pub title: Option<String>,
    /// Grok's summary of its last turn.
    pub description: Option<String>,
    /// The last prompt sent to the agent (Claude's `last-prompt` records).
    pub last_input: Option<String>,
    /// Badge names pinned for this conversation by an extension.
    pub badges: Vec<String>,
    /// Whether the agent marked its current task as done.
    pub done: Option<bool>,
    /// Optional file path or URL associated with the finished task.
    pub link: Option<String>,
}

/// Reads an agent's conversation title, remembering how far it got so each refresh
/// reads only what the agent appended since.
#[derive(Default)]
pub(crate) struct TitleReader {
    claude: ClaudeTranscript,
}

impl TitleReader {
    /// The conversation of the agent running as `pid`. Its title is `None` until the
    /// agent gives it one, and both are `None` when the agent's files are missing.
    pub(crate) fn read(&mut self, kind: AgentKind, pid: u32) -> Conversation {
        let mut conversation = match kind {
            AgentKind::Claude => self.claude.conversation(pid),
            AgentKind::Grok => grok_conversation(pid),
            AgentKind::Codex | AgentKind::Antigravity | AgentKind::Custom(_) => None,
        }
        .unwrap_or_default();
        conversation.title = conversation.title.filter(|title| !title.trim().is_empty());
        conversation.description = conversation
            .description
            .filter(|description| !description.trim().is_empty());
        conversation.last_input = conversation
            .last_input
            .filter(|input| !input.trim().is_empty());
        conversation
    }
}

#[derive(Deserialize)]
struct ClaudeRegistryEntry {
    #[serde(rename = "sessionId")]
    session_id: String,
    cwd: PathBuf,
}

#[derive(Deserialize)]
struct ClaudeTitleRecord {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    #[serde(rename = "lastPrompt")]
    last_prompt: Option<String>,
}

/// What one transcript said up to `offset`. Transcripts only grow (to several MB),
/// so a refresh reads just the appended tail.
#[derive(Default)]
struct ClaudeTranscript {
    path: Option<PathBuf>,
    offset: u64,
    ai_title: Option<String>,
    custom_title: Option<String>,
    last_prompt: Option<String>,
}

impl ClaudeTranscript {
    fn conversation(&mut self, pid: u32) -> Option<Conversation> {
        let claude_home = config_dir("CLAUDE_CONFIG_DIR", ".claude");
        let registry = claude_home.join("sessions").join(format!("{pid}.json"));
        let entry: ClaudeRegistryEntry =
            serde_json::from_slice(&std::fs::read(registry).ok()?).ok()?;
        let path = transcript_path(&claude_home, &entry.cwd, &entry.session_id)?;
        if self.path.as_ref() != Some(&path) {
            // A new conversation (`/clear`, `/resume`) or another agent: start over.
            *self = Self {
                path: Some(path.clone()),
                ..Self::default()
            };
        }
        if let Err(error) = self.scan_tail(&path) {
            log::warn!("reading Claude transcript {path:?}: {error}");
        }
        Some(Conversation {
            session_id: Some(entry.session_id.to_lowercase()),
            title: self.custom_title.clone().or_else(|| self.ai_title.clone()),
            description: None,
            last_input: self.last_prompt.clone(),
            ..Default::default()
        })
    }

    fn scan_tail(&mut self, path: &Path) -> std::io::Result<()> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        if size < self.offset {
            // Rewritten rather than appended: read it all again.
            self.offset = 0;
            self.ai_title = None;
            self.custom_title = None;
            self.last_prompt = None;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        // A partial last line waits for its newline.
        let complete = tail
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |newline| newline + 1);
        for line in tail[..complete].split(|&byte| byte == b'\n') {
            // Most lines are messages; only parse the few that name the conversation.
            let head = &line[..line.len().min(60)];
            let wanted = [
                &b"\"type\":\"ai-title\""[..],
                b"\"type\":\"custom-title\"",
                b"\"type\":\"last-prompt\"",
            ]
            .iter()
            .any(|needle| head.windows(needle.len()).any(|window| window == *needle));
            if !wanted {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<ClaudeTitleRecord>(line) else {
                continue;
            };
            match record.kind.as_str() {
                "custom-title" => {
                    self.custom_title = record.custom_title.or(self.custom_title.take())
                }
                "ai-title" => self.ai_title = record.ai_title.or(self.ai_title.take()),
                "last-prompt" => self.last_prompt = record.last_prompt.or(self.last_prompt.take()),
                _ => {}
            }
        }
        self.offset += complete as u64;
        Ok(())
    }
}

/// `projects/<cwd with every non-alphanumeric character as '-'>/<session id>.jsonl`,
/// or the first project folder holding that session.
fn transcript_path(claude_home: &Path, cwd: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = claude_home.join("projects");
    let file_name = format!("{}.jsonl", session_id.to_lowercase());
    let encoded: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let direct = projects.join(encoded).join(&file_name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(&projects)
        .ok()?
        .filter_map(Result::ok)
        .map(|group| group.path().join(&file_name))
        .find(|candidate| candidate.is_file())
}

#[derive(Deserialize)]
struct GrokActiveSession {
    pid: u32,
    session_id: String,
    cwd: Option<PathBuf>,
}

#[derive(Deserialize)]
struct GrokSummary {
    generated_title: Option<String>,
    session_summary: Option<String>,
    last_turn_summary: Option<String>,
}

fn grok_conversation(pid: u32) -> Option<Conversation> {
    let grok_home = config_dir("GROK_HOME", ".grok");
    let active: Vec<Option<GrokActiveSession>> =
        serde_json::from_slice(&std::fs::read(grok_home.join("active_sessions.json")).ok()?)
            .ok()?;
    let session = active
        .into_iter()
        .flatten()
        .find(|session| session.pid == pid)?;
    let session_id = session.session_id.to_lowercase();
    let sessions = grok_home.join("sessions");
    let direct = session.cwd.map(|cwd| {
        sessions
            .join(urlencoding::encode(&cwd.to_string_lossy()).as_ref())
            .join(&session_id)
    });
    // A cwd too long for a file name gets a hashed group folder, so look in all of them.
    let session_dir = direct.filter(|dir| dir.is_dir()).or_else(|| {
        std::fs::read_dir(&sessions)
            .ok()?
            .filter_map(Result::ok)
            .map(|group| group.path().join(&session_id))
            .find(|dir| dir.is_dir())
    })?;
    let summary: Option<GrokSummary> = std::fs::read(session_dir.join("summary.json"))
        .ok()
        .and_then(|summary| serde_json::from_slice(&summary).ok());
    let (title, description) = summary.map_or((None, None), |summary| {
        let title = summary
            .generated_title
            .filter(|title| !title.is_empty() && *title != session_id)
            .or_else(|| summary.session_summary.clone());
        let description = summary
            .last_turn_summary
            .or(summary.session_summary)
            .filter(|description| {
                *description != session_id && Some(description) != title.as_ref()
            });
        (title, description)
    });
    Some(Conversation {
        session_id: Some(session_id),
        title,
        description,
        last_input: None,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_transcript_title_prefers_custom_and_reads_only_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"message\":\"hi\"}\n{\"type\":\"ai-title\",\"aiTitle\":\"Fix the parser\"}\n",
        )
        .unwrap();
        let mut transcript = ClaudeTranscript {
            path: Some(path.clone()),
            ..Default::default()
        };
        transcript.scan_tail(&path).unwrap();
        assert_eq!(transcript.ai_title.as_deref(), Some("Fix the parser"));

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(
            &mut file,
            b"{\"type\":\"custom-title\",\"customTitle\":\"Parser\"}\n{\"type\":\"ai-title\"",
        )
        .unwrap();
        transcript.scan_tail(&path).unwrap();
        assert_eq!(transcript.custom_title.as_deref(), Some("Parser"));
        assert_eq!(
            transcript.ai_title.as_deref(),
            Some("Fix the parser"),
            "a partial last line waits for its newline"
        );
    }

    #[test]
    fn transcript_path_encodes_the_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let group = dir.path().join("projects").join("-Users-me-Code-zed");
        std::fs::create_dir_all(&group).unwrap();
        let session = "36225AEC-48d8-4773-9f7c-77615a69aa5c";
        std::fs::write(group.join(format!("{}.jsonl", session.to_lowercase())), "").unwrap();
        assert_eq!(
            transcript_path(dir.path(), Path::new("/Users/me/Code/zed"), session),
            Some(group.join("36225aec-48d8-4773-9f7c-77615a69aa5c.jsonl"))
        );
    }
}
