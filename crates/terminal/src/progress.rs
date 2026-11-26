//! Progress that a program reports with `OSC 9;4` (ConEmu's sequence, also shown by Windows
//! Terminal, Ghostty and WezTerm), such as cargo with `term.progress.term-integration` on.
//!
//! `ESC ] 9 ; 4 ; <state> [; <percent>] ST`, where ST is BEL or `ESC \`. State 0 clears,
//! 1 sets a percent, 2 is an error, 3 is indeterminate and 4 is paused. vte drops OSCs it
//! doesn't know, so [`ProgressScanner`] reads them from the PTY output before vte sees it.

/// What the bar shows besides its percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressState {
    Normal,
    Error,
    /// Running with no known percent.
    Indeterminate,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalProgress {
    pub state: ProgressState,
    /// 0 to 100; `None` when the program didn't send one.
    pub percent: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressReport {
    Set(TerminalProgress),
    Clear,
}

const PREFIX: &[u8] = b"9;4;";
/// Longest body of a valid report: `9;4;4;100`, with room for leading zeros.
const MAX_BODY: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
}

/// Finds progress reports in a byte stream that may split a sequence across reads.
#[derive(Debug, Default)]
pub struct ProgressScanner {
    state: ScanState,
    body: Vec<u8>,
}

impl ProgressScanner {
    /// Scans the next chunk of output and returns the last report it completes, if any.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<ProgressReport> {
        let mut last = None;
        for &byte in bytes {
            if let Some(report) = self.advance(byte) {
                last = Some(report);
            }
        }
        last
    }

    fn advance(&mut self, byte: u8) -> Option<ProgressReport> {
        match self.state {
            ScanState::Ground => {
                if byte == 0x1b {
                    self.state = ScanState::Escape;
                }
                None
            }
            ScanState::Escape => {
                self.state = match byte {
                    b']' => {
                        self.body.clear();
                        ScanState::Osc
                    }
                    0x1b => ScanState::Escape,
                    _ => ScanState::Ground,
                };
                None
            }
            ScanState::Osc => match byte {
                0x07 => {
                    self.state = ScanState::Ground;
                    parse_body(&self.body)
                }
                0x1b => {
                    self.state = ScanState::OscEscape;
                    None
                }
                _ => {
                    self.body.push(byte);
                    // Leave any other OSC (a title, a clipboard write) as soon as it can't be ours.
                    let prefix_len = self.body.len().min(PREFIX.len());
                    if self.body.len() > MAX_BODY || self.body[..prefix_len] != PREFIX[..prefix_len]
                    {
                        self.state = ScanState::Ground;
                    }
                    None
                }
            },
            ScanState::OscEscape => {
                if byte == b'\\' {
                    self.state = ScanState::Ground;
                    parse_body(&self.body)
                } else {
                    // An ESC that doesn't end the OSC starts a new sequence.
                    self.state = ScanState::Escape;
                    self.advance(byte)
                }
            }
        }
    }
}

fn parse_body(body: &[u8]) -> Option<ProgressReport> {
    let rest = std::str::from_utf8(body.strip_prefix(PREFIX)?).ok()?;
    let mut fields = rest.split(';');
    let state = fields.next()?;
    let percent = match fields.next() {
        Some("") | None => None,
        Some(percent) => Some(percent.parse::<u16>().ok()?.min(100) as u8),
    };
    let state = match state {
        "0" => return Some(ProgressReport::Clear),
        "1" => ProgressState::Normal,
        "2" => ProgressState::Error,
        "3" => ProgressState::Indeterminate,
        "4" => ProgressState::Paused,
        _ => return None,
    };
    let percent = match state {
        ProgressState::Indeterminate => None,
        ProgressState::Normal => Some(percent.unwrap_or(0)),
        ProgressState::Error | ProgressState::Paused => percent,
    };
    Some(ProgressReport::Set(TerminalProgress { state, percent }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(state: ProgressState, percent: Option<u8>) -> Option<ProgressReport> {
        Some(ProgressReport::Set(TerminalProgress { state, percent }))
    }

    #[test]
    fn reads_each_state_with_either_terminator() {
        let cases: &[(&[u8], Option<ProgressReport>)] = &[
            (b"\x1b]9;4;1;42\x07", set(ProgressState::Normal, Some(42))),
            (b"\x1b]9;4;1;42\x1b\\", set(ProgressState::Normal, Some(42))),
            (b"\x1b]9;4;2\x07", set(ProgressState::Error, None)),
            (b"\x1b]9;4;2;70\x07", set(ProgressState::Error, Some(70))),
            (b"\x1b]9;4;3;0\x07", set(ProgressState::Indeterminate, None)),
            (b"\x1b]9;4;4;5\x07", set(ProgressState::Paused, Some(5))),
            (b"\x1b]9;4;1\x07", set(ProgressState::Normal, Some(0))),
            (b"\x1b]9;4;1;250\x07", set(ProgressState::Normal, Some(100))),
            (b"\x1b]9;4;0;0\x07", Some(ProgressReport::Clear)),
            (b"\x1b]9;4;0\x07", Some(ProgressReport::Clear)),
        ];
        for (input, expected) in cases {
            let mut scanner = ProgressScanner::default();
            assert_eq!(
                scanner.feed(input),
                *expected,
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn ignores_other_and_malformed_sequences() {
        let inputs: &[&[u8]] = &[
            b"\x1b]0;cargo build\x07",
            b"\x1b]9;a notification\x07",
            b"\x1b]9;4;7;10\x07",
            b"\x1b]9;4;1;x\x07",
            b"\x1b]52;c;aGVsbG8gd29ybGQgaGVsbG8gd29ybGQ=\x07",
            b"\x1b[31m9;4;1;50\x07",
            b"]9;4;1;50\x07",
        ];
        for input in inputs {
            let mut scanner = ProgressScanner::default();
            assert_eq!(
                scanner.feed(input),
                None,
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn joins_a_sequence_split_across_reads() {
        let mut scanner = ProgressScanner::default();
        assert_eq!(scanner.feed(b"Compiling zed\x1b]9;"), None);
        assert_eq!(scanner.feed(b"4;1;3"), None);
        assert_eq!(scanner.feed(b"3\x1b"), None);
        assert_eq!(
            scanner.feed(b"\\ more output"),
            set(ProgressState::Normal, Some(33))
        );
    }

    #[test]
    fn returns_the_last_report_of_a_read() {
        let mut scanner = ProgressScanner::default();
        let input = b"\x1b]9;4;1;10\x07text\x1b]0;title\x07\x1b]9;4;1;20\x07tail";
        assert_eq!(scanner.feed(input), set(ProgressState::Normal, Some(20)));
    }

    #[test]
    fn an_escape_inside_an_osc_starts_a_new_sequence() {
        let mut scanner = ProgressScanner::default();
        assert_eq!(
            scanner.feed(b"\x1b]9;4;1\x1b]9;4;1;60\x07"),
            set(ProgressState::Normal, Some(60))
        );
    }
}
