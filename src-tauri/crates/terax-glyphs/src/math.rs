#[inline]
pub fn trunc_f64(x: f64) -> f64 {
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
    if exp < 0 {
        return f64::from_bits(bits & (1u64 << 63));
    }
    if exp >= 52 {
        return x;
    }
    let frac_bits = 52 - exp;
    let mask = !((1u64 << frac_bits) - 1);
    f64::from_bits(bits & mask)
}

#[inline]
pub fn floor_f64(x: f64) -> f64 {
    let t = trunc_f64(x);
    if t > x {
        t - 1.0
    } else {
        t
    }
}

#[inline]
pub fn ceil_f64(x: f64) -> f64 {
    let t = trunc_f64(x);
    if t < x {
        t + 1.0
    } else {
        t
    }
}

#[inline]
pub fn js_round(x: f64) -> f64 {
    let fl = floor_f64(x);
    if x - fl < 0.5 {
        fl
    } else {
        fl + 1.0
    }
}

#[inline]
pub fn abs_f64(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & !(1u64 << 63))
}

#[inline]
pub fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return if x == 0.0 { x } else { f64::NAN };
    }
    let bits = x.to_bits();
    let half_bits = (bits >> 1) + (1023u64 << 51);
    let mut y = f64::from_bits(half_bits);
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

#[inline]
pub fn hypot_f64(dx: f64, dy: f64) -> f64 {
    let ax = abs_f64(dx);
    let ay = abs_f64(dy);
    let (hi, lo) = if ax >= ay { (ax, ay) } else { (ay, ax) };
    if hi == 0.0 {
        return 0.0;
    }
    let r = lo / hi;
    hi * sqrt_f64(1.0 + r * r)
}
