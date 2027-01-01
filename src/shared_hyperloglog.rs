use std::iter;

use crate::hyperloglog::{DAMAGED, NOT_VALID, REGISTER_BITS, REGISTERS, Sums, weigh_rank};
use crate::{Key, Outcome};

const MARK: &[u8] = b"HYLL";
const KIND: usize = MARK.len();
const DENSE: u8 = 0;
const SPARSE: u8 = 1;
const COUNT: usize = 8;
const HEADER: usize = COUNT + size_of::<u64>();
const NOT_COUNTED: u64 = 1 << 63;
const DENSE_LENGTH: usize = HEADER + REGISTERS / 4 * 3;
const SPARSE_LIMIT: usize = 3000;
const SPARSE_RANKS: u8 = 32;
const SHORT_ZEROS: usize = 64;
const RANK_BITS: usize = 6;
const HASH_BITS: u32 = u64::BITS - REGISTER_BITS;
const HASH_START: u64 = 0xadc8_3b19;
const HASH_FACTOR: u64 = 0xc6a4_a793_5bd1_e995;
const HASH_SHIFT: u32 = 47;

pub fn is_shared(text: &[u8]) -> bool {
    text.starts_with(MARK)
}

fn check_header(text: &[u8]) -> Outcome<()> {
    let is_dense = text.len() == DENSE_LENGTH && text[KIND] == DENSE;
    let is_valid = is_dense || text.len() >= HEADER && text[KIND] == SPARSE;
    is_valid.then_some(()).ok_or(NOT_VALID)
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

fn unpack(text: &[u8]) -> Vec<u8> {
    if text[KIND] == SPARSE {
        let mut ranks = Vec::with_capacity(REGISTERS);
        runs(text).for_each(|(length, rank)| ranks.resize(ranks.len() + length, rank));
        return ranks;
    }
    let mut ranks = vec![0; REGISTERS];
    let groups = text[HEADER..].as_chunks().0;
    for (ranks, group) in ranks.as_chunks_mut().0.iter_mut().zip(groups) {
        *ranks = split_group(*group);
    }
    ranks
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

fn start(kind: u8) -> Vec<u8> {
    let mut text = [MARK, &[kind, 0, 0, 0]].concat();
    text.extend(NOT_COUNTED.to_le_bytes());
    text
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

pub fn pack(ranks: &[u8]) -> Vec<u8> {
    let mut text = start(SPARSE);
    for run in ranks.chunk_by(|one, other| one == other) {
        write_run(&mut text, run.len(), run[0]);
        if text.len() > SPARSE_LIMIT || run[0] > SPARSE_RANKS {
            return pack_dense(ranks);
        }
    }
    text
}

fn pack_dense(ranks: &[u8]) -> Vec<u8> {
    let mut text = start(DENSE);
    text.resize(DENSE_LENGTH, 0);
    let groups = text[HEADER..].as_chunks_mut().0;
    for (group, ranks) in groups.iter_mut().zip(ranks.as_chunks().0) {
        *group = join_group(ranks);
    }
    text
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

fn raise(ranks: &mut [u8], register: usize, rank: u8) -> bool {
    let is_higher = ranks[register] < rank;
    ranks[register] = ranks[register].max(rank);
    is_higher
}

pub fn add(text: &mut Vec<u8>, elements: &[Key]) -> Outcome<usize> {
    check_header(text)?;
    if elements.is_empty() {
        return Ok(0);
    }
    check(text)?;
    let places = elements.iter().map(|element| find_place(element));
    if text[KIND] == DENSE {
        let raised = places.filter(|(register, rank)| raise_dense(text, *register, *rank));
        let raised = raised.count();
        text[HEADER - 1] |= u8::from(raised > 0) << 7;
        return Ok(raised);
    }
    let mut ranks = unpack(text);
    let raised = places.filter(|(register, rank)| raise(&mut ranks, *register, *rank));
    let raised = raised.count();
    if raised > 0 {
        *text = pack(&ranks);
    }
    Ok(raised)
}

pub fn estimate(ranks: &[u8]) -> i64 {
    let empty = ranks.iter().map(|rank| u32::from(*rank == 0)).sum();
    Sums::new(ranks.iter().map(|rank| weigh_rank(*rank)).sum(), empty).estimate()
}

pub fn count(text: &mut [u8]) -> Outcome<(i64, bool)> {
    check_header(text)?;
    let kept = text[COUNT..HEADER].iter().rev();
    let kept = kept.fold(0, |kept, byte| kept << 8 | u64::from(*byte));
    if kept < NOT_COUNTED {
        return Ok((kept as i64, false));
    }
    let count = estimate(&unpack(check(text)?));
    text[COUNT..HEADER].copy_from_slice(&count.to_le_bytes());
    Ok((count, true))
}

pub fn merge(texts: &[&[u8]]) -> Outcome<Option<Vec<u8>>> {
    let filled = texts.iter().copied().filter(|text| text.len() > MARK.len());
    let (shared, own): (Vec<_>, Vec<_>) = filled.partition(|text| is_shared(text));
    let all = shared.into_iter().map(unpack);
    let merged = all.reduce(|mut merged, ranks| {
        let pairs = merged.iter_mut().zip(ranks);
        pairs.for_each(|(rank, other)| *rank = (*rank).max(other));
        merged
    });
    let is_mixed = merged.is_some() && !own.is_empty();
    (!is_mixed).then_some(merged).ok_or(NOT_VALID)
}
