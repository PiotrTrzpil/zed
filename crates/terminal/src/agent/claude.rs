//! Claude Code draws inline on the primary screen. The composer is a `❯` line between
//! two full-width `─` rules, with the mode footer under it:
//!
//! ```text
//! ✽ Sublimating… (2m 26s · ↓ 8.1k tokens)      ← spinner while working
//!   ⎿  Tip: …
//! ─────────────────────────────────────────
//! ❯ your prompt
//! ─────────────────────────────────────────
//!   ⏵⏵ auto mode on (shift+tab to cycle) · esc to…
//! ```
//!
//! Working is a spinner glyph line whose verb ends in `…` above the composer (the
//! finished form, `✻ Worked for 2m`, has no ellipsis), or `esc to interrupt` in the
//! footer. A dialog (trust, model picker, permission) replaces the composer and counts
//! as idle: Claude is waiting on the user.

use std::sync::LazyLock;

use regex::Regex;

use super::{AgentKind, AgentPresence, AgentStatus};

/// Rows above the composer that can hold the spinner, its tip and a todo list.
const SPINNER_ROWS: usize = 24;
const RULE_MIN_CHARS: usize = 20;
const RULE: char = '─';

static SPINNER_WORKING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[·✢✳✶✻✽]\s+\S[^…\n]{0,80}…").unwrap());
static INTERRUPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)esc to interrupt").unwrap());
static FOOTER_CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)⏵⏵|⏸ plan mode|shift\+tab to cycle|bypass permissions|accept edits on|auto mode on|\? for shortcuts",
    )
    .unwrap()
});
static DIALOG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)Enter to (?:confirm|select|set)|Esc to (?:cancel|exit|go back)|Do you want to proceed",
    )
    .unwrap()
});
static BANNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Claude Code v[0-9]").unwrap());
static ASSISTANT_BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*⏺").unwrap());
static BG_SHELLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9]+)\s+(?:shell|background task)s?\b").unwrap());
static LOCAL_AGENTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9]+)\s+local agents?\b").unwrap());
/// The Task-tool orchestrator reprints this line as agents finish (2, 1, gone), so
/// older copies stay in the scrollback above the composer. Only the last one counts.
static WAITING_BG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Waiting for\s+([0-9]+)\s+background agents?\s+to finish").unwrap()
});
/// The agent panel under the mode line, one row per session; the viewed one has `⏺`:
///
/// ```text
/// ⏺ main
/// ◯ fork  Testing v… 13m 20s · ↓ 189.9k tokens
/// ```
static PANEL_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[◯⏺]\s+(\S+)").unwrap());

fn is_rule(line: &str) -> bool {
    let text = line.trim();
    let chars = text.chars().count();
    chars >= RULE_MIN_CHARS && text.chars().filter(|&c| c == RULE).count() * 10 >= chars * 9
}

/// The rows of the two rules around the last `❯` composer. Multi-line input sits
/// between them.
fn find_composer(lines: &[&str]) -> Option<(usize, usize)> {
    for bottom in (1..lines.len()).rev() {
        if !is_rule(lines[bottom]) {
            continue;
        }
        for top in (0..bottom).rev() {
            if !is_rule(lines[top]) {
                continue;
            }
            if top + 1 < bottom && lines[top + 1].trim_start().starts_with('❯') {
                return Some((top, bottom));
            }
            break;
        }
    }
    None
}

fn count_sum(pattern: &Regex, text: &str) -> u32 {
    pattern
        .captures_iter(text)
        .filter_map(|captures| captures[1].parse::<u32>().ok())
        .sum()
}

fn latest_waiting_background(text: &str) -> u32 {
    WAITING_BG
        .captures_iter(text)
        .last()
        .and_then(|captures| captures[1].parse().ok())
        .unwrap_or(0)
}

fn panel_agents(footer_lines: &[&str]) -> u32 {
    let names: Vec<&str> = footer_lines
        .iter()
        .filter_map(|line| PANEL_ROW.captures(line))
        .filter_map(|captures| captures.get(1).map(|name| name.as_str()))
        .collect();
    // `⏺` also bullets assistant turns; only a list with the main row is the panel.
    if names.contains(&"main") {
        names.len() as u32 - 1
    } else {
        0
    }
}

/// Shells plus subagents. The `N local agents` hint, the orchestrator's `Waiting for
/// N` line and the agent panel all describe the same subagents, so take the largest.
fn background(footer_lines: &[&str], all_text: &str) -> u32 {
    let footer = footer_lines.join("\n");
    let agents = count_sum(&LOCAL_AGENTS, &footer)
        .max(latest_waiting_background(all_text))
        .max(panel_agents(footer_lines));
    count_sum(&BG_SHELLS, &footer) + agents
}

pub(super) fn detect(lines: &[String]) -> Option<AgentStatus> {
    let mut screen: Vec<&str> = lines.iter().map(String::as_str).collect();
    while screen.last().is_some_and(|line| line.trim().is_empty()) {
        screen.pop();
    }
    let composer = find_composer(&screen);
    // A screen shorter than Claude's layout can clip the top rule; the bottom rule
    // and the footer under it are still the anchor.
    let rule = composer
        .map(|(_, bottom)| bottom)
        .or_else(|| screen.iter().rposition(|line| is_rule(line)));
    let head = match (composer, rule) {
        (Some((top, _)), _) => top,
        (None, Some(rule)) => rule,
        (None, None) => screen.len(),
    };
    let footer_lines = match rule {
        Some(rule) => &screen[rule..],
        None => &screen[screen.len().saturating_sub(12)..],
    };
    let footer = footer_lines.join("\n");
    let all_text = screen.join("\n");
    let spinner = screen[head.saturating_sub(SPINNER_ROWS)..head]
        .iter()
        .any(|line| SPINNER_WORKING.is_match(line));
    let banner = BANNER.is_match(&all_text);
    let visible = spinner
        || composer.is_some()
        || FOOTER_CHROME.is_match(&footer)
        || DIALOG.is_match(&footer)
        || banner;
    if !visible {
        return None;
    }
    let presence = if spinner || INTERRUPT.is_match(&footer) {
        AgentPresence::Busy
    } else if banner && !screen.iter().any(|line| ASSISTANT_BULLET.is_match(line)) {
        AgentPresence::Empty
    } else {
        AgentPresence::Idle
    };
    Some(AgentStatus {
        kind: AgentKind::Claude,
        presence,
        background: background(footer_lines, &all_text),
        loops: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    const RULE_LINE: &str = "────────────────────────────────────────";

    /// Captured from Claude Code 2.1.283 in a tmux pane, 90 and 50 columns wide.
    #[test]
    fn captured_screens() {
        let rule = "─".repeat(50);
        let wide_rule = "─".repeat(90);
        let fresh = vec![
            "❯ claude".to_owned(),
            " ▐▛███▛█   Claude Code v2.1.283".to_owned(),
            "▝▜██████▀  Opus 5.5 · Claude Pro".to_owned(),
            String::new(),
            wide_rule.clone(),
            "❯ Try \"create a util logging.py that...\"".to_owned(),
            wide_rule,
            "  ⏵⏵ auto mode on (shift+tab to cycle) · ← for agents                 ◐ medium · /effort".to_owned(),
            String::new(),
            String::new(),
        ];
        let phone_busy = vec![
            "⏺ Confirmed two live Claude tabs.".to_owned(),
            String::new(),
            "  Bash(uv run python -m src.tools.client --help)".to_owned(),
            "  ⎿  Running…".to_owned(),
            String::new(),
            "✽ Sublimating… (2m 26s · ↓ 8.1k tokens)".to_owned(),
            "  ⎿  Tip: Use /btw to ask a quick side question".to_owned(),
            "     without interrupting Claude's current work".to_owned(),
            String::new(),
            rule.clone(),
            "❯".to_owned(),
            rule.clone(),
            "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to…".to_owned(),
            String::new(),
            String::new(),
        ];
        let done = vec![
            "⏺ Done.".to_owned(),
            String::new(),
            "✻ Worked for 2m 3s".to_owned(),
            String::new(),
            rule.clone(),
            "❯".to_owned(),
            rule.clone(),
            "  ⏵⏵ auto mode on (shift+tab to cycle)".to_owned(),
        ];
        let model_picker = screen(
            "    5.  Haiku 4.5                Fastest for\n                                 quick answers\n  ◐ Medium effort (default) ←/→ to adjust\n\n  Enter to set as default · s to use this\n  session only · Esc to cancel",
        );
        let multiline = screen(&format!(
            "⏺ ok\n{rule}\n❯ first line\n  second line\n{rule}\n  ? for shortcuts"
        ));
        let markdown_ellipsis = screen(&format!(
            "⏺ Notes:\n  - Loading…\n{rule}\n❯\n{rule}\n  ⏵⏵ auto mode on"
        ));
        let presence = |lines: &[String]| detect(lines).map(|status| status.presence);
        assert_eq!(presence(&fresh), Some(AgentPresence::Empty));
        assert_eq!(presence(&phone_busy), Some(AgentPresence::Busy));
        assert_eq!(presence(&done), Some(AgentPresence::Idle));
        assert_eq!(presence(&model_picker), Some(AgentPresence::Idle));
        assert_eq!(presence(&multiline), Some(AgentPresence::Idle));
        assert_eq!(presence(&markdown_ellipsis), Some(AgentPresence::Idle));
        assert_eq!(presence(&screen("…/cc on  main\n❯ ls\nREADME.md\n❯")), None);
    }

    #[test]
    fn spinner_above_the_composer_is_busy() {
        let lines = screen(&format!(
            "⏺ Reading files\n✽ Sublimating… (2m 26s · ↓ 8.1k tokens)\n  ⎿  Tip: hi\n{RULE_LINE}\n❯ \n{RULE_LINE}\n  ⏵⏵ auto mode on (shift+tab to cycle) · esc to…\n"
        ));
        let status = detect(&lines).unwrap();
        assert_eq!(status.presence, AgentPresence::Busy);
    }

    #[test]
    fn finished_spinner_is_idle() {
        let lines = screen(&format!(
            "⏺ Done.\n✻ Worked for 2m 3s\n{RULE_LINE}\n❯ \n{RULE_LINE}\n  ? for shortcuts\n"
        ));
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Idle);
    }

    #[test]
    fn banner_without_a_turn_is_empty() {
        let lines = screen(&format!(
            " ✻ Welcome to Claude Code v2.1.0\n\n{RULE_LINE}\n❯ \n{RULE_LINE}\n  ? for shortcuts\n"
        ));
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Empty);
    }

    #[test]
    fn dialog_is_idle() {
        let lines = screen(&format!(
            "⏺ Bash(rm -rf build)\n{RULE_LINE}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n"
        ));
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Idle);
    }

    #[test]
    fn shell_prompt_is_not_claude() {
        let lines = screen("~/Code/zed on main\n❯ ls\nCargo.toml\n❯ \n");
        assert_eq!(detect(&lines), None);
    }

    #[test]
    fn background_counts_take_the_largest_agent_hint() {
        let lines = screen(&format!(
            "Waiting for 2 background agents to finish\n⏺ ok\nWaiting for 1 background agent to finish\n{RULE_LINE}\n❯ \n{RULE_LINE}\n  2 shells · 3 local agents · ? for shortcuts\n"
        ));
        assert_eq!(detect(&lines).unwrap().background, 5);
    }
}
