use std::cell::OnceCell;
use std::fmt::NumBuffer;
use std::mem;
use std::ops::{Deref, DerefMut};

use crate::encodings::MOST_MEMBERS;
use crate::packed::Packed;
use crate::{allocated, parse_number, write_integer};

pub const MOST_WHOLE: usize = 512;
const MOST_DIGITS: usize = 20;
const END: usize = size_of::<u16>();
const WIDTH: u16 = 15;
const LARGE: u16 = 16;
const HAD_TEXT: u16 = 32;
const TABLE: u16 = 64;
const SIZE: u32 = 5;
const SHORT_ROOM: usize = size_of::<u128>();
const ZEROS: u64 = u64::from_ne_bytes([b'0'; 8]);
const INSIDE: usize = 30;

#[derive(Clone)]
pub struct Whole(Block);

#[derive(Clone)]
enum Block {
    Inside { length: u8, bytes: [u8; INSIDE] },
    Apart(Box<[u8]>),
}

#[derive(Clone)]
pub struct Digits {
    bytes: [u8; MOST_DIGITS],
    length: u8,
}

pub type Shown = OnceCell<Vec<Digits>>;

impl Deref for Block {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Block::Inside { length, bytes } => &bytes[..usize::from(*length)],
            Block::Apart(bytes) => bytes,
        }
    }
}

impl DerefMut for Block {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Block::Inside { length, bytes } => &mut bytes[..usize::from(*length)],
            Block::Apart(bytes) => bytes,
        }
    }
}

impl Block {
    fn new(length: usize) -> Self {
        if length > INSIDE {
            return Block::Apart(vec![0; length].into());
        }
        Block::Inside {
            length: length as u8,
            bytes: [0; INSIDE],
        }
    }

    fn grow(&mut self, size: usize) {
        let before = self.len();
        match self {
            Block::Inside { length, .. } if before + size <= INSIDE => *length += size as u8,
            Block::Inside { .. } => {
                let mut block = Block::new(before + size);
                block[..before].copy_from_slice(self);
                *self = block;
            }
            Block::Apart(bytes) => {
                let mut longer = mem::take(bytes).into_vec();
                longer.reserve_exact(size);
                longer.resize(before + size, 0);
                *bytes = longer.into();
            }
        }
    }

    fn cut(&mut self, size: usize) {
        let after = self.len() - size;
        match self {
            Block::Inside { length, .. } => *length = after as u8,
            Block::Apart(bytes) if after > INSIDE => {
                let mut shorter = mem::take(bytes).into_vec();
                shorter.truncate(after);
                *bytes = shorter.into();
            }
            Block::Apart(_) => {
                let mut block = Block::new(after);
                block.copy_from_slice(&self[..after]);
                *self = block;
            }
        }
    }
}

impl Deref for Digits {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }
}

impl AsRef<[u8]> for Digits {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl From<i64> for Digits {
    fn from(number: i64) -> Self {
        let mut buffer = NumBuffer::new();
        let digits = number.format_into(&mut buffer).as_bytes();
        let mut bytes = [0; MOST_DIGITS];
        bytes[..digits.len()].copy_from_slice(digits);
        let length = digits.len() as u8;
        Digits { bytes, length }
    }
}

impl Whole {
    pub fn read(names: &[impl AsRef<[u8]>]) -> Option<(Self, usize)> {
        if let [name] = names {
            return Some((Whole::of(read_whole(name.as_ref())?), 1));
        }
        let numbers = names.iter().map_while(|name| read_whole(name.as_ref()));
        let mut numbers = numbers.take(MOST_WHOLE).collect::<Vec<_>>();
        let taken = numbers.len();
        numbers.sort_unstable();
        numbers.dedup();
        let width = numbers.iter().copied().map(fitting_width).max()?;
        let size = numbers.iter().copied().map(count_digits).sum();
        let end = find_end(numbers.len(), width, size, 0)?;
        Some((Whole(pack(&numbers, width, end)), taken))
    }

    fn of(number: i64) -> Self {
        let size = (count_digits(number) as u16) << SIZE;
        let width = fitting_width(number);
        Whole(pack(&[number], width, size | width as u16))
    }

    pub fn read_large<'a>(mut names: impl Iterator<Item = &'a [u8]>) -> Option<Self> {
        let mut whole = Whole(pack(&[], 2, LARGE | 2));
        names.all(|name| whole.add(name).is_some()).then_some(whole)
    }

    pub fn len(&self) -> usize {
        self.numbers_end() / self.width()
    }

    pub fn memory(&self) -> usize {
        room(self.0.len())
    }

    pub fn was_large(&self) -> bool {
        self.end() & LARGE > 0
    }

    pub fn had_text(&self) -> bool {
        self.marks() & HAD_TEXT > 0
    }

    pub fn is_table(&self) -> bool {
        self.marks() & TABLE > 0
    }

    pub fn keep_text(&mut self, is_table: bool) {
        self.set_end(self.end() | HAD_TEXT | (TABLE * u16::from(is_table)));
    }

    pub fn become_table(&mut self) {
        self.set_end(self.width() as u16 | LARGE | HAD_TEXT | TABLE);
    }

    fn marks(&self) -> u16 {
        let end = self.end() & !WIDTH;
        end * u16::from(end & LARGE > 0)
    }

    pub fn find(&self, wanted: i64) -> Result<usize, usize> {
        let bytes = &self.0[..self.numbers_end()];
        match self.width() {
            2 => search(bytes, wanted, i16::from_le_bytes),
            4 => search(bytes, wanted, i32::from_le_bytes),
            _ => search(bytes, wanted, i64::from_le_bytes),
        }
    }

    pub fn digits(&self, position: usize) -> Digits {
        self.number(position).into()
    }

    pub fn all(&self) -> impl ExactSizeIterator<Item = Digits> {
        self.numbers().into_iter().map(Digits::from)
    }

    pub fn write(&self, kind: char, replies: &mut Vec<u8>) -> Option<()> {
        write_integer(kind as u8, self.len() as i64, replies);
        let room = self.len() * (3 * self.width() + 6);
        if self.width() == 2 {
            let numbers = self.0[..self.numbers_end()].as_chunks().0.iter();
            let numbers = numbers.map(|number| i16::from_le_bytes(*number).into());
            write_all(numbers, room, replies);
        } else {
            write_all(self.numbers().into_iter(), room, replies);
        }
        Some(())
    }

    pub fn add(&mut self, name: &[u8]) -> Option<bool> {
        let number = read_whole(name)?;
        match self.find(number) {
            Ok(_) => Some(false),
            Err(position) if self.len() < MOST_WHOLE => {
                self.insert(position, number)?;
                Some(true)
            }
            Err(_) => None,
        }
    }

    fn insert(&mut self, position: usize, number: i64) -> Option<()> {
        let width = fitting_width(number).max(self.width());
        let size = self.size() + count_digits(number);
        let end = find_end(self.len() + 1, width, size, self.marks())?;
        if width > self.width() {
            let mut numbers = self.numbers();
            numbers.insert(position, number);
            self.0 = pack(&numbers, width, end);
            return Some(());
        }
        let (start, before) = (position * width, self.0.len());
        self.0.grow(width);
        self.0.copy_within(start..before, start + width);
        self.0[start..][..width].copy_from_slice(&number.to_le_bytes()[..width]);
        self.set_end(end);
        Some(())
    }

    pub fn remove(&mut self, position: usize) -> Digits {
        let digits = self.digits(position);
        let (width, end) = (self.width(), self.end());
        let less = u16::from(end & LARGE == 0) * digits.len() as u16;
        self.0
            .copy_within((position + 1) * width.., position * width);
        self.0.cut(width);
        self.set_end(end - (less << SIZE));
        digits
    }

    fn numbers(&self) -> Vec<i64> {
        let bytes = &self.0[..self.numbers_end()];
        match self.width() {
            2 => read_all(bytes, i16::from_le_bytes),
            4 => read_all(bytes, i32::from_le_bytes),
            _ => read_all(bytes, i64::from_le_bytes),
        }
    }

    fn number(&self, position: usize) -> i64 {
        let bytes = &self.0[..self.numbers_end()];
        match self.width() {
            2 => i16::from_le_bytes(bytes.as_chunks().0[position]).into(),
            4 => i32::from_le_bytes(bytes.as_chunks().0[position]).into(),
            _ => i64::from_le_bytes(bytes.as_chunks().0[position]),
        }
    }

    fn width(&self) -> usize {
        (self.end() & WIDTH).into()
    }

    fn size(&self) -> usize {
        (self.end() >> SIZE).into()
    }

    fn end(&self) -> u16 {
        let end = self.numbers_end();
        u16::from_le_bytes([self.0[end], self.0[end + 1]])
    }

    fn set_end(&mut self, end: u16) {
        let start = self.numbers_end();
        self.0[start..].copy_from_slice(&end.to_le_bytes());
    }

    fn numbers_end(&self) -> usize {
        self.0.len() - END
    }
}

pub fn read_whole(name: &[u8]) -> Option<i64> {
    parse_number(name, i64::MIN..=i64::MAX)
}

fn search<const WIDTH: usize, T: Into<i64>>(
    bytes: &[u8],
    wanted: i64,
    read: fn([u8; WIDTH]) -> T,
) -> Result<usize, usize> {
    let numbers = bytes.as_chunks().0;
    numbers.binary_search_by_key(&wanted, |number| read(*number).into())
}

fn read_all<const WIDTH: usize, T: Into<i64>>(
    bytes: &[u8],
    read: fn([u8; WIDTH]) -> T,
) -> Vec<i64> {
    let numbers = bytes.as_chunks().0.iter();
    numbers.map(|number| read(*number).into()).collect()
}

fn find_end(count: usize, width: usize, size: usize, marks: u16) -> Option<u16> {
    if marks > 0 || !Packed::can_hold(count, size) {
        let is_table = marks & HAD_TEXT > 0 && count > MOST_MEMBERS;
        return Some(marks | LARGE | (TABLE * u16::from(is_table)) | width as u16);
    }
    let is_smaller = room(count * width + END) <= allocated(size + count + 1);
    is_smaller.then_some((size as u16) << SIZE | width as u16)
}

fn room(length: usize) -> usize {
    allocated(length) * usize::from(length > INSIDE)
}

fn pack(numbers: &[i64], width: usize, end: u16) -> Block {
    let mut block = Block::new(numbers.len() * width + END);
    for (place, number) in block.chunks_exact_mut(width).zip(numbers) {
        place.copy_from_slice(&number.to_le_bytes()[..width]);
    }
    let start = numbers.len() * width;
    block[start..].copy_from_slice(&end.to_le_bytes());
    block
}

fn fitting_width(number: i64) -> usize {
    if i16::try_from(number).is_ok() {
        2
    } else if i32::try_from(number).is_ok() {
        4
    } else {
        8
    }
}

pub fn count_digits(number: i64) -> usize {
    let positive = number.unsigned_abs().max(1);
    let digits = match u32::try_from(positive) {
        Ok(short) => short.ilog10(),
        Err(_) => positive.ilog10(),
    };
    digits as usize + 1 + usize::from(number < 0)
}

#[inline(never)]
pub fn write_all(numbers: impl Iterator<Item = i64>, room: usize, replies: &mut Vec<u8>) {
    let mut end = replies.len();
    replies.resize(end + room + SHORT_ROOM, 0);
    for number in numbers {
        let place = &mut replies[end..];
        end += match number {
            0..100_000_000 => write_short(number as u64, place),
            100_000_000..10_000_000_000_000_000 => write_long(number as u64, place),
            _ => write_number(number, place),
        };
    }
    replies.truncate(end);
}

fn write_short(number: u64, place: &mut [u8]) -> usize {
    let digits = eight_digits(number);
    let unused = (digits | 1 << (u64::BITS - 8)).trailing_zeros() / 8;
    let length = 8 - unused;
    let start = u32::from_le_bytes([b'$', length as u8 + b'0', b'\r', b'\n']);
    let digits = (digits | ZEROS) >> (8 * unused);
    let end = u128::from(u16::from_le_bytes(*b"\r\n")) << (u32::BITS + 8 * length);
    let text = u128::from(start) | u128::from(digits) << u32::BITS | end;
    place[..SHORT_ROOM].copy_from_slice(&text.to_le_bytes());
    length as usize + 6
}

fn write_long(number: u64, place: &mut [u8]) -> usize {
    let (high, low) = (number / 100_000_000, number % 100_000_000);
    let digits = u128::from(eight_digits(high)) | u128::from(eight_digits(low)) << u64::BITS;
    let unused = digits.trailing_zeros() / 8;
    let digits = (digits | u128::from(ZEROS) << u64::BITS | u128::from(ZEROS)) >> (8 * unused);
    let length = SHORT_ROOM - unused as usize;
    let (start, head) = if length < 10 {
        (4, [b'$', length as u8 + b'0', b'\r', b'\n', 0])
    } else {
        (5, [b'$', b'1', length as u8 - 10 + b'0', b'\r', b'\n'])
    };
    place[..head.len()].copy_from_slice(&head);
    place[start..][..SHORT_ROOM].copy_from_slice(&digits.to_le_bytes());
    place[start + length..][..2].copy_from_slice(b"\r\n");
    start + length + 2
}

fn eight_digits(number: u64) -> u64 {
    let fours = (number / 10_000) | ((number % 10_000) << 32);
    let hundreds = ((fours * 10_486) >> 20) & 0x7f_0000_007f;
    let twos = hundreds | (fours - 100 * hundreds) << 16;
    let tens = ((twos * 103) >> 10) & 0x000f_000f_000f_000f;
    tens | (twos - 10 * tens) << 8
}

fn write_number(number: i64, place: &mut [u8]) -> usize {
    let length = count_digits(number);
    let start = if length < 10 { 4 } else { 5 };
    let place = &mut place[..start + length + 2];
    place[0] = b'$';
    write_digits(length as u64, &mut place[1..start - 2]);
    place[start - 2..start].copy_from_slice(b"\r\n");
    place[start] = b'-';
    let first = start + usize::from(number < 0);
    write_digits(number.unsigned_abs(), &mut place[first..start + length]);
    place[start + length..].copy_from_slice(b"\r\n");
    place.len()
}

fn write_digits(mut number: u64, place: &mut [u8]) {
    for digit in place.iter_mut().rev() {
        *digit = (number % 10) as u8 + b'0';
        number /= 10;
    }
}
