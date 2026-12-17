use std::hint::black_box;
use std::time::Instant;

use terax_state::explorer::{resolve_entry_icons, EntryKind};

fn build_monorepo_entries(count: usize) -> Vec<(String, EntryKind)> {
    let sample = [
        ("src", EntryKind::Dir),
        ("components", EntryKind::Dir),
        ("tests", EntryKind::Dir),
        ("node_modules", EntryKind::Dir),
        ("target", EntryKind::Dir),
        ("scripts", EntryKind::Dir),
        ("unknown-workdir", EntryKind::Dir),
        ("FileExplorer.tsx", EntryKind::File),
        ("FileExplorer.test.tsx", EntryKind::File),
        ("session.test.ts", EntryKind::File),
        ("bindings.ts", EntryKind::File),
        ("lib.rs", EntryKind::File),
        ("Cargo.toml", EntryKind::File),
        ("Cargo.lock", EntryKind::File),
        ("package.json", EntryKind::File),
        ("tsconfig.json", EntryKind::File),
        ("Dockerfile", EntryKind::File),
        ("README.md", EntryKind::File),
        ("styles.module.css", EntryKind::File),
        ("custom.unknownext", EntryKind::File),
    ];
    (0..count)
        .map(|i| {
            let (name, kind) = sample[i % sample.len()];
            (name.to_owned(), kind)
        })
        .collect()
}

fn main() {
    let entries = build_monorepo_entries(10_000);
    // Warm up caches
    for (name, kind) in &entries {
        black_box(resolve_entry_icons(name, *kind));
    }

    let rounds = 200;
    let start = Instant::now();
    for _ in 0..rounds {
        for (name, kind) in &entries {
            black_box(resolve_entry_icons(name, *kind));
        }
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let per_tree_ms = elapsed_ms / rounds as f64;
    let throughput = (entries.len() as f64) / (per_tree_ms / 1000.0);
    println!(
        "Rust explorer::resolve_entry_icons (10,000 entries): {:.4} ms/tree ({:.2}M entries/s)",
        per_tree_ms,
        throughput / 1_000_000.0
    );
}
