use crate::sorted_set::{SortedSet, read_float};
use crate::valkey_format::{read_array, read_length, read_slice, read_text};
use crate::{Group, Hash, Key, List, NEVER, Set};

const WHOLE_SET: u8 = 11;
const HASH: u8 = 16;
const SORTED_SET: u8 = 17;
const LIST: u8 = 18;
const SET: u8 = 20;
const LONG_VALUE: u64 = 1;
const LISTPACK: u64 = 2;
const UNKNOWN_COUNT: u16 = u16::MAX;
const END: u8 = 0xff;
const MOST_IN_ONE_BYTE: usize = 127;

pub fn read_group(kind: u8, rest: &mut &[u8]) -> Option<Group> {
    if kind == LIST {
        return read_list(rest);
    }
    let bytes = read_text(rest)?;
    match kind {
        WHOLE_SET => read_set(read_whole_numbers(&bytes)?),
        SET => read_set(read_listpack(&bytes)?),
        HASH => read_hash(read_listpack(&bytes)?),
        SORTED_SET => read_sorted_set(read_listpack(&bytes)?),
        _ => None,
    }
}

fn read_list(rest: &mut &[u8]) -> Option<Group> {
    let mut values = Vec::new();
    for _ in 0..read_length(rest)? {
        let kind = read_length(rest)?;
        let bytes = read_text(rest)?;
        match kind {
            LONG_VALUE if !bytes.is_empty() => values.push(bytes),
            LISTPACK => values.extend(read_listpack(&bytes)?),
            _ => return None,
        }
    }
    let values: Vec<_> = values.iter().map(|value| &**value).collect();
    (!values.is_empty()).then(|| Group::List(List::from_values(&values)))
}

fn read_set(mut names: Vec<Key>) -> Option<Group> {
    let mut set = Set::default();
    let are_new = names.iter_mut().all(|name| set.add(name));
    (are_new && !names.is_empty()).then_some(Group::Set(set))
}

fn read_hash(mut entries: Vec<Key>) -> Option<Group> {
    let mut hash = Hash::default();
    let pairs = find_pairs(&mut entries)?;
    for pair in &mut *pairs {
        hash.set(pair, None, NEVER);
    }
    let group = Group::Hash(hash);
    (group.len() == pairs.len()).then_some(group)
}

fn read_sorted_set(mut entries: Vec<Key>) -> Option<Group> {
    let mut set = SortedSet::default();
    let pairs = find_pairs(&mut entries)?;
    for [name, score] in &mut *pairs {
        set.put(name, read_float(score)?)?;
    }
    (set.len() == pairs.len()).then_some(Group::SortedSet(set))
}

fn find_pairs(entries: &mut [Key]) -> Option<&mut [[Key; 2]]> {
    let (pairs, rest) = entries.as_chunks_mut();
    (!pairs.is_empty() && rest.is_empty()).then_some(pairs)
}

fn read_whole_numbers(bytes: &[u8]) -> Option<Vec<Key>> {
    let mut rest = bytes;
    let width = u32::from_le_bytes(read_array(&mut rest)?);
    let count = u32::from_le_bytes(read_array(&mut rest)?);
    let numbers = match width {
        2 => read_numbers(rest, |bytes| i16::from_le_bytes(bytes).into()),
        4 => read_numbers(rest, |bytes| i32::from_le_bytes(bytes).into()),
        8 => read_numbers(rest, i64::from_le_bytes),
        _ => return None,
    };
    let is_whole = u64::from(width) * u64::from(count) == rest.len() as u64;
    let is_in_order = numbers.is_sorted_by(|one, next| one < next);
    (is_whole && is_in_order).then(|| numbers.into_iter().map(write_number).collect())
}

fn read_numbers<const WIDTH: usize>(bytes: &[u8], read: fn([u8; WIDTH]) -> i64) -> Vec<i64> {
    let (numbers, _) = bytes.as_chunks();
    numbers.iter().map(|number| read(*number)).collect()
}

fn write_number(number: i64) -> Key {
    number.to_string().into_bytes().into()
}

pub fn read_listpack(bytes: &[u8]) -> Option<Vec<Key>> {
    let mut rest = bytes;
    let total = u32::from_le_bytes(read_array(&mut rest)?);
    let count = u16::from_le_bytes(read_array(&mut rest)?);
    let mut rest = rest.strip_suffix(&[END])?;
    let mut entries = Vec::new();
    while !rest.is_empty() {
        entries.push(read_entry(&mut rest)?);
    }
    let is_counted = count == UNKNOWN_COUNT || usize::from(count) == entries.len();
    (is_counted && total as usize == bytes.len()).then_some(entries)
}

fn read_entry(rest: &mut &[u8]) -> Option<Key> {
    let before = rest.len();
    let [first] = read_array(rest)?;
    let entry = match first {
        0..0x80 => write_number(first.into()),
        0x80..0xc0 => read_slice((first & 0x3f).into(), rest)?.into(),
        0xe0..0xf0 => {
            let [second] = read_array(rest)?;
            let length = u16::from_be_bytes([first & 0xf, second]);
            read_slice(length.into(), rest)?.into()
        }
        0xf0 => {
            let length = u32::from_le_bytes(read_array(rest)?);
            read_slice(length.into(), rest)?.into()
        }
        _ => write_number(read_number(first, rest)?),
    };
    skip_size(before - rest.len(), rest)?;
    Some(entry)
}

fn read_number(first: u8, rest: &mut &[u8]) -> Option<i64> {
    let number = match first {
        0xc0..0xe0 => {
            let [second] = read_array(rest)?;
            (i16::from_be_bytes([first, second]) << 3 >> 3).into()
        }
        0xf1 => i16::from_le_bytes(read_array(rest)?).into(),
        0xf2 => {
            let [low, middle, high] = read_array(rest)?;
            (i32::from_le_bytes([0, low, middle, high]) >> 8).into()
        }
        0xf3 => i32::from_le_bytes(read_array(rest)?).into(),
        0xf4 => i64::from_le_bytes(read_array(rest)?),
        _ => return None,
    };
    Some(number)
}

fn skip_size(size: usize, rest: &mut &[u8]) -> Option<()> {
    let next = size + usize::from(size > MOST_IN_ONE_BYTE);
    let mut widths = count_sevens(size)..=count_sevens(next);
    *rest = widths.find_map(|width| skip_size_of(width, size, rest))?;
    Some(())
}

fn count_sevens(size: usize) -> usize {
    size.ilog2() as usize / 7 + 1
}

fn skip_size_of(width: usize, size: usize, rest: &[u8]) -> Option<&[u8]> {
    let (bytes, after) = rest.split_at_checked(width)?;
    let (first, others) = bytes.split_first()?;
    let is_marked = *first < 0x80 && others.iter().all(|byte| *byte >= 0x80);
    let sevens = bytes.iter().map(|byte| usize::from(byte & 0x7f));
    let read = sevens.fold(0, |read, seven| read << 7 | seven);
    (is_marked && read == size).then_some(after)
}
