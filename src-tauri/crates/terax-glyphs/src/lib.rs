#![cfg_attr(target_arch = "wasm32", no_std)]

mod block_elements;
mod box_drawing;
mod mask;
mod math;
mod powerline;

pub use mask::MAX_DIM;

use crate::block_elements::{draw_block_element, draw_braille, is_block_element, is_braille};
use crate::box_drawing::{draw_box_drawing, is_box_drawing};
use crate::mask::SpriteMask;
use crate::powerline::{draw_powerline, is_powerline};

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SpriteSpec {
    pub width: u32,
    pub height: u32,
    pub thickness: u32,
}

#[inline]
pub fn is_eager_builtin_glyph(codepoint: u32) -> bool {
    codepoint >= 0x2500
        && (is_box_drawing(codepoint)
            || is_block_element(codepoint)
            || is_braille(codepoint)
            || is_powerline(codepoint))
}

pub struct GlyphRenderer {
    mask: SpriteMask,
}

impl Default for GlyphRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphRenderer {
    pub const fn new() -> Self {
        Self {
            mask: SpriteMask::new(),
        }
    }

    pub fn render(&mut self, codepoint: u32, spec: SpriteSpec) -> Option<&[u8]> {
        if spec.thickness == 0
            || spec.thickness > MAX_DIM as u32
            || !is_eager_builtin_glyph(codepoint)
        {
            return None;
        }
        if !self.mask.prepare(spec.width as usize, spec.height as usize) {
            return None;
        }
        if is_box_drawing(codepoint) {
            draw_box_drawing(&mut self.mask, spec, codepoint);
        } else if is_block_element(codepoint) {
            draw_block_element(&mut self.mask, spec, codepoint);
        } else if is_braille(codepoint) {
            draw_braille(&mut self.mask, spec, codepoint);
        } else {
            draw_powerline(&mut self.mask, spec, codepoint);
        }
        Some(self.mask.pixels())
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
compile_error!("terax-glyphs wasm assumes single-threaded linear memory");

#[cfg(target_arch = "wasm32")]
mod wasm_abi {
    use core::cell::UnsafeCell;

    use crate::{GlyphRenderer, SpriteSpec};

    struct WasmState(UnsafeCell<GlyphRenderer>);

    // Linear memory on wasm32 without atomics has a single thread of execution.
    unsafe impl Sync for WasmState {}

    static WASM_RENDERER: WasmState = WasmState(UnsafeCell::new(GlyphRenderer::new()));

    #[no_mangle]
    pub extern "C" fn glyph_buf_ptr() -> *const u8 {
        let renderer = WASM_RENDERER.0.get();
        unsafe { core::ptr::addr_of!((*renderer).mask.data).cast::<u8>() }
    }

    #[no_mangle]
    pub extern "C" fn render_builtin_glyph(
        codepoint: u32,
        width: u32,
        height: u32,
        thickness: u32,
    ) -> u32 {
        let renderer = unsafe { &mut *WASM_RENDERER.0.get() };
        let spec = SpriteSpec {
            width,
            height,
            thickness,
        };
        match renderer.render(codepoint, spec) {
            Some(pixels) => pixels.len() as u32,
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{ceil_f64, hypot_f64, js_round, sqrt_f64};
    use std::sync::Mutex;

    // Host test threads have a 2 MiB stack in debug builds while SpriteMask is ~590 KiB.
    static TEST_RENDERER: Mutex<GlyphRenderer> = Mutex::new(GlyphRenderer::new());

    const CELLS: [(u32, u32, u32); 10] = [
        (7, 15, 1),
        (8, 16, 1),
        (8, 16, 2),
        (9, 19, 1),
        (9, 19, 2),
        (10, 21, 2),
        (17, 37, 2),
        (17, 37, 3),
        (20, 42, 2),
        (20, 42, 3),
    ];

    fn render_art(r: &mut GlyphRenderer, ch: char, w: u32, h: u32, t: u32) -> Vec<String> {
        let pixels = r
            .render(
                ch as u32,
                SpriteSpec {
                    width: w,
                    height: h,
                    thickness: t,
                },
            )
            .expect("builtin glyph")
            .to_vec();
        (0..h as usize)
            .map(|y| {
                pixels[y * w as usize..(y + 1) * w as usize]
                    .iter()
                    .map(|&v| match v {
                        0 => '.',
                        255 => '#',
                        64 => '1',
                        128 => '2',
                        192 => '3',
                        _ => '?',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn core_math_matches_std_float_operations() {
        for &x in &[
            -10.7,
            -1.5,
            -0.25,
            0.0,
            0.25,
            0.5,
            0.49999999999999994,
            3.5,
            127.999,
            1024.0,
        ] {
            assert_eq!(crate::math::floor_f64(x), x.floor(), "floor({x})");
            assert_eq!(ceil_f64(x), x.ceil(), "ceil({x})");
            if x >= 0.0 {
                assert!(
                    (sqrt_f64(x) - x.sqrt()).abs() <= 2.0 * f64::EPSILON,
                    "sqrt({x}): {} vs {}",
                    sqrt_f64(x),
                    x.sqrt()
                );
            }
        }
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(js_round(0.5), 1.0);
        assert!((hypot_f64(3.0, 4.0) - 5.0).abs() < 1e-14);
        assert!((hypot_f64(-1e-9, 2.0) - 2.0f64.hypot(-1e-9)).abs() < 1e-14);
    }

    #[test]
    fn sprite_mask_primitives_match_exact_geometry() {
        let mut r = TEST_RENDERER.lock().expect("lock test renderer");
        let mask = &mut r.mask;
        assert!(mask.prepare(8, 8));
        mask.fill(&[0.0, 0.0, 8.0, 0.0, 0.0, 8.0], &[], 255);
        assert_eq!(mask.data[0], 255);
        assert_eq!(mask.data[7], 128);
        assert_eq!(mask.data[7 * 8], 128);
        assert_eq!(mask.data[7 * 8 + 7], 0);

        assert!(mask.prepare(6, 6));
        mask.fill(
            &[0.0, 0.0, 6.0, 0.0, 6.0, 6.0, 0.0, 6.0],
            &[&[2.0, 2.0, 4.0, 2.0, 4.0, 4.0, 2.0, 4.0]],
            255,
        );
        let coverage_sum: usize = mask.pixels().iter().map(|&v| v as usize).sum();
        assert_eq!(coverage_sum, 32 * 255);
        assert_eq!(mask.pixels()[3 * 6 + 3], 0);
    }

    #[test]
    fn matches_ghostty_reference_pixel_art() {
        let mut r = TEST_RENDERER.lock().expect("lock test renderer");
        assert_eq!(
            render_art(&mut r, '┼', 9, 17, 1),
            [
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "#########",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
                "....#....",
            ]
        );
        assert_eq!(
            render_art(&mut r, '╬', 9, 17, 1),
            [
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "####.####",
                ".........",
                "####.####",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "...#.#...",
            ]
        );
        assert_eq!(
            render_art(&mut r, '┏', 11, 21, 2)[7..13],
            [
                "...........",
                "...########",
                "...########",
                "...########",
                "...########",
                "...####....",
            ]
        );
        assert_eq!(render_art(&mut r, '┄', 11, 21, 2)[9], "###.###.##.");
        assert_eq!(
            render_art(&mut r, '▙', 9, 17, 1),
            [
                "#####....",
                "#####....",
                "#####....",
                "#####....",
                "#####....",
                "#####....",
                "#####....",
                "#####....",
                "#########",
                "#########",
                "#########",
                "#########",
                "#########",
                "#########",
                "#########",
                "#########",
                "#########",
            ]
        );
        assert_eq!(
            render_art(&mut r, '⠿', 9, 17, 1),
            [
                ".........",
                ".##...##.",
                ".##...##.",
                ".........",
                ".........",
                ".##...##.",
                ".##...##.",
                ".........",
                ".........",
                ".##...##.",
                ".##...##.",
                ".........",
                ".........",
                ".........",
                ".........",
                ".........",
                ".........",
            ]
        );
    }

    #[test]
    fn renders_all_eager_codepoints_across_all_cell_sizes() {
        let mut r = TEST_RENDERER.lock().expect("lock test renderer");
        for (w, h, t) in CELLS {
            let mut drawn = 0usize;
            for (start, end) in [
                (0x2500u32, 0x259f),
                (0x2800, 0x28ff),
                (0xe0b0, 0xe0bf),
                (0xe0d2, 0xe0d4),
            ] {
                for cp in start..=end {
                    let Some(mask) = r.render(
                        cp,
                        SpriteSpec {
                            width: w,
                            height: h,
                            thickness: t,
                        },
                    ) else {
                        continue;
                    };
                    drawn += 1;
                    assert_eq!(mask.len(), (w * h) as usize);
                    if cp != 0x2800 {
                        assert!(mask.iter().any(|&v| v > 0), "U+{cp:x} at {w}x{h}");
                    }
                }
            }
            assert_eq!(drawn, 434);
        }
        assert!(r
            .render(
                0x41,
                SpriteSpec {
                    width: 8,
                    height: 16,
                    thickness: 1
                }
            )
            .is_none());
        assert!(r
            .render(
                0x2500,
                SpriteSpec {
                    width: (MAX_DIM + 1) as u32,
                    height: 16,
                    thickness: 1
                }
            )
            .is_none());
    }
}
