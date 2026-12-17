use crate::mask::SpriteMask;
use crate::math::js_round;
use crate::SpriteSpec;

const SHADE_LIGHT: u8 = 0x40;
const SHADE_MEDIUM: u8 = 0x80;
const SHADE_DARK: u8 = 0xc0;

const QUADRANTS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];

#[derive(Copy, Clone)]
enum HAlign {
    Left,
    Right,
}

#[derive(Copy, Clone)]
enum VAlign {
    Top,
    Bottom,
}

#[inline]
pub fn is_block_element(codepoint: u32) -> bool {
    (0x2580..=0x259f).contains(&codepoint)
}

#[inline]
pub fn is_braille(codepoint: u32) -> bool {
    (0x2800..=0x28ff).contains(&codepoint)
}

#[inline]
fn fraction_start(fraction: f64, size: u32) -> i32 {
    size as i32 - js_round((1.0 - fraction) * size as f64) as i32
}

#[inline]
fn fraction_end(fraction: f64, size: u32) -> i32 {
    js_round(fraction * size as f64) as i32
}

fn fill_fractions(mask: &mut SpriteMask, spec: SpriteSpec, x0: f64, x1: f64, y0: f64, y1: f64) {
    mask.box_fill(
        fraction_start(x0, spec.width),
        fraction_start(y0, spec.height),
        fraction_end(x1, spec.width),
        fraction_end(y1, spec.height),
        255,
    );
}

fn fill_block(
    mask: &mut SpriteMask,
    spec: SpriteSpec,
    h_align: HAlign,
    v_align: VAlign,
    w_frac: f64,
    h_frac: f64,
) {
    let w = js_round(spec.width as f64 * w_frac) as i32;
    let h = js_round(spec.height as f64 * h_frac) as i32;
    let x = match h_align {
        HAlign::Left => 0,
        HAlign::Right => spec.width as i32 - w,
    };
    let y = match v_align {
        VAlign::Top => 0,
        VAlign::Bottom => spec.height as i32 - h,
    };
    mask.box_fill(x, y, x + w, y + h, 255);
}

pub fn draw_block_element(mask: &mut SpriteMask, spec: SpriteSpec, codepoint: u32) {
    if codepoint >= 0x2596 {
        let quadrants = QUADRANTS[(codepoint - 0x2596) as usize];
        if quadrants & 1 != 0 {
            fill_fractions(mask, spec, 0.0, 0.5, 0.0, 0.5);
        }
        if quadrants & 2 != 0 {
            fill_fractions(mask, spec, 0.5, 1.0, 0.0, 0.5);
        }
        if quadrants & 4 != 0 {
            fill_fractions(mask, spec, 0.0, 0.5, 0.5, 1.0);
        }
        if quadrants & 8 != 0 {
            fill_fractions(mask, spec, 0.5, 1.0, 0.5, 1.0);
        }
        return;
    }

    match codepoint {
        0x2580 => fill_block(mask, spec, HAlign::Left, VAlign::Top, 1.0, 0.5),
        0x2588 => mask.box_fill(0, 0, spec.width as i32, spec.height as i32, 255),
        0x2590 => fill_block(mask, spec, HAlign::Right, VAlign::Top, 0.5, 1.0),
        0x2591 => mask.box_fill(0, 0, spec.width as i32, spec.height as i32, SHADE_LIGHT),
        0x2592 => mask.box_fill(0, 0, spec.width as i32, spec.height as i32, SHADE_MEDIUM),
        0x2593 => mask.box_fill(0, 0, spec.width as i32, spec.height as i32, SHADE_DARK),
        0x2594 => fill_block(mask, spec, HAlign::Left, VAlign::Top, 1.0, 1.0 / 8.0),
        0x2595 => fill_block(mask, spec, HAlign::Right, VAlign::Top, 1.0 / 8.0, 1.0),
        _ if codepoint < 0x2588 => {
            fill_block(
                mask,
                spec,
                HAlign::Left,
                VAlign::Bottom,
                1.0,
                (codepoint - 0x2580) as f64 / 8.0,
            );
        }
        _ => {
            fill_block(
                mask,
                spec,
                HAlign::Left,
                VAlign::Top,
                (0x2590 - codepoint) as f64 / 8.0,
                1.0,
            );
        }
    }
}

pub fn draw_braille(mask: &mut SpriteMask, spec: SpriteSpec, codepoint: u32) {
    let w = spec.width as i32;
    let h = spec.height as i32;
    let mut dot = (w >> 2).min(h >> 3);
    let mut x_spacing = w >> 2;
    let mut y_spacing = h >> 3;
    let mut x_margin = x_spacing >> 1;
    let mut y_margin = y_spacing >> 1;

    let mut x_left = w - 2 * x_margin - x_spacing - 2 * dot;
    let mut y_left = h - 2 * y_margin - 3 * y_spacing - 4 * dot;

    if x_left >= 2 && y_left >= 4 && dot == 0 {
        dot += 1;
        x_left -= 2;
        y_left -= 4;
    }
    if x_left >= 2 && x_margin == 0 {
        x_margin = 1;
        x_left -= 2;
    }
    if y_left >= 2 && y_margin == 0 {
        y_margin = 1;
        y_left -= 2;
    }
    if x_left >= 1 {
        x_spacing += 1;
        x_left -= 1;
    }
    if y_left >= 3 {
        y_spacing += 1;
        y_left -= 3;
    }
    if x_left >= 2 {
        x_margin += 1;
        x_left -= 2;
    }
    if y_left >= 2 {
        y_margin += 1;
        y_left -= 2;
    }
    if x_left >= 2 && y_left >= 4 {
        dot += 1;
    }

    let columns = [x_margin, x_margin + dot + x_spacing];
    let step_y = dot + y_spacing;
    let rows = [
        y_margin,
        y_margin + step_y,
        y_margin + 2 * step_y,
        y_margin + 3 * step_y,
    ];
    const DOTS: [(usize, usize); 8] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (1, 0),
        (1, 1),
        (1, 2),
        (0, 3),
        (1, 3),
    ];

    let pattern = codepoint & 0xff;
    for (bit, &(col, row)) in DOTS.iter().enumerate() {
        if (pattern & (1 << bit)) == 0 {
            continue;
        }
        let x0 = columns[col];
        let y0 = rows[row];
        mask.box_fill(x0, y0, x0 + dot, y0 + dot, 255);
    }
}
