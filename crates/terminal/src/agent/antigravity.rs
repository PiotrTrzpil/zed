//! Antigravity CLI (`agy`): detects the composer and footer chrome, and marks the
//! session busy while `esc to cancel` / `esc to interrupt` or a working spinner is on
//! screen.

use std::sync::LazyLock;

use regex::Regex;

use super::{AgentKind, AgentPresence, AgentStatus};

const FOOTER_ROWS: usize = 16;

static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)Antigravity|shift\+tab|\?\s+for shortcuts|asks-for-review|always-proceed|request-review",
    )
    .unwrap()
});
static PROMPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*[❯›>]").unwrap());
static BUSY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)esc to (?:cancel|interrupt)|[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]|(?m)^\s*[·✢✳✶✻✽]\s+\S[^…\n]{0,80}…")
        .unwrap()
});

pub(super) fn detect(lines: &[String]) -> Option<AgentStatus> {
    let footer = lines[lines.len().saturating_sub(FOOTER_ROWS)..].join("\n");
    let all = lines.join("\n");
    let busy = BUSY.is_match(&footer);
    let visible = busy || CHROME.is_match(&all) || PROMPT.is_match(&footer);
    if !visible {
        return None;
    }
    Some(AgentStatus {
        kind: AgentKind::Antigravity,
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
    fn cancel_hint_is_busy() {
        let lines = screen("Thinking… (esc to cancel)\n❯ \n  ? for shortcuts\n");
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Busy);
    }

    #[test]
    fn prompt_with_chrome_is_idle() {
        let lines = screen("Antigravity CLI\n❯ \n  ? for shortcuts\n");
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Idle);
    }
}
