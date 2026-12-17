use std::hint::black_box;
use std::time::Instant;

use terax_glyphs::{GlyphRenderer, SpriteSpec};

fn eager_all() -> Vec<u32> {
    let mut cps = Vec::with_capacity(434);
    cps.extend(0x2500u32..=0x259f);
    cps.extend(0x2800u32..=0x28ff);
    cps.extend(0xe0b0u32..=0xe0bf);
    cps.push(0xe0d2);
    cps.push(0xe0d4);
    cps
}

fn polygons_only() -> Vec<u32> {
    let mut cps = Vec::with_capacity(25);
    cps.extend(0x256du32..=0x2573);
    cps.extend(0xe0b0u32..=0xe0bf);
    cps.push(0xe0d2);
    cps.push(0xe0d4);
    cps
}

fn tui_hot_32() -> Vec<u32> {
    let mut cps = Vec::with_capacity(32);
    cps.extend([
        0x2500, 0x2502, 0x250c, 0x2510, 0x2514, 0x2518, 0x251c, 0x2524, 0x252c, 0x2534, 0x253c,
        0x2550, 0x2551, 0x256d, 0x256e, 0x256f, 0x2570, 0x2580, 0x2584, 0x2588, 0x258c, 0x2590,
        0x2591, 0x2592, 0x2593, 0x2800, 0x2801, 0x2803, 0x28ff, 0xe0b0, 0xe0b2, 0xe0b4,
    ]);
    cps
}

fn bench_set(name: &str, cps: &[u32], spec: SpriteSpec, iters: usize) {
    let mut renderer = Box::new(GlyphRenderer::new());
    let mut sum = 0u64;
    for _ in 0..10 {
        for &cp in cps {
            if let Some(p) = renderer.render(black_box(cp), spec) {
                sum = sum.wrapping_add(p[0] as u64);
            }
        }
    }

    let mut ns = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        for &cp in cps {
            if let Some(p) = renderer.render(black_box(cp), spec) {
                sum = sum.wrapping_add(p[p.len() / 2] as u64);
            }
        }
        ns.push(start.elapsed().as_nanos() as f64);
    }
    black_box(sum);

    ns.sort_by(f64::total_cmp);
    let med_us = ns[iters / 2] / 1_000.0;
    let per_glyph_us = med_us / cps.len() as f64;
    let per_sec = cps.len() as f64 / (med_us / 1_000_000.0);
    println!(
        "{name:<24} glyphs={:>3} cell={}x{}+{} median={med_us:>8.2} us  ({per_glyph_us:>5.2} us/glyph, {per_sec:>10.0} glyphs/s)",
        cps.len(),
        spec.width,
        spec.height,
        spec.thickness
    );
}

fn main() {
    let all = eager_all();
    let polys = polygons_only();
    let hot = tui_hot_32();

    bench_set(
        "eager_all_434_17x37",
        &all,
        SpriteSpec {
            width: 17,
            height: 37,
            thickness: 2,
        },
        300,
    );
    bench_set(
        "polygons_25_20x42",
        &polys,
        SpriteSpec {
            width: 20,
            height: 42,
            thickness: 3,
        },
        400,
    );
    bench_set(
        "tui_hot_32_10x21",
        &hot,
        SpriteSpec {
            width: 10,
            height: 21,
            thickness: 2,
        },
        600,
    );
}
