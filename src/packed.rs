use std::iter::from_fn;
use std::ops::Range;

use crate::allocated;

const START: usize = 1;
const COUNT_LIMIT: usize = 128;
const ENTRY_LIMIT: usize = 64;
const SIZE_LIMIT: usize = 512;

#[derive(Default)]
pub struct Packed(Vec<u8>);

impl Packed {
    pub fn len(&self) -> usize {
        self.0.first().copied().unwrap_or(0).into()
    }

    pub fn memory(&self) -> usize {
        allocated(self.0.capacity())
    }

    pub fn has_room(&self, added: &[impl AsRef<[u8]>]) -> bool {
        self.len() + added.len() <= COUNT_LIMIT
            && added
                .iter()
                .all(|entry| entry.as_ref().len() <= ENTRY_LIMIT)
            && self.0.len() + size(added) < SIZE_LIMIT
    }

    pub fn reserve(&mut self, added: &[impl AsRef<[u8]>]) {
        if self.len() == 0 && self.has_room(added) {
            self.grow(self.end() + size(added));
        }
    }

    pub fn entry(&self, place: usize) -> &[u8] {
        let length = usize::from(self.0[place]);
        &self.0[place + 1..][..length]
    }

    pub fn skip(&self, place: usize, count: usize) -> usize {
        (0..count).fold(place, |place, _| place + 1 + usize::from(self.0[place]))
    }

    pub fn place(&self, position: usize) -> usize {
        self.skip(START, position)
    }

    pub fn end(&self) -> usize {
        self.0.len().max(START)
    }

    pub fn find(&self, wanted: &[u8], step: usize) -> Option<usize> {
        let mut place = START;
        while place < self.0.len() {
            if self.entry(place) == wanted {
                return Some(place);
            }
            place = self.skip(place, step);
        }
        None
    }

    pub fn entries(&self, mut place: usize) -> impl Iterator<Item = &[u8]> {
        from_fn(move || {
            let (length, rest) = self.0.get(place..)?.split_first()?;
            place += 1 + usize::from(*length);
            rest.get(..usize::from(*length))
        })
    }

    pub fn insert(&mut self, place: usize, added: &[impl AsRef<[u8]>]) {
        self.replace(place..place, 0, added);
    }

    pub fn remove(&mut self, place: usize, count: usize) {
        self.replace(place..self.skip(place, count), count, &[[]; 0]);
    }

    pub fn shift(&mut self, range: Range<usize>, place: usize) {
        if place < range.start {
            self.0[place..range.end].rotate_right(range.len());
        } else {
            self.0[range.start..place].rotate_left(range.len());
        }
    }

    pub fn replace(&mut self, range: Range<usize>, removed: usize, added: &[impl AsRef<[u8]>]) {
        let before = self.end();
        let size = size(added);
        let after = before - range.len() + size;
        self.grow(after);
        self.0.resize(before.max(after), 0);
        self.0.copy_within(range.end..before, range.start + size);
        self.0.truncate(after);
        let mut place = range.start;
        for entry in added.iter().map(AsRef::as_ref) {
            self.0[place] = entry.len() as u8;
            self.0[place + 1..][..entry.len()].copy_from_slice(entry);
            place += 1 + entry.len();
        }
        self.0[0] = (usize::from(self.0[0]) + added.len() - removed) as u8;
        if allocated(after) < self.0.capacity() / 2 {
            self.0.shrink_to(allocated(after));
        }
    }

    fn grow(&mut self, length: usize) {
        if length > self.0.capacity() {
            self.0.reserve_exact(allocated(length) - self.0.len());
        }
    }
}

fn size(entries: &[impl AsRef<[u8]>]) -> usize {
    entries.iter().map(|entry| 1 + entry.as_ref().len()).sum()
}
