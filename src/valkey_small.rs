use crate::counts::{self, CHECKED_PARTS};
use crate::large_list::ListBuilder;
use crate::sorted_set::{SortedSet, read_float};
use crate::valkey_format::{read_array, read_length, read_slice, read_text};
use crate::valkey_old::{read_ziplist, read_zipmap};
use crate::{Group, Hash, Key, NEVER, Set};

const ZIPMAP: u8 = 9;
const OLD_LIST: u8 = 10;
const WHOLE_SET: u8 = 11;
const OLD_SORTED_SET: u8 = 12;
const OLD_HASH: u8 = 13;
const OLD_LONG_LIST: u8 = 14;
const HASH: u8 = 16;
const SORTED_SET: u8 = 17;
const LIST: u8 = 18;
const SET: u8 = 20;
const LONG_VALUE: u64 = 1;
const LISTPACK: u64 = 2;
pub const UNKNOWN_COUNT: u16 = u16::MAX;
pub const END: u8 = 0xff;
const MOST_IN_ONE_BYTE: usize = 127;

pub struct Entries<'a> {
    rest: &'a [u8],
    left: usize,
}

enum Entry<'a> {
    Text(&'a [u8]),
    Number(i64),
}

impl<'a> Entries<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        counts::add(CHECKED_PARTS, 1);
        let mut rest = bytes;
        let total = u32::from_le_bytes(read_array(&mut rest)?);
        let count = u16::from_le_bytes(read_array(&mut rest)?);
        let rest = rest.strip_suffix(&[END])?;
        let left = count_entries(rest)?;
        let is_counted = count == UNKNOWN_COUNT || usize::from(count) == left;
        (is_counted && total as usize == bytes.len()).then_some(Entries { rest, left })
    }
}

impl Iterator for Entries<'_> {
    type Item = Key;

    fn next(&mut self) -> Option<Key> {
        let entry = read_entry(&mut self.rest)?;
        self.left -= 1;
        Some(match entry {
            Entry::Text(text) => text.into(),
            Entry::Number(number) => write_number(number),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Entries<'_> {}

fn count_entries(mut rest: &[u8]) -> Option<usize> {
    let mut count = 0;
    while !rest.is_empty() {
        read_entry(&mut rest)?;
        count += 1;
    }
    Some(count)
}

pub fn read_group(kind: u8, rest: &mut &[u8]) -> Option<Group> {
    match kind {
        LIST => return read_list(rest),
        OLD_LONG_LIST => return read_old_list(rest),
        _ => {}
    }
    let bytes = read_text(rest)?;
    let group = match kind {
        ZIPMAP => read_hash(read_zipmap(&bytes)?.into_iter())?,
        OLD_LIST => make_list(read_ziplist(&bytes)?),
        OLD_SORTED_SET => read_sorted_set(read_ziplist(&bytes)?.into_iter())?,
        OLD_HASH => read_hash(read_ziplist(&bytes)?.into_iter())?,
        WHOLE_SET => Group::Set(read_whole_numbers(&bytes)?),
        SET => read_set(Entries::new(&bytes)?)?,
        HASH => read_hash(Entries::new(&bytes)?)?,
        SORTED_SET => read_sorted_set(Entries::new(&bytes)?)?,
        _ => return None,
    };
    (group.len() > 0).then_some(group)
}

fn read_list(rest: &mut &[u8]) -> Option<Group> {
    let mut values = ListBuilder::default();
    for _ in 0..read_length(rest)? {
        let kind = read_length(rest)?;
        let bytes = read_text(rest)?;
        match kind {
            LONG_VALUE if !bytes.is_empty() => values.add(bytes),
            LISTPACK => Entries::new(&bytes)?.for_each(|value| values.add(value)),
            _ => return None,
        }
    }
    let list = Group::List(values.finish());
    (list.len() > 0).then_some(list)
}

fn read_old_list(rest: &mut &[u8]) -> Option<Group> {
    let mut values = ListBuilder::default();
    for _ in 0..read_length(rest)? {
        let entries = read_ziplist(&read_text(rest)?)?;
        entries.into_iter().for_each(|value| values.add(value));
    }
    let list = Group::List(values.finish());
    (list.len() > 0).then_some(list)
}

fn make_list(entries: Vec<Key>) -> Group {
    let mut values = ListBuilder::default();
    entries.into_iter().for_each(|value| values.add(value));
    Group::List(values.finish())
}

fn read_set(entries: Entries) -> Option<Group> {
    let mut set = Set::with_room(entries.len());
    for mut name in entries {
        set.add(&mut name).then_some(())?;
    }
    Some(Group::Set(set))
}

fn read_hash(mut entries: impl ExactSizeIterator<Item = Key>) -> Option<Group> {
    let count = count_pairs(&entries)?;
    let mut hash = Hash::with_room(count);
    while let (Some(name), Some(value)) = (entries.next(), entries.next()) {
        hash.set(&mut [name, value], None, NEVER);
    }
    let group = Group::Hash(hash);
    (group.len() == count).then_some(group)
}

fn read_sorted_set(mut entries: impl ExactSizeIterator<Item = Key>) -> Option<Group> {
    let count = count_pairs(&entries)?;
    let mut set = SortedSet::with_room(count);
    while let (Some(mut name), Some(score)) = (entries.next(), entries.next()) {
        set.put(&mut name, read_float(&score)?)?;
    }
    (set.len() == count).then_some(Group::SortedSet(set))
}

fn count_pairs(entries: &impl ExactSizeIterator) -> Option<usize> {
    entries.len().is_multiple_of(2).then(|| entries.len() / 2)
}

fn read_whole_numbers(bytes: &[u8]) -> Option<Set> {
    counts::add(CHECKED_PARTS, 1);
    let mut rest = bytes;
    let width = u32::from_le_bytes(read_array(&mut rest)?);
    let count = u32::from_le_bytes(read_array(&mut rest)?);
    let is_whole = u64::from(width) * u64::from(count) == rest.len() as u64;
    is_whole.then_some(())?;
    match width {
        2 => read_numbers(rest, |bytes| i16::from_le_bytes(bytes).into()),
        4 => read_numbers(rest, |bytes| i32::from_le_bytes(bytes).into()),
        8 => read_numbers(rest, i64::from_le_bytes),
        _ => None,
    }
}

fn read_numbers<const WIDTH: usize>(bytes: &[u8], read: fn([u8; WIDTH]) -> i64) -> Option<Set> {
    let numbers = bytes.as_chunks().0.iter().map(|number| read(*number));
    let is_in_order = numbers.clone().is_sorted_by(|one, next| one < next);
    is_in_order.then_some(())?;
    let mut set = Set::with_room(numbers.len());
    for number in numbers {
        set.add(&mut write_number(number));
    }
    Some(set)
}

pub fn write_number(number: i64) -> Key {
    number.to_string().into_bytes().into()
}

fn read_entry<'a>(rest: &mut &'a [u8]) -> Option<Entry<'a>> {
    let before = rest.len();
    let [first] = read_array(rest)?;
    let entry = match first {
        0..0x80 => Entry::Number(first.into()),
        0x80..0xc0 => Entry::Text(read_slice((first & 0x3f).into(), rest)?),
        0xe0..0xf0 => {
            let [second] = read_array(rest)?;
            let length = u16::from_be_bytes([first & 0xf, second]);
            Entry::Text(read_slice(length.into(), rest)?)
        }
        0xf0 => {
            let length = u32::from_le_bytes(read_array(rest)?);
            Entry::Text(read_slice(length.into(), rest)?)
        }
        _ => Entry::Number(read_number(first, rest)?),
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
