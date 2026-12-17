//! Incremental Content-Length framing codec for the LSP base protocol.

use std::fmt;

use memchr::memmem;

// Cap so a misbehaving server can't make us buffer unbounded data.
pub const MAX_CONTENT_LEN: usize = 64 * 1024 * 1024;
pub const MAX_HEADER_LEN: usize = 64 * 1024;
const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";
const COMPACT_THRESHOLD: usize = 4096;
const MAX_IDLE_BUF_CAP: usize = 256 * 1024;
const RETAINED_BUF_CAP: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum FramingError {
    MissingContentLength,
    InvalidContentLength(String),
    HeaderTooLarge(usize),
    ContentTooLarge(usize),
    InvalidUtf8,
}

impl fmt::Display for FramingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingContentLength => write!(f, "lsp frame missing Content-Length header"),
            Self::InvalidContentLength(v) => write!(f, "lsp frame invalid Content-Length: {v}"),
            Self::HeaderTooLarge(n) => {
                write!(f, "lsp frame header {n} exceeds cap {MAX_HEADER_LEN}")
            }
            Self::ContentTooLarge(n) => {
                write!(
                    f,
                    "lsp frame Content-Length {n} exceeds cap {MAX_CONTENT_LEN}"
                )
            }
            Self::InvalidUtf8 => write!(f, "lsp frame payload is not valid UTF-8"),
        }
    }
}

enum Phase {
    /// `scan_from` is relative to `FrameDecoder::head`.
    Headers {
        scan_from: usize,
    },
    Body {
        len: usize,
    },
}

pub struct FrameDecoder {
    buf: Vec<u8>,
    head: usize,
    phase: Phase,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self {
            buf: Vec::with_capacity(8 * 1024),
            head: 0,
            phase: Phase::Headers { scan_from: 0 },
        }
    }
}

impl FrameDecoder {
    /// Streams all complete UTF-8 frames in `bytes` through `on_frame` without
    /// allocating per-frame Strings or shifting unread buffer contents per message.
    /// Returning `false` from `on_frame` stops iteration early cleanly.
    ///
    /// After an error the decoder is poisoned; tear the session down.
    pub fn decode_each<F>(&mut self, bytes: &[u8], mut on_frame: F) -> Result<(), FramingError>
    where
        F: FnMut(&str) -> bool,
    {
        self.buf.extend_from_slice(bytes);
        loop {
            match self.phase {
                Phase::Headers { scan_from } => {
                    let unread = &self.buf[self.head..];
                    match find_terminator(unread, scan_from) {
                        Some(header_end) => {
                            if header_end > MAX_HEADER_LEN {
                                return Err(FramingError::HeaderTooLarge(header_end));
                            }
                            let len = parse_content_length(&unread[..header_end])?;
                            if len > MAX_CONTENT_LEN {
                                return Err(FramingError::ContentTooLarge(len));
                            }
                            self.head += header_end + HEADER_TERMINATOR.len();
                            self.phase = Phase::Body { len };
                        }
                        None => {
                            if unread.len() > MAX_HEADER_LEN {
                                return Err(FramingError::HeaderTooLarge(unread.len()));
                            }
                            // Terminator may straddle this chunk and the next.
                            self.phase = Phase::Headers {
                                scan_from: unread.len().saturating_sub(HEADER_TERMINATOR.len() - 1),
                            };
                            self.compact();
                            return Ok(());
                        }
                    }
                }
                Phase::Body { len } => {
                    let available = self.buf.len() - self.head;
                    if available < len {
                        self.compact();
                        return Ok(());
                    }
                    let body_start = self.head;
                    let body_end = body_start + len;
                    let text = std::str::from_utf8(&self.buf[body_start..body_end])
                        .map_err(|_| FramingError::InvalidUtf8)?;
                    let keep_going = on_frame(text);
                    self.head = body_end;
                    self.phase = Phase::Headers { scan_from: 0 };
                    if !keep_going {
                        self.compact();
                        return Ok(());
                    }
                }
            }
        }
    }

    /// After an error the decoder is poisoned; tear the session down.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, FramingError> {
        let mut out = Vec::new();
        self.decode_each(bytes, |msg| {
            out.push(msg.to_owned());
            true
        })?;
        Ok(out)
    }

    fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        if self.head >= self.buf.len() {
            self.buf.clear();
            self.head = 0;
            if self.buf.capacity() > MAX_IDLE_BUF_CAP {
                self.buf.shrink_to(RETAINED_BUF_CAP);
            }
            return;
        }
        let unread_len = self.buf.len() - self.head;
        if self.head >= COMPACT_THRESHOLD || self.head >= unread_len {
            self.buf.copy_within(self.head.., 0);
            self.buf.truncate(unread_len);
            self.head = 0;
        }
    }
}

pub fn encode_frame_into(payload: &str, out: &mut Vec<u8>) {
    out.clear();
    let mut digits = [0u8; 20];
    let len_bytes = format_usize(payload.len(), &mut digits);
    let prefix = b"Content-Length: ";
    let sep = HEADER_TERMINATOR;
    out.reserve(prefix.len() + len_bytes.len() + sep.len() + payload.len());
    out.extend_from_slice(prefix);
    out.extend_from_slice(len_bytes);
    out.extend_from_slice(sep);
    out.extend_from_slice(payload.as_bytes());
}

pub fn encode_frame(payload: &str) -> Vec<u8> {
    let mut out = Vec::new();
    encode_frame_into(payload, &mut out);
    out
}

fn format_usize(mut n: usize, buf: &mut [u8; 20]) -> &[u8] {
    if n == 0 {
        buf[19] = b'0';
        return &buf[19..];
    }
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    &buf[i..]
}

fn find_terminator(buf: &[u8], from: usize) -> Option<usize> {
    let slice = buf.get(from..)?;
    memmem::find(slice, HEADER_TERMINATOR).map(|p| from + p)
}

fn parse_content_length(headers: &[u8]) -> Result<usize, FramingError> {
    for line in headers.split(|&b| b == b'\n') {
        let line = std::str::from_utf8(line).map_err(|_| FramingError::MissingContentLength)?;
        let line = line.trim_end_matches('\r');
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            return value
                .parse::<usize>()
                .map_err(|_| FramingError::InvalidContentLength(value.to_string()));
        }
    }
    Err(FramingError::MissingContentLength)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(payload: &str) -> Vec<u8> {
        encode_frame(payload)
    }

    #[test]
    fn single_message_roundtrip() {
        let mut d = FrameDecoder::default();
        let msgs = d.push(&frame(r#"{"jsonrpc":"2.0"}"#)).unwrap();
        assert_eq!(msgs, vec![r#"{"jsonrpc":"2.0"}"#.to_string()]);
    }

    #[test]
    fn multiple_messages_in_one_chunk() {
        let mut d = FrameDecoder::default();
        let mut bytes = frame(r#"{"a":1}"#);
        bytes.extend(frame(r#"{"b":2}"#));
        let msgs = d.push(&bytes).unwrap();
        assert_eq!(
            msgs,
            vec![r#"{"a":1}"#.to_string(), r#"{"b":2}"#.to_string()]
        );
    }

    #[test]
    fn message_split_byte_by_byte() {
        let mut d = FrameDecoder::default();
        let bytes = frame(r#"{"jsonrpc":"2.0","id":1}"#);
        let mut got = Vec::new();
        for b in bytes {
            got.extend(d.push(&[b]).unwrap());
        }
        assert_eq!(got, vec![r#"{"jsonrpc":"2.0","id":1}"#.to_string()]);
    }

    #[test]
    fn terminator_straddles_chunks() {
        let mut d = FrameDecoder::default();
        let bytes = frame(r#"{"x":1}"#);
        let split = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 2;
        assert!(d.push(&bytes[..split]).unwrap().is_empty());
        assert_eq!(
            d.push(&bytes[split..]).unwrap(),
            vec![r#"{"x":1}"#.to_string()]
        );
    }

    #[test]
    fn extra_headers_are_tolerated() {
        let mut d = FrameDecoder::default();
        let payload = r#"{"ok":true}"#;
        let raw = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        );
        assert_eq!(d.push(raw.as_bytes()).unwrap(), vec![payload.to_string()]);
    }

    #[test]
    fn header_name_is_case_insensitive() {
        let mut d = FrameDecoder::default();
        let payload = r#"{}"#;
        let raw = format!("content-length: {}\r\n\r\n{}", payload.len(), payload);
        assert_eq!(d.push(raw.as_bytes()).unwrap(), vec![payload.to_string()]);
    }

    #[test]
    fn utf8_payload_with_multibyte_chars() {
        let mut d = FrameDecoder::default();
        let payload = r#"{"msg":"привет 世界"}"#;
        assert_eq!(d.push(&frame(payload)).unwrap(), vec![payload.to_string()]);
    }

    #[test]
    fn missing_content_length_errors() {
        let mut d = FrameDecoder::default();
        assert_eq!(
            d.push(b"Content-Type: text/json\r\n\r\n{}"),
            Err(FramingError::MissingContentLength)
        );
    }

    #[test]
    fn oversized_content_length_errors() {
        let mut d = FrameDecoder::default();
        let raw = format!("Content-Length: {}\r\n\r\n", MAX_CONTENT_LEN + 1);
        assert!(matches!(
            d.push(raw.as_bytes()),
            Err(FramingError::ContentTooLarge(_))
        ));
    }

    #[test]
    fn invalid_content_length_errors() {
        let mut d = FrameDecoder::default();
        assert!(matches!(
            d.push(b"Content-Length: abc\r\n\r\n"),
            Err(FramingError::InvalidContentLength(_))
        ));
    }

    #[test]
    fn invalid_utf8_payload_errors() {
        let mut d = FrameDecoder::default();
        let mut raw = b"Content-Length: 2\r\n\r\n".to_vec();
        raw.extend([0xFF, 0xFE]);
        assert_eq!(d.push(&raw), Err(FramingError::InvalidUtf8));
    }

    #[test]
    fn interleaved_partial_body_then_next_frame() {
        let mut d = FrameDecoder::default();
        let f1 = frame(r#"{"first":1}"#);
        let f2 = frame(r#"{"second":2}"#);
        let cut = f1.len() - 3;
        assert!(d.push(&f1[..cut]).unwrap().is_empty());
        let mut rest = f1[cut..].to_vec();
        rest.extend(&f2);
        assert_eq!(
            d.push(&rest).unwrap(),
            vec![r#"{"first":1}"#.to_string(), r#"{"second":2}"#.to_string()]
        );
    }

    #[test]
    fn encode_frame_emits_exact_wire_bytes() {
        let payload = r#"{"jsonrpc":"2.0"}"#;
        assert_eq!(
            encode_frame(payload),
            format!("Content-Length: {}\r\n\r\n{}", payload.len(), payload).into_bytes()
        );
        let empty = "";
        assert_eq!(encode_frame(empty), b"Content-Length: 0\r\n\r\n".to_vec());
    }

    #[test]
    fn lf_only_headers_do_not_terminate_a_frame() {
        let mut d = FrameDecoder::default();
        let raw = b"Content-Length: 2\n\n{\"a\":1}".to_vec();
        assert!(d.push(&raw).unwrap().is_empty());
    }

    #[test]
    fn short_body_waits_silently_for_the_announced_length() {
        let mut d = FrameDecoder::default();
        let full = frame(r#"{"abc":1}"#);
        let cut = full.len() - 3;
        assert!(d.push(&full[..cut]).unwrap().is_empty());
        assert_eq!(
            d.push(&full[cut..]).unwrap(),
            vec![r#"{"abc":1}"#.to_string()]
        );
    }

    #[test]
    fn decoder_stays_erroring_after_a_malformed_header_block() {
        let mut d = FrameDecoder::default();
        let bad = b"Content-Length: notanumber\r\n\r\n{}".to_vec();
        assert_eq!(
            d.push(&bad),
            Err(FramingError::InvalidContentLength("notanumber".into()))
        );
        assert_eq!(
            d.push(&bad),
            Err(FramingError::InvalidContentLength("notanumber".into()))
        );
    }

    #[test]
    fn decode_each_stops_cleanly_on_false_and_compacts_unread_tail() {
        let mut d = FrameDecoder::default();
        let mut bytes = frame(r#"{"a":1}"#);
        bytes.extend(frame(r#"{"b":2}"#));
        let mut seen = Vec::new();
        d.decode_each(&bytes, |msg| {
            seen.push(msg.to_owned());
            false
        })
        .unwrap();
        assert_eq!(seen, vec![r#"{"a":1}"#]);

        let more = d.push(&[]).unwrap();
        assert_eq!(more, vec![r#"{"b":2}"#]);
    }

    #[test]
    fn rejects_unterminated_headers_past_cap_and_shrinks_after_large_frame() {
        let mut d = FrameDecoder::default();
        let oversized_header = vec![b'X'; MAX_HEADER_LEN + 1];
        assert_eq!(
            d.push(&oversized_header),
            Err(FramingError::HeaderTooLarge(MAX_HEADER_LEN + 1))
        );

        let mut d2 = FrameDecoder::default();
        let big_payload = format!(r#"{{"pad":"{}"}}"#, "a".repeat(512 * 1024));
        let msgs = d2.push(&frame(&big_payload)).unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(d2.buf.capacity() <= RETAINED_BUF_CAP + 4096);
    }
}
