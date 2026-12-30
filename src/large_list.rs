use std::collections::VecDeque;
use std::ops::Range;
use std::{iter, mem, slice};

use crate::packed::Packed;
use crate::{Key, LIST_MEMORY, allocated, bulk};

#[derive(Clone)]
enum Values {
    Short(Packed),
    Long(Key),
}

#[derive(Clone)]
struct Block {
    start: i64,
    values: Values,
}

#[derive(Default)]
pub struct LargeList {
    blocks: VecDeque<Block>,
    length: usize,
    memory: usize,
}

impl Default for Values {
    fn default() -> Self {
        Values::Short(Packed::default())
    }
}

impl Values {
    fn new(value: &mut Key) -> Self {
        let mut packed = Packed::default();
        if packed.room_for(slice::from_ref(value)) == 0 {
            return Values::Long(mem::take(value));
        }
        packed.push(value);
        Values::Short(packed)
    }

    fn len(&self) -> usize {
        match self {
            Values::Short(packed) => packed.len(),
            Values::Long(value) => usize::from(!value.is_empty()),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Values::Short(packed) => packed.memory(),
            Values::Long(value) => allocated(value.len()),
        }
    }

    fn get(&self, position: usize) -> &[u8] {
        match self {
            Values::Short(packed) => packed.entry(position),
            Values::Long(value) => value,
        }
    }

    fn entries(&self, range: Range<usize>) -> impl Iterator<Item = &[u8]> {
        let (packed, long) = match self {
            Values::Short(packed) => (Some(packed.entries(range.start)), None),
            Values::Long(value) => (None, Some(&**value)),
        };
        packed.into_iter().flatten().chain(long).take(range.len())
    }

    fn room_for(&self, added: &[Key]) -> usize {
        match self {
            Values::Short(packed) => packed.room_for(added),
            Values::Long(_) => 0,
        }
    }

    fn insert(&mut self, position: usize, added: &mut [Key]) {
        match (self, added) {
            (Values::Long(long), added) => *long = mem::take(&mut added[0]),
            (Values::Short(packed), [value]) if position == packed.len() => packed.push(value),
            (Values::Short(packed), [value]) if position == 0 => packed.push_front(value),
            (Values::Short(packed), added) => packed.insert(position, added),
        }
    }

    fn replace(&mut self, position: usize, value: &mut Key) -> bool {
        if self.len() == 1 {
            *self = Values::new(value);
            return true;
        }
        match self {
            Values::Short(packed) if packed.has_room_at(position, value) => {
                packed.put(position, value);
                true
            }
            _ => false,
        }
    }

    fn take(&mut self, range: Range<usize>, taken: &mut Vec<Key>) {
        match self {
            Values::Short(packed) => {
                let entries = packed.entries(range.start).take(range.len());
                taken.extend(entries.map(Key::from));
                if range.len() == packed.len() {
                    *packed = Packed::default();
                } else {
                    packed.remove(range.start, range.len());
                }
            }
            Values::Long(value) => taken.push(mem::take(value)),
        }
    }

    fn split_off(&mut self, position: usize) -> Values {
        match self {
            Values::Short(packed) if position > 0 => Values::Short(packed.split_off(position)),
            _ => mem::take(self),
        }
    }

    fn join(&mut self, next: &Values) -> bool {
        match (self, next) {
            (Values::Short(packed), Values::Short(next)) => packed.join(next),
            _ => false,
        }
    }
}

impl Clone for LargeList {
    fn clone(&self) -> Self {
        LargeList::new(self.blocks.clone())
    }
}

impl From<Packed> for LargeList {
    fn from(packed: Packed) -> Self {
        let values = Some(Values::Short(packed)).filter(|values| values.len() > 0);
        LargeList::new(
            values
                .map(|values| Block { start: 0, values })
                .into_iter()
                .collect(),
        )
    }
}

impl LargeList {
    fn new(blocks: VecDeque<Block>) -> Self {
        LargeList {
            length: blocks.iter().map(|block| block.values.len()).sum(),
            memory: blocks.iter().map(|block| block.values.memory()).sum(),
            blocks,
        }
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn memory(&self) -> usize {
        LIST_MEMORY + allocated(self.blocks.capacity() * size_of::<Block>()) + self.memory
    }

    pub fn get(&self, position: usize) -> Option<&[u8]> {
        (position < self.length).then(|| {
            let (at, inside) = self.place(position);
            self.blocks[at].values.get(inside)
        })
    }

    pub fn values(&self, range: Range<usize>) -> impl Iterator<Item = &[u8]> {
        self.parts(range)
            .flat_map(|(_, values, range)| values.entries(range))
    }

    pub fn write(&self, range: Range<usize>, replies: &mut Vec<u8>) -> Option<()> {
        self.values(range)
            .try_for_each(|value| bulk(value, replies))
    }

    pub fn find(
        &self,
        wanted: &[u8],
        from_end: bool,
        range: Range<usize>,
    ) -> impl Iterator<Item = usize> {
        let mut parts = self.parts(range);
        let next = move || {
            if from_end {
                parts.next_back()
            } else {
                parts.next()
            }
        };
        iter::from_fn(next).flat_map(move |(start, values, range)| {
            let first = start + range.start;
            find_equal(values.entries(range), first, wanted, from_end)
        })
    }

    pub fn push(&mut self, mut values: &mut [Key], in_front: bool) {
        while !values.is_empty() {
            let block = if in_front {
                self.blocks.front()
            } else {
                self.blocks.back()
            };
            let mut room = block.map_or(0, |block| block.values.room_for(values));
            if room == 0 {
                room = self.open(values, in_front);
            }
            let (added, rest) = values.split_at_mut(room);
            values = rest;
            if in_front {
                added.reverse();
                self.blocks[0].start -= room as i64;
                self.add(0, 0, added);
            } else {
                let at = self.blocks.len() - 1;
                self.add(at, self.blocks[at].values.len(), added);
            }
        }
    }

    pub fn insert(&mut self, position: usize, value: &mut Key) {
        let added = slice::from_mut(value);
        if position == self.length {
            return self.push(added, false);
        }
        let (at, inside) = self.place(position);
        if self.blocks[at].values.room_for(added) == 1 {
            self.add(at, inside, added);
            let after = self.blocks.range_mut(at + 1..);
            after.for_each(|block| block.start += 1);
        } else {
            self.split(at, inside);
            let values = Values::new(value);
            self.blocks.insert(at + 1, Block { start: 0, values });
            self.rebuild();
        }
    }

    pub fn replace(&mut self, position: usize, value: &mut Key) {
        let (at, inside) = self.place(position);
        let values = &mut self.blocks[at].values;
        let before = values.memory();
        if values.replace(inside, value) {
            self.memory = self.memory - before + values.memory();
        } else {
            self.split(at, inside);
            self.split(at + 1, 1);
            self.blocks[at + 1].values = Values::new(value);
            self.rebuild();
        }
    }

    pub fn take(&mut self, range: Range<usize>) -> Vec<Key> {
        let mut taken = Vec::with_capacity(range.len());
        let first = self.first() + range.start as i64;
        let mut at = self.find_block(range.start);
        while taken.len() < range.len() {
            let block = &mut self.blocks[at];
            let from = (first - block.start).max(0) as usize;
            let count = (block.values.len() - from).min(range.len() - taken.len());
            self.memory -= block.values.memory();
            block.values.take(from..from + count, &mut taken);
            self.memory += block.values.memory();
            block.start += if range.start == 0 { count as i64 } else { 0 };
            at += 1;
        }
        self.length -= taken.len();
        self.drop_empty();
        taken
    }

    pub fn take_each(&mut self, positions: &[usize]) -> Vec<Key> {
        let mut taken = Vec::with_capacity(positions.len());
        for position in positions {
            let (at, inside) = self.place(*position);
            let values = &mut self.blocks[at].values;
            values.take(inside..inside + 1, &mut taken);
        }
        self.rebuild();
        taken
    }

    fn first(&self) -> i64 {
        self.blocks.front().map_or(0, |block| block.start)
    }

    fn find_block(&self, position: usize) -> usize {
        let wanted = self.first() + position as i64;
        let after = self.blocks.partition_point(|block| block.start <= wanted);
        after.saturating_sub(1)
    }

    fn place(&self, position: usize) -> (usize, usize) {
        let at = self.find_block(position);
        let start = self.blocks[at].start - self.first();
        (at, position - start as usize)
    }

    fn parts(
        &self,
        range: Range<usize>,
    ) -> impl DoubleEndedIterator<Item = (usize, &Values, Range<usize>)> {
        let first = self.first();
        let end = first + range.end as i64;
        let blocks =
            self.find_block(range.start)..self.blocks.partition_point(|block| block.start < end);
        self.blocks.range(blocks).map(move |block| {
            let start = (block.start - first) as usize;
            let from = range.start.max(start) - start;
            let to = (range.end - start).min(block.values.len());
            (start, &block.values, from..to)
        })
    }

    fn open(&mut self, values: &mut [Key], in_front: bool) -> usize {
        let start = self.first();
        let room = Packed::default().room_for(values);
        let values = if room == 0 {
            Values::Long(Key::default())
        } else {
            Values::default()
        };
        if in_front {
            self.blocks.push_front(Block { start, values });
        } else {
            let start = start + self.length as i64;
            self.blocks.push_back(Block { start, values });
        }
        room.max(1)
    }

    fn add(&mut self, at: usize, inside: usize, added: &mut [Key]) {
        let values = &mut self.blocks[at].values;
        self.memory -= values.memory();
        values.insert(inside, added);
        self.memory += values.memory();
        self.length += added.len();
    }

    fn split(&mut self, at: usize, inside: usize) {
        let values = self.blocks[at].values.split_off(inside);
        self.blocks.insert(at + 1, Block { start: 0, values });
    }

    fn drop_empty(&mut self) {
        let is_empty = |block: &mut Block| block.values.len() == 0;
        while self.blocks.pop_front_if(is_empty).is_some() {}
        while self.blocks.pop_back_if(is_empty).is_some() {}
        if self.blocks.len() < self.blocks.capacity() / 4 {
            self.blocks.shrink_to(self.blocks.len() * 2);
        }
    }

    fn rebuild(&mut self) {
        let mut blocks: VecDeque<Block> = VecDeque::with_capacity(self.blocks.len());
        let mut start = 0;
        for Block { values, .. } in self.blocks.drain(..) {
            let count = values.len() as i64;
            let last = blocks.back_mut();
            let is_joined = last.is_some_and(|last| last.values.join(&values));
            if !is_joined && count > 0 {
                blocks.push_back(Block { start, values });
            }
            start += count;
        }
        *self = LargeList::new(blocks);
    }
}

pub fn find_equal<'a>(
    entries: impl Iterator<Item = &'a [u8]>,
    first: usize,
    wanted: &[u8],
    from_end: bool,
) -> Vec<usize> {
    let places = (first..).zip(entries);
    let mut found: Vec<_> = places
        .filter_map(|(position, entry)| (entry == wanted).then_some(position))
        .collect();
    if from_end {
        found.reverse();
    }
    found
}
