use std::mem;

use crate::ends::{Due, Order};

const BLOCK: usize = 32;
const LEAST_BYTES: usize = 48;

pub enum DueBlocks {
    One(Vec<Due>),
    Many(Box<Many>),
}

pub struct Many {
    blocks: Vec<Block>,
    count: usize,
}

struct Block {
    entries: Vec<Due>,
    first: Due,
}

impl Block {
    fn new(entries: Vec<Due>) -> Block {
        let first = entries[0];
        Block { entries, first }
    }
}

fn find(entries: &[Due], due: Due) -> Result<usize, usize> {
    entries.binary_search_by_key(&due.rank(), |held| held.rank())
}

// As many entries as the allocator has room for in a block it would hand out anyway.
fn room(count: usize) -> usize {
    let bytes = (count * size_of::<Due>()).max(LEAST_BYTES);
    let step = (bytes.next_power_of_two() / 8).max(16);
    (bytes.next_multiple_of(step) / size_of::<Due>()).min(BLOCK)
}

fn grow_for(entries: &mut Vec<Due>, more: usize) {
    let count = entries.len() + more;
    if count > entries.capacity() {
        entries.reserve_exact(room(count) - entries.len());
    }
}

fn shrink(entries: &mut Vec<Due>) {
    if entries.is_empty() {
        *entries = Vec::new();
    } else if entries.len() < entries.capacity() / 2 {
        entries.shrink_to(room(entries.len()));
    }
}

fn start(due: Due) -> Vec<Due> {
    let mut entries = Vec::new();
    grow_for(&mut entries, 1);
    entries.push(due);
    entries
}

fn add_to(entries: &mut Vec<Due>, place: usize, due: Due) -> Option<Vec<Due>> {
    if entries.len() < BLOCK {
        grow_for(entries, 1);
        entries.insert(place, due);
        return None;
    }
    let half = BLOCK / 2;
    let mut upper = Vec::new();
    grow_for(&mut upper, half + 1);
    upper.extend_from_slice(&entries[half..]);
    entries.truncate(half);
    if place > half {
        upper.insert(place - half, due);
    } else {
        entries.insert(place, due);
    }
    entries.shrink_to(room(entries.len()));
    Some(upper)
}

impl Many {
    fn find(&self, due: Due) -> usize {
        let rank = due.rank();
        let after = self
            .blocks
            .partition_point(|block| block.first.rank() <= rank);
        after.saturating_sub(1)
    }

    fn add(&mut self, due: Due) {
        let number = self.find(due);
        let is_last = number + 1 == self.blocks.len();
        let block = &mut self.blocks[number];
        if let Err(place) = find(&block.entries, due) {
            self.count += 1;
            let added = if is_last && place == BLOCK {
                Some(start(due))
            } else {
                add_to(&mut block.entries, place, due)
            };
            block.first = block.entries[0];
            if let Some(entries) = added {
                self.add_block(number + 1, Block::new(entries));
            }
        }
    }

    fn add_block(&mut self, number: usize, block: Block) {
        if self.blocks.len() == self.blocks.capacity() {
            self.blocks.reserve_exact(self.blocks.len() / 4 + 1);
        }
        self.blocks.insert(number, block);
    }

    fn remove(&mut self, due: Due) {
        let number = self.find(due);
        let block = &mut self.blocks[number];
        if let Ok(place) = find(&block.entries, due) {
            block.entries.remove(place);
            self.count -= 1;
            shrink(&mut block.entries);
            match block.entries.first() {
                Some(first) => block.first = *first,
                None => drop(self.blocks.remove(number)),
            }
            self.join(number);
        }
    }

    fn join(&mut self, number: usize) {
        for lower in [number, number.saturating_sub(1)] {
            if let Some([low, high]) = self.blocks.get_mut(lower..lower + 2)
                && low.entries.len().min(high.entries.len()) < BLOCK / 4
                && low.entries.len() + high.entries.len() <= BLOCK * 3 / 4
            {
                grow_for(&mut low.entries, high.entries.len());
                low.entries.append(&mut high.entries);
                self.blocks.remove(lower + 1);
            }
        }
    }
}

impl DueBlocks {
    pub fn first(&self) -> Option<&Due> {
        match self {
            DueBlocks::One(entries) => entries.first(),
            DueBlocks::Many(many) => Some(&many.blocks[0].first),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            DueBlocks::One(entries) => entries.len(),
            DueBlocks::Many(many) => many.count,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Due> {
        let (one, many) = match self {
            DueBlocks::One(entries) => (&entries[..], &[][..]),
            DueBlocks::Many(many) => (&[][..], &many.blocks[..]),
        };
        one.iter()
            .chain(many.iter().flat_map(|block| &block.entries))
    }
}

impl Default for DueBlocks {
    fn default() -> DueBlocks {
        DueBlocks::One(Vec::new())
    }
}

impl Order for DueBlocks {
    fn add(&mut self, due: Due) {
        match self {
            DueBlocks::One(entries) if entries.len() < BLOCK => {
                if let Err(place) = find(entries, due) {
                    add_to(entries, place, due);
                }
            }
            DueBlocks::One(entries) => {
                let count = entries.len();
                let mut blocks = Vec::with_capacity(2);
                blocks.push(Block::new(mem::take(entries)));
                let mut many = Box::new(Many { blocks, count });
                many.add(due);
                *self = DueBlocks::Many(many);
            }
            DueBlocks::Many(many) => many.add(due),
        }
    }

    fn leave_out(&mut self, due: Due) {
        match self {
            DueBlocks::One(entries) => {
                if let Ok(place) = find(entries, due) {
                    entries.remove(place);
                    shrink(entries);
                }
            }
            DueBlocks::Many(many) => {
                many.remove(due);
                if let [last] = &mut many.blocks[..] {
                    *self = DueBlocks::One(mem::take(&mut last.entries));
                }
            }
        }
    }
}
