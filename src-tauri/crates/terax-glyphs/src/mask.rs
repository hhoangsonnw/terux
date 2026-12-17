use crate::math::{abs_f64, hypot_f64, js_round, sqrt_f64};

pub const MAX_DIM: usize = 256;
pub const MAX_ACCUM_LEN: usize = (MAX_DIM + 2) * MAX_DIM;
pub const MAX_RING_FLOATS: usize = 512;
const MITER_LIMIT: f64 = 10.0;

pub struct RingBuf {
    pub data: [f64; MAX_RING_FLOATS],
    pub len: usize,
}

impl Default for RingBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl RingBuf {
    pub const fn new() -> Self {
        Self {
            data: [0.0; MAX_RING_FLOATS],
            len: 0,
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub fn push_pair(&mut self, x: f64, y: f64) {
        if self.len + 1 < MAX_RING_FLOATS {
            self.data[self.len] = x;
            self.data[self.len + 1] = y;
            self.len += 2;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[f64] {
        &self.data[..self.len]
    }
}

struct AccumBuf {
    buf: [f64; MAX_ACCUM_LEN],
    y_min: usize,
    y_max: usize,
}

impl AccumBuf {
    const fn new() -> Self {
        Self {
            buf: [0.0; MAX_ACCUM_LEN],
            // Keep const initialization all-zero so WASM places static state in .bss, not .data.
            y_min: 0,
            y_max: 0,
        }
    }

    #[inline]
    fn reset_bounds(&mut self, height: usize) {
        self.y_min = height;
        self.y_max = 0;
    }

    #[inline]
    fn add(&mut self, stride: usize, row: usize, col: usize, delta: f64) {
        if col < stride {
            self.buf[row + col] += delta;
        }
    }
}

pub struct SpriteMask {
    pub width: usize,
    pub height: usize,
    pub data: [u8; MAX_DIM * MAX_DIM],
    accum: AccumBuf,
    has_ink: bool,
    work_ring: RingBuf,
    clip_a: RingBuf,
    clip_b: RingBuf,
    stroke_ring: RingBuf,
    stroke_verts: RingBuf,
    stroke_normals: RingBuf,
    stroke_left: RingBuf,
    stroke_right: RingBuf,
}

impl Default for SpriteMask {
    fn default() -> Self {
        Self::new()
    }
}

impl SpriteMask {
    pub const fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            data: [0; MAX_DIM * MAX_DIM],
            accum: AccumBuf::new(),
            has_ink: false,
            work_ring: RingBuf::new(),
            clip_a: RingBuf::new(),
            clip_b: RingBuf::new(),
            stroke_ring: RingBuf::new(),
            stroke_verts: RingBuf::new(),
            stroke_normals: RingBuf::new(),
            stroke_left: RingBuf::new(),
            stroke_right: RingBuf::new(),
        }
    }

    pub fn prepare(&mut self, width: usize, height: usize) -> bool {
        if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
            return false;
        }
        self.width = width;
        self.height = height;
        self.has_ink = false;
        self.accum.reset_bounds(height);
        self.data[..width * height].fill(0);
        true
    }

    #[inline]
    pub fn pixels(&self) -> &[u8] {
        &self.data[..self.width * self.height]
    }

    #[inline]
    pub fn begin_ring(&mut self) {
        self.work_ring.clear();
    }

    #[inline]
    pub fn push_point(&mut self, x: f64, y: f64) {
        self.work_ring.push_pair(x, y);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn flatten_cubic_into_ring(
        &mut self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x3: f64,
        y3: f64,
        segments: usize,
    ) {
        let seg_f = segments as f64;
        for step in 1..=segments {
            let t = step as f64 / seg_f;
            let u = 1.0 - t;
            let a = u * u * u;
            let b = 3.0 * u * u * t;
            let c = 3.0 * u * t * t;
            let d = t * t * t;
            self.work_ring.push_pair(
                a * x0 + b * x1 + c * x2 + d * x3,
                a * y0 + b * y1 + c * y2 + d * y3,
            );
        }
    }

    pub fn box_fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, value: u8) {
        let w = self.width as i32;
        let h = self.height as i32;
        let left = x0.min(x1).max(0).min(w) as usize;
        let right = x0.max(x1).max(0).min(w) as usize;
        let top = y0.min(y1).max(0).min(h) as usize;
        let bottom = y0.max(y1).max(0).min(h) as usize;
        if left >= right || top >= bottom {
            return;
        }
        if value > 0 {
            self.has_ink = true;
        }
        for y in top..bottom {
            let row = y * self.width;
            self.data[row + left..row + right].fill(value);
        }
    }

    pub fn flip_horizontal(&mut self) {
        let w = self.width;
        for y in 0..self.height {
            let start = y * w;
            self.data[start..start + w].reverse();
        }
    }

    pub fn fill(&mut self, outer: &[f64], holes: &[&[f64]], value: u8) {
        if outer.len() < 6 || self.width == 0 || self.height == 0 {
            return;
        }
        self.accum.reset_bounds(self.height);
        let mut touched = Self::add_ring_with_scratch(
            &mut self.accum,
            &mut self.clip_a,
            &mut self.clip_b,
            self.width,
            self.height,
            outer,
            1.0,
        );
        for hole in holes {
            if hole.len() >= 6 {
                touched = Self::add_ring_with_scratch(
                    &mut self.accum,
                    &mut self.clip_a,
                    &mut self.clip_b,
                    self.width,
                    self.height,
                    hole,
                    -1.0,
                ) || touched;
            }
        }
        if touched {
            self.composite_accum(value);
        }
    }

    pub fn fill_work_ring(&mut self, value: u8) {
        let ring = self.work_ring.as_slice();
        if ring.len() < 6 || self.width == 0 || self.height == 0 {
            return;
        }
        self.accum.reset_bounds(self.height);
        if Self::add_ring_with_scratch(
            &mut self.accum,
            &mut self.clip_a,
            &mut self.clip_b,
            self.width,
            self.height,
            ring,
            1.0,
        ) {
            self.composite_accum(value);
        }
    }

    pub fn stroke_work_ring(&mut self, thickness: f64, inset: f64) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        if !Self::build_stroke_outline_into(
            self.work_ring.as_slice(),
            thickness,
            inset,
            &mut self.stroke_verts,
            &mut self.stroke_normals,
            &mut self.stroke_left,
            &mut self.stroke_right,
            &mut self.stroke_ring,
        ) {
            return;
        }
        self.accum.reset_bounds(self.height);
        if Self::add_ring_with_scratch(
            &mut self.accum,
            &mut self.clip_a,
            &mut self.clip_b,
            self.width,
            self.height,
            self.stroke_ring.as_slice(),
            1.0,
        ) {
            self.composite_accum(255);
        }
    }

    pub fn line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, thickness: f64) {
        if thickness <= 0.0 || self.width == 0 || self.height == 0 {
            return;
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = hypot_f64(dx, dy);
        if len == 0.0 {
            return;
        }
        let scale = (thickness * 0.5) / len;
        let nx = dy * scale;
        let ny = -dx * scale;
        let quad = [
            x0 + nx,
            y0 + ny,
            x1 + nx,
            y1 + ny,
            x1 - nx,
            y1 - ny,
            x0 - nx,
            y0 - ny,
        ];
        self.fill(&quad, &[], 255);
    }

    pub fn stroke(&mut self, points: &[f64], thickness: f64, inset: f64) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        if !Self::build_stroke_outline_into(
            points,
            thickness,
            inset,
            &mut self.stroke_verts,
            &mut self.stroke_normals,
            &mut self.stroke_left,
            &mut self.stroke_right,
            &mut self.stroke_ring,
        ) {
            return;
        }
        self.accum.reset_bounds(self.height);
        if Self::add_ring_with_scratch(
            &mut self.accum,
            &mut self.clip_a,
            &mut self.clip_b,
            self.width,
            self.height,
            self.stroke_ring.as_slice(),
            1.0,
        ) {
            self.composite_accum(255);
        }
    }

    fn composite_accum(&mut self, value: u8) {
        const INV_255: f64 = 1.0 / 255.0;
        let y_start = self.accum.y_min;
        let y_end = self.accum.y_max.min(self.height);
        if y_start >= y_end {
            return;
        }
        let w = self.width;
        let stride = w + 2;
        let val_f = value as f64;
        let has_ink = self.has_ink;

        for y in y_start..y_end {
            let acc_row = y * stride;
            let data_row = y * w;
            let mut sum = 0.0;
            for x in 0..w {
                let delta = self.accum.buf[acc_row + x];
                self.accum.buf[acc_row + x] = 0.0;
                sum += delta;
                let cov = abs_f64(sum).min(1.0);
                if cov < 1.0 / 512.0 {
                    continue;
                }
                let idx = data_row + x;
                if !has_ink {
                    self.data[idx] = if cov >= 1.0 {
                        value
                    } else {
                        js_round(cov * val_f) as u8
                    };
                } else {
                    let below = self.data[idx];
                    if below == 255 {
                        continue;
                    }
                    if below == 0 {
                        self.data[idx] = if cov >= 1.0 {
                            value
                        } else {
                            js_round(cov * val_f) as u8
                        };
                    } else {
                        let below_f = below as f64;
                        let mixed = js_round(below_f + cov * val_f * (1.0 - below_f * INV_255));
                        self.data[idx] = mixed.clamp(0.0, 255.0) as u8;
                    }
                }
            }
            // Zero the two guard columns at x = w and x = w + 1 so accum stays clean.
            self.accum.buf[acc_row + w] = 0.0;
            self.accum.buf[acc_row + w + 1] = 0.0;
        }

        self.accum.reset_bounds(self.height);
        if value > 0 {
            self.has_ink = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_stroke_outline_into(
        points: &[f64],
        thickness: f64,
        inset: f64,
        verts: &mut RingBuf,
        normals: &mut RingBuf,
        left: &mut RingBuf,
        right: &mut RingBuf,
        out: &mut RingBuf,
    ) -> bool {
        verts.clear();
        let mut i = 0;
        while i + 1 < points.len() {
            let len = verts.len;
            if len >= 2 && verts.data[len - 2] == points[i] && verts.data[len - 1] == points[i + 1]
            {
                i += 2;
                continue;
            }
            verts.push_pair(points[i], points[i + 1]);
            i += 2;
        }
        let count = verts.len / 2;
        if count < 2 || thickness <= 0.0 {
            return false;
        }

        normals.clear();
        for idx in 0..(count - 1) {
            let dx = verts.data[idx * 2 + 2] - verts.data[idx * 2];
            let dy = verts.data[idx * 2 + 3] - verts.data[idx * 2 + 1];
            let len = hypot_f64(dx, dy);
            if len == 0.0 {
                return false;
            }
            normals.push_pair(dy / len, -dx / len);
        }

        let half = thickness / 2.0;
        let left_offset = half - inset;
        let right_offset = -(half + inset);
        left.clear();
        right.clear();

        for idx in 0..count {
            let x = verts.data[idx * 2];
            let y = verts.data[idx * 2 + 1];
            let before = idx.saturating_sub(1) * 2;
            let after = idx.min(count - 2) * 2;
            let n0x = normals.data[before];
            let n0y = normals.data[before + 1];
            let n1x = normals.data[after];
            let n1y = normals.data[after + 1];
            let dot = n0x * n1x + n0y * n1y;
            let denom = ((1.0 + dot) / 2.0).max(1e-9);
            let miter = 1.0 / sqrt_f64(denom);
            if miter <= MITER_LIMIT {
                let sx = n0x + n1x;
                let sy = n0y + n1y;
                let factor = 1.0 + dot;
                left.push_pair(
                    x + (sx * left_offset) / factor,
                    y + (sy * left_offset) / factor,
                );
                right.push_pair(
                    x + (sx * right_offset) / factor,
                    y + (sy * right_offset) / factor,
                );
            } else {
                left.push_pair(x + n0x * left_offset, y + n0y * left_offset);
                left.push_pair(x + n1x * left_offset, y + n1y * left_offset);
                right.push_pair(x + n0x * right_offset, y + n0y * right_offset);
                right.push_pair(x + n1x * right_offset, y + n1y * right_offset);
            }
        }

        let l_len = left.len.min(MAX_RING_FLOATS);
        out.data[..l_len].copy_from_slice(&left.data[..l_len]);
        out.len = l_len;
        let mut r_idx = right.len;
        while r_idx >= 2 {
            r_idx -= 2;
            out.push_pair(right.data[r_idx], right.data[r_idx + 1]);
        }
        out.len >= 6
    }

    fn all_points_inside(points: &[f64], width: f64, height: f64) -> bool {
        let mut i = 0;
        while i + 1 < points.len() {
            let x = points[i];
            let y = points[i + 1];
            if x < 0.0 || x > width || y < 0.0 || y > height {
                return false;
            }
            i += 2;
        }
        true
    }

    fn add_ring_with_scratch(
        accum: &mut AccumBuf,
        clip_a: &mut RingBuf,
        clip_b: &mut RingBuf,
        width: usize,
        height: usize,
        points: &[f64],
        sign: f64,
    ) -> bool {
        let len = points.len().min(MAX_RING_FLOATS);
        let input = &points[..len];
        let wf = width as f64;
        let hf = height as f64;

        let ring = if Self::all_points_inside(input, wf, hf) {
            input
        } else {
            clip_a.clear();
            clip_a.data[..len].copy_from_slice(input);
            clip_a.len = len;
            let planes = [
                (0u8, 1.0f64, 0.0f64),
                (0u8, -1.0f64, wf),
                (1u8, 1.0f64, 0.0f64),
                (1u8, -1.0f64, hf),
            ];
            for (axis, p_sign, limit) in planes {
                if clip_a.len < 6 {
                    return false;
                }
                clip_b.clear();
                let count = clip_a.len / 2;
                for idx in 0..count {
                    let prev = (idx + count - 1) % count;
                    let cx = clip_a.data[idx * 2];
                    let cy = clip_a.data[idx * 2 + 1];
                    let px = clip_a.data[prev * 2];
                    let py = clip_a.data[prev * 2 + 1];
                    let curr_val = (if axis == 0 { cx } else { cy }) - limit;
                    let prev_val = (if axis == 0 { px } else { py }) - limit;
                    let curr_in = p_sign * curr_val >= 0.0;
                    let prev_in = p_sign * prev_val >= 0.0;
                    if curr_in != prev_in {
                        let t = prev_val / (prev_val - curr_val);
                        clip_b.push_pair(px + (cx - px) * t, py + (cy - py) * t);
                    }
                    if curr_in {
                        clip_b.push_pair(cx, cy);
                    }
                }
                let next_len = clip_b.len;
                clip_a.data[..next_len].copy_from_slice(&clip_b.data[..next_len]);
                clip_a.len = next_len;
            }
            clip_a.as_slice()
        };

        if ring.len() < 6 {
            return false;
        }

        let count = ring.len() / 2;
        let forward = if signed_area(ring) >= 0.0 { 1.0 } else { -1.0 };
        let orient_pos = sign * forward > 0.0;

        for idx in 0..count {
            let next = (idx + 1) % count;
            let x0 = ring[idx * 2];
            let y0 = ring[idx * 2 + 1];
            let x1 = ring[next * 2];
            let y1 = ring[next * 2 + 1];
            if orient_pos {
                Self::edge(accum, width, height, x0, y0, x1, y1);
            } else {
                Self::edge(accum, width, height, x1, y1, x0, y0);
            }
        }
        true
    }

    #[inline]
    fn nonneg_ceil_usize(v: f64) -> usize {
        let clamped = v.max(0.0);
        let t = clamped as usize;
        if clamped > t as f64 {
            t + 1
        } else {
            t
        }
    }

    /// Accumulates one polygon edge into `accum` using the signed-area scheme.
    fn edge(
        accum: &mut AccumBuf,
        width: usize,
        height: usize,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
    ) {
        if start_y == end_y {
            return;
        }
        let (x0, y0, x1, y1, direction) = if start_y > end_y {
            (end_x, end_y, start_x, start_y, -1.0)
        } else {
            (start_x, start_y, end_x, end_y, 1.0)
        };
        let slope = (x1 - x0) / (y1 - y0);
        let stride = width + 2;
        let first = (y0.max(0.0) as usize).min(height);
        let last = Self::nonneg_ceil_usize(y1).min(height);
        if first >= last {
            return;
        }
        accum.y_min = accum.y_min.min(first);
        accum.y_max = accum.y_max.max(last);

        let mut x = x0;
        for y in first..last {
            let row = y * stride;
            let yf = y as f64;
            let dy = y1.min(yf + 1.0) - y0.max(yf);
            let next_x = x + slope * dy;
            let d = dy * direction;
            let low = x.min(next_x);
            let high = x.max(next_x);
            let low_clamped = low.max(0.0);
            let low_idx = low_clamped as usize;
            let low_floor = low_idx as f64;
            let high_idx = Self::nonneg_ceil_usize(high);

            if high_idx <= low_idx + 1 {
                let mid = 0.5 * (x + next_x) - low_floor;
                accum.add(stride, row, low_idx, d - d * mid);
                accum.add(stride, row, low_idx + 1, d * mid);
            } else {
                let inv = 1.0 / (high - low);
                let low_frac = low - low_floor;
                let first_area = 0.5 * inv * (1.0 - low_frac) * (1.0 - low_frac);
                let high_frac = high - high_idx as f64 + 1.0;
                let last_area = 0.5 * inv * high_frac * high_frac;
                accum.add(stride, row, low_idx, d * first_area);
                if high_idx == low_idx + 2 {
                    accum.add(stride, row, low_idx + 1, d * (1.0 - first_area - last_area));
                } else {
                    let second = inv * (1.5 - low_frac);
                    accum.add(stride, row, low_idx + 1, d * (second - first_area));
                    for col in (low_idx + 2)..(high_idx - 1) {
                        accum.add(stride, row, col, d * inv);
                    }
                    let third = second + (high_idx - low_idx - 3) as f64 * inv;
                    accum.add(stride, row, high_idx - 1, d * (1.0 - third - last_area));
                }
                accum.add(stride, row, high_idx, d * last_area);
            }
            x = next_x;
        }
    }
}

pub fn signed_area(points: &[f64]) -> f64 {
    let count = points.len() / 2;
    let mut area = 0.0;
    for idx in 0..count {
        let next = (idx + 1) % count;
        area += points[idx * 2] * points[next * 2 + 1] - points[next * 2] * points[idx * 2 + 1];
    }
    area / 2.0
}
