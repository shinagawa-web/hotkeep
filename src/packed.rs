use std::hint::select_unpredictable;
use std::iter::from_fn;
use std::ops::Range;
use std::slice;

use crate::field_expiry::is_past;
use crate::{Key, NEVER, allocated};

const COUNT_LIMIT: usize = 128;
const PAIR_COUNT_LIMIT: usize = 256;
const ENTRY_LIMIT: usize = 128;
const SIZE_LIMIT: usize = 1536;
const PAIR_SIZE_LIMIT: usize = 4096;
const WIDE: u8 = u8::MAX;
const FILTER: usize = 64;
const TIME: usize = size_of::<i64>();
const WORD: usize = size_of::<u64>();
const EACH: u64 = u64::MAX / 0xff;
const EVEN: u64 = u64::MAX / 0x101;
const EACH_SUM: u64 = u64::MAX / 0xffff;
const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Clone, Default)]
pub struct Packed(Vec<u8>);

impl Packed {
    pub fn len(&self) -> usize {
        match self.0[..] {
            [.., pairs, WIDE] => usize::from(pairs) * 2,
            [.., count] => count.into(),
            [] => 0,
        }
    }

    pub fn memory(&self) -> usize {
        allocated(self.0.capacity())
    }

    pub fn is_short(&self) -> bool {
        self.0.last() != Some(&WIDE)
    }

    pub fn has_longer(&self, limit: u8) -> bool {
        self.lengths().iter().any(|length| *length > limit)
    }

    pub fn has_room(&self, added: &[impl AsRef<[u8]>]) -> bool {
        let (count, bytes) = self.limits();
        self.has_room_within(count, bytes, added)
    }

    pub fn has_room_for_pair(&self, pair: &[Key; 2]) -> bool {
        let (count, bytes) = self.limits();
        let is_put = self.len() == count && self.find::<2>(&pair[0]).is_some();
        self.has_room_within(count + 2 * usize::from(is_put), bytes, pair)
    }

    pub fn widen_for(&mut self, added: &[impl AsRef<[u8]>]) -> bool {
        let can_widen = self.is_short() && self.fits_wide(added);
        if can_widen {
            let tags: Vec<_> = self.entries(0).step_by(2).map(tag).collect();
            self.0.pop();
            self.grow(self.0.len() + tags.len() + 2);
            self.0.extend(&tags);
            self.0.extend([tags.len() as u8, WIDE]);
        }
        can_widen
    }

    fn fits_wide(&self, added: &[impl AsRef<[u8]>]) -> bool {
        let tags = (self.len() + added.len()) / 2;
        self.has_room_within(
            PAIR_COUNT_LIMIT,
            PAIR_SIZE_LIMIT.saturating_sub(tags),
            added,
        )
    }

    fn limits(&self) -> (usize, usize) {
        if self.is_short() {
            (COUNT_LIMIT, SIZE_LIMIT)
        } else {
            (PAIR_COUNT_LIMIT, PAIR_SIZE_LIMIT - 1)
        }
    }

    fn width(&self) -> usize {
        1 + usize::from(!self.is_short())
    }

    fn end(&self, count: usize) -> usize {
        if self.is_short() { 1 } else { 2 + count / 2 }
    }

    pub fn has_room_beside(&self, times: usize, added: &[impl AsRef<[u8]>]) -> bool {
        self.has_room_within(COUNT_LIMIT + times, SIZE_LIMIT + times * (TIME + 1), added)
    }

    fn has_room_within(&self, count: usize, bytes: usize, added: &[impl AsRef<[u8]>]) -> bool {
        self.len() + added.len() <= count
            && added
                .iter()
                .all(|entry| entry.as_ref().len() <= ENTRY_LIMIT)
            && self.0.len() + added.len() + size(added) < bytes
    }

    pub fn can_hold(count: usize, size: usize) -> bool {
        count <= COUNT_LIMIT && size + count + 1 < SIZE_LIMIT
    }

    pub fn reserve(&mut self, added: &[impl AsRef<[u8]>]) {
        if self.len() == 0 && self.fits_wide(added) {
            let end = if self.has_room(added) {
                1
            } else {
                2 + added.len() / 2
            };
            self.grow(end + added.len() + size(added));
        }
    }

    pub fn entry(&self, position: usize) -> &[u8] {
        &self.0[self.bytes(position..position + 1)]
    }

    pub fn find<const STEP: usize>(&self, wanted: &[u8]) -> Option<usize> {
        if !self.is_short() {
            return self.find_by_tag(wanted);
        }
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

    fn find_by_tag(&self, wanted: &[u8]) -> Option<usize> {
        let lengths = self.lengths();
        let (mut start, mut summed) = (0, 0);
        for position in same_tags(self.tags(), tag(wanted)).map(|pair| pair * 2) {
            if usize::from(lengths[position]) == wanted.len() {
                start += sum(&lengths[summed..position]);
                summed = position;
                if self.0[start..][..wanted.len()] == *wanted {
                    return Some(position);
                }
            }
        }
        None
    }

    pub fn find_pairs(&self, wanted: &[Key], places: &mut [Option<usize>]) {
        if !self.is_short() {
            for (place, name) in places.iter_mut().zip(wanted) {
                *place = self.find_by_tag(name).map(|position| position / 2);
            }
            return;
        }
        let mut filter = [0_u32; FILTER];
        for (number, name) in wanted.iter().enumerate() {
            filter[mark(name)] |= 1 << number;
        }
        let mut start = 0;
        for (position, lengths) in self.lengths().as_chunks::<2>().0.iter().enumerate() {
            let name = &self.0[start..][..usize::from(lengths[0])];
            let mut numbers = filter[mark(name)];
            while numbers > 0 {
                let number = numbers.trailing_zeros() as usize;
                if *wanted[number] == *name {
                    places[number] = Some(position);
                }
                numbers &= numbers - 1;
            }
            start += sum(lengths);
        }
    }

    pub fn pairs_before<'a>(
        &'a self,
        is_before: impl Fn(&'a [u8], &'a [u8], usize) -> bool,
    ) -> usize {
        let pairs = self.lengths().as_chunks::<2>().0;
        let (mut start, mut first, mut end) = (0, 0, pairs.len());
        while first < end {
            let middle = first.midpoint(end);
            let place = start + sum(pairs[first..middle].as_flattened());
            let [name, value] = pairs[middle].map(usize::from);
            let after = place + name + value;
            let is_before = is_before(&self.0[place..][..name], &self.0[..after], value);
            start = select_unpredictable(is_before, after, start);
            first = select_unpredictable(is_before, middle + 1, first);
            end = select_unpredictable(is_before, end, middle);
        }
        first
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

    pub fn shift(&mut self, range: Range<usize>, position: usize) {
        let table = self.table();
        let bytes = self.bytes(range.clone());
        let place = self.bytes(0..position).end;
        rotate(&mut self.0, bytes, place);
        rotate(&mut self.0[table..], range.clone(), position);
        if !self.is_short() {
            let tags = table + self.len();
            rotate(&mut self.0[tags..], halves(&range), position / 2);
        }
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
        let (table, end) = (self.table(), self.end(count));
        let bytes = self.bytes(range.clone());
        let after = table - bytes.len() + size(added) + count + end;
        self.grow(after);
        if self.0.is_empty() {
            self.0.push(0);
        }
        if !self.is_short() {
            self.replace_tags(halves(&range), added);
        }
        self.resize(table + range.start..table + range.end, added.len());
        self.resize(bytes.clone(), size(added));
        let table = after - count - end;
        let mut start = bytes.start;
        for (position, entry) in added.iter().map(AsRef::as_ref).enumerate() {
            self.0[start..][..entry.len()].copy_from_slice(entry);
            self.0[table + range.start + position] = entry.len() as u8;
            start += entry.len();
        }
        let width = self.width();
        self.0[after - width] = (count / width) as u8;
        if allocated(after) < self.0.capacity() / 2 {
            self.0.shrink_to(allocated(after));
        }
    }

    fn replace_tags(&mut self, range: Range<usize>, added: &[impl AsRef<[u8]>]) {
        let start = self.table() + self.len();
        self.resize(start + range.start..start + range.end, added.len() / 2);
        let pairs = added.as_chunks::<2>().0;
        for (place, [name, _]) in self.0[start + range.start..].iter_mut().zip(pairs) {
            *place = tag(name.as_ref());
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
        self.0
            .len()
            .saturating_sub(self.len() + self.end(self.len()))
    }

    fn lengths(&self) -> &[u8] {
        &self.0[self.table()..][..self.len()]
    }

    fn tags(&self) -> &[u8] {
        &self.0[self.table() + self.len()..self.0.len() - self.width()]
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

fn halves(range: &Range<usize>) -> Range<usize> {
    range.start.div_ceil(2)..range.end.div_ceil(2)
}

fn tag(name: &[u8]) -> u8 {
    let (words, rest) = name.as_chunks::<WORD>();
    let last = rest
        .iter()
        .fold(name.len() as u64, |bits, byte| bits << 8 | u64::from(*byte));
    let mix = |bits: u64, word: u64| (bits.rotate_left(29) ^ word).wrapping_mul(SPREAD);
    let bits = words
        .iter()
        .map(|word| u64::from_le_bytes(*word))
        .fold(0, mix);
    (mix(bits, last) >> 56) as u8
}

fn same_tags(tags: &[u8], wanted: u8) -> impl Iterator<Item = usize> {
    let (groups, rest) = tags.as_chunks::<WORD>();
    let rest = rest
        .iter()
        .enumerate()
        .filter(move |(_, tag)| **tag == wanted);
    let last = groups.len() * WORD;
    let in_groups = groups.iter().enumerate().flat_map(move |(number, group)| {
        let mut same = zero_bytes(u64::from_le_bytes(*group) ^ (EACH * u64::from(wanted)));
        from_fn(move || {
            let place = same.trailing_zeros() as usize / 8;
            same &= same.wrapping_sub(1);
            (place < WORD).then_some(number * WORD + place)
        })
    });
    in_groups.chain(rest.map(move |(place, _)| last + place))
}

fn zero_bytes(word: u64) -> u64 {
    word.wrapping_sub(EACH) & !word & (EACH << 7)
}

fn sum(lengths: &[u8]) -> usize {
    let (words, rest) = lengths.as_chunks::<WORD>();
    let add = |sums, word: &[u8; WORD]| {
        let word = u64::from_le_bytes(*word);
        sums + (word & EVEN) + (word >> 8 & EVEN)
    };
    let sums: u64 = words.iter().fold(0, add);
    let rest: usize = rest.iter().copied().map(usize::from).sum();
    (sums.wrapping_mul(EACH_SUM) >> 48) as usize + rest
}

fn mark(name: &[u8]) -> usize {
    let last = name.last().copied().unwrap_or(0);
    ((name.len() * 8) ^ usize::from(last)) % FILTER
}

fn size(entries: &[impl AsRef<[u8]>]) -> usize {
    entries.iter().map(|entry| entry.as_ref().len()).sum()
}
