use std::mem;
use std::ops::{Deref, Range};

use crate::allocated;
use crate::packed::Packed;
use crate::whole::{Digits, count_digits, read_whole, write_all};

pub const MOST: usize = 128;
pub const FULL: usize = 126;
const WIDEST: usize = size_of::<i64>();

#[derive(Clone, Default)]
pub struct Numbers(Box<[u8]>);

pub enum Entry<'a> {
    Text(&'a [u8]),
    Number(Digits),
}

impl Deref for Entry<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Entry::Text(text) => text,
            Entry::Number(digits) => digits,
        }
    }
}

impl AsRef<[u8]> for Entry<'_> {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Entry<'_> {
    pub fn digits(self) -> Option<Digits> {
        match self {
            Entry::Text(_) => None,
            Entry::Number(digits) => Some(digits),
        }
    }
}

impl From<&Numbers> for Packed {
    fn from(numbers: &Numbers) -> Self {
        let mut packed = Packed::default();
        packed.insert(0, &numbers.digits(0..numbers.len()).collect::<Vec<_>>());
        packed
    }
}

impl Numbers {
    pub fn read(texts: &[impl AsRef<[u8]>], most: usize) -> Option<Self> {
        let mut numbers = Numbers::default();
        numbers.replace(0..0, texts, most).then_some(numbers)
    }

    pub fn len(&self) -> usize {
        self.0.len().saturating_sub(1) / self.width()
    }

    pub fn memory(&self) -> usize {
        allocated(self.0.len())
    }

    pub fn digits(&self, range: Range<usize>) -> impl Iterator<Item = Digits> {
        self.numbers(range).map(Digits::from)
    }

    pub fn numbers(&self, range: Range<usize>) -> impl Iterator<Item = i64> {
        range.map(|position| self.number(position))
    }

    pub fn write(&self, range: Range<usize>, replies: &mut Vec<u8>) {
        let room = range.len() * (3 * self.width() + 7);
        write_all(self.numbers(range), room, replies);
    }

    pub fn find(&self, wanted: &[u8]) -> u128 {
        let Some(wanted) = read_whole(wanted) else {
            return 0;
        };
        let places = self.numbers(0..self.len()).enumerate();
        places.fold(0, |found, (position, number)| {
            found | u128::from(number == wanted) << position
        })
    }

    pub fn replace(
        &mut self,
        range: Range<usize>,
        added: &[impl AsRef<[u8]>],
        most: usize,
    ) -> bool {
        if self.len() - range.len() + added.len() > most {
            return false;
        }
        let numbers = added.iter().map(|text| read_whole(text.as_ref()));
        let numbers = numbers.collect::<Option<Vec<_>>>();
        numbers.is_some_and(|numbers| self.splice(range, &numbers))
    }

    pub fn remove(&mut self, range: Range<usize>) {
        self.put(range, &[]);
    }

    pub fn split_off(&mut self, position: usize) -> Self {
        let mut after = self.clone();
        after.remove(0..position);
        self.remove(position..self.len());
        after
    }

    pub fn join(&mut self, next: &Numbers) -> bool {
        let end = self.len();
        let next = next.numbers(0..next.len()).collect::<Vec<_>>();
        end + next.len() <= FULL && self.splice(end..end, &next)
    }

    fn splice(&mut self, range: Range<usize>, added: &[i64]) -> bool {
        if added.iter().all(|number| width_of(*number) == self.width()) {
            self.put(range, added);
            return true;
        }
        let mut numbers = self.numbers(0..self.len()).collect::<Vec<_>>();
        numbers.splice(range, added.iter().copied());
        let width = numbers.iter().copied().map(width_of).fold(1, usize::max);
        let texts = numbers.iter().map(|number| count_digits(*number) + 1);
        let is_smaller = numbers.len() * width <= texts.sum();
        if is_smaller {
            let mut bytes = pack(&numbers, width);
            bytes.push(width as u8);
            self.0 = bytes.into();
        }
        is_smaller
    }

    fn put(&mut self, range: Range<usize>, added: &[i64]) {
        let width = self.width();
        let mut bytes = mem::take(&mut self.0).into_vec();
        if bytes.is_empty() {
            bytes.push(width as u8);
        }
        let added = pack(added, width);
        bytes.reserve_exact(added.len());
        bytes.splice(range.start * width..range.end * width, added);
        self.0 = bytes.into();
    }

    pub fn number(&self, position: usize) -> i64 {
        let width = self.width();
        let mut bytes = [0; WIDEST];
        let place = &self.0[position * width..][..width];
        for (byte, stored) in bytes.iter_mut().zip(place) {
            *byte = *stored;
        }
        let unused = 8 * (WIDEST - width);
        i64::from_le_bytes(bytes) << unused >> unused
    }

    fn width(&self) -> usize {
        self.0.last().copied().map_or(1, usize::from)
    }
}

fn pack(numbers: &[i64], width: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(numbers.len() * width + 1);
    for number in numbers {
        bytes.extend(&number.to_le_bytes()[..width]);
    }
    bytes
}

fn width_of(number: i64) -> usize {
    let bits = i64::BITS - (number ^ (number >> 63)).leading_zeros() + 1;
    bits.div_ceil(8) as usize
}
