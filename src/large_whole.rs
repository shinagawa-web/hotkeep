use std::iter::repeat_n;

const DIGITS: usize = 19;
const FIVES: usize = 27;
const TWOS: usize = 63;

pub fn show(number: u64, twos: usize) -> String {
    let mut words = vec![number];
    multiply(&mut words, 2, twos, TWOS);
    let mut parts = Vec::new();
    while !words.is_empty() {
        parts.push(divide(&mut words, 10u64.pow(DIGITS as u32)));
    }
    let first = parts.pop().unwrap_or(0).to_string();
    let rest = parts.iter().rev().map(|part| format!("{part:0DIGITS$}"));
    [first].into_iter().chain(rest).collect()
}

pub fn scale(digits: &[u8], power: i32) -> (u128, i32) {
    let mut words = Vec::new();
    for digits in digits.chunks(DIGITS) {
        let part = digits
            .iter()
            .fold(0, |part, digit| part * 10 + u64::from(digit - b'0'));
        multiply_once(&mut words, 10u64.pow(digits.len() as u32), part);
    }
    let count = power.unsigned_abs() as usize;
    let fives = if power < 0 { count } else { 0 };
    let added = fives * 3 / 64 + 2;
    words.splice(0..0, repeat_n(0, added));
    let mut has_rest = false;
    if power < 0 {
        for factor in factors(5, count, FIVES) {
            has_rest |= divide(&mut words, factor) > 0;
        }
    } else {
        multiply(&mut words, 10, count, DIGITS);
    }
    let (top, has_more, exponent) = take_top(&mut words);
    let exponent = exponent - added as i32 * 64 + power.min(0);
    (top | u128::from(has_rest || has_more), exponent)
}

fn take_top(words: &mut Vec<u64>) -> (u128, bool, i32) {
    let shift = words.last().map_or(0, |word| word.leading_zeros());
    multiply_once(words, 1 << shift, 0);
    let rest = words.len() - 2;
    let top = u128::from(words[rest + 1]) << 64 | u128::from(words[rest]);
    let has_more = words[..rest].iter().any(|word| *word > 0);
    (top, has_more, rest as i32 * 64 - shift as i32)
}

fn factors(base: u64, count: usize, most: usize) -> impl Iterator<Item = u64> {
    let last = base.pow((count % most) as u32);
    repeat_n(base.pow(most as u32), count / most).chain([last])
}

fn multiply(words: &mut Vec<u64>, base: u64, count: usize, most: usize) {
    for factor in factors(base, count, most) {
        multiply_once(words, factor, 0);
    }
}

fn multiply_once(words: &mut Vec<u64>, factor: u64, added: u64) {
    let mut carry = added;
    for word in words.iter_mut() {
        let product = u128::from(*word) * u128::from(factor) + u128::from(carry);
        *word = product as u64;
        carry = (product >> 64) as u64;
    }
    if carry > 0 {
        words.push(carry);
    }
}

fn divide(words: &mut Vec<u64>, divisor: u64) -> u64 {
    let mut rest = 0;
    for word in words.iter_mut().rev() {
        let number = u128::from(rest) << 64 | u128::from(*word);
        *word = (number / u128::from(divisor)) as u64;
        rest = (number % u128::from(divisor)) as u64;
    }
    words.pop_if(|word| *word == 0);
    rest
}
