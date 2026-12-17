use std::hint::black_box;
use std::time::Instant;

use serde::Serialize;
use serde_json::{json, Value};
use terax_frame_meta::{
    encode_metadata, FrameEvent, FrameMarker, FrameMetadata, FrameSearchMatch, FrameSearchStatus,
    FrameSelection,
};

struct Scenario {
    name: &'static str,
    marker_count: usize,
    match_count: usize,
    with_selection: bool,
    event_count: usize,
    iterations: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LegacyTrailer<'a> {
    #[serde(flatten)]
    state: &'a Value,
    event_start: u64,
    events: Vec<&'a Value>,
}

fn build_typed(s: &Scenario) -> (FrameMetadata, Vec<FrameEvent>) {
    let markers = (0..s.marker_count)
        .map(|i| FrameMarker {
            id: i as u32 + 1,
            line: (i as u32) * 3,
            column: (i % 80) as u16,
        })
        .collect();
    let search_matches = (0..s.match_count)
        .map(|i| FrameSearchMatch {
            row: (i % 40) as u16,
            start_column: ((i * 5) % 100) as u16,
            end_column: ((i * 5) % 100 + 6) as u16,
            selected: i == 0,
        })
        .collect();
    let events = (0..s.event_count)
        .map(|i| match i % 3 {
            0 => FrameEvent::PromptStart {
                marker: Some(i as u32 + 1),
            },
            1 => FrameEvent::EndOfInput {
                command: "cargo test --locked".into(),
                marker: Some(i as u32 + 1),
            },
            _ => FrameEvent::EndOfCommand {
                exit_code: Some(0),
                marker: Some(i as u32 + 1),
            },
        })
        .collect();
    let meta = FrameMetadata {
        modes: vec![1, 7, 12, 25, 1000, 1006, 2004],
        ansi_modes: vec![4],
        kitty_flags: 1,
        offset: 0,
        history: 4500,
        origin: 4500,
        cursor_line: 4538,
        cursor_column: 24,
        markers,
        search: FrameSearchStatus {
            active: s.match_count > 0,
            pending: false,
            complete: true,
            generation: 3,
            total_matches: s.match_count as u32,
            selected_index: if s.match_count > 0 { 0 } else { -1 },
        },
        search_matches,
        selection: s.with_selection.then_some(FrameSelection {
            anchor_line: 4510,
            anchor_column: 4,
            focus_line: 4522,
            focus_column: 48,
            rectangular: false,
        }),
        selection_seq: 9,
    };
    (meta, events)
}

fn build_legacy_json(meta: &FrameMetadata, events: &[FrameEvent]) -> (Value, Vec<Value>) {
    let markers: Vec<Value> = meta
        .markers
        .iter()
        .map(|m| json!({"id": m.id, "line": m.line, "column": m.column}))
        .collect();
    let search_matches: Vec<Value> = meta
        .search_matches
        .iter()
        .map(|m| {
            json!({
                "row": m.row,
                "startColumn": m.start_column,
                "endColumn": m.end_column,
                "selected": m.selected,
            })
        })
        .collect();
    let search = json!({
        "active": meta.search.active,
        "pending": meta.search.pending,
        "complete": meta.search.complete,
        "generation": meta.search.generation,
        "totalMatches": meta.search.total_matches,
        "selectedIndex": meta.search.selected_index,
    });
    let selection = meta.selection.map(|s| {
        json!({
            "anchor": {"line": s.anchor_line, "column": s.anchor_column},
            "focus": {"line": s.focus_line, "column": s.focus_column},
            "rectangular": s.rectangular,
        })
    });
    let state = json!({
        "modes": meta.modes,
        "ansiModes": meta.ansi_modes,
        "kittyFlags": meta.kitty_flags,
        "history": meta.history,
        "offset": meta.offset,
        "origin": meta.origin,
        "cursorLine": meta.cursor_line,
        "cursorColumn": meta.cursor_column,
        "markers": markers,
        "search": search,
        "searchMatches": search_matches,
        "selection": selection,
        "selectionSeq": meta.selection_seq,
    });
    let event_values = events
        .iter()
        .map(|ev| match ev {
            FrameEvent::PromptStart { marker } => {
                let mut v = json!({"type": "prompt-start"});
                if let Some(m) = marker {
                    v["marker"] = json!(m);
                }
                v
            }
            FrameEvent::EndOfInput { command, marker } => {
                let mut v = json!({"type": "end-of-input", "command": command});
                if let Some(m) = marker {
                    v["marker"] = json!(m);
                }
                v
            }
            FrameEvent::EndOfCommand { exit_code, marker } => {
                let mut v = json!({"type": "end-of-command", "exitCode": exit_code});
                if let Some(m) = marker {
                    v["marker"] = json!(m);
                }
                v
            }
            _ => json!({"type": "bell"}),
        })
        .collect();
    (state, event_values)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64) * p).floor() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let scenarios = [
        Scenario {
            name: "streaming_plain (0 markers, 0 spans)",
            marker_count: 0,
            match_count: 0,
            with_selection: false,
            event_count: 0,
            iterations: 500,
        },
        Scenario {
            name: "blocks_400_markers (400 markers, 2 ev)",
            marker_count: 400,
            match_count: 0,
            with_selection: false,
            event_count: 2,
            iterations: 200,
        },
        Scenario {
            name: "blocks_2048_markers (2048 markers, sel)",
            marker_count: 2048,
            match_count: 0,
            with_selection: true,
            event_count: 0,
            iterations: 100,
        },
        Scenario {
            name: "search_2048_spans (2048 spans, 500 mk)",
            marker_count: 500,
            match_count: 2048,
            with_selection: false,
            event_count: 0,
            iterations: 100,
        },
    ];

    println!("terax-frame-meta encode benchmark (release)");
    println!("{:-<108}", "");
    for s in scenarios {
        let (prev_meta, _) = build_typed(&s);
        let (prev_json, _) = build_legacy_json(&prev_meta, &[]);
        let mut buf = Vec::with_capacity(128 * 1024);

        for _ in 0..20 {
            let (meta, events) = build_typed(&s);
            buf.clear();
            encode_metadata(&meta, 1, events.iter(), &mut buf).unwrap();
            black_box((meta == prev_meta, buf.len()));
            let (j_state, j_events) = build_legacy_json(&meta, &events);
            buf.clear();
            serde_json::to_writer(
                &mut buf,
                &LegacyTrailer {
                    state: &j_state,
                    event_start: 1,
                    events: j_events.iter().collect(),
                },
            )
            .unwrap();
            black_box((j_state == prev_json, buf.len()));
        }

        let mut bin_ms = Vec::with_capacity(s.iterations);
        let mut json_ms = Vec::with_capacity(s.iterations);
        let mut bin_bytes = 0usize;
        let mut json_bytes = 0usize;

        for _ in 0..s.iterations {
            let t0 = Instant::now();
            let (meta, events) = build_typed(&s);
            let same = meta == prev_meta;
            buf.clear();
            encode_metadata(&meta, 1, events.iter(), &mut buf).unwrap();
            bin_bytes = buf.len();
            black_box((same, buf.as_ptr()));
            bin_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let (j_state, j_events) = build_legacy_json(&meta, &events);
            let j_same = j_state == prev_json;
            buf.clear();
            serde_json::to_writer(
                &mut buf,
                &LegacyTrailer {
                    state: &j_state,
                    event_start: 1,
                    events: j_events.iter().collect(),
                },
            )
            .unwrap();
            json_bytes = buf.len();
            black_box((j_same, buf.as_ptr()));
            json_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        }

        bin_ms.sort_by(f64::total_cmp);
        json_ms.sort_by(f64::total_cmp);
        let med_bin = percentile(&bin_ms, 0.5);
        let p95_bin = percentile(&bin_ms, 0.95);
        let med_json = percentile(&json_ms, 0.5);
        let p95_json = percentile(&json_ms, 0.95);

        println!(
            "{:<40} | bin med={:>6.3} ms p95={:>6.3} ms ({:>5} B) | json med={:>6.3} ms p95={:>6.3} ms ({:>6} B) | {:.1}x faster, {:.1}x smaller",
            s.name,
            med_bin,
            p95_bin,
            bin_bytes,
            med_json,
            p95_json,
            json_bytes,
            med_json / med_bin,
            json_bytes as f64 / bin_bytes as f64,
        );
    }
}
