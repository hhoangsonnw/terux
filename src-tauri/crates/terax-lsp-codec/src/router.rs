//! Fast JSON-RPC routing and filtering for LSP sessions.
//!
//! Server-to-client requests and high-volume notifications ignored by the UI
//! (`$/progress`, `window/logMessage`, closed-URI `textDocument/publishDiagnostics`)
//! are handled natively on the reader thread instead of crossing Tauri IPC and
//! parsing JSON on the main UI thread.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::sync::Mutex;

use memchr::{memchr2, memmem};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteAction {
    Forward,
    Drop,
    Reply(String),
}

#[derive(Default)]
pub struct LspRouter {
    open_uris: Mutex<HashSet<String>>,
}

#[derive(Debug)]
enum RpcId {
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
}

impl RpcId {
    fn write_json(&self, out: &mut String) {
        match self {
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::UInt(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Float(n) => {
                if let Ok(encoded) = serde_json::to_string(n) {
                    out.push_str(&encoded);
                } else {
                    out.push_str("null");
                }
            }
            Self::Str(s) => {
                if let Ok(encoded) = serde_json::to_string(s) {
                    out.push_str(&encoded);
                } else {
                    out.push_str("\"\"");
                }
            }
        }
    }
}

struct MaybeRpcId(Option<RpcId>);

impl<'de> Deserialize<'de> for MaybeRpcId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = MaybeRpcId;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON-RPC request id or any ignored JSON value")
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(Some(RpcId::Int(v))))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(Some(RpcId::UInt(v))))
            }

            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(Some(RpcId::Float(v))))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(Some(RpcId::Str(v.to_owned()))))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(Some(RpcId::Str(v))))
            }

            fn visit_bool<E>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(None))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeRpcId(None))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MaybeRpcId(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MaybeRpcId(None))
            }
        }
        deserializer.deserialize_any(IdVisitor)
    }
}

struct MaybeStr<'a>(Option<Cow<'a, str>>);

impl<'de: 'a, 'a> Deserialize<'de> for MaybeStr<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrVisitor;
        impl<'de> Visitor<'de> for StrVisitor {
            type Value = MaybeStr<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("string or any ignored JSON value")
            }

            fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Borrowed(v))))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Owned(v.to_owned()))))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Owned(v))))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeStr(None))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MaybeStr(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MaybeStr(None))
            }
        }
        deserializer.deserialize_any(StrVisitor)
    }
}

struct MaybeSeqLen(Option<usize>);

impl<'de> Deserialize<'de> for MaybeSeqLen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SeqLenVisitor;
        impl<'de> Visitor<'de> for SeqLenVisitor {
            type Value = MaybeSeqLen;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("array or any ignored JSON value")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(MaybeSeqLen(Some(count)))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeSeqLen(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MaybeSeqLen(None))
            }
        }
        deserializer.deserialize_any(SeqLenVisitor)
    }
}

#[derive(Default)]
struct EnvelopeParams<'a> {
    uri: Option<Cow<'a, str>>,
    items: Option<usize>,
}

impl<'de: 'a, 'a> Deserialize<'de> for EnvelopeParams<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ParamsVisitor;
        impl<'de> Visitor<'de> for ParamsVisitor {
            type Value = EnvelopeParams<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("LSP params object or any ignored JSON value")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut params = EnvelopeParams::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "uri" => params.uri = map.next_value::<MaybeStr<'de>>()?.0,
                        "items" => params.items = map.next_value::<MaybeSeqLen>()?.0,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(params)
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(EnvelopeParams::default())
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(EnvelopeParams::default())
            }
        }
        deserializer.deserialize_any(ParamsVisitor)
    }
}

#[derive(Default)]
struct IncomingEnvelope<'a> {
    is_object: bool,
    jsonrpc: Option<Cow<'a, str>>,
    id: Option<RpcId>,
    method: Option<Cow<'a, str>>,
    params: EnvelopeParams<'a>,
}

impl<'de: 'a, 'a> Deserialize<'de> for IncomingEnvelope<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EnvelopeVisitor;
        impl<'de> Visitor<'de> for EnvelopeVisitor {
            type Value = IncomingEnvelope<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON-RPC message object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut env = IncomingEnvelope {
                    is_object: true,
                    ..IncomingEnvelope::default()
                };
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "jsonrpc" => env.jsonrpc = map.next_value::<MaybeStr<'de>>()?.0,
                        "id" => env.id = map.next_value::<MaybeRpcId>()?.0,
                        "method" => env.method = map.next_value::<MaybeStr<'de>>()?.0,
                        "params" => env.params = map.next_value::<EnvelopeParams<'de>>()?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(env)
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(IncomingEnvelope::default())
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(IncomingEnvelope::default())
            }
        }
        deserializer.deserialize_any(EnvelopeVisitor)
    }
}

#[derive(Default)]
struct OutboundDocEvent<'a> {
    method: Option<Cow<'a, str>>,
    uri: Option<Cow<'a, str>>,
}

struct OutboundParams<'a>(Option<Cow<'a, str>>);

impl<'de: 'a, 'a> Deserialize<'de> for OutboundParams<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ParamsVisitor;
        impl<'de> Visitor<'de> for ParamsVisitor {
            type Value = OutboundParams<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("textDocument params object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut uri = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key.as_ref() == "textDocument" {
                        uri = map.next_value::<TextDocUri<'de>>()?.0;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(OutboundParams(uri))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OutboundParams(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OutboundParams(None))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OutboundParams(None))
            }
        }
        deserializer.deserialize_any(ParamsVisitor)
    }
}

struct TextDocUri<'a>(Option<Cow<'a, str>>);

impl<'de: 'a, 'a> Deserialize<'de> for TextDocUri<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DocVisitor;
        impl<'de> Visitor<'de> for DocVisitor {
            type Value = TextDocUri<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("textDocument object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut uri = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key.as_ref() == "uri" {
                        uri = map.next_value::<MaybeStr<'de>>()?.0;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(TextDocUri(uri))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(TextDocUri(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(TextDocUri(None))
            }
        }
        deserializer.deserialize_any(DocVisitor)
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for OutboundDocEvent<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EventVisitor;
        impl<'de> Visitor<'de> for EventVisitor {
            type Value = OutboundDocEvent<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("outbound LSP message")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut event = OutboundDocEvent::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "method" => event.method = map.next_value::<MaybeStr<'de>>()?.0,
                        "params" => event.uri = map.next_value::<OutboundParams<'de>>()?.0,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(event)
            }
        }
        deserializer.deserialize_map(EventVisitor)
    }
}

fn build_server_reply(id: &RpcId, method: &str, params: &EnvelopeParams<'_>) -> String {
    let mut out = String::with_capacity(64);
    out.push_str("{\"jsonrpc\":\"2.0\",\"id\":");
    id.write_json(&mut out);
    match method {
        "workspace/configuration" => {
            let count = params.items.unwrap_or(0);
            out.push_str(",\"result\":[");
            for i in 0..count {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("null");
            }
            out.push_str("]}");
        }
        "window/workDoneProgress/create"
        | "client/registerCapability"
        | "client/unregisterCapability"
        | "window/showMessageRequest"
        | "workspace/workspaceFolders" => {
            out.push_str(",\"result\":null}");
        }
        _ => {
            out.push_str(",\"error\":{\"code\":-32601,\"message\":");
            let msg = format!("unhandled method {method}");
            if let Ok(encoded) = serde_json::to_string(&msg) {
                out.push_str(&encoded);
            } else {
                out.push_str("\"unhandled method\"");
            }
            out.push_str("}}");
        }
    }
    out
}

const MAX_FAST_SCAN_DEPTH: usize = 128;

#[inline]
fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while matches!(bytes.get(*pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        *pos += 1;
    }
}

/// Scans an unescaped JSON string starting cleanly at `pos` (`"..."`) without control chars.
fn scan_plain_string<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    *pos += 1;
    let start = *pos;
    let rel_end = memchr2(b'"', b'\\', &bytes[start..])?;
    let end = start + rel_end;
    if bytes[end] == b'\\' {
        return None;
    }
    if bytes[start..end].iter().any(|&b| b < 0x20) {
        return None;
    }
    let s = std::str::from_utf8(&bytes[start..end]).ok()?;
    *pos = end + 1;
    Some(s)
}

/// Scans any valid JSON string (supporting backslash escapes and forbidding unescaped control bytes).
fn scan_any_string(bytes: &[u8], pos: &mut usize) -> Option<()> {
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    *pos += 1;
    loop {
        let slice = bytes.get(*pos..)?;
        let rel = memchr2(b'"', b'\\', slice)?;
        if slice[..rel].iter().any(|&b| b < 0x20) {
            return None;
        }
        let hit = *pos + rel;
        if bytes[hit] == b'"' {
            *pos = hit + 1;
            return Some(());
        }
        // Skip escaped character (reject backslash at EOF).
        *pos = hit + 2;
        if *pos > bytes.len() {
            return None;
        }
    }
}

fn skip_json_value(bytes: &[u8], pos: &mut usize, depth: usize) -> Option<()> {
    if depth > MAX_FAST_SCAN_DEPTH {
        return None;
    }
    skip_ws(bytes, pos);
    match bytes.get(*pos)? {
        b'"' => scan_any_string(bytes, pos),
        b'{' => {
            *pos += 1;
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Some(());
            }
            loop {
                scan_any_string(bytes, pos)?;
                skip_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b':') {
                    return None;
                }
                *pos += 1;
                skip_json_value(bytes, pos, depth + 1)?;
                skip_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => {
                        *pos += 1;
                        skip_ws(bytes, pos);
                    }
                    Some(b'}') => {
                        *pos += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        b'[' => {
            *pos += 1;
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b']') {
                *pos += 1;
                return Some(());
            }
            loop {
                skip_json_value(bytes, pos, depth + 1)?;
                skip_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => {
                        *pos += 1;
                    }
                    Some(b']') => {
                        *pos += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        b't' => {
            if bytes.get(*pos..*pos + 4) == Some(b"true") {
                *pos += 4;
                Some(())
            } else {
                None
            }
        }
        b'f' => {
            if bytes.get(*pos..*pos + 5) == Some(b"false") {
                *pos += 5;
                Some(())
            } else {
                None
            }
        }
        b'n' => {
            if bytes.get(*pos..*pos + 4) == Some(b"null") {
                *pos += 4;
                Some(())
            } else {
                None
            }
        }
        b'-' | b'0'..=b'9' => {
            if bytes[*pos] == b'-' {
                *pos += 1;
            }
            let digit_start = *pos;
            while matches!(
                bytes.get(*pos),
                Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            ) {
                *pos += 1;
            }
            if *pos == digit_start {
                return None;
            }
            Some(())
        }
        _ => None,
    }
}

struct FastScan<'a> {
    method: Option<&'a str>,
    params_uri: Option<&'a str>,
    params_ambiguous: bool,
}

fn scan_top_level_fast(bytes: &[u8]) -> Option<FastScan<'_>> {
    let mut pos = 0;
    skip_ws(bytes, &mut pos);
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    pos += 1;
    skip_ws(bytes, &mut pos);

    let mut result = FastScan {
        method: None,
        params_uri: None,
        params_ambiguous: false,
    };

    if bytes.get(pos) != Some(&b'}') {
        loop {
            let key = scan_plain_string(bytes, &mut pos)?;
            if key == "id" {
                return None;
            }
            skip_ws(bytes, &mut pos);
            if bytes.get(pos) != Some(&b':') {
                return None;
            }
            pos += 1;
            skip_ws(bytes, &mut pos);
            match key {
                "method" => {
                    result.method = Some(scan_plain_string(bytes, &mut pos)?);
                }
                "params" if bytes.get(pos) == Some(&b'{') => {
                    pos += 1;
                    skip_ws(bytes, &mut pos);
                    if bytes.get(pos) != Some(&b'}') {
                        loop {
                            let pkey = scan_plain_string(bytes, &mut pos)?;
                            skip_ws(bytes, &mut pos);
                            if bytes.get(pos) != Some(&b':') {
                                return None;
                            }
                            pos += 1;
                            skip_ws(bytes, &mut pos);
                            if pkey == "uri" {
                                if let Some(uri) = scan_plain_string(bytes, &mut pos) {
                                    result.params_uri = Some(uri);
                                } else {
                                    result.params_ambiguous = true;
                                    skip_json_value(bytes, &mut pos, 2)?;
                                }
                            } else {
                                skip_json_value(bytes, &mut pos, 2)?;
                            }
                            skip_ws(bytes, &mut pos);
                            match bytes.get(pos) {
                                Some(b',') => {
                                    pos += 1;
                                    skip_ws(bytes, &mut pos);
                                }
                                Some(b'}') => break,
                                _ => return None,
                            }
                        }
                    }
                    pos += 1;
                }
                _ => {
                    skip_json_value(bytes, &mut pos, 1)?;
                }
            }
            skip_ws(bytes, &mut pos);
            match bytes.get(pos) {
                Some(b',') => {
                    pos += 1;
                    skip_ws(bytes, &mut pos);
                }
                Some(b'}') => break,
                _ => return None,
            }
        }
    }
    pos += 1;
    skip_ws(bytes, &mut pos);
    if pos != bytes.len() {
        return None;
    }
    Some(result)
}

impl LspRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tracks document open/close lifecycle so `publishDiagnostics` for closed
    /// files can be dropped without parsing diagnostics arrays on the UI thread.
    pub fn observe_outbound(&self, payload: &str) {
        let bytes = payload.as_bytes();
        if memmem::find(bytes, b"textDocument/did").is_none()
            && memmem::find(bytes, b"\\/").is_none()
            && memmem::find(bytes, b"\\u").is_none()
        {
            return;
        }
        let Ok(event) = serde_json::from_str::<OutboundDocEvent<'_>>(payload) else {
            return;
        };
        let (Some(method), Some(uri)) = (event.method, event.uri) else {
            return;
        };
        match method.as_ref() {
            "textDocument/didOpen" => {
                self.open_uris.lock().unwrap().insert(uri.into_owned());
            }
            "textDocument/didClose" => {
                self.open_uris.lock().unwrap().remove(uri.as_ref());
            }
            _ => {}
        }
    }

    pub fn route_incoming(&self, raw: &str) -> RouteAction {
        let bytes = raw.as_bytes();
        // Responses carry no "method" field; skip JSON parsing and locks entirely
        // unless a unicode escape could disguise the key.
        if memmem::find(bytes, b"\"method\"").is_none() && memmem::find(bytes, b"\\u").is_none() {
            return RouteAction::Forward;
        }

        if let Some(scan) = scan_top_level_fast(bytes) {
            match scan.method {
                None => return RouteAction::Forward,
                Some("textDocument/publishDiagnostics") => {
                    if !scan.params_ambiguous {
                        if let Some(uri) = scan.params_uri {
                            let is_open = self.open_uris.lock().unwrap().contains(uri);
                            return if is_open {
                                RouteAction::Forward
                            } else {
                                RouteAction::Drop
                            };
                        }
                        return RouteAction::Forward;
                    }
                }
                Some(_) => return RouteAction::Drop,
            }
        }

        self.route_incoming_serde(raw)
    }

    fn route_incoming_serde(&self, raw: &str) -> RouteAction {
        let Ok(env) = serde_json::from_str::<IncomingEnvelope<'_>>(raw) else {
            return RouteAction::Forward;
        };
        if !env.is_object {
            return RouteAction::Forward;
        }
        let Some(method) = env.method else {
            return RouteAction::Forward;
        };
        if let Some(id) = env.id {
            if env.jsonrpc.as_deref() == Some("2.0") {
                return RouteAction::Reply(build_server_reply(&id, method.as_ref(), &env.params));
            }
            return RouteAction::Forward;
        }

        // Pure notification: only open-document publishDiagnostics reaches the editor.
        if method.as_ref() == "textDocument/publishDiagnostics" {
            let Some(uri) = env.params.uri else {
                return RouteAction::Forward;
            };
            let is_open = self.open_uris.lock().unwrap().contains(uri.as_ref());
            return if is_open {
                RouteAction::Forward
            } else {
                RouteAction::Drop
            };
        }

        RouteAction::Drop
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn reply_json(router: &LspRouter, raw: &str) -> Value {
        match router.route_incoming(raw) {
            RouteAction::Reply(s) => serde_json::from_str(&s).expect("valid json reply"),
            other => panic!("expected Reply, got {other:?}"),
        }
    }

    #[test]
    fn answers_workspace_configuration_matching_js_channel_transport() {
        let router = LspRouter::new();
        assert_eq!(
            reply_json(
                &router,
                r#"{"jsonrpc":"2.0","id":0,"method":"workspace/configuration","params":{"items":[{"section":"rust-analyzer"},{"section":"check"}]}}"#
            ),
            serde_json::json!({"jsonrpc":"2.0","id":0,"result":[null,null]})
        );
        assert_eq!(
            reply_json(
                &router,
                r#"{"jsonrpc":"2.0","id":7,"method":"workspace/configuration","params":{"items":[]}}"#
            ),
            serde_json::json!({"jsonrpc":"2.0","id":7,"result":[]})
        );
        assert_eq!(
            reply_json(
                &router,
                r#"{"jsonrpc":"2.0","id":"req-1","method":"workspace/configuration"}"#
            ),
            serde_json::json!({"jsonrpc":"2.0","id":"req-1","result":[]})
        );
        assert_eq!(
            reply_json(
                &router,
                r#"{"jsonrpc":"2.0","id":-5,"method":"workspace/configuration","params":{"items":"bad"}}"#
            ),
            serde_json::json!({"jsonrpc":"2.0","id":-5,"result":[]})
        );
    }

    #[test]
    fn answers_all_known_null_server_requests_and_rejects_unknown() {
        let router = LspRouter::new();
        for method in [
            "window/workDoneProgress/create",
            "client/registerCapability",
            "client/unregisterCapability",
            "window/showMessageRequest",
            "workspace/workspaceFolders",
        ] {
            let msg = format!(
                r#"{{"jsonrpc":"2.0","id":11,"method":"{method}","params":{{"token":"x"}}}}"#
            );
            assert_eq!(
                reply_json(&router, &msg),
                serde_json::json!({"jsonrpc":"2.0","id":11,"result":null})
            );
        }

        assert_eq!(
            reply_json(
                &router,
                r#"{"jsonrpc":"2.0","id":"unknown-1","method":"custom/\"quote\"\nmethod","params":null}"#
            ),
            serde_json::json!({
                "jsonrpc":"2.0",
                "id":"unknown-1",
                "error":{"code":-32601,"message":"unhandled method custom/\"quote\"\nmethod"}
            })
        );
    }

    #[test]
    fn null_id_and_non_20_requests_are_not_treated_as_server_requests() {
        let router = LspRouter::new();
        assert_eq!(
            router
                .route_incoming(r#"{"jsonrpc":"2.0","id":null,"method":"$/progress","params":{}}"#),
            RouteAction::Drop
        );
        assert_eq!(
            router.route_incoming(
                r#"{"jsonrpc":"1.0","id":1,"method":"workspace/configuration","params":{"items":[]}}"#
            ),
            RouteAction::Forward
        );
    }

    #[test]
    fn drops_unused_notifications_and_gates_diagnostics_by_open_uri() {
        let router = LspRouter::new();
        for msg in [
            r#"{"jsonrpc":"2.0","method":"$/progress","params":{"token":1,"value":{"kind":"report","percentage":50}}}"#,
            r#"{"jsonrpc":"2.0","method":"window/logMessage","params":{"type":3,"message":"indexing"}}"#,
            r#"{"jsonrpc":"2.0","method":"telemetry/event","params":[1,2,3]}"#,
            r#"{"jsonrpc":"2.0","method":"experimental/serverStatus","params":{"health":"ok"}}"#,
            r#"{"jsonrpc":"2.0","method":"$/logTrace","params":null}"#,
        ] {
            assert_eq!(router.route_incoming(msg), RouteAction::Drop);
        }

        let diag_a = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///proj/a.rs","diagnostics":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}},"message":"err"}]}}"#;
        let diag_b = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///proj/b.rs","diagnostics":[]}}"#;

        assert_eq!(router.route_incoming(diag_a), RouteAction::Drop);
        assert_eq!(router.route_incoming(diag_b), RouteAction::Drop);

        router.observe_outbound(
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///proj/a.rs","languageId":"rust","version":0,"text":"fn main() {}"}}}"#,
        );
        assert_eq!(router.route_incoming(diag_a), RouteAction::Forward);
        assert_eq!(router.route_incoming(diag_b), RouteAction::Drop);

        router.observe_outbound(
            r#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///proj/a.rs"}}}"#,
        );
        assert_eq!(router.route_incoming(diag_a), RouteAction::Drop);

        // Missing uri fails open.
        assert_eq!(
            router.route_incoming(
                r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{}}"#
            ),
            RouteAction::Forward
        );
    }

    #[test]
    fn forwards_responses_including_docs_mentioning_method_and_malformed_json() {
        let router = LspRouter::new();
        assert_eq!(
            router.route_incoming(r#"{"jsonrpc":"2.0","id":1,"result":{"contents":"hello"}}"#),
            RouteAction::Forward
        );
        assert_eq!(
            router.route_incoming(
                r#"{"jsonrpc":"2.0","id":2,"result":{"contents":"example JSON: {\"method\":\"foo\"}"}}"#
            ),
            RouteAction::Forward
        );
        assert_eq!(router.route_incoming("{not-json"), RouteAction::Forward);
        assert_eq!(router.route_incoming("[1,2,3]"), RouteAction::Forward);
    }

    #[test]
    fn fast_path_falls_back_accurately_for_reordered_escaped_and_id_diagnostics() {
        let router = LspRouter::new();
        router.observe_outbound(
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///proj/a.rs","languageId":"rust","version":0,"text":""}}}"#,
        );

        // Diagnostics before params.uri with nested relatedInformation uri pointing elsewhere.
        let reordered_open = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"diagnostics":[{"relatedInformation":[{"location":{"uri":"file:///proj/closed.rs"}}]}],"uri":"file:///proj/a.rs"}}"#;
        assert_eq!(router.route_incoming(reordered_open), RouteAction::Forward);

        let reordered_closed = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"diagnostics":[{"relatedInformation":[{"location":{"uri":"file:///proj/a.rs"}}]}],"uri":"file:///proj/closed.rs"}}"#;
        assert_eq!(router.route_incoming(reordered_closed), RouteAction::Drop);

        // Escaped character inside uri triggers serde fallback and decodes accurately.
        let escaped_open = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///proj\u002fa.rs","diagnostics":[]}}"#;
        assert_eq!(router.route_incoming(escaped_open), RouteAction::Forward);

        // Diagnostic message mentioning `"id"` falls back safely without misclassifying.
        let diag_with_id_text = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///proj/a.rs","diagnostics":[{"message":"missing \"id\" field"}]}}"#;
        assert_eq!(
            router.route_incoming(diag_with_id_text),
            RouteAction::Forward
        );

        // Nested `"method"` inside params before top-level `"method"`.
        let nested_method_first = r#"{"jsonrpc":"2.0","params":{"uri":"file:///proj/a.rs","diagnostics":[{"message":"err","data":{"method":"GET"}}]},"method":"textDocument/publishDiagnostics"}"#;
        assert_eq!(
            router.route_incoming(nested_method_first),
            RouteAction::Forward
        );

        // Sibling `"meta":{"uri":...}` before `"params":{"uri":...}`.
        let meta_uri_first = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","meta":{"uri":"file:///proj/closed.rs"},"params":{"uri":"file:///proj/a.rs","diagnostics":[]}}"#;
        assert_eq!(router.route_incoming(meta_uri_first), RouteAction::Forward);

        // Escaped `id` key (`\u0069d`) after `uri` must still reply as server request.
        let escaped_id_after = r#"{"jsonrpc":"2.0","method":"workspace/workDone","params":{"uri":"file:///proj/a.rs"},"\u0069d":99}"#;
        assert_eq!(
            reply_json(&router, escaped_id_after),
            serde_json::json!({"jsonrpc":"2.0","id":99,"error":{"code":-32601,"message":"unhandled method workspace/workDone"}})
        );

        // Malformed JSON containing `"method"` fails open to Forward.
        assert_eq!(
            router.route_incoming(r#"{"method":"foo" BROKEN}"#),
            RouteAction::Forward
        );

        // Outbound RFC 8259 slash-escaped didOpen/didClose works identically.
        router.observe_outbound(
            r#"{"jsonrpc":"2.0","method":"textDocument\/didOpen","params":{"textDocument":{"uri":"file:///proj/escaped.rs","text":""}}}"#,
        );
        assert_eq!(
            router.route_incoming(
                r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///proj/escaped.rs","diagnostics":[]}}"#
            ),
            RouteAction::Forward
        );
    }
}
