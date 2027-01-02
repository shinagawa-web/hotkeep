use std::collections::{BTreeMap, VecDeque};
use std::fmt::NumBuffer;
use std::ops::Range;

use crate::measures::{SETTINGS, STREAM_ENTRIES};
use crate::stream_groups::Readers;
use crate::{BULK_EXTRA, Key, Outcome, allocated, bulk, write_integer};

const ID_LENGTH: usize = 41;
const SIZE_LIMIT: usize = 4096;
const TOO_SMALL: &str =
    "-ERR The ID specified in XADD is equal or smaller than the target stream top item\r\n";
const EXHAUSTED: &str =
    "-ERR The stream has exhausted the last possible ID, unable to add more items\r\n";

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id {
    pub time: u64,
    pub sequence: u64,
}

pub enum NewId {
    Now(u64),
    At(u64),
    Whole(Id),
}

#[derive(Default)]
pub enum Rule {
    #[default]
    KeepAll,
    Length(usize),
    Least(Id),
}

#[derive(Default)]
pub struct Trim {
    pub rule: Rule,
    pub whole_blocks: bool,
    pub limit: Option<usize>,
}

#[derive(Clone, Default)]
pub struct Stream {
    pub blocks: VecDeque<Block>,
    pub length: usize,
    pub last: Id,
    pub deleted: Id,
    pub added: u64,
    pub groups: BTreeMap<Key, Readers>,
    memory: usize,
}

#[derive(Clone)]
pub struct Block {
    pub first: Id,
    names: Key,
    bytes: Vec<u8>,
    starts: Vec<u16>,
}

pub struct Entry<'a> {
    pub id: Id,
    names: &'a [u8],
    texts: &'a [u8],
}

struct Texts<'a>(&'a [u8]);

impl Id {
    pub const LAST: Id = Id {
        time: u64::MAX,
        sequence: u64::MAX,
    };

    pub fn next(self) -> Option<Id> {
        self.step(u64::checked_add, 0)
    }

    pub fn previous(self) -> Option<Id> {
        self.step(u64::checked_sub, u64::MAX)
    }

    fn step(self, step: fn(u64, u64) -> Option<u64>, start: u64) -> Option<Id> {
        let (time, sequence) = match step(self.sequence, 1) {
            Some(sequence) => (self.time, sequence),
            None => (step(self.time, 1)?, start),
        };
        Some(Id { time, sequence })
    }

    pub fn text(self) -> Vec<u8> {
        let mut text = Vec::with_capacity(ID_LENGTH);
        text.extend(self.time.format_into(&mut NumBuffer::new()).as_bytes());
        text.push(b'-');
        text.extend(self.sequence.format_into(&mut NumBuffer::new()).as_bytes());
        text
    }

    pub fn write(self, replies: &mut Vec<u8>) -> Option<()> {
        let (mut time, mut sequence) = (NumBuffer::new(), NumBuffer::new());
        let time = self.time.format_into(&mut time).as_bytes();
        let sequence = self.sequence.format_into(&mut sequence).as_bytes();
        replies.reserve(ID_LENGTH + BULK_EXTRA);
        write_integer(b'$', (time.len() + 1 + sequence.len()) as i64, replies);
        replies.extend(time);
        replies.push(b'-');
        replies.extend(sequence);
        replies.extend(b"\r\n");
        Some(())
    }
}

impl<'a> Iterator for Texts<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.0.is_empty() {
            return None;
        }
        let length = read_number(&mut self.0);
        let (text, rest) = self.0.split_at(length as usize);
        self.0 = rest;
        Some(text)
    }
}

impl Entry<'_> {
    pub fn pairs(&self) -> impl Iterator<Item = &[u8]> {
        let mut names = Texts(self.names);
        Texts(self.texts).flat_map(move |text| names.next().into_iter().chain([text]))
    }

    pub fn values_of_shared_names(&self) -> Option<impl Iterator<Item = &[u8]>> {
        (!self.names.is_empty()).then_some(Texts(self.texts))
    }

    pub fn write(&self, replies: &mut Vec<u8>) -> Option<()> {
        let count = Texts(self.names).count() + Texts(self.texts).count();
        replies.extend(b"*2\r\n");
        self.id.write(replies)?;
        write_integer(b'*', count as i64, replies);
        self.pairs().try_for_each(|text| bulk(text, replies))
    }
}

impl Block {
    fn new(first: Id, pairs: &[Key]) -> Block {
        let mut names = Vec::new();
        for name in pairs.iter().step_by(2) {
            write_text(name, &mut names);
        }
        Block {
            first,
            names: names.into(),
            bytes: Vec::new(),
            starts: Vec::new(),
        }
    }

    fn memory(&self) -> usize {
        size_of::<Block>() + allocated(self.names.len()) + room(self.capacities())
    }

    fn capacities(&self) -> [usize; 2] {
        [self.bytes.capacity(), self.starts.capacity()]
    }

    fn has_room(&self, size: usize) -> bool {
        let limit = SETTINGS[STREAM_ENTRIES].get() as usize;
        let is_short = limit == 0 || self.starts.len() < limit;
        is_short && self.bytes.len() + size <= SIZE_LIMIT
    }

    fn close(&mut self) {
        self.bytes.shrink_to_fit();
        self.starts.shrink_to_fit();
    }

    fn start(&self, place: usize) -> usize {
        let start = self.starts.get(place);
        start.map_or(self.bytes.len(), |start| usize::from(*start))
    }

    fn read_id(&self, rest: &mut &[u8]) -> Id {
        let time = self.first.time + read_number(rest);
        let sequence = read_number(rest);
        Id { time, sequence }
    }

    fn entry(&self, place: usize) -> Entry<'_> {
        let mut texts = &self.bytes[self.start(place)..self.start(place + 1)];
        let id = self.read_id(&mut texts);
        let shares_names = read_number(&mut texts) == 1;
        let names = if shares_names { &*self.names } else { &[] };
        Entry { id, names, texts }
    }

    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        Texts(&self.names)
    }

    pub fn entries(&self, first: usize) -> impl DoubleEndedIterator<Item = Entry<'_>> {
        (first..self.starts.len()).map(|place| self.entry(place))
    }

    fn count_before(&self, id: Id) -> usize {
        self.starts
            .partition_point(|start| self.read_id(&mut &self.bytes[usize::from(*start)..]) < id)
    }

    fn add(&mut self, id: Id, pairs: &[Key]) {
        let names = pairs.iter().step_by(2).map(|name| &**name);
        let shares_names = Texts(&self.names).eq(names);
        self.starts.push(self.bytes.len() as u16);
        write_number(id.time - self.first.time, &mut self.bytes);
        write_number(id.sequence, &mut self.bytes);
        write_number(shares_names.into(), &mut self.bytes);
        let step = 1 + usize::from(shares_names);
        for text in pairs[step - 1..].iter().step_by(step) {
            write_text(text, &mut self.bytes);
        }
    }

    fn remove(&mut self, places: Range<usize>) {
        let (start, end) = (self.start(places.start), self.start(places.end));
        self.bytes.drain(start..end);
        self.starts.drain(places.clone());
        for later in &mut self.starts[places.start..] {
            *later -= (end - start) as u16;
        }
    }
}

impl Stream {
    pub fn memory(&self) -> usize {
        let groups = self.groups.iter();
        let groups = groups.map(|(name, readers)| allocated(name.len()) + readers.memory());
        size_of::<Stream>() + self.memory + groups.sum::<usize>()
    }

    pub fn next_id(&self, wanted: &NewId) -> Outcome<Id> {
        let next = self.last.next().ok_or(EXHAUSTED)?;
        let id = match *wanted {
            NewId::Now(time) => next.max(Id { time, sequence: 0 }),
            NewId::At(time) if time == self.last.time => Id {
                time,
                sequence: next.sequence,
            },
            NewId::At(time) => Id { time, sequence: 0 },
            NewId::Whole(id) => id,
        };
        (id > self.last).then_some(id).ok_or(TOO_SMALL)
    }

    pub fn add(&mut self, id: Id, pairs: &[Key]) {
        let size: usize = pairs.iter().map(|text| text.len()).sum();
        let last = self.blocks.back();
        if last.is_none_or(|block| !block.has_room(size)) {
            self.change_last(Block::close);
            let block = Block::new(id, pairs);
            self.memory += block.memory();
            self.blocks.push_back(block);
        }
        self.change_last(|block| block.add(id, pairs));
        self.length += 1;
        self.last = id;
        self.added += 1;
    }

    fn change_last(&mut self, change: impl FnOnce(&mut Block)) {
        if let Some(block) = self.blocks.back_mut() {
            let before = block.capacities();
            change(block);
            let after = block.capacities();
            if before != after {
                self.memory = self.memory - room(before) + room(after);
            }
        }
    }

    fn remove_from(&mut self, place: usize, entries: Range<usize>) {
        let block = &mut self.blocks[place];
        self.length -= entries.len();
        if entries.len() == block.starts.len() {
            self.memory -= block.memory();
            self.blocks.remove(place);
        } else {
            block.remove(entries);
        }
    }

    pub fn remove(&mut self, id: Id) -> bool {
        let place = self.place_of(id);
        let found = self.blocks.get(place).and_then(|block| {
            let before = block.count_before(id);
            let entry = block.entries(before).next()?;
            (entry.id == id).then_some(before)
        });
        let Some(entry) = found else {
            return false;
        };
        self.remove_from(place, entry..entry + 1);
        self.deleted = self.deleted.max(id);
        true
    }

    pub fn trim(&mut self, trim: &Trim) -> usize {
        let before = self.length;
        while let Some(block) = self.blocks.front() {
            let count = match trim.rule {
                Rule::KeepAll => 0,
                Rule::Length(most) => block.starts.len().min(self.length.saturating_sub(most)),
                Rule::Least(least) => block.count_before(least),
            };
            let is_whole = count == block.starts.len();
            let removed = before - self.length + count;
            let is_over = trim.limit.is_some_and(|limit| removed > limit);
            if count == 0 || trim.whole_blocks && (!is_whole || is_over) {
                break;
            }
            self.remove_from(0, 0..count);
            if !is_whole {
                break;
            }
        }
        before - self.length
    }

    fn place_of(&self, id: Id) -> usize {
        let after = self.blocks.partition_point(|block| block.first <= id);
        after.saturating_sub(1)
    }

    pub fn range(&self, start: Id, end: Id, count: usize) -> Vec<Entry<'_>> {
        let blocks = self.blocks.range(self.place_of(start)..);
        let entries = blocks.flat_map(|block| block.entries(block.count_before(start)));
        entries
            .take_while(|entry| entry.id <= end)
            .take(count)
            .collect()
    }

    pub fn reversed(&self, start: Id, end: Id, count: usize) -> Vec<Entry<'_>> {
        let blocks = self.blocks.iter().rev();
        let blocks = blocks.skip(self.blocks.len().saturating_sub(self.place_of(end) + 1));
        let entries = blocks.flat_map(|block| block.entries(0).rev());
        entries
            .skip_while(|entry| entry.id > end)
            .take_while(|entry| entry.id >= start)
            .take(count)
            .collect()
    }

    pub fn find(&self, id: Id) -> Option<Entry<'_>> {
        self.range(id, id, 1).pop()
    }

    pub fn first_entry(&self) -> Option<Entry<'_>> {
        self.blocks.front()?.entries(0).next()
    }

    pub fn last_entry(&self) -> Option<Entry<'_>> {
        self.blocks.back()?.entries(0).next_back()
    }
}

fn room([bytes, starts]: [usize; 2]) -> usize {
    allocated(bytes) + allocated(starts * size_of::<u16>())
}

fn write_text(text: &[u8], bytes: &mut Vec<u8>) {
    write_number(text.len() as u64, bytes);
    bytes.extend(text);
}

fn write_number(mut number: u64, bytes: &mut Vec<u8>) {
    while number > 127 {
        bytes.push(number as u8 | 128);
        number >>= 7;
    }
    bytes.push(number as u8);
}

fn read_number(bytes: &mut &[u8]) -> u64 {
    let mut number = 0;
    let mut shift = 0;
    while let Some((byte, rest)) = bytes.split_first() {
        *bytes = rest;
        number |= u64::from(byte & 127) << shift;
        shift += 7;
        if *byte < 128 {
            break;
        }
    }
    number
}
