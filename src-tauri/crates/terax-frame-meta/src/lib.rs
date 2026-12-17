use std::fmt;

use serde::Serialize;

pub const BINARY_META_MAGIC: [u8; 4] = *b"TMD\x01";
pub const HEADER_BYTES: usize = 48;
pub const MAX_MODES: usize = 256;
pub const MAX_MARKERS: usize = 4096;
pub const MAX_SEARCH_MATCHES: usize = 8192;
pub const MAX_EVENTS: usize = 256;

const FLAG_HAS_SELECTION: u8 = 1 << 0;
const FLAG_SELECTION_RECTANGULAR: u8 = 1 << 1;
const FLAG_SEARCH_ACTIVE: u8 = 1 << 2;
const FLAG_SEARCH_PENDING: u8 = 1 << 3;
const FLAG_SEARCH_COMPLETE: u8 = 1 << 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSelection {
    pub anchor_line: u32,
    pub anchor_column: u16,
    pub focus_line: u32,
    pub focus_column: u16,
    pub rectangular: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMarker {
    pub id: u32,
    pub line: u32,
    pub column: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSearchStatus {
    pub active: bool,
    pub pending: bool,
    pub complete: bool,
    pub generation: u32,
    pub total_matches: u32,
    pub selected_index: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSearchMatch {
    pub row: u16,
    pub start_column: u16,
    pub end_column: u16,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameEvent {
    ScreenCleared,
    Bell,
    Title(String),
    Pwd(String),
    PromptContinuation {
        marker: Option<u32>,
    },
    PromptStart {
        marker: Option<u32>,
    },
    PromptEnd {
        block_input: bool,
        marker: Option<u32>,
    },
    EndOfInput {
        command: String,
        marker: Option<u32>,
    },
    EndOfCommand {
        exit_code: Option<i32>,
        marker: Option<u32>,
    },
    Overflow {
        dropped: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameMetadata {
    pub modes: Vec<u16>,
    pub ansi_modes: Vec<u16>,
    pub kitty_flags: u8,
    pub offset: u32,
    pub history: u32,
    pub origin: u32,
    pub cursor_line: u32,
    pub cursor_column: u16,
    pub markers: Vec<FrameMarker>,
    pub search: FrameSearchStatus,
    pub search_matches: Vec<FrameSearchMatch>,
    pub selection: Option<FrameSelection>,
    pub selection_seq: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedMetadata {
    pub metadata: FrameMetadata,
    pub event_start: u64,
    pub events: Vec<FrameEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaError {
    TooLarge,
    InvalidHeader,
    Truncated,
    InvalidUtf8,
    UnknownEventTag(u8),
    TrailingBytes,
    CountExceeded,
}

impl fmt::Display for MetaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("terminal frame metadata exceeds wire limit"),
            Self::InvalidHeader => f.write_str("invalid terminal frame metadata header"),
            Self::Truncated => f.write_str("truncated terminal frame metadata"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in terminal frame metadata"),
            Self::UnknownEventTag(tag) => write!(f, "unknown terminal event tag {tag}"),
            Self::TrailingBytes => f.write_str("trailing bytes in terminal frame metadata"),
            Self::CountExceeded => f.write_str("terminal frame metadata count exceeds limit"),
        }
    }
}

impl std::error::Error for MetaError {}

pub fn use_json_fallback_env(value: Option<&str>) -> bool {
    matches!(value, Some(v) if v.eq_ignore_ascii_case("json"))
}

pub fn encoded_len<'a>(
    meta: &FrameMetadata,
    events: impl Iterator<Item = &'a FrameEvent> + Clone,
) -> usize {
    let mut size = HEADER_BYTES;
    if meta.selection.is_some() {
        size += 12;
    }
    size += 2 + meta.modes.len() * 2;
    size += 2 + meta.ansi_modes.len() * 2;
    size += 2 + meta.markers.len() * 10;
    size += 2 + meta.search_matches.len() * 7;
    size += 2;
    for event in events {
        size += event_encoded_len(event);
    }
    size
}

fn event_encoded_len(event: &FrameEvent) -> usize {
    match event {
        FrameEvent::ScreenCleared | FrameEvent::Bell => 1,
        FrameEvent::Title(text) | FrameEvent::Pwd(text) => 1 + 4 + text.len(),
        FrameEvent::PromptContinuation { marker } | FrameEvent::PromptStart { marker } => {
            1 + 1 + if marker.is_some() { 4 } else { 0 }
        }
        FrameEvent::PromptEnd { marker, .. } => 1 + 1 + if marker.is_some() { 4 } else { 0 },
        FrameEvent::EndOfInput { command, marker } => {
            1 + 1 + if marker.is_some() { 4 } else { 0 } + 4 + command.len()
        }
        FrameEvent::EndOfCommand { exit_code, marker } => {
            1 + 1 + if exit_code.is_some() { 4 } else { 0 } + if marker.is_some() { 4 } else { 0 }
        }
        FrameEvent::Overflow { .. } => 1 + 8,
    }
}

pub fn encode_metadata<'a>(
    meta: &FrameMetadata,
    event_start: u64,
    events: impl ExactSizeIterator<Item = &'a FrameEvent> + Clone,
    dst: &mut Vec<u8>,
) -> Result<(), MetaError> {
    if meta.modes.len() > MAX_MODES
        || meta.ansi_modes.len() > MAX_MODES
        || meta.markers.len() > MAX_MARKERS
        || meta.search_matches.len() > MAX_SEARCH_MATCHES
        || events.len() > MAX_EVENTS
    {
        return Err(MetaError::CountExceeded);
    }
    let event_count = u16::try_from(events.len()).map_err(|_| MetaError::CountExceeded)?;
    let mode_count = u16::try_from(meta.modes.len()).map_err(|_| MetaError::CountExceeded)?;
    let ansi_count = u16::try_from(meta.ansi_modes.len()).map_err(|_| MetaError::CountExceeded)?;
    let marker_count = u16::try_from(meta.markers.len()).map_err(|_| MetaError::CountExceeded)?;
    let match_count =
        u16::try_from(meta.search_matches.len()).map_err(|_| MetaError::CountExceeded)?;

    let extra = encoded_len(meta, events.clone());
    let _ = u32::try_from(extra).map_err(|_| MetaError::TooLarge)?;
    dst.try_reserve(extra).map_err(|_| MetaError::TooLarge)?;
    let start_len = dst.len();

    let mut flags = 0u8;
    if let Some(sel) = meta.selection {
        flags |= FLAG_HAS_SELECTION;
        if sel.rectangular {
            flags |= FLAG_SELECTION_RECTANGULAR;
        }
    }
    if meta.search.active {
        flags |= FLAG_SEARCH_ACTIVE;
    }
    if meta.search.pending {
        flags |= FLAG_SEARCH_PENDING;
    }
    if meta.search.complete {
        flags |= FLAG_SEARCH_COMPLETE;
    }

    dst.extend_from_slice(&BINARY_META_MAGIC);
    dst.push(flags);
    dst.push(meta.kitty_flags);
    put_u16(dst, meta.cursor_column);
    put_u32(dst, meta.offset);
    put_u32(dst, meta.history);
    put_u32(dst, meta.origin);
    put_u32(dst, meta.cursor_line);
    put_u32(dst, meta.selection_seq);
    put_u32(dst, meta.search.generation);
    put_u32(dst, meta.search.total_matches);
    put_i32(dst, meta.search.selected_index);
    put_u64(dst, event_start);

    if let Some(sel) = meta.selection {
        put_u32(dst, sel.anchor_line);
        put_u16(dst, sel.anchor_column);
        put_u32(dst, sel.focus_line);
        put_u16(dst, sel.focus_column);
    }

    put_u16(dst, mode_count);
    for &mode in &meta.modes {
        put_u16(dst, mode);
    }

    put_u16(dst, ansi_count);
    for &mode in &meta.ansi_modes {
        put_u16(dst, mode);
    }

    put_u16(dst, marker_count);
    for marker in &meta.markers {
        put_u32(dst, marker.id);
        put_u32(dst, marker.line);
        put_u16(dst, marker.column);
    }

    put_u16(dst, match_count);
    for item in &meta.search_matches {
        put_u16(dst, item.row);
        put_u16(dst, item.start_column);
        put_u16(dst, item.end_column);
        dst.push(u8::from(item.selected));
    }

    put_u16(dst, event_count);
    for event in events {
        encode_event(event, dst)?;
    }

    debug_assert_eq!(dst.len() - start_len, extra);
    Ok(())
}

fn encode_event(event: &FrameEvent, dst: &mut Vec<u8>) -> Result<(), MetaError> {
    match event {
        FrameEvent::ScreenCleared => dst.push(0),
        FrameEvent::Bell => dst.push(1),
        FrameEvent::Title(title) => {
            dst.push(2);
            put_str(dst, title)?;
        }
        FrameEvent::Pwd(uri) => {
            dst.push(3);
            put_str(dst, uri)?;
        }
        FrameEvent::PromptContinuation { marker } => {
            dst.push(4);
            dst.push(u8::from(marker.is_some()));
            if let Some(id) = marker {
                put_u32(dst, *id);
            }
        }
        FrameEvent::PromptStart { marker } => {
            dst.push(5);
            dst.push(u8::from(marker.is_some()));
            if let Some(id) = marker {
                put_u32(dst, *id);
            }
        }
        FrameEvent::PromptEnd {
            block_input,
            marker,
        } => {
            dst.push(6);
            dst.push(u8::from(*block_input) | (u8::from(marker.is_some()) << 1));
            if let Some(id) = marker {
                put_u32(dst, *id);
            }
        }
        FrameEvent::EndOfInput { command, marker } => {
            dst.push(7);
            dst.push(u8::from(marker.is_some()));
            if let Some(id) = marker {
                put_u32(dst, *id);
            }
            put_str(dst, command)?;
        }
        FrameEvent::EndOfCommand { exit_code, marker } => {
            dst.push(8);
            dst.push(u8::from(exit_code.is_some()) | (u8::from(marker.is_some()) << 1));
            if let Some(code) = exit_code {
                put_i32(dst, *code);
            }
            if let Some(id) = marker {
                put_u32(dst, *id);
            }
        }
        FrameEvent::Overflow { dropped } => {
            dst.push(9);
            put_u64(dst, *dropped);
        }
    }
    Ok(())
}

pub fn decode_metadata(bytes: &[u8]) -> Result<DecodedMetadata, MetaError> {
    if bytes.len() < HEADER_BYTES {
        return Err(MetaError::Truncated);
    }
    if bytes[..4] != BINARY_META_MAGIC {
        return Err(MetaError::InvalidHeader);
    }
    let mut reader = Reader { bytes, at: 4 };
    let flags = reader.u8()?;
    let kitty_flags = reader.u8()?;
    let cursor_column = reader.u16()?;
    let offset = reader.u32()?;
    let history = reader.u32()?;
    let origin = reader.u32()?;
    let cursor_line = reader.u32()?;
    let selection_seq = reader.u32()?;
    let generation = reader.u32()?;
    let total_matches = reader.u32()?;
    let selected_index = reader.i32()?;
    let event_start = reader.u64()?;

    let selection = if (flags & FLAG_HAS_SELECTION) != 0 {
        Some(FrameSelection {
            anchor_line: reader.u32()?,
            anchor_column: reader.u16()?,
            focus_line: reader.u32()?,
            focus_column: reader.u16()?,
            rectangular: (flags & FLAG_SELECTION_RECTANGULAR) != 0,
        })
    } else {
        None
    };

    let mode_count = usize::from(reader.u16()?);
    if mode_count > MAX_MODES {
        return Err(MetaError::CountExceeded);
    }
    let mut modes = Vec::with_capacity(mode_count);
    for _ in 0..mode_count {
        modes.push(reader.u16()?);
    }

    let ansi_count = usize::from(reader.u16()?);
    if ansi_count > MAX_MODES {
        return Err(MetaError::CountExceeded);
    }
    let mut ansi_modes = Vec::with_capacity(ansi_count);
    for _ in 0..ansi_count {
        ansi_modes.push(reader.u16()?);
    }

    let marker_count = usize::from(reader.u16()?);
    if marker_count > MAX_MARKERS {
        return Err(MetaError::CountExceeded);
    }
    let mut markers = Vec::with_capacity(marker_count);
    for _ in 0..marker_count {
        markers.push(FrameMarker {
            id: reader.u32()?,
            line: reader.u32()?,
            column: reader.u16()?,
        });
    }

    let match_count = usize::from(reader.u16()?);
    if match_count > MAX_SEARCH_MATCHES {
        return Err(MetaError::CountExceeded);
    }
    let mut search_matches = Vec::with_capacity(match_count);
    for _ in 0..match_count {
        search_matches.push(FrameSearchMatch {
            row: reader.u16()?,
            start_column: reader.u16()?,
            end_column: reader.u16()?,
            selected: reader.u8()? != 0,
        });
    }

    let event_count = usize::from(reader.u16()?);
    if event_count > MAX_EVENTS {
        return Err(MetaError::CountExceeded);
    }
    let mut events = Vec::with_capacity(event_count);
    for _ in 0..event_count {
        events.push(decode_event(&mut reader)?);
    }

    if reader.at != bytes.len() {
        return Err(MetaError::TrailingBytes);
    }

    Ok(DecodedMetadata {
        metadata: FrameMetadata {
            modes,
            ansi_modes,
            kitty_flags,
            offset,
            history,
            origin,
            cursor_line,
            cursor_column,
            markers,
            search: FrameSearchStatus {
                active: (flags & FLAG_SEARCH_ACTIVE) != 0,
                pending: (flags & FLAG_SEARCH_PENDING) != 0,
                complete: (flags & FLAG_SEARCH_COMPLETE) != 0,
                generation,
                total_matches,
                selected_index,
            },
            search_matches,
            selection,
            selection_seq,
        },
        event_start,
        events,
    })
}

fn decode_event(reader: &mut Reader<'_>) -> Result<FrameEvent, MetaError> {
    match reader.u8()? {
        0 => Ok(FrameEvent::ScreenCleared),
        1 => Ok(FrameEvent::Bell),
        2 => Ok(FrameEvent::Title(reader.str()?)),
        3 => Ok(FrameEvent::Pwd(reader.str()?)),
        4 => {
            let opt = reader.u8()?;
            let marker = if (opt & 1) != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            Ok(FrameEvent::PromptContinuation { marker })
        }
        5 => {
            let opt = reader.u8()?;
            let marker = if (opt & 1) != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            Ok(FrameEvent::PromptStart { marker })
        }
        6 => {
            let opt = reader.u8()?;
            let marker = if (opt & 2) != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            Ok(FrameEvent::PromptEnd {
                block_input: (opt & 1) != 0,
                marker,
            })
        }
        7 => {
            let opt = reader.u8()?;
            let marker = if (opt & 1) != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            Ok(FrameEvent::EndOfInput {
                command: reader.str()?,
                marker,
            })
        }
        8 => {
            let opt = reader.u8()?;
            let exit_code = if (opt & 1) != 0 {
                Some(reader.i32()?)
            } else {
                None
            };
            let marker = if (opt & 2) != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            Ok(FrameEvent::EndOfCommand { exit_code, marker })
        }
        9 => Ok(FrameEvent::Overflow {
            dropped: reader.u64()?,
        }),
        tag => Err(MetaError::UnknownEventTag(tag)),
    }
}

pub fn encode_metadata_json<'a>(
    meta: &FrameMetadata,
    event_start: u64,
    events: impl Iterator<Item = &'a FrameEvent>,
    dst: &mut Vec<u8>,
) -> Result<(), serde_json::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JsonMarker {
        id: u32,
        line: u32,
        column: u16,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JsonSearch {
        active: bool,
        pending: bool,
        complete: bool,
        generation: u32,
        total_matches: u32,
        selected_index: i32,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JsonSearchMatch {
        row: u16,
        start_column: u16,
        end_column: u16,
        selected: bool,
    }

    #[derive(Serialize)]
    struct JsonPoint {
        line: u32,
        column: u16,
    }

    #[derive(Serialize)]
    struct JsonSelection {
        anchor: JsonPoint,
        focus: JsonPoint,
        rectangular: bool,
    }

    #[derive(Serialize)]
    #[serde(tag = "type", rename_all = "kebab-case")]
    enum JsonEvent<'a> {
        ScreenCleared,
        Bell,
        Title {
            title: &'a str,
        },
        Pwd {
            uri: &'a str,
        },
        PromptContinuation {
            #[serde(skip_serializing_if = "Option::is_none")]
            marker: Option<u32>,
        },
        PromptStart {
            #[serde(skip_serializing_if = "Option::is_none")]
            marker: Option<u32>,
        },
        #[serde(rename_all = "camelCase")]
        PromptEnd {
            block_input: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            marker: Option<u32>,
        },
        EndOfInput {
            command: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            marker: Option<u32>,
        },
        #[serde(rename_all = "camelCase")]
        EndOfCommand {
            exit_code: Option<i32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            marker: Option<u32>,
        },
        Overflow {
            dropped: u64,
        },
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JsonTrailer<'a> {
        modes: &'a [u16],
        ansi_modes: &'a [u16],
        kitty_flags: u8,
        history: u32,
        offset: u32,
        origin: u32,
        cursor_line: u32,
        cursor_column: u16,
        markers: Vec<JsonMarker>,
        search: JsonSearch,
        search_matches: Vec<JsonSearchMatch>,
        selection: Option<JsonSelection>,
        selection_seq: u32,
        event_start: u64,
        events: Vec<JsonEvent<'a>>,
    }

    let markers = meta
        .markers
        .iter()
        .map(|m| JsonMarker {
            id: m.id,
            line: m.line,
            column: m.column,
        })
        .collect();
    let search_matches = meta
        .search_matches
        .iter()
        .map(|m| JsonSearchMatch {
            row: m.row,
            start_column: m.start_column,
            end_column: m.end_column,
            selected: m.selected,
        })
        .collect();
    let selection = meta.selection.map(|s| JsonSelection {
        anchor: JsonPoint {
            line: s.anchor_line,
            column: s.anchor_column,
        },
        focus: JsonPoint {
            line: s.focus_line,
            column: s.focus_column,
        },
        rectangular: s.rectangular,
    });
    let events = events
        .map(|ev| match ev {
            FrameEvent::ScreenCleared => JsonEvent::ScreenCleared,
            FrameEvent::Bell => JsonEvent::Bell,
            FrameEvent::Title(title) => JsonEvent::Title { title },
            FrameEvent::Pwd(uri) => JsonEvent::Pwd { uri },
            FrameEvent::PromptContinuation { marker } => {
                JsonEvent::PromptContinuation { marker: *marker }
            }
            FrameEvent::PromptStart { marker } => JsonEvent::PromptStart { marker: *marker },
            FrameEvent::PromptEnd {
                block_input,
                marker,
            } => JsonEvent::PromptEnd {
                block_input: *block_input,
                marker: *marker,
            },
            FrameEvent::EndOfInput { command, marker } => JsonEvent::EndOfInput {
                command,
                marker: *marker,
            },
            FrameEvent::EndOfCommand { exit_code, marker } => JsonEvent::EndOfCommand {
                exit_code: *exit_code,
                marker: *marker,
            },
            FrameEvent::Overflow { dropped } => JsonEvent::Overflow { dropped: *dropped },
        })
        .collect();

    let trailer = JsonTrailer {
        modes: &meta.modes,
        ansi_modes: &meta.ansi_modes,
        kitty_flags: meta.kitty_flags,
        history: meta.history,
        offset: meta.offset,
        origin: meta.origin,
        cursor_line: meta.cursor_line,
        cursor_column: meta.cursor_column,
        markers,
        search: JsonSearch {
            active: meta.search.active,
            pending: meta.search.pending,
            complete: meta.search.complete,
            generation: meta.search.generation,
            total_matches: meta.search.total_matches,
            selected_index: meta.search.selected_index,
        },
        search_matches,
        selection,
        selection_seq: meta.selection_seq,
        event_start,
        events,
    };
    serde_json::to_writer(dst, &trailer)
}

fn put_u16(dst: &mut Vec<u8>, value: u16) {
    dst.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(dst: &mut Vec<u8>, value: u32) {
    dst.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(dst: &mut Vec<u8>, value: i32) {
    dst.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(dst: &mut Vec<u8>, value: u64) {
    dst.extend_from_slice(&value.to_le_bytes());
}

fn put_str(dst: &mut Vec<u8>, text: &str) -> Result<(), MetaError> {
    let len = u32::try_from(text.len()).map_err(|_| MetaError::TooLarge)?;
    put_u32(dst, len);
    dst.extend_from_slice(text.as_bytes());
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn slice(&mut self, len: usize) -> Result<&'a [u8], MetaError> {
        let rest = self.bytes.get(self.at..).ok_or(MetaError::Truncated)?;
        if rest.len() < len {
            return Err(MetaError::Truncated);
        }
        let out = &rest[..len];
        self.at += len;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, MetaError> {
        Ok(self.slice(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, MetaError> {
        let raw: [u8; 2] = self.slice(2)?.try_into().unwrap();
        Ok(u16::from_le_bytes(raw))
    }

    fn u32(&mut self) -> Result<u32, MetaError> {
        let raw: [u8; 4] = self.slice(4)?.try_into().unwrap();
        Ok(u32::from_le_bytes(raw))
    }

    fn i32(&mut self) -> Result<i32, MetaError> {
        let raw: [u8; 4] = self.slice(4)?.try_into().unwrap();
        Ok(i32::from_le_bytes(raw))
    }

    fn u64(&mut self) -> Result<u64, MetaError> {
        let raw: [u8; 8] = self.slice(8)?.try_into().unwrap();
        Ok(u64::from_le_bytes(raw))
    }

    fn str(&mut self) -> Result<String, MetaError> {
        let len = usize::try_from(self.u32()?).map_err(|_| MetaError::TooLarge)?;
        let raw = self.slice(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| MetaError::InvalidUtf8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn sample_metadata() -> (FrameMetadata, Vec<FrameEvent>) {
        let metadata = FrameMetadata {
            modes: vec![7, 25, 2004],
            ansi_modes: vec![4, 20],
            kitty_flags: 9,
            offset: 12,
            history: 240,
            origin: 228,
            cursor_line: 245,
            cursor_column: 14,
            markers: vec![
                FrameMarker {
                    id: 1,
                    line: 200,
                    column: 0,
                },
                FrameMarker {
                    id: 2,
                    line: 220,
                    column: 6,
                },
            ],
            search: FrameSearchStatus {
                active: true,
                pending: false,
                complete: true,
                generation: 4,
                total_matches: 3,
                selected_index: 1,
            },
            search_matches: vec![
                FrameSearchMatch {
                    row: 2,
                    start_column: 4,
                    end_column: 10,
                    selected: false,
                },
                FrameSearchMatch {
                    row: 5,
                    start_column: 1,
                    end_column: 7,
                    selected: true,
                },
            ],
            selection: Some(FrameSelection {
                anchor_line: 228,
                anchor_column: 2,
                focus_line: 230,
                focus_column: 11,
                rectangular: true,
            }),
            selection_seq: 17,
        };
        let events = vec![
            FrameEvent::ScreenCleared,
            FrameEvent::Bell,
            FrameEvent::Title("terax".into()),
            FrameEvent::Pwd("file:///tmp/work".into()),
            FrameEvent::PromptContinuation { marker: None },
            FrameEvent::PromptStart { marker: Some(10) },
            FrameEvent::PromptEnd {
                block_input: true,
                marker: Some(11),
            },
            FrameEvent::EndOfInput {
                command: "cargo test".into(),
                marker: Some(12),
            },
            FrameEvent::EndOfCommand {
                exit_code: None,
                marker: Some(13),
            },
            FrameEvent::EndOfCommand {
                exit_code: Some(-1),
                marker: None,
            },
            FrameEvent::Overflow { dropped: 42 },
        ];
        (metadata, events)
    }

    #[test]
    fn binary_round_trip_preserves_all_fields_and_matches_encoded_len() {
        let (metadata, events) = sample_metadata();
        let mut buf = Vec::new();
        encode_metadata(&metadata, 7, events.iter(), &mut buf).unwrap();
        assert_eq!(buf.len(), encoded_len(&metadata, events.iter()));
        let decoded = decode_metadata(&buf).unwrap();
        assert_eq!(decoded.metadata, metadata);
        assert_eq!(decoded.event_start, 7);
        assert_eq!(decoded.events, events);

        let empty_meta = FrameMetadata {
            selection: None,
            modes: Vec::new(),
            ansi_modes: Vec::new(),
            markers: Vec::new(),
            search_matches: Vec::new(),
            search: FrameSearchStatus {
                active: false,
                pending: false,
                complete: true,
                generation: 0,
                total_matches: 0,
                selected_index: -1,
            },
            ..metadata
        };
        let mut small = Vec::new();
        encode_metadata(&empty_meta, 1, std::iter::empty(), &mut small).unwrap();
        assert_eq!(small.len(), encoded_len(&empty_meta, std::iter::empty()));
        let decoded_small = decode_metadata(&small).unwrap();
        assert_eq!(decoded_small.metadata, empty_meta);
        assert!(decoded_small.events.is_empty());
    }

    #[test]
    fn rejects_malformed_binary_metadata() {
        let (metadata, events) = sample_metadata();
        let mut buf = Vec::new();
        encode_metadata(&metadata, 1, events.iter(), &mut buf).unwrap();

        assert_eq!(decode_metadata(&buf[..10]), Err(MetaError::Truncated));

        let mut bad_magic = buf.clone();
        bad_magic[0] = b'{';
        assert_eq!(decode_metadata(&bad_magic), Err(MetaError::InvalidHeader));

        let mut trailing = buf.clone();
        trailing.push(0);
        assert_eq!(decode_metadata(&trailing), Err(MetaError::TrailingBytes));

        let mut truncated = buf.clone();
        truncated.pop();
        assert_eq!(decode_metadata(&truncated), Err(MetaError::Truncated));

        let bare = FrameMetadata {
            modes: Vec::new(),
            ansi_modes: Vec::new(),
            kitty_flags: 0,
            offset: 0,
            history: 0,
            origin: 0,
            cursor_line: 0,
            cursor_column: 0,
            markers: Vec::new(),
            search: FrameSearchStatus {
                active: false,
                pending: false,
                complete: true,
                generation: 0,
                total_matches: 0,
                selected_index: -1,
            },
            search_matches: Vec::new(),
            selection: None,
            selection_seq: 0,
        };
        let mut bad_tag = Vec::new();
        encode_metadata(&bare, 1, std::iter::empty(), &mut bad_tag).unwrap();
        let len = bad_tag.len();
        bad_tag[len - 2] = 1;
        bad_tag[len - 1] = 0;
        bad_tag.push(99);
        assert_eq!(
            decode_metadata(&bad_tag),
            Err(MetaError::UnknownEventTag(99))
        );
    }

    #[test]
    fn json_fallback_matches_legacy_wire_shape_and_env_helper() {
        assert!(!use_json_fallback_env(None));
        assert!(!use_json_fallback_env(Some("binary")));
        assert!(use_json_fallback_env(Some("json")));
        assert!(use_json_fallback_env(Some("JSON")));

        let (mut metadata, events) = sample_metadata();
        metadata.selection = None;
        let mut raw = Vec::new();
        encode_metadata_json(&metadata, 3, events.iter(), &mut raw).unwrap();
        let parsed: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(parsed["selection"], Value::Null);
        assert_eq!(parsed["eventStart"], json!(3));
        assert_eq!(parsed["events"][0], json!({"type": "screen-cleared"}));
        assert_eq!(
            parsed["events"][6],
            json!({"type": "prompt-end", "blockInput": true, "marker": 11})
        );
        assert_eq!(
            parsed["events"][8],
            json!({"type": "end-of-command", "exitCode": null, "marker": 13})
        );
        assert!(parsed["events"][9].get("marker").is_none());
        assert_eq!(
            parsed["events"][10],
            json!({"type": "overflow", "dropped": 42})
        );
    }

    #[test]
    fn golden_binary_fixture_matches_deterministic_layout() {
        let metadata = FrameMetadata {
            modes: vec![2004],
            ansi_modes: vec![4],
            kitty_flags: 1,
            offset: 2,
            history: 10,
            origin: 8,
            cursor_line: 10,
            cursor_column: 3,
            markers: vec![FrameMarker {
                id: 1,
                line: 9,
                column: 0,
            }],
            search: FrameSearchStatus {
                active: true,
                pending: false,
                complete: true,
                generation: 2,
                total_matches: 1,
                selected_index: 0,
            },
            search_matches: vec![FrameSearchMatch {
                row: 1,
                start_column: 2,
                end_column: 5,
                selected: true,
            }],
            selection: Some(FrameSelection {
                anchor_line: 8,
                anchor_column: 1,
                focus_line: 9,
                focus_column: 4,
                rectangular: false,
            }),
            selection_seq: 5,
        };
        let events = [FrameEvent::Bell, FrameEvent::Title("hi".into())];
        let mut buf = Vec::new();
        encode_metadata(&metadata, 1, events.iter(), &mut buf).unwrap();
        assert_eq!(buf[..4], *b"TMD\x01");
        assert_eq!(buf[4], 0b10101);
        assert_eq!(buf.len(), 48 + 12 + 4 + 4 + 12 + 9 + 2 + 1 + 7);
        let decoded = decode_metadata(&buf).unwrap();
        assert_eq!(decoded.metadata, metadata);
        assert_eq!(decoded.events, events);
    }
}
