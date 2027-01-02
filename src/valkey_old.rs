use crate::Key;
use crate::valkey_format::{read_array, read_slice};
use crate::valkey_small::{END, UNKNOWN_COUNT, write_number};

const FIRST_START: usize = 10;
const LONG_SIZE: u8 = 0xfe;
const MANY_PAIRS: u8 = 0xfe;

pub fn read_ziplist(bytes: &[u8]) -> Option<Vec<Key>> {
    let mut rest = bytes;
    let total = u32::from_le_bytes(read_array(&mut rest)?);
    let last = u32::from_le_bytes(read_array(&mut rest)?);
    let count = u16::from_le_bytes(read_array(&mut rest)?);
    let mut rest = rest.strip_suffix(&[END])?;
    let (mut entries, mut start, mut size) = (Vec::new(), FIRST_START, 0);
    while !rest.is_empty() {
        let length = rest.len();
        entries.push(read_entry(size, &mut rest)?);
        start += size;
        size = length - rest.len();
    }
    let is_counted = count == UNKNOWN_COUNT || usize::from(count) == entries.len();
    let is_whole = total as usize == bytes.len() && last as usize == start;
    (is_counted && is_whole).then_some(entries)
}

fn read_entry(size_before: usize, rest: &mut &[u8]) -> Option<Key> {
    (read_size(rest)? == size_before as u64).then_some(())?;
    let [first] = read_array(rest)?;
    let length = match first {
        0..0x40 => first.into(),
        0x40..0x80 => {
            let [second] = read_array(rest)?;
            u16::from_be_bytes([first & 0x3f, second]).into()
        }
        0x80..0xc0 => u32::from_be_bytes(read_array(rest)?).into(),
        _ => return read_number(first, rest).map(write_number),
    };
    read_slice(length, rest).map(Key::from)
}

fn read_number(first: u8, rest: &mut &[u8]) -> Option<i64> {
    let number = match first {
        0xc0 => i16::from_le_bytes(read_array(rest)?).into(),
        0xd0 => i32::from_le_bytes(read_array(rest)?).into(),
        0xe0 => i64::from_le_bytes(read_array(rest)?),
        0xf0 => {
            let [low, middle, high] = read_array(rest)?;
            (i32::from_le_bytes([0, low, middle, high]) >> 8).into()
        }
        0xf1..0xfe => (first - 0xf1).into(),
        0xfe => i8::from_le_bytes(read_array(rest)?).into(),
        _ => return None,
    };
    Some(number)
}

fn read_size(rest: &mut &[u8]) -> Option<u64> {
    let [first] = read_array(rest)?;
    match first {
        LONG_SIZE => Some(u32::from_le_bytes(read_array(rest)?).into()),
        END => None,
        _ => Some(first.into()),
    }
}

pub fn read_zipmap(bytes: &[u8]) -> Option<Vec<Key>> {
    let (count, rest) = bytes.split_first()?;
    let mut rest = rest.strip_suffix(&[END])?;
    let mut parts = Vec::new();
    while !rest.is_empty() {
        let length = read_length(&mut rest)?;
        parts.push(read_slice(length, &mut rest)?.into());
        let length = read_length(&mut rest)?;
        let [free] = read_array(&mut rest)?;
        parts.push(read_slice(length, &mut rest)?.into());
        read_slice(free.into(), &mut rest)?;
    }
    let is_counted = *count == MANY_PAIRS || usize::from(*count) * 2 == parts.len();
    is_counted.then_some(parts)
}

fn read_length(rest: &mut &[u8]) -> Option<u64> {
    let is_long = rest.first() == Some(&LONG_SIZE);
    read_size(rest).filter(|length| !is_long || *length >= LONG_SIZE.into())
}
