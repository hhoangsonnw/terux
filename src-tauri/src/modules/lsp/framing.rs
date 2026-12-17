//! Incremental Content-Length framing codec for the LSP base protocol.

#[allow(unused_imports)]
pub use terax_lsp_codec::framing::{encode_frame, encode_frame_into, FrameDecoder, FramingError};

#[cfg(test)]
mod tests {
    use super::*;
    use terax_lsp_codec::framing::MAX_CONTENT_LEN;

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
        assert_eq!(msgs, vec![r#"{"a":1}"#.to_string(), r#"{"b":2}"#.to_string()]);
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
        assert_eq!(d.push(&bytes[split..]).unwrap(), vec![r#"{"x":1}"#.to_string()]);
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
}
