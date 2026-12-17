use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

use terax_lsp_codec::{encode_frame, FrameDecoder, LspRouter, RouteAction};

const MAX_CONTENT_LEN: usize = 64 * 1024 * 1024;
const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";

struct LegacyDecoder {
    buf: Vec<u8>,
    header_done: bool,
    scan_from: usize,
    body_len: usize,
}

impl Default for LegacyDecoder {
    fn default() -> Self {
        Self {
            buf: Vec::with_capacity(8 * 1024),
            header_done: false,
            scan_from: 0,
            body_len: 0,
        }
    }
}

impl LegacyDecoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if !self.header_done {
                if let Some(pos) = self
                    .buf
                    .get(self.scan_from..)
                    .and_then(|s| s.windows(4).position(|w| w == HEADER_TERMINATOR))
                    .map(|p| self.scan_from + p)
                {
                    let headers = std::str::from_utf8(&self.buf[..pos]).unwrap();
                    let mut len = 0usize;
                    for line in headers.split('\n') {
                        let line = line.trim_end_matches('\r');
                        if let Some((name, val)) = line.split_once(':') {
                            if name.trim().eq_ignore_ascii_case("content-length") {
                                len = val.trim().parse().unwrap();
                                break;
                            }
                        }
                    }
                    assert!(len <= MAX_CONTENT_LEN);
                    self.buf.drain(..pos + 4);
                    self.header_done = true;
                    self.body_len = len;
                } else {
                    self.scan_from = self.buf.len().saturating_sub(3);
                    return out;
                }
            } else {
                if self.buf.len() < self.body_len {
                    return out;
                }
                let rest = self.buf.split_off(self.body_len);
                let payload = std::mem::replace(&mut self.buf, rest);
                out.push(String::from_utf8(payload).unwrap());
                self.header_done = false;
                self.scan_from = 0;
            }
        }
    }
}

fn build_diagnostic_payload(uri: &str, count: usize) -> String {
    let mut s = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":"{uri}","diagnostics":["#
    );
    for i in 0..count {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            r#"{{"range":{{"start":{{"line":{},"character":2}},"end":{{"line":{},"character":14}}}},"severity":2,"code":"unused_variable","source":"rustc","message":"unused variable `item_{i}`: help consider prefixing with `_`"}}"#,
            i + 1,
            i + 1
        );
    }
    s.push_str("]}}");
    s
}

fn build_burst_stream() -> Vec<u8> {
    let mut wire = Vec::with_capacity(1024 * 1024);

    // 1200 $/progress notifications
    for i in 0..1200 {
        let p = format!(
            r#"{{"jsonrpc":"2.0","method":"$/progress","params":{{"token":"rustAnalyzer/Indexing","value":{{"kind":"report","message":"crate_{}/src/lib.rs","percentage":{}}}}}}}"#,
            i % 40,
            i % 100
        );
        wire.extend(encode_frame(&p));
    }

    // 300 window/logMessage notifications
    for i in 0..300 {
        let p = format!(
            r#"{{"jsonrpc":"2.0","method":"window/logMessage","params":{{"type":4,"message":"[INFO worker-{}] finished AST lowering and trait resolution in {} ms"}}}}"#,
            i % 8,
            (i % 25) + 1
        );
        wire.extend(encode_frame(&p));
    }

    // 350 closed-URI 2 KB publishDiagnostics
    let closed_diags =
        build_diagnostic_payload("file:///workspace/src/generated/mod_closed.rs", 10);
    for _ in 0..350 {
        wire.extend(encode_frame(&closed_diags));
    }

    // 40 server-to-client requests
    for i in 0..40 {
        let p = if i % 2 == 0 {
            format!(
                r#"{{"jsonrpc":"2.0","id":{i},"method":"workspace/configuration","params":{{"items":[{{"section":"rust-analyzer"}},{{"section":"files"}}]}}}}"#
            )
        } else {
            format!(
                r#"{{"jsonrpc":"2.0","id":{i},"method":"window/workDoneProgress/create","params":{{"token":"tok-{i}"}}}}"#
            )
        };
        wire.extend(encode_frame(&p));
    }

    // 80 open-URI 2 KB publishDiagnostics
    let open_diags = build_diagnostic_payload("file:///workspace/src/main.rs", 10);
    for _ in 0..80 {
        wire.extend(encode_frame(&open_diags));
    }

    // 30 JSON-RPC responses
    for i in 0..30 {
        let p = format!(
            r#"{{"jsonrpc":"2.0","id":{i},"result":{{"contents":{{"kind":"markdown","value":"fn handle_request(id: u64) -> Result<(), Error> // returns response"}}}}}}"#
        );
        wire.extend(encode_frame(&p));
    }

    wire
}

fn main() {
    let wire = build_burst_stream();
    let chunk_size = 32 * 1024;
    let open_msg = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///workspace/src/main.rs","languageId":"rust","version":0,"text":"fn main() {}"}}}"#;

    let iterations = 50;

    // 1. Legacy drain+split_off framing vs zero-shift cursor decode_each
    let t0 = Instant::now();
    let mut legacy_frames = 0usize;
    let mut legacy_bytes = 0usize;
    for _ in 0..iterations {
        let mut dec = LegacyDecoder::default();
        for chunk in wire.chunks(chunk_size) {
            for msg in dec.push(chunk) {
                legacy_frames += 1;
                legacy_bytes += msg.len();
                black_box(msg.into_bytes());
            }
        }
    }
    let legacy_ms = t0.elapsed().as_secs_f64() * 1000.0 / iterations as f64;

    let t1 = Instant::now();
    let mut cursor_frames = 0usize;
    for _ in 0..iterations {
        let mut dec = FrameDecoder::default();
        for chunk in wire.chunks(chunk_size) {
            dec.decode_each(chunk, |msg| {
                cursor_frames += 1;
                black_box(msg.len());
                true
            })
            .unwrap();
        }
    }
    let cursor_ms = t1.elapsed().as_secs_f64() * 1000.0 / iterations as f64;

    // 2. End-to-end unfiltered forwarding vs FrameDecoder::decode_each + LspRouter
    let t2 = Instant::now();
    let mut forwarded_frames = 0usize;
    let mut forwarded_bytes = 0usize;
    let mut dropped_frames = 0usize;
    let mut replied_frames = 0usize;
    for iter in 0..iterations {
        let mut dec = FrameDecoder::default();
        let router = LspRouter::new();
        router.observe_outbound(open_msg);
        for chunk in wire.chunks(chunk_size) {
            dec.decode_each(chunk, |msg| {
                match router.route_incoming(msg) {
                    RouteAction::Forward => {
                        if iter == 0 {
                            forwarded_frames += 1;
                            forwarded_bytes += msg.len();
                        }
                        black_box(msg.as_bytes().to_vec());
                    }
                    RouteAction::Drop => {
                        if iter == 0 {
                            dropped_frames += 1;
                        }
                    }
                    RouteAction::Reply(reply) => {
                        if iter == 0 {
                            replied_frames += 1;
                        }
                        black_box(reply);
                    }
                }
                true
            })
            .unwrap();
        }
    }
    let routed_ms = t2.elapsed().as_secs_f64() * 1000.0 / iterations as f64;

    let total_frames = legacy_frames / iterations;
    let total_bytes = legacy_bytes / iterations;
    let wire_mb = wire.len() as f64 / (1024.0 * 1024.0);

    println!(
        "=== Terax LSP Burst Benchmark (2,000 frames, {:.2} MiB wire) ===",
        wire_mb
    );
    println!(
        "1. Legacy framing + forward all : {:>6.3} ms/burst  ({:.1} MiB/s)",
        legacy_ms,
        wire_mb / (legacy_ms / 1000.0)
    );
    println!(
        "2. Cursor+memmem decode_each    : {:>6.3} ms/burst  ({:.1} MiB/s, {:.2}x vs legacy)",
        cursor_ms,
        wire_mb / (cursor_ms / 1000.0),
        legacy_ms / cursor_ms
    );
    println!(
        "3. decode_each + LspRouter      : {:>6.3} ms/burst  ({:.2}x vs unfiltered legacy)",
        routed_ms,
        legacy_ms / routed_ms
    );
    println!(
        "   IPC forwarded: {}/{} frames ({:.1} KiB / {:.1} KiB, {:.1}x smaller), dropped: {}, native replies: {}",
        forwarded_frames,
        total_frames,
        forwarded_bytes as f64 / 1024.0,
        total_bytes as f64 / 1024.0,
        total_bytes as f64 / forwarded_bytes.max(1) as f64,
        dropped_frames,
        replied_frames
    );
    let _ = cursor_frames;
}
