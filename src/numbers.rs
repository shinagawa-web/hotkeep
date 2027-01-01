use std::mem;
use std::ops::{Deref, Range};

use crate::allocated;
use crate::packed::Packed;
use crate::whole::{Digits, count_digits, read_whole, write_all};

pub const MOST: usize = 128;
pub const FULL: usize = 126;
const HALF: usize = u64::BITS as usize;
const END: usize = 2;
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
        self.0.iter().rev().nth(1).copied().map_or(0, usize::from)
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
        let fits = |number: &i64| width_of(*number) <= self.width();
        let Some(wanted) = read_whole(wanted).filter(fits) else {
            return 0;
        };
        let bytes = &self.0[..self.len() * self.width()];
        match self.width() {
            1 => find_bytes::<1>(bytes, wanted),
            2 => find_bytes::<2>(bytes, wanted),
            3 => find_bytes::<3>(bytes, wanted),
            4 => find_bytes::<4>(bytes, wanted),
            5 => find_bytes::<5>(bytes, wanted),
            6 => find_bytes::<6>(bytes, wanted),
            7 => find_bytes::<7>(bytes, wanted),
            _ => find_bytes::<8>(bytes, wanted),
        }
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
        if let [text] = added {
            let number = read_whole(text.as_ref());
            return number.is_some_and(|number| self.splice(range, &[number]));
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
        if end + next.len() > FULL {
            return false;
        }
        let next = next.numbers(0..next.len()).collect::<Vec<_>>();
        self.splice(end..end, &next)
    }

    fn splice(&mut self, range: Range<usize>, added: &[i64]) -> bool {
        if added.iter().all(|number| suits(*number, self.width())) {
            self.put(range, added);
            return true;
        }
        let mut numbers = self.numbers(0..self.len()).collect::<Vec<_>>();
        numbers.splice(range, added.iter().copied());
        let width = numbers.iter().copied().map(width_of).fold(1, usize::max);
        let texts = numbers.iter().map(|number| count_digits(*number) + 1);
        let is_smaller = numbers.len() * width <= texts.sum();
        if is_smaller {
            self.0 = vec![0; size_for(numbers.len(), width)].into();
            write_numbers(&numbers, width, &mut self.0);
            self.set_end(numbers.len(), width);
        }
        is_smaller
    }

    fn put(&mut self, range: Range<usize>, added: &[i64]) {
        let (width, before) = (self.width(), self.len());
        let count = before - range.len() + added.len();
        let size = size_for(count, width);
        if size > self.0.len() {
            self.resize(size);
        }
        let start = range.start * width;
        let added_end = start + added.len() * width;
        self.0
            .copy_within(range.end * width..before * width, added_end);
        write_numbers(added, width, &mut self.0[start..added_end]);
        if size < self.0.len() {
            self.resize(size);
        }
        self.set_end(count, width);
    }

    fn resize(&mut self, size: usize) {
        let mut bytes = mem::take(&mut self.0).into_vec();
        bytes.reserve_exact(size.saturating_sub(bytes.len()));
        bytes.resize(size, 0);
        self.0 = bytes.into();
    }

    fn set_end(&mut self, count: usize, width: usize) {
        let end = self.0.len() - END;
        self.0[end..].copy_from_slice(&[count as u8, width as u8]);
    }

    pub fn number(&self, position: usize) -> i64 {
        let width = self.width();
        let bytes = &self.0[..(position + 1) * width];
        let unused = 8 * (WIDEST - width);
        if let Some(bytes) = bytes.last_chunk() {
            return i64::from_le_bytes(*bytes) >> unused;
        }
        let mut wide = [0; WIDEST];
        wide[WIDEST - bytes.len()..].copy_from_slice(bytes);
        i64::from_le_bytes(wide) >> unused
    }

    fn width(&self) -> usize {
        self.0.last().copied().map_or(1, usize::from)
    }
}

fn size_for(count: usize, width: usize) -> usize {
    allocated(count * width + END)
}

fn write_numbers(numbers: &[i64], width: usize, bytes: &mut [u8]) {
    for (place, number) in bytes.chunks_exact_mut(width).zip(numbers) {
        place.copy_from_slice(&number.to_le_bytes()[..width]);
    }
}

fn find_bytes<const WIDTH: usize>(bytes: &[u8], wanted: i64) -> u128 {
    let mut place = [0; WIDTH];
    place.copy_from_slice(&wanted.to_le_bytes()[..WIDTH]);
    let parts = bytes.as_chunks::<WIDTH>().0.chunks(HALF).rev();
    parts.fold(0, |found, part| {
        found << HALF | u128::from(find_in_half(part, place))
    })
}

fn find_in_half<const WIDTH: usize>(part: &[[u8; WIDTH]], wanted: [u8; WIDTH]) -> u64 {
    let places = part.iter().rev();
    places.fold(0, |found, place| found << 1 | u64::from(*place == wanted))
}

fn suits(number: i64, width: usize) -> bool {
    width_of(number) <= width && width <= count_digits(number) + 1
}

fn width_of(number: i64) -> usize {
    let bits = i64::BITS - (number ^ (number >> 63)).leading_zeros() + 1;
    bits.div_ceil(8) as usize
}
