use std::hint::black_box;
use std::io::Read;
use std::time::Instant;

use terax_markdown::parse_markdown;

fn build_doc(sections: usize, include_raw_html: bool) -> String {
    let mut out = String::with_capacity(sections * 512);
    for i in 0..sections {
        out.push_str(&format!("## Section {i}\n\n"));
        out.push_str(
            "Paragraph with **strong**, ~~strike~~, `inline()`, and [guide](./doc.md#part).\n\n",
        );
        out.push_str("- [x] Verified task\n- [ ] Pending task\n\n");
        out.push_str(
            "| Name | Alignment | Count |\n| :--- | :---: | ---: |\n| item | center | 42 |\n\n",
        );
        out.push_str("```rust\nfn work() -> usize { 42 }\n```\n\n");
        if include_raw_html && i % 4 == 0 {
            out.push_str("<details><summary>Details</summary>Nested HTML block</details>\n\n");
        }
    }
    out
}

fn bench_workload(name: &str, input: &str, iters: usize) {
    for _ in 0..5 {
        let tree = parse_markdown(black_box(input));
        let json = serde_json::to_string(black_box(&tree)).expect("serialize");
        black_box(json);
    }

    let mut parse_ns = Vec::with_capacity(iters);
    let mut json_ns = Vec::with_capacity(iters);
    let mut json_bytes = 0usize;

    for _ in 0..iters {
        let t0 = Instant::now();
        let tree = parse_markdown(black_box(input));
        let t1 = Instant::now();
        let json = serde_json::to_string(black_box(&tree)).expect("serialize");
        let t2 = Instant::now();
        json_bytes = json.len();
        black_box(json);
        parse_ns.push(t1.duration_since(t0).as_nanos() as f64);
        json_ns.push(t2.duration_since(t1).as_nanos() as f64);
    }

    parse_ns.sort_by(f64::total_cmp);
    json_ns.sort_by(f64::total_cmp);
    let p_med_ms = parse_ns[iters / 2] / 1e6;
    let j_med_ms = json_ns[iters / 2] / 1e6;
    let total_ms = p_med_ms + j_med_ms;
    let mb_s = (input.len() as f64 / (1024.0 * 1024.0)) / (p_med_ms / 1000.0);

    println!(
        "{name:<22} in={:>7} B  json={:>8} B  parse={p_med_ms:.3} ms  json={j_med_ms:.3} ms  total={total_ms:.3} ms  throughput={mb_s:.1} MB/s",
        input.len(),
        json_bytes
    );
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--parse-stdin") {
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .expect("read markdown stdin");
        let tree = parse_markdown(&input);
        println!(
            "{}",
            serde_json::to_string(&tree).expect("serialize hast json")
        );
        return;
    }

    let small = build_doc(6, true);
    let medium = build_doc(140, false);
    let large = build_doc(700, true);

    bench_workload("small_readme_2kb", &small, 200);
    bench_workload("medium_gfm_50kb", &medium, 80);
    bench_workload("large_mixed_250kb", &large, 30);
}
