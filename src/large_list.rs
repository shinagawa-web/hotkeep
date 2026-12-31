use std::collections::VecDeque;
use std::ops::Range;
use std::{iter, mem, slice};

use crate::packed::Packed;
use crate::run::Run;
use crate::{Key, LIST_MEMORY, allocated, bulk};

#[derive(Clone)]
enum Values {
    Short(Run),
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
        Values::Short(Run::default())
    }
}

impl Values {
    fn new(value: &mut Key) -> Self {
        if !Run::can_hold(value) {
            return Values::Long(mem::take(value));
        }
        let mut run = Run::default();
        run.push(value, false);
        Values::Short(run)
    }

    fn len(&self) -> usize {
        match self {
            Values::Short(run) => run.len(),
            Values::Long(value) => usize::from(!value.is_empty()),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Values::Short(run) => run.memory(),
            Values::Long(value) => allocated(value.len()),
        }
    }

    fn get(&self, position: usize) -> &[u8] {
        match self {
            Values::Short(run) => run.entry(position),
            Values::Long(value) => value,
        }
    }

    fn entries(&self, range: Range<usize>) -> impl Iterator<Item = &[u8]> {
        let (run, long) = match self {
            Values::Short(run) => (Some(run.entries(range.start)), None),
            Values::Long(value) => (None, Some(&**value)),
        };
        run.into_iter().flatten().chain(long).take(range.len())
    }

    fn find(&self, wanted: &[u8]) -> u128 {
        match self {
            Values::Short(run) => run.find(wanted),
            Values::Long(value) => u128::from(**value == *wanted),
        }
    }

    fn with_room(&mut self, value: &[u8]) -> Option<&mut Run> {
        match self {
            Values::Short(run) if run.has_room(value) => Some(run),
            _ => None,
        }
    }

    fn drop_end(&mut self, in_front: bool) {
        match self {
            Values::Short(run) if in_front => run.drop_first(),
            Values::Short(run) => run.drop_last(),
            Values::Long(value) => *value = Key::default(),
        }
    }

    fn replace(&mut self, position: usize, value: &mut Key) -> bool {
        match self {
            Values::Short(run) if run.len() > 1 => run.whole().put_if_fits(position, value),
            _ => {
                *self = Values::new(value);
                true
            }
        }
    }

    fn take(&mut self, range: Range<usize>, taken: &mut Vec<Key>) {
        match self {
            Values::Short(run) => {
                let entries = run.entries(range.start).take(range.len());
                taken.extend(entries.map(Key::from));
                if range.len() == run.len() {
                    *run = Run::default();
                } else {
                    run.whole().remove(range.start, range.len());
                }
            }
            Values::Long(value) => taken.push(mem::take(value)),
        }
    }

    fn split_off(&mut self, position: usize) -> Values {
        match self {
            Values::Short(run) if position > 0 => {
                Values::Short(run.whole().split_off(position).into())
            }
            _ => mem::take(self),
        }
    }

    fn join(&mut self, next: &mut Values) -> bool {
        match (self, next) {
            (Values::Short(run), Values::Short(next)) => run.whole().join(next.whole()),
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
        let values = Some(Values::Short(packed.into())).filter(|values| values.len() > 0);
        LargeList::new(
            values
                .map(|values| Block { start: 0, values })
                .into_iter()
                .collect(),
        )
    }
}

impl From<&[&[u8]]> for LargeList {
    fn from(mut rest: &[&[u8]]) -> Self {
        let mut large = LargeList::default();
        while let [first, after @ ..] = rest {
            let count = Run::count_fitting(rest);
            if count == 0 {
                large.open(Values::Long((*first).into()), false);
                rest = after;
            } else {
                let mut packed = Packed::default();
                packed.insert(0, &rest[..count]);
                large.open(Values::Short(packed.into()), false);
                rest = &rest[count..];
            }
        }
        large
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
        let (mut start, mut found) = (0, 0u128);
        iter::from_fn(move || {
            while found == 0 {
                let next = if from_end {
                    parts.next_back()
                } else {
                    parts.next()
                };
                let (first, values, range) = next?;
                start = first;
                found = only(values.find(wanted), range);
            }
            let place = if from_end {
                found.ilog2()
            } else {
                found.trailing_zeros()
            };
            found ^= 1 << place;
            Some(start + place as usize)
        })
    }

    pub fn push(&mut self, values: &mut [Key], in_front: bool) {
        for value in values {
            if Run::can_hold(value) {
                self.push_short(value, in_front);
            } else {
                self.open(Values::Long(mem::take(value)), in_front);
            }
        }
    }

    pub fn pop(&mut self, in_front: bool, replies: &mut Vec<u8>) -> Option<()> {
        let at = self.end(in_front);
        let block = &mut self.blocks[at];
        let last = block.values.len() - 1;
        let position = if in_front { 0 } else { last };
        bulk(block.values.get(position), replies)?;
        let before = block.values.memory();
        block.values.drop_end(in_front);
        block.start += i64::from(in_front);
        self.memory = self.memory - before + block.values.memory();
        self.length -= 1;
        if last == 0 {
            self.drop_empty();
        }
        Some(())
    }

    pub fn insert(&mut self, position: usize, value: &mut Key) {
        if position == self.length {
            return self.push(slice::from_mut(value), false);
        }
        let (at, inside) = self.place(position);
        let values = &mut self.blocks[at].values;
        let before = values.memory();
        let Some(run) = values.with_room(value) else {
            return self.rework(at, 1, |blocks| {
                let values = Values::new(value);
                insert_block(blocks, at, inside, Block { start: 0, values });
            });
        };
        run.whole().insert(inside, slice::from_ref(value));
        self.memory = self.memory - before + run.memory();
        self.length += 1;
        self.move_starts(at + 1, 1);
    }

    pub fn replace(&mut self, position: usize, value: &mut Key) {
        let (at, inside) = self.place(position);
        let values = &mut self.blocks[at].values;
        let before = values.memory();
        if values.replace(inside, value) {
            self.memory = self.memory - before + values.memory();
        } else {
            self.rework(at, 0, |blocks| {
                split(blocks, at, inside);
                split(blocks, at + 1, 1);
                blocks[at + 1].values = Values::new(value);
            });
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
        if let [position] = positions {
            let (at, inside) = self.place(*position);
            self.rework(at, -1, |blocks| {
                blocks[at].values.take(inside..inside + 1, &mut taken);
            });
            return taken;
        }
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
        let starts_by = |at: usize| {
            let block = self.blocks.get(at);
            block.is_some_and(|block| block.start <= wanted)
        };
        let guess = position * self.blocks.len() / self.length.max(1);
        [guess, guess + 1, guess.saturating_sub(1)]
            .into_iter()
            .find(|at| starts_by(*at) && !starts_by(at + 1))
            .unwrap_or_else(|| self.search_block(wanted))
    }

    fn search_block(&self, wanted: i64) -> usize {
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

    fn end(&self, in_front: bool) -> usize {
        if in_front {
            0
        } else {
            self.blocks.len().saturating_sub(1)
        }
    }

    fn push_short(&mut self, value: &[u8], in_front: bool) {
        let at = self.end(in_front);
        let Some(block) = self.blocks.get_mut(at) else {
            return self.open_run(Run::default(), value, in_front);
        };
        let before = block.values.memory();
        if let Some(run) = block.values.with_room(value) {
            run.push(value, in_front);
            block.start -= i64::from(in_front);
            self.memory = self.memory - before + run.memory();
            self.length += 1;
            return;
        }
        let run = match &block.values {
            Values::Short(run) if in_front => Run::in_front_of(run),
            Values::Short(run) => Run::behind(run),
            Values::Long(_) => Run::default(),
        };
        self.open_run(run, value, in_front);
    }

    fn open_run(&mut self, mut run: Run, value: &[u8], in_front: bool) {
        run.push(value, in_front);
        self.open(Values::Short(run), in_front);
    }

    fn open(&mut self, values: Values, in_front: bool) {
        let count = values.len();
        self.memory += values.memory();
        let start = self.first();
        if in_front {
            let start = start - count as i64;
            self.blocks.push_front(Block { start, values });
        } else {
            let start = start + self.length as i64;
            self.blocks.push_back(Block { start, values });
        }
        self.length += count;
    }

    fn move_starts(&mut self, from: usize, change: i64) {
        let after = self.blocks.range_mut(from..);
        after.for_each(|block| block.start += change);
    }

    fn memory_of(&self, range: Range<usize>) -> usize {
        let blocks = self.blocks.range(range);
        blocks.map(|block| block.values.memory()).sum()
    }

    fn rework(&mut self, at: usize, added: i64, change: impl FnOnce(&mut VecDeque<Block>)) {
        let from = at.saturating_sub(1);
        let end = (at + 2).min(self.blocks.len());
        let after = self.blocks.len() - end;
        let mut start = self.blocks[from].start;
        self.memory -= self.memory_of(from..end);
        change(&mut self.blocks);
        join_near(&mut self.blocks, from, after);
        let end = self.blocks.len() - after;
        for block in self.blocks.range_mut(from..end) {
            block.start = start;
            start += block.values.len() as i64;
        }
        self.memory += self.memory_of(from..end);
        self.move_starts(end, added);
        self.length = self.length.strict_add_signed(added as isize);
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
        for Block { mut values, .. } in self.blocks.drain(..) {
            let count = values.len() as i64;
            let last = blocks.back_mut();
            let is_joined = last.is_some_and(|last| last.values.join(&mut values));
            if !is_joined && count > 0 {
                blocks.push_back(Block { start, values });
            }
            start += count;
        }
        *self = LargeList::new(blocks);
    }
}

fn only(places: u128, range: Range<usize>) -> u128 {
    let unwanted = u128::BITS as usize - range.end;
    places >> range.start << range.start << unwanted >> unwanted
}

fn insert_block(blocks: &mut VecDeque<Block>, at: usize, inside: usize, block: Block) {
    if inside == 0 {
        blocks.insert(at, block);
    } else {
        split(blocks, at, inside);
        blocks.insert(at + 1, block);
    }
}

fn split(blocks: &mut VecDeque<Block>, at: usize, inside: usize) {
    let values = blocks[at].values.split_off(inside);
    blocks.insert(at + 1, Block { start: 0, values });
}

fn join_near(blocks: &mut VecDeque<Block>, from: usize, after: usize) {
    for at in (from..blocks.len() - after).rev() {
        let mut values = mem::take(&mut blocks[at].values);
        let is_joined = at > from && blocks[at - 1].values.join(&mut values);
        if is_joined || values.len() == 0 {
            blocks.remove(at);
        } else {
            blocks[at].values = values;
        }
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
