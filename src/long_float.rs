use std::cmp::Ordering;
use std::ops::{Add, Neg, Sub};

use crate::Outcome;
use crate::large_whole;
use crate::strings::NOT_FINITE;

const PLACES: usize = 17;
const LONGEST_TEXT: usize = 5119;
const SMALLEST_EXPONENT: i32 = -16445;
const LARGEST_EXPONENT: i32 = 16320;
const FAR: i32 = 1_000_000;
const MOST_FIVES: i32 = 26;
const MOST_TENS: i32 = 19;
const DECIMAL_LIMIT: i32 = 5000;

#[derive(Clone, Copy)]
pub struct LongFloat {
    is_negative: bool,
    mantissa: u64,
    exponent: i32,
}

impl LongFloat {
    pub const ZERO: Self = Self::above_zero(0, SMALLEST_EXPONENT);
    pub const ONE: Self = Self::above_zero(1 << 63, -63);
    pub const MAX: Self = Self::above_zero(u64::MAX, LARGEST_EXPONENT);
    const INFINITY: Self = Self::above_zero(1 << 63, LARGEST_EXPONENT + 1);

    const fn above_zero(mantissa: u64, exponent: i32) -> Self {
        Self {
            is_negative: false,
            mantissa,
            exponent,
        }
    }

    pub fn is_finite(self) -> bool {
        self.exponent <= LARGEST_EXPONENT
    }

    pub fn read(text: &[u8]) -> Option<Self> {
        let text = str::from_utf8(text).ok()?;
        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
        let hexadecimal = digits.strip_prefix("0x").or(digits.strip_prefix("0X"));
        let size = if text.len() > LONGEST_TEXT {
            return None;
        } else if let Some(digits) = hexadecimal {
            read_hexadecimal(digits)?
        } else if digits.eq_ignore_ascii_case("inf") || digits.eq_ignore_ascii_case("infinity") {
            Self::INFINITY
        } else {
            read_decimal(digits)?
        };
        Some(Self {
            is_negative: text.starts_with('-'),
            ..size
        })
    }

    pub fn show_sum(self, step: Self) -> Outcome<String> {
        let sum = self + step;
        sum.is_finite().then(|| sum.show()).ok_or(NOT_FINITE)
    }

    pub fn show(self) -> String {
        if !self.is_finite() {
            return if self.is_negative { "-inf" } else { "inf" }.into();
        }
        if self.exponent > 0 {
            let sign = if self.is_negative { "-" } else { "" };
            let digits = large_whole::show(self.mantissa, self.exponent as usize);
            return [sign, &digits].concat();
        }
        let one = 10u128.pow(PLACES as u32);
        let number = cut(
            u128::from(self.mantissa) * one,
            self.exponent.unsigned_abs(),
        );
        let sign = if self.is_negative && number > 0 {
            "-"
        } else {
            ""
        };
        let whole = number / one;
        let part = (number - whole * one) as u64;
        let whole = whole as u64;
        if part == 0 {
            return format!("{sign}{whole}");
        }
        let mut text = format!("{sign}{whole}.{part:0PLACES$}");
        text.truncate(text.trim_end_matches('0').len());
        text
    }

    fn round(number: u128, exponent: i32) -> Self {
        if number == 0 {
            return Self::ZERO;
        }
        let length = 128 - number.leading_zeros() as i32;
        let extra = (length - 64).max(SMALLEST_EXPONENT - exponent);
        let mut exponent = exponent + extra;
        let mut mantissa = if extra > 0 {
            cut(number, extra.unsigned_abs())
        } else {
            number << -extra
        };
        if mantissa > u64::MAX.into() {
            mantissa /= 2;
            exponent += 1;
        }
        if exponent > LARGEST_EXPONENT {
            return Self::INFINITY;
        }
        Self::above_zero(mantissa as u64, exponent)
    }

    fn round_read(number: u128, exponent: i32) -> Option<Self> {
        let rounded = Self::round(number, exponent);
        let is_too_small = rounded.mantissa == 0 && number > 0;
        (rounded.is_finite() && !is_too_small).then_some(rounded)
    }

    fn size(self) -> i128 {
        i128::from(self.exponent - SMALLEST_EXPONENT) << 64 | i128::from(self.mantissa)
    }

    fn place(self) -> i128 {
        if self.is_negative {
            -self.size()
        } else {
            self.size()
        }
    }
}

impl Add for LongFloat {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        let (large, small) = if self.size() >= other.size() {
            (self, other)
        } else {
            (other, self)
        };
        if !large.is_finite() {
            return large;
        }
        let distance = large.exponent.abs_diff(small.exponent);
        let [high, whole] = [large, small].map(|number| u128::from(number.mantissa) << 63);
        let low = whole.checked_shr(distance).unwrap_or(0);
        let rest = u128::from(low.checked_shl(distance).unwrap_or(0) != whole);
        let sum = if large.is_negative == small.is_negative {
            high + low
        } else {
            high - low - rest
        };
        Self {
            is_negative: large.is_negative,
            ..Self::round(sum | rest, large.exponent - 63)
        }
    }
}

impl Neg for LongFloat {
    type Output = Self;

    fn neg(self) -> Self {
        Self {
            is_negative: !self.is_negative,
            ..self
        }
    }
}

impl Sub for LongFloat {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        self + -other
    }
}

impl Ord for LongFloat {
    fn cmp(&self, other: &Self) -> Ordering {
        self.place().cmp(&other.place())
    }
}

impl PartialOrd for LongFloat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for LongFloat {}

impl PartialEq for LongFloat {
    fn eq(&self, other: &Self) -> bool {
        self.place() == other.place()
    }
}

fn cut(number: u128, count: u32) -> u128 {
    if count == 0 || count > 128 {
        return if count == 0 { number } else { 0 };
    }
    let with_half = number >> (count - 1);
    let has_rest = with_half << (count - 1) != number;
    let kept = with_half / 2;
    let is_up = with_half % 2 == 1 && (has_rest || kept % 2 == 1);
    kept + u128::from(is_up)
}

fn split(text: &str, marks: [char; 2]) -> Option<(&str, &str, i32)> {
    let (digits, exponent) = match text.split_once(marks) {
        Some((digits, exponent)) => (digits, read_exponent(exponent)?),
        None => (text, 0),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    (whole.len() + part.len() > 0).then_some((whole, part, exponent))
}

fn read_exponent(text: &str) -> Option<i32> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let size = digits.parse().unwrap_or(FAR).min(FAR);
    Some(if text.starts_with('-') { -size } else { size })
}

fn read_hexadecimal(text: &str) -> Option<LongFloat> {
    let (whole, part, exponent) = split(text, ['p', 'P'])?;
    let mut exponent = exponent - part.len() as i32 * 4;
    let mut number = 0;
    for digit in whole.chars().chain(part.chars()) {
        let digit = u128::from(digit.to_digit(16)?);
        if number >> 124 == 0 {
            number = number << 4 | digit;
        } else {
            number |= u128::from(digit > 0);
            exponent += 4;
        }
    }
    LongFloat::round_read(number, exponent)
}

fn read_decimal(text: &str) -> Option<LongFloat> {
    let (whole, part, exponent) = split(text, ['e', 'E'])?;
    let power = exponent - part.len() as i32;
    let mut short = Some(0u64);
    for byte in whole.bytes().chain(part.bytes()) {
        let digit = byte.is_ascii_digit().then(|| u64::from(byte - b'0'))?;
        short = short.and_then(|number| number.checked_mul(10)?.checked_add(digit));
    }
    let (number, exponent) = match short {
        Some(0) => (0, 0),
        Some(number) if (0..=MOST_TENS).contains(&power) => {
            (u128::from(number) * 10u128.pow(power.unsigned_abs()), 0)
        }
        Some(number) if (-MOST_FIVES..0).contains(&power) => divide_by_tens(number, power),
        _ => scale([whole, part].concat().trim_start_matches('0'), power),
    };
    LongFloat::round_read(number, exponent)
}

fn divide_by_tens(number: u64, power: i32) -> (u128, i32) {
    let shift = number.leading_zeros() + 64;
    let number = u128::from(number) << shift;
    let divisor = u128::from(5u64.pow(power.unsigned_abs()));
    let quotient = number / divisor;
    let rest = u128::from(quotient * divisor != number);
    (quotient | rest, power - shift as i32)
}

fn scale(digits: &str, power: i32) -> (u128, i32) {
    let place = digits.len() as i32 + power;
    if place.abs() > DECIMAL_LIMIT {
        return (1, place.signum() * FAR);
    }
    large_whole::scale(digits.as_bytes(), power)
}
