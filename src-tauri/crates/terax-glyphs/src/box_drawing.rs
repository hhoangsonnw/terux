use crate::mask::SpriteMask;
use crate::math::ceil_f64;
use crate::SpriteSpec;

const LINE_NONE: u8 = 0;
const LINE_LIGHT: u8 = 1;
const LINE_HEAVY: u8 = 2;
const LINE_DOUBLE: u8 = 3;

const BOX_LINES: [i16; 128] = [
    68, 136, 17, 34, -1, -1, -1, -1, -1, -1, -1, -1, 20, 24, 36, 40, 80, 144, 96, 160, 5, 9, 6, 10,
    65, 129, 66, 130, 21, 25, 22, 37, 38, 26, 41, 42, 81, 145, 82, 97, 98, 146, 161, 162, 84, 148,
    88, 152, 100, 164, 104, 168, 69, 133, 73, 137, 70, 134, 74, 138, 85, 149, 89, 153, 86, 101,
    102, 150, 90, 165, 105, 154, 169, 166, 106, 170, -1, -1, -1, -1, 204, 51, 28, 52, 60, 208, 112,
    240, 13, 7, 15, 193, 67, 195, 29, 55, 63, 209, 115, 243, 220, 116, 252, 205, 71, 207, 221, 119,
    255, -1, -1, -1, -1, -1, -1, -1, 64, 1, 4, 16, 128, 2, 8, 32, 72, 33, 132, 18,
];

#[derive(Copy, Clone)]
enum Corner {
    Tl,
    Tr,
    Bl,
    Br,
}

#[inline]
pub fn is_box_drawing(codepoint: u32) -> bool {
    (0x2500..=0x257f).contains(&codepoint)
}

pub fn draw_box_drawing(mask: &mut SpriteMask, spec: SpriteSpec, codepoint: u32) {
    let packed = BOX_LINES[(codepoint - 0x2500) as usize];
    if packed >= 0 {
        let bits = packed as u16;
        draw_lines(
            mask,
            spec,
            (bits & 3) as u8,
            ((bits >> 2) & 3) as u8,
            ((bits >> 4) & 3) as u8,
            ((bits >> 6) & 3) as u8,
        );
        return;
    }

    let light = spec.thickness;
    let heavy = light * 2;
    let dash_gap_light = light.max(4);
    match codepoint {
        0x2504 => dash_horizontal(mask, spec, 3, light, dash_gap_light),
        0x2505 => dash_horizontal(mask, spec, 3, heavy, dash_gap_light),
        0x2506 => dash_vertical(mask, spec, 3, light, dash_gap_light),
        0x2507 => dash_vertical(mask, spec, 3, heavy, dash_gap_light),
        0x2508 => dash_horizontal(mask, spec, 4, light, dash_gap_light),
        0x2509 => dash_horizontal(mask, spec, 4, heavy, dash_gap_light),
        0x250a => dash_vertical(mask, spec, 4, light, dash_gap_light),
        0x250b => dash_vertical(mask, spec, 4, heavy, dash_gap_light),
        0x254c => dash_horizontal(mask, spec, 2, light, light),
        0x254d => dash_horizontal(mask, spec, 2, heavy, heavy),
        0x254e => dash_vertical(mask, spec, 2, light, heavy),
        0x254f => dash_vertical(mask, spec, 2, heavy, heavy),
        0x256d => draw_arc(mask, spec, Corner::Br),
        0x256e => draw_arc(mask, spec, Corner::Bl),
        0x256f => draw_arc(mask, spec, Corner::Tl),
        0x2570 => draw_arc(mask, spec, Corner::Tr),
        0x2571 => diagonal_upper_right_to_lower_left(mask, spec),
        0x2572 => diagonal_upper_left_to_lower_right(mask, spec),
        0x2573 => {
            diagonal_upper_right_to_lower_left(mask, spec);
            diagonal_upper_left_to_lower_right(mask, spec);
        }
        _ => {}
    }
}

fn draw_lines(mask: &mut SpriteMask, spec: SpriteSpec, up: u8, right: u8, down: u8, left: u8) {
    let w = spec.width as i32;
    let h = spec.height as i32;
    let light = spec.thickness as i32;
    let heavy = light * 2;

    let h_light_top = (h - light).max(0) >> 1;
    let h_light_bottom = h_light_top + light;
    let h_heavy_top = (h - heavy).max(0) >> 1;
    let h_heavy_bottom = h_heavy_top + heavy;
    let h_double_top = (h_light_top - light).max(0);
    let h_double_bottom = h_light_bottom + light;

    let v_light_left = (w - light).max(0) >> 1;
    let v_light_right = v_light_left + light;
    let v_heavy_left = (w - heavy).max(0) >> 1;
    let v_heavy_right = v_heavy_left + heavy;
    let v_double_left = (v_light_left - light).max(0);
    let v_double_right = v_light_right + light;

    let up_bottom = if left == LINE_HEAVY || right == LINE_HEAVY {
        h_heavy_bottom
    } else if left != right || down == up {
        if left == LINE_DOUBLE || right == LINE_DOUBLE {
            h_double_bottom
        } else {
            h_light_bottom
        }
    } else if left == LINE_NONE && right == LINE_NONE {
        h_light_bottom
    } else {
        h_light_top
    };

    let down_top = if left == LINE_HEAVY || right == LINE_HEAVY {
        h_heavy_top
    } else if left != right || up == down {
        if left == LINE_DOUBLE || right == LINE_DOUBLE {
            h_double_top
        } else {
            h_light_top
        }
    } else if left == LINE_NONE && right == LINE_NONE {
        h_light_top
    } else {
        h_light_bottom
    };

    let left_right = if up == LINE_HEAVY || down == LINE_HEAVY {
        v_heavy_right
    } else if up != down || left == right {
        if up == LINE_DOUBLE || down == LINE_DOUBLE {
            v_double_right
        } else {
            v_light_right
        }
    } else if up == LINE_NONE && down == LINE_NONE {
        v_light_right
    } else {
        v_light_left
    };

    let right_left = if up == LINE_HEAVY || down == LINE_HEAVY {
        v_heavy_left
    } else if up != down || right == left {
        if up == LINE_DOUBLE || down == LINE_DOUBLE {
            v_double_left
        } else {
            v_light_left
        }
    } else if up == LINE_NONE && down == LINE_NONE {
        v_light_left
    } else {
        v_light_right
    };

    match up {
        LINE_LIGHT => mask.box_fill(v_light_left, 0, v_light_right, up_bottom, 255),
        LINE_HEAVY => mask.box_fill(v_heavy_left, 0, v_heavy_right, up_bottom, 255),
        LINE_DOUBLE => {
            let lb = if left == LINE_DOUBLE {
                h_light_top
            } else {
                up_bottom
            };
            let rb = if right == LINE_DOUBLE {
                h_light_top
            } else {
                up_bottom
            };
            mask.box_fill(v_double_left, 0, v_light_left, lb, 255);
            mask.box_fill(v_light_right, 0, v_double_right, rb, 255);
        }
        _ => {}
    }

    match right {
        LINE_LIGHT => mask.box_fill(right_left, h_light_top, w, h_light_bottom, 255),
        LINE_HEAVY => mask.box_fill(right_left, h_heavy_top, w, h_heavy_bottom, 255),
        LINE_DOUBLE => {
            let tl = if up == LINE_DOUBLE {
                v_light_right
            } else {
                right_left
            };
            let bl = if down == LINE_DOUBLE {
                v_light_right
            } else {
                right_left
            };
            mask.box_fill(tl, h_double_top, w, h_light_top, 255);
            mask.box_fill(bl, h_light_bottom, w, h_double_bottom, 255);
        }
        _ => {}
    }

    match down {
        LINE_LIGHT => mask.box_fill(v_light_left, down_top, v_light_right, h, 255),
        LINE_HEAVY => mask.box_fill(v_heavy_left, down_top, v_heavy_right, h, 255),
        LINE_DOUBLE => {
            let lt = if left == LINE_DOUBLE {
                h_light_bottom
            } else {
                down_top
            };
            let rt = if right == LINE_DOUBLE {
                h_light_bottom
            } else {
                down_top
            };
            mask.box_fill(v_double_left, lt, v_light_left, h, 255);
            mask.box_fill(v_light_right, rt, v_double_right, h, 255);
        }
        _ => {}
    }

    match left {
        LINE_LIGHT => mask.box_fill(0, h_light_top, left_right, h_light_bottom, 255),
        LINE_HEAVY => mask.box_fill(0, h_heavy_top, left_right, h_heavy_bottom, 255),
        LINE_DOUBLE => {
            let tr = if up == LINE_DOUBLE {
                v_light_left
            } else {
                left_right
            };
            let br = if down == LINE_DOUBLE {
                v_light_left
            } else {
                left_right
            };
            mask.box_fill(0, h_double_top, tr, h_light_top, 255);
            mask.box_fill(0, h_light_bottom, br, h_double_bottom, 255);
        }
        _ => {}
    }
}

fn dash_horizontal(
    mask: &mut SpriteMask,
    spec: SpriteSpec,
    count: u32,
    thickness: u32,
    desired_gap: u32,
) {
    let w = spec.width as i32;
    let h = spec.height as i32;
    let c = count as i32;
    let t = thickness as i32;
    if w < c * 2 {
        let light = spec.thickness as i32;
        let y = (h - light).max(0) >> 1;
        mask.box_fill(0, y, w, y + light, 255);
        return;
    }
    let gap = (desired_gap as i32).min(w / (2 * c));
    let total_dash = w - c * gap;
    let dash = total_dash / c;
    let mut extra = total_dash % c;
    let y = (h - t).max(0) >> 1;
    let mut x = gap >> 1;
    for _ in 0..count {
        let mut end = x + dash;
        if extra > 0 {
            extra -= 1;
            end += 1;
        }
        mask.box_fill(x, y, end, y + t, 255);
        x = end + gap;
    }
}

fn dash_vertical(
    mask: &mut SpriteMask,
    spec: SpriteSpec,
    count: u32,
    thickness: u32,
    desired_gap: u32,
) {
    let w = spec.width as i32;
    let h = spec.height as i32;
    let c = count as i32;
    let t = thickness as i32;
    if h < c * 2 {
        let light = spec.thickness as i32;
        let x = (w - light).max(0) >> 1;
        mask.box_fill(x, 0, x + light, h, 255);
        return;
    }
    let gap = (desired_gap as i32).min(h / (2 * c));
    let total_dash = h - c * gap;
    let dash = total_dash / c;
    let mut extra = total_dash % c;
    let x = (w - t).max(0) >> 1;
    let mut y = 0;
    for _ in 0..count {
        let mut end = y + dash;
        if extra > 0 {
            extra -= 1;
            end += 1;
        }
        mask.box_fill(x, y, x + t, end, 255);
        y = end + gap;
    }
}

pub fn diagonal_upper_right_to_lower_left(mask: &mut SpriteMask, spec: SpriteSpec) {
    let w = spec.width as f64;
    let h = spec.height as f64;
    let sx = (w / h).min(1.0);
    let sy = (h / w).min(1.0);
    mask.line(
        w + 0.5 * sx,
        -0.5 * sy,
        -0.5 * sx,
        h + 0.5 * sy,
        spec.thickness as f64,
    );
}

pub fn diagonal_upper_left_to_lower_right(mask: &mut SpriteMask, spec: SpriteSpec) {
    let w = spec.width as f64;
    let h = spec.height as f64;
    let sx = (w / h).min(1.0);
    let sy = (h / w).min(1.0);
    mask.line(
        -0.5 * sx,
        -0.5 * sy,
        w + 0.5 * sx,
        h + 0.5 * sy,
        spec.thickness as f64,
    );
}

fn draw_arc(mask: &mut SpriteMask, spec: SpriteSpec, corner: Corner) {
    let w = spec.width as f64;
    let h = spec.height as f64;
    let t = spec.thickness as f64;
    let band_top = spec.height.saturating_sub(spec.thickness) >> 1;
    let band_left = spec.width.saturating_sub(spec.thickness) >> 1;
    let cx = band_left as f64 + t / 2.0;
    let cy = band_top as f64 + t / 2.0;
    let radius = w.min(h) / 2.0;
    let control = 0.25;
    let horizontal = match corner {
        Corner::Tl | Corner::Bl => -1.0,
        Corner::Tr | Corner::Br => 1.0,
    };
    let vertical = match corner {
        Corner::Tl | Corner::Tr => -1.0,
        Corner::Bl | Corner::Br => 1.0,
    };
    let edge_y = if vertical < 0.0 { 0.0 } else { h };
    let edge_x = if horizontal < 0.0 { 0.0 } else { w };

    mask.begin_ring();
    mask.push_point(cx, edge_y);
    mask.push_point(cx, cy + vertical * radius);
    let segments = ceil_f64(radius * 2.0).clamp(8.0, 48.0) as usize;
    mask.flatten_cubic_into_ring(
        cx,
        cy + vertical * radius,
        cx,
        cy + vertical * control * radius,
        cx + horizontal * control * radius,
        cy,
        cx + horizontal * radius,
        cy,
        segments,
    );
    mask.push_point(edge_x, cy);
    mask.stroke_work_ring(t, 0.0);

    let end_x = if horizontal < 0.0 {
        0
    } else {
        spec.width as i32 - 1
    };
    let end_y = if vertical < 0.0 {
        0
    } else {
        spec.height as i32 - 1
    };
    let bt = band_top as i32;
    let bl = band_left as i32;
    let ti = spec.thickness as i32;
    mask.box_fill(end_x, 0, end_x + 1, spec.height as i32, 0);
    mask.box_fill(end_x, bt, end_x + 1, bt + ti, 255);
    mask.box_fill(0, end_y, spec.width as i32, end_y + 1, 0);
    mask.box_fill(bl, end_y, bl + ti, end_y + 1, 255);
}
