use std::fmt;

use memchr::memmem;
use serde::{Deserialize, Serialize};

pub const MAX_BLOCK_SEARCH_MATCHES: usize = 500;
pub const MAX_BLOCK_SEARCH_QUERY_BYTES: usize = 4096;
pub const MAX_BLOCK_SEARCH_CELLS: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockMatch {
    pub line: u32,
    pub col: u16,
    pub len: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRange {
    pub start_line: u32,
    pub start_col: u16,
    pub end_line: u32,
    pub end_col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchError<E> {
    QueryTooLong,
    Cell(E),
}

impl<E: fmt::Display> fmt::Display for SearchError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueryTooLong => write!(f, "Block search query is too long"),
            Self::Cell(err) => err.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for SearchError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::QueryTooLong => None,
            Self::Cell(err) => Some(err),
        }
    }
}

pub fn clamp_match_limit(max_matches: Option<u32>) -> usize {
    max_matches.map_or(MAX_BLOCK_SEARCH_MATCHES, |n| {
        (n as usize).clamp(1, MAX_BLOCK_SEARCH_MATCHES)
    })
}

/// Converts half-open `[start, end)` marker coordinates into inclusive cell
/// coordinates matching `GhosttyBlocks.range` and `NativeModel::read_marker_text`.
pub fn resolve_range(
    start_line: u32,
    start_col: u16,
    mut end_line: u32,
    mut end_col: u16,
    cols: u16,
) -> Option<BlockRange> {
    if cols == 0 || (start_line, start_col) >= (end_line, end_col) {
        return None;
    }
    if end_col == 0 {
        end_line = end_line.checked_sub(1)?;
        end_col = cols;
    }
    let end_col = end_col.min(cols).checked_sub(1)?;
    if end_line < start_line || (end_line == start_line && end_col < start_col) {
        return None;
    }
    Some(BlockRange {
        start_line,
        start_col,
        end_line,
        end_col,
    })
}

/// Reusable per-line matcher that lowers each row into contiguous scratch buffers
/// so scanning thousands of terminal rows avoids per-cell allocations.
pub struct BlockLineScanner {
    finder: memmem::Finder<'static>,
    needle_len: usize,
    lowered_bytes: Vec<u8>,
    byte_cols: Vec<u16>,
    is_empty_cell: Vec<bool>,
}

impl BlockLineScanner {
    pub fn new(query: &str, cols: u16) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        let lowered_needle = query.to_lowercase();
        let needle_bytes = lowered_needle.as_bytes();
        if needle_bytes.is_empty() {
            return None;
        }
        let col_cap = usize::from(cols);
        Some(Self {
            finder: memmem::Finder::new(needle_bytes).into_owned(),
            needle_len: needle_bytes.len(),
            lowered_bytes: Vec::with_capacity(col_cap * 2),
            byte_cols: Vec::with_capacity(col_cap * 2),
            is_empty_cell: Vec::with_capacity(col_cap),
        })
    }

    pub fn reset_line(&mut self) {
        self.lowered_bytes.clear();
        self.byte_cols.clear();
        self.is_empty_cell.clear();
    }

    pub fn push_cell(&mut self, col: u16, cell_text: &str) {
        self.is_empty_cell.push(cell_text.is_empty());
        if cell_text.is_ascii() {
            for &byte in cell_text.as_bytes() {
                self.lowered_bytes.push(byte.to_ascii_lowercase());
                self.byte_cols.push(col);
            }
            return;
        }
        let lower = cell_text.to_lowercase();
        self.lowered_bytes.extend_from_slice(lower.as_bytes());
        self.byte_cols.extend(std::iter::repeat_n(col, lower.len()));
    }

    pub fn finish_line(
        &self,
        line: u32,
        range: BlockRange,
        max_matches: usize,
        out: &mut Vec<BlockMatch>,
    ) {
        if out.len() >= max_matches || self.lowered_bytes.len() < self.needle_len {
            return;
        }
        let mut from = 0usize;
        while out.len() < max_matches {
            let Some(rel) = self.finder.find(&self.lowered_bytes[from..]) else {
                break;
            };
            let start_byte = from + rel;
            let end_byte = start_byte + self.needle_len;
            from = end_byte;

            let col = self.byte_cols[start_byte];
            let mut end_col = self.byte_cols[end_byte - 1].saturating_add(1);
            // Trailing spacer cells of wide glyphs belong to the matched grapheme span.
            if usize::from(end_col) < self.is_empty_cell.len()
                && self.is_empty_cell[usize::from(end_col)]
            {
                end_col += 1;
            }

            if line == range.start_line && col < range.start_col {
                continue;
            }
            if line == range.end_line && end_col > range.end_col.saturating_add(1) {
                continue;
            }
            out.push(BlockMatch {
                line,
                col,
                len: end_col - col,
            });
        }
    }
}

pub fn search_block_lines<F, E>(
    range: BlockRange,
    cols: u16,
    query: &str,
    max_matches: usize,
    mut read_cell: F,
) -> Result<Vec<BlockMatch>, SearchError<E>>
where
    F: FnMut(u32, u16, &mut String) -> Result<(), E>,
{
    if query.len() > MAX_BLOCK_SEARCH_QUERY_BYTES {
        return Err(SearchError::QueryTooLong);
    }
    let limit = max_matches.min(MAX_BLOCK_SEARCH_MATCHES);
    if limit == 0 || cols == 0 || range.end_line < range.start_line {
        return Ok(Vec::new());
    }
    let Some(mut scanner) = BlockLineScanner::new(query, cols) else {
        return Ok(Vec::new());
    };

    let max_lines = (MAX_BLOCK_SEARCH_CELLS / usize::from(cols)).max(1) as u32;
    let last_line = range
        .end_line
        .min(range.start_line.saturating_add(max_lines.saturating_sub(1)));

    let mut matches = Vec::new();
    let mut cell_buf = String::with_capacity(16);

    for line in range.start_line..=last_line {
        scanner.reset_line();
        for col in 0..cols {
            cell_buf.clear();
            read_cell(line, col, &mut cell_buf).map_err(SearchError::Cell)?;
            scanner.push_cell(col, &cell_buf);
        }
        scanner.finish_line(line, range, limit, &mut matches);
        if matches.len() >= limit {
            break;
        }
    }
    Ok(matches)
}

pub fn match_cell_line(
    cells: &[&str],
    query: &str,
    max_matches: usize,
) -> Result<Vec<BlockMatch>, SearchError<std::convert::Infallible>> {
    let cols = u16::try_from(cells.len()).unwrap_or(u16::MAX);
    if cols == 0 {
        return Ok(Vec::new());
    }
    let range = BlockRange {
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: cols - 1,
    };
    search_block_lines(range, cols, query, max_matches, |_, col, out| {
        out.push_str(cells[usize::from(col)]);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    #[test]
    fn ascii_case_insensitive_and_non_overlapping() {
        let cells = ["A", "a", "a", "b", "A", "A"];
        let hits = match_cell_line(&cells, "aa", MAX_BLOCK_SEARCH_MATCHES).unwrap();
        assert_eq!(
            hits,
            vec![
                BlockMatch {
                    line: 0,
                    col: 0,
                    len: 2
                },
                BlockMatch {
                    line: 0,
                    col: 4,
                    len: 2
                },
            ]
        );
    }

    #[test]
    fn unicode_case_folding_and_expansion_preserve_columns() {
        let cells = [
            "Ä", "p", "f", "e", "l", " ", "Ω", "m", "e", "g", "a", " ", "İ",
        ];
        assert_eq!(
            match_cell_line(&cells, "äpfel", MAX_BLOCK_SEARCH_MATCHES).unwrap(),
            vec![BlockMatch {
                line: 0,
                col: 0,
                len: 5
            }]
        );
        assert_eq!(
            match_cell_line(&cells, "ωMEGA", MAX_BLOCK_SEARCH_MATCHES).unwrap(),
            vec![BlockMatch {
                line: 0,
                col: 6,
                len: 5
            }]
        );
        assert_eq!(
            match_cell_line(&cells, "i\u{307}", MAX_BLOCK_SEARCH_MATCHES).unwrap(),
            vec![BlockMatch {
                line: 0,
                col: 12,
                len: 1
            }]
        );
    }

    #[test]
    fn wide_cjk_characters_include_trailing_empty_cell() {
        let cells = ["x", "日", "", "本", "", "y"];
        assert_eq!(
            match_cell_line(&cells, "日本", MAX_BLOCK_SEARCH_MATCHES).unwrap(),
            vec![BlockMatch {
                line: 0,
                col: 1,
                len: 4
            }]
        );
    }

    #[test]
    fn endpoint_clipping_skips_matches_outside_block_bounds() {
        let rows = [
            ["e", "r", "r", " ", "e", "r", "r", " "],
            ["e", "r", "r", " ", "e", "r", "r", " "],
            ["e", "r", "r", " ", "e", "r", "r", " "],
        ];
        let range = resolve_range(0, 3, 2, 4, 8).unwrap();
        assert_eq!(
            range,
            BlockRange {
                start_line: 0,
                start_col: 3,
                end_line: 2,
                end_col: 3,
            }
        );
        let hits = search_block_lines::<_, Infallible>(range, 8, "err", 500, |line, col, out| {
            out.push_str(rows[line as usize][col as usize]);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            hits,
            vec![
                BlockMatch {
                    line: 0,
                    col: 4,
                    len: 3
                },
                BlockMatch {
                    line: 1,
                    col: 0,
                    len: 3
                },
                BlockMatch {
                    line: 1,
                    col: 4,
                    len: 3
                },
                BlockMatch {
                    line: 2,
                    col: 0,
                    len: 3
                },
            ]
        );
    }

    #[test]
    fn caps_matches_validates_query_and_propagates_cell_errors() {
        let row = vec!["x"; 120];
        let range = BlockRange {
            start_line: 0,
            start_col: 0,
            end_line: 999,
            end_col: 119,
        };
        let hits = search_block_lines::<_, Infallible>(range, 120, "x", 600, |_, col, out| {
            out.push_str(row[col as usize]);
            Ok(())
        })
        .unwrap();
        assert_eq!(hits.len(), MAX_BLOCK_SEARCH_MATCHES);

        assert_eq!(clamp_match_limit(None), MAX_BLOCK_SEARCH_MATCHES);
        assert_eq!(clamp_match_limit(Some(0)), 1);
        assert_eq!(clamp_match_limit(Some(42)), 42);
        assert_eq!(clamp_match_limit(Some(999)), MAX_BLOCK_SEARCH_MATCHES);

        let empty = search_block_lines::<_, Infallible>(range, 120, "", 500, |_, _, _| Ok(()));
        assert_eq!(empty.unwrap(), Vec::new());

        let too_long = "a".repeat(MAX_BLOCK_SEARCH_QUERY_BYTES + 1);
        let err = search_block_lines::<_, Infallible>(range, 120, &too_long, 500, |_, _, _| Ok(()));
        assert_eq!(err, Err(SearchError::QueryTooLong));

        let cell_err = search_block_lines(range, 120, "x", 500, |line, _, _| {
            if line == 2 {
                Err("pruned")
            } else {
                Ok(())
            }
        });
        assert_eq!(cell_err, Err(SearchError::Cell("pruned")));
    }

    #[test]
    fn resolve_range_handles_wrapping_live_and_empty_blocks() {
        assert_eq!(resolve_range(1, 0, 1, 0, 80), None);
        assert_eq!(resolve_range(2, 5, 1, 5, 80), None);
        assert_eq!(resolve_range(0, 0, 0, 0, 80), None);
        assert_eq!(resolve_range(0, 0, 1, 0, 0), None);
        assert_eq!(
            resolve_range(0, 4, 2, 0, 80),
            Some(BlockRange {
                start_line: 0,
                start_col: 4,
                end_line: 1,
                end_col: 79,
            })
        );
        assert_eq!(
            resolve_range(3, 0, 3, 80, 80),
            Some(BlockRange {
                start_line: 3,
                start_col: 0,
                end_line: 3,
                end_col: 79,
            })
        );
        assert_eq!(resolve_range(1, 5, 1, 6, 80).unwrap().end_col, 5);
    }
}
