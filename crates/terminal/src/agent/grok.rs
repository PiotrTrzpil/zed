//! Grok Build: a boxed `❯` prompt (`╭ … ╰`) with a status line above it while it
//! works (`[stop]`, a braille spinner, elapsed seconds) and a shortcuts footer under
//! it.

use std::sync::LazyLock;

use regex::Regex;

use super::{AgentKind, AgentPresence, AgentStatus};

const FOOTER_ROWS: usize = 12;
const STATUS_ROWS: usize = 4;

fn regex(source: &str) -> Regex {
    Regex::new(source).unwrap()
}

static CHROME: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)Grok \d|Shift\+Tab:mode|Ctrl\+\.:shortcuts|ctrl\+o transcript"));
static STATUS_BUSY: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?im)\[stop\](?:\s+queued)?(?:\s*█)?\s*$|[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]|(?:…|\.{3})\s*[0-9]+\.[0-9]+s\b|[0-9]+\.[0-9]+s\b.*(?:⇣|\[stop\])",
    )
});
static THINKING: LazyLock<Regex> = LazyLock::new(|| regex(r"◆ Thinking"));
static SEND_NOW: LazyLock<Regex> = LazyLock::new(|| regex(r"Enter:send now\b"));
static SEND: LazyLock<Regex> = LazyLock::new(|| regex(r"Enter:send\b"));
static ESC_CANCEL: LazyLock<Regex> = LazyLock::new(|| regex(r"Esc:cancel"));
static WAIT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)send a message to interrupt"));
static BG_MARK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)◎|still running|send a message to interrupt|watching [0-9]"));
static BG_KIND: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)([0-9]+)\s+(command|monitor|loop|subagent)s?\b"));
static WELCOME: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)ctrl\+w\s*New worktree|No sessions in this directory|Login with grok\.com")
});
static IDLE_TIP: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)◆\s*Recap|^\s*[│┃].*Recap"));
static WORKED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"Worked for [0-9]|[0-9]+m[0-9]+s\b.*\[hooks"));
static SHORTCUT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)Shift\+Tab:mode|Ctrl\+\.:shortcuts|ctrl\+o transcript|Enter:send|Esc:cancel|Tab:edit|Ctrl\+b:send",
    )
});
static NON_WORD: LazyLock<Regex> = LazyLock::new(|| regex(r"[^A-Za-z0-9_◎]+"));
static PROMPT_BAR: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*│"));
static PROMPT_CHEVRON: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*❯"));

/// First and last row of the prompt box.
#[derive(Clone, Copy)]
struct PromptBox {
    top: usize,
    bottom: usize,
}

struct Parsed<'a> {
    lines: &'a [String],
    prompt_box: Option<PromptBox>,
    chrome: String,
    live: String,
    flat: String,
    all: String,
}

pub(super) fn detect(lines: &[String]) -> Option<AgentStatus> {
    let parsed = parse(lines);
    let presence = presence(&parsed)?;
    let (background, loops) = work_counts(&parsed);
    let presence = if presence == AgentPresence::Empty && (background > 0 || loops > 0) {
        AgentPresence::Idle
    } else {
        presence
    };
    Some(AgentStatus {
        kind: AgentKind::Grok,
        presence,
        background,
        loops,
    })
}

fn parse(lines: &[String]) -> Parsed<'_> {
    let closer = lines.iter().rposition(|line| line.contains('╰'));
    let prompt_box = last_prompt_box(lines, closer);
    let live = busy_lines(lines, prompt_box, closer).join("\n");
    let flat = NON_WORD.replace_all(&live, " ").trim().to_owned();
    Parsed {
        lines,
        prompt_box,
        chrome: chrome_raw(lines, prompt_box, closer),
        live,
        flat,
        all: lines.join("\n"),
    }
}

fn ui_visible(parsed: &Parsed) -> bool {
    CHROME.is_match(&parsed.chrome)
        || parsed.prompt_box.is_some()
        || parsed.lines.iter().any(|line| {
            IDLE_TIP.is_match(line) || THINKING.is_match(line) || is_boxed_prompt_line(line)
        })
}

/// `None` when Grok's chrome is not on screen.
fn presence(parsed: &Parsed) -> Option<AgentPresence> {
    if ui_visible(parsed) {
        Some(if looks_busy(parsed) {
            AgentPresence::Busy
        } else if WELCOME.is_match(&parsed.all) || !has_history(parsed) {
            AgentPresence::Empty
        } else {
            AgentPresence::Idle
        })
    } else if WELCOME.is_match(&parsed.all) {
        Some(AgentPresence::Empty)
    } else {
        None
    }
}

fn work_counts(parsed: &Parsed) -> (u32, u32) {
    if !BG_MARK.is_match(&parsed.flat) {
        return (0, 0);
    }
    let mut background = 0;
    let mut loops = 0;
    for captures in BG_KIND.captures_iter(&parsed.flat) {
        let Ok(count) = captures[1].parse::<u32>() else {
            continue;
        };
        if captures[2].eq_ignore_ascii_case("loop") {
            loops += count;
        } else {
            background += count;
        }
    }
    (background, loops)
}

fn looks_busy(parsed: &Parsed) -> bool {
    THINKING.is_match(&parsed.all)
        || WAIT.is_match(&parsed.flat)
        || STATUS_BUSY.is_match(&parsed.live)
        || SEND_NOW.is_match(&parsed.live)
        || (ESC_CANCEL.is_match(&parsed.live) && !SEND.is_match(&parsed.live))
}

fn chrome_raw(lines: &[String], prompt_box: Option<PromptBox>, closer: Option<usize>) -> String {
    let start = match (prompt_box, closer) {
        (Some(prompt_box), _) => prompt_box.bottom,
        (None, Some(closer)) => closer,
        (None, None) => lines.len().saturating_sub(FOOTER_ROWS),
    };
    lines[start..].join("\n")
}

/// The status rows above the prompt and everything under it.
fn busy_lines(lines: &[String], prompt_box: Option<PromptBox>, closer: Option<usize>) -> Vec<&str> {
    let around = |top: usize, bottom: usize| -> Vec<&str> {
        lines[top.saturating_sub(STATUS_ROWS)..top]
            .iter()
            .chain(&lines[bottom + 1..])
            .map(String::as_str)
            .collect()
    };
    if let Some(prompt_box) = prompt_box {
        return around(prompt_box.top, prompt_box.bottom);
    }
    if let Some(closer) = closer {
        let mut top = closer;
        for i in (0..closer).rev() {
            let line = &lines[i];
            if line.contains('╭') {
                top = i;
                break;
            }
            if is_prompt_line(line) {
                top = i;
                continue;
            }
            break;
        }
        return around(top, closer);
    }
    lines[lines.len().saturating_sub(FOOTER_ROWS)..]
        .iter()
        .filter(|line| !is_prompt_line(line))
        .map(String::as_str)
        .collect()
}

fn is_prompt_line(line: &str) -> bool {
    (PROMPT_BAR.is_match(line) && !line.contains('┃')) || PROMPT_CHEVRON.is_match(line)
}

fn is_boxed_prompt_line(line: &str) -> bool {
    PROMPT_BAR.is_match(line) && line.contains('❯')
}

fn has_history(parsed: &Parsed) -> bool {
    let lines = parsed.lines;
    if lines
        .iter()
        .any(|line| IDLE_TIP.is_match(line) || WORKED.is_match(line))
    {
        return true;
    }
    lines.iter().enumerate().any(|(i, line)| {
        let skipped = line.trim().is_empty()
            || WELCOME.is_match(line)
            || SHORTCUT.is_match(line)
            || match parsed.prompt_box {
                Some(prompt_box) => (prompt_box.top..=prompt_box.bottom).contains(&i),
                None => PROMPT_CHEVRON.is_match(line),
            }
            || line.contains('╭')
            || line.contains('╰');
        !skipped
    })
}

fn last_prompt_box(lines: &[String], closer: Option<usize>) -> Option<PromptBox> {
    if let Some(closer) = closer {
        for top in (0..closer).rev() {
            if !lines[top].contains('╭') {
                continue;
            }
            if lines[top + 1..closer].iter().any(|line| line.contains('❯')) {
                return Some(PromptBox {
                    top,
                    bottom: closer,
                });
            }
        }
        let head = &lines[..closer];
        if head
            .iter()
            .any(|line| is_boxed_prompt_line(line) || line.contains('❯'))
        {
            let mut top = closer;
            for i in (0..closer).rev() {
                let line = &lines[i];
                if is_prompt_line(line) || line.contains('❯') {
                    top = i;
                    continue;
                }
                break;
            }
            return Some(PromptBox {
                top,
                bottom: closer,
            });
        }
        return None;
    }
    for top in (0..lines.len()).rev() {
        if !lines[top].contains('╭') || !lines[top].contains('╮') {
            continue;
        }
        let tail: Vec<&String> = lines[top + 1..]
            .iter()
            .filter(|line| !line.trim().is_empty())
            .collect();
        if tail.is_empty() || !tail.iter().all(|line| is_prompt_line(line)) {
            continue;
        }
        if !tail.iter().any(|line| is_boxed_prompt_line(line)) {
            continue;
        }
        let mut bottom = lines.len() - 1;
        while bottom > top && lines[bottom].trim().is_empty() {
            bottom -= 1;
        }
        return Some(PromptBox { top, bottom });
    }
    lines
        .iter()
        .rposition(|line| is_boxed_prompt_line(line))
        .map(|row| PromptBox {
            top: row,
            bottom: row,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn stop_status_above_the_box_is_busy() {
        let lines = screen(
            "Fixing the parser\n⠙ Editing src/lib.rs 12.3s [stop]\n╭────────────╮\n│ ❯          │\n╰────────────╯\n Shift+Tab:mode  Ctrl+.:shortcuts\n",
        );
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Busy);
    }

    #[test]
    fn recap_is_idle() {
        let lines = screen(
            "◆ Recap: fixed the parser\n╭────────────╮\n│ ❯          │\n╰────────────╯\n Shift+Tab:mode  Ctrl+.:shortcuts\n",
        );
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Idle);
    }

    #[test]
    fn welcome_is_empty() {
        let lines = screen(
            "Grok 1.0.5\nNo sessions in this directory\n╭────────────╮\n│ ❯          │\n╰────────────╯\n",
        );
        assert_eq!(detect(&lines).unwrap().presence, AgentPresence::Empty);
    }

    #[test]
    fn background_work_is_counted() {
        let lines = screen(
            "◆ Recap: started the server\n╭────────────╮\n│ ❯          │\n╰────────────╯\n ◎ 2 commands · 1 loop still running\n",
        );
        let status = detect(&lines).unwrap();
        assert_eq!((status.background, status.loops), (2, 1));
    }

    #[test]
    fn plain_shell_is_not_grok() {
        assert!(detect(&screen("$ ls\nREADME.md\n$ \n")).is_none());
    }
}
