use std::f64::consts::LN_2;
use std::hash::{DefaultHasher, Hasher};
use std::mem;

use crate::counts;
use crate::{
    Item, Key, Locks, NEVER, Outcome, Value, WRONG_TYPE, change_stored, find_shard, hash_key,
    lock_all, lock_shard,
};

const MARK: &[u8] = b"HLL:";
const COUNTED: &[u8] = b"HLL=";
const REGISTERS: usize = 16384;
const REGISTER_BITS: u32 = REGISTERS.ilog2();
const RANK_BITS: u32 = 6;
const RANKS: usize = 1 << RANK_BITS;
const FIRST_BYTES: u8 = ((REGISTERS * RANKS) >> 16) as u8;
const SMALL_LIMIT: usize = 1000;
const LARGE_LENGTH: usize = MARK.len() + REGISTERS / 4 * 3;
const NOT_VALID: &str = "-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";

const DAMAGED: &str = "-INVALIDOBJ Corrupted HLL object detected\r\n";

type Entry = [u8; 3];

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

fn check(text: &[u8]) -> Outcome<()> {
    let content = text.strip_prefix(MARK).or(text.strip_prefix(COUNTED));
    let content = content.ok_or(NOT_VALID)?;
    let is_large = text.len() == LARGE_LENGTH;
    let starts_well = is_large || content.first().is_none_or(|byte| *byte < FIRST_BYTES);
    starts_well.then_some(()).ok_or(NOT_VALID)?;
    let (entries, rest) = content.as_chunks();
    let mut registers = entries.iter().map(|entry| split(*entry).0);
    let is_valid = is_large
        || rest.is_empty()
            && entries.len() <= SMALL_LIMIT
            && registers
                .clone()
                .is_sorted_by(|first, second| first < second)
            && registers.all(|register| register < REGISTERS);
    is_valid.then_some(()).ok_or(DAMAGED)
}

fn find_place(element: &[u8]) -> (usize, u8) {
    let mut hasher = DefaultHasher::new();
    hasher.write(element);
    let hash = hasher.finish();
    let rest = hash << REGISTER_BITS | 1 << (REGISTER_BITS - 1);
    let register = hash >> (u64::BITS - REGISTER_BITS);
    (register as usize, rest.leading_zeros() as u8 + 1)
}

fn raise(text: &mut Vec<u8>, register: usize, rank: u8) -> bool {
    let is_large = text.len() == LARGE_LENGTH;
    let entries = text[MARK.len()..].as_chunks_mut().0;
    if is_large {
        let entry = &mut entries[register / 4];
        let shift = register % 4 * RANK_BITS as usize;
        let ranks = to_number(*entry);
        let before = ranks >> shift & (RANKS as u32 - 1);
        let is_higher = before < u32::from(rank);
        if is_higher {
            *entry = to_entry(ranks ^ (before ^ u32::from(rank)) << shift);
        }
        return is_higher;
    }
    match entries.binary_search_by_key(&register, |entry| split(*entry).0) {
        Ok(place) => {
            let is_higher = split(entries[place]).1 < rank;
            if is_higher {
                entries[place] = new_entry(register, rank);
            }
            is_higher
        }
        Err(place) if entries.len() < SMALL_LIMIT => {
            let start = MARK.len() + place * size_of::<Entry>();
            text.splice(start..start, new_entry(register, rank));
            true
        }
        Err(_) => {
            let mut highest = vec![0; REGISTERS];
            merge(text, &mut highest);
            highest[register] = rank;
            *text = pack(&highest);
            true
        }
    }
}

fn merge(text: &[u8], highest: &mut [u8]) {
    let entries = text[MARK.len()..].as_chunks().0;
    if text.len() == LARGE_LENGTH {
        for (entry, group) in entries.iter().zip(highest.as_chunks_mut::<4>().0) {
            let ranks = to_number(*entry);
            let ranks =
                [0, 1, 2, 3].map(|place| (ranks >> (place * RANK_BITS)) as u8 % RANKS as u8);
            for (rank, other) in group.iter_mut().zip(ranks) {
                *rank = (*rank).max(other);
            }
        }
    } else {
        for (register, rank) in entries.iter().map(|entry| split(*entry)) {
            highest[register] = highest[register].max(rank);
        }
    }
}

fn pack(highest: &[u8]) -> Vec<u8> {
    let mut text = MARK.to_vec();
    if highest.iter().filter(|rank| **rank > 0).count() > SMALL_LIMIT {
        text.reserve_exact(LARGE_LENGTH - MARK.len());
        for group in highest.as_chunks::<4>().0 {
            let ranks = group.iter().rev();
            let ranks = ranks.fold(0, |ranks, rank| ranks << RANK_BITS | u32::from(*rank));
            text.extend(to_entry(ranks));
        }
    } else {
        let ranks = highest.iter().enumerate().filter(|(_, rank)| **rank > 0);
        text.extend(ranks.flat_map(|(register, rank)| new_entry(register, *rank)));
    }
    text
}

fn estimate(highest: &[u8]) -> i64 {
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
    let empty = f64::from(empty);
    let sum = sums.iter().map(|sum| f64::from(*sum)).sum::<f64>() - empty;
    let registers = REGISTERS as f64;
    let sum = sum + registers * weigh_empty(empty / registers);
    (registers * registers / (2.0 * LN_2 * sum)).round() as i64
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

fn add(key: &mut Key, elements: &[Key], held: &mut Locks) -> Option<Outcome<bool>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let is_new = shard.get(hash, key).is_none();
    let mut replaced = None;
    if is_new {
        replaced = shard.insert(hash, key.clone(), Value::Text(MARK.into()), NEVER);
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let Value::Text(text) = &mut item.value else {
        return Some(Err(WRONG_TYPE));
    };
    if let Err(error) = check(text) {
        return Some(Err(error));
    }
    let mut bytes = mem::take(text).into_vec();
    let mut raised = 0;
    for element in elements {
        let (register, rank) = find_place(element);
        raised += usize::from(raise(&mut bytes, register, rank));
    }
    if raised > 0 {
        bytes[..MARK.len()].copy_from_slice(MARK);
    }
    *text = bytes.into();
    change_stored(memory, item.memory());
    if raised > 0 {
        shard.mark_changes(key, raised);
    }
    drop(shard);
    drop(replaced);
    Some(Ok(is_new || raised > 0))
}

fn merge_all(keys: &[Key], held: &Locks) -> Outcome<Vec<u8>> {
    let mut highest = vec![0; REGISTERS];
    for key in keys {
        let hash = hash_key(key);
        let item = counts::found(held[&find_shard(hash)].get(hash, key));
        match item.map(|item| &item.value) {
            Some(Value::Text(text)) => {
                check(text)?;
                merge(text, &mut highest);
            }
            Some(Value::Group(_)) => return Err(WRONG_TYPE),
            None => {}
        }
    }
    Ok(highest)
}

fn store(key: &mut Key, highest: &[u8], held: &mut Locks) -> Option<Option<Item>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let expiry = shard.get(hash, key).map_or(NEVER, |item| item.expiry());
    let text = Value::Text(pack(highest).into());
    Some(shard.insert(hash, mem::take(key), text, expiry))
}

fn note_counted(key: &[u8], held: &mut Locks) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    if let Some(position) = shard.get(hash, key).and(shard.find(hash, key))
        && let Value::Text(text) = &mut shard.rows.items[position].value
        && text.starts_with(MARK)
    {
        text[..MARK.len()].copy_from_slice(COUNTED);
        shard.mark_changed(key);
    }
    Some(())
}

pub fn run(name: &[u8], keys: &mut [Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let result = if let (b"PFADD", [key, elements @ ..]) = (name, &mut *keys) {
        add(key, elements, held)?.map(|is_changed| format!(":{}\r\n", i32::from(is_changed)))
    } else {
        lock_all(keys.iter(), held)?;
        let result = merge_all(keys, held);
        let mut replaced = None;
        if let (b"PFMERGE", Ok(highest)) = (name, &result) {
            replaced = store(&mut keys[0], highest, held)?;
        }
        if let (b"PFCOUNT", [key], Ok(_)) = (name, &*keys, &result) {
            note_counted(key, held)?;
        }
        held.let_go();
        drop(replaced);
        result.map(|highest| match name {
            b"PFMERGE" => "+OK\r\n".to_string(),
            _ => format!(":{}\r\n", estimate(&highest)),
        })
    };
    match result {
        Ok(reply) => replies.extend(reply.as_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
