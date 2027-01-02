use std::mem;

use crate::allocated;
use crate::packed::{BLOCK_LIMIT, COUNT_LIMIT, Packed};

#[derive(Clone, Default)]
pub struct Run {
    gap: usize,
    packed: Packed,
}

impl From<Packed> for Run {
    fn from(packed: Packed) -> Self {
        Run { gap: 0, packed }
    }
}

impl Run {
    pub fn can_hold(entry: &[u8]) -> bool {
        entry.len() <= usize::from(u8::MAX)
    }

    pub fn count_fitting(entries: &[impl AsRef<[u8]>]) -> usize {
        let mut size = 1;
        let fits = |entry: &&[u8]| {
            size += entry.len() + 1;
            Run::can_hold(entry) && size <= BLOCK_LIMIT
        };
        let entries = entries.iter().map(AsRef::as_ref);
        entries.take(COUNT_LIMIT).take_while(fits).count()
    }

    pub fn in_front_of(next: &Run) -> Self {
        let gap = next.size().saturating_sub(next.len() + 1);
        let mut bytes = Vec::with_capacity(next.size());
        bytes.resize(gap + 1, 0);
        let packed = Packed(bytes);
        Run { gap, packed }
    }

    pub fn behind(last: &Run) -> Self {
        Packed(Vec::with_capacity(last.size())).into()
    }

    pub fn len(&self) -> usize {
        self.packed.len()
    }

    pub fn memory(&self) -> usize {
        self.packed.memory()
    }

    pub fn has_room(&self, entry: &[u8]) -> bool {
        Run::can_hold(entry)
            && self.len() < COUNT_LIMIT
            && self.size().max(1) + entry.len() < BLOCK_LIMIT
    }

    pub fn entry(&self, position: usize) -> &[u8] {
        let bytes = self.packed.bytes(position..position + 1);
        &self.packed.0[self.gap..][bytes]
    }

    pub fn entries(&self, first: usize) -> impl Iterator<Item = &[u8]> {
        self.packed.entries_after(self.gap, first)
    }

    pub fn find(&self, wanted: &[u8]) -> u128 {
        let last = wanted.last();
        let mut found = 0u128;
        let mut start = self.gap;
        for (position, length) in self.packed.lengths().iter().enumerate() {
            let end = start + usize::from(*length);
            if end - start == wanted.len() {
                let entry = &self.packed.0[start..end];
                let is_equal = entry.last() == last && entry == wanted;
                found |= u128::from(is_equal) << position;
            }
            start = end;
        }
        found
    }

    pub fn whole(&mut self) -> &mut Packed {
        let gap = mem::take(&mut self.gap);
        if gap > 0 {
            self.packed.0.drain(..gap);
        }
        &mut self.packed
    }

    pub fn push(&mut self, entry: &[u8], in_front: bool) {
        if in_front {
            self.push_front(entry);
        } else {
            self.push_back(entry);
        }
    }

    fn push_back(&mut self, entry: &[u8]) {
        if self.packed.0.len() + entry.len() >= self.packed.0.capacity() {
            self.whole();
        }
        self.packed.push(entry);
    }

    fn push_front(&mut self, entry: &[u8]) {
        let (length, count) = (entry.len(), self.len());
        if length > self.gap || self.packed.0.is_empty() {
            self.widen(length);
        }
        self.gap -= length;
        self.packed.grow(self.packed.0.len() + 1);
        let bytes = &mut self.packed.0;
        bytes[self.gap..][..length].copy_from_slice(entry);
        let table = bytes.len() - count - 1;
        bytes.insert(table, length as u8);
        bytes[table + count + 1] = count as u8 + 1;
    }

    pub fn drop_first(&mut self) {
        let (table, count) = (self.packed.table(), self.len());
        self.gap += usize::from(self.packed.0.remove(table));
        self.packed.0[table + count - 1] = count as u8 - 1;
    }

    pub fn drop_last(&mut self) {
        let (table, left) = (self.packed.table(), self.len() - 1);
        let bytes = &mut self.packed.0;
        let start = table - usize::from(bytes[table + left]);
        bytes.copy_within(table..table + left, start);
        bytes[start + left] = left as u8;
        bytes.truncate(start + left + 1);
    }

    fn size(&self) -> usize {
        self.packed.0.len() - self.gap
    }

    fn widen(&mut self, least: usize) {
        let size = self.size().max(1);
        let gap = (size / 2).min((BLOCK_LIMIT - size) / 4 * 3).max(least);
        let bytes = &mut self.packed.0;
        let mut wide = Vec::with_capacity(allocated(gap + size + 1));
        wide.resize(gap, 0);
        wide.extend(&bytes[self.gap..]);
        wide.resize(gap + size, 0);
        *bytes = wide;
        self.gap = gap;
    }
}
