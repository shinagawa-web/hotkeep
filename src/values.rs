use crate::packed::Packed;
use crate::path_hashes::PathHash;
use crate::sorted_set::SortedSet;
use crate::stream::{Id, NewId, Stream};
use crate::stream_groups::Readers;
use crate::whole::read_whole;
use crate::{Group, Hash, Key, List, NEVER, Set, Value, View};

type Reader = fn(&mut &[u8]) -> Option<Value>;

const VERSION: u8 = 1;
const TEXT: u8 = 0;
const LIST: u8 = 1;
const SET: u8 = 2;
const HASH: u8 = 3;
const SORTED_SET: u8 = 4;
const PATHS: u8 = 5;
const STREAM: u8 = 6;
const SET_WITHOUT_TEXTS: u8 = 7;
const READERS: [Reader; 8] = [
    read_text,
    read_list,
    read_set,
    read_hash,
    read_sorted_set,
    read_paths,
    read_stream,
    read_set_without_texts,
];
const SUM_START: u64 = 0xcbf29ce484222325;
const SUM_FACTOR: u64 = 0x9e3779b97f4a7c15;

pub fn to_bytes(value: View) -> Vec<u8> {
    let mut bytes = vec![VERSION];
    match value {
        View::Text(text) => {
            bytes.push(TEXT);
            write_bytes(text, &mut bytes);
        }
        View::Group(group) => write_group(group, &mut bytes),
    }
    let sum = add_up(&bytes);
    bytes.extend(sum.to_le_bytes());
    bytes
}

pub fn from_bytes(bytes: &[u8]) -> Option<Value> {
    let (content, sum) = bytes.split_last_chunk()?;
    let is_whole = add_up(content) == u64::from_le_bytes(*sum);
    let content = is_whole.then_some(content)?;
    let (kind, mut rest) = content.strip_prefix(&[VERSION])?.split_first()?;
    let value = READERS.get(usize::from(*kind))?(&mut rest)?;
    rest.is_empty().then_some(value)
}

pub fn add_up(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks();
    let words = words.iter().map(|word| u64::from_le_bytes(*word));
    let numbers = words.chain(rest.iter().map(|byte| u64::from(*byte)));
    numbers.fold(SUM_START, |sum, number| {
        (sum.rotate_left(29) ^ number).wrapping_mul(SUM_FACTOR)
    })
}

fn write_group(group: &Group, bytes: &mut Vec<u8>) {
    let kind = match group {
        Group::List(_) => LIST,
        Group::Set(set) if set.lost_texts() => SET_WITHOUT_TEXTS,
        Group::Set(_) => SET,
        Group::Hash(_) => HASH,
        Group::SortedSet(_) => SORTED_SET,
        Group::Paths(_) => PATHS,
        Group::Stream(_) => STREAM,
    };
    bytes.push(kind);
    write_number(group.len() as u64, bytes);
    match group {
        Group::List(list) => {
            list.values().for_each(|value| write_bytes(&value, bytes));
        }
        Group::Set(Set::Small(packed) | Set::Digits(packed) | Set::Table(packed)) => {
            packed.entries(0).for_each(|name| write_bytes(name, bytes));
        }
        Group::Set(Set::Whole(whole)) => {
            whole.all().for_each(|name| write_bytes(&name, bytes));
        }
        Group::Set(Set::Large(large)) => {
            let members = large.members.items.iter();
            members.for_each(|member| write_bytes(&member.name, bytes));
        }
        Group::Hash(hash) => {
            let mut places = 0..;
            hash.visit(NEVER, |field, value| {
                write_bytes(field, bytes);
                write_bytes(value, bytes);
                write_number(hash.expiry(places.next()?).max(0) as u64, bytes);
                Some(())
            });
        }
        Group::SortedSet(set) => {
            for (name, score) in set.in_order() {
                write_bytes(name, bytes);
                bytes.extend(score.to_le_bytes());
            }
        }
        Group::Paths(paths) => {
            for (path, fields) in &paths.paths {
                write_bytes(path, bytes);
                write_number(fields.len() as u64, bytes);
                fields.visit(NEVER, |field, value| {
                    write_bytes(field, bytes);
                    write_bytes(value, bytes);
                    Some(())
                });
            }
        }
        Group::Stream(stream) => {
            for entry in stream.range(Id::default(), Id::LAST, usize::MAX) {
                write_id(entry.id, bytes);
                write_number(entry.pairs().count() as u64 / 2, bytes);
                entry.pairs().for_each(|text| write_bytes(text, bytes));
            }
            write_id(stream.last, bytes);
            write_id(stream.deleted, bytes);
            write_number(stream.added, bytes);
            write_number(stream.groups.len() as u64, bytes);
            for (name, group) in &stream.groups {
                write_bytes(name, bytes);
                group.save(bytes);
            }
        }
    }
}

pub fn write_number(mut number: u64, bytes: &mut Vec<u8>) {
    while number > 0x7f {
        bytes.push(number as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
}

pub fn write_bytes(text: &[u8], bytes: &mut Vec<u8>) {
    write_number(text.len() as u64, bytes);
    bytes.extend(text);
}

pub fn write_id(id: Id, bytes: &mut Vec<u8>) {
    write_number(id.time, bytes);
    write_number(id.sequence, bytes);
}

pub fn read_number(rest: &mut &[u8]) -> Option<u64> {
    let last = rest.iter().position(|byte| *byte <= 0x7f)?;
    let (digits, after) = rest.split_at(last + 1);
    *rest = after;
    let digits = digits.iter().rev().map(|byte| u64::from(byte & 0x7f));
    Some(digits.fold(0, |number, digit| (number << 7) | digit))
}

pub fn read_bytes(rest: &mut &[u8]) -> Option<Key> {
    read_slice(rest).map(Key::from)
}

fn read_slice<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(read_number(rest)?).ok()?;
    let (text, after) = rest.split_at_checked(length)?;
    *rest = after;
    Some(text)
}

pub fn read_signed(rest: &mut &[u8]) -> Option<i64> {
    i64::try_from(read_number(rest)?).ok()
}

fn read_count(rest: &mut &[u8]) -> Option<u64> {
    read_number(rest).filter(|count| *count > 0)
}

pub fn read_id(rest: &mut &[u8]) -> Option<Id> {
    let time = read_number(rest)?;
    let sequence = read_number(rest)?;
    Some(Id { time, sequence })
}

fn read_text(rest: &mut &[u8]) -> Option<Value> {
    read_bytes(rest).map(Value::Text)
}

fn read_list(rest: &mut &[u8]) -> Option<Value> {
    let values = (0..read_count(rest)?).map(|_| read_slice(rest));
    let list = List::from_values(&values.collect::<Option<Vec<_>>>()?);
    Some(Value::Group(Box::new(Group::List(list))))
}

fn read_set(rest: &mut &[u8]) -> Option<Value> {
    let count = read_count(rest)?;
    fill_set(Set::default(), count, rest)
}

fn read_set_without_texts(rest: &mut &[u8]) -> Option<Value> {
    let count = read_count(rest)?;
    let first = read_bytes(rest).filter(|name| read_whole(name).is_some())?;
    let mut packed = Packed::default();
    packed.push(&first);
    fill_set(Set::Small(packed), count - 1, rest)
}

fn fill_set(mut set: Set, count: u64, rest: &mut &[u8]) -> Option<Value> {
    for _ in 0..count {
        set.add(&mut read_bytes(rest)?);
    }
    Some(Value::Group(Box::new(Group::Set(set))))
}

fn read_hash(rest: &mut &[u8]) -> Option<Value> {
    let mut hash = Hash::default();
    for _ in 0..read_count(rest)? {
        let mut pair = [read_bytes(rest)?, read_bytes(rest)?];
        let expiry = match read_signed(rest)? {
            0 => NEVER,
            expiry => expiry,
        };
        hash.set(&mut pair, Some(expiry), NEVER);
    }
    Some(Value::Group(Box::new(Group::Hash(hash))))
}

fn read_sorted_set(rest: &mut &[u8]) -> Option<Value> {
    let mut set = SortedSet::default();
    for _ in 0..read_count(rest)? {
        let mut name = read_bytes(rest)?;
        let (score, after) = rest.split_first_chunk()?;
        *rest = after;
        set.put(&mut name, f64::from_le_bytes(*score))?;
    }
    Some(Value::Group(Box::new(Group::SortedSet(set))))
}

fn read_paths(rest: &mut &[u8]) -> Option<Value> {
    let mut paths = PathHash::default();
    for _ in 0..read_count(rest)? {
        let mut path = read_bytes(rest)?;
        let pairs = (0..read_count(rest)?).flat_map(|_| [read_bytes(rest), read_bytes(rest)]);
        paths.set(&mut path, &mut pairs.collect::<Option<Vec<_>>>()?);
    }
    Some(Value::Group(Box::new(Group::Paths(Box::new(paths)))))
}

fn read_stream(rest: &mut &[u8]) -> Option<Value> {
    let mut stream = Stream::default();
    for _ in 1..read_count(rest)? {
        let id = stream.next_id(&NewId::Whole(read_id(rest)?)).ok()?;
        let pairs = (0..read_count(rest)?).flat_map(|_| [read_bytes(rest), read_bytes(rest)]);
        stream.add(id, &pairs.collect::<Option<Vec<_>>>()?);
    }
    stream.last = stream.last.max(read_id(rest)?);
    stream.deleted = read_id(rest)?;
    stream.added = stream.added.max(read_signed(rest)? as u64);
    for _ in 0..read_number(rest)? {
        stream
            .groups
            .insert(read_bytes(rest)?, Readers::load(rest)?);
    }
    Some(Value::Group(Box::new(Group::Stream(Box::new(stream)))))
}
