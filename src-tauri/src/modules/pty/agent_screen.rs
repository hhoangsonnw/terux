use std::collections::VecDeque;

use super::native_input::NativeInput;

const MAX_TAIL_LINES: usize = 64;
const MAX_LINE_CHARS: usize = 240;
const MAX_DETAIL_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputAct {
    None,
    Typing,
    Choice,
    Submit,
    Interrupt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScreenVerdict {
    Progressing,
    RateLimited(Option<String>),
    Asking { approval: bool, detail: Option<String> },
    Canceled(Option<String>),
    Failed(Option<String>),
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenAssessment {
    pub fingerprint: u64,
    pub verdict: ScreenVerdict,
}

pub(crate) fn classify_native_pre_encode(input: &NativeInput) -> Option<InputAct> {
    match input {
        NativeInput::Focus { .. } | NativeInput::Arrows { .. } | NativeInput::Mouse { .. } => {
            Some(InputAct::None)
        }
        NativeInput::Key { action: 0, .. } => Some(InputAct::None),
        NativeInput::Paste { .. } => Some(InputAct::Typing),
        NativeInput::Submit { .. } => Some(InputAct::Submit),
        NativeInput::Key { .. } => None,
    }
}

pub(crate) fn classify_encoded_user_bytes(bytes: &[u8]) -> InputAct {
    if bytes.is_empty() || is_terminal_report(bytes) {
        return InputAct::None;
    }

    if let Some(after_paste) = strip_bracketed_paste(bytes) {
        if after_paste.is_empty() {
            return InputAct::Typing;
        }
        return match classify_encoded_user_bytes(after_paste) {
            InputAct::None => InputAct::Typing,
            other => other,
        };
    }

    if is_interrupt_bytes(bytes) {
        return InputAct::Interrupt;
    }

    if is_submit_bytes(bytes) {
        return InputAct::Submit;
    }

    if bytes.len() == 1 && matches!(bytes[0], b'y' | b'Y' | b'n' | b'N' | b'1'..=b'9' | b' ') {
        return InputAct::Choice;
    }

    InputAct::Typing
}

fn is_terminal_report(bytes: &[u8]) -> bool {
    if matches!(bytes, b"\x1b[I" | b"\x1b[O") {
        return true;
    }
    if bytes.starts_with(b"\x1b[<") || bytes.starts_with(b"\x1b[?") || bytes.starts_with(b"\x1b[>")
    {
        return true;
    }
    if bytes.starts_with(b"\x1b]") {
        return true;
    }
    if bytes.starts_with(b"\x1b[M") && bytes.len() >= 6 {
        return true;
    }
    if bytes.starts_with(b"\x1b[") && bytes.ends_with(b"R") {
        let body = &bytes[2..bytes.len() - 1];
        if let Some((row, col)) = std::str::from_utf8(body).ok().and_then(|s| s.split_once(';')) {
            return !row.is_empty()
                && !col.is_empty()
                && row.bytes().all(|b| b.is_ascii_digit())
                && col.bytes().all(|b| b.is_ascii_digit());
        }
    }
    false
}

fn strip_bracketed_paste(bytes: &[u8]) -> Option<&[u8]> {
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    if !bytes.starts_with(START) {
        return None;
    }
    let rest = &bytes[START.len()..];
    if let Some(pos) = find_subslice(rest, END) {
        Some(&rest[pos + END.len()..])
    } else {
        Some(b"")
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn is_interrupt_bytes(bytes: &[u8]) -> bool {
    if bytes.contains(&0x03) || bytes == b"\x1b" {
        return true;
    }
    matches!(
        bytes,
        b"\x1b[27u"
            | b"\x1b[27;1u"
            | b"\x1b[27;1:1u"
            | b"\x1b[99;5u"
            | b"\x1b[99;5:1u"
            | b"\x1b[67;5u"
            | b"\x1b[27;5;99~"
    )
}

fn is_submit_bytes(bytes: &[u8]) -> bool {
    if matches!(
        bytes,
        b"\r" | b"\n" | b"\r\n" | b"\x1b[13u" | b"\x1b[13;1u" | b"\x1b[13;1:1u"
    ) {
        return true;
    }
    !bytes.contains(&0x1b) && (bytes.ends_with(b"\r") || bytes.ends_with(b"\n"))
}

#[derive(Default)]
pub(crate) struct PlainScreenTail {
    lines: VecDeque<Vec<char>>,
    col: usize,
    escape: EscapeParseState,
    csi_params: [u8; 32],
    csi_len: usize,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EscapeParseState {
    #[default]
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

impl PlainScreenTail {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        for ch in text.chars() {
            match self.escape {
                EscapeParseState::Ground => match ch {
                    '\x1b' => self.escape = EscapeParseState::Esc,
                    '\r' => self.col = 0,
                    '\n' => self.push_newline(),
                    '\x08' => self.col = self.col.saturating_sub(1),
                    '\t' => self.put_char(' '),
                    c if c.is_control() => {}
                    c => self.put_char(c),
                },
                EscapeParseState::Esc => match ch {
                    '[' => {
                        self.escape = EscapeParseState::Csi;
                        self.csi_len = 0;
                    }
                    ']' => self.escape = EscapeParseState::Osc,
                    _ => self.escape = EscapeParseState::Ground,
                },
                EscapeParseState::Csi => {
                    let b = ch as u32;
                    if (0x40..=0x7e).contains(&b) {
                        if ch == 'K' {
                            let params = self.csi_params;
                            let len = self.csi_len.min(params.len());
                            let mode = std::str::from_utf8(&params[..len]).unwrap_or("");
                            self.erase_in_line(mode);
                        }
                        self.escape = EscapeParseState::Ground;
                        self.csi_len = 0;
                    } else if ch.is_ascii() && self.csi_len < self.csi_params.len() {
                        self.csi_params[self.csi_len] = ch as u8;
                        self.csi_len += 1;
                    }
                }
                EscapeParseState::Osc => {
                    if ch == '\x07' {
                        self.escape = EscapeParseState::Ground;
                    } else if ch == '\x1b' {
                        self.escape = EscapeParseState::OscEsc;
                    }
                }
                EscapeParseState::OscEsc => {
                    if ch == '\\' {
                        self.escape = EscapeParseState::Ground;
                    } else if ch != '\x1b' {
                        self.escape = EscapeParseState::Osc;
                    }
                }
            }
        }
    }

    pub(crate) fn tail(&self, max_lines: usize) -> String {
        let take = max_lines.min(self.lines.len());
        let start = self.lines.len().saturating_sub(take);
        let mut out = Vec::with_capacity(take);
        for line in self.lines.iter().skip(start) {
            let s: String = line.iter().collect();
            out.push(s.trim_end().to_string());
        }
        out.join("\n").trim_end().to_owned()
    }

    fn ensure_current_line(&mut self) -> &mut Vec<char> {
        if self.lines.is_empty() {
            self.lines.push_back(Vec::new());
        }
        self.lines.back_mut().expect("non-empty lines")
    }

    fn push_newline(&mut self) {
        if self.lines.is_empty() {
            self.lines.push_back(Vec::new());
        }
        self.lines.push_back(Vec::new());
        while self.lines.len() > MAX_TAIL_LINES {
            self.lines.pop_front();
        }
        self.col = 0;
    }

    fn put_char(&mut self, ch: char) {
        if self.col >= MAX_LINE_CHARS {
            return;
        }
        let col = self.col;
        let line = self.ensure_current_line();
        if col > line.len() {
            line.resize(col, ' ');
        }
        if col == line.len() {
            line.push(ch);
        } else {
            line[col] = ch;
        }
        self.col += 1;
    }

    fn erase_in_line(&mut self, mode: &str) {
        let col = self.col;
        let Some(line) = self.lines.back_mut() else {
            return;
        };
        match mode {
            "2" => {
                line.clear();
                self.col = 0;
            }
            "" | "0" => {
                if col < line.len() {
                    line.truncate(col);
                }
            }
            "1" => {
                let end = col.min(line.len());
                for ch in &mut line[..end] {
                    *ch = ' ';
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn classify_screen_tail(tail: &str, recent_interrupt: bool) -> ScreenAssessment {
    let non_empty: Vec<&str> = tail
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let fingerprint = fingerprint_lines(&non_empty);
    let bottom10: Vec<&str> = non_empty.iter().rev().take(10).copied().collect();
    let bottom6: Vec<&str> = non_empty.iter().rev().take(6).copied().collect();

    if bottom10.iter().any(|line| is_progressing_line(line))
        || bottom6.iter().take(4).any(|line| has_active_spinner(line))
    {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::Progressing,
        };
    }

    if let Some(detail) = bottom10.iter().find_map(|line| match_rate_limit(line)) {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::RateLimited(Some(detail)),
        };
    }

    if let Some((approval, detail)) = bottom10.iter().take(8).find_map(|line| match_asking(line)) {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::Asking {
                approval,
                detail: Some(detail),
            },
        };
    }

    if let Some(detail) = bottom6.iter().find_map(|line| match_canceled(line)) {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::Canceled(Some(detail)),
        };
    }

    if recent_interrupt {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::Canceled(Some("Interrupted".to_string())),
        };
    }

    if let Some(detail) = bottom6.iter().find_map(|line| match_failed(line)) {
        return ScreenAssessment {
            fingerprint,
            verdict: ScreenVerdict::Failed(Some(detail)),
        };
    }

    ScreenAssessment {
        fingerprint,
        verdict: ScreenVerdict::Finished,
    }
}

fn fingerprint_lines(lines: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for line in lines.iter().rev().take(16).rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() || is_horizontal_rule(trimmed) {
            continue;
        }
        for b in trimmed.bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0x0a;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    trimmed.chars().count() >= 4
        && trimmed
            .chars()
            .all(|ch| matches!(ch, '-' | '=' | '_' | '─' | '━' | '═' | '╭' | '╮' | '╰' | '╯'))
}

fn strip_leading_glyphs(line: &str) -> &str {
    let mut idx = 0usize;
    for (pos, ch) in line.char_indices() {
        let glyph = ch.is_whitespace()
            || matches!(
                ch,
                '│' | '┃'
                    | '├'
                    | '└'
                    | '┌'
                    | '●'
                    | '•'
                    | '◦'
                    | '▪'
                    | '▸'
                    | '▹'
                    | '›'
                    | '❯'
                    | '>'
                    | '*'
                    | '-'
                    | '+'
                    | '✕'
                    | '✖'
                    | '✗'
                    | '✘'
                    | '⚠'
                    | '!'
                    | '⏹'
                    | '✳'
                    | '✻'
                    | '✶'
                    | '✢'
                    | '✽'
                    | '·'
                    | '⏺'
            )
            || ('\u{2800}'..='\u{28FF}').contains(&ch);
        if glyph {
            idx = pos + ch.len_utf8();
        } else {
            break;
        }
    }
    line[idx..].trim_end()
}

fn bound_detail(line: &str) -> String {
    let stripped = strip_leading_glyphs(line).trim();
    let source = if stripped.is_empty() {
        line.trim()
    } else {
        stripped
    };
    if source.chars().count() <= MAX_DETAIL_CHARS {
        return source.to_string();
    }
    let mut end = 0usize;
    for (count, (pos, _)) in source.char_indices().enumerate() {
        if count >= MAX_DETAIL_CHARS - 3 {
            break;
        }
        end = pos;
    }
    format!("{}...", source[..end].trim_end())
}

fn has_active_spinner(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 140 {
        return false;
    }
    trimmed.chars().any(|ch| ('\u{2801}'..='\u{28FF}').contains(&ch))
}

fn is_progressing_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 180 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if [
        "esc to interrupt",
        "esc to cancel",
        "esc to stop",
        "esc interrupt",
        "ctrl+c to interrupt",
        "ctrl+c to cancel",
        "ctrl+c to stop",
        "press esc to interrupt",
        "press esc to cancel",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    let stripped_lower = strip_leading_glyphs(trimmed).to_ascii_lowercase();
    [
        "thinking...",
        "thinking…",
        "working...",
        "working…",
        "working (",
        "generating...",
        "generating…",
        "running...",
        "running…",
        "executing...",
        "executing…",
        "pondering...",
        "reasoning...",
        "synthesizing...",
        "streaming...",
    ]
    .iter()
    .any(|prefix| stripped_lower.starts_with(prefix))
}

fn match_rate_limit(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 180 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let direct_banner = [
        "you've hit your limit",
        "you've hit your usage limit",
        "hit your usage limit",
        "usage limit reached",
        "usage limit exceeded",
        "rate limit exceeded",
        "rate limit reached",
        "rate-limit exceeded",
        "api rate limit",
        "quota exceeded",
        "insufficient quota",
        "out of credits",
        "credit limit reached",
        "429 too many requests",
        "too many requests (429)",
        "resource_exhausted",
        "overloaded_error",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if direct_banner {
        return Some(bound_detail(trimmed));
    }

    let stripped = strip_leading_glyphs(trimmed).to_ascii_lowercase();
    let error_prefixed = stripped.starts_with("error")
        || stripped.starts_with("api error")
        || stripped.starts_with("failed")
        || trimmed.starts_with('✕')
        || trimmed.starts_with('✗')
        || trimmed.starts_with('⚠')
        || trimmed.starts_with('!');
    if error_prefixed
        && [
            "rate limit",
            "rate-limit",
            "rate_limit",
            "usage limit",
            "too many requests",
            "quota",
            " 429",
            ": 429",
            "(429",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return Some(bound_detail(trimmed));
    }
    None
}

fn match_asking(line: &str) -> Option<(bool, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 180 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("? for shortcuts") || lower.starts_with("type a message") {
        return None;
    }

    let approval = [
        "[y/n]",
        "(y/n)",
        "[yes/no]",
        "(yes/no)",
        "do you want to proceed",
        "do you want to allow",
        "do you want to run",
        "do you want to make this edit",
        "allow command",
        "allow once",
        "always allow",
        "approve this",
        "run this command?",
        "execute this command?",
        "apply this change?",
        "accept changes?",
        "grant permission",
        "permission required",
        "requires approval",
        "waiting for approval",
        "yes, allow",
        "yes, proceed",
        "yes, run",
        "allow for this session",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if approval {
        return Some((true, bound_detail(trimmed)));
    }

    let input_question = [
        "enter your choice",
        "select an option",
        "choose an option",
        "waiting for your input",
        "waiting for input",
        "enter to confirm",
        "enter to select",
        "use arrow keys to navigate",
        "arrow keys to select",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if input_question {
        return Some((false, bound_detail(trimmed)));
    }

    None
}

fn match_canceled(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 160 {
        return None;
    }
    let stripped_lower = strip_leading_glyphs(trimmed).to_ascii_lowercase();
    let matches_cancel = [
        "interrupted",
        "request interrupted",
        "conversation interrupted",
        "turn interrupted",
        "generation interrupted",
        "interrupted by user",
        "canceled",
        "cancelled",
        "request canceled",
        "request cancelled",
        "operation canceled",
        "operation cancelled",
        "aborted by user",
        "stopped by user",
        "task canceled",
        "task cancelled",
        "[interrupted]",
        "[canceled]",
        "[cancelled]",
    ]
    .iter()
    .any(|prefix| {
        stripped_lower == *prefix
            || stripped_lower.starts_with(&format!("{prefix}."))
            || stripped_lower.starts_with(&format!("{prefix}!"))
            || stripped_lower.starts_with(&format!("{prefix}:"))
            || stripped_lower.starts_with(&format!("{prefix} ("))
            || stripped_lower.starts_with(&format!("{prefix} ·"))
            || stripped_lower.starts_with(&format!("{prefix} -"))
    });
    matches_cancel.then(|| bound_detail(trimmed))
}

fn match_failed(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 180 {
        return None;
    }
    let stripped_lower = strip_leading_glyphs(trimmed).to_ascii_lowercase();
    [
        "api error:",
        "authentication failed",
        "authentication error",
        "fatal error:",
        "invalid api key",
    ]
    .iter()
    .any(|prefix| stripped_lower.starts_with(prefix))
    .then(|| bound_detail(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_input_classifier_distinguishes_submit_choice_interrupt_paste_and_reports() {
        assert_eq!(classify_encoded_user_bytes(b"\r"), InputAct::Submit);
        assert_eq!(classify_encoded_user_bytes(b"\n"), InputAct::Submit);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[13u"), InputAct::Submit);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[13;2u"), InputAct::Typing);
        assert_eq!(classify_encoded_user_bytes(b"\x1b\r"), InputAct::Typing);
        assert_eq!(classify_encoded_user_bytes(b"\x03"), InputAct::Interrupt);
        assert_eq!(classify_encoded_user_bytes(b"\x1b"), InputAct::Interrupt);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[27u"), InputAct::Interrupt);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[99;5u"), InputAct::Interrupt);
        assert_eq!(classify_encoded_user_bytes(b"y"), InputAct::Choice);
        assert_eq!(classify_encoded_user_bytes(b"1"), InputAct::Choice);
        assert_eq!(
            classify_encoded_user_bytes(b"\x1b[200~line1\rline2\x1b[201~"),
            InputAct::Typing
        );
        assert_eq!(
            classify_encoded_user_bytes(b"\x1b[200~hi\x1b[201~\r"),
            InputAct::Submit
        );
        assert_eq!(classify_encoded_user_bytes(b"\x1b[I"), InputAct::None);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[<0;12;5M"), InputAct::None);
        assert_eq!(classify_encoded_user_bytes(b"\x1b[?2004;1$y"), InputAct::None);
        assert_eq!(classify_encoded_user_bytes(b"hello"), InputAct::Typing);
    }

    #[test]
    fn plain_screen_tail_handles_carriage_return_erase_and_csi_stripping() {
        let mut tail = PlainScreenTail::new();
        tail.push_bytes(b"\x1b[32m\xe2\xa0\x8b Thinking...\x1b[0m\r\x1b[2K\xe2\x9c\x93 Done\r\n");
        tail.push_bytes(b"> ");
        let rendered = tail.tail(10);
        assert_eq!(rendered, "✓ Done\n>");
    }

    #[test]
    fn screen_classifier_recognizes_every_agent_state() {
        assert_eq!(
            classify_screen_tail("Analyzing repo\n  esc to interrupt\n", false).verdict,
            ScreenVerdict::Progressing
        );
        assert_eq!(
            classify_screen_tail("⠋ Generating patch\n", false).verdict,
            ScreenVerdict::Progressing
        );
        assert!(matches!(
            classify_screen_tail(
                "Error: You've hit your usage limit. Resets at 5pm.\n> ",
                false
            )
            .verdict,
            ScreenVerdict::RateLimited(Some(_))
        ));
        assert!(matches!(
            classify_screen_tail(
                "Do you want to proceed? [Y/n]\n  1. Yes\n  2. No\n",
                false
            )
            .verdict,
            ScreenVerdict::Asking {
                approval: true,
                detail: Some(_)
            }
        ));
        assert!(matches!(
            classify_screen_tail(
                "Select an option:\n  1. Keep\n  2. Discard\nEnter to confirm\n",
                false
            )
            .verdict,
            ScreenVerdict::Asking {
                approval: false,
                detail: Some(_)
            }
        ));
        assert!(matches!(
            classify_screen_tail("⏹ Interrupted · What should Codex do instead?\n", false).verdict,
            ScreenVerdict::Canceled(Some(_))
        ));
        assert!(matches!(
            classify_screen_tail("> ", true).verdict,
            ScreenVerdict::Canceled(Some(_))
        ));
        assert_eq!(
            classify_screen_tail("Applied fix.\n> ? for shortcuts\n", false).verdict,
            ScreenVerdict::Finished
        );
        assert!(matches!(
            classify_screen_tail("API Error: Invalid API key\n> ", false).verdict,
            ScreenVerdict::Failed(Some(_))
        ));

        let mut tail = PlainScreenTail::new();
        tail.push_bytes(b"spinner\x1b[2");
        tail.push_bytes(b"KReady\r\n");
        assert_eq!(tail.tail(5), "Ready");
    }
}
