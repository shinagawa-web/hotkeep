use std::ops::Range;
use std::slice;

use crate::field_expiry::is_past;
use crate::{Key, NEVER, allocated};

const COUNT_LIMIT: usize = 128;
const ENTRY_LIMIT: usize = 128;
const SIZE_LIMIT: usize = 1536;
const BLOCK_LIMIT: usize = 2048;
const TIME: usize = size_of::<i64>();

#[derive(Clone, Default)]
pub struct Packed(Vec<u8>);

impl Packed {
    pub fn len(&self) -> usize {
        self.0.last().copied().unwrap_or(0).into()
    }

    pub fn memory(&self) -> usize {
        allocated(self.0.capacity())
    }

    pub fn has_room(&self, added: &[impl AsRef<[u8]>]) -> bool {
        self.has_room_beside(0, added)
    }

    pub fn has_room_beside(&self, times: usize, added: &[impl AsRef<[u8]>]) -> bool {
        self.len() + added.len() <= COUNT_LIMIT + times
            && added
                .iter()
                .all(|entry| entry.as_ref().len() <= ENTRY_LIMIT)
            && self.0.len() + added.len() + size(added) < SIZE_LIMIT + times * (TIME + 1)
    }

    pub fn room_for(&self, added: &[impl AsRef<[u8]>]) -> usize {
        let mut size = self.0.len().max(1);
        let fits = |entry: &&_| {
            let length = AsRef::<[u8]>::as_ref(*entry).len();
            size += length + 1;
            length <= usize::from(u8::MAX) && size <= BLOCK_LIMIT
        };
        let most = COUNT_LIMIT - self.len();
        added.iter().take(most).take_while(fits).count()
    }

    pub fn has_room_at(&self, position: usize, entry: &[u8]) -> bool {
        let others = self.0.len() - self.entry(position).len();
        entry.len() <= usize::from(u8::MAX) && others + entry.len() <= BLOCK_LIMIT
    }

    pub fn can_hold(count: usize, size: usize) -> bool {
        count <= COUNT_LIMIT && size + count + 1 < SIZE_LIMIT
    }

    pub fn reserve(&mut self, added: &[impl AsRef<[u8]>]) {
        if self.len() == 0 && self.has_room(added) {
            self.grow(1 + added.len() + size(added));
        }
    }

    pub fn entry(&self, position: usize) -> &[u8] {
        &self.0[self.bytes(position..position + 1)]
    }

    pub fn find<const STEP: usize>(&self, wanted: &[u8]) -> Option<usize> {
        let mut start = 0;
        for (position, lengths) in self.lengths().as_chunks::<STEP>().0.iter().enumerate() {
            if usize::from(lengths[0]) == wanted.len() {
                let entry = &self.0[start..][..wanted.len()];
                if entry.last() == wanted.last() && entry == wanted {
                    return Some(position * STEP);
                }
            }
            start += sum(lengths);
        }
        None
    }

    pub fn entries(&self, first: usize) -> impl Iterator<Item = &[u8]> {
        let mut rest = &self.0[self.bytes(0..first).end..];
        self.lengths()[first..].iter().map(move |length| {
            let (entry, after) = rest.split_at(usize::from(*length));
            rest = after;
            entry
        })
    }

    pub fn insert(&mut self, position: usize, added: &[impl AsRef<[u8]>]) {
        self.replace(position..position, added);
    }

    pub fn remove(&mut self, position: usize, count: usize) {
        self.replace(position..position + count, &[[]; 0]);
    }

    pub fn push(&mut self, entry: &[u8]) {
        let (count, table) = (self.len(), self.table());
        self.grow(table + entry.len() + count + 2);
        self.0.resize(table + count, 0);
        self.0.extend(entry);
        self.0.extend([entry.len() as u8, count as u8 + 1]);
        self.0[table..table + count + entry.len()].rotate_left(count);
    }

    pub fn push_front(&mut self, entry: &[u8]) {
        let (count, table, length) = (self.len(), self.table(), entry.len());
        self.grow(table + length + count + 2);
        self.0.resize(table + length + count + 2, 0);
        self.0.copy_within(table..table + count, table + length + 1);
        self.0.copy_within(..table, length);
        self.0[..length].copy_from_slice(entry);
        self.0[table + length] = length as u8;
        self.0[table + length + count + 1] = count as u8 + 1;
    }

    pub fn split_off(&mut self, position: usize) -> Packed {
        let mut after = Packed::default();
        after.insert(0, &self.entries(position).collect::<Vec<_>>());
        self.remove(position, self.len() - position);
        after
    }

    pub fn join(&mut self, next: &Packed) -> bool {
        let fits =
            self.len() + next.len() <= COUNT_LIMIT && self.0.len() + next.0.len() <= BLOCK_LIMIT;
        if fits {
            self.insert(self.len(), &next.entries(0).collect::<Vec<_>>());
        }
        fits
    }

    pub fn shift(&mut self, range: Range<usize>, position: usize) {
        let table = self.table();
        let bytes = self.bytes(range.clone());
        let place = self.bytes(0..position).end;
        rotate(&mut self.0, bytes, place);
        rotate(&mut self.0[table..], range, position);
    }

    pub fn put(&mut self, position: usize, entry: &Key) {
        let bytes = self.bytes(position..position + 1);
        if bytes.len() == entry.len() {
            self.0[bytes].copy_from_slice(entry);
        } else {
            self.replace(position..position + 1, slice::from_ref(entry));
        }
    }

    pub fn replace(&mut self, range: Range<usize>, added: &[impl AsRef<[u8]>]) {
        let count = self.len() + added.len() - range.len();
        let table = self.table();
        let bytes = self.bytes(range.clone());
        let after = table - bytes.len() + size(added) + count + 1;
        self.grow(after);
        if self.0.is_empty() {
            self.0.push(0);
        }
        self.resize(table + range.start..table + range.end, added.len());
        self.resize(bytes.clone(), size(added));
        let table = after - count - 1;
        let mut start = bytes.start;
        for (position, entry) in added.iter().map(AsRef::as_ref).enumerate() {
            self.0[start..][..entry.len()].copy_from_slice(entry);
            self.0[table + range.start + position] = entry.len() as u8;
            start += entry.len();
        }
        self.0[after - 1] = count as u8;
        if allocated(after) < self.0.capacity() / 2 {
            self.0.shrink_to(allocated(after));
        }
    }

    pub fn times(&self) -> impl Iterator<Item = i64> {
        let times = self.0[self.times_start()..].as_chunks::<TIME>().0;
        let times = times.iter().take(self.len() / 3);
        times.map(|time| i64::from_le_bytes(*time))
    }

    pub fn without_past(&self, now: i64) -> Packed {
        let mut entries = self.entries(0);
        let mut kept = Vec::with_capacity(self.len());
        let mut times = Vec::with_capacity(self.len() / 3);
        for time in self.times() {
            let pair = [entries.next(), entries.next()];
            if !is_past(time, now) {
                kept.extend(pair.into_iter().flatten());
                times.push(time.to_le_bytes());
            }
        }
        kept.extend(times.iter().map(<[u8; TIME]>::as_slice));
        let mut packed = Packed::default();
        packed.insert(0, &kept);
        packed
    }

    pub fn set_time(&mut self, position: usize, time: i64) {
        let start = self.times_start() + position * TIME;
        self.0[start..][..TIME].copy_from_slice(&time.to_le_bytes());
    }

    pub fn add_times(&mut self, count: usize) {
        self.insert(self.len(), &vec![NEVER.to_le_bytes(); count]);
    }

    fn times_start(&self) -> usize {
        self.table() - self.len() / 3 * TIME
    }

    fn table(&self) -> usize {
        self.0.len().saturating_sub(self.len() + 1)
    }

    fn lengths(&self) -> &[u8] {
        &self.0[self.table()..][..self.len()]
    }

    fn bytes(&self, range: Range<usize>) -> Range<usize> {
        let lengths = self.lengths();
        let start = sum(&lengths[..range.start]);
        start..start + sum(&lengths[range])
    }

    fn resize(&mut self, range: Range<usize>, size: usize) {
        if range.len() != size {
            let before = self.0.len();
            let after = before - range.len() + size;
            self.0.resize(before.max(after), 0);
            self.0.copy_within(range.end..before, range.start + size);
            self.0.truncate(after);
        }
    }

    fn grow(&mut self, length: usize) {
        if length > self.0.capacity() {
            self.0.reserve_exact(allocated(length) - self.0.len());
        }
    }
}

fn rotate(bytes: &mut [u8], range: Range<usize>, place: usize) {
    if place <= range.start {
        bytes[place..range.end].rotate_right(range.len());
    } else {
        bytes[range.start..place].rotate_left(range.len());
    }
}

fn sum(lengths: &[u8]) -> usize {
    let sum: u16 = lengths.iter().map(|length| u16::from(*length)).sum();
    sum.into()
}

fn size(entries: &[impl AsRef<[u8]>]) -> usize {
    entries.iter().map(|entry| entry.as_ref().len()).sum()
}
