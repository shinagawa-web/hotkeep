use std::iter;
use std::ops::Range;

use crate::hyperloglog::{DAMAGED, EXACT_RANK, NOT_VALID, REGISTER_BITS, REGISTERS, Sums};
use crate::measures::{SETTINGS, SPARSE_BYTES};
use crate::{Key, Outcome, random};

const MARK: &[u8] = b"HYLL";
pub const NEW: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80\x7f\xff";
const KIND: usize = MARK.len();
const DENSE: u8 = 0;
const SPARSE: u8 = 1;
const COUNT: usize = 8;
const HEADER: usize = COUNT + size_of::<u64>();
const NOT_COUNTED: u64 = 1 << 63;
const OLD_COUNT: u8 = 1 << 7;
const DENSE_LENGTH: usize = HEADER + REGISTERS / 4 * 3;
const SPARSE_RANKS: u8 = 32;
const SHORT_ZEROS: usize = 64;
const FILLED: u8 = 1 << 7;
const MOST_FILLED: u8 = 4;
const JOINED_RUNS: usize = 5;
const MARKS: usize = 64;
const STEP: usize = REGISTERS / MARKS;
const RANK_BITS: usize = 6;
const HASH_BITS: u32 = u64::BITS - REGISTER_BITS;
const HASH_START: u64 = 0xadc8_3b19;
const HASH_FACTOR: u64 = 0xc6a4_a793_5bd1_e995;
const HASH_SHIFT: u32 = 47;
const TOGETHER: usize = 64;
const PACKED_TOGETHER: usize = TOGETHER / 4 * 3;
const OUTER: &[u8] = [[0x3f, 0, 0xfc]; PACKED_TOGETHER / 3].as_flattened();
const INNER_FROM_BEFORE: &[u8] = [[0, 0x0c, 0x0f]; PACKED_TOGETHER / 3].as_flattened();
const INNER_FROM_SAME: &[u8] = [[0, 0xf0, 0x30]; PACKED_TOGETHER / 3].as_flattened();
const PACKED_FROM_SAME: &[u8] = [[0, 0x0f, 0x03]; PACKED_TOGETHER / 3].as_flattened();
const PACKED_FROM_NEXT: &[u8] = [[0xc0, 0xf0, 0]; PACKED_TOGETHER / 3].as_flattened();
const WORD: usize = 6;
const SPARSE_TESTED: usize = 100;
const MOST_TESTED: usize = 1_000_000;
const ERROR: f64 = 1.04 / 128.0;
const BAD_REGISTER: &str = "-ERR TESTFAILED a register has another value\r\n";
const BAD_FORM: &str = "-ERR TESTFAILED sparse encoding not used\r\n";
const BAD_MATCH: &str = "-ERR TESTFAILED dense/sparse disagree\r\n";
const BAD_COUNT: &str = "-ERR TESTFAILED Too big error\r\n";

type Block = [u8; PACKED_TOGETHER];

#[derive(Clone, Copy)]
struct Place {
    offset: usize,
    register: usize,
}

const FIRST: Place = Place {
    offset: HEADER,
    register: 0,
};

fn sparse_limit() -> usize {
    SETTINGS[SPARSE_BYTES].get() as usize
}

/// Where to start to look for a register, so that the run before the one that is found is known.
enum Marks {
    /// The run before the last one, for registers that come in their order.
    Last(Place),
    /// For each step of registers a run that lies before the run of its first one.
    Steps(Box<[Place; MARKS]>),
}

impl Marks {
    fn find(&mut self, text: &[u8], register: usize) -> Option<(Place, Place, Place, u8)> {
        match self {
            Marks::Last(last) => {
                let mut found = find_run(text, *last, register)?;
                if found.0.offset == found.1.offset {
                    found = find_run(text, FIRST, register)?;
                }
                *last = found.0;
                Some(found)
            }
            Marks::Steps(marks) => {
                let mark = &mut marks[register / STEP];
                (*mark, ..) = find_run(text, *mark, register / STEP * STEP)?;
                find_run(text, *mark, register)
            }
        }
    }

    /// Takes in that the runs between the two places have changed, the second as it is now.
    fn change(&mut self, start: usize, end: usize, length_before: usize, length: usize) {
        let Marks::Steps(marks) = self else {
            return;
        };
        let kept = marks.iter().filter(|mark| mark.offset < start);
        let last = kept.max_by_key(|mark| mark.offset).copied();
        let last = last.unwrap_or(FIRST);
        for mark in marks.iter_mut().filter(|mark| mark.offset >= start) {
            let moved = mark.offset + length - length_before;
            if moved >= end {
                mark.offset = moved;
            } else {
                *mark = last;
            }
        }
    }
}

pub fn is_shared(text: &[u8]) -> bool {
    text.starts_with(MARK)
}

fn check_header(text: &[u8]) -> Outcome<()> {
    let is_dense = text.len() == DENSE_LENGTH && text[KIND] == DENSE;
    let is_valid = is_dense || text.len() >= HEADER && text[KIND] == SPARSE;
    is_valid.then_some(()).ok_or(NOT_VALID)
}

pub fn is_dense(text: &[u8]) -> bool {
    is_shared(text) && text[KIND] == DENSE
}

pub fn are_shared(texts: &[&[u8]]) -> Outcome<bool> {
    let filled = texts.iter().copied().filter(|text| text.len() > MARK.len());
    let (shared, own): (Vec<_>, Vec<_>) = filled.partition(|text| is_shared(text));
    let is_mixed = !shared.is_empty() && !own.is_empty();
    (!is_mixed).then_some(own.is_empty()).ok_or(NOT_VALID)
}

pub fn check(text: &[u8]) -> Outcome<&[u8]> {
    check_header(text)?;
    let is_right =
        text[KIND] == DENSE || runs(text).map(|(length, _)| length).sum::<usize>() == REGISTERS;
    is_right.then_some(text).ok_or(DAMAGED)
}

fn split_run(bytes: &[u8]) -> Option<(usize, u8, &[u8])> {
    let (first, rest) = bytes.split_first()?;
    let low = usize::from(first & 0x3f);
    Some(match (first >> RANK_BITS, rest) {
        (0, _) => (low + 1, 0, rest),
        (1, [second, rest @ ..]) => ((low << 8 | usize::from(*second)) + 1, 0, rest),
        (1, []) => (REGISTERS + 1, 0, rest),
        _ => (low % 4 + 1, (first >> 2) % SPARSE_RANKS + 1, rest),
    })
}

fn runs(text: &[u8]) -> impl Iterator<Item = (usize, u8)> {
    let mut rest = &text[HEADER..];
    iter::from_fn(move || {
        let (length, rank, after) = split_run(rest)?;
        rest = after;
        Some((length, rank))
    })
}

fn filled_runs(text: &[u8]) -> impl Iterator<Item = (Range<usize>, u8)> {
    let places = runs(text).scan(0, |end, (length, rank)| {
        *end += length;
        Some((*end - length..*end, rank))
    });
    places.filter(|(_, rank)| *rank > 0)
}

fn to_word([first, second, third, fourth, fifth, sixth]: [u8; WORD]) -> u64 {
    u64::from_le_bytes([first, second, third, fourth, fifth, sixth, 0, 0])
}

fn spread(packed: u64) -> u64 {
    let halves = packed & 0xff_ffff | (packed & 0xffff_ff00_0000) << 8;
    let pairs = halves & 0x0000_0fff_0000_0fff | (halves & 0x00ff_f000_00ff_f000) << 4;
    pairs & 0x003f_003f_003f_003f | (pairs & 0x0fc0_0fc0_0fc0_0fc0) << 2
}

fn split_block(block: &Block) -> [u8; TOGETHER] {
    let mut words = [0; TOGETHER / 8];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks().0) {
        *word = to_word(*bytes);
    }
    let mut ranks = [0; TOGETHER];
    for (ranks, word) in ranks.as_chunks_mut().0.iter_mut().zip(words) {
        *ranks = spread(word).to_le_bytes();
    }
    ranks
}

fn split_dense(text: &[u8]) -> Vec<u8> {
    let mut ranks = vec![0; REGISTERS];
    let groups = ranks.as_chunks_mut().0;
    for (group, block) in groups.iter_mut().zip(text[HEADER..].as_chunks().0) {
        *group = split_block(block);
    }
    ranks
}

fn split_kinds<'a>(texts: &[&'a [u8]]) -> (Vec<&'a [u8]>, Vec<&'a [u8]>) {
    let shared = texts.iter().copied().filter(|text| is_shared(text));
    shared.partition(|text| is_dense(text))
}

fn split_highest(dense: &[&[u8]]) -> Vec<u8> {
    match dense {
        [] => vec![0; REGISTERS],
        [text] => split_dense(text),
        [first, rest @ ..] => {
            let mut joined = first.to_vec();
            raise_blocks(&mut joined, rest);
            split_dense(&joined)
        }
    }
}

pub fn unpack(texts: &[&[u8]]) -> Vec<u8> {
    let (dense, sparse) = split_kinds(texts);
    let mut highest = split_highest(&dense);
    for (places, rank) in sparse.into_iter().flat_map(filled_runs) {
        for before in &mut highest[places] {
            *before = (*before).max(rank);
        }
    }
    highest
}

fn split_group([first, second, third]: [u8; 3]) -> [u8; 4] {
    let group = u32::from_le_bytes([first, second, third, 0]);
    [0, 1, 2, 3].map(|place| (group >> (place * RANK_BITS)) as u8 & 0x3f)
}

fn join_group(ranks: &[u8; 4]) -> [u8; 3] {
    let [first, second, third, fourth] = ranks.map(u32::from);
    let group = first | second << 6 | third << 12 | fourth << 18;
    let [first, second, third, _] = group.to_le_bytes();
    [first, second, third]
}

fn write_run(text: &mut Vec<u8>, length: usize, rank: u8) {
    if rank > 0 {
        text.extend(iter::repeat_n(0x83 | (rank - 1) << 2, length / 4));
        let rest = (length % 4) as u8;
        text.extend((rest > 0).then(|| 0x80 | (rank - 1) << 2 | (rest - 1)));
    } else if length > SHORT_ZEROS {
        text.extend((0x4000 | (length - 1) as u16).to_be_bytes());
    } else {
        text.push((length - 1) as u8);
    }
}

fn start(kind: u8) -> Vec<u8> {
    let mut text = [MARK, &[kind, 0, 0, 0]].concat();
    text.extend(NOT_COUNTED.to_le_bytes());
    text
}

pub fn pack(ranks: &[u8]) -> Vec<u8> {
    let mut text = start(SPARSE);
    let limit = sparse_limit();
    for run in ranks.chunk_by(|one, other| one == other) {
        write_run(&mut text, run.len(), run[0]);
        if text.len() > limit || run[0] > SPARSE_RANKS {
            let mut text = start(DENSE);
            write_dense(&mut text, ranks);
            return text;
        }
    }
    text
}

fn make_dense(text: &mut Vec<u8>) {
    let ranks = unpack(&[text]);
    text[KIND] = DENSE;
    write_dense(text, &ranks);
}

fn write_dense(text: &mut Vec<u8>, ranks: &[u8]) {
    text.resize(DENSE_LENGTH, 0);
    let groups = text[HEADER..].as_chunks_mut().0;
    for (group, ranks) in groups.iter_mut().zip(ranks.as_chunks().0) {
        *group = join_group(ranks);
    }
}

fn find_run(text: &[u8], from: Place, register: usize) -> Option<(Place, Place, Place, u8)> {
    let (mut before, mut place) = (from, from);
    loop {
        let (length, rank, rest) = split_run(&text[place.offset..])?;
        let next = Place {
            offset: text.len() - rest.len(),
            register: place.register + length,
        };
        if register < next.register {
            return Some((before, place, next, rank));
        }
        (before, place) = (place, next);
    }
}

fn split_at(register: usize, rank: u8, from: usize, to: usize, before: u8) -> Vec<u8> {
    let runs = [
        (register - from, before),
        (1, rank),
        (to - register - 1, before),
    ];
    let mut text = Vec::with_capacity(JOINED_RUNS);
    for (length, rank) in runs.into_iter().filter(|(length, _)| *length > 0) {
        write_run(&mut text, length, rank);
    }
    text
}

/// Gives the place up to which runs may have changed.
fn join_runs(text: &mut Vec<u8>, mut offset: usize) -> usize {
    for _ in 0..JOINED_RUNS {
        match text[offset..] {
            [first, second, ..]
                if first >= FILLED
                    && first >> 2 == second >> 2
                    && first % 4 + second % 4 + 2 <= MOST_FILLED =>
            {
                text[offset] = first + second % 4 + 1;
                text.remove(offset + 1);
            }
            [first, ..] => offset += 1 + usize::from(first >> RANK_BITS == 1),
            [] => {}
        }
    }
    (offset + 2).min(text.len())
}

fn raise_sparse(text: &mut Vec<u8>, marks: &mut Marks, register: usize, rank: u8) -> Option<bool> {
    let (before, place, next, old) = marks.find(text, register)?;
    if old >= rank {
        return Some(false);
    }
    let runs = split_at(register, rank, place.register, next.register, old);
    let length = text.len() - (next.offset - place.offset) + runs.len();
    if rank > SPARSE_RANKS || length > sparse_limit().max(text.len()) {
        return None;
    }
    let length_before = text.len();
    text.splice(place.offset..next.offset, runs);
    let end = join_runs(text, before.offset);
    marks.change(before.offset, end, length_before, text.len());
    Some(true)
}

fn raise(text: &mut Vec<u8>, marks: &mut Marks, register: usize, rank: u8) -> bool {
    if text[KIND] == SPARSE {
        if let Some(is_higher) = raise_sparse(text, marks, register, rank) {
            return is_higher;
        }
        make_dense(text);
    }
    raise_dense(text, register, rank)
}

fn hash(element: &[u8]) -> u64 {
    let (words, rest) = element.as_chunks();
    let length = (element.len() as u64).wrapping_mul(HASH_FACTOR);
    let mut hash = words.iter().fold(HASH_START ^ length, |hash, word| {
        let word = u64::from_le_bytes(*word).wrapping_mul(HASH_FACTOR);
        let word = (word ^ word >> HASH_SHIFT).wrapping_mul(HASH_FACTOR);
        (hash ^ word).wrapping_mul(HASH_FACTOR)
    });
    if !rest.is_empty() {
        let mut last = [0; size_of::<u64>()];
        last[..rest.len()].copy_from_slice(rest);
        hash = (hash ^ u64::from_le_bytes(last)).wrapping_mul(HASH_FACTOR);
    }
    hash = (hash ^ hash >> HASH_SHIFT).wrapping_mul(HASH_FACTOR);
    hash ^ hash >> HASH_SHIFT
}

fn find_place(element: &[u8]) -> (usize, u8) {
    let hash = hash(element);
    let rest = hash >> REGISTER_BITS | 1 << HASH_BITS;
    (hash as usize % REGISTERS, rest.trailing_zeros() as u8 + 1)
}

fn raise_dense(text: &mut [u8], register: usize, rank: u8) -> bool {
    let group = &mut text[HEADER..].as_chunks_mut().0[register / 4];
    let mut ranks = split_group(*group);
    let is_higher = ranks[register % 4] < rank;
    if is_higher {
        ranks[register % 4] = rank;
        *group = join_group(&ranks);
    }
    is_higher
}

pub fn add(text: &mut Vec<u8>, elements: &[Key]) -> Outcome<usize> {
    check_header(text)?;
    if elements.is_empty() {
        return Ok(0);
    }
    check(text)?;
    let places = elements.iter().map(|element| find_place(element));
    let mut marks = match elements {
        [_] => Marks::Last(FIRST),
        _ => Marks::Steps(Box::new([FIRST; MARKS])),
    };
    let raised = places.filter(|(register, rank)| raise(text, &mut marks, *register, *rank));
    let raised = raised.count();
    text[HEADER - 1] |= u8::from(raised > 0) * OLD_COUNT;
    Ok(raised)
}

fn add_exactly(sums: &mut [f32; 16], ranks: &[u8; TOGETHER]) {
    for group in ranks.as_chunks::<16>().0 {
        for (sum, rank) in sums.iter_mut().zip(group) {
            *sum += f32::from_bits((127 - u32::from(*rank)) << 23);
        }
    }
}

fn add_high(sums: &mut [f64; 16], ranks: &[u8; TOGETHER]) {
    for group in ranks.as_chunks::<16>().0 {
        for (sum, rank) in sums.iter_mut().zip(group) {
            *sum += f64::from_bits((1023 - u64::from(*rank)) << 52);
        }
    }
}

pub fn estimate(ranks: &[u8]) -> i64 {
    let (mut sums, mut high, mut empty) = ([0.0; 16], [0.0; 16], 0);
    for group in ranks.as_chunks::<TOGETHER>().0 {
        let most = group.iter().fold(0, |most, rank| (*rank).max(most));
        if u32::from(most) <= EXACT_RANK {
            add_exactly(&mut sums, group);
        } else {
            add_high(&mut high, group);
        }
        empty += u32::from(group.iter().map(|rank| u8::from(*rank == 0)).sum::<u8>());
    }
    let sum = sums.map(f64::from).iter().chain(&high).sum::<f64>();
    Sums::new(sum - f64::from(empty), empty).estimate()
}

pub fn count(text: &mut [u8]) -> Outcome<(i64, bool)> {
    check_header(text)?;
    let kept = text[COUNT..HEADER].iter().rev();
    let kept = kept.fold(0, |kept, byte| kept << 8 | u64::from(*byte));
    if kept < NOT_COUNTED {
        return Ok((kept as i64, false));
    }
    let count = estimate(&unpack(&[check(text)?]));
    text[COUNT..HEADER].copy_from_slice(&count.to_le_bytes());
    Ok((count, true))
}

fn raise_block(outer: &mut Block, inner: &mut Block, before: &Block, same: &Block) {
    for place in 0..PACKED_TOGETHER {
        outer[place] = outer[place].max(same[place] & OUTER[place]);
        let rank = before[place] >> 4 & INNER_FROM_BEFORE[place];
        let rank = rank | same[place] << 4 & INNER_FROM_SAME[place];
        inner[place] = inner[place].max(rank);
    }
}

fn pack_block(outer: &Block, inner: &Block) -> Block {
    let mut next = [0; PACKED_TOGETHER];
    next[..PACKED_TOGETHER - 1].copy_from_slice(&inner[1..]);
    let mut block = [0; PACKED_TOGETHER];
    for place in 0..PACKED_TOGETHER {
        let moved = inner[place] >> 4 & PACKED_FROM_SAME[place];
        block[place] = outer[place] | moved | next[place] << 4 & PACKED_FROM_NEXT[place];
    }
    block
}

fn blocks(text: &[u8]) -> impl Iterator<Item = (&Block, &Block)> {
    let before = text[HEADER - 1..].as_chunks().0;
    before.iter().zip(text[HEADER..].as_chunks().0)
}

fn raise_blocks(target: &mut [u8], texts: &[&[u8]]) {
    let mut sources: Vec<_> = texts.iter().map(|text| blocks(text)).collect();
    let mut before = [0; PACKED_TOGETHER];
    for block in target[HEADER..].as_chunks_mut::<PACKED_TOGETHER>().0 {
        before[1..].copy_from_slice(&block[..PACKED_TOGETHER - 1]);
        let (mut outer, mut inner) = ([0; PACKED_TOGETHER], [0; PACKED_TOGETHER]);
        raise_block(&mut outer, &mut inner, &before, block);
        for (before, same) in sources.iter_mut().filter_map(Iterator::next) {
            raise_block(&mut outer, &mut inner, before, same);
        }
        *block = pack_block(&outer, &inner);
    }
}

pub fn merge_into(target: &mut [u8], texts: &[&[u8]]) {
    target[HEADER - 1] |= OLD_COUNT;
    let (dense, sparse) = split_kinds(texts);
    raise_blocks(target, &dense);
    for (places, rank) in sparse.into_iter().flat_map(filled_runs) {
        for register in places {
            raise_dense(target, register, rank);
        }
    }
}

pub fn merge(target: &mut Vec<u8>, texts: &[&[u8]]) {
    let (dense, sparse) = split_kinds(texts);
    if !dense.is_empty() {
        make_dense(target);
        return merge_into(target, texts);
    }
    target[HEADER - 1] |= OLD_COUNT;
    let mut marks = Marks::Last(FIRST);
    for (register, rank) in unpack(&sparse).into_iter().enumerate() {
        if rank > 0 {
            raise(target, &mut marks, register, rank);
        }
    }
}

pub fn name_form(text: &[u8]) -> Outcome<&'static str> {
    check_header(text)?;
    Ok(["dense", "sparse"][usize::from(text[KIND])])
}

pub fn become_dense(text: &mut Vec<u8>) -> Outcome<bool> {
    let is_sparse = check(text)?[KIND] == SPARSE;
    if is_sparse {
        make_dense(text);
    }
    Ok(is_sparse)
}

/// The runs in the words of Valkey: `z` and `Z` for empty registers in one and two bytes, `v` for
/// a value and how many registers have it.
pub fn list_runs(text: &[u8]) -> Outcome<String> {
    check_header(text)?;
    if text[KIND] == DENSE {
        return Err("-ERR HLL encoding is not sparse\r\n");
    }
    let mut shown = Vec::new();
    let mut rest = &text[HEADER..];
    while let Some((length, rank, after)) = split_run(rest) {
        let is_long = rest[0] >> RANK_BITS == 1;
        if is_long && rest.len() == 1 {
            return Err(DAMAGED);
        }
        shown.push(match (rank, is_long) {
            (0, false) => format!("z:{length}"),
            (0, true) => format!("Z:{length}"),
            _ => format!("v:{rank},{length}"),
        });
        rest = after;
    }
    Ok(shown.join(" "))
}

fn test_registers() -> Outcome<()> {
    let mut ranks = [0; REGISTERS];
    for rank in &mut ranks {
        *rank = random() as u8 % (1 << RANK_BITS);
    }
    let mut text = start(DENSE);
    write_dense(&mut text, &ranks);
    (split_dense(&text) == ranks)
        .then_some(())
        .ok_or(BAD_REGISTER)
}

/// Adds elements to both forms, which must count the same and about right.
pub fn test() -> Outcome<()> {
    test_registers()?;
    let (mut sparse, mut dense) = (NEW.to_vec(), NEW.to_vec());
    make_dense(&mut dense);
    let seed = random() as u64;
    let mut marks = Marks::Steps(Box::new([FIRST; MARKS]));
    let mut next = 1;
    for number in 1..=MOST_TESTED {
        let (register, rank) = find_place(&(seed ^ number as u64).to_le_bytes());
        raise(&mut sparse, &mut marks, register, rank);
        raise_dense(&mut dense, register, rank);
        if number < next {
            continue;
        }
        next *= 10;
        let is_short = number <= SPARSE_TESTED && number < sparse_limit() / 8;
        let is_right = !is_short || sparse[KIND] == SPARSE;
        is_right.then_some(()).ok_or(BAD_FORM)?;
        let [one, other] = [&sparse, &dense].map(|text| estimate(&unpack(&[text])));
        (one == other).then_some(()).ok_or(BAD_MATCH)?;
        let most = (ERROR * 6.0 * number as f64).ceil() as u64;
        let is_near = one.abs_diff(number as i64) <= most;
        is_near.then_some(()).ok_or(BAD_COUNT)?;
    }
    Ok(())
}
