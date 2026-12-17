use super::*;
use crate::modules::pty::presentation::PresentationClass::Focused;

#[test]
fn semantic_events_survive_partial_delivery_and_retire_after_final_ack() {
    let mut model = NativeModel::new(12, 4, None, false).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    queue.set_native_visible(true, Instant::now());
    model.feed(b"\x1b]7;file:///tmp/work\x07", &queue);
    model.capture(&queue, false).unwrap();
    assert_eq!(model.events.len(), 1);
    let (first_end, _) = model.event_delivery.unwrap();
    queue.native_control(Instant::now(), Focused, |_| true);
    assert_eq!(
        queue.take_into(&mut Vec::new(), 17, Instant::now()),
        Some((0, 17))
    );
    queue.acknowledge(17).unwrap();

    // Simulate dropping the remaining response or hiding before it arrived.
    queue.set_native_visible(false, Instant::now());
    queue.set_native_visible(true, Instant::now());
    model.capture(&queue, false).unwrap();
    assert_eq!(model.event_start, 1);
    assert_eq!(model.events.len(), 1);
    let (end, count) = model.event_delivery.unwrap();
    assert_eq!(count, 1);
    assert!(end > first_end);
    let mut controls = Vec::new();
    queue.native_control(Instant::now(), Focused, |control| {
        controls.push(control);
        true
    });
    assert!(matches!(
        controls.as_slice(),
        [crate::modules::pty::queue::NativeControl::Reset(17)]
    ));
    let (offset, size) = queue
        .take_into(&mut Vec::new(), usize::MAX, Instant::now())
        .unwrap();
    assert_eq!(offset + size as u64, end);
    queue.acknowledge(end).unwrap();

    model.feed(b"\x07", &queue);
    assert_eq!(model.event_start, 2);
    assert_eq!(model.events.len(), 1);
    assert_eq!(
        model.events.front().unwrap().1,
        terax_frame_meta::FrameEvent::Bell
    );
}

#[test]
fn synchronized_output_waits_for_release_or_one_second() {
    let mut model = NativeModel::new(12, 4, None, false).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    let start = Instant::now();
    queue.set_native_visible(true, start);
    model.feed(b"\x1b[?2026hheld", &queue);
    model.capture(&queue, false).unwrap();
    assert_eq!(queue.summary().pending_len, 0);
    let until = model.held_until.unwrap();
    assert!(until >= start + HOLD_TIMEOUT);
    let wake = queue.native_control(until - Duration::from_millis(1), Focused, |control| {
        !matches!(control, crate::modules::pty::queue::NativeControl::Dirty)
    });
    assert_eq!(wake, Some(until));
    model.feed(b"\x1b[?2026l", &queue);
    model.capture(&queue, false).unwrap();
    assert!(queue.summary().pending_len > 0);
}

#[test]
fn identical_updates_send_no_native_frame_but_rows_cursor_modes_and_events_still_deliver() {
    let mut model = NativeModel::new(12, 4, None, false).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    queue.set_native_visible(true, Instant::now());
    let take = |model: &mut NativeModel, input: &[u8]| {
        model.feed(input, &queue);
        let now = Instant::now() + Duration::from_millis(16);
        queue.native_control(now, Focused, |_| true);
        model.capture_at(&queue, false, now).unwrap();
        let mut bytes = Vec::new();
        if let Some((offset, count)) = queue.take_into(&mut bytes, usize::MAX, now) {
            queue.acknowledge(offset + count as u64).unwrap();
        }
        bytes
    };
    assert!(!take(&mut model, b"A\r").is_empty());
    let identical_bytes: usize = (0..64).map(|_| take(&mut model, b"A\r").len()).sum();
    assert_eq!(identical_bytes, 0);

    // Both glyphs are already in the dictionary. Replacing the row while
    // restoring the cursor only needs one binary row, with no JSON trailer.
    let changed = take(&mut model, b"B\r");
    assert_eq!(changed.len(), 42 + 16 + 10 + 12 * 16);
    let reused_glyph = take(&mut model, b"A\r");
    assert_eq!(reused_glyph.len(), 42 + 10 + 12 * 16);
    assert_eq!(
        u16::from_le_bytes(reused_glyph[36..38].try_into().unwrap()),
        1
    );

    let cursor = take(&mut model, b"\x1b[4 q");
    assert_eq!(cursor.len(), 42, "cursor-only change has no row damage");
    let mode = take(&mut model, b"\x1b[?2004h");
    assert_eq!(u16::from_le_bytes(mode[36..38].try_into().unwrap()), 0);
    let metadata = terax_frame_meta::decode_metadata(&mode[46..]).unwrap();
    assert!(metadata.metadata.modes.contains(&2004));

    let bell = take(&mut model, b"\x07");
    let metadata = terax_frame_meta::decode_metadata(&bell[46..]).unwrap();
    assert_eq!(metadata.events, vec![terax_frame_meta::FrameEvent::Bell]);
    assert!(
        take(&mut model, b"\x00").is_empty(),
        "ACK alone has no damage"
    );
}

#[test]
fn block_search_matches_marker_range_and_respects_bounds() {
    let mut model = NativeModel::new(16, 6, None, true).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    queue.set_native_visible(true, Instant::now());
    model.feed(
        b"\x1b]133;C;cmd\x07skip err\r\nNEEDLE\r\n\xe6\x97\xa5\xe6\x9c\xac\r\ntail err\x1b]133;D;0\x07after err",
        &queue,
    );
    let markers = model.terminal.marker_positions();
    let start_marker = markers[0].0;
    let end_marker = markers[1].0;

    let raw = model
        .intent(NativeIntent::BlockSearch {
            start_marker,
            end_marker: Some(end_marker),
            query: "needle".into(),
            max_matches: None,
        })
        .unwrap()
        .unwrap();
    let hits: Vec<terax_block_search::BlockMatch> = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        hits,
        vec![terax_block_search::BlockMatch {
            line: 1,
            col: 0,
            len: 6,
        }]
    );

    let wide_raw = model
        .intent(NativeIntent::BlockSearch {
            start_marker,
            end_marker: Some(end_marker),
            query: "\u{65e5}\u{672c}".into(),
            max_matches: None,
        })
        .unwrap()
        .unwrap();
    let wide_hits: Vec<terax_block_search::BlockMatch> = serde_json::from_str(&wide_raw).unwrap();
    assert_eq!(
        wide_hits,
        vec![terax_block_search::BlockMatch {
            line: 2,
            col: 0,
            len: 4,
        }]
    );

    let clipped_raw = model
        .intent(NativeIntent::BlockSearch {
            start_marker,
            end_marker: Some(end_marker),
            query: "err".into(),
            max_matches: Some(1),
        })
        .unwrap()
        .unwrap();
    let clipped_hits: Vec<terax_block_search::BlockMatch> =
        serde_json::from_str(&clipped_raw).unwrap();
    assert_eq!(
        clipped_hits,
        vec![terax_block_search::BlockMatch {
            line: 0,
            col: 5,
            len: 3,
        }]
    );

    let empty = model
        .intent(NativeIntent::BlockSearch {
            start_marker,
            end_marker: Some(end_marker),
            query: String::new(),
            max_matches: None,
        })
        .unwrap();
    assert_eq!(empty.as_deref(), Some("[]"));
}

#[test]
fn binary_metadata_encodes_modes_markers_selection_search_and_events() {
    let mut model = NativeModel::new(16, 4, None, true).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    queue.set_native_visible(true, Instant::now());
    model.feed(
        b"\x1b]7;file:///tmp/app\x07\x1b]133;C;run\x07hello needle\r\n\x1b]133;D;0\x07",
        &queue,
    );
    model
        .intent(NativeIntent::Selection {
            selection: Some(crate::modules::pty::native::BufferSelection {
                anchor: crate::modules::pty::native::BufferPoint { line: 0, column: 0 },
                focus: crate::modules::pty::native::BufferPoint { line: 0, column: 4 },
                rectangular: false,
            }),
            seq: 3,
        })
        .unwrap();
    model
        .intent(NativeIntent::Search {
            query: "needle".into(),
        })
        .unwrap();

    let now = Instant::now() + Duration::from_millis(16);
    queue.native_control(now, Focused, |_| true);
    model.capture_at(&queue, false, now).unwrap();
    let mut bytes = Vec::new();
    let (offset, count) = queue.take_into(&mut bytes, usize::MAX, now).unwrap();
    queue.acknowledge(offset + count as u64).unwrap();

    // Locate the metadata trailer right after the TVT frame sections.
    let meta_start = bytes
        .windows(4)
        .rposition(|window| window == terax_frame_meta::BINARY_META_MAGIC)
        .expect("binary metadata trailer");
    let decoded_len = u32::from_le_bytes(bytes[meta_start - 4..meta_start].try_into().unwrap());
    assert_eq!(meta_start + decoded_len as usize, bytes.len());
    let decoded = terax_frame_meta::decode_metadata(&bytes[meta_start..]).unwrap();
    assert_eq!(decoded.metadata.markers.len(), 2);
    assert!(decoded.metadata.selection.is_some());
    assert_eq!(decoded.metadata.selection_seq, 3);
    assert!(decoded.metadata.search.active);
    assert_eq!(decoded.metadata.search_matches.len(), 1);
    assert_eq!(decoded.events.len(), 3);

    let mut json_bytes = Vec::new();
    terax_frame_meta::encode_metadata_json(
        &decoded.metadata,
        decoded.event_start,
        decoded.events.iter(),
        &mut json_bytes,
    )
    .unwrap();
    let json_value: serde_json::Value = serde_json::from_slice(&json_bytes).unwrap();
    assert_eq!(json_value["markers"].as_array().unwrap().len(), 2);
    assert_eq!(json_value["searchMatches"].as_array().unwrap().len(), 1);
    assert_eq!(json_value["selectionSeq"], 3);
}

#[test]
fn selection_metadata_preserves_anchor_and_focus_orientation_across_all_drag_directions() {
    use crate::modules::pty::native::{BufferPoint, BufferSelection};

    let mut model = NativeModel::new(16, 6, None, false).unwrap();
    let queue = OutputQueue::new(None);
    queue.enable_native();
    queue.set_native_visible(true, Instant::now());
    model.feed(
        b"row zero line 0\r\nrow one line 01\r\nrow two line 02\r\nrow three line3\r\n",
        &queue,
    );

    let capture_selection = |model: &mut NativeModel,
                             anchor: (u32, u16),
                             focus: (u32, u16),
                             rectangular: bool,
                             seq: u32| {
        model
            .intent(NativeIntent::Selection {
                selection: Some(BufferSelection {
                    anchor: BufferPoint {
                        line: anchor.0,
                        column: anchor.1,
                    },
                    focus: BufferPoint {
                        line: focus.0,
                        column: focus.1,
                    },
                    rectangular,
                }),
                seq,
            })
            .unwrap();
        let meta = model.metadata().unwrap().0;
        meta.selection
    };

    // Upward multi-line selection (bottom-to-top).
    let upward = capture_selection(&mut model, (3, 8), (1, 2), false, 1).expect("upward");
    assert_eq!(upward.anchor_line, 3);
    assert_eq!(upward.anchor_column, 8);
    assert_eq!(upward.focus_line, 1);
    assert_eq!(upward.focus_column, 2);
    assert!(!upward.rectangular);

    // Same-line right-to-left selection.
    let rtl = capture_selection(&mut model, (2, 10), (2, 3), false, 2).expect("rtl");
    assert_eq!(rtl.anchor_line, 2);
    assert_eq!(rtl.anchor_column, 10);
    assert_eq!(rtl.focus_line, 2);
    assert_eq!(rtl.focus_column, 3);

    // Reversed rectangular quadrants.
    let rect_up_right =
        capture_selection(&mut model, (3, 2), (1, 9), true, 3).expect("rect up right");
    assert_eq!(rect_up_right.anchor_line, 3);
    assert_eq!(rect_up_right.anchor_column, 2);
    assert_eq!(rect_up_right.focus_line, 1);
    assert_eq!(rect_up_right.focus_column, 9);
    assert!(rect_up_right.rectangular);

    let rect_down_left =
        capture_selection(&mut model, (1, 9), (3, 2), true, 4).expect("rect down left");
    assert_eq!(rect_down_left.anchor_line, 1);
    assert_eq!(rect_down_left.anchor_column, 9);
    assert_eq!(rect_down_left.focus_line, 3);
    assert_eq!(rect_down_left.focus_column, 2);
    assert!(rect_down_left.rectangular);

    model
        .intent(NativeIntent::Selection {
            selection: None,
            seq: 5,
        })
        .unwrap();
    assert!(model.metadata().unwrap().0.selection.is_none());
}
