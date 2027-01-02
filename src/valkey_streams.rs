use std::collections::BTreeMap;

use crate::stream::{Id, NewId, Stream};
use crate::stream_groups::Readers;
use crate::valkey_format::{read_array, read_length, read_text};
use crate::valkey_small::Entries;
use crate::{Group, Key, parse_number};

const DELETED: i64 = 1;
const SAME_NAMES: i64 = 2;
const PARTS_WITH_SAME_NAMES: usize = 3;
const PARTS_WITH_OWN_NAMES: usize = 4;
const MOST_REPEATS: u64 = 100;
const LARGEST: u64 = u64::MAX / 4;

type Pending = BTreeMap<Id, (i64, u64)>;

pub fn read_stream(is_old: bool, rest: &mut &[u8]) -> Option<Group> {
    let mut stream = Stream::default();
    for _ in 0..read_length(rest)? {
        read_node(&mut stream, rest)?;
    }
    let length = stream.length as u64;
    (read_length(rest)? == length).then_some(())?;
    stream.last = stream.last.max(read_id(rest)?);
    stream.added = length;
    if !is_old {
        read_id(rest)?;
        stream.deleted = read_id(rest)?;
        stream.added = read_length(rest)?.clamp(length, LARGEST);
    }
    for _ in 0..read_length(rest)? {
        let name = read_text(rest)?;
        let readers = read_readers(is_old, &stream, rest)?;
        let replaced = stream.groups.insert(name, readers);
        replaced.is_none().then_some(())?;
    }
    Some(Group::Stream(Box::new(stream)))
}

fn read_node(stream: &mut Stream, rest: &mut &[u8]) -> Option<()> {
    let first = read_node_id(&read_text(rest)?)?;
    let bytes = read_text(rest)?;
    let mut parts = Entries::new(&bytes)?;
    let live = take_count(&mut parts)?;
    let total = live.checked_add(take_count(&mut parts)?)?;
    let names = (0..take_count(&mut parts)?).map(|_| parts.next());
    let names = names.collect::<Option<Vec<_>>>()?;
    let size: usize = names.iter().map(|name| name.len()).sum();
    let repeated = total.checked_mul(size as u64)?;
    let is_right = take_number(&mut parts)? == 0 && repeated <= bytes.len() as u64 * MOST_REPEATS;
    is_right.then_some(())?;
    let before = stream.length as u64;
    for _ in 0..total {
        read_entry(stream, first, &names, &mut parts)?;
    }
    let is_whole = parts.len() == 0 && stream.length as u64 - before == live;
    is_whole.then_some(())
}

fn read_node_id(bytes: &[u8]) -> Option<Id> {
    let mut rest = bytes;
    let id = read_whole_id(&mut rest)?;
    rest.is_empty().then_some(id)
}

fn read_entry(stream: &mut Stream, first: Id, names: &[Key], parts: &mut Entries) -> Option<()> {
    let flags = take_number(parts)?;
    let id = Id {
        time: first.time.wrapping_add(take_number(parts)? as u64),
        sequence: first.sequence.wrapping_add(take_number(parts)? as u64),
    };
    let (pairs, count) = if flags & SAME_NAMES == 0 {
        let pairs = take_pairs(parts)?;
        let count = PARTS_WITH_OWN_NAMES + pairs.len();
        (pairs, count)
    } else {
        let pairs = names
            .iter()
            .flat_map(|name| [Some(name.clone()), parts.next()]);
        (
            pairs.collect::<Option<Vec<_>>>()?,
            PARTS_WITH_SAME_NAMES + names.len(),
        )
    };
    let is_right = take_count(parts)? == count as u64 && !pairs.is_empty();
    is_right.then_some(())?;
    if flags & DELETED == 0 {
        stream.add(stream.next_id(&NewId::Whole(id)).ok()?, &pairs);
    }
    Some(())
}

fn take_pairs(parts: &mut Entries) -> Option<Vec<Key>> {
    let pairs = (0..take_count(parts)?).flat_map(|_| [parts.next(), parts.next()]);
    pairs.collect()
}

fn take_number(parts: &mut Entries) -> Option<i64> {
    parse_number(&parts.next()?, i64::MIN..=i64::MAX)
}

fn take_count(parts: &mut Entries) -> Option<u64> {
    take_number(parts)?.try_into().ok()
}

fn read_readers(is_old: bool, stream: &Stream, rest: &mut &[u8]) -> Option<Readers> {
    let last = read_id(rest)?;
    let read = if is_old {
        stream.position(last)
    } else {
        known(read_length(rest)? as i64)
    };
    let mut readers = Readers::new(last, read);
    let mut pending = Pending::new();
    for _ in 0..read_length(rest)? {
        let id = read_whole_id(rest)?;
        let delivered = (read_time(rest)?.max(0), read_length(rest)?.min(LARGEST));
        pending.insert(id, delivered).is_none().then_some(())?;
    }
    for _ in 0..read_length(rest)? {
        read_consumer(is_old, &mut readers, &mut pending, rest)?;
    }
    pending.is_empty().then_some(readers)
}

fn read_consumer(
    is_old: bool,
    readers: &mut Readers,
    pending: &mut Pending,
    rest: &mut &[u8],
) -> Option<()> {
    let name = read_text(rest)?;
    let seen = read_time(rest)?;
    let active = if is_old { seen } else { read_time(rest)? };
    let name = readers.add_seen(&name, seen.max(0), known(active))?;
    for _ in 0..read_length(rest)? {
        let id = read_whole_id(rest)?;
        readers.add_delivered(id, &name, pending.remove(&id)?);
    }
    Some(())
}

fn known(number: i64) -> Option<i64> {
    (number >= 0).then_some(number)
}

fn read_time(rest: &mut &[u8]) -> Option<i64> {
    read_array(rest).map(i64::from_le_bytes)
}

fn read_id(rest: &mut &[u8]) -> Option<Id> {
    let (time, sequence) = (read_length(rest)?, read_length(rest)?);
    Some(Id { time, sequence })
}

fn read_whole_id(rest: &mut &[u8]) -> Option<Id> {
    let time = u64::from_be_bytes(read_array(rest)?);
    let sequence = u64::from_be_bytes(read_array(rest)?);
    Some(Id { time, sequence })
}
