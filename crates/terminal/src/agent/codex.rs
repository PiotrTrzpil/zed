//! OpenAI Codex CLI: its footer names the model and the context left, and it prints
//! `• Working` while it runs a turn.

use std::sync::LazyLock;

use regex::Regex;

use super::{AgentKind, AgentPresence, AgentStatus};

const FOOTER_ROWS: usize = 12;

static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)OpenAI Codex|gpt-[0-9][\w.-]*\s+(?:xhigh|high|medium|low)\b|Context [0-9]+% left|[0-9]+K window",
    )
    .unwrap()
});
static PROMPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*›").unwrap());
static QUOTA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+%\s+left").unwrap());
static BUSY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)• Working\b").unwrap());
static INTERRUPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)esc to interrupt").unwrap());

pub(super) fn detect(lines: &[String]) -> Option<AgentStatus> {
    let footer = lines[lines.len().saturating_sub(FOOTER_ROWS)..].join("\n");
    let chrome = CHROME.is_match(&footer) || (PROMPT.is_match(&footer) && QUOTA.is_match(&footer));
    if !chrome {
        return None;
    }
    let busy = BUSY.is_match(&footer) || INTERRUPT.is_match(&footer);
    Some(AgentStatus {
        kind: AgentKind::Codex,
        presence: if busy {
            AgentPresence::Busy
        } else {
            AgentPresence::Idle
        },
        background: 0,
        loops: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn working_is_busy() {
        let lines = screen("• Working (12s • esc to interrupt)\n› \n  gpt-5 high · 87% left\n");
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Busy);
    }

    #[test]
    fn prompt_with_quota_is_idle() {
        let lines = screen("› Explain this\n  Context 91% left\n");
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Idle);
    }
}
