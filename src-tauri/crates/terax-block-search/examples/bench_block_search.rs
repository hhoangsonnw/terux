use std::convert::Infallible;
use std::hint::black_box;
use std::time::Instant;

use terax_block_search::{search_block_lines, BlockRange, MAX_BLOCK_SEARCH_MATCHES};

struct Scenario {
    name: &'static str,
    lines: u32,
    cols: u16,
    query: &'static str,
    dense: bool,
    iterations: usize,
}

fn build_corpus(lines: u32, cols: u16, dense: bool) -> Vec<Vec<String>> {
    let mut grid = Vec::with_capacity(lines as usize);
    for line in 0..lines {
        let text = if dense && line % 3 == 0 {
            format!("src/module_{line}.rs:12:4: warning: unused variable `err_{line}`")
        } else if !dense && (line == lines / 4 || line == lines / 2 || line + 1 == lines) {
            format!("error[E0308]: mismatched types in src/core/engine.rs:{line}:9")
        } else {
            format!(
                "   Compiling terax-core v0.9.0 (/workspace/src-tauri/crates/terax-{})",
                line % 17
            )
        };
        let mut row = Vec::with_capacity(cols as usize);
        for ch in text.chars().take(cols as usize) {
            row.push(ch.to_string());
        }
        while row.len() < cols as usize {
            row.push(" ".to_string());
        }
        grid.push(row);
    }
    grid
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64) * p).floor() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let scenarios = [
        Scenario {
            name: "500x160 sparse (3 hits)",
            lines: 500,
            cols: 160,
            query: "ERROR[e0308]",
            dense: false,
            iterations: 80,
        },
        Scenario {
            name: "2000x160 sparse (3 hits)",
            lines: 2_000,
            cols: 160,
            query: "ERROR[e0308]",
            dense: false,
            iterations: 50,
        },
        Scenario {
            name: "2000x160 dense (500-hit cap)",
            lines: 2_000,
            cols: 160,
            query: "warning:",
            dense: true,
            iterations: 50,
        },
        Scenario {
            name: "10000x160 sparse (3 hits)",
            lines: 10_000,
            cols: 160,
            query: "ERROR[e0308]",
            dense: false,
            iterations: 20,
        },
    ];

    println!("terax-block-search benchmark (release)");
    println!("{:-<96}", "");
    for s in scenarios {
        let grid = build_corpus(s.lines, s.cols, s.dense);
        let range = BlockRange {
            start_line: 0,
            start_col: 0,
            end_line: s.lines - 1,
            end_col: s.cols - 1,
        };

        for _ in 0..5 {
            let hits = search_block_lines::<_, Infallible>(
                range,
                s.cols,
                s.query,
                MAX_BLOCK_SEARCH_MATCHES,
                |line, col, out| {
                    out.push_str(&grid[line as usize][col as usize]);
                    Ok(())
                },
            )
            .unwrap();
            black_box(serde_json::to_string(&hits).unwrap());
        }

        let mut rust_ms = Vec::with_capacity(s.iterations);
        let mut match_count = 0usize;
        let mut rust_payload_bytes = 0usize;
        for _ in 0..s.iterations {
            let t0 = Instant::now();
            let hits = search_block_lines::<_, Infallible>(
                range,
                s.cols,
                s.query,
                MAX_BLOCK_SEARCH_MATCHES,
                |line, col, out| {
                    out.push_str(&grid[line as usize][col as usize]);
                    Ok(())
                },
            )
            .unwrap();
            match_count = hits.len();
            let payload = serde_json::to_string(&hits).unwrap();
            rust_payload_bytes = payload.len();
            black_box(payload);
            rust_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        rust_ms.sort_by(f64::total_cmp);

        // Legacy Rust side of NativeIntent::Lines: clone cell strings into 128-line batches + JSON serialize.
        let batch_size = (8192usize / usize::from(s.cols)).clamp(1, 128);
        let mut legacy_rust_ms = Vec::with_capacity(s.iterations);
        let mut legacy_payload_bytes = 0usize;
        for _ in 0..s.iterations {
            let t0 = Instant::now();
            let mut total_bytes = 0usize;
            let mut start = 0usize;
            while start < s.lines as usize {
                let end = (start + batch_size).min(s.lines as usize);
                let batch: Vec<Vec<String>> = (start..end)
                    .map(|r| grid[r].to_vec())
                    .collect();
                let json = serde_json::to_string(&batch).unwrap();
                total_bytes += json.len();
                black_box(json);
                start = end;
            }
            legacy_payload_bytes = total_bytes;
            legacy_rust_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        legacy_rust_ms.sort_by(f64::total_cmp);

        let med_rust = percentile(&rust_ms, 0.5);
        let p95_rust = percentile(&rust_ms, 0.95);
        let med_legacy = percentile(&legacy_rust_ms, 0.5);
        let mcells_s = (f64::from(s.lines) * f64::from(s.cols)) / (med_rust * 1000.0);

        println!(
            "{:<28} | hits={:<3} | rust med={:>6.3} ms p95={:>6.3} ms ({:>6.1} MCells/s) | rust_json={:>5} B | legacy_lines_rust med={:>6.3} ms json={:>7} B",
            s.name,
            match_count,
            med_rust,
            p95_rust,
            mcells_s,
            rust_payload_bytes,
            med_legacy,
            legacy_payload_bytes
        );
    }
}
