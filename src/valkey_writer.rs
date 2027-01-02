use crate::hyperloglog::for_valkey;
use crate::lzf::write_packed;
use crate::stream::{Block, Entry, Id, Stream};
use crate::stream_groups::{Pending, Readers};
use crate::valkey_format::add_up;
use crate::whole::read_whole;
use crate::{Group, Hash, List, NEVER, Outcome, Set, View};

const PATHS_MISSING: &str = "-ERR Valkey has no hashes with paths\r\n";
const TOO_LARGE: &str = "-ERR a part of the stream is too large for Valkey\r\n";
const VERSION: u16 = 11;
const TEXT: u8 = 0;
const LIST: u8 = 1;
const SET: u8 = 2;
const HASH: u8 = 4;
const SORTED_SET: u8 = 5;
const STREAM: u8 = 21;
const EXPIRING_HASH: u8 = 22;
const WITHOUT_TIME: i64 = -1;
const LONGEST_NUMBER: usize = 11;
const LONGEST_LONG_NUMBER: usize = 20;
const ID_LENGTH: u8 = 16;
const SAME_NAMES: i64 = 2;
const PARTS_WITH_SAME_NAMES: usize = 3;
const PARTS_WITH_OWN_NAMES: usize = 4;
const HEADER: usize = 6;
const END: u8 = 0xff;
const MOST_IN_ONE_BYTE: usize = 127;

struct Listpack<'a> {
    bytes: &'a mut Vec<u8>,
    count: usize,
}

pub fn write_dump(value: View, bytes: &mut Vec<u8>) -> Outcome<()> {
    let start = bytes.len();
    bytes.push(find_kind(value)?);
    write_content(value, bytes)?;
    bytes.extend(VERSION.to_le_bytes());
    let sum = add_up(0, &bytes[start..]);
    bytes.extend(sum.to_le_bytes());
    Ok(())
}

pub fn find_kind(value: View) -> Outcome<u8> {
    let View::Group(group) = value else {
        return Ok(TEXT);
    };
    match group {
        Group::List(_) => Ok(LIST),
        Group::Set(_) => Ok(SET),
        Group::Hash(_) if value.first_expiry() != NEVER => Ok(EXPIRING_HASH),
        Group::Hash(_) => Ok(HASH),
        Group::SortedSet(_) => Ok(SORTED_SET),
        Group::Paths(_) => Err(PATHS_MISSING),
        Group::Stream(_) => Ok(STREAM),
    }
}

pub fn write_content(value: View, bytes: &mut Vec<u8>) -> Outcome<()> {
    let group = match value {
        View::Text(text) => {
            let converted = for_valkey(text);
            write_text(converted.as_deref().unwrap_or(text), bytes);
            return Ok(());
        }
        View::Group(group) => group,
    };
    let kind = find_kind(value)?;
    if let Group::Stream(stream) = group {
        return write_stream(stream, bytes);
    }
    write_length(group.len() as u64, bytes);
    match group {
        Group::List(list) => write_list(list, bytes),
        Group::Set(set) => write_set(set, bytes),
        Group::Hash(hash) => write_hash(hash, kind == EXPIRING_HASH, bytes),
        _ => write_scores(group, bytes),
    }
    Ok(())
}

fn write_scores(group: &Group, bytes: &mut Vec<u8>) {
    if let Group::SortedSet(set) = group {
        for (name, score) in set.in_order() {
            write_text(name, bytes);
            bytes.extend(score.to_le_bytes());
        }
    }
}

fn write_list(list: &List, bytes: &mut Vec<u8>) {
    match list {
        List::Small(packed) => packed.entries(0).for_each(|value| write_text(value, bytes)),
        List::Whole(numbers) => {
            let values = numbers.digits(0..numbers.len());
            values.for_each(|value| write_text(&value, bytes));
        }
        List::Large(large) => {
            let values = large.values(0..large.len());
            values.for_each(|value| write_text(&value, bytes));
        }
    }
}

fn write_set(set: &Set, bytes: &mut Vec<u8>) {
    match set {
        Set::Small(packed) => packed.entries(0).for_each(|name| write_text(name, bytes)),
        Set::Whole(whole) => whole.all().for_each(|name| write_text(&name, bytes)),
        Set::Large(large) => {
            let members = large.members.items.iter();
            members.for_each(|member| write_text(&member.name, bytes));
        }
    }
}

fn write_hash(hash: &Hash, is_expiring: bool, bytes: &mut Vec<u8>) {
    let mut places = 0..;
    hash.visit(NEVER, |field, value| {
        write_text(field, bytes);
        write_text(value, bytes);
        if is_expiring {
            write_time(known(hash.expiry(places.next()?)), bytes);
        }
        Some(())
    });
}

fn known(expiry: i64) -> Option<i64> {
    (expiry != NEVER).then_some(expiry)
}

fn write_time(time: Option<i64>, bytes: &mut Vec<u8>) {
    bytes.extend(time.unwrap_or(WITHOUT_TIME).to_le_bytes());
}

pub fn write_text(text: &[u8], bytes: &mut Vec<u8>) {
    let is_whole = text.len() <= LONGEST_NUMBER && write_whole(text, bytes);
    if !is_whole && !write_packed(text, bytes) {
        write_length(text.len() as u64, bytes);
        bytes.extend(text);
    }
}

fn write_whole(text: &[u8], bytes: &mut Vec<u8>) -> bool {
    let number = read_whole(text).and_then(|number| i32::try_from(number).ok());
    let Some(number) = number else {
        return false;
    };
    if let Ok(number) = i8::try_from(number) {
        bytes.extend([0xc0, number as u8]);
    } else if let Ok(number) = i16::try_from(number) {
        bytes.push(0xc1);
        bytes.extend(number.to_le_bytes());
    } else {
        bytes.push(0xc2);
        bytes.extend(number.to_le_bytes());
    }
    true
}

pub fn write_length(length: u64, bytes: &mut Vec<u8>) {
    if length < 0x40 {
        bytes.push(length as u8);
    } else if length < 0x4000 {
        bytes.extend((length as u16 | 0x4000).to_be_bytes());
    } else if let Ok(length) = u32::try_from(length) {
        bytes.push(0x80);
        bytes.extend(length.to_be_bytes());
    } else {
        bytes.push(0x81);
        bytes.extend(length.to_be_bytes());
    }
}

fn write_stream(stream: &Stream, bytes: &mut Vec<u8>) -> Outcome<()> {
    write_length(stream.blocks.len() as u64, bytes);
    for block in &stream.blocks {
        write_node(block, bytes)?;
    }
    write_length(stream.length as u64, bytes);
    let first = stream.first_entry().map_or(Id::default(), |entry| entry.id);
    for id in [stream.last, first, stream.deleted] {
        write_id(id, bytes);
    }
    write_length(stream.added, bytes);
    write_length(stream.groups.len() as u64, bytes);
    for (name, readers) in &stream.groups {
        write_text(name, bytes);
        write_readers(readers, bytes);
    }
    Ok(())
}

fn write_id(id: Id, bytes: &mut Vec<u8>) {
    write_length(id.time, bytes);
    write_length(id.sequence, bytes);
}

fn write_whole_id(id: Id, bytes: &mut Vec<u8>) {
    bytes.extend(id.time.to_be_bytes());
    bytes.extend(id.sequence.to_be_bytes());
}

fn write_node(block: &Block, bytes: &mut Vec<u8>) -> Outcome<()> {
    bytes.push(ID_LENGTH);
    write_whole_id(block.first, bytes);
    let mut content = vec![0; HEADER];
    let mut listpack = Listpack {
        bytes: &mut content,
        count: 0,
    };
    listpack.add_block(block);
    let count = u16::try_from(listpack.count).unwrap_or(u16::MAX);
    content.push(END);
    let size = u32::try_from(content.len()).map_err(|_| TOO_LARGE)?;
    content[..4].copy_from_slice(&size.to_le_bytes());
    content[4..HEADER].copy_from_slice(&count.to_le_bytes());
    if !write_packed(&content, bytes) {
        bytes.push(0x80);
        bytes.extend(size.to_be_bytes());
        bytes.extend(content);
    }
    Ok(())
}

impl Listpack<'_> {
    fn add_block(&mut self, block: &Block) {
        self.add_number(block.entries(0).count() as i64);
        self.add_number(0);
        self.add_number(block.names().count() as i64);
        block.names().for_each(|name| self.add_text(name));
        self.add_number(0);
        for entry in block.entries(0) {
            self.add_entry(block.first, &entry);
        }
    }

    fn add_entry(&mut self, first: Id, entry: &Entry) {
        let shared = entry.values_of_shared_names();
        self.add_number(if shared.is_some() { SAME_NAMES } else { 0 });
        self.add_number(entry.id.time.wrapping_sub(first.time) as i64);
        self.add_number(entry.id.sequence.wrapping_sub(first.sequence) as i64);
        let before = self.count;
        let extra = if let Some(values) = shared {
            values.for_each(|value| self.add_text(value));
            PARTS_WITH_SAME_NAMES
        } else {
            self.add_number(entry.pairs().count() as i64 / 2);
            entry.pairs().for_each(|text| self.add_text(text));
            PARTS_WITH_OWN_NAMES - 1
        };
        self.add_number((self.count - before + extra) as i64);
    }

    fn add_text(&mut self, text: &[u8]) {
        let is_short = text.len() <= LONGEST_LONG_NUMBER;
        if let Some(number) = is_short.then(|| read_whole(text)).flatten() {
            return self.add_number(number);
        }
        let start = self.bytes.len();
        match text.len() {
            length @ 0..0x40 => self.bytes.push(0x80 | length as u8),
            length @ 0x40..0x1000 => self.bytes.extend((0xe000 | length as u16).to_be_bytes()),
            length => {
                self.bytes.push(0xf0);
                self.bytes.extend((length as u32).to_le_bytes());
            }
        }
        self.bytes.extend(text);
        self.end_part(start);
    }

    fn add_number(&mut self, number: i64) {
        let start = self.bytes.len();
        let width = match number {
            0..0x80 => return self.add_short(&[number as u8]),
            -0x1000..0x1000 => {
                return self.add_short(&(number as u16 & 0x1fff | 0xc000).to_be_bytes());
            }
            -0x8000..0x8000 => 2,
            -0x80_0000..0x80_0000 => 3,
            -0x8000_0000..0x8000_0000 => 4,
            _ => 8,
        };
        self.bytes
            .push(if width == 8 { 0xf4 } else { 0xef + width as u8 });
        self.bytes.extend(&number.to_le_bytes()[..width]);
        self.end_part(start);
    }

    fn add_short(&mut self, number: &[u8]) {
        self.bytes.extend(number);
        self.bytes.push(number.len() as u8);
        self.count += 1;
    }

    fn end_part(&mut self, start: usize) {
        let size = self.bytes.len() - start;
        let counted = size + usize::from(size > MOST_IN_ONE_BYTE);
        let last = counted.ilog2() / 7;
        self.bytes.push((size >> (last * 7)) as u8);
        for place in (0..last).rev() {
            self.bytes.push((size >> (place * 7)) as u8 | 0x80);
        }
        self.count += 1;
    }
}

fn write_readers(readers: &Readers, bytes: &mut Vec<u8>) {
    write_id(readers.last(), bytes);
    write_length(readers.read.map_or(u64::MAX, |read| read as u64), bytes);
    write_length(readers.pending.len() as u64, bytes);
    for (id, pending) in &readers.pending {
        write_whole_id(*id, bytes);
        write_time(Some(pending.time), bytes);
        write_length(pending.count, bytes);
    }
    write_consumers(readers, bytes);
}

fn write_consumers(readers: &Readers, bytes: &mut Vec<u8>) {
    let mut pending: Vec<(&Id, &Pending)> = readers.pending.iter().collect();
    pending.sort_by_key(|(_, pending)| &pending.consumer);
    let mut rest = &pending[..];
    write_length(readers.consumers.len() as u64, bytes);
    for (name, consumer) in &readers.consumers {
        write_text(name, bytes);
        write_time(Some(consumer.seen), bytes);
        write_time(consumer.active, bytes);
        let count = rest.partition_point(|(_, pending)| pending.consumer <= *name);
        let (own, others) = rest.split_at(count);
        write_length(count as u64, bytes);
        own.iter().for_each(|(id, _)| write_whole_id(**id, bytes));
        rest = others;
    }
}
