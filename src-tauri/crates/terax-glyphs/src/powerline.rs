use crate::box_drawing::{diagonal_upper_left_to_lower_right, diagonal_upper_right_to_lower_left};
use crate::mask::SpriteMask;
use crate::math::ceil_f64;
use crate::SpriteSpec;

const ARC: f64 = ((core::f64::consts::SQRT_2 - 1.0) * 4.0) / 3.0;

#[inline]
pub fn is_powerline(codepoint: u32) -> bool {
    (0xe0b0..=0xe0bf).contains(&codepoint) || codepoint == 0xe0d2 || codepoint == 0xe0d4
}

pub fn draw_powerline(mask: &mut SpriteMask, spec: SpriteSpec, codepoint: u32) {
    let w = spec.width as f64;
    let h = spec.height as f64;
    let t = spec.thickness as f64;

    match codepoint {
        0xe0b0 => mask.fill(&[0.0, 0.0, w, h / 2.0, 0.0, h], &[], 255),
        0xe0b2 => mask.fill(&[w, 0.0, 0.0, h / 2.0, w, h], &[], 255),
        0xe0b8 => mask.fill(&[0.0, 0.0, w, h, 0.0, h], &[], 255),
        0xe0ba => mask.fill(&[w, 0.0, w, h, 0.0, h], &[], 255),
        0xe0bc => mask.fill(&[0.0, 0.0, w, 0.0, 0.0, h], &[], 255),
        0xe0be => mask.fill(&[0.0, 0.0, w, 0.0, w, h], &[], 255),
        0xe0b9 | 0xe0bf => diagonal_upper_left_to_lower_right(mask, spec),
        0xe0bb | 0xe0bd => diagonal_upper_right_to_lower_left(mask, spec),
        0xe0b1 => mask.stroke(&[0.0, 0.0, w, h / 2.0, 0.0, h], t, 0.0),
        0xe0b3 => {
            mask.stroke(&[0.0, 0.0, w, h / 2.0, 0.0, h], t, 0.0);
            mask.flip_horizontal();
        }
        0xe0b4 => {
            build_rounded_half(mask, w, h);
            mask.fill_work_ring(255);
        }
        0xe0b6 => {
            build_rounded_half(mask, w, h);
            mask.fill_work_ring(255);
            mask.flip_horizontal();
        }
        0xe0b5 => {
            build_rounded_outline(mask, w, h);
            mask.stroke_work_ring(t, t / 2.0);
        }
        0xe0b7 => {
            build_rounded_outline(mask, w, h);
            mask.stroke_work_ring(t, t / 2.0);
            mask.flip_horizontal();
        }
        0xe0d2 => draw_bowtie(mask, spec),
        0xe0d4 => {
            draw_bowtie(mask, spec);
            mask.flip_horizontal();
        }
        _ => {}
    }
}

fn segments(radius: f64) -> usize {
    ceil_f64(radius * 2.0).clamp(8.0, 48.0) as usize
}

fn build_rounded_half(mask: &mut SpriteMask, w: f64, h: f64) {
    let radius = w.min(h / 2.0);
    let segs = segments(radius);
    mask.begin_ring();
    mask.push_point(0.0, 0.0);
    mask.flatten_cubic_into_ring(
        0.0,
        0.0,
        radius * ARC,
        0.0,
        radius,
        radius - radius * ARC,
        radius,
        radius,
        segs,
    );
    mask.push_point(radius, h - radius);
    mask.flatten_cubic_into_ring(
        radius,
        h - radius,
        radius,
        h - radius + radius * ARC,
        radius * ARC,
        h,
        0.0,
        h,
        segs,
    );
}

fn build_rounded_outline(mask: &mut SpriteMask, w: f64, h: f64) {
    let radius = w.min(h / 2.0);
    let segs = segments(radius);
    mask.begin_ring();
    mask.push_point(0.0, 0.0);
    mask.push_point(1.0, 0.0);
    mask.flatten_cubic_into_ring(
        1.0,
        0.0,
        radius * ARC,
        0.0,
        radius,
        radius - radius * ARC,
        radius,
        radius,
        segs,
    );
    mask.push_point(radius, h - radius);
    mask.flatten_cubic_into_ring(
        radius,
        h - radius,
        radius,
        h - radius + radius * ARC,
        radius * ARC,
        h,
        1.0,
        h,
        segs,
    );
    mask.push_point(0.0, h);
}

fn draw_bowtie(mask: &mut SpriteMask, spec: SpriteSpec) {
    let w = spec.width as f64;
    let h = spec.height as f64;
    let t = spec.thickness as f64;
    let upper = h / 2.0 - t / 2.0;
    let lower = h / 2.0 + t / 2.0;
    mask.fill(&[0.0, 0.0, w, 0.0, w / 2.0, upper, 0.0, upper], &[], 255);
    mask.fill(&[0.0, h, w, h, w / 2.0, lower, 0.0, lower], &[], 255);
}
