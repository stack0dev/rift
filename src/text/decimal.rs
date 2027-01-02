//! Decimal output for common finite F64 values. Keep the standard
//! formatter for exponents, non-finite values and large magnitudes.

/// Up to 20 digits of a u64, a decimal point and a sign.
pub(crate) type Buffer = [u8; 22];

/// Below 10^11 the spacing of F64 values is less than 0.0001. Only
/// one multiple of 0.0001 can round to this value. Dropping trailing
/// zeros gives its shortest decimal, with one fractional digit for
/// integers. Nonzero results are in the fixed notation range of F64
/// debug output.
#[inline]
pub(crate) fn short(f: f64, buf: &mut Buffer) -> Option<&str> {
    Some(ascii(short_bytes(f, buf)?))
}

/// `short`, for a buffer of bytes.
#[inline]
pub(crate) fn short_bytes(f: f64, buf: &mut Buffer) -> Option<&[u8]> {
    let x = f.abs();
    if x >= 100_000_000_000.0 {
        return None;
    }
    let scaled = (x * 10000.0).round_ties_even();
    // The integer and divisor are exact. Only division rounds, as it
    // would when reading the proposed decimal. NaN fails this test.
    if scaled / 10000.0 != x {
        return None;
    }
    Some(write(scaled as u64, 4, f.is_sign_negative(), true, buf))
}

/// Round to a fixed number of decimal places, with ties to even.
/// The caller has checked that the precision is between 0 and 17.
pub(crate) fn fixed(f: f64, places: usize, buf: &mut Buffer) -> Option<&str> {
    const FIVES: [u64; 18] = {
        let mut powers = [1; 18];
        let mut i = 1;
        while i < powers.len() {
            powers[i] = powers[i - 1] * 5;
            i += 1;
        }
        powers
    };
    // For a normal F64, |f| = significand * 2^(exponent - 1075).
    // Scaling by 10^places adds a power of five and a power of two.
    // The product needs at most 93 bits. One shift then gives all
    // the discarded bits, including the exact distance to a tie.
    let bits = f.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let shift = 1075 - exponent - places as i32;
    let digits = if shift >= 128 {
        // Zero, subnormal or too small to round up.
        0
    } else if shift <= 0 {
        // Includes infinities and NaNs.
        return None;
    } else {
        let high = 1 << 52;
        let significand = high | (bits & (high - 1));
        let scaled = u128::from(significand) * u128::from(FIVES[places]);
        let whole = scaled >> shift;
        let remainder = scaled - (whole << shift);
        let half = 1_u128 << (shift - 1);
        let up = remainder > half || (remainder == half && whole & 1 != 0);
        u64::try_from(whole + u128::from(up)).ok()?
    };
    // Fixed output suppresses a minus sign when the result rounds to zero.
    let negative = f.is_sign_negative() && digits != 0;
    Some(ascii(write(digits, places, negative, false, buf)))
}

fn ascii(digits: &[u8]) -> &str {
    std::str::from_utf8(digits).expect("ASCII decimal")
}

#[inline]
fn write(mut digits: u64, places: usize, negative: bool, trim: bool, buf: &mut Buffer) -> &[u8] {
    let mut at = buf.len();
    let mut end = if trim && places > 1 {
        at - places + 1
    } else {
        at
    };
    for _ in 0..places {
        at -= 1;
        let d = (digits % 10) as u8;
        digits /= 10;
        buf[at] = b'0' + d;
        if d != 0 {
            end = end.max(at + 1);
        }
    }
    if places > 0 {
        at -= 1;
        buf[at] = b'.';
    }
    loop {
        at -= 1;
        buf[at] = b'0' + (digits % 10) as u8;
        digits /= 10;
        if digits == 0 {
            break;
        }
    }
    if negative {
        at -= 1;
        buf[at] = b'-';
    }
    &buf[at..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{text, vm};

    fn check_short(x: f64) {
        let expected = format!("{x:?}");
        let value = text::of_f64(x);
        assert_eq!(value.as_text(), expected, "{x:?}");
    }

    fn check_fixed(x: f64, places: usize) {
        let expected = format!("{x:.places$}");
        let expected = if expected.bytes().all(|b| matches!(b, b'-' | b'0' | b'.')) {
            expected.trim_start_matches('-')
        } else {
            &expected
        };
        let value = vm::text_of_f64_fixed(x, places as i64).unwrap();
        assert_eq!(value.as_text(), expected, "{x:?} at {places} places");
    }

    #[test]
    fn short_output_round_trips_and_preserves_the_sign_of_zero() {
        let mut buf = Buffer::default();
        for f in [-0.0, 0.0, -0.0001, 0.01, 1.25, 42.0, 99_999_999_999.999_9] {
            let digits = short(f, &mut buf).unwrap();
            assert_eq!(digits.parse::<f64>().unwrap().to_bits(), f.to_bits());
            assert_eq!(digits, format!("{f:?}"));
        }
        for i in -5000..=5000 {
            let x = f64::from(i) / 10000.0;
            check_short(x.next_down());
            check_short(x);
            check_short(x.next_up());
        }
    }

    #[test]
    fn fixed_places_round_exact_ties_to_even() {
        for p in 0..=17 {
            for i in -256..=256 {
                let x = f64::from(2 * i + 1) / f64::from(2 << p);
                check_fixed(x.next_down(), p);
                check_fixed(x, p);
                check_fixed(x.next_up(), p);
            }
        }
    }

    #[test]
    fn special_values_and_scale_limits_match_the_standard_formatter() {
        for x in [
            0.0,
            f64::MIN_POSITIVE,
            1e-4,
            0.1 + 0.2,
            1.005,
            1e11,
            1e16,
            u64::MAX as f64,
            f64::MAX,
            f64::INFINITY,
            f64::NAN,
        ] {
            for v in [x.next_down(), x, x.next_up()] {
                for signed in [v, -v] {
                    check_short(signed);
                    for p in 0..=17 {
                        check_fixed(signed, p);
                    }
                }
            }
        }
    }
}
