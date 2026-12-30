use std::io::Write;
use std::ops::Range;
use std::{array, mem};

use crate::counts;
use crate::{
    Key, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Value, WRONG_TYPE, change_stored,
    find_range, from_start, hash_key, lock_shard, parse_number,
};

const LAST_OFFSET: i64 = 4294967295;
const BAD_OFFSET: &str = "-ERR bit offset is not an integer or out of range\r\n";
const BAD_BIT: &str = "-ERR bit is not an integer or out of range\r\n";
const NOT_ZERO_OR_ONE: &str = "-ERR The bit argument must be 1 or 0.\r\n";

type Lane = [u64; 4];

struct Part {
    first: i64,
    last: i64,
    unit: usize,
}

impl Part {
    fn read(words: &[Key]) -> Outcome<Part> {
        let (first, last, unit) = match words {
            [] => return Ok(Part::from(0)),
            [first] => return Ok(Part::from(read_number(first)?)),
            [first, last] => (first, last, None),
            [first, last, unit] => (first, last, Some(unit.to_ascii_uppercase())),
            _ => return Err(SYNTAX_ERROR),
        };
        let first = read_number(first)?;
        let unit = match unit.as_deref() {
            None | Some(b"BYTE") => 8,
            Some(b"BIT") => 1,
            Some(_) => return Err(SYNTAX_ERROR),
        };
        let last = read_number(last)?;
        Ok(Part { first, last, unit })
    }

    fn from(first: i64) -> Part {
        Part {
            first,
            last: -1,
            unit: 8,
        }
    }

    fn bits(&self, text: &[u8]) -> Range<usize> {
        let length = text.len() * 8 / self.unit;
        let last = from_start(self.last, length).max(0);
        let range = find_range((self.first, last), length);
        range.start * self.unit..range.end * self.unit
    }
}

fn read_number(word: &[u8]) -> Outcome<i64> {
    parse_number(word, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)
}

fn read_offset(word: &[u8]) -> Outcome<usize> {
    let offset = parse_number(word, 0..=LAST_OFFSET).ok_or(BAD_OFFSET)?;
    Ok(offset as usize)
}

fn count_words(words: impl IntoIterator<Item = u64>) -> i64 {
    let ones = words.into_iter().map(|word| i64::from(word.count_ones()));
    ones.sum()
}

fn add(first: Lane, second: Lane, third: Lane) -> (Lane, Lane) {
    let differs: Lane = array::from_fn(|i| first[i] ^ second[i]);
    let sum = array::from_fn(|i| differs[i] ^ third[i]);
    let carry = array::from_fn(|i| first[i] & second[i] | differs[i] & third[i]);
    (sum, carry)
}

fn count_blocks(blocks: &[[u8; 256]]) -> i64 {
    let (mut ones, mut twos, mut fours) = Default::default();
    let mut eights = 0;
    for block in blocks {
        let words = block.as_chunks().0;
        let lane = |first| array::from_fn(|i| u64::from_ne_bytes(words[first + i]));
        let (sum, first) = add(ones, lane(0), lane(4));
        let (sum, second) = add(sum, lane(8), lane(12));
        let (sum, third) = add(sum, lane(16), lane(20));
        let (sum, fourth) = add(sum, lane(24), lane(28));
        ones = sum;
        let (sum, first) = add(twos, first, second);
        let (sum, second) = add(sum, third, fourth);
        twos = sum;
        let (sum, carry) = add(fours, first, second);
        fours = sum;
        eights += count_words(carry);
    }
    eights * 8 + count_words(fours) * 4 + count_words(twos) * 2 + count_words(ones)
}

fn count(text: &[u8], bits: Range<usize>) -> i64 {
    let bytes = &text[bits.start / 8..bits.end.div_ceil(8)];
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return 0;
    };
    let before = first & !(u8::MAX >> (bits.start % 8));
    let after = last & !(u8::MAX << (bits.end.wrapping_neg() % 8));
    let (blocks, rest) = bytes.as_chunks();
    let (words, rest) = rest.as_chunks();
    let ones = count_blocks(blocks)
        + count_words(words.iter().map(|word| u64::from_ne_bytes(*word)))
        + count_words(rest.iter().map(|byte| u64::from(*byte)));
    ones - i64::from(before.count_ones() + after.count_ones())
}

fn find(text: &[u8], bit: bool, bits: Range<usize>) -> Option<usize> {
    let skipped = if bit { 0 } else { u8::MAX };
    let start = bits.start / 8;
    let (first, rest) = text[start..bits.end.div_ceil(8)].split_first()?;
    let first = (first ^ skipped) & (u8::MAX >> (bits.start % 8));
    let place = if first != 0 {
        start * 8 + first.leading_zeros() as usize
    } else {
        let words = rest.as_chunks::<8>().0.iter();
        let passed = words.take_while(|word| **word == [skipped; 8]).count() * 8;
        let next = rest[passed..].iter().position(|byte| *byte != skipped)? + passed;
        (start + 1 + next) * 8 + (rest[next] ^ skipped).leading_zeros() as usize
    };
    (place < bits.end).then_some(place)
}

fn position(text: Option<&[u8]>, bit: bool, part: &Part, is_open: bool) -> i64 {
    let Some(text) = text else {
        return if bit { -1 } else { 0 };
    };
    let bits = part.bits(text);
    match find(text, bit, bits.clone()) {
        Some(place) => place as i64,
        None if is_open && !bit && !bits.is_empty() => bits.end as i64,
        None => -1,
    }
}

fn read(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    answer: impl FnOnce(Option<&[u8]>) -> i64,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    let text = match counts::found(shard.get(hash, key)).map(|item| &item.value) {
        Some(Value::Text(text)) => Some(&**text),
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => None,
    };
    write!(replies, ":{}\r\n", answer(text)).ok()
}

fn get(key: &[u8], offset: usize, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    read(key, held, replies, |text| {
        let byte = text.and_then(|text| text.get(offset / 8));
        byte.map_or(0, |byte| i64::from(byte >> (7 - offset % 8) & 1))
    })
}

fn set(
    key: &[u8],
    offset: usize,
    bit: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let mut replaced = None;
    let is_new = shard.get(hash, key).is_none();
    if is_new {
        replaced = shard.insert(hash, key.into(), Value::Text(Key::default()), NEVER);
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let Value::Text(text) = &mut item.value else {
        replies.extend(WRONG_TYPE.as_bytes());
        return Some(());
    };
    let place = offset / 8;
    let grows = place >= text.len();
    if grows {
        let mut bytes = mem::take(text).into_vec();
        bytes.reserve_exact(place + 1 - bytes.len());
        bytes.resize(place + 1, 0);
        *text = bytes.into();
    }
    let mask = 128 >> (offset % 8);
    let before = text[place] & mask != 0;
    if before != bit {
        text[place] ^= mask;
    }
    change_stored(memory, item.memory());
    if !is_new && (grows || before != bit) {
        shard.mark_changed(key);
    }
    drop(shard);
    drop(replaced);
    write!(replies, ":{}\r\n", i32::from(before)).ok()
}

pub fn run(
    name: &[u8],
    key: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let result = match (name, words) {
        (b"SETBIT", [offset, bit]) => read_offset(offset).and_then(|offset| {
            let bit = parse_number(bit, 0..=1).ok_or(BAD_BIT)?;
            Ok(set(key, offset, bit == 1, held, replies))
        }),
        (b"GETBIT", [offset]) => read_offset(offset).map(|offset| get(key, offset, held, replies)),
        (b"BITPOS", [bit, words @ ..]) => read_number(bit).and_then(|bit| {
            let bit = (0..=1).contains(&bit).then_some(bit == 1);
            let bit = bit.ok_or(NOT_ZERO_OR_ONE)?;
            let part = Part::read(words)?;
            let is_open = words.len() < 2;
            Ok(read(key, held, replies, |text| {
                position(text, bit, &part, is_open)
            }))
        }),
        _ => Part::read(words).map(|part| {
            read(key, held, replies, |text| {
                let text = text.unwrap_or_default();
                if part.first < 0 && part.last < part.first {
                    return 0;
                }
                count(text, part.bits(text))
            })
        }),
    };
    result.unwrap_or_else(|error| {
        replies.extend(error.as_bytes());
        Some(())
    })
}
