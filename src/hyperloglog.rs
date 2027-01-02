use std::f64::consts::LN_2;
use std::hash::{DefaultHasher, Hasher};
use std::mem;

use crate::{
    Item, Key, Locks, NEVER, Outcome, Value, View, WRONG_TYPE, change_stored, find_shard, hash_key,
    in_groups, lock_all, lock_shard,
};
use crate::{counts, shared_hyperloglog as shared};

const MARK: &[u8] = b"HLL:";
const COUNTED_BEFORE: &[u8] = b"HLL=";
const COUNTED: &[u8] = b"HLL#";
const COUNT_LENGTH: usize = 2 * size_of::<u64>();
pub const REGISTERS: usize = 16384;
pub const REGISTER_BITS: u32 = REGISTERS.ilog2();
const RANK_BITS: u32 = 6;
const RANKS: usize = 1 << RANK_BITS;
const FIRST_BYTES: u8 = ((REGISTERS * RANKS) >> 16) as u8;
const SMALL_LIMIT: usize = 1000;
const LARGE_LENGTH: usize = MARK.len() + REGISTERS / 4 * 3;
const SUM_FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;
const CHECK_FACTOR: u32 = 0x9e37_79b1;
pub const EXACT_RANK: u32 = 14;
const NOT_COUNTED: u32 = 1 << 31;
const TOGETHER: usize = 64;
const PACKED_TOGETHER: usize = TOGETHER / 4 * 3;
const OUTER: &[u8] = [[0xfc, 0, 0x3f]; PACKED_TOGETHER / 3].as_flattened();
const INNER_FROM_BEFORE: &[u8] = [[0, 0x30, 0xf0]; PACKED_TOGETHER / 3].as_flattened();
const INNER_FROM_SAME: &[u8] = [[0, 0x0f, 0x0c]; PACKED_TOGETHER / 3].as_flattened();
const PACKED_FROM_SAME: &[u8] = [[0, 0xf0, 0xc0]; PACKED_TOGETHER / 3].as_flattened();
const PACKED_FROM_NEXT: &[u8] = [[0x03, 0x0f, 0]; PACKED_TOGETHER / 3].as_flattened();
pub const NOT_VALID: &str = "-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";

pub const DAMAGED: &str = "-INVALIDOBJ Corrupted HLL object detected\r\n";

type Entry = [u8; 3];
type Block = [u8; PACKED_TOGETHER];
type Words = [u32; PACKED_TOGETHER / 4];
type Check = [u32; 2];

enum Merged {
    Few(Vec<u32>),
    All(Vec<u8>),
}

pub struct Sums {
    filled: f64,
    empty: u32,
    is_exact: bool,
    is_counted: bool,
}

struct Kept {
    sums: Sums,
    check: Check,
}

impl Sums {
    pub fn new(filled: f64, empty: u32) -> Sums {
        Sums {
            filled,
            empty,
            is_exact: false,
            is_counted: true,
        }
    }

    fn raise(&mut self, before: u8, rank: u8) {
        self.filled += weigh_rank(rank) - weigh_rank(before);
        self.empty = self.empty.wrapping_sub(u32::from(before == 0));
        self.is_exact &= u32::from(rank) <= EXACT_RANK;
        self.is_counted = false;
    }

    pub fn estimate(&self) -> i64 {
        let registers = REGISTERS as f64;
        let share = f64::from(self.empty) / registers;
        let sum = self.filled + registers * weigh_empty(share);
        (registers * registers / (2.0 * LN_2 * sum)).round() as i64
    }

    fn to_number(&self) -> u64 {
        let filled = (self.filled * f64::from(1 << EXACT_RANK)) as u32;
        let mark = NOT_COUNTED * u32::from(!self.is_counted);
        u64::from(filled) << 32 | u64::from(self.empty | mark)
    }

    fn from_number(number: u64) -> Option<Sums> {
        let (filled, last) = ((number >> 32) as u32, number as u32);
        let empty = last & !NOT_COUNTED;
        let is_possible = filled >> (REGISTER_BITS + EXACT_RANK) == 0 && empty <= REGISTERS as u32;
        is_possible.then_some(Sums {
            filled: f64::from(filled) / f64::from(1 << EXACT_RANK),
            empty,
            is_exact: true,
            is_counted: last < NOT_COUNTED,
        })
    }

    fn check(&self) -> Check {
        let mixed = self.to_number().wrapping_mul(SUM_FACTOR);
        [(mixed >> 32) as u32, mixed as u32]
    }
}

impl Kept {
    fn new(text: &[u8], sums: Sums) -> Kept {
        let check = sums.check();
        let mut kept = Kept { sums, check };
        kept.change_check([0; 2], check_content(text));
        kept
    }

    fn read(text: &[u8]) -> Option<Kept> {
        let tail = text.strip_prefix(COUNTED)?.last_chunk()?;
        let number = u128::from_be_bytes(*tail);
        let sums = Sums::from_number((number >> 64) as u64)?;
        let check = [(number >> 32) as u32, number as u32];
        Some(Kept { sums, check })
    }

    fn change_check(&mut self, before: Check, after: Check) {
        for (check, (before, after)) in self.check.iter_mut().zip(before.into_iter().zip(after)) {
            *check = check.wrapping_sub(before).wrapping_add(after);
        }
    }

    fn change_sums(&mut self, change: impl FnOnce(&mut Sums)) {
        let check = self.sums.check();
        change(&mut self.sums);
        self.change_check(check, self.sums.check());
    }

    fn to_bytes(&self) -> [u8; COUNT_LENGTH] {
        let [first, second] = self.check.map(u128::from);
        (u128::from(self.sums.to_number()) << 64 | first << 32 | second).to_be_bytes()
    }

    fn write(&self, text: &mut Vec<u8>) {
        text.reserve_exact(COUNT_LENGTH);
        text[..MARK.len()].copy_from_slice(COUNTED);
        text.extend(self.to_bytes());
    }
}

fn to_number([first, second, third]: Entry) -> u32 {
    u32::from_be_bytes([0, first, second, third])
}

fn to_entry(number: u32) -> Entry {
    let [_, first, second, third] = number.to_be_bytes();
    [first, second, third]
}

fn new_entry(register: usize, rank: u8) -> Entry {
    to_entry((register as u32) << RANK_BITS | u32::from(rank))
}

fn split(entry: Entry) -> (usize, u8) {
    let number = to_number(entry) as usize;
    (number / RANKS, (number % RANKS) as u8)
}

fn without_count(text: &[u8]) -> &[u8] {
    let length = usize::from(text.starts_with(COUNTED)) * COUNT_LENGTH;
    &text[..text.len().saturating_sub(length)]
}

fn sum_up(text: &[u8]) -> u64 {
    let (blocks, rest) = text.as_chunks::<32>();
    let mut last = [0; 32];
    last[..rest.len()].copy_from_slice(rest);
    let mut sums = [text.len() as u32; 8];
    let mut totals = [0_u32; 8];
    blocks.iter().chain([&last]).for_each(|block| {
        let words = block.as_chunks().0;
        for ((sum, total), word) in sums.iter_mut().zip(&mut totals).zip(words) {
            *sum = sum.wrapping_add(u32::from_le_bytes(*word));
            *total = total.wrapping_add(*sum);
        }
    });
    let pairs = sums.iter().zip(totals);
    pairs.fold(0, |all: u64, (sum, total)| {
        let mixed = (all ^ u64::from(*sum) ^ u64::from(total) << 32).wrapping_mul(SUM_FACTOR);
        mixed ^ mixed >> 32
    })
}

fn to_words(block: &Block) -> Words {
    let mut words = [0; PACKED_TOGETHER / 4];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    words
}

fn mix(words: Words) -> u32 {
    words.iter().fold(0, |all: u32, word| {
        all.wrapping_mul(CHECK_FACTOR).wrapping_add(*word)
    })
}

#[inline(never)]
fn add_blocks(sums: &mut Words, totals: &mut Words, blocks: &[Block]) {
    let (mut next, mut all) = (*sums, *totals);
    for block in blocks {
        let words = block.as_chunks().0;
        for (sum, word) in next.iter_mut().zip(words) {
            *sum = sum.wrapping_add(u32::from_le_bytes(*word));
        }
        for (total, sum) in all.iter_mut().zip(next) {
            *total = total.wrapping_add(sum);
        }
    }
    (*sums, *totals) = (next, all);
}

fn check_content(text: &[u8]) -> Check {
    let (blocks, rest) = text[MARK.len()..].as_chunks();
    let mut last = [0; PACKED_TOGETHER];
    last[..rest.len()].copy_from_slice(rest);
    let mut sums = [text.len() as u32; PACKED_TOGETHER / 4];
    let mut totals = [0; PACKED_TOGETHER / 4];
    add_blocks(&mut sums, &mut totals, blocks);
    add_blocks(&mut sums, &mut totals, &[last]);
    [mix(sums), mix(totals)]
}

fn check_block(large: &[u8], register: usize) -> Check {
    let blocks = large[MARK.len()..].as_chunks().0;
    let place = register / TOGETHER;
    let sum = mix(to_words(&blocks[place]));
    [sum, sum.wrapping_mul((blocks.len() + 1 - place) as u32)]
}

fn kept_count(text: &[u8]) -> Option<i64> {
    if let Some(kept) = Kept::read(text) {
        let right = Kept::new(without_count(text), kept.sums);
        return (right.check == kept.check).then(|| right.sums.estimate());
    }
    let (counted, sum) = text.split_last_chunk()?;
    let (_, count) = counted.split_last_chunk()?;
    let is_right = text.starts_with(COUNTED) && sum_up(counted) == u64::from_le_bytes(*sum);
    is_right.then_some(!i64::from_be_bytes(*count))
}

fn mark_counted(text: &mut [u8]) -> bool {
    let kept = Kept::read(text).filter(|kept| !kept.sums.is_counted);
    let is_first = kept.is_some();
    if let Some(mut kept) = kept {
        kept.change_sums(|sums| sums.is_counted = true);
        let start = text.len() - COUNT_LENGTH;
        text[start..].copy_from_slice(&kept.to_bytes());
    }
    is_first
}

fn keep_count(bytes: &mut Vec<u8>, sums: Sums) {
    let length = without_count(bytes).len();
    bytes.truncate(length);
    if sums.is_exact {
        Kept::new(bytes, sums).write(bytes);
    } else {
        bytes.reserve_exact(COUNT_LENGTH);
        bytes[..MARK.len()].copy_from_slice(COUNTED);
        bytes.extend((!sums.estimate()).to_be_bytes());
        bytes.extend(sum_up(bytes).to_le_bytes());
    }
}

fn check(text: &[u8]) -> Outcome<&[u8]> {
    if shared::is_shared(text) {
        return shared::check(text);
    }
    let text = without_count(text);
    let marks = [MARK, COUNTED_BEFORE, COUNTED];
    let content = marks.iter().find_map(|mark| text.strip_prefix(*mark));
    let content = content.ok_or(NOT_VALID)?;
    let is_large = text.len() == LARGE_LENGTH;
    let starts_well = is_large || content.first().is_none_or(|byte| *byte < FIRST_BYTES);
    starts_well.then_some(()).ok_or(NOT_VALID)?;
    let (entries, rest) = content.as_chunks();
    let is_valid =
        is_large || rest.is_empty() && entries.len() <= SMALL_LIMIT && are_in_order(entries);
    is_valid.then_some(text).ok_or(DAMAGED)
}

pub fn is_own(text: &[u8]) -> bool {
    [MARK, COUNTED_BEFORE, COUNTED].contains(&&text[..text.len().min(MARK.len())])
}

pub fn for_valkey(text: &[u8]) -> Option<Vec<u8>> {
    let is_valid = is_own(text) && (!text.starts_with(COUNTED) || kept_count(text).is_some());
    let own = check(text).ok().filter(|_| is_valid)?;
    let mut highest = vec![0; REGISTERS];
    merge(own, &mut highest);
    Some(shared::pack(&highest))
}

fn are_in_order(entries: &[Entry]) -> bool {
    let (mut next, mut is_right) = (0, true);
    for entry in entries {
        let number = to_number(*entry);
        is_right &= number >= next;
        next = (number | (RANKS as u32 - 1)) + 1;
    }
    is_right && next as usize <= REGISTERS * RANKS
}

fn find_place(element: &[u8]) -> (usize, u8) {
    let mut hasher = DefaultHasher::new();
    hasher.write(element);
    let hash = hasher.finish();
    let rest = hash << REGISTER_BITS | 1 << (REGISTER_BITS - 1);
    let register = hash >> (u64::BITS - REGISTER_BITS);
    (register as usize, rest.leading_zeros() as u8 + 1)
}

fn weigh_rank(rank: u8) -> f64 {
    f64::from(u8::from(rank > 0)) * f64::from_bits((1023 - u64::from(rank)) << 52)
}

fn raise(text: &mut Vec<u8>, register: usize, rank: u8) -> Option<u8> {
    let is_large = text.len() == LARGE_LENGTH;
    let entries = text[MARK.len()..].as_chunks_mut().0;
    if is_large {
        return raise_large(entries, register, rank);
    }
    match entries.binary_search_by_key(&register, |entry| split(*entry).0) {
        Ok(place) => {
            let before = split(entries[place]).1;
            if before < rank {
                entries[place] = new_entry(register, rank);
            }
            (before < rank).then_some(before)
        }
        Err(place) if entries.len() < SMALL_LIMIT => {
            let start = MARK.len() + place * size_of::<Entry>();
            text.splice(start..start, new_entry(register, rank));
            Some(0)
        }
        Err(_) => {
            let mut large = merge_large(&[]);
            raise_all(&mut large, &[text]);
            raise(&mut large, register, rank);
            *text = without_empty(large);
            Some(0)
        }
    }
}

fn raise_large(entries: &mut [Entry], register: usize, rank: u8) -> Option<u8> {
    let entry = &mut entries[register / 4];
    let shift = register % 4 * RANK_BITS as usize;
    let ranks = to_number(*entry);
    let before = ranks >> shift & (RANKS as u32 - 1);
    let is_higher = before < u32::from(rank);
    if is_higher {
        *entry = to_entry(ranks ^ (before ^ u32::from(rank)) << shift);
    }
    is_higher.then_some(before as u8)
}

fn raise_each(text: &mut Vec<u8>, elements: &[Key], kept: &mut Option<Kept>) -> usize {
    let is_large = text.len() == LARGE_LENGTH;
    let mut kept = kept.as_mut();
    let check = kept.as_ref().filter(|_| !is_large);
    let check = check.map(|_| check_content(text));
    let mut raised = 0;
    for (register, rank) in elements.iter().map(|element| find_place(element)) {
        let kept = kept.as_deref_mut();
        let block = kept.as_ref().filter(|_| is_large);
        let block = block.map(|_| check_block(text, register));
        let before = raise(text, register, rank);
        raised += usize::from(before.is_some());
        if let Some((kept, before)) = kept.zip(before) {
            kept.change_sums(|sums| sums.raise(before, rank));
            if let Some(block) = block {
                kept.change_check(block, check_block(text, register));
            }
        }
    }
    if let Some((kept, check)) = kept.zip(check) {
        kept.change_check(check, check_content(text));
    }
    raised
}

fn raise_all(large: &mut [u8], texts: &[&[u8]]) {
    let raised = large[MARK.len()..].as_chunks_mut().0;
    for text in texts {
        for (register, rank) in entries(text).iter().map(|entry| split(*entry)) {
            raise_large(raised, register, rank);
        }
    }
}

fn spread(packed: u64) -> u64 {
    let halves = packed >> 24 & 0xff_ffff | (packed & 0xff_ffff) << 32;
    let pairs = halves & 0x0000_0fff_0000_0fff | (halves & 0x00ff_f000_00ff_f000) << 4;
    pairs & 0x003f_003f_003f_003f | (pairs & 0x0fc0_0fc0_0fc0_0fc0) << 2
}

fn merge(text: &[u8], highest: &mut [u8]) {
    if text.len() == LARGE_LENGTH {
        let blocks = text[MARK.len() - 2..].windows(PACKED_TOGETHER + 2);
        let groups = highest.as_chunks_mut::<TOGETHER>().0;
        for (block, group) in blocks.step_by(PACKED_TOGETHER).zip(groups) {
            let mut words = [0; TOGETHER / 8];
            for (word, bytes) in words.iter_mut().zip(block.array_windows().step_by(6)) {
                *word = u64::from_be_bytes(*bytes);
            }
            let mut ranks = [[0; 8]; TOGETHER / 8];
            for (bytes, word) in ranks.iter_mut().zip(words) {
                *bytes = spread(word).to_le_bytes();
            }
            for (rank, other) in group.iter_mut().zip(ranks.as_flattened()) {
                *rank = (*rank).max(*other);
            }
        }
    } else {
        for (register, rank) in entries(text).iter().map(|entry| split(*entry)) {
            highest[register] = highest[register].max(rank);
        }
    }
}

fn entries(text: &[u8]) -> &[Entry] {
    text[MARK.len()..].as_chunks().0
}

fn join(first: &[u32], second: &[Entry]) -> Vec<u32> {
    let mut joined = vec![0; first.len() + second.len()];
    let (mut left, mut right, mut length) = (0, 0, 0);
    while left < first.len() && right < second.len() {
        let (one, other) = (first[left], to_number(second[right]));
        let is_same = one >> RANK_BITS == other >> RANK_BITS;
        joined[length] = if is_same {
            one.max(other)
        } else {
            one.min(other)
        };
        left += usize::from(is_same | (one < other));
        right += usize::from(is_same | (other < one));
        length += 1;
    }
    joined.truncate(length);
    joined.extend(&first[left..]);
    joined.extend(second[right..].iter().map(|entry| to_number(*entry)));
    joined
}

fn join_all(texts: &[&[u8]]) -> Vec<u32> {
    let mut texts = texts.iter().map(|text| entries(text));
    let first = texts.next().unwrap_or_default();
    let first = first.iter().map(|entry| to_number(*entry)).collect();
    texts.fold(first, |joined: Vec<_>, entries| join(&joined, entries))
}

fn merge_texts(texts: &[&[u8]]) -> Merged {
    let total = texts.iter().map(|text| entries(text).len()).sum::<usize>();
    if total <= SMALL_LIMIT {
        return Merged::Few(join_all(texts));
    }
    let mut highest = vec![0; REGISTERS];
    for text in texts {
        merge(text, &mut highest);
    }
    Merged::All(highest)
}

fn pack_merged(texts: &[&[u8]]) -> Vec<u8> {
    let total = texts.iter().map(|text| entries(text).len()).sum::<usize>();
    if total <= SMALL_LIMIT {
        return pack_few(join_all(texts).into_iter());
    }
    let is_large = |text: &&[u8]| text.len() == LARGE_LENGTH;
    let (large, small): (Vec<_>, Vec<_>) = texts.iter().copied().partition(is_large);
    let mut merged = merge_large(&large);
    raise_all(&mut merged, &small);
    without_empty(merged)
}

fn pack_few(numbers: impl Iterator<Item = u32>) -> Vec<u8> {
    let mut text = MARK.to_vec();
    let filled = numbers.filter(|number| number % RANKS as u32 > 0);
    text.extend(filled.flat_map(to_entry));
    text
}

fn blocks(text: &[u8]) -> impl Iterator<Item = (&Block, &Block)> {
    let before = text[MARK.len() - 1..].as_chunks().0;
    before.iter().zip(text[MARK.len()..].as_chunks().0)
}

fn raise_block(outer: &mut Block, inner: &mut Block, before: &Block, same: &Block) {
    for place in 0..PACKED_TOGETHER {
        outer[place] = outer[place].max(same[place] & OUTER[place]);
        let rank = before[place] << 4 & INNER_FROM_BEFORE[place];
        let rank = rank | same[place] >> 4 & INNER_FROM_SAME[place];
        inner[place] = inner[place].max(rank);
    }
}

fn pack_block(outer: &Block, inner: &Block) -> Block {
    let mut next = [0; PACKED_TOGETHER];
    next[..PACKED_TOGETHER - 1].copy_from_slice(&inner[1..]);
    let mut block = [0; PACKED_TOGETHER];
    for place in 0..PACKED_TOGETHER {
        let moved = inner[place] << 4 & PACKED_FROM_SAME[place];
        block[place] = outer[place] | moved | next[place] >> 4 & PACKED_FROM_NEXT[place];
    }
    block
}

fn merge_block<'a>(
    mut outer: Block,
    mut inner: Block,
    sources: &mut [impl Iterator<Item = (&'a Block, &'a Block)>],
) -> Block {
    for (before, same) in sources.iter_mut().filter_map(Iterator::next) {
        raise_block(&mut outer, &mut inner, before, same);
    }
    pack_block(&outer, &inner)
}

fn merge_into(target: &mut [u8], texts: &[&[u8]]) {
    target[..MARK.len()].copy_from_slice(MARK);
    let is_large = |text: &&[u8]| text.len() == LARGE_LENGTH;
    let (large, small): (Vec<_>, Vec<_>) = texts.iter().copied().partition(is_large);
    raise_all(target, &small);
    if large.is_empty() {
        return;
    }
    let mut sources: Vec<_> = large.into_iter().map(blocks).collect();
    let mut before = [0; PACKED_TOGETHER];
    for block in target[MARK.len()..].as_chunks_mut::<PACKED_TOGETHER>().0 {
        before[1..].copy_from_slice(&block[..PACKED_TOGETHER - 1]);
        let (mut outer, mut inner) = ([0; PACKED_TOGETHER], [0; PACKED_TOGETHER]);
        raise_block(&mut outer, &mut inner, &before, block);
        *block = merge_block(outer, inner, &mut sources);
    }
}

fn merge_large(texts: &[&[u8]]) -> Vec<u8> {
    let mut merged = texts
        .first()
        .map_or_else(|| vec![0; LARGE_LENGTH], |text| text.to_vec());
    merged[..MARK.len()].copy_from_slice(MARK);
    if texts.len() > 1 {
        let mut sources: Vec<_> = texts.iter().map(|text| blocks(text)).collect();
        for block in merged[MARK.len()..].as_chunks_mut().0 {
            *block = merge_block([0; PACKED_TOGETHER], [0; PACKED_TOGETHER], &mut sources);
        }
    }
    merged
}

fn count_filled(before: &Block, same: &Block) -> usize {
    let (mut outer, mut inner) = ([0; PACKED_TOGETHER], [0; PACKED_TOGETHER]);
    raise_block(&mut outer, &mut inner, before, same);
    let ranks = outer.iter().zip(&inner);
    let filled = ranks.map(|(outer, inner)| u8::from(*outer > 0) + u8::from(*inner > 0));
    usize::from(filled.sum::<u8>())
}

fn has_many_filled(large: &[u8]) -> bool {
    let mut filled = 0;
    blocks(large).any(|(before, same)| {
        filled += count_filled(before, same);
        filled > SMALL_LIMIT
    })
}

fn without_empty(large: Vec<u8>) -> Vec<u8> {
    if has_many_filled(&large) {
        return large;
    }
    let mut highest = vec![0; REGISTERS];
    merge(&large, &mut highest);
    let ranks = highest.iter().enumerate();
    pack_few(ranks.map(|(register, rank)| (register as u32) << RANK_BITS | u32::from(*rank)))
}

fn add_up_merged(merged: &Merged) -> Sums {
    match merged {
        Merged::Few(numbers) => add_up_few(numbers),
        Merged::All(highest) => add_up(highest),
    }
}

fn add_up_few(numbers: &[u32]) -> Sums {
    let ranks = numbers.iter().map(|number| number % RANKS as u32);
    if ranks.clone().any(|rank| rank > EXACT_RANK) {
        let mut highest = vec![0; REGISTERS];
        for (number, rank) in numbers.iter().zip(ranks) {
            highest[(number >> RANK_BITS) as usize] = rank as u8;
        }
        return add_up(&highest);
    }
    let filled = ranks.clone().map(|rank| u32::from(rank > 0)).sum::<u32>();
    let sum = ranks.map(|rank| u32::from(rank > 0) << (EXACT_RANK - rank));
    Sums {
        filled: f64::from(sum.sum::<u32>()) / f64::from(1 << EXACT_RANK),
        empty: REGISTERS as u32 - filled,
        is_exact: true,
        is_counted: true,
    }
}

fn add_up(highest: &[u8]) -> Sums {
    let mut sums = [0.0_f32; 16];
    for group in highest.as_chunks::<16>().0 {
        for (sum, rank) in sums.iter_mut().zip(group) {
            *sum += f32::from_bits((127 - u32::from(*rank)) << 23);
        }
    }
    let empty = highest
        .iter()
        .map(|rank| u32::from(*rank == 0))
        .sum::<u32>();
    let most = highest.iter().fold(0, |most, rank| (*rank).max(most));
    Sums {
        filled: sums.iter().map(|sum| f64::from(*sum)).sum::<f64>() - f64::from(empty),
        empty,
        is_exact: u32::from(most) <= EXACT_RANK,
        is_counted: true,
    }
}

fn weigh_empty(share: f64) -> f64 {
    let (mut power, mut factor, mut sum, mut before) = (share, 1.0, share, -1.0);
    while sum != before {
        before = sum;
        power *= power;
        sum += power * factor;
        factor *= 2.0;
    }
    sum
}

fn add_own(bytes: &mut Vec<u8>, elements: &[Key]) -> Outcome<usize> {
    let length = check(bytes)?.len();
    let mut kept = Kept::read(bytes);
    let tail = bytes.split_off(length);
    let raised = raise_each(bytes, elements, &mut kept);
    if raised == 0 {
        bytes.extend(tail);
    } else if let Some(kept) = kept.filter(|kept| kept.sums.is_exact) {
        kept.write(bytes);
    } else {
        bytes[..MARK.len()].copy_from_slice(MARK);
    }
    Ok(raised)
}

fn add(key: &mut Key, elements: &[Key], held: &mut Locks) -> Option<Outcome<bool>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let is_new = shard.get(hash, key).is_none();
    let mut replaced = None;
    if is_new {
        replaced = shard.insert(hash, key.clone(), Value::Text(shared::NEW.into()), NEVER);
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let Some(text) = item.text_mut() else {
        return Some(Err(WRONG_TYPE));
    };
    let is_shared = shared::is_shared(text);
    let mut raised = Ok(0);
    item.change_text(|bytes| {
        raised = if is_shared {
            shared::add(bytes, elements)
        } else {
            add_own(bytes, elements)
        };
    });
    let raised = match raised {
        Ok(raised) => raised,
        Err(error) => return Some(Err(error)),
    };
    change_stored(memory, item.memory());
    if raised > 0 {
        shard.mark_changes(key, raised);
    }
    drop(shard);
    drop(replaced);
    Some(Ok(is_new || raised > 0))
}

fn check_all<'a>(hashes: &[u64], keys: &[Key], held: &'a Locks) -> Outcome<Vec<&'a [u8]>> {
    let mut texts = Vec::with_capacity(keys.len());
    for (hashes, keys) in in_groups(hashes, keys) {
        let items = held.fetch(hashes);
        items.iter().flatten().for_each(|item| item.touch_value());
        for (hash, key) in hashes.iter().zip(keys) {
            let item = counts::found(held[&find_shard(*hash)].get(*hash, key));
            match item.map(Item::value) {
                Some(View::Text(text)) => texts.push(check(text)?),
                Some(View::Group(_)) => return Err(WRONG_TYPE),
                None => {}
            }
        }
    }
    Ok(texts)
}

fn count_all(texts: &[&[u8]]) -> Outcome<i64> {
    Ok(if shared::are_shared(texts)? {
        shared::estimate(&shared::unpack(texts))
    } else {
        add_up_merged(&merge_texts(texts)).estimate()
    })
}

fn store(key: &mut Key, merged: &[u8], held: &mut Locks) -> Option<Option<Item>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let expiry = shard.get(hash, key).map(|item| item.expiry());
    if let Some(found) = expiry.and_then(|_| shard.find(hash, key))
        && let Some(text) = shard.rows.items[found].text_mut()
        && text.len() == merged.len()
    {
        text.copy_from_slice(merged);
        shard.mark_changed(key);
        return Some(None);
    }
    let text = Value::Text(merged.into());
    Some(shard.insert(hash, mem::take(key), text, expiry.unwrap_or(NEVER)))
}

fn is_full(text: &[u8]) -> bool {
    text.len() == LARGE_LENGTH && has_many_filled(text)
}

fn take_if(
    is_right: fn(&[u8]) -> bool,
    hash: u64,
    key: &[u8],
    held: &mut Locks,
) -> Option<Vec<u8>> {
    let mut shard = lock_shard(hash, held)?;
    shard.get(hash, key)?;
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let text = item.text_mut()?;
    is_right(text).then_some(())?;
    let mut taken = Vec::new();
    item.change_text(|text| taken = mem::take(text));
    Some(taken)
}

fn find_texts<'a>(hashes: &[u64], keys: &[Key], held: &'a Locks) -> Vec<&'a [u8]> {
    let mut texts = Vec::with_capacity(keys.len());
    for (hash, key) in hashes.iter().zip(keys) {
        let item = held[&find_shard(*hash)].get(*hash, key);
        if let Some(View::Text(text)) = item.map(Item::value) {
            texts.push(without_count(text));
        }
    }
    texts
}

fn merge_in_place(hashes: &[u64], keys: &[Key], held: &mut Locks) -> Option<()> {
    let (hash, key) = (hashes[0], &keys[0]);
    let mut target = take_if(is_full, hash, key, held)?;
    let mut texts = find_texts(hashes, keys, held);
    texts.retain(|text| !text.is_empty());
    merge_into(&mut target, &texts);
    let mut shard = lock_shard(hash, held)?;
    let found = shard.find(hash, key)?;
    shard.rows.items[found].change_text(|text| *text = target);
    shard.mark_changed(key);
    Some(())
}

fn merge_shared_in_place(hashes: &[u64], keys: &[Key], held: &mut Locks) -> Option<()> {
    let (hash, key) = (hashes[0], &keys[0]);
    let mut target = take_if(shared::is_dense, hash, key, held)?;
    shared::merge_into(&mut target, &find_texts(hashes, keys, held));
    let mut shard = lock_shard(hash, held)?;
    let found = shard.find(hash, key)?;
    shard.rows.items[found].change_text(|text| *text = target);
    shard.mark_changed(key);
    Some(())
}

fn merge_shared(hashes: &[u64], keys: &mut [Key], held: &mut Locks) -> Option<Option<Item>> {
    if merge_shared_in_place(hashes, keys, held).is_some() {
        return Some(None);
    }
    let texts = find_texts(hashes, keys, held);
    let target = held[&find_shard(hashes[0])].get(hashes[0], &keys[0]);
    let target = target.and_then(|item| match item.value() {
        View::Text(text) if shared::is_shared(text) => Some(text),
        _ => None,
    });
    let mut merged = target.unwrap_or(shared::NEW).to_vec();
    shared::merge(&mut merged, &texts);
    store(&mut keys[0], &merged, held)
}

fn merge_keys(hashes: &[u64], keys: &mut [Key], held: &mut Locks) -> Option<Outcome<Option<Item>>> {
    match check_all(hashes, keys, held).and_then(|texts| shared::are_shared(&texts)) {
        Err(error) => return Some(Err(error)),
        Ok(true) => return merge_shared(hashes, keys, held).map(Ok),
        Ok(false) => {}
    }
    if merge_in_place(hashes, keys, held).is_some() {
        return Some(Ok(None));
    }
    let texts = find_texts(hashes, keys, held);
    let merged = pack_merged(&texts);
    store(&mut keys[0], &merged, held).map(Ok)
}

fn count(key: &[u8], held: &mut Locks) -> Option<Outcome<i64>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    if counts::found(shard.get(hash, key)).is_none() {
        return Some(Ok(0));
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let Some(text) = item.text_mut() else {
        return Some(Err(WRONG_TYPE));
    };
    if shared::is_shared(text) {
        let counted = shared::count(text);
        if let Ok((_, true)) = counted {
            shard.mark_changed(key);
        }
        return Some(counted.map(|(count, _)| count));
    }
    if let Some(count) = kept_count(text) {
        if mark_counted(text) {
            shard.mark_changed(key);
        }
        return Some(Ok(count));
    }
    let sums = match check(text) {
        Ok(checked) => add_up_merged(&merge_texts(&[checked])),
        Err(error) => return Some(Err(error)),
    };
    let count = sums.estimate();
    item.change_text(|bytes| keep_count(bytes, sums));
    change_stored(memory, item.memory());
    shard.mark_changed(key);
    Some(Ok(count))
}

const MISSING_KEY: &str = "-ERR The specified key does not exist\r\n";

fn show_registers(text: &[u8]) -> String {
    let ranks = shared::unpack(&[text]);
    let shown = ranks.iter().map(|rank| format!(":{rank}\r\n"));
    format!("*{REGISTERS}\r\n{}", shown.collect::<String>())
}

/// Answers PFDEBUG. Values in the form of older versions have none of the forms it knows.
pub fn debug(word: &[u8], key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let name = word.to_ascii_uppercase();
    if name == b"SIMD" {
        // What is fast here does not depend on a switch, so it is never on.
        if ![&b"ON"[..], b"OFF"].contains(&&*key.to_ascii_uppercase()) {
            replies.extend(b"-ERR Argument must be ON or OFF\r\n");
        }
        replies.extend(b"+disabled\r\n");
        return Some(());
    }
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    if shard.get(hash, key).is_none() {
        replies.extend(MISSING_KEY.as_bytes());
        return Some(());
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let Some(text) = item.text_mut() else {
        replies.extend(WRONG_TYPE.as_bytes());
        return Some(());
    };
    let form = if shared::is_shared(text) {
        shared::name_form(text)
    } else {
        Err(NOT_VALID)
    };
    let mut is_changed = false;
    let reply = match (form, &*name) {
        (Err(error), _) => Err(error),
        (Ok(form), b"ENCODING") => Ok(format!("+{form}\r\n")),
        (_, b"DECODE") => {
            shared::list_runs(text).map(|runs| format!("${}\r\n{runs}\r\n", runs.len()))
        }
        (_, b"GETREG" | b"TODENSE") => {
            let mut changed = Ok(false);
            item.change_text(|text| changed = shared::become_dense(text));
            is_changed = changed == Ok(true);
            let text = item.text_mut()?;
            changed.map(|changed| match &*name {
                b"GETREG" => show_registers(text),
                _ => format!(":{}\r\n", i32::from(changed)),
            })
        }
        _ => {
            replies.extend(b"-ERR Unknown PFDEBUG subcommand '");
            replies.extend(word);
            replies.extend(b"'\r\n");
            return Some(());
        }
    };
    change_stored(memory, item.memory());
    if is_changed {
        shard.mark_changed(key);
    }
    match reply {
        Ok(reply) => replies.extend(reply.as_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn test(replies: &mut Vec<u8>) {
    replies.extend(shared::test().err().unwrap_or("+OK\r\n").as_bytes());
}

pub fn run(name: &[u8], keys: &mut [Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let result = if let (b"PFADD", [key, elements @ ..]) = (name, &mut *keys) {
        add(key, elements, held)?.map(|is_changed| format!(":{}\r\n", i32::from(is_changed)))
    } else if let (b"PFCOUNT", [key]) = (name, &*keys) {
        count(key, held)?.map(|count| format!(":{count}\r\n"))
    } else if name == b"PFMERGE" {
        let hashes = lock_all(keys.iter(), held)?;
        let merged = merge_keys(&hashes, keys, held)?;
        held.let_go();
        merged.map(|_| "+OK\r\n".to_string())
    } else {
        let hashes = lock_all(keys.iter(), held)?;
        let merged = check_all(&hashes, keys, held).and_then(|texts| count_all(&texts));
        held.let_go();
        merged.map(|count| format!(":{count}\r\n"))
    };
    match result {
        Ok(reply) => replies.extend(reply.as_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
