//! Java's numerics where the planner's integers depend on the last bit of a `double`: `Math.round` of JDK 11 (the
//! bit-twiddling form, which is not `floor(x + 0.5)`), `Math.hypot` (which is `StrictMath.hypot`, JDK 11's `FdLibm.Hypot`,
//! not the C library's), `Math.max` and `Math.min` on doubles, and the sine and cosine of the 2048 angles of a turn, which
//! are the values `Math.sin` and `Math.cos` gave when the table was generated (see `rust/tools/GenSinTable.java`).

use super::sin_table::{COS_BITS, SIN_BITS};

/// `Compass.TURN`: the angle units in a turn.
pub(super) const TURN: i32 = 2048;
/// `Compass.ANGLE_MASK`.
pub(super) const ANGLE_MASK: i32 = TURN - 1;

/// `Math.sin(angle * (2 * Math.PI / Compass.TURN))` for an angle of 0 to 2047 (the mask keeps others in the table).
pub(super) fn sin(angle: i32) -> f64 {
    f64::from_bits(SIN_BITS[(angle & ANGLE_MASK) as usize])
}

/// `Math.cos(angle * (2 * Math.PI / Compass.TURN))` for an angle of 0 to 2047.
pub(super) fn cos(angle: i32) -> f64 {
    f64::from_bits(COS_BITS[(angle & ANGLE_MASK) as usize])
}

/// `Math.round(double)` as JDK 11 has it: the closest `long`, ties to positive infinity, NaN 0, saturating.
pub(super) fn round(a: f64) -> i64 {
    const EXP_BIT_MASK: i64 = 0x7FF0_0000_0000_0000;
    const SIGNIF_BIT_MASK: i64 = 0x000F_FFFF_FFFF_FFFF;
    const SIGNIFICAND_WIDTH: i64 = 53;
    const EXP_BIAS: i64 = 1023;
    let long_bits = a.to_bits() as i64;
    let biased_exp = (long_bits & EXP_BIT_MASK) >> (SIGNIFICAND_WIDTH - 1);
    let shift = (SIGNIFICAND_WIDTH - 2 + EXP_BIAS) - biased_exp;
    if (shift & -64) == 0 {
        // a is finite and pow(2, -64) <= ulp(a) < 1: r is a / ulp(a), r >> shift is floor(a * 2).
        let mut r = (long_bits & SIGNIF_BIT_MASK) | (SIGNIF_BIT_MASK + 1);
        if long_bits < 0 {
            r = -r;
        }
        ((r >> shift) + 1) >> 1
    } else {
        // Smaller than 1/2 in size, an integer already, an infinity or NaN: the cast does it all.
        a as i64
    }
}

/// `Math.max(double, double)`: NaN wins, and 0.0 beats -0.0.
pub(super) fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        return a;
    }
    if a == 0.0 && b == 0.0 && a.is_sign_negative() {
        return b;
    }
    if a >= b { a } else { b }
}

/// `Math.min(double, double)`: NaN wins, and -0.0 beats 0.0.
pub(super) fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        return a;
    }
    if a == 0.0 && b == 0.0 && b.is_sign_negative() {
        return b;
    }
    if a <= b { a } else { b }
}

/// The high-order 32 bits of a double as an int (`FdLibm.__HI`).
fn high(x: f64) -> i32 {
    (x.to_bits() as i64 >> 32) as i32
}

/// A double whose high-order bits are `high` and whose low-order bits are those of `x` (`FdLibm.__HI`); only ever
/// applied to 0.0 below.
fn with_high(x: f64, high: i32) -> f64 {
    f64::from_bits((x.to_bits() & 0x0000_0000_FFFF_FFFF) | (((high as i64) << 32) as u64))
}

/// `Math.powerOfTwoD`: two to the `n`, for a power in the normal range.
fn power_of_two(n: i32) -> f64 {
    f64::from_bits(((((n as i64) + 1023) << 52) as u64) & 0x7FF0_0000_0000_0000)
}

/// `0x1.00000_ffff_ffffp500`.
const BIG: f64 = f64::from_bits((1023 + 500) << 52 | 0xFFFF_FFFF);
/// `0x1.0p-500`.
const SMALL: f64 = f64::from_bits((1023 - 500) << 52);
/// `0x1.0p-600`.
const TWO_MINUS_600: f64 = f64::from_bits((1023 - 600) << 52);
/// `0x1.0p+600`.
const TWO_PLUS_600: f64 = f64::from_bits((1023 + 600) << 52);
/// `0x1.0p1022`.
const TWO_PLUS_1022: f64 = f64::from_bits((1023 + 1022) << 52);

/// `Math.hypot(x, y)`: JDK 11 delegates to `StrictMath.hypot`, which is `FdLibm.Hypot.compute`, ported here step by
/// step; the C library's `hypot` is correctly rounded in places where this one is not.
pub(super) fn hypot(x: f64, y: f64) -> f64 {
    let mut a = x.abs();
    let mut b = y.abs();
    if !a.is_finite() || !b.is_finite() {
        if a == f64::INFINITY || b == f64::INFINITY {
            return f64::INFINITY;
        }
        return a + b;
    }
    if b > a {
        std::mem::swap(&mut a, &mut b);
    }
    let mut ha = high(a);
    let mut hb = high(b);
    if ha.wrapping_sub(hb) > 0x3c0_0000 {
        return a + b;
    }
    let mut k: i32 = 0;
    if a > BIG {
        ha = ha.wrapping_sub(0x2580_0000);
        hb = hb.wrapping_sub(0x2580_0000);
        a *= TWO_MINUS_600;
        b *= TWO_MINUS_600;
        k += 600;
    }
    if b < SMALL {
        if b < f64::MIN_POSITIVE {
            if b == 0.0 {
                return a;
            }
            b *= TWO_PLUS_1022;
            a *= TWO_PLUS_1022;
            k -= 1022;
        } else {
            ha = ha.wrapping_add(0x2580_0000);
            hb = hb.wrapping_add(0x2580_0000);
            a *= TWO_PLUS_600;
            b *= TWO_PLUS_600;
            k -= 600;
        }
    }
    let mut w = a - b;
    if w > b {
        let t1 = with_high(0.0, ha);
        let t2 = a - t1;
        w = (t1 * t1 - (b * (-b) - t2 * (a + t1))).sqrt();
    } else {
        a += a;
        let y1 = with_high(0.0, hb);
        let y2 = b - y1;
        let t1 = with_high(0.0, ha.wrapping_add(0x0010_0000));
        let t2 = a - t1;
        w = (t1 * y1 - (w * (-w) - (t1 * y2 + t2 * b))).sqrt();
    }
    if k != 0 { power_of_two(k) * w } else { w }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_is_the_jdk_one() {
        // Ties go up, the largest double below one half goes down (floor(x + 0.5) would say 1), and the huge saturate.
        assert_eq!(round(0.5), 1);
        assert_eq!(round(-0.5), 0);
        assert_eq!(round(1.5), 2);
        assert_eq!(round(-1.5), -1);
        assert_eq!(round(2.5), 3);
        assert_eq!(round(0.499_999_999_999_999_94), 0);
        assert_eq!(round(-0.500_000_000_000_000_1), -1);
        assert_eq!(round(f64::NAN), 0);
        assert_eq!(round(f64::INFINITY), i64::MAX);
        assert_eq!(round(f64::NEG_INFINITY), i64::MIN);
        assert_eq!(round(1e300), i64::MAX);
        assert_eq!(round(4_503_599_627_370_497.0), 4_503_599_627_370_497);
        assert_eq!(round(-0.0), 0);
    }

    #[test]
    fn max_and_min_follow_java_on_zeros_and_nan() {
        assert!(max(-0.0, 0.0).is_sign_positive());
        assert!(max(0.0, -0.0).is_sign_positive());
        assert!(min(0.0, -0.0).is_sign_negative());
        assert!(min(-0.0, 0.0).is_sign_negative());
        assert!(max(f64::NAN, 1.0).is_nan());
        assert!(max(1.0, f64::NAN).is_nan());
        assert!(min(1.0, f64::NAN).is_nan());
        assert_eq!(max(1.0, 2.0), 2.0);
        assert_eq!(min(1.0, 2.0), 1.0);
    }

    #[test]
    fn hypot_agrees_with_exact_values_and_scales() {
        assert_eq!(hypot(3.0, 4.0), 5.0);
        assert_eq!(hypot(-3.0, 4.0), 5.0);
        assert_eq!(hypot(5.0, 12.0), 13.0);
        assert_eq!(hypot(0.0, 7.0), 7.0);
        assert_eq!(hypot(f64::INFINITY, f64::NAN), f64::INFINITY);
        assert!(hypot(f64::NAN, 1.0).is_nan());
        // The scaling branches: huge, tiny and subnormal operands, within an ulp of the exact answer.
        for (a, b, c) in [
            (3e300, 4e300, 5e300),
            (3e-300, 4e-300, 5e-300),
            (3e-320, 4e-320, 5e-320),
        ] {
            assert!((hypot(a, b) - c).abs() <= c * 2.0 * f64::EPSILON, "{a} {b}");
        }
        // More than 2**60 apart the sum is the answer.
        assert_eq!(hypot(1e30, 1.0), 1e30);
    }

    #[test]
    fn hypot_stays_within_an_ulp_of_the_c_library_on_hull_sizes() {
        for a in (1..2000).step_by(7) {
            for b in (1..2000).step_by(11) {
                let ours = hypot(f64::from(a), f64::from(b));
                let theirs = f64::from(a).hypot(f64::from(b));
                assert!(
                    (ours - theirs).abs() <= theirs * f64::EPSILON,
                    "{a} {b}: {ours} {theirs}"
                );
            }
        }
    }

    #[test]
    fn the_tables_hold_the_exact_angles() {
        assert_eq!(sin(0), 0.0);
        assert_eq!(cos(0), 1.0);
        assert_eq!(sin(512), 1.0);
        assert_eq!(cos(1024), -1.0);
        assert_eq!(sin(2048 + 3), sin(3));
    }
}
