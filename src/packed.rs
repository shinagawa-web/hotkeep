use std::hint::select_unpredictable;
use std::iter::from_fn;
use std::ops::Range;
use std::slice;

use crate::{Key, NEVER, allocated};

pub const COUNT_LIMIT: usize = 128;
const PAIR_COUNT_LIMIT: usize = 256;
const ENTRY_LIMIT: usize = 128;
const SIZE_LIMIT: usize = 1536;
const PAIR_SIZE_LIMIT: usize = 4096;
pub const BLOCK_LIMIT: usize = 2048;
const WIDE: u8 = u8::MAX;
const TIMED: u8 = WIDE - 1;
const TIMED_END: usize = 3;
const FILTER: usize = 64;
const STAMP: usize = 1 + size_of::<i64>();
const WORD: usize = size_of::<u64>();
const EACH: u64 = u64::MAX / 0xff;
const EVEN: u64 = u64::MAX / 0x101;
const EACH_SUM: u64 = u64::MAX / 0xffff;
const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Clone, Default)]
pub struct Packed(pub Vec<u8>);

#[derive(Clone, Copy, Default)]
pub struct Spot {
    position: usize,
    start: usize,
}

impl Packed {
    pub fn len(&self) -> usize {
        match self.0[..] {
            [.., pairs, TIMED | WIDE] => usize::from(pairs) * 2,
            [.., count] => count.into(),
            [] => 0,
        }
    }

    pub fn memory(&self) -> usize {
        allocated(self.0.capacity())
    }

    pub fn is_short(&self) -> bool {
        !self.is_wide() && !self.is_timed()
    }

    pub fn is_wide(&self) -> bool {
        self.0.last() == Some(&WIDE)
    }

    pub fn is_timed(&self) -> bool {
        self.0.last() == Some(&TIMED)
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
        if self.is_wide() {
            (PAIR_COUNT_LIMIT, PAIR_SIZE_LIMIT - 1)
        } else {
            (COUNT_LIMIT, SIZE_LIMIT + self.end(0) - 1)
        }
    }

    fn width(&self) -> usize {
        1 + usize::from(!self.is_short())
    }

    fn end(&self, count: usize) -> usize {
        if self.is_wide() {
            2 + count / 2
        } else if self.is_timed() {
            TIMED_END + self.stamps().len() * STAMP
        } else {
            1
        }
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
        Some(self.locate::<STEP>(wanted)?.position)
    }

    pub fn locate<const STEP: usize>(&self, wanted: &[u8]) -> Option<Spot> {
        if self.is_wide() {
            return self.find_by_tag(wanted);
        }
        let mut start = 0;
        for (position, lengths) in self.lengths().as_chunks::<STEP>().0.iter().enumerate() {
            if usize::from(lengths[0]) == wanted.len() {
                let entry = &self.0[start..][..wanted.len()];
                if entry.last() == wanted.last() && entry == wanted {
                    let position = position * STEP;
                    return Some(Spot { position, start });
                }
            }
            start += sum(lengths);
        }
        None
    }

    fn find_by_tag(&self, wanted: &[u8]) -> Option<Spot> {
        let lengths = self.lengths();
        let (mut start, mut summed) = (0, 0);
        for position in same_tags(self.tags(), tag(wanted)).map(|pair| pair * 2) {
            if usize::from(lengths[position]) == wanted.len() {
                start += sum(&lengths[summed..position]);
                summed = position;
                if self.0[start..][..wanted.len()] == *wanted {
                    return Some(Spot { position, start });
                }
            }
        }
        None
    }

    pub fn find_values<'a>(&'a self, wanted: &[Key], values: &mut [Option<&'a [u8]>]) {
        if !self.is_short() {
            for (value, name) in values.iter_mut().zip(wanted) {
                *value = self.find_by_tag(name).map(|pair| self.value(pair));
            }
            return;
        }
        let mut filter = [0_u32; FILTER];
        for (number, name) in wanted.iter().enumerate() {
            filter[mark(name)] |= 1 << number;
        }
        let mut start = 0;
        for lengths in self.lengths().as_chunks::<2>().0 {
            let (name, after) = self.0[start..].split_at(usize::from(lengths[0]));
            let mut numbers = filter[mark(name)];
            while numbers > 0 {
                let number = numbers.trailing_zeros() as usize;
                if *wanted[number] == *name {
                    values[number] = Some(&after[..usize::from(lengths[1])]);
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
        let start = Spot::default();
        self.search(start, self.len() / 2, is_before).position / 2
    }

    fn search<'a>(
        &'a self,
        Spot { position, start }: Spot,
        end: usize,
        is_before: impl Fn(&'a [u8], &'a [u8], usize) -> bool,
    ) -> Spot {
        let pairs = self.lengths().as_chunks::<2>().0;
        let (mut start, mut first, mut end) = (start, position / 2, end);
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
        let position = first * 2;
        Spot { position, start }
    }

    pub fn place_after<'a>(
        &'a self,
        pair: Spot,
        is_before: impl Fn(&'a [u8], &'a [u8], usize) -> bool,
    ) -> Spot {
        let next = self.next_pair(pair);
        let near = self.search(
            next,
            (next.position / 2 + 1).min(self.len() / 2),
            &is_before,
        );
        if near.position == next.position {
            near
        } else {
            self.search(near, self.len() / 2, is_before)
        }
    }

    pub fn place_before<'a>(
        &'a self,
        pair: Spot,
        is_before: impl Fn(&'a [u8], &'a [u8], usize) -> bool,
    ) -> Spot {
        let position = pair.position.saturating_sub(2);
        let start = pair.start - sum(&self.lengths()[position..pair.position]);
        let near = Spot { position, start };
        if self.search(near, pair.position / 2, &is_before).position == pair.position {
            pair
        } else {
            self.search(Spot::default(), position / 2, is_before)
        }
    }

    fn next_pair(&self, Spot { position, start }: Spot) -> Spot {
        Spot {
            position: position + 2,
            start: start + sum(&self.lengths()[position..position + 2]),
        }
    }

    pub fn value(&self, Spot { position, start }: Spot) -> &[u8] {
        let lengths = &self.lengths()[position..position + 2];
        &self.0[start + usize::from(lengths[0])..][..usize::from(lengths[1])]
    }

    pub fn entries(&self, first: usize) -> impl Iterator<Item = &[u8]> {
        self.entries_after(0, first)
    }

    pub fn entries_after(&self, gap: usize, first: usize) -> impl Iterator<Item = &[u8]> {
        let mut rest = &self.0[gap + self.bytes(0..first).end..];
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
        let end = table + entry.len();
        self.grow(end + count + 2);
        self.0.resize(end + count + 2, 0);
        self.0.copy_within(table..table + count, end);
        self.0[table..end].copy_from_slice(entry);
        self.0[end + count] = entry.len() as u8;
        self.0[end + count + 1] = count as u8 + 1;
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

    pub fn move_pair(&mut self, pair: Spot, place: Spot, added: [&[u8]; 2]) {
        let end = self.next_pair(pair);
        let (old, new) = (end.start - pair.start, size(&added));
        self.grow(self.0.len() + new - old);
        self.move_lengths(pair.position, place.position, added[1].len());
        let start = if place.start > pair.start {
            let start = slide(&mut self.0, pair.start..end.start, place.start);
            self.resize(start..place.start, new);
            start
        } else {
            self.resize(pair.start..end.start, new);
            slide(&mut self.0, pair.start..pair.start + new, place.start)
        };
        let (name, value) = self.0[start..][..new].split_at_mut(added[0].len());
        name.copy_from_slice(added[0]);
        value.copy_from_slice(added[1]);
        self.shrink();
    }

    fn move_lengths(&mut self, pair: usize, place: usize, value: usize) {
        let table = self.table();
        let tags = table + self.len();
        let name = self.0[table + pair];
        let start = slide(&mut self.0[table..], pair..pair + 2, place);
        self.0[table + start..][..2].copy_from_slice(&[name, value as u8]);
        if !self.is_short() {
            let tag = self.0[tags + pair / 2];
            let start = slide(&mut self.0[tags..], pair / 2..pair / 2 + 1, place / 2);
            self.0[tags + start] = tag;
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

    pub fn put_if_fits(&mut self, position: usize, entry: &Key) -> bool {
        let bytes = self.bytes(position..position + 1);
        let size = self.0.len() - bytes.len() + entry.len();
        let fits = entry.len() <= usize::from(u8::MAX) && size <= BLOCK_LIMIT;
        if bytes.len() == entry.len() {
            self.0[bytes].copy_from_slice(entry);
        } else if fits {
            self.replace(position..position + 1, slice::from_ref(entry));
        }
        fits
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
        if self.is_wide() {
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
        self.shrink();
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
        let mut stamps = self.stamps().iter().peekable();
        (0..self.len() / 2).map(move |position| {
            let stamp = stamps.next_if(|stamp| usize::from(stamp[0]) == position);
            stamp.map_or(NEVER, read_time)
        })
    }

    pub fn time(&self, position: usize) -> i64 {
        let mut stamps = self.stamps().iter();
        let stamp = stamps.find(|stamp| usize::from(stamp[0]) == position);
        stamp.map_or(NEVER, read_time)
    }

    pub fn first_time(&self) -> i64 {
        self.stamps().iter().map(read_time).min().unwrap_or(NEVER)
    }

    pub fn set_time(&mut self, position: usize, time: i64) {
        if !self.is_timed() {
            self.start_times();
        }
        let stamps = self.stamps();
        let place = stamps.partition_point(|stamp| usize::from(stamp[0]) < position);
        let is_there = self.time(position) != NEVER;
        let start = self.0.len() - TIMED_END - (stamps.len() - place) * STAMP;
        let stamp = [&[position as u8][..], &time.to_le_bytes()].concat();
        let stamp = &stamp[..STAMP * usize::from(time != NEVER)];
        let old = start..start + STAMP * usize::from(is_there);
        self.grow(self.0.len() + stamp.len() - old.len());
        self.resize(old, stamp.len());
        self.0[start..][..stamp.len()].copy_from_slice(stamp);
        self.count_stamps(is_there, time != NEVER);
    }

    fn start_times(&mut self) {
        let pairs = self.len() / 2;
        self.grow(self.0.len() - 1 + TIMED_END + STAMP);
        self.0.pop();
        self.0.extend([0, pairs as u8, TIMED]);
    }

    fn count_stamps(&mut self, was_there: bool, is_there: bool) {
        let (count, place) = (self.len(), self.0.len() - TIMED_END);
        let stamps = self.0[place] + u8::from(is_there) - u8::from(was_there);
        self.0[place] = stamps;
        if stamps == 0 {
            self.0.truncate(place);
            self.0.push(count as u8);
        }
        self.shrink();
    }

    pub fn remove_pair(&mut self, position: usize) {
        if self.is_timed() {
            self.set_time(position, NEVER);
            let end = self.0.len() - self.end(0);
            let stamps = self.0[end..].as_chunks_mut::<STAMP>().0;
            for stamp in stamps {
                stamp[0] -= u8::from(usize::from(stamp[0]) > position);
            }
        }
        self.remove(position * 2, 2);
    }

    fn stamps(&self) -> &[[u8; STAMP]] {
        let [before @ .., count, _, TIMED] = &self.0[..] else {
            return &[];
        };
        let start = before.len() - usize::from(*count) * STAMP;
        before[start..].as_chunks().0
    }

    pub fn table(&self) -> usize {
        self.0
            .len()
            .saturating_sub(self.len() + self.end(self.len()))
    }

    pub fn lengths(&self) -> &[u8] {
        &self.0[self.table()..][..self.len()]
    }

    fn tags(&self) -> &[u8] {
        &self.0[self.table() + self.len()..self.0.len() - self.width()]
    }

    pub fn bytes(&self, range: Range<usize>) -> Range<usize> {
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

    fn shrink(&mut self) {
        let room = allocated(self.0.len());
        if room < self.0.capacity() / 2 {
            self.0.shrink_to(room);
        }
    }

    pub fn grow(&mut self, length: usize) {
        if length > self.0.capacity() {
            self.0.reserve_exact(allocated(length) - self.0.len());
        }
    }
}

fn read_time([_, time @ ..]: &[u8; STAMP]) -> i64 {
    i64::from_le_bytes(*time)
}

fn slide(bytes: &mut [u8], hole: Range<usize>, place: usize) -> usize {
    if place <= hole.start {
        bytes.copy_within(place..hole.start, place + hole.len());
        place
    } else {
        bytes.copy_within(hole.end..place, hole.start);
        place - hole.len()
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
