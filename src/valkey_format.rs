use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::large_list::ListBuilder;
use crate::sorted_set::{SortedSet, read_float};
use crate::valkey_small::read_group;
use crate::valkey_streams::read_stream;
use crate::{Group, Hash, Key, NEVER, Outcome, Set, Value};

pub const DAMAGED: &str = "-ERR DUMP payload version or checksum are wrong\r\n";
pub const BAD_DATA: &str = "-ERR Bad data format\r\n";
const CUT_LIBRARY: &str = "Failed loading library payload";
const NO_LIBRARY: &str = "given type is not a function";
const OLD_LIBRARY: &str = "Pre-GA function format not supported";
const END_LENGTH: usize = 10;
const MOST_FROM_ONE_BYTE: u64 = 88;
const TEXT: u8 = 0;
const LIST: u8 = 1;
const SET: u8 = 2;
const SORTED_SET_WITH_TEXTS: u8 = 3;
const HASH: u8 = 4;
const SORTED_SET: u8 = 5;
const OLD_STREAM: u8 = 15;
const STREAM: u8 = 21;
const EXPIRING_HASH: u8 = 22;
const WITHOUT_EXPIRY: i64 = -1;
const NOT_A_NUMBER: u8 = 0xfd;
const HIGHEST: u8 = 0xfe;
const LOWEST: u8 = 0xff;
const LIBRARY: u8 = 0xf5;
const LIBRARY_BEFORE_RELEASE: u8 = 0xf6;
const POLYNOMIAL: u64 = 0xad93d23594c935a9_u64.reverse_bits();

pub const SETTING: &str = "rdb-version-check";
pub const SUMS_SETTING: &str = "rdbchecksum";
pub const CHECKS: [&str; 2] = ["strict", "relaxed"];
const BAD_CHECK: &str = "argument(s) must be one of the following: strict, relaxed";

static IS_RELAXED: AtomicBool = AtomicBool::new(false);
pub static WRITES_SUMS: AtomicBool = AtomicBool::new(true);
pub static SKIPS_SUMS: AtomicBool = AtomicBool::new(false);

static SUMS: [[u64; 256]; 16] = {
    let mut sums = [[0; 256]; 16];
    let mut place = 0;
    while place < 16 * 256 {
        let (zeros, byte) = (place / 256, place % 256);
        let mut sum = match zeros {
            0 => byte as u64,
            _ => sums[zeros - 1][byte],
        };
        let mut bit = 0;
        while bit < 8 {
            sum = (sum >> 1) ^ ((sum & 1) * POLYNOMIAL);
            bit += 1;
        }
        sums[zeros][byte] = sum;
        place += 1;
    }
    sums
};

pub fn read_check(text: &[u8]) -> Outcome<bool> {
    let is_one = |check: &str| text.eq_ignore_ascii_case(check.as_bytes());
    let place = CHECKS.into_iter().position(is_one);
    place.map(|place| place > 0).ok_or(BAD_CHECK)
}

pub fn relax(is_relaxed: bool) {
    IS_RELAXED.store(is_relaxed, Relaxed);
}

pub fn show_check() -> String {
    CHECKS[usize::from(IS_RELAXED.load(Relaxed))].into()
}

pub fn takes_any(version: u16) -> bool {
    version > 0 && IS_RELAXED.load(Relaxed)
}

pub fn from_bytes(bytes: &[u8]) -> Outcome<Value> {
    let mut rest = find_content(bytes).ok_or(DAMAGED)?;
    read_value(&mut rest).ok_or(BAD_DATA)
}

fn find_content(bytes: &[u8]) -> Option<&[u8]> {
    let (summed, sum) = bytes.split_last_chunk()?;
    let (content, version) = summed.split_last_chunk()?;
    let version = u16::from_le_bytes(*version);
    let is_known = matches!(version, 1..=11 | 80 | 81) || takes_any(version);
    let is_whole = || add_up(0, summed) == u64::from_le_bytes(*sum);
    (is_known && (SKIPS_SUMS.load(Relaxed) || is_whole())).then_some(content)
}

pub fn check_libraries(bytes: &[u8]) -> Option<&[u8]> {
    find_content(bytes).map(|_| bytes)
}

pub fn next_library(rest: &mut &[u8]) -> Option<Result<Key, &'static str>> {
    let (mark, text) = rest.split_first().filter(|_| rest.len() > END_LENGTH)?;
    *rest = text;
    Some(match *mark {
        LIBRARY => read_text(rest).ok_or(CUT_LIBRARY),
        LIBRARY_BEFORE_RELEASE => Err(OLD_LIBRARY),
        _ => Err(NO_LIBRARY),
    })
}

pub fn add_up(sum: u64, bytes: &[u8]) -> u64 {
    let (blocks, rest) = bytes.as_chunks();
    let sum = blocks.iter().fold(sum, add_block);
    rest.iter().fold(sum, |sum, byte| {
        (sum >> 8) ^ SUMS[0][usize::from(sum as u8 ^ byte)]
    })
}

fn add_block(sum: u64, block: &[u8; 16]) -> u64 {
    let mixed = u128::from_le_bytes(*block) ^ u128::from(sum);
    let places = mixed.to_be_bytes().map(usize::from);
    let sums = SUMS.iter().zip(places).map(|(sums, place)| sums[place]);
    sums.fold(0, |all, sum| all ^ sum)
}

fn read_value(rest: &mut &[u8]) -> Option<Value> {
    let [kind] = read_array(rest)?;
    read_value_of(kind, rest)
}

pub fn read_value_of(kind: u8, rest: &mut &[u8]) -> Option<Value> {
    if kind == TEXT {
        return read_text(rest).map(Value::Text);
    }
    let group = match kind {
        LIST | SET | SORTED_SET_WITH_TEXTS | HASH | SORTED_SET | EXPIRING_HASH => {
            read_plain(kind, rest)?
        }
        OLD_STREAM | STREAM => read_stream(kind == OLD_STREAM, rest)?,
        _ => read_group(kind, rest)?,
    };
    Some(Value::Group(Box::new(group)))
}

fn read_plain(kind: u8, rest: &mut &[u8]) -> Option<Group> {
    let count = read_length(rest).filter(|count| *count > 0)?;
    let group = match kind {
        LIST => read_list(count, rest)?,
        SET => read_set(count, rest)?,
        HASH => read_hash(count, rest, |_| Some(NEVER))?,
        EXPIRING_HASH => read_hash(count, rest, read_expiry)?,
        SORTED_SET_WITH_TEXTS => read_sorted_set(count, rest, read_text_score)?,
        _ => read_sorted_set(count, rest, read_score)?,
    };
    (group.len() as u64 == count).then_some(group)
}

fn read_list(count: u64, rest: &mut &[u8]) -> Option<Group> {
    let mut values = ListBuilder::default();
    for _ in 0..count {
        values.add(read_text(rest)?);
    }
    Some(Group::List(values.finish()))
}

fn read_set(count: u64, rest: &mut &[u8]) -> Option<Group> {
    let mut set = Set::default();
    for _ in 0..count {
        set.add(&mut read_text(rest)?);
    }
    Some(Group::Set(set))
}

fn read_hash(
    count: u64,
    rest: &mut &[u8],
    read_expiry: fn(&mut &[u8]) -> Option<i64>,
) -> Option<Group> {
    let mut hash = Hash::default();
    for _ in 0..count {
        let mut pair = [read_text(rest)?, read_text(rest)?];
        hash.set(&mut pair, Some(read_expiry(rest)?), NEVER);
    }
    Some(Group::Hash(hash))
}

fn read_expiry(rest: &mut &[u8]) -> Option<i64> {
    match i64::from_le_bytes(read_array(rest)?) {
        WITHOUT_EXPIRY => Some(NEVER),
        expiry => (expiry >= 0).then_some(expiry.max(1)),
    }
}

fn read_sorted_set(
    count: u64,
    rest: &mut &[u8],
    read_score: fn(&mut &[u8]) -> Option<f64>,
) -> Option<Group> {
    let mut set = SortedSet::default();
    for _ in 0..count {
        let mut name = read_text(rest)?;
        set.put(&mut name, read_score(rest)?)?;
    }
    Some(Group::SortedSet(set))
}

fn read_score(rest: &mut &[u8]) -> Option<f64> {
    let score = f64::from_le_bytes(read_array(rest)?);
    (!score.is_nan()).then_some(score)
}

fn read_text_score(rest: &mut &[u8]) -> Option<f64> {
    let [length] = read_array(rest)?;
    match length {
        NOT_A_NUMBER => None,
        HIGHEST => Some(f64::INFINITY),
        LOWEST => Some(f64::NEG_INFINITY),
        _ => read_float(read_slice(length.into(), rest)?),
    }
}

pub fn read_text(rest: &mut &[u8]) -> Option<Key> {
    let (first, mut after) = rest.split_first()?;
    let number = match first {
        0xc0 => i8::from_le_bytes(read_array(&mut after)?).into(),
        0xc1 => i16::from_le_bytes(read_array(&mut after)?).into(),
        0xc2 => i32::from_le_bytes(read_array(&mut after)?),
        0xc3 => {
            *rest = after;
            return read_packed(rest);
        }
        _ => {
            let length = read_length(rest)?;
            return read_slice(length, rest).map(Key::from);
        }
    };
    *rest = after;
    Some(number.to_string().into_bytes().into())
}

pub fn read_length(rest: &mut &[u8]) -> Option<u64> {
    let [first] = read_array(rest)?;
    match first {
        0..0x40 => Some(first.into()),
        0x40..0x80 => {
            let [second] = read_array(rest)?;
            Some(u16::from_be_bytes([first & 0x3f, second]).into())
        }
        0x80 => Some(u32::from_be_bytes(read_array(rest)?).into()),
        0x81 => Some(u64::from_be_bytes(read_array(rest)?)),
        _ => None,
    }
}

pub fn read_array<const LENGTH: usize>(rest: &mut &[u8]) -> Option<[u8; LENGTH]> {
    let (array, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(*array)
}

pub fn read_slice<'a>(length: u64, rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (slice, after) = rest.split_at_checked(usize::try_from(length).ok()?)?;
    *rest = after;
    Some(slice)
}

fn read_packed(rest: &mut &[u8]) -> Option<Key> {
    let packed_length = read_length(rest)?;
    let length = read_length(rest)?;
    let mut packed = read_slice(packed_length, rest)?;
    (length <= packed_length * MOST_FROM_ONE_BYTE).then_some(())?;
    let mut text = Vec::with_capacity(length as usize);
    while !packed.is_empty() && text.len() as u64 <= length {
        unpack_part(&mut packed, &mut text)?;
    }
    (text.len() as u64 == length).then(|| text.into())
}

fn unpack_part(packed: &mut &[u8], text: &mut Vec<u8>) -> Option<()> {
    let [first] = read_array(packed)?;
    let (mut count, high) = (usize::from(first >> 5), first & 0x1f);
    if count == 0 {
        text.extend(read_slice(u64::from(high) + 1, packed)?);
        return Some(());
    }
    if count == 7 {
        let [more] = read_array(packed)?;
        count += usize::from(more);
    }
    let [low] = read_array(packed)?;
    let distance = usize::from(u16::from_be_bytes([high, low])) + 1;
    let start = text.len().checked_sub(distance)?;
    for place in start..start + count + 2 {
        text.push(text[place]);
    }
    Some(())
}
