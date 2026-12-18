use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use terax_frame_meta::{
    FrameEvent, FrameMarker, FrameMetadata, FrameSearchMatch, FrameSearchStatus, FrameSelection,
    encode_metadata, encode_metadata_json,
};
use terax_vt::{Cell, RenderBridge, Search, Terminal, TerminalEvent, render::Cursor};

use super::{NativeFailure, NativeIntent, SearchDirection};
use crate::modules::pty::{queue::OutputQueue, terminal_colors::TerminalColors};

const DEFAULT_SCROLLBACK: usize = 10_000;
const MAX_CELLS: usize = 256 * 1024;
const MAX_FRAME: usize = 12 * 1024 * 1024;
const MAX_EVENTS: usize = 256;
const MAX_EVENT_BYTES: usize = 256 * 1024;
const HOLD_TIMEOUT: Duration = Duration::from_secs(1);
const SEARCH_STEP: Duration = Duration::from_millis(16);
const DEC_MODES: &[u16] = &[
    1, 3, 5, 6, 7, 9, 12, 25, 45, 47, 66, 69, 80, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1015,
    1016, 1047, 1048, 1049, 2004, 2026, 2031,
];
const ANSI_MODES: &[u16] = &[2, 4, 12, 20];

pub(in crate::modules::pty) struct NativeModel {
    search: Option<Search>,
    pub terminal: Terminal,
    render: RenderBridge,
    size: (u16, u16),
    held_until: Option<Instant>,
    events: VecDeque<(usize, FrameEvent)>,
    event_start: u64,
    event_delivery: Option<(u64, usize)>,
    event_bytes: usize,
    overflow: usize,
    selection_seq: u32,
    selection_swap_endpoints: bool,
    selection_swap_columns: bool,
    search_generation: u32,
    search_changed: bool,
    presented: Option<(Cursor, FrameMetadata)>,
}

// All Ghostty objects, including the terminal's search and tracked refs, are
// owned by this state. The session mutex serializes every call (including
// callbacks), and only owned Rust data leaves that mutex.
unsafe impl Send for NativeModel {}

impl NativeModel {
    pub fn new(
        cols: u16,
        rows: u16,
        colors: Option<TerminalColors>,
        blocks: bool,
    ) -> Result<Self, String> {
        Self::validate_size(cols, rows)?;
        let mut terminal = Terminal::new(cols, rows, DEFAULT_SCROLLBACK).map_err(error)?;
        terminal.enable_markers(blocks);
        let mut model = Self {
            search: None,
            terminal,
            render: RenderBridge::new().map_err(error)?,
            size: (cols, rows),
            held_until: None,
            events: VecDeque::new(),
            event_start: 1,
            event_delivery: None,
            event_bytes: 0,
            overflow: 0,
            selection_seq: 0,
            selection_swap_endpoints: false,
            selection_swap_columns: false,
            search_generation: 0,
            search_changed: true,
            presented: None,
        };
        if let Some(colors) = colors {
            model.set_colors(colors)?;
        }
        Ok(model)
    }

    fn validate_size(cols: u16, rows: u16) -> Result<(), String> {
        if cols == 0 || rows == 0 || usize::from(cols) * usize::from(rows) > MAX_CELLS {
            return Err("Invalid native terminal dimensions".into());
        }
        Ok(())
    }

    pub fn set_colors(&mut self, colors: TerminalColors) -> Result<(), String> {
        self.terminal
            .set_colors(colors.foreground, colors.background, colors.cursor)
            .map_err(error)?;
        self.terminal.set_palette(&colors.palette).map_err(error)
    }

    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        width: u16,
        height: u16,
    ) -> Result<(), NativeFailure> {
        Self::validate_size(cols, rows).map_err(NativeFailure::Request)?;
        if width != 0 && height != 0 {
            self.terminal
                .resize_pixels(cols, rows, u32::from(width), u32::from(height))
                .map_err(NativeFailure::fault)?;
        } else {
            self.terminal
                .resize(cols, rows)
                .map_err(NativeFailure::fault)?;
        }
        self.size = (cols, rows);
        self.search_changed = true;
        Ok(())
    }

    pub fn feed(&mut self, bytes: &[u8], output: &OutputQueue) -> Vec<u8> {
        self.terminal.write(bytes);
        let now = Instant::now();
        let was_held = self.held_until.is_some();
        let replies = self.take_effects(output, now);
        if was_held || self.held_until.is_some() {
            self.dirty(output, now);
        } else {
            output.dirty_native_output(now, bytes.len());
        }
        replies
    }

    pub fn collect_effects(&mut self, output: &OutputQueue) -> Vec<u8> {
        let now = Instant::now();
        let replies = self.take_effects(output, now);
        self.dirty(output, now);
        replies
    }

    fn take_effects(&mut self, output: &OutputQueue, now: Instant) -> Vec<u8> {
        let (events, dropped) = self.terminal.take_events();
        if !events.is_empty() {
            self.retire_events(output);
        }
        self.overflow = self.overflow.saturating_add(dropped);
        for event in events {
            self.apply_event(event, now);
        }
        self.search_changed = true;
        self.terminal.take_replies()
    }

    pub fn dirty(&self, output: &OutputQueue, now: Instant) {
        output.dirty_native(self.held_until.map_or(now, |until| until.max(now)));
    }

    fn apply_event(&mut self, event: TerminalEvent, now: Instant) {
        let bytes;
        let value = match event {
            TerminalEvent::RenderHold(held) => {
                if held {
                    self.held_until.get_or_insert(now + HOLD_TIMEOUT);
                } else {
                    self.held_until = None;
                }
                return;
            }
            TerminalEvent::Reset => {
                self.held_until = None;
                bytes = 0;
                FrameEvent::ScreenCleared
            }
            TerminalEvent::ScreenCleared => {
                bytes = 0;
                FrameEvent::ScreenCleared
            }
            TerminalEvent::Bell => {
                bytes = 0;
                FrameEvent::Bell
            }
            TerminalEvent::Title(title) => {
                bytes = title.len();
                FrameEvent::Title(String::from_utf8_lossy(&title).into_owned())
            }
            TerminalEvent::Pwd(pwd) => {
                bytes = pwd.len();
                FrameEvent::Pwd(String::from_utf8_lossy(&pwd).into_owned())
            }
            TerminalEvent::SemanticPrompt {
                kind,
                prompt_kind,
                command,
                exit_code,
                marker,
                block_input,
                ..
            } => {
                bytes = command.len();
                match kind {
                    1 if prompt_kind == 2 => FrameEvent::PromptContinuation { marker },
                    1 if prompt_kind == 0 => FrameEvent::PromptStart { marker },
                    2 => FrameEvent::PromptEnd {
                        block_input,
                        marker,
                    },
                    3 => FrameEvent::EndOfInput {
                        command: String::from_utf8_lossy(&command).into_owned(),
                        marker,
                    },
                    4 => FrameEvent::EndOfCommand { exit_code, marker },
                    _ => return,
                }
            }
        };
        if self.events.len() < MAX_EVENTS && bytes <= MAX_EVENT_BYTES - self.event_bytes {
            self.events.push_back((bytes, value));
            self.event_bytes += bytes;
        } else {
            self.overflow = self.overflow.saturating_add(1);
        }
    }

    fn retire_events(&mut self, output: &OutputQueue) {
        if let Some((end, count)) = self.event_delivery {
            if output.native_acknowledged() >= end {
                for (bytes, _) in self.events.drain(..count) {
                    self.event_bytes -= bytes;
                }
                self.event_start += count as u64;
                self.event_delivery = None;
            }
        }
    }

    pub fn intent(&mut self, intent: NativeIntent) -> Result<Option<String>, NativeFailure> {
        match intent {
            NativeIntent::ScrollBy { lines } => self
                .terminal
                .scroll_by(lines)
                .map_err(NativeFailure::fault)?,
            NativeIntent::ScrollTo { offset } => self
                .terminal
                .scroll_to(offset as usize)
                .map_err(NativeFailure::fault)?,
            NativeIntent::Clear => self.terminal.clear().map_err(NativeFailure::fault)?,
            NativeIntent::Cursor { style, blinking } => self
                .terminal
                .set_cursor_options(&style, blinking)
                .map_err(NativeFailure::view)?,
            NativeIntent::PixelSize {
                width_px,
                height_px,
            } => {
                if width_px > 100_000 || height_px > 100_000 {
                    return Err(NativeFailure::request(
                        "Invalid native terminal pixel dimensions",
                    ));
                }
                self.terminal
                    .set_pixel_size(width_px, height_px)
                    .map_err(NativeFailure::fault)?;
            }
            NativeIntent::Search { query } => {
                if query.len() > 4096 {
                    return Err(NativeFailure::request("Terminal search query is too long"));
                }
                if query.is_empty() {
                    self.search = None;
                } else {
                    if self.search.is_none() {
                        self.search =
                            Some(Search::new(&mut self.terminal).map_err(NativeFailure::fault)?);
                    }
                    self.search
                        .as_mut()
                        .expect("search")
                        .set_needle(&query)
                        .map_err(NativeFailure::fault)?;
                }
                self.search_generation = self.search_generation.wrapping_add(1);
            }
            NativeIntent::SearchSelect { direction } => {
                if let Some(search) = &mut self.search {
                    search
                        .select(matches!(direction, SearchDirection::Next))
                        .map_err(NativeFailure::fault)?;
                }
            }
            NativeIntent::Selection { selection, seq } => {
                if seq < self.selection_seq {
                    return Ok(None);
                }
                let rectangular = selection
                    .as_ref()
                    .is_some_and(|selection| selection.rectangular);
                let (range, swap_endpoints, swap_columns) = match selection {
                    Some(selection) => {
                        let (start, end, swap_endpoints, swap_columns) = ordered_with_flags(
                            selection.anchor.into(),
                            selection.focus.into(),
                            rectangular,
                        );
                        (Some((start, end)), swap_endpoints, swap_columns)
                    }
                    None => (None, false, false),
                };
                if self.terminal.select_rectangle(range, rectangular).is_ok() {
                    self.selection_swap_endpoints = swap_endpoints;
                    self.selection_swap_columns = swap_columns;
                } else {
                    // The frontend may still have the previous viewport after a
                    // prune or resize. Clear an obsolete selection.
                    self.terminal.select(None).map_err(NativeFailure::fault)?;
                    self.selection_swap_endpoints = false;
                    self.selection_swap_columns = false;
                }
                self.selection_seq = seq;
            }
            NativeIntent::Text {
                anchor,
                focus,
                rectangular,
            } => {
                let rectangular = rectangular.unwrap_or(false);
                let (start, end) = ordered(anchor.into(), focus.into(), rectangular);
                return self.read_text(start, end, rectangular).map(Some);
            }
            NativeIntent::MarkerText {
                start_marker,
                end_marker,
            } => {
                return self.read_marker_text(start_marker, end_marker);
            }
            NativeIntent::BlockSearch {
                start_marker,
                end_marker,
                query,
                max_matches,
            } => {
                return self.search_marker_block(start_marker, end_marker, &query, max_matches);
            }
            NativeIntent::Lines { first, last } => {
                let (cols, rows) = self.size;
                let (_, history) = self
                    .terminal
                    .scroll_position()
                    .map_err(NativeFailure::fault)?;
                let last = last.min((history + usize::from(rows) - 1) as u32);
                let count = last.saturating_sub(first) as usize + 1;
                if count > 128 || count * usize::from(cols) > 32_768 {
                    return Err(NativeFailure::request("Terminal line range is too large"));
                }
                let lines = (first..=last)
                    .map(|row| {
                        (0..cols)
                            .map(|col| self.terminal.cell_text(Cell { row, col }))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(NativeFailure::view)?;
                return serde_json::to_string(&lines)
                    .map(Some)
                    .map_err(NativeFailure::fault);
            }
            NativeIntent::Tail { lines } => {
                let (_, history) = self
                    .terminal
                    .scroll_position()
                    .map_err(NativeFailure::fault)?;
                let (cols, rows) = self.size;
                let end = (history + usize::from(rows)) as u32;
                let count = lines.min(2_000).min((512 * 1024) / u32::from(cols.max(1)));
                if count == 0 || cols == 0 || end == 0 {
                    return Ok(Some(String::new()));
                }
                let text = self.read_text(
                    Cell {
                        row: end.saturating_sub(count),
                        col: 0,
                    },
                    Cell {
                        row: end - 1,
                        col: cols - 1,
                    },
                    false,
                )?;
                return Ok(Some(text.trim_end().to_owned()));
            }
            NativeIntent::Markers { enabled } => self.terminal.enable_markers(enabled),
            NativeIntent::Scrollback { lines } => self
                .terminal
                .set_scrollback_limits(8 * 1024 * 1024, (lines as usize).min(1_000_000))
                .map_err(NativeFailure::fault)?,
        };
        self.search_changed = true;
        Ok(None)
    }

    fn read_text(
        &self,
        start: Cell,
        end: Cell,
        rectangular: bool,
    ) -> Result<String, NativeFailure> {
        if (end.row - start.row) as usize * usize::from(self.size.0) > 1024 * 1024 {
            return Err(NativeFailure::request("Terminal text range is too large"));
        }
        let bytes = self
            .terminal
            .text_rectangle(start, end, rectangular)
            .map_err(NativeFailure::view)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn resolve_marker_range(
        &self,
        start_id: u32,
        end_id: Option<u32>,
    ) -> Result<Option<Option<terax_block_search::BlockRange>>, NativeFailure> {
        if self
            .terminal
            .alternate_screen()
            .map_err(NativeFailure::fault)?
        {
            return Ok(None);
        }
        let markers = self.terminal.marker_positions();
        let find = |id| {
            markers
                .iter()
                .find(|(marker, _)| *marker == id)
                .map(|(_, cell)| *cell)
        };
        let Some(start) = find(start_id) else {
            return Ok(None);
        };
        let end = if let Some(id) = end_id {
            let Some(end) = find(id) else {
                return Ok(None);
            };
            end
        } else {
            let (_, history) = self
                .terminal
                .scroll_position()
                .map_err(NativeFailure::fault)?;
            let (_, cursor_row) = self
                .terminal
                .cursor_position()
                .map_err(NativeFailure::fault)?;
            Cell {
                row: history as u32 + u32::from(cursor_row),
                col: self.size.0,
            }
        };
        Ok(Some(terax_block_search::resolve_range(
            start.row,
            start.col,
            end.row,
            end.col,
            self.size.0,
        )))
    }

    fn read_marker_text(
        &self,
        start_id: u32,
        end_id: Option<u32>,
    ) -> Result<Option<String>, NativeFailure> {
        let Some(range) = self.resolve_marker_range(start_id, end_id)? else {
            return Ok(None);
        };
        let Some(range) = range else {
            return Ok(Some(String::new()));
        };
        self.read_text(
            Cell {
                row: range.start_line,
                col: range.start_col,
            },
            Cell {
                row: range.end_line,
                col: range.end_col,
            },
            false,
        )
        .map(Some)
    }

    fn search_marker_block(
        &self,
        start_id: u32,
        end_id: Option<u32>,
        query: &str,
        max_matches: Option<u32>,
    ) -> Result<Option<String>, NativeFailure> {
        if query.len() > terax_block_search::MAX_BLOCK_SEARCH_QUERY_BYTES {
            return Err(NativeFailure::request("Block search query is too long"));
        }
        if query.is_empty() {
            return Ok(Some("[]".into()));
        }
        // Missing markers or alternate screen still return an authoritative empty result
        // so read-only searches never mark the terminal dirty via collect_effects.
        let Some(Some(range)) = self.resolve_marker_range(start_id, end_id)? else {
            return Ok(Some("[]".into()));
        };
        let limit = super::block_search_limit(max_matches);
        let matches = terax_block_search::search_block_lines(
            range,
            self.size.0,
            query,
            limit,
            |row, col, buf| self.terminal.cell_text_into(Cell { row, col }, buf),
        )
        .map_err(|err| match err {
            terax_block_search::SearchError::QueryTooLong => {
                NativeFailure::request("Block search query is too long")
            }
            terax_block_search::SearchError::Cell(error) => NativeFailure::view(error),
        })?;
        serde_json::to_string(&matches)
            .map(Some)
            .map_err(NativeFailure::fault)
    }

    pub fn capture(&mut self, output: &OutputQueue, refresh: bool) -> Result<(), String> {
        self.capture_at(output, refresh, Instant::now())
    }

    fn capture_at(
        &mut self,
        output: &OutputQueue,
        refresh: bool,
        now: Instant,
    ) -> Result<(), String> {
        let Some(ticket) = output.begin_native_capture(refresh, now) else {
            return Ok(());
        };
        if let Some(until) = self.held_until.filter(|until| *until > now) {
            output.defer_native(until);
            return Ok(());
        }
        self.retire_events(output);
        if self.overflow != 0 && self.events.len() < MAX_EVENTS {
            let dropped = std::mem::take(&mut self.overflow);
            self.events.push_back((
                0,
                FrameEvent::Overflow {
                    dropped: dropped as u64,
                },
            ));
        }
        let (metadata, search_pending) = self.metadata()?;
        let render = &mut self.render;
        if ticket.full {
            render.request_full_refresh();
        }
        let frame = render.capture(&mut self.terminal).map_err(error)?;
        let cursor = frame.cursor;
        let has_new_events = self.events.len() > self.event_delivery.map_or(0, |(_, count)| count);
        let metadata_changed = ticket.full
            || has_new_events
            || self
                .presented
                .as_ref()
                .is_none_or(|(_, previous)| *previous != metadata);
        let render_changed = frame.full_damage
            || !frame.damaged_rows.is_empty()
            || frame.glyph_start != frame.glyphs.len()
            || frame.links_reset
            || frame.link_start != frame.links.len()
            || self
                .presented
                .as_ref()
                .is_none_or(|(previous, _)| *previous != cursor);
        let mut bytes = Vec::new();
        if render_changed || metadata_changed {
            bytes = output.take_native_buffer(&ticket);
            frame.encode(&mut bytes).map_err(error)?;
            if metadata_changed {
                let length_offset = bytes.len();
                bytes.extend_from_slice(&[0; 4]);
                let events = self.events.iter().map(|(_, event)| event);
                if super::use_json_metadata() {
                    encode_metadata_json(&metadata, self.event_start, events, &mut bytes)
                        .map_err(error)?;
                } else {
                    encode_metadata(&metadata, self.event_start, events, &mut bytes)
                        .map_err(error)?;
                }
                let metadata_len = u32::try_from(bytes.len() - length_offset - 4)
                    .map_err(|_| "Native terminal frame exceeds the wire limit")?;
                bytes[length_offset..length_offset + 4]
                    .copy_from_slice(&metadata_len.to_le_bytes());
            }
            if bytes.len() > MAX_FRAME {
                return Err("Native terminal frame exceeds the wire limit".into());
            }
            let frame_len = bytes.len() as u32;
            bytes[..4].copy_from_slice(&frame_len.to_le_bytes());
        }
        if let Some(end) = output.commit_native(ticket, bytes, now) {
            self.presented = Some((cursor, metadata));
            if metadata_changed && !self.events.is_empty() {
                self.event_delivery = Some((end, self.events.len()));
            }
            if search_pending {
                output.dirty_native(now + SEARCH_STEP);
            }
        } else {
            render.request_full_refresh();
        }
        Ok(())
    }

    fn metadata(&mut self) -> Result<(FrameMetadata, bool), String> {
        let mut search_matches = Vec::new();
        let mut search_pending = false;
        if let Some(search) = &mut self.search {
            search_pending = !search.step(self.search_changed).map_err(error)?;
        }
        self.search_changed = false;
        let (offset, history) = self.terminal.scroll_position().map_err(error)?;
        let origin = history.saturating_sub(offset) as u32;
        let (cursor_column, cursor_row) = self.terminal.cursor_position().map_err(error)?;
        let mut modes = DEC_MODES
            .iter()
            .copied()
            .filter(|&mode| self.terminal.mode(mode, false).unwrap_or(false))
            .collect::<Vec<_>>();
        if self.terminal.alternate_screen().map_err(error)?
            && ![47, 1047, 1049].iter().any(|mode| modes.contains(mode))
        {
            modes.push(1049);
        }
        let ansi_modes: Vec<_> = ANSI_MODES
            .iter()
            .copied()
            .filter(|&mode| self.terminal.mode(mode, true).unwrap_or(false))
            .collect();
        let markers: Vec<_> = self
            .terminal
            .marker_positions()
            .into_iter()
            .map(|(id, cell)| FrameMarker {
                id,
                line: cell.row,
                column: cell.col,
            })
            .collect();
        let search = if let Some(search) = &self.search {
            'matches: for hit in search.viewport_matches(&self.terminal).map_err(error)? {
                let start = hit.start.row.max(origin);
                let end = hit.end.row.min(origin + u32::from(self.size.1) - 1);
                for line in start..=end {
                    if search_matches.len() == 8192 {
                        break 'matches;
                    }
                    let first = if line == hit.start.row {
                        hit.start.col
                    } else {
                        0
                    };
                    let last = if line == hit.end.row {
                        hit.end.col
                    } else {
                        self.size.0 - 1
                    };
                    search_matches.push(FrameSearchMatch {
                        row: (line - origin) as u16,
                        start_column: first,
                        end_column: last + 1,
                        selected: hit.selected,
                    });
                }
            }
            let (total, selected) = search.counts().map_err(error)?;
            FrameSearchStatus {
                active: true,
                pending: search_pending,
                complete: !search_pending,
                generation: self.search_generation,
                total_matches: total as u32,
                selected_index: selected.map_or(-1, |index| index as i32),
            }
        } else {
            FrameSearchStatus {
                active: false,
                pending: false,
                complete: true,
                generation: self.search_generation,
                total_matches: 0,
                selected_index: -1,
            }
        };
        let selection = self.terminal.current_selection().map_err(error)?.map(
            |(mut start, mut end, rectangular)| {
                if rectangular && self.selection_swap_columns {
                    std::mem::swap(&mut start.col, &mut end.col);
                }
                if self.selection_swap_endpoints {
                    std::mem::swap(&mut start, &mut end);
                }
                FrameSelection {
                    anchor_line: start.row,
                    anchor_column: start.col,
                    focus_line: end.row,
                    focus_column: end.col,
                    rectangular,
                }
            },
        );
        Ok((
            FrameMetadata {
                modes,
                ansi_modes,
                kitty_flags: self.terminal.kitty_flags().map_err(error)?,
                offset: offset as u32,
                history: history as u32,
                origin,
                cursor_line: (history + usize::from(cursor_row)) as u32,
                cursor_column,
                markers,
                search,
                search_matches,
                selection,
                selection_seq: self.selection_seq,
            },
            search_pending,
        ))
    }
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn ordered_with_flags(
    mut start: Cell,
    mut end: Cell,
    rectangular: bool,
) -> (Cell, Cell, bool, bool) {
    let mut swap_endpoints = false;
    if (start.row, start.col) > (end.row, end.col) {
        std::mem::swap(&mut start, &mut end);
        swap_endpoints = true;
    }
    let mut swap_columns = false;
    if rectangular && start.col > end.col {
        std::mem::swap(&mut start.col, &mut end.col);
        swap_columns = true;
    }
    (start, end, swap_endpoints, swap_columns)
}

fn ordered(start: Cell, end: Cell, rectangular: bool) -> (Cell, Cell) {
    let (start, end, _, _) = ordered_with_flags(start, end, rectangular);
    (start, end)
}

#[cfg(test)]
#[path = "../tests/native_model.rs"]
mod tests;
