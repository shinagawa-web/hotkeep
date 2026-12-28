use std::iter::repeat;

use crate::Outcome;
use crate::strings::NOT_FINITE;

const PLACES: i64 = 18;
const ONE: u128 = 10u128.pow(17);
const LARGEST_EXPONENT: i64 = 38;

pub fn add(before: &[u8], step: &[u8], near: f64) -> Outcome<String> {
    if !near.is_finite() {
        return Err(NOT_FINITE);
    }
    Ok(add_exactly(before, step).unwrap_or_else(|| (near + 0.0).to_string()))
}

fn add_exactly(before: &[u8], step: &[u8]) -> Option<String> {
    let sum = read(before)?.checked_add(read(step)?)?;
    let rounded = (sum.unsigned_abs() + 5) / 10;
    let sign = if sum < 0 && rounded > 0 { "-" } else { "" };
    let text = format!("{sign}{}.{:017}", rounded / ONE, rounded % ONE);
    Some(text.trim_end_matches('0').trim_end_matches('.').into())
}

fn read(text: &[u8]) -> Option<i128> {
    let text = str::from_utf8(text).ok()?;
    let number = read_decimal(text).or_else(|| read_hexadecimal(text))?;
    Some(if text.starts_with('-') {
        -number
    } else {
        number
    })
}

fn read_hexadecimal(text: &str) -> Option<i128> {
    let digits = text.trim_start_matches(['+', '-']);
    let digits = digits.strip_prefix("0x").or(digits.strip_prefix("0X"))?;
    let (digits, exponent) = digits.split_once(['p', 'P']).unwrap_or((digits, "0"));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let number = i128::from_str_radix(&[whole, part].concat(), 16).ok()?;
    let number = number.checked_mul(10i128.pow(PLACES as u32))?;
    let exponent = exponent.parse::<i64>().ok()?;
    let exponent = exponent.checked_sub(part.len() as i64 * 4)?;
    let unit = 2i128.checked_pow(u32::try_from(exponent.unsigned_abs()).ok()?)?;
    if exponent < 0 {
        Some(number / unit)
    } else {
        number.checked_mul(unit)
    }
}

fn read_decimal(text: &str) -> Option<i128> {
    let (digits, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let exponent = exponent.parse::<i64>().ok()?;
    let exponent = (exponent <= LARGEST_EXPONENT).then_some(exponent)?;
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let whole = whole.trim_start_matches(['+', '-']);
    let count = usize::try_from(whole.len() as i64 + PLACES + exponent).unwrap_or(0);
    let digits = whole.chars().chain(part.chars()).chain(repeat('0'));
    let number = digits.take(count).try_fold(0i128, |number, digit| {
        number
            .checked_mul(10)?
            .checked_add(digit.to_digit(10)?.into())
    })?;
    Some(number)
}
